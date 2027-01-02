//! Analyze tab: run geoprocessing tools and keep their history.

use std::sync::Arc;

use rustgis_analysis::{Inputs, Output, OutputLayer, RasterInput};
use rustgis_data::Dataset;
use rustgis_data::error::ErrorCode;
use rustgis_data::loss::{LossCode, LossMessage};
use rustgis_data::raster::Crs;
use serde_json::{Value, json};

use super::{need_layers, ps};
use crate::project_log::now_ms;
use crate::{CmdResult, CommandSpec as C, GpRecord, OnACopy, Session};

pub mod extract;

pub fn commands() -> Vec<C> {
    vec![
        C::new("gp.run", "Run Tool", "Analyze › Geoprocessing", run).roles(&[crate::ParamRole { key: "params", role: crate::Role::ToolParams }]).effects(crate::policy::Effects::NONE).on_a_copy(OnACopy::UnlessItTouchesFiles).params(r#"{"tool": tool id, "params": {...} (a layer by name; a standalone table by name or id)}"#),
        // A batch reads files it names (inputs, a folder) and runs a tool many times, which the
        // reviewed plan doesn't expand item by item: it stays the user's to run, asked each time.
        C::new("gp.batch", "Batch Run", "Analyze › Geoprocessing", batch)
            .on_a_copy(OnACopy::Yes)
            .roles(&[crate::ParamRole { key: "params", role: crate::Role::ToolParams }])
            .effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files).with(crate::policy::Effect::Automation))
            .params(
                r#"{"tool": tool id, "inputs"?: [layer names or file paths] | "*", "folder"?: folder path, "param"?: input parameter name (default: the tool's first layer parameter, else "input"), "batch_param"?: input parameter name, "outputPattern"?: text (default "{input}_{tool}"), "output_pattern"?: text, "params"?: {...}}"#,
            ),
        C::new("gp.spatialJoin", "Spatial Join", "Analyze › Overlay", spatial_join).roles(&[]).effects(crate::policy::Effects::NONE)
            .on_a_copy(OnACopy::UnlessItTouchesFiles)
            .when(need_layers)
            .params(
                r#"{"target": layer, "join": layer, "match"?: "Intersects" (default) | "Contains" | "Within" | "Have their center in" | "Largest overlap" | "Closest" | "Within a distance", "distance"?: number (Closest: how far to look; Within a distance: required), "units"?: "Kilometers" (default) | "Meters" | "Miles" | "Feet", "distanceField"?: text (a field for the distance, Closest and Within a distance), "operation"?: "Join one to one" (default) | "Join one to many", "keepAll"?: "Keep all" (default) | "Keep only matching", "fields"?: [join field names] (default: all), "merge"?: [{"field", "rule": "first" | "last" | "sum" | "mean" | "min" | "max" | "count" | "join", "delimiter"?}] (one to one), "prefix"?: "join_", "output"?: text}"#,
            ),
        C::new("lidar.grid", "LiDAR Terrain and Surface", "Analyze › Geoprocessing", lidar_grid).roles(&[]).effects(crate::policy::Effects::NONE)
            .on_a_copy(OnACopy::UnlessItTouchesFiles)
            .when(need_layers)
            .params(r#"{"input": point layer, "grid"?: raster, "cellSize"?: number, "radius": number}"#),
        C::new("gp.zonalStats", "Zonal Statistics", "Analyze › Raster", zonal_stats).roles(&[]).effects(crate::policy::Effects::NONE)
            .on_a_copy(OnACopy::UnlessItTouchesFiles)
            .when(need_layers)
            .params(
                r#"{"raster": raster, "polygons": polygon layer, "bands"?: [1-based band numbers] or single band (default 1), "stats"?: ["mean", "min", "max", "sum", "count", "stddev"] or "all" (default "all"), "prefix"?: text, "output"?: text}"#,
            ),
        C::new("gp.bufferPoint", "Buffer A Point", "Analyze › Geoprocessing", buffer_point).roles(&[]).effects(crate::policy::Effects::NONE).params(
            r#"{"lon": number, "lat": number, "distance": number, "units"?: "Kilometers" (default) | "Meters" | "Miles" | "Feet", "name"?: output}"#,
        ),
        C::new("gp.tools", "Tools", "Analyze › Geoprocessing", |_, _| {
            Ok(Value::Array(
                rustgis_analysis::published_tools()
                    .map(|t| {
                        json!({"id": t.id, "name": t.name, "toolbox": t.toolbox, "summary": t.summary, "heights": t.heights().map(rustgis_analysis::heights::Heights::help),
                            "params": t.params.iter().map(|p| json!({"name": p.name, "label": p.label, "required": p.required, "kind": format!("{:?}", p.kind)})).collect::<Vec<_>>()})
                    })
                    .collect(),
            ))
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .view(),
        C::new("gp.geolibre", "GeoLibre Tools", "Analyze › Geoprocessing", |_, _| {
            let mut status = geolibre_status();
            status["passedOver"] = json!(geolibre_passed_over());
            status["outdated"] = json!(geolibre_outdated());
            status["languages"] = geolibre_languages();
            Ok(status)
        }).roles(&[]).effects(crate::policy::Effects::NONE).view(),
        C::new("gp.installGeolibreLanguage", "Download GeoLibre Tool Translations", "Analyze › Geoprocessing", install_geolibre_language_cmd)
            .roles(&[])
            .effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Reserved))
            .view()
            .params(r#"{"locale": "the language's code, such as \"pt\" (one GeoLibre publishes a pack for)"}"#),
        C::new("gp.importGeolibreLanguage", "Import GeoLibre Tool Translations", "Analyze › Geoprocessing", import_geolibre_language)
            .roles(&[])
            .effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Reserved).with(crate::policy::Effect::Files))
            .view()
            .params(r#"{"path": "a GeoLibre language pack (.json)"}"#),
        C::new("gp.uninstallGeolibreLanguage", "Remove GeoLibre Tool Translations", "Analyze › Geoprocessing", uninstall_geolibre_language)
            .roles(&[])
            .effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Reserved))
            .view()
            .params(r#"{"locale": "the language's code"}"#),
        C::new("gp.installGeolibre", "Install GeoLibre Tools", "Analyze › Geoprocessing", |_, _| {
            let path = install_geolibre(&|_, _| {})?;
            #[cfg(all(feature = "geolibre", not(target_arch = "wasm32")))]
            rustgis_geolibre::set_runner(Some(std::path::PathBuf::from(&path)))?;
            Ok(json!({"path": path, "status": geolibre_status()}))
        }).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Reserved))
        .view(),
        C::new("gp.uninstallGeolibre", "Uninstall GeoLibre Tools", "Analyze › Geoprocessing", |_, _| uninstall_geolibre()).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Reserved)).view(),
        C::new("gp.finish", "Finish Tool Run", "Analyze › Geoprocessing", finish).roles(&[]).effects(crate::policy::Effects::NONE)
            .params(r#"{"id": a finished run (the browser's GeoLibre tools run asynchronously)}"#),
        C::new("gp.fileDelivered", "Finish File Export", "Analyze › Geoprocessing", file_delivered).roles(&[]).effects(crate::policy::Effects::NONE)
            .params(r#"{"id": pending file id, "error"?: download failure message}"#),
        C::new("gp.setGeolibre", "Locate GeoLibre Runner", "Analyze › Geoprocessing", set_geolibre).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Reserved).with(crate::policy::Effect::Files))
            .view()
            .params(r#"{"path"?: "the geolibre executable (empty: look in the usual places)"}"#),
        C::new("gp.clearHistory", "Clear History", "Analyze › Geoprocessing › History", |s, _| {
            s.project.gp_history.clear();
            Ok(Value::Null)
        }).roles(&[]).effects(crate::policy::Effects::NONE),
    ]
}

/// The GeoLibre tools (empty when the suite isn't installed, or the build doesn't include it).
pub fn geolibre_tools() -> &'static [rustgis_analysis::ToolSpec] {
    #[cfg(feature = "geolibre")]
    {
        rustgis_analysis::published_external_tools_of(rustgis_geolibre::SOURCE)
    }
    #[cfg(not(feature = "geolibre"))]
    {
        &[]
    }
}

/// Whether a tool is one of the GeoLibre tools (which the browser runs asynchronously).
pub fn is_geolibre_tool(spec: &rustgis_analysis::ToolSpec) -> bool {
    #[cfg(feature = "geolibre")]
    {
        rustgis_analysis::published_external_tools_of(rustgis_geolibre::SOURCE).iter().any(|t| std::ptr::eq(t, spec))
    }
    #[cfg(not(feature = "geolibre"))]
    {
        let _ = spec;
        false
    }
}

/// The standalone tool id and folder argument when GeoLibre writes a folder of results.
pub fn geolibre_output_folder(spec: &'static rustgis_analysis::ToolSpec) -> Option<(&'static str, &'static str)> {
    #[cfg(feature = "geolibre")]
    {
        let id = spec.id.strip_prefix(rustgis_geolibre::PREFIX)?;
        Some((id, rustgis_geolibre::ResolvedTool::capture(spec).ok()?.output_folder()?))
    }
    #[cfg(not(feature = "geolibre"))]
    {
        let _ = spec;
        None
    }
}

/// Whether the GeoLibre tools are available. Natively: the runner in use, its version and tool
/// count. In the browser (`web`): whether the WASI runner's tools have been loaded.
pub fn geolibre_status() -> Value {
    #[cfg(all(feature = "geolibre", not(target_arch = "wasm32")))]
    {
        let found = rustgis_geolibre::runner::selected();
        json!({
            "supported": true,
            "web": false,
            "available": found.is_some(),
            // The runner in use is the one `gp.installGeolibre` put in place (so it can be uninstalled).
            "installed": found.as_ref().is_some_and(|(p, _)| rustgis_geolibre::install::is_installed(p)),
            "path": found.as_ref().map(|(p, _)| p.display().to_string()),
            "version": found.map(|(_, v)| v),
            "tools": geolibre_tools().len(),
            "download": rustgis_geolibre::runner::download_url(),
        })
    }
    #[cfg(all(feature = "geolibre", target_arch = "wasm32"))]
    {
        let n = geolibre_tools().len();
        json!({"supported": true, "web": true, "available": n > 0, "tools": n})
    }
    #[cfg(not(feature = "geolibre"))]
    json!({"supported": false, "available": false})
}

/// Why a GeoLibre runner found or chosen isn't used, its version being outside the range this
/// RustGIS works with (what, and how to fix it), also while another runner is in use: `gp.geolibre`
/// reports it as `passedOver`. Kept out of [`geolibre_status`], which a run's approval compares,
/// so a refused Locate… doesn't change it. `None` in the browser and builds without the suite.
pub fn geolibre_passed_over() -> Option<String> {
    #[cfg(all(feature = "geolibre", not(target_arch = "wasm32")))]
    {
        rustgis_geolibre::runner::passed_over()
    }
    #[cfg(not(all(feature = "geolibre", not(target_arch = "wasm32"))))]
    None
}

/// That the GeoLibre runner in use is older than the release this RustGIS was built for, and how
/// to update it (#4076): `gp.geolibre` reports it as `outdated`, the Tools pane shows it with an
/// Update button, and the first run of that runner says it. Kept out of [`geolibre_status`] as
/// [`geolibre_passed_over`] is. `None` in the browser, whose runner is the pinned release, and in
/// builds without the suite.
pub fn geolibre_outdated() -> Option<String> {
    #[cfg(all(feature = "geolibre", not(target_arch = "wasm32")))]
    {
        rustgis_geolibre::runner::outdated()
    }
    #[cfg(not(all(feature = "geolibre", not(target_arch = "wasm32"))))]
    None
}

/// The GeoLibre tool translations (#2224): the languages GeoLibre publishes a pack for, the ones
/// kept in the data folder, and the one in use.
fn geolibre_languages() -> Value {
    #[cfg(all(feature = "geolibre", not(target_arch = "wasm32")))]
    {
        rustgis_geolibre::langpack::check_kept();
        let errors: serde_json::Map<String, Value> =
            rustgis_geolibre::langpack::load_errors().into_iter().map(|(locale, e)| (locale, Value::String(e))).collect();
        json!({"available": rustgis_geolibre::langpack::LOCALES, "installed": rustgis_geolibre::langpack::kept(),
            "active": rustgis_geolibre::langpack::active_locale(), "errors": errors})
    }
    #[cfg(not(all(feature = "geolibre", not(target_arch = "wasm32"))))]
    {
        json!({"available": [], "installed": [], "active": null, "errors": {}})
    }
}

/// Whether GeoLibre publishes tool translations for `locale`, and this build can download them.
pub fn geolibre_language_available(locale: &str) -> bool {
    #[cfg(all(feature = "geolibre", not(target_arch = "wasm32")))]
    {
        rustgis_geolibre::langpack::url(locale).is_some()
    }
    #[cfg(not(all(feature = "geolibre", not(target_arch = "wasm32"))))]
    {
        let _ = locale;
        false
    }
}

/// Whether tool translations for `locale` are in use (kept in the data folder, read the first
/// time this is asked, then from memory).
pub fn geolibre_language_in_use(locale: &str) -> bool {
    #[cfg(feature = "geolibre")]
    {
        rustgis_geolibre::langpack::in_use(locale)
    }
    #[cfg(not(feature = "geolibre"))]
    {
        let _ = locale;
        false
    }
}

/// `english`, a GeoLibre tool's text (its name, summary, a parameter's label or help, a toolbox
/// name), in `locale`, from the translations kept for it; the interface's catalogue falls back to
/// it as to a plugin's `i18n`. `None` without them.
pub fn geolibre_translate(locale: &str, english: &str) -> Option<String> {
    #[cfg(feature = "geolibre")]
    {
        rustgis_geolibre::langpack::translate(locale, english)
    }
    #[cfg(not(feature = "geolibre"))]
    {
        let _ = (locale, english);
        None
    }
}

/// Why the tool translations kept for `locale` can't be used (a damaged file, another format
/// version), once they were tried: the Tools pane shows it beside **Translate tools**.
pub fn geolibre_language_error(locale: &str) -> Option<String> {
    #[cfg(feature = "geolibre")]
    {
        rustgis_geolibre::langpack::load_error(locale)
    }
    #[cfg(not(feature = "geolibre"))]
    {
        let _ = locale;
        None
    }
}

/// Changes whenever [`geolibre_translate`] may answer differently (translations installed or
/// removed, the tools reloaded), so a cache of its answers starts over.
pub fn geolibre_language_revision() -> u64 {
    #[cfg(feature = "geolibre")]
    {
        rustgis_geolibre::langpack::revision()
    }
    #[cfg(not(feature = "geolibre"))]
    0
}

/// Downloads GeoLibre's tool translations for `locale` (about 2 MB), keeps them and puts them in
/// use; returns how many of the listed tools they name. Blocks on one request: the app calls it from a
/// background thread. Native only.
pub fn install_geolibre_language(locale: &str) -> Result<usize, String> {
    #[cfg(all(feature = "geolibre", not(target_arch = "wasm32")))]
    {
        rustgis_geolibre::langpack::download(locale)
    }
    #[cfg(not(all(feature = "geolibre", not(target_arch = "wasm32"))))]
    {
        let _ = locale;
        Err("this build can't download GeoLibre tool translations".into())
    }
}

/// `gp.installGeolibreLanguage`. It runs where it is called, without Cancel, because its work
/// doesn't grow with anything the user has: one request for one file, read up to 5 MB and given
/// up after 60 s, then one parse, the same for every project. The Tools pane's button, the way
/// the app downloads a pack, runs it on a thread of its own; called from a script, the command line
/// or Python, it waits for that one request like `gp.installGeolibre` waits for the runner's.
fn install_geolibre_language_cmd(_s: &mut Session, p: &Value) -> CmdResult {
    let locale = ps(p, "locale").map(str::trim).filter(|l| !l.is_empty()).ok_or("give the language's \"locale\", such as \"pt\"")?;
    let tools = install_geolibre_language(locale)?;
    Ok(json!({"locale": locale, "tools": tools}))
}

fn import_geolibre_language(_s: &mut Session, p: &Value) -> CmdResult {
    #[cfg(all(feature = "geolibre", not(target_arch = "wasm32")))]
    {
        let path = ps(p, "path").map(str::trim).filter(|p| !p.is_empty()).ok_or("give the pack's \"path\"")?;
        let (locale, tools) = rustgis_geolibre::langpack::import(std::path::Path::new(path))?;
        Ok(json!({"locale": locale, "tools": tools}))
    }
    #[cfg(not(all(feature = "geolibre", not(target_arch = "wasm32"))))]
    {
        let _ = p;
        Err("this build can't import GeoLibre tool translations".into())
    }
}

fn uninstall_geolibre_language(_s: &mut Session, p: &Value) -> CmdResult {
    #[cfg(all(feature = "geolibre", not(target_arch = "wasm32")))]
    {
        let locale = ps(p, "locale").map(str::trim).filter(|l| !l.is_empty()).ok_or("give the language's \"locale\"")?;
        rustgis_geolibre::langpack::remove(locale)?;
        Ok(geolibre_languages())
    }
    #[cfg(not(all(feature = "geolibre", not(target_arch = "wasm32"))))]
    {
        let _ = p;
        Err("this build keeps no GeoLibre tool translations".into())
    }
}

/// Downloads and installs the pinned GeoLibre runner release for this platform; returns the
/// program's path. `progress` gets the bytes received and the expected total. This blocking path
/// serves `gp.installGeolibre` and scripts; the desktop card uses [`install_geolibre_cancellable`]
/// on a background thread. Native only.
pub fn install_geolibre(progress: &dyn Fn(u64, Option<u64>)) -> Result<String, String> {
    install_geolibre_cancellable(progress, &std::sync::atomic::AtomicBool::new(false))
}

/// The desktop card's background install path: checks Cancel between download chunks, before
/// extraction and before publication. A blocked HTTP read finishes or times out first. Checksum
/// verification, extraction, runner lookup and version probing have no internal Cancel checks;
/// cancellation waits for those steps to finish.
pub fn install_geolibre_cancellable(progress: &dyn Fn(u64, Option<u64>), cancel: &std::sync::atomic::AtomicBool) -> Result<String, String> {
    #[cfg(all(feature = "geolibre", not(target_arch = "wasm32")))]
    {
        rustgis_geolibre::install::install_cancellable(progress, cancel).map(|p| p.display().to_string())
    }
    #[cfg(not(all(feature = "geolibre", not(target_arch = "wasm32"))))]
    {
        let _ = (progress, cancel);
        Err("this build can't install the GeoLibre runner".into())
    }
}

/// Removes the runner `gp.installGeolibre` installed, then looks for one again (a runner of the
/// user's own, found elsewhere, stays in use). In the browser: unloads the tools.
fn uninstall_geolibre() -> CmdResult {
    #[cfg(all(feature = "geolibre", not(target_arch = "wasm32")))]
    {
        rustgis_geolibre::install::uninstall()?;
        rustgis_geolibre::set_runner(None)?;
        Ok(geolibre_status())
    }
    #[cfg(all(feature = "geolibre", target_arch = "wasm32"))]
    {
        rustgis_geolibre::set_manifests("[]")?;
        Ok(geolibre_status())
    }
    #[cfg(not(feature = "geolibre"))]
    Err("this build doesn't include the GeoLibre tools".into())
}

/// Chooses the GeoLibre runner (an optional download), or looks for it again. Native only.
fn set_geolibre(_s: &mut Session, p: &Value) -> CmdResult {
    #[cfg(all(feature = "geolibre", not(target_arch = "wasm32")))]
    {
        let path = ps(p, "path").map(str::trim).filter(|p| !p.is_empty()).map(std::path::PathBuf::from);
        rustgis_geolibre::set_runner(path)?;
        Ok(geolibre_status())
    }
    #[cfg(not(all(feature = "geolibre", not(target_arch = "wasm32"))))]
    {
        let _ = p;
        Err("this build has no GeoLibre runner to choose".into())
    }
}

/// Loads the GeoLibre tool list from manifests (the JSON array the runner lists), as the
/// browser does from its WASI runner; returns how many tools there are.
pub fn external_load_manifests(json: &str) -> Result<usize, String> {
    #[cfg(feature = "geolibre")]
    {
        rustgis_geolibre::set_manifests(json)
    }
    #[cfg(not(feature = "geolibre"))]
    {
        let _ = json;
        Err("this build doesn't include the GeoLibre tools".into())
    }
}

/// How many asynchronous runs (started, or finished and not yet applied) the session keeps. The
/// copied input files of live external runs also share [`BROWSER_STAGED_BYTES`].
pub(crate) const MAX_ASYNC_RUNS: usize = 8;

/// The most copied input files waiting asynchronous GeoLibre runs keep together. The browser
/// cannot report its available memory, and a page can address 4 GB, so 512 MB leaves room for the
/// runner, the project and results. [`external_start`] is used only where the app has an
/// asynchronous runner. A first run starts at any size, as before. A run that stages no files takes
/// no room and is not refused by this limit. What a run would add is known only once its inputs are
/// written (a layer as GeoJSON or CSV text, a raster mostly as a compressed GeoTIFF), so a run
/// refused for it has made its copy first, beside what is held, and drops it then. Queued runs a
/// plugin command asked for again replaces are left out, so the command can correct its input.
/// While the replacement call is checked, memory can pass the cap by those replaced copies plus
/// the copy being made; when nothing else is held, the new run starts at any size, like a first run.
#[cfg(feature = "geolibre")]
pub(crate) const BROWSER_STAGED_BYTES: u64 = 512 << 20;

#[cfg(all(test, feature = "geolibre"))]
thread_local! {
    /// Tests: [`BROWSER_STAGED_BYTES`], set smaller.
    pub(crate) static BROWSER_STAGED_ROOM: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

#[cfg(feature = "geolibre")]
fn browser_staged_room() -> u64 {
    #[cfg(test)]
    if let Some(room) = BROWSER_STAGED_ROOM.with(std::cell::Cell::get) {
        return room;
    }
    BROWSER_STAGED_BYTES
}

/// Bytes the staged file buffers actually hold. Staging grows these vectors and never shrinks
/// them, so their capacities, rather than their lengths, are the memory kept.
#[cfg(feature = "geolibre")]
fn staged_files_bytes(files: &[(String, Vec<u8>)]) -> u64 {
    files.iter().fold(0, |bytes, (_, data)| bytes.saturating_add(u64::try_from(data.capacity()).unwrap_or(u64::MAX)))
}

/// Bytes in the staged file copies still held by a runner, pruning runs whose last copy went.
#[cfg(feature = "geolibre")]
fn held_staged_bytes(s: &mut Session, replaced: &[std::sync::Arc<Vec<(String, Vec<u8>)>>]) -> u64 {
    let mut held = 0u64;
    s.staged_geolibre_files.retain(|weak| {
        let Some(files) = weak.upgrade() else { return false };
        if !replaced.iter().any(|old| std::sync::Arc::ptr_eq(old, &files)) {
            held = held.saturating_add(staged_files_bytes(&files));
        }
        true
    });
    held
}

/// The browser's staged-input refusal. `add` is unknown for the check made before preparation.
#[cfg(feature = "geolibre")]
fn staged_bytes_refusal(name: &str, held: u64, add: Option<u64>, cap: u64) -> String {
    let mb_up = |bytes: u64| bytes.saturating_mul(10).div_ceil(1 << 20);
    let mb_down = |bytes: u64| bytes.saturating_mul(10) / (1 << 20);
    let number = |tenths: u64| format!("{}.{:01}", tenths / 10, tenths % 10);
    let held = number(mb_up(held));
    let cap = number(mb_down(cap));
    match add {
        Some(add) => format!(
            "{name}: GeoLibre runs already waiting hold about {held} MB of copied input layers, and this one would add about {} MB, more than the {cap} MB the web app keeps for them; run it again once they have finished, or filter or select the features it needs, or clip its input layers to new layers first",
            number(mb_up(add))
        ),
        None => format!(
            "{name}: GeoLibre runs already waiting hold about {held} MB of copied input layers, at or past the {cap} MB the web app keeps for them; run it again once they have finished"
        ),
    }
}

/// A GeoLibre run to carry out asynchronously (the browser's WASI runner): run `tool` with
/// `argv` in a working folder `/work` holding `files`, then pass the new files and the printed
/// lines to [`external_complete`] with `id`.
#[derive(Clone)]
pub struct ExternalRun {
    continuation: crate::policy::Continuation,
    /// Its Cancel, shared by its copies ([`ExternalRun::still`] reads it).
    cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub id: u64,
    pub tool: String,
    pub argv: Vec<String>,
    /// The staged input files, shared by its copies.
    pub files: std::sync::Arc<Vec<(String, Vec<u8>)>>,
}

impl ExternalRun {
    pub fn can_start(&self) -> Result<(), String> {
        self.continuation.check()
    }
    /// An owned principal-free predicate for preparation and the actual browser tool start.
    pub fn still(&self) -> crate::render::rustgis_tiles::cache::Still {
        let (c, cancelled) = (self.continuation.clone(), self.cancelled.clone());
        std::sync::Arc::new(move || !cancelled.load(std::sync::atomic::Ordering::Relaxed) && c.check().is_ok())
    }
    /// Its Cancel: once set, [`ExternalRun::still`] is false, so a runner that hasn't started it
    /// doesn't. One the runner has started finishes.
    pub(crate) fn cancel_handle(&self) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        self.cancelled.clone()
    }
}

/// The new files and printed lines of a finished run, or the runner's error.
pub type ExternalOutput = Result<(Vec<(String, Vec<u8>)>, Vec<String>), String>;

/// Prepares a run of a GeoLibre tool on the active map, checking its parameters as `gp.run`
/// does; the session keeps it until [`external_complete`], and all runners' live staged file
/// copies are held to [`BROWSER_STAGED_BYTES`] as described there.
pub fn external_start(s: &mut Session, tool: &str, params: &Value) -> Result<ExternalRun, String> {
    #[cfg(feature = "geolibre")]
    {
        let op = admitted_saying(s, tool, params)?;
        let continuation = s.tool_continuation(&op)?;
        let crate::policy::ToolOp { pin, params, .. } = op.op();
        let spec = pin.spec();
        if pin.resolved().source() != Some(rustgis_geolibre::SOURCE) {
            return Err(format!("no GeoLibre tool '{tool}'"));
        }
        let stages_inputs = !rustgis_geolibre::staged_names(spec, params)?.is_empty();
        let replaced: Vec<_> = s.call_plugin_command.as_deref().map_or_else(Vec::new, |command| {
            s.url_waits
                .runs
                .iter()
                .filter(|r| s.replacement_gives_up_request(command, &continuation, r.request))
                .map(|r| r.run.files.clone())
                .collect()
        });
        let room = browser_staged_room();
        let held = held_staged_bytes(s, &replaced);
        if stages_inputs && held >= room && held > 0 {
            return Err(staged_bytes_refusal(spec.name, held, None, room));
        }
        let params = params.clone();
        let (mut job, said, lost) = preparing(&continuation, || {
            let inputs = map_inputs(s, Some(spec), &params, Tiled::ByPath)?;
            let job = pin.prepare_suite(&inputs, &params)?;
            let (said, lost) = inputs.said();
            Ok((job, said, lost))
        })?;
        let staged = staged_files_bytes(&job.files);
        if held > 0 && staged > 0 && held.saturating_add(staged) > room {
            return Err(staged_bytes_refusal(spec.name, held, Some(staged), room));
        }
        // What reading its inputs approximated or lost, said now, as a plugin tool's are.
        if !said.is_empty() {
            s.notify(format!("{}: {}", spec.name, said.join("; ")), false);
        }
        say_input_losses(s, spec.name, lost);
        s.next_pending = s.next_pending.wrapping_add(1);
        let id = s.next_pending;
        // Move the staged files out once: `rustgis_geolibre::finish` doesn't read `job.files`, so
        // `ExternalRun` holds the single `Arc` copy instead of keeping a second copy in `s.started`.
        let run = ExternalRun {
            id,
            tool: job.tool.clone(),
            argv: job.argv("/work"),
            files: std::sync::Arc::new(std::mem::take(&mut job.files)),
            continuation: continuation.clone(),
            cancelled: std::sync::Arc::default(),
        };
        s.staged_geolibre_files.push(std::sync::Arc::downgrade(&run.files));
        s.started.push((id, job, params, now_ms(), continuation));
        // A run whose runner never answers is dropped eventually.
        if s.started.len() > MAX_ASYNC_RUNS {
            s.started.remove(0);
        }
        Ok(run)
    }
    #[cfg(not(feature = "geolibre"))]
    {
        let _ = (s, tool, params);
        Err("this build doesn't include the GeoLibre tools".into())
    }
}

/// Finishes a run from [`external_start`]: turns the runner's files and lines into a result
/// that `gp.finish {"id"}` then applies like `gp.run` would, with undo and history.
pub fn external_complete(s: &mut Session, id: u64, ran: ExternalOutput) -> Result<(), String> {
    #[cfg(feature = "geolibre")]
    {
        let i = s
            .started
            .iter()
            .position(|(n, ..)| *n == id)
            .ok_or("the tool's run was dropped (its project was closed, or too many runs were waiting)")?;
        // Check delivery ownership before removing so a foreign caller cannot retire another
        // caller's run, then remove the slot before `check_continuation` so a terminal refusal
        // (map switched or input removed) does not leak a slot in `s.started`.
        s.check_delivery_owner(&s.started.get(i).ok_or("no started tool with that id")?.4)?;
        let (_, job, params, t0, continuation) = s.started.remove(i);
        s.check_continuation(&continuation)?;
        // Reading the runner's files back parses outside `Session::run`'s guard: a bug in a
        // reader must not take the app down.
        let result = ran.map_err(|e| format!("{}: {e}", job.name)).and_then(|(mut files, lines)| {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| rustgis_geolibre::finish(&job, &mut files, &lines, None)))
                .map_err(|_| format!("{}: its output couldn't be read", job.name))
        });
        let tool_id = format!("{}{}", rustgis_geolibre::PREFIX, job.tool);
        s.pending.push(crate::PendingRun {
            inputs: Vec::new(),
            id,
            continuation,
            tool: job.name.clone(),
            tool_id,
            params,
            result,
            started: t0,
            millis: now_ms().saturating_sub(t0),
            crs_converted: Vec::new(),
            crs_used: Vec::new(),
            fitted: None,
        });
        if s.pending.len() > MAX_ASYNC_RUNS {
            s.pending.remove(0);
        }
        Ok(())
    }
    #[cfg(not(feature = "geolibre"))]
    {
        let _ = (s, id, ran);
        Err("this build doesn't include the GeoLibre tools".into())
    }
}

/// A plugin tool's run, prepared on the session by [`plugin_start`] and carried out elsewhere
/// (the desktop app runs it on a thread of its own, so the window stays responsive): call
/// [`PluginRun::run`] there, hand what it returns to [`plugin_complete`], then apply it with
/// `gp.finish {"id"}`.
pub struct PluginRun {
    continuation: crate::policy::Continuation,
    pub id: u64,
    /// The tool's id.
    pub tool: &'static str,
    job: rustgis_plugins::tools::Job,
}

impl PluginRun {
    /// The request the tool is given: its parameters, and its layers and files.
    pub fn request(&self) -> &Value {
        self.job.request()
    }
    /// Runs the tool, blocking until it ends; `control` stops it and shows its progress.
    pub fn run(&self, control: &rustgis_plugins::tools::Control) -> Result<rustgis_analysis::ToolResult, String> {
        self.continuation.check()?;
        // A bug in a tool must not take the app down.
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.job.run(control))).unwrap_or_else(|payload| {
            // A bug in a tool run in the background: said as one, with its reference.
            let incident = rustgis_data::incident::caught(payload.as_ref());
            Err(rustgis_data::incident::message(self.job.name(), false, &incident.id))
        })
    }
}

/// A tool's run on another thread, started and not yet complete: a plugin tool's
/// ([`plugin_start`]) or a built-in one's ([`tool_start`]).
pub(crate) struct StartedRun {
    continuation: crate::policy::Continuation,
    id: u64,
    name: String,
    /// The tool's id, for the history.
    tool: String,
    /// The parameters, as the history records them.
    params: Value,
    t0: u64,
    /// The feature ids of the streamed layers it reads whole, by lowercase name (a built-in tool
    /// reads them on its thread, and hands them back with its result).
    full_ids: FullIds,
    /// The layers it reads, as it read them, by lowercase name.
    read: std::collections::HashMap<String, Read>,
    /// The map it ran on: its identity ([`rustgis_map::Map::instance_id`]), and its name.
    map: (u64, String),
}

/// The feature ids of a streamed layer read in pieces ([`PiecedSource::Whole`]), by the row each
/// had in the read: runs of consecutive ids on consecutive rows, as most sources number them, so
/// that 130 million rows numbered in order are one run. Rows numbered otherwise are kept one id a
/// row, as [`FullIds`] keeps those of a layer read whole, once runs would take more.
#[derive(Clone, Debug, Default)]
struct IdRuns {
    /// `(first row, first id, rows)`, by row.
    runs: Vec<(usize, u64, usize)>,
    /// Every row's id, once runs take more room than ids would.
    ids: Option<Vec<u64>>,
    rows: usize,
}

impl IdRuns {
    /// Adds the ids of the read's next rows, their runs and ids charged to the run's `kept`.
    fn extend(&mut self, ids: impl Iterator<Item = u64>, kept: &rustgis_data::memory::Kept) -> Result<(), String> {
        const TOO_MANY: &str = "the ids of its rows are too many to keep for a selection; filter it or clip it first";
        for id in ids {
            if let Some(all) = &mut self.ids {
                kept.reserve(all, 1, TOO_MANY)?;
                all.push(id);
            } else if let Some((row, first, len)) = self.runs.last_mut()
                && *row + *len == self.rows
                && first.checked_add(*len as u64) == Some(id)
            {
                *len += 1;
            } else if self.rows >= 64 && self.runs.len().saturating_add(1).saturating_mul(3) > self.rows.saturating_add(1) {
                // A run is three words, an id one: past that, every row's id.
                let mut all: Vec<u64> = Vec::new();
                kept.reserve(&mut all, self.rows.saturating_add(1), TOO_MANY)?;
                all.extend(self.runs.iter().flat_map(|&(_, first, len)| (0..len as u64).map(move |k| first.wrapping_add(k))));
                all.push(id);
                kept.release(self.runs.capacity().saturating_mul(std::mem::size_of::<(usize, u64, usize)>()));
                self.runs = Vec::new();
                self.ids = Some(all);
            } else {
                kept.reserve(&mut self.runs, 1, TOO_MANY)?;
                self.runs.push((self.rows, id, 1));
            }
            self.rows += 1;
        }
        Ok(())
    }

    /// The id of the read's row `row`.
    fn id(&self, row: usize) -> Option<u64> {
        if let Some(all) = &self.ids {
            return all.get(row).copied();
        }
        let at = self.runs.partition_point(|&(first, _, _)| first <= row).checked_sub(1)?;
        let &(first, id, len) = self.runs.get(at)?;
        (row - first < len).then(|| id.wrapping_add((row - first) as u64))
    }
}

/// The ids of a streamed layer a tool read whole, or in pieces.
#[derive(Clone, Debug)]
enum LayerIds {
    Full(Vec<u64>),
    Runs(IdRuns),
}

impl LayerIds {
    fn id(&self, row: usize) -> Option<u64> {
        match self {
            LayerIds::Full(ids) => ids.get(row).copied(),
            LayerIds::Runs(runs) => runs.id(row),
        }
    }
}

/// The feature ids of the streamed layers a tool read whole or in pieces, by lowercase name: what
/// its selections' rows are.
type FullIds = std::collections::HashMap<String, std::sync::Arc<LayerIds>>;

fn full_ids(full: &std::collections::HashMap<String, Dataset>) -> FullIds {
    // (Not the standalone tables converted for a run, [`table_key`]: no layer is updated from them.)
    full.iter()
        .filter(|(k, _)| !k.starts_with('\0'))
        .map(|(k, d)| (k.clone(), std::sync::Arc::new(LayerIds::Full(d.features.rows().map(|f| f.id()).collect()))))
        .collect()
}

/// Checks and carries the admitted owner through every synchronous input/preparation request.
fn preparing<T>(continuation: &crate::policy::Continuation, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    continuation.check()?;
    let owner = continuation.clone();
    let still = std::sync::Arc::new(move || owner.check().is_ok()) as crate::render::rustgis_tiles::cache::Still;
    crate::render::rustgis_tiles::cache::with_still(still, || {
        let result = f()?;
        continuation.check()?;
        Ok(result)
    })
}

/// Prepares a run of a plugin tool on the active map, as `gp.run` would run it: its parameters
/// checked and its layers read now, so that the map can change while it runs.
pub fn plugin_start(s: &mut Session, tool: &str, params: &Value) -> Result<PluginRun, String> {
    let op = admitted_saying(s, tool, params)?;
    let continuation = s.tool_continuation(&op)?;
    let crate::policy::ToolOp { pin, params: resolved, .. } = op.op();
    let spec = pin.spec();
    let plugin = pin.plugin().ok_or_else(|| format!("no plugin tool '{tool}'"))?;
    let (_, tid) = rustgis_plugins::split_id(spec.id).ok_or("invalid plugin tool id")?;
    let (job, full_ids, said, lost) = preparing(&continuation, || {
        let inputs = map_inputs(s, Some(spec), resolved, Tiled::Overview)?;
        let job = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            rustgis_plugins::tools::prepare_pinned(plugin.plugin(), tid, &inputs, resolved)
        }))
        .unwrap_or_else(|payload| Err(crate::bug(spec.name, payload.as_ref())))?;
        let (said, lost) = inputs.said();
        Ok((job, full_ids(&inputs.loaded), said, lost))
    })?;
    let id = register_run(s, spec, resolved, params, &continuation, (full_ids, said, lost));
    Ok(PluginRun { id, tool: spec.id, job, continuation })
}

#[cfg(any(test, target_arch = "wasm32"))]
pub mod worker;

fn register_run(
    s: &mut Session,
    spec: &rustgis_analysis::ToolSpec,
    resolved: &Value,
    params: &Value,
    continuation: &crate::policy::Continuation,
    (full_ids, said, lost): (FullIds, Vec<String>, Vec<LossMessage>),
) -> u64 {
    // What reading its inputs said (a streamed or converted input's notes, a raster's held
    // overview for a file read in place), said now: the run's result is the plugin's own.
    if !said.is_empty() {
        s.notify(format!("{}: {}", spec.name, said.join("; ")), false);
    }
    // What reading its inputs lost (a layer's rows or geometry left out), as a loss with its code.
    say_input_losses(s, spec.name, lost);
    let read = read_layers(s, spec, resolved);
    s.next_pending = s.next_pending.wrapping_add(1);
    let id = s.next_pending;
    let params = recorded(Some(spec), params.clone());
    let map = (s.map().instance_id(), s.map().name.clone());
    s.plugin_runs.push(StartedRun {
        continuation: continuation.clone(),
        id,
        name: spec.name.to_string(),
        tool: spec.id.to_string(),
        params,
        t0: now_ms(),
        full_ids,
        read,
        map,
    });
    // A run that never completes is dropped eventually.
    if s.plugin_runs.len() > MAX_ASYNC_RUNS {
        s.plugin_runs.remove(0);
    }
    id
}

/// Whether a run from [`plugin_start`] still waits for its result: opening or creating a
/// project drops the runs of the previous one.
pub fn plugin_waiting(s: &Session, id: u64) -> bool {
    s.plugin_runs.iter().any(|r| r.id == id)
}

/// Forgets a run from [`plugin_start`] that won't complete (its thread couldn't start).
pub fn plugin_abandon(s: &mut Session, id: u64) {
    s.plugin_runs.retain(|r| r.id != id);
}

/// Finishes a run from [`plugin_start`] with what [`PluginRun::run`] returned: `gp.finish
/// {"id"}` then applies it like `gp.run` would, with undo and history.
pub fn plugin_complete(s: &mut Session, id: u64, result: Result<rustgis_analysis::ToolResult, String>) -> Result<(), String> {
    complete(s, id, result, None)
}

/// Where a sealed tool result lands; payload parameters cannot select this route.
#[derive(Clone, Copy)]
pub(crate) enum Landing {
    Failure,
    Project,
    Map,
}
/// Classifies the actual owned output, shared by routing and the completion authority check.
pub(crate) fn landing(result: &Result<rustgis_analysis::ToolResult, String>) -> Landing {
    match result {
        Err(_) => Landing::Failure,
        Ok(r) => match &r.output {
            Output::Layer(_) | Output::Selection { .. } | Output::SelectionBitmap { .. } | Output::Update { .. } => Landing::Map,
            Output::Layers(out) if out.iter().any(|o| !matches!(o, rustgis_analysis::OutputLayer::Table(_))) => Landing::Map,
            _ => Landing::Project,
        },
    }
}

/// Completes a started run: fits its result to the edits made while it ran and to the windows of
/// the streamed layers it read whole (`full_ids` when it read them on its thread), and leaves it
/// for `gp.finish {"id"}`.
fn complete(
    s: &mut Session,
    id: u64,
    result: Result<rustgis_analysis::ToolResult, String>,
    full_ids: Option<FullIds>,
) -> Result<(), String> {
    let i = s
        .plugin_runs
        .iter()
        .position(|r| r.id == id)
        .ok_or("the tool's run was dropped (its project was closed, or too many runs were waiting)")?;
    s.check_gp_delivery(&s.plugin_runs.get(i).ok_or("no started tool with that id")?.continuation)?;
    let mut run = s.plugin_runs.remove(i);
    s.refit_gp_sources(&mut run.continuation, &run.read)?;
    let mut result = result;
    // What it adds to or changes on the map belongs on the map it ran on, whatever its name or
    // place now: not another made since with its name.
    let on_map = matches!(landing(&result), Landing::Map);
    let mut same = (0..s.project.maps.len()).filter(|&i| s.project.maps.get(i).is_some_and(|m| m.instance_id() == run.map.0));
    let ran_on = same.next().filter(|_| same.next().is_none());
    if on_map && ran_on != Some(s.project.active_map) {
        result = Err(format!(
            "{} ran on the map '{}', which was deleted or is no longer the active one: open it and run the tool again",
            run.name, run.map.1
        ));
    }
    // A selection's rows of a streamed layer read whole are found by the name it was read under,
    // whatever the layer is called now. Capture `Fitted` before `fit_to_changes` rewrites a
    // window-read selection to the completion-time window, so features that left while the tool ran
    // are kept if the window returns before `gp.finish`.
    let read_as = output_layer(&result);
    let mut full_ids = full_ids.unwrap_or(run.full_ids);
    let fitted = match Fitted::of(s, &result, &run.read, &full_ids) {
        Ok(fitted) => fitted,
        Err(e) => {
            result = Err(e);
            None
        }
    };
    let keeps = keeps_selection(&run.tool, &run.params);
    fit_to_changes(s, &mut result, &run.name, &run.read, &full_ids, keeps);
    if let (Some(was), Some(now)) = (read_as, output_layer(&result))
        && was != now
        && let Some(ids) = full_ids.remove(&was)
    {
        full_ids.insert(now, ids);
    }
    fit_to_windows(s, &mut result, &full_ids, keeps);
    s.pending.push(crate::PendingRun {
        inputs: Vec::new(),
        id,
        continuation: run.continuation,
        tool: run.name,
        tool_id: run.tool,
        params: run.params,
        result,
        started: run.t0,
        millis: now_ms().saturating_sub(run.t0),
        crs_converted: Vec::new(),
        crs_used: Vec::new(),
        fitted,
    });
    if s.pending.len() > MAX_ASYNC_RUNS {
        s.pending.remove(0);
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
/// A built-in tool's run from [`tool_start`]: what it reads of the session, owned, so it runs on
/// another thread ([`ToolRun::run`]) while the session goes on. Desktop only: the browser runs
/// tools inline, and its GeoLibre tools through its own runner ([`external_start`]).
pub struct ToolRun {
    pin: crate::policy::ToolPin,
    continuation: crate::policy::Continuation,
    pub id: u64,
    /// The tool's id.
    pub tool: &'static str,
    snap: Snapshot<'static>,
    params: Value,
    capture_inputs: bool,
}

#[cfg(not(target_arch = "wasm32"))]
/// What a [`ToolRun`] made, for [`tool_complete`].
pub struct ToolDone {
    inputs: Vec<rustgis_data::provenance::Fingerprint>,
    pub(crate) result: Result<rustgis_analysis::ToolResult, String>,
    full_ids: FullIds,
    /// The coordinate systems its thread converted through ([`crate::PendingRun::crs_converted`]).
    crs_converted: Vec<(String, String)>,
    /// And those it asked for ([`crate::PendingRun::crs_used`]).
    crs_used: Vec<(String, String)>,
}

#[cfg(not(target_arch = "wasm32"))]
impl ToolRun {
    /// Reads the tool's inputs and runs it, blocking until it ends; `control` stops it and counts
    /// its progress (see [`rustgis_analysis::control`]).
    pub fn run(self, control: &std::sync::Arc<rustgis_analysis::control::Control>) -> ToolDone {
        // The worker thread does not inherit the admitting thread's file policy.
        rustgis_data::open_guard::with_guard(self.continuation.open_guard(), || self.run_guarded(control))
    }

    fn run_guarded(self, control: &std::sync::Arc<rustgis_analysis::control::Control>) -> ToolDone {
        let captured = self.capture_inputs.then(rustgis_data::provenance::Capture::start);
        let ToolRun { pin, continuation, snap, params, .. } = self;
        let spec = pin.spec();
        let name = spec.name;
        if let Err(e) = continuation.check() {
            return ToolDone {
                inputs: Vec::new(),
                result: Err(e),
                full_ids: FullIds::new(),
                crs_converted: Vec::new(),
                crs_used: Vec::new(),
            };
        }
        if control.is_cancelled() {
            return ToolDone {
                inputs: Vec::new(),
                result: Err(ErrorCode::OperationCancelled.message(format!("{name} was cancelled before it started"))),
                full_ids: FullIds::new(),
                crs_converted: Vec::new(),
                crs_used: Vec::new(),
            };
        }
        // Reading and converting the inputs stops on Cancel too, as the tool does: the
        // conversions look at the run's control (`rustgis_data::progress`), and a conversion's
        // refusal isn't taken for a place that can't be held when it is a Cancel.
        let _probe = rustgis_analysis::control::install_progress(Some(control.clone()));
        let current = continuation.clone();
        let still = std::sync::Arc::new(move || current.check().is_ok()) as crate::render::rustgis_tiles::cache::Still;
        // A bug in reading the inputs, like one in a tool, must not take the app down.
        let mut done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            rustgis_data::raster::crs::on_worker(|| {
                crate::render::rustgis_tiles::cache::with_still(still, || {
                    let inputs = match inputs_of(snap, Some(spec), &params, tiled_for(&pin)) {
                        // Its own thread: an overview still being read is waited for here.
                        Ok(inputs) => MapInputs { waits: true, ..inputs },
                        // A Cancel while the inputs are read names the tool, as one while it runs does.
                        Err(_) if control.is_cancelled() => {
                            let result =
                                Err(ErrorCode::OperationCancelled.message(format!("{name} was cancelled while it read its inputs")));
                            return ToolDone {
                                inputs: Vec::new(),
                                result,
                                full_ids: FullIds::new(),
                                crs_converted: Vec::new(),
                                crs_used: Vec::new(),
                            };
                        }
                        Err(e) => {
                            return ToolDone {
                                inputs: Vec::new(),
                                result: Err(e),
                                full_ids: FullIds::new(),
                                crs_converted: Vec::new(),
                                crs_used: Vec::new(),
                            };
                        }
                    };
                    let mut result = pin.run(&inputs, &params, control, &|| continuation.check());
                    if let Ok(r) = &mut result {
                        let (messages, losses) = inputs.said();
                        r.messages.extend(messages);
                        r.losses.extend(losses);
                        inputs.stamp_findings(r);
                    }
                    if let Err(e) = result.as_mut().map_or(Ok(()), |r| inputs.hold_results(r)) {
                        result = Err(hold_error(name, control, e));
                    }
                    ToolDone {
                        inputs: Vec::new(),
                        result,
                        full_ids: inputs.take_full_ids(),
                        crs_converted: Vec::new(),
                        crs_used: Vec::new(),
                    }
                })
            })
        }))
        .unwrap_or_else(|payload| ToolDone {
            inputs: Vec::new(),
            result: Err(crate::bug(name, payload.as_ref())),
            full_ids: FullIds::new(),
            crs_converted: Vec::new(),
            crs_used: Vec::new(),
        });
        done.inputs = captured.as_ref().map_or_else(Vec::new, rustgis_data::provenance::Capture::inputs);
        // What it converted through on this thread, for the loss of `gp.finish` that applies it.
        done.crs_converted = rustgis_data::raster::crs::take_approximated();
        done.crs_used = rustgis_data::raster::crs::take_used();
        done
    }
}

#[cfg(not(target_arch = "wasm32"))]
/// Starts a run of a built-in tool on the active map, as `gp.run` would run it, to go on another
/// thread: its parameters checked and what it reads of the session taken now (cheaply: the
/// features and pixels are shared), its files and streamed layers read on that thread. The run's
/// result goes to [`tool_complete`], then `gp.finish {"id"}` applies it with undo and history; a
/// layer edited meanwhile is handled as for a plugin tool. Plugin tools start with
/// [`plugin_start`].
pub fn tool_start(s: &mut Session, tool: &str, params: &Value) -> Result<ToolRun, String> {
    let op = admitted_saying(s, tool, params)?;
    let continuation = s.tool_continuation(&op)?;
    let crate::policy::ToolOp { pin, params: resolved, .. } = op.op();
    let pin = pin.clone();
    let resolved = resolved.clone();
    let spec = pin.spec();
    if pin.plugin().is_some() {
        return Err(format!("no built-in or suite tool '{tool}'"));
    }
    let read = read_layers(s, spec, &resolved);
    s.next_pending = s.next_pending.wrapping_add(1);
    let id = s.next_pending;
    let recorded_params = recorded(Some(spec), params.clone());
    let full_ids = FullIds::new();
    s.plugin_runs.push(StartedRun {
        continuation: continuation.clone(),
        id,
        name: spec.name.to_string(),
        tool: spec.id.to_string(),
        params: recorded_params,
        t0: now_ms(),
        full_ids,
        read,
        map: (s.map().instance_id(), s.map().name.clone()),
    });
    // A run that never completes is dropped eventually.
    if s.plugin_runs.len() > MAX_ASYNC_RUNS {
        s.plugin_runs.remove(0);
    }
    Ok(ToolRun {
        id,
        tool: spec.id,
        snap: Snapshot::owned(s),
        params: resolved,
        pin,
        continuation,
        capture_inputs: s.capture_project_inputs(),
    })
}

#[cfg(not(target_arch = "wasm32"))]
/// Whether a run from [`tool_start`] still waits for its result: opening or creating a project
/// drops the runs of the previous one.
pub fn tool_waiting(s: &Session, id: u64) -> bool {
    plugin_waiting(s, id)
}

#[cfg(not(target_arch = "wasm32"))]
/// Forgets a run from [`tool_start`] that won't complete (its thread couldn't start).
pub fn tool_abandon(s: &mut Session, id: u64) {
    plugin_abandon(s, id);
}

#[cfg(not(target_arch = "wasm32"))]
/// Finishes a run from [`tool_start`] with what [`ToolRun::run`] made: `gp.finish {"id"}` then
/// applies it like `gp.run` would, with undo and history.
pub fn tool_complete(s: &mut Session, id: u64, done: ToolDone) -> Result<(), String> {
    complete(s, id, done.result, Some(done.full_ids))?;
    if let Some(run) = s.pending.iter_mut().find(|run| run.id == id) {
        run.inputs = done.inputs;
        run.crs_converted = done.crs_converted;
        run.crs_used = done.crs_used;
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
/// A tool's run made ahead on a copy of the session, for a model or script the app runs on a
/// thread of its own ([`super::workflows::ahead_on_copy`]): what it read and what it made, for
/// the run here to take instead of running the tool again.
pub(crate) struct ToolAhead {
    pin: crate::policy::ToolPin,
    params: Value,
    read: Snapshot<'static>,
    /// The view's extent, when the tool asked for it.
    view: Option<Option<rustgis_geom::Extent>>,
    result: Result<rustgis_analysis::ToolResult, String>,
    full_ids: FullIds,
    millis: u64,
    /// The credits of the layers it read, which its outputs keep ([`Ran::credits`]).
    credits: Vec<String>,
    /// Runtime identities of successfully installed outputs on the worker, in return order.
    grid_outputs: Vec<rustgis_map::Layer>,
    /// The coordinate systems the run converted through, for the loss of the run that takes it.
    crs_converted: Vec<(String, String)>,
    /// And those it asked for, as a background run's (`crate::PendingRun::crs_used`).
    crs_used: Vec<(String, String)>,
}

#[cfg(not(target_arch = "wasm32"))]
/// A script's prepared operations in execution order. Table edits retain their output rows,
/// so following tools see the same storage when the live script takes the edits.
pub(crate) enum RanAhead {
    Tool(Box<ToolAhead>),
    Table(Box<super::edit::ScriptTableEdit>),
    Read(ScriptRead),
}

#[cfg(not(target_arch = "wasm32"))]
/// A read-only or layer-creating command's prepared result, replayed by its ordinary admitted handler.
pub(crate) struct ScriptRead {
    command: &'static str,
    params: Value,
    value: Box<dyn std::any::Any + Send>,
    /// Worker-created `(map, layer id, instance)` identities installed by this read during recording.
    created_layers: Vec<(u64, u32, u64)>,
    /// The task step whose query this is ([`keep_step_query`]).
    step: Option<usize>,
}

#[cfg(not(target_arch = "wasm32"))]
/// Keeps a typed worker result in prefix order for the live command's authorized replay.
pub(crate) fn record_read<T: Send + 'static>(s: &mut Session, command: &'static str, params: &Value, value: T) {
    record_read_with_layers(s, command, params, value, Vec::new());
}

#[cfg(not(target_arch = "wasm32"))]
/// Keeps a typed worker result and any worker-created layer identities it installed during
/// recording, so later script steps can bind to the replayed layer over its shared row storage.
pub(crate) fn record_read_with_layers<T: Send + 'static>(
    s: &mut Session,
    command: &'static str,
    params: &Value,
    value: T,
    created_layers: Vec<(u64, u32, u64)>,
) {
    if let Some(Ahead::Recording(ran)) = &mut s.tools_ahead {
        ran.push(RanAhead::Read(ScriptRead { command, params: params.clone(), value: Box::new(value), created_layers, step: None }));
    }
}

#[cfg(not(target_arch = "wasm32"))]
/// How many results the copy has recorded so far.
pub(crate) fn recorded_len(s: &Session) -> usize {
    match &s.tools_ahead {
        Some(Ahead::Recording(ran)) => ran.len(),
        _ => 0,
    }
}

#[cfg(not(target_arch = "wasm32"))]
/// Marks the query task step `step` recorded since the copy had `since` results, so it is kept by
/// step ([`RanAheads::sql_steps`]) as a prepared one is: a tool before it that isn't taken then
/// doesn't send the query back to the window (#5670). Returns the bytes its rows hold.
pub(crate) fn keep_step_query(s: &mut Session, since: usize, step: usize) -> usize {
    let Some(Ahead::Recording(ran)) = &mut s.tools_ahead else { return 0 };
    let Some(RanAhead::Read(read)) = ran.get_mut(since..).and_then(<[RanAhead]>::last_mut) else { return 0 };
    let Some(query) = read.value.downcast_ref::<super::layer::PreparedSql>() else { return 0 };
    read.step = Some(step);
    query.materialized_bytes()
}

#[cfg(not(target_arch = "wasm32"))]
/// A replayed read must consume its recorded result, never recompute after a mismatch.
/// Past the recorded prefix, return no result so the caller's normal execution guard applies.
pub(crate) fn take_read<T: 'static>(s: &mut Session, command: &str, params: &Value) -> Result<Option<T>, String> {
    let Some(Ahead::Taking(ran, _, _, _)) = &mut s.tools_ahead else { return Ok(None) };
    let mismatch = || "the script's prepared read changed: run the script again".to_string();
    let Some(next) = ran.pop_front() else { return Ok(None) };
    let RanAhead::Read(next) = next else { return Err(mismatch()) };
    if next.command != command || next.params != *params {
        return Err(mismatch());
    }
    next.value.downcast::<T>().map(|value| Some(*value)).map_err(|_| mismatch())
}

#[cfg(not(target_arch = "wasm32"))]
/// Records the live map identity created when a replayed read creates a new map (such as a
/// geographic SQL result added from an Engineering map), so follow-up script steps match it (#4846).
pub(super) fn bind_replayed_map(s: &mut Session, worker_map: u64, live_map: u64) {
    if worker_map != live_map
        && let Some(Ahead::Taking(_, _, _, map_bindings)) = &mut s.tools_ahead
    {
        map_bindings.insert(worker_map, live_map);
    }
}

#[cfg(not(target_arch = "wasm32"))]
/// Whether `live_map` matches `worker_map` during script replay: the same map, or a live map
/// bound when a replayed read created a new map for it (#4846).
pub(super) fn replayed_map_matches(s: &Session, worker_map: u64, live_map: u64) -> bool {
    worker_map == live_map
        || matches!(&s.tools_ahead, Some(Ahead::Taking(_, _, _, map_bindings)) if map_bindings.get(&worker_map) == Some(&live_map))
}

#[cfg(not(target_arch = "wasm32"))]
/// Records the live `(layer_id, instance)` allocated when a replayed read installs a layer created
/// on the worker copy, so follow-up script steps match even when unrelated layers shifted IDs.
pub(super) fn bind_replayed_layer(s: &mut Session, map: u64, worker_layer: u32, worker_instance: u64, live_layer: u32, live_instance: u64) {
    if let Some(Ahead::Taking(_, _, bindings, _)) = &mut s.tools_ahead {
        bindings.insert((map, worker_layer, worker_instance), (live_layer, live_instance));
    }
}

#[cfg(not(target_arch = "wasm32"))]
/// Whether a live `(live_layer, live_instance)` matches a worker-created layer identity during
/// script replay: exact live binding when a replayed read installed it, or same layer id for
/// worker-created tool outputs. Existing layers never match here.
pub(super) fn replayed_layer_matches(
    s: &Session,
    map: u64,
    worker_layer: u32,
    worker_instance: u64,
    live_layer: u32,
    live_instance: u64,
) -> bool {
    let Some(Ahead::Taking(_, created, bindings, _)) = &s.tools_ahead else { return false };
    if let Some(&(bound_layer, bound_instance)) = bindings.get(&(map, worker_layer, worker_instance)) {
        return bound_layer == live_layer && bound_instance == live_instance;
    }
    worker_layer == live_layer && created.contains(&(map, worker_layer, worker_instance))
}

#[cfg(not(target_arch = "wasm32"))]
/// The tools of a model or script run ahead: recorded on the copy, then taken in order by the run
/// here.
pub(crate) enum Ahead {
    Recording(Vec<RanAhead>),
    Taking(
        std::collections::VecDeque<RanAhead>,
        std::collections::HashSet<(u64, u32, u64)>,
        std::collections::HashMap<(u64, u32, u64), (u32, u64)>,
        std::collections::HashMap<u64, u64>,
    ),
}

#[cfg(not(target_arch = "wasm32"))]
/// What a model's or script's run on a copy of the session stops at, as its run here does them: a
/// tool that writes files (which would be written twice), a plugin tool (a plugin's program may do
/// more than hand back its layers, so it runs once, where the user ran it), and a script's line that may reach outside the session. A
/// GeoLibre tool runs ahead like a built-in one (#1562): the outputs it declares are written to a
/// scratch folder of its own and handed back, so the run here takes the result instead of running
/// it again, and Cancel stops its program. (The runner is trusted like any program the user
/// installs: a tool asked to write elsewhere through its parameters would, and would again if its
/// result isn't taken.)
pub(crate) const NOT_AHEAD: &str = "runs where the model or script runs";

#[cfg(not(target_arch = "wasm32"))]
/// A file a batch read on a copy of the session ([`super::workflows::ahead_on_copy`]), for the
/// batch's run here to take instead of reading it again.
pub(crate) struct FileAhead {
    path: std::path::PathBuf,
    /// The file's size and modification time when it was read: one changed since is read again.
    stamp: Option<(u64, std::time::SystemTime)>,
    read: Result<(Dataset, rustgis_data::ReadReport), String>,
}

#[cfg(not(target_arch = "wasm32"))]
/// A file's size and modification time, when the system gives them.
fn file_stamp(path: &std::path::Path) -> Option<(u64, std::time::SystemTime)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()?))
}

#[cfg(not(target_arch = "wasm32"))]
/// The files a batch of a model or script run ahead read: recorded on the copy, then taken in
/// order by the run here.
pub(crate) enum FilesAhead {
    Recording(Vec<FileAhead>),
    Taking(std::collections::VecDeque<FileAhead>),
}

#[cfg(not(target_arch = "wasm32"))]
/// What a model's or script's run on a copy of the session made: its tools' runs and the files
/// its batches read, in order.
pub(crate) struct RanAheads {
    tools: Vec<RanAhead>,
    /// Worker-created (map, layer id, instance) identities; live replay creates fresh Layers
    /// over their verified recorded rows. Existing layers never receive this exception.
    created_layers: std::collections::HashSet<(u64, u32, u64)>,
    files: Vec<FileAhead>,
    zones: Vec<super::imagery::ZoneMeans>,
    points: Vec<super::imagery::PointRead>,
    models: Vec<super::workflows::ModelAhead>,
    // The copy's initial project can outlive history while queued or waiting to replay.
    pub(crate) retained: Option<crate::undo_memory::ReadRows>,
    /// Selection effects and inner reads keep the parent admission through live replay.
    pub(crate) selection_admission: Option<(u64, std::sync::Arc<std::sync::atomic::AtomicU64>)>,
    grids: Vec<crate::image_grid::Prepared>,
    geocodes: Vec<super::geocode::Answered>,
    searches: Vec<super::stac::Answered>,
    /// `layer.addSql` queries by script line or task step: those prepared past the copy-ahead
    /// prefix (#4846), and a task's own that the copy ran (#5670).
    pub(crate) sql_steps: std::collections::VecDeque<(usize, super::layer::PreparedSql)>,
    /// The task or notebook run ahead, its name and content as they were then (#5670): changed by
    /// the time it lands, it is refused.
    pub(crate) item: Option<(String, Value)>,
}

#[cfg(not(target_arch = "wasm32"))]
impl RanAheads {
    /// Builds a script-ahead payload holding only prepared `layer.addSql` queries (when no
    /// copy-ahead prefix ran before them, #4846).
    pub(crate) fn from_sql_steps(sql_steps: std::collections::VecDeque<(usize, super::layer::PreparedSql)>) -> Self {
        Self {
            tools: Vec::new(),
            created_layers: std::collections::HashSet::new(),
            files: Vec::new(),
            zones: Vec::new(),
            points: Vec::new(),
            models: Vec::new(),
            retained: None,
            selection_admission: None,
            grids: Vec::new(),
            geocodes: Vec::new(),
            searches: Vec::new(),
            sql_steps,
            item: None,
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
/// Pops the prepared `layer.addSql` result recorded for script `line`, if it is next (#4846).
pub(crate) fn take_script_sql(s: &mut Session, line: usize) -> Option<super::layer::PreparedSql> {
    s.sql_ahead.front().is_some_and(|(n, _)| *n == line).then(|| s.sql_ahead.pop_front().map(|(_, p)| p)).flatten()
}

#[cfg(not(target_arch = "wasm32"))]
/// Runs `run` taking the tools `ran` ahead: each one whose inputs are still the same as the run
/// ahead read them is taken; from the first that isn't, the tools run here. A batch takes the
/// files read ahead the same way. Restored on every path, a panic included (raised again), so no
/// later run takes them.
pub(crate) fn taking<T>(s: &mut Session, ran: RanAheads, run: impl FnOnce(&mut Session) -> T) -> T {
    let _retained = ran.retained;
    let previous_admission = s.selection_admission.clone();
    if ran.selection_admission.is_some() {
        s.selection_admission = ran.selection_admission;
    }
    s.tools_ahead =
        Some(Ahead::Taking(ran.tools.into(), ran.created_layers, std::collections::HashMap::new(), std::collections::HashMap::new()));
    s.files_ahead = Some(FilesAhead::Taking(ran.files.into()));
    s.grids_ahead = Some(crate::image_grid::Ahead::taking(ran.grids));
    s.zones_ahead = Some(super::imagery::ZonesAhead::Taking(ran.zones.into()));
    s.points_ahead = Some(super::imagery::PointsAhead::Taking(ran.points.into()));
    s.models_ahead = Some(super::workflows::ModelsAhead::Taking(ran.models.into()));
    s.sql_ahead = ran.sql_steps;
    s.geocodes_ahead = Some(super::geocode::Ahead::Taking(ran.geocodes.into()));
    s.searches_ahead = Some(super::stac::Ahead::Taking(ran.searches.into()));
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(s)));
    s.tools_ahead = None;
    s.files_ahead = None;
    s.zones_ahead = None;
    s.points_ahead = None;
    s.models_ahead = None;
    s.sql_ahead.clear();
    s.selection_admission = previous_admission;
    s.grids_ahead = None;
    s.geocodes_ahead = None;
    s.searches_ahead = None;
    r.unwrap_or_else(|p| std::panic::resume_unwind(p))
}

#[cfg(not(target_arch = "wasm32"))]
/// What a copy of the session recorded ([`Ahead::Recording`], [`FilesAhead::Recording`]), taken.
pub(crate) fn ran_ahead(s: &mut Session) -> RanAheads {
    let tools = match s.tools_ahead.take() {
        Some(Ahead::Recording(ran)) => ran,
        _ => Vec::new(),
    };
    // Outputs were captured when installed, before a following step could remove them.
    // Their worker identities must survive until live replay reaches those steps too.
    let created_layers = tools
        .iter()
        .flat_map(|ran| match ran {
            RanAhead::Tool(tool) => {
                tool.grid_outputs.iter().map(|layer| (tool.read.map.instance_id(), layer.id, layer.instance_id())).collect::<Vec<_>>()
            }
            RanAhead::Read(read) => read.created_layers.clone(),
            RanAhead::Table(_) => Vec::new(),
        })
        .collect();
    let files = match s.files_ahead.take() {
        Some(FilesAhead::Recording(read)) => read,
        _ => Vec::new(),
    };
    let zones = match s.zones_ahead.take() {
        Some(super::imagery::ZonesAhead::Recording(read)) => read,
        _ => Vec::new(),
    };
    let points = match s.points_ahead.take() {
        Some(super::imagery::PointsAhead::Recording(read)) => read,
        _ => Vec::new(),
    };
    let models = match s.models_ahead.take() {
        Some(super::workflows::ModelsAhead::Recording(models)) => models,
        _ => Vec::new(),
    };
    let grids = match s.grids_ahead.take() {
        Some(crate::image_grid::Ahead::Recording(read)) => read,
        _ => Vec::new(),
    };
    let geocodes = match s.geocodes_ahead.take() {
        Some(super::geocode::Ahead::Recording(answers)) => answers,
        _ => Vec::new(),
    };
    let searches = match s.searches_ahead.take() {
        Some(super::stac::Ahead::Recording { answers, .. }) => answers,
        _ => Vec::new(),
    };
    let mut sql_steps = std::collections::VecDeque::new();
    let tools = tools
        .into_iter()
        .filter_map(|ran| match ran {
            RanAhead::Read(ScriptRead { step: Some(step), value, .. }) => {
                sql_steps.extend(value.downcast::<super::layer::PreparedSql>().ok().map(|query| (step, *query)));
                None
            }
            ran => Some(ran),
        })
        .collect();
    RanAheads {
        tools,
        created_layers,
        files,
        zones,
        points,
        models,
        grids,
        geocodes,
        searches,
        retained: None,
        selection_admission: s.selection_admission.clone(),
        sql_steps,
        item: None,
    }
}

#[cfg(not(target_arch = "wasm32"))]
/// Reads a batch's input file: on a copy of the session, recorded for the run here
/// ([`FilesAhead::Recording`]); there, the copy's read of it when it is the next one taken and
/// the file hasn't changed since (its size and modification time), else read here, as are the
/// rest (whose tools then run here too, on what is read now).
fn read_batch_file(s: &mut Session, path: &std::path::Path) -> Result<(Dataset, rustgis_data::ReadReport), String> {
    if let Some(FilesAhead::Taking(files)) = &mut s.files_ahead {
        match files.pop_front() {
            Some(next) if next.path == path && next.stamp.is_some() && next.stamp == file_stamp(path) => return next.read,
            _ => s.files_ahead = None,
        }
    }
    let stamp = file_stamp(path);
    let read = rustgis_data::io::read_path(path).map_err(|e| e.to_string());
    // The dataset's rows are shared with the copy's layer, not copied.
    if let Some(FilesAhead::Recording(files)) = &mut s.files_ahead {
        files.push(FileAhead { path: path.to_path_buf(), stamp, read: read.clone() });
    }
    read
}

#[cfg(not(target_arch = "wasm32"))]
/// The next tool run ahead, if it is this one on the same inputs: its result, the streamed rows
/// it read whole and how long it took. Any other drops the rest, which came after it.
fn take_ahead(s: &mut Session, pin: &crate::policy::ToolPin, params: &Value) -> Option<Box<ToolAhead>> {
    let Some(Ahead::Taking(ran, _, _, _)) = &mut s.tools_ahead else {
        crate::image_grid::invalidate_script_grids(s);
        return None;
    };
    let Some(next) = ran.pop_front() else {
        s.tools_ahead = None;
        crate::image_grid::invalidate_script_grids(s);
        return None;
    };
    let RanAhead::Tool(next) = next else {
        s.tools_ahead = None;
        crate::image_grid::invalidate_script_grids(s);
        return None;
    };
    let now = Snapshot::of(s);
    let view = next.view.is_none_or(|v| v == view_extent(&now));
    if next.pin == *pin && next.params == *params && view && same_read(&next.read, &now) {
        #[cfg(test)]
        {
            s.tools_taken += 1;
        }
        return Some(next);
    }
    s.tools_ahead = None;
    crate::image_grid::invalidate_script_grids(s);
    None
}

#[cfg(not(target_arch = "wasm32"))]
/// Whether a tool reading `now` reads what it read in `was`: the same layers with the same rows
/// (for a streamed layer read whole, the same source), selections, rasters and projection, the
/// same tables and environment.
fn same_read(was: &Snapshot, now: &Snapshot) -> bool {
    let layer = |a: &rustgis_map::Layer, b: &rustgis_map::Layer| {
        let rows = match (&a.source, &b.source) {
            // Read whole from its source, unless it has a selection (rows of the window).
            (Some(x), Some(y)) if a.selection.is_empty() => x.same_opening(y) && a.dataset.fields == b.dataset.fields,
            (None, None) => Read::unchanged(&a.dataset, &b.dataset),
            _ => false,
        } && a.selection == b.selection;
        let raster = match (&a.raster, &b.raster) {
            (Some(x), Some(y)) => {
                x.path == y.path
                    && match (x.preview_ok("tracking the tool input allocation"), y.preview_ok("tracking the tool input allocation")) {
                        (Some(p), Some(q)) => std::sync::Arc::ptr_eq(p, q),
                        (None, None) => true,
                        _ => false,
                    }
            }
            (None, None) => true,
            _ => false,
        };
        a.id == b.id && a.name == b.name && a.definition_query == b.definition_query && rows && raster
    };
    let (m, n) = (&was.map, &now.map);
    m.layers.len() == n.layers.len()
        && m.layers.iter().zip(&n.layers).all(|(a, b)| layer(a, b))
        && m.projection == n.projection
        && was.tables.len() == now.tables.len()
        && was.tables.iter().zip(now.tables.iter()).all(|(a, b)| {
            a.id == b.id
                && a.selection == b.selection
                && a.definition_query == b.definition_query
                && Read::unchanged(&a.dataset, &b.dataset)
        })
        && was.env == now.env
}

/// The view's longitude/latitude extent, as a tool asks for it ([`Inputs::view_extent`]): the
/// globe shows the whole Earth (the camera's flat extent means nothing there).
fn view_extent(snap: &Snapshot) -> Option<rustgis_geom::Extent> {
    if snap.map.projection.is_globe() {
        return Some(rustgis_geom::Extent::new(-180.0, -90.0, 180.0, 90.0));
    }
    Some(super::workspace::view_extent_of(&snap.map, snap.view_size)).filter(|e| !e.is_empty())
}

/// Fits a background run's result to edits made while it ran: its layer is the one it read,
/// whatever its name now; a selection of a layer that changed, or of a streamed layer whose
/// window moved, selects the same features (by id) where they now are; and an update of a layer
/// that changed, which would discard those edits, or of one removed, is refused. A streamed
/// layer it read whole is fitted by [`fit_to_windows`].
fn fit_to_changes(
    s: &Session,
    res: &mut Result<rustgis_analysis::ToolResult, String>,
    tool: &str,
    read: &std::collections::HashMap<String, Read>,
    full_ids: &FullIds,
    keeps: bool,
) {
    let Ok(r) = res else { return };
    let (Output::Selection { layer, .. } | Output::SelectionBitmap { layer, .. } | Output::Update { layer, .. }) = &mut r.output else {
        return;
    };
    let key = layer.to_ascii_lowercase();
    let Some(was) = read.get(&key) else { return };
    // The layer it read, by id: renamed perhaps, but not another of the same name.
    let Some(now) = s.map().layer(was.id) else {
        *res = Err(format!("{layer} was removed while {tool} ran"));
        return;
    };
    // Another layer with its id (on a map that took the name of the one it ran on), the layer
    // relinked to another table of its file, or its features numbered anew (the ids it read can be
    // other features' now), isn't it.
    if now.instance_id() != was.instance
        || now.dataset.source != was.source
        || now.linked_table() != was.table.as_deref()
        || now.replacement_revision() != was.replacement
    {
        *res = Err(format!("{layer} was removed or replaced while {tool} ran"));
        return;
    }
    layer.clone_from(&now.name);
    if Read::unchanged(&was.dataset, &now.dataset) {
        return;
    }
    // A selection of what it read whole (rows of the whole source) is fitted to the layer later,
    // loaded since or not. A layer still streamed has rows that follow the view: an update of it
    // is checked there too.
    let streamed = was.streamed && now.is_streamed();
    match &mut r.output {
        Output::Selection { .. } | Output::SelectionBitmap { .. } if was.streamed && full_ids.contains_key(&key) => {}
        // Only a run reading a streamed layer in pieces gives one, fitted later: as rows otherwise.
        Output::SelectionBitmap { layer, rows } => {
            r.output = Output::Selection { layer: std::mem::take(layer), rows: rows.to_vec() };
            fit_to_changes(s, res, tool, read, full_ids, keeps);
        }
        Output::Selection { rows, .. } => {
            let ids: std::collections::HashSet<u64> = rows.iter().filter_map(|r| was.dataset.features.row(*r)).map(|f| f.id()).collect();
            *rows = now.dataset.features.rows().enumerate().filter(|(_, f)| ids.contains(&f.id())).map(|(i, _)| i).collect();
            let gone = ids.len().saturating_sub(rows.len());
            if gone > 0 {
                let place = if now.is_streamed() { "outside the part of it read for the view" } else { "deleted" };
                // As [`say_missing_selected`]: Add and Remove leave them as they were (#4595).
                let outcome = if keeps && now.is_streamed() { "so they are left as they were" } else { "and aren't selected" };
                r.messages.push(format!(
                    "{gone} of the features {tool} selected in {} are no longer there ({place} while it ran) {outcome}",
                    now.name
                ));
            }
        }
        _ if streamed => {}
        // Its rows since then can't be told from edits: they are another copy of the source.
        _ if was.streamed => *res = Err(format!("{} was loaded whole or replaced while {tool} ran; run it again", now.name)),
        _ => *res = Err(format!("{} changed while {tool} ran; run it again", now.name)),
    }
}

/// The layer a result selects in or updates, by lowercase name.
fn output_layer(res: &Result<rustgis_analysis::ToolResult, String>) -> Option<String> {
    match &res.as_ref().ok()?.output {
        Output::Selection { layer, .. } | Output::SelectionBitmap { layer, .. } | Output::Update { layer, .. } => {
            Some(layer.to_ascii_lowercase())
        }
        _ => None,
    }
}

/// A layer a background run read, to tell whether it changed while the run went on.
pub(crate) struct Read {
    /// The layer, by id: renamed perhaps, but not another of the same name.
    id: u32,
    /// Numeric ids may be reused after removal; only this incarnation can receive an update.
    instance: u64,
    /// Its dataset as the run read it: a copy that shares the rows, so taking it costs nothing
    /// however large the layer, and any edit since (which copies the rows held here too) shows.
    /// For a streamed layer, the window in view then.
    dataset: Dataset,
    /// Whether it was read in place from its file, its rows following the view.
    streamed: bool,
    /// Where its data comes from: a layer with the same id and another source is another layer.
    source: Option<String>,
    /// The table of that file it reads: a repair can relink it to another.
    table: Option<String>,
    /// Its contents' replacement revision: a source replaced or reopened, or a table without a key
    /// numbered anew by another definition query, gives the same ids to other features.
    replacement: u64,
}

impl Read {
    /// Loading the same streamed source whole changes its representation, not its origin.
    pub(crate) fn materialized(&self, id: u32, instance: u64, now: &rustgis_map::Layer) -> bool {
        self.id == id
            && self.instance == instance
            && self.streamed
            && !now.is_streamed()
            && now.dataset.source == self.source
            && now.linked_table() == self.table.as_deref()
    }
    /// Retains the same in-memory incarnation and source while names and streamed windows move.
    fn of(l: &rustgis_map::Layer) -> Self {
        Read {
            id: l.id,
            instance: l.instance_id(),
            dataset: l.dataset.clone(),
            streamed: l.is_streamed(),
            source: l.dataset.source.clone(),
            table: l.linked_table().map(String::from),
            replacement: l.replacement_revision(),
        }
    }

    /// Whether `now` is the dataset `was` as it was read: the same rows in memory, and the same
    /// fields, geometry type, coordinate system and source.
    fn unchanged(was: &Dataset, now: &Dataset) -> bool {
        now.features.shares(&was.features)
            && now.fields == was.fields
            && now.geometry_type == was.geometry_type
            && now.crs == was.crs
            && now.crs_incomplete == was.crs_incomplete
            && now.zm_dropped == was.zm_dropped
            && now.source == was.source
    }
}

/// The layers a tool names, as it reads them now, by lowercase name.
fn read_layers(s: &Session, spec: &rustgis_analysis::ToolSpec, resolved: &Value) -> std::collections::HashMap<String, Read> {
    layer_names(Some(spec), resolved)
        .into_iter()
        .filter_map(|n| s.map().layer_by_name(n))
        .map(|l| (l.name.to_ascii_lowercase(), Read::of(l)))
        .collect()
}

/// Whether a tool's selection leaves the selection a feature had when the tool doesn't reach it: Select
/// By Location with the Add or Remove selection type (#4595).
fn keeps_selection(tool: &str, params: &Value) -> bool {
    tool == "selectByLocation" && matches!(super::select::mode(params), super::select::Mode::Add | super::select::Mode::Remove)
}

/// [`fit_to_windows`]'s first step: a selection of a layer read whole, or in pieces, as rows of its
/// window now.
fn fit_to_read(s: &Session, res: &mut Result<rustgis_analysis::ToolResult, String>, full_ids: &FullIds, keeps: bool) {
    let Ok(r) = res else { return };
    let (Output::Selection { layer, .. } | Output::SelectionBitmap { layer, .. }) = &r.output else { return };
    let (Some(full), Some(l)) = (full_ids.get(&layer.to_ascii_lowercase()), s.map().layer_by_name(layer)) else {
        // Rows of the layer as it is: a selection made of a bitmap only by a run in pieces.
        if let Output::SelectionBitmap { layer, rows } = &mut r.output {
            r.output = Output::Selection { layer: std::mem::take(layer), rows: rows.to_vec() };
        }
        return;
    };
    let (rows, wanted, gone) = match &r.output {
        Output::Selection { rows, .. } => rows_by_id(l, rows.iter().map(|&row| full.id(row))),
        Output::SelectionBitmap { rows, .. } => rows_by_id(l, rows.iter_ones().map(|row| full.id(row))),
        _ => return,
    };
    let layer = layer.clone();
    say_missing_selected(l, &layer, wanted, wanted - gone, keeps, &mut r.messages);
    r.output = Output::Selection { layer, rows };
}

/// The rows of `l`'s window now that hold the features `ids` names (`None`: a row without one),
/// how many ids it was given, and how many of those the window doesn't hold. What is held is the
/// window's size, not the selection's or the source's.
fn rows_by_id(l: &rustgis_map::Layer, ids: impl Iterator<Item = Option<u64>>) -> (Vec<usize>, usize, usize) {
    let mut window: std::collections::HashMap<u64, Vec<usize>> = std::collections::HashMap::new();
    for (i, f) in l.dataset.features.rows().enumerate() {
        window.entry(f.id()).or_default().push(i);
    }
    let mut kept = vec![false; l.dataset.features.len()];
    let (mut wanted, mut gone) = (0usize, 0usize);
    for id in ids {
        wanted += 1;
        match id.and_then(|id| window.get(&id)) {
            Some(rows) => rows.iter().for_each(|&w| kept.get_mut(w).into_iter().for_each(|k| *k = true)),
            None => gone += 1,
        }
    }
    (kept.iter().enumerate().filter_map(|(i, k)| k.then_some(i)).collect(), wanted, gone)
}

/// A selection of a streamed layer's features that [`complete`] fits to the layer's window, for
/// `gp.finish` to apply later, when the window may have moved: the layer (by id, live instance and
/// replacement revision when the run read it), a non-owning key for the window's rows it is fitted
/// to, and the ids of the features the run selected, those outside the window included, in the
/// order of its rows and in runs where they are numbered in order ([`IdRuns`]). What fitting it
/// says starts at `said_at` among the result's messages. A layer held whole needs none of this:
/// its rows stay where they are.
pub(crate) struct Fitted {
    layer: u32,
    instance: u64,
    replacement: u64,
    rows: std::sync::Weak<rustgis_data::Table>,
    ids: IdRuns,
    said_at: usize,
    /// Keeps what `ids` holds counted in [`rustgis_data::memory::held`] until applied or evicted.
    _held: rustgis_data::memory::Holding,
}

impl Fitted {
    /// What a result selecting features of a streamed layer is about to be fitted to
    /// ([`fit_to_changes`] and [`fit_to_windows`]): its rows' ids in the layer read whole or in
    /// pieces (`full_ids`), or in the window the run read (`read`). `None` for any other result.
    /// Refused when the ids of its features are more than a budget planned now holds.
    fn of(
        s: &Session,
        result: &Result<rustgis_analysis::ToolResult, String>,
        read: &std::collections::HashMap<String, Read>,
        full_ids: &FullIds,
    ) -> Result<Option<Self>, String> {
        let Ok(r) = result else { return Ok(None) };
        let (Output::Selection { layer, .. } | Output::SelectionBitmap { layer, .. }) = &r.output else { return Ok(None) };
        let key = layer.to_ascii_lowercase();
        let was = read.get(&key);
        let l = match was {
            Some(was) => s.map().layer(was.id).filter(|now| {
                now.instance_id() == was.instance && now.dataset.source == was.source && now.linked_table() == was.table.as_deref()
            }),
            None => s.map().layer_by_name(layer),
        };
        let Some(l) = l.filter(|l| l.is_streamed()) else { return Ok(None) };
        let full = full_ids.get(&key);
        let features = was.map_or(&l.dataset.features, |was| &was.dataset.features);
        let id_of = |row: usize| match full {
            Some(full) => full.id(row),
            None => features.row(row).map(|f| f.id()),
        };
        // Kept until it is applied, within what memory has room for now.
        let kept = rustgis_data::memory::Kept::new();
        let mut ids = IdRuns::default();
        let extended = match &r.output {
            Output::Selection { rows, .. } => ids.extend(rows.iter().filter_map(|&row| id_of(row)), &kept),
            Output::SelectionBitmap { rows, .. } => ids.extend(rows.iter_ones().filter_map(id_of), &kept),
            _ => return Ok(None),
        };
        extended.map_err(|e| format!("{}: {e}", l.name))?;
        let held = rustgis_data::memory::Holding::of(kept.held() as u64);
        let said_at = r.messages.len();
        Ok(Some(Fitted {
            layer: l.id,
            instance: l.instance_id(),
            // As the run read it: a renumbering while it ran is refused by `fit_to_changes`.
            replacement: was.map_or_else(|| l.replacement_revision(), |was| was.replacement),
            rows: l.dataset.features.allocation_key(),
            ids,
            said_at,
            _held: held,
        }))
    }

    /// Fits the selection again to the layer as `gp.finish` finds it: under its name now, and
    /// where its window moved since, its features found again by id, with what fitting says said
    /// of the window now. A layer removed, replaced or renumbered since gets no selection, and its
    /// run an error saying so.
    fn refit(self, s: &Session, result: &mut Result<rustgis_analysis::ToolResult, String>, tool: &str, keeps: bool) {
        let Ok(r) = result else { return };
        let Output::Selection { layer, rows } = &mut r.output else { return };
        let Some(l) = s
            .map()
            .layers
            .iter()
            .find(|l| l.id == self.layer && l.instance_id() == self.instance && l.replacement_revision() == self.replacement)
        else {
            *result = Err(format!("{layer} was removed or replaced after {tool} ran, so nothing is selected: run it again"));
            return;
        };
        layer.clone_from(&l.name);
        if self.rows.ptr_eq(&l.dataset.features.allocation_key()) {
            return;
        }
        r.messages.truncate(self.said_at);
        // Each row of the window now whose feature it selected: its `k`th id is its `k`th row
        // selected. What this holds is the window's size, not the selection's.
        let (found, wanted, gone) = rows_by_id(l, (0..self.ids.rows).map(|k| self.ids.id(k)));
        *rows = found;
        say_missing_selected(l, layer, wanted, wanted - gone, keeps, &mut r.messages);
        keep_drawn_selected(s.scale(), l, layer, rows, keeps, &mut r.messages);
    }
}

/// Reports selected features that aren't in `l`'s current rows (outside a streamed window, or
/// deleted while the tool ran).
fn say_missing_selected(l: &rustgis_map::Layer, layer: &str, wanted: usize, matched: usize, keeps: bool, messages: &mut Vec<String>) {
    let gone = wanted.saturating_sub(matched);
    if gone > 0 {
        // Still streamed: outside the window. Loaded whole since: deleted meanwhile.
        let place = if l.is_streamed() { "are outside the part of it read for the view" } else { "were deleted while it ran" };
        // With Add or Remove they keep the selection they had, so they are left as they were (#4595).
        let outcome = if keeps && l.is_streamed() { "so they are left as they were" } else { "and aren't selected" };
        messages.push(format!("{gone} of the features selected in {layer} {place}, {outcome}"));
    }
}

/// Drops rows from a selection that `l` doesn't draw at `scale` and reports how many were left out.
fn keep_drawn_selected(scale: f64, l: &rustgis_map::Layer, layer: &str, rows: &mut Vec<usize>, keeps: bool, messages: &mut Vec<String>) {
    let drawn = l.drawn_rows(scale);
    let before = rows.len();
    rows.retain(|row| drawn.get(*row).is_none_or(|d| *d));
    let hidden = before - rows.len();
    if hidden > 0 {
        let outcome = if keeps { "so they are left as they were" } else { "and aren't selected" };
        messages.push(format!(
            "{hidden} of the features selected in {layer} aren't drawn (its definition query, time window or display filters hide them), {outcome}"
        ));
    }
}

/// Fits a tool's result to the map: a selection made on the complete streamed source becomes
/// rows of the current window, and a selection leaves out the features the map doesn't draw at its
/// scale (the layer's definition query, time window and display filters; the Select tools read the
/// whole layer). An update from a selection is still
/// refused: it would replace the complete source with just those selected features.
fn fit_to_windows(s: &Session, res: &mut Result<rustgis_analysis::ToolResult, String>, full_ids: &FullIds, keeps: bool) {
    fit_to_read(s, res, full_ids, keeps);
    if let Ok(r) = res
        && let Output::Selection { layer, rows } = &mut r.output
        && let Some(l) = s.map().layer_by_name(layer)
    {
        keep_drawn_selected(s.scale(), l, layer, rows, keeps, &mut r.messages);
    }
    if let Ok(r) = res
        && let Output::Update { layer, .. } = &r.output
        && s.map()
            .layer_by_name(layer)
            .is_some_and(|l| l.is_streamed() && (!l.selection.is_empty() || !full_ids.contains_key(&layer.to_ascii_lowercase())))
    {
        *res = Err(format!("{layer} is read in place from its file; Load All Features (layer.loadAll) before a tool updates it"));
    }
}

/// Applies a finished run stashed by [`external_complete`] or [`plugin_complete`].
fn finish(s: &mut Session, p: &Value) -> CmdResult {
    let id = p.get("id").and_then(Value::as_u64).ok_or("id is required")?;
    let i = s.pending.iter().position(|r| r.id == id).ok_or("no finished run with that id")?;
    s.check_gp_finish(&s.pending[i].continuation, landing(&s.pending[i].result))?;
    // Named once the caller owns the run, so a refusal names no layer of another caller's run.
    let (c, tool) = (s.pending[i].continuation.clone(), s.pending[i].tool.clone());
    s.name_landing(&c, &tool);
    let mut r = s.pending.remove(i);
    if let Some(fitted) = r.fitted.take() {
        let keeps = keeps_selection(&r.tool_id, &r.params);
        fitted.refit(s, &mut r.result, &r.tool, keeps);
    }
    rustgis_data::provenance::record(r.inputs.clone());
    // What its thread converted through is this command's: said after it, as the loss of a
    // missing datum grid said before.
    s.crs_converted_elsewhere.extend(r.crs_converted.iter().cloned());
    s.crs_used_elsewhere.extend(r.crs_used.iter().cloned());
    let c = r.continuation.clone();
    s.resume_gp(&c, landing(&r.result), |s| {
        apply(
            s,
            Ran { name: r.tool, id: r.tool_id, command: None, started: r.started, credits: c.credits.clone() },
            r.params,
            r.result,
            r.millis,
        )
    })?
}

/// What a tool reads of the session: the active map, the standalone tables, the geoprocessing
/// environment and the view's size. A run on the session's own thread borrows them; one on
/// another thread owns a copy taken when it starts, which shares the features and pixels.
struct Snapshot<'a> {
    map: std::borrow::Cow<'a, rustgis_map::Map>,
    tables: std::borrow::Cow<'a, [crate::project::Table]>,
    env: std::borrow::Cow<'a, crate::project::GpEnvironment>,
    /// The map view's size, for its extent.
    view_size: (f64, f64),
    /// The project's coordinate system ([`crate::project::Project::coordinate_system`]): the one
    /// outputs made in longitude/latitude are held in ([`MapInputs::hold_results`]).
    project: Option<Crs>,
    /// The session's kept whole reads ([`super::kept_read`]), shared with the run.
    kept: super::kept_read::KeptRead,
}

impl<'a> Snapshot<'a> {
    /// The session itself, for a run on its thread.
    fn of(s: &'a Session) -> Snapshot<'a> {
        use std::borrow::Cow::Borrowed;
        Snapshot {
            map: Borrowed(s.map()),
            tables: Borrowed(&s.project.tables),
            env: Borrowed(&s.project.gp_env),
            view_size: s.view_size,
            project: s.project.coordinate_system,
            kept: s.kept_read.clone(),
        }
    }

    /// A copy of the session for a run on another thread: cheap, as the features and pixels are
    /// shared.
    #[cfg(not(target_arch = "wasm32"))]
    fn owned(s: &Session) -> Snapshot<'static> {
        use std::borrow::Cow::Owned;
        Snapshot {
            map: Owned(s.map().clone()),
            tables: Owned(s.project.tables.clone()),
            env: Owned(s.project.gp_env.clone()),
            view_size: s.view_size,
            project: s.project.coordinate_system,
            kept: s.kept_read.clone(),
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[path = "zonal_blocks.rs"]
mod zonal_blocks;

/// A tool's inputs on the active map.
struct MapInputs<'a> {
    /// The session as the tool started: its active map and its standalone tables.
    snap: Snapshot<'a>,
    /// The rows of each layer (by lowercase name) the tool runs on: the selection or the
    /// environment's extent.
    rows: std::collections::HashMap<String, Vec<usize>>,
    /// Environment-extent rows by layer, for an input they don't narrow the other uses of
    /// ([`own_extent_rows`]).
    extent_rows: std::collections::HashMap<String, Vec<usize>>,
    /// Streamed layers the tool reads, loaded whole, and copies of layers in another system than
    /// the one it works in, converted ([`work_inputs`]), by lowercase name.
    loaded: std::collections::HashMap<String, Dataset>,
    /// The layers read whole for the run (streamed ones) with features read without their
    /// geometry, a place of theirs having none in longitude/latitude: an update of one is refused,
    /// as the map holds only its window, where such a feature's stored geometry may not be.
    left_out_whole: std::collections::HashSet<String>,
    /// The system the tool works in ([`work_system`]): the one its inputs are given in and its
    /// outputs are made in.
    work: Crs,
    /// The first of its inputs that is a local engineering drawing (#1971), when one is: what the
    /// tool makes from it has no place on the globe either ([`MapInputs::hold_results`]).
    engineering: Option<String>,
    /// Whether the tool is a plugin's, whose results come as GeoJSON that may name no system.
    plugin: bool,
    /// Whether the tool is a GeoLibre tool's, whose results are read back held in the system they
    /// were written in ([`is_geolibre`]).
    geolibre: bool,
    /// The layers (by lowercase name) it reads only the attributes of, read as they are
    /// ([`attributes_only`]).
    unread: std::collections::HashSet<String>,
    /// Import warnings from local file inputs, kept in the tool result and history.
    messages: Vec<String>,
    losses: Vec<LossMessage>,
    /// A suite tool's inputs ([`Tiled::ByPath`]): a preview's file is given by its path while its
    /// overview is still being read (or never landed), never its empty stand-in.
    by_path: bool,
    /// Whether the run may wait for a raster overview still being read: on a tool's own thread
    /// ([`tool_start`]), or where the session waits for reads (the command line, Python). Never
    /// on the desktop's window thread, where a tool run by `gp.run` (the Assistant, MCP, a
    /// plugin, a shortcut) is refused instead (Never hold the window).
    waits: bool,
    #[cfg(not(target_arch = "wasm32"))]
    zonal: Option<zonal_blocks::Source>,
    /// Raster layers read in place from a file on this computer, read again from it for the run
    /// ([`tiled_inputs`]), by lowercase name.
    rasters: std::collections::HashMap<String, std::sync::Arc<rustgis_data::raster::Raster>>,
    /// [`MapInputs::rasters`] counted as held while the run holds them (kept only to be dropped).
    _held: Vec<std::sync::Arc<rustgis_data::memory::Holding>>,
    /// The flat map's projection (its name, the projection and its unit in metres), built the
    /// first time a tool asks for it (Tissot's indicatrix does), once for the run; `None` on the
    /// globe.
    flat: std::cell::OnceCell<Option<(String, rustgis_map::projection::Flat, f64)>>,
    /// The view's longitude/latitude extent, worked out the first time a tool asks for it (it
    /// inverse-projects the view, which most tools never need).
    view: std::cell::OnceCell<Option<rustgis_geom::Extent>>,
    /// The room a file the tool makes has, where it is downloaded ([`Session::download_room`]);
    /// `None` for a file that is written.
    room: Option<super::exports::Room>,
    /// The layer read a piece at a time as the tool asks ([`Inputs::pieces`]), and where what its
    /// read says goes among `messages` and `losses`.
    pieced: Option<(Pieced, (usize, usize))>,
    /// What that read said, once it is read.
    pieced_said: std::cell::RefCell<rustgis_data::loss::Notes>,
    /// The rings around a pole in its pieces, and their features ([`Inputs::pieces_pole_loops`]).
    pieced_loops: std::cell::Cell<Option<(usize, usize)>>,
    /// Compact row-index -> feature-id runs recorded while streaming a pieced selection input.
    pieced_ids: std::cell::RefCell<Option<IdRuns>>,
    /// The one budget of a run reading a layer in pieces ([`Inputs::kept`]), planned when it is
    /// first asked for.
    kept: std::cell::OnceCell<rustgis_data::memory::Kept>,
    /// The tool's display name for notices emitted while converting pieces.
    pieced_tool_name: &'static str,
}

impl MapInputs<'_> {
    /// The run's budget for what it keeps across pieces, planned on first use.
    fn kept_now(&self) -> &rustgis_data::memory::Kept {
        self.kept.get_or_init(rustgis_data::memory::Kept::new)
    }

    /// Feature ids of streamed layers read whole or in pieces, for fitting selections to windows.
    /// The ids of a layer read in pieces are moved out: a second call has none of them.
    fn take_full_ids(&self) -> FullIds {
        let pieced_key = self.pieced.as_ref().map(|(p, _)| p.key.as_str());
        let mut ids: FullIds = self
            .loaded
            .iter()
            .filter(|(k, _)| !k.starts_with('\0') && pieced_key != Some(k.as_str()))
            .map(|(k, d)| (k.clone(), std::sync::Arc::new(LayerIds::Full(d.features.rows().map(|f| f.id()).collect()))))
            .collect();
        if let Some(key) = pieced_key
            && let Some(runs) = self.pieced_ids.take()
        {
            ids.insert(key.to_string(), std::sync::Arc::new(LayerIds::Runs(runs)));
        }
        ids
    }
    /// Stamps what a check found with the layer it read, as this run's snapshot holds it, so the
    /// session can tell later whether the layer still holds what was checked
    /// ([`crate::attention::geometry`]). A layer held in another system than the one the check
    /// worked in was read as a converted copy: its flagged features are fingerprinted again from
    /// the geometry the layer holds, which is what a later look compares.
    fn stamp_findings(&self, result: &mut rustgis_analysis::ToolResult) {
        let Some(findings) = result.findings.as_deref_mut() else { return };
        let layer = self.snap.map.layer_by_name(&findings.input).filter(|layer| !layer.is_raster());
        let converted = layer.is_some_and(|layer| !layer.is_streamed() && self.loaded.contains_key(&findings.input.to_ascii_lowercase()));
        crate::attention::geometry::stamp(findings, layer, converted, self.snap.env.extent.is_some());
    }

    /// What reading the inputs said, as messages and losses, what the layer read a piece at a
    /// time said in its place among them ([`Pieced`]).
    fn said(&self) -> (Vec<String>, Vec<LossMessage>) {
        let (mut messages, mut losses) = (self.messages.clone(), self.losses.clone());
        if let Some((_, (m, l))) = &self.pieced {
            let (mut more, mut lost) = (Vec::new(), Vec::new());
            for note in self.pieced_said.borrow().iter().cloned() {
                match note.loss {
                    Some(code) => lost.push(LossMessage { code, text: note.text }),
                    None => more.push(note.text),
                }
            }
            let (m, l) = ((*m).min(messages.len()), (*l).min(losses.len()));
            messages.splice(m..m, more);
            losses.splice(l..l, lost);
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(source) = &self.zonal {
            let (plain, lost) = tiled_read_said(&[source.note()], "the tool's");
            messages.extend(plain);
            losses.extend(lost);
        }
        (messages, losses)
    }

    /// Marks the layers a tool made as held in the system it worked in ([`MapInputs::work`]),
    /// where their coordinates are, so they aren't taken for longitude/latitude: a layer it made
    /// from scratch starts in longitude/latitude ([`Dataset::held_in`]). A tool that worked in
    /// longitude/latitude leaves them there, unless the project has a coordinate system of its own
    /// (#2032 C3a): they are converted into it and hold it as theirs (`crs`), as a layer drawn in
    /// the project is; one with a place it can't hold stays in longitude/latitude, said. Tables
    /// have no coordinates to hold.
    fn hold_results(&self, result: &mut rustgis_analysis::ToolResult) -> Result<(), String> {
        self.hold_in_work(result)?;
        // A layer made from a local engineering drawing with a place on the globe would put the
        // drawing there (#1971): refused, whatever tool made it.
        let Some(drawing) = &self.engineering else { return Ok(()) };
        let has_geometry =
            |ds: &Dataset| ds.geometry_type != rustgis_data::GeometryType::None || ds.features.rows().any(|f| f.has_geometry());
        let placed = |ds: &Dataset| has_geometry(ds) && ds.coord_crs() != Crs::Engineering;
        // A raster file is told by the system its header names: one that doesn't read as a local
        // engineering drawing's (a GeoTIFF names one as a `LOCAL_CS`) has a place, or none said.
        let drawn = |bytes: &[u8]| rustgis_data::raster::geotiff::names_engineering(std::io::Cursor::new(bytes));
        let made = match &result.output {
            Output::Layer(ds) | Output::Update { dataset: ds, .. } => placed(ds).then_some(ds.name.as_str()),
            Output::Layers(outputs) => outputs.iter().find_map(|o| match o {
                rustgis_analysis::OutputLayer::Vector(ds) if placed(ds) => Some(ds.name.as_str()),
                rustgis_analysis::OutputLayer::Raster { name, bytes, .. } if !drawn(bytes) => Some(name.as_str()),
                _ => None,
            }),
            Output::Selection { .. } | Output::SelectionBitmap { .. } | Output::Table(_) | Output::File { .. } => None,
        };
        match made {
            Some(name) => Err(format!(
                "{drawing} is a local engineering drawing, with no place on the globe, and {name} would have one: run a tool that works in the drawing's own plane"
            )),
            None => Ok(()),
        }
    }

    /// [`MapInputs::hold_results`] without the engineering check: each result held in the
    /// system the run worked in.
    fn hold_in_work(&self, result: &mut rustgis_analysis::ToolResult) -> Result<(), String> {
        // An update writes back into the window the map holds of a streamed layer, which may not
        // have the stored geometry of a feature read without it: refused, rather than lost.
        if let Output::Update { layer, .. } = &result.output
            && self.left_out_whole.contains(&layer.to_ascii_lowercase())
        {
            return Err(format!(
                "{layer} is read in place and has features with a place that can't be given in longitude/latitude, which an update would lose: Load All Features (layer.loadAll) before a tool updates it"
            ));
        }
        // A geocentric system holds no map coordinates: outputs stay in longitude/latitude then.
        let project = self.snap.project.filter(|c| *c != Crs::LonLat && !c.is_geocentric());
        if self.work == Crs::LonLat && project.is_none() {
            return Ok(());
        }
        // The layers kept in longitude/latitude, and why the first was; and those of a drawing's
        // run naming no system, taken in its metres.
        let (mut kept, mut why, mut assumed) = (0usize, None, Vec::new());
        let mut hold = |ds: &mut Dataset| -> Result<(), String> {
            if ds.geometry_type == rustgis_data::GeometryType::None && !ds.features.rows().any(|f| f.has_geometry()) {
                return Ok(());
            }
            match (self.work, project) {
                // A tool that holds what it made in a system of its own (XY Table To Point, in the
                // one its coordinates are given in) keeps it there.
                (Crs::LonLat, _) if ds.held_in != Crs::LonLat => {}
                (Crs::LonLat, Some(p)) => match ds.hold_as(p, Some(p)) {
                    // A Cancel stops the run, which adds nothing.
                    Err(e) if matches!(rustgis_data::DataError::of_conversion(e.clone()), rustgis_data::DataError::Cancelled) => {
                        return Err(e);
                    }
                    Err(e) => {
                        kept += 1;
                        // Its refusal starts with the layer's name, named once here.
                        let reason = e.strip_prefix(&format!("{}: ", ds.name)).unwrap_or(&e).to_string();
                        why.get_or_insert((ds.name.clone(), reason));
                    }
                    Ok(()) => {}
                },
                // A plugin's result in a local engineering drawing's run is in its metres unless it
                // names another system, which it can't hold (#1971).
                (Crs::Engineering, _) => match ds.crs {
                    Some(c) if c != Crs::Engineering => {
                        return Err(format!("{}: {}", ds.name, Crs::Engineering.engineering_mismatch(c).unwrap_or_default()));
                    }
                    given => {
                        if given.is_none() && self.plugin {
                            assumed.push(ds.name.clone());
                        }
                        (ds.held_in, ds.crs) = (Crs::Engineering, Some(Crs::Engineering));
                    }
                },
                // A GeoLibre tool's result is read back held in the system it was written in, which
                // isn't the run's where it staged elsewhere (a raster's system, a UTM zone) or wrote
                // longitude/latitude (Reproject Vector): kept as read (#4645).
                _ if self.geolibre => {}
                (work, _) => ds.held_in = work,
            }
            Ok(())
        };
        match &mut result.output {
            Output::Layer(ds) => hold(ds)?,
            // An update writes into a layer the map has, which keeps its own system.
            Output::Update { dataset: ds, .. } if self.work != Crs::LonLat && ds.geometry_type != rustgis_data::GeometryType::None => {
                ds.held_in = self.work
            }
            Output::Layers(outputs) => {
                for o in outputs {
                    if let rustgis_analysis::OutputLayer::Vector(ds) = o {
                        hold(ds)?;
                    }
                }
            }
            Output::Update { .. } | Output::Selection { .. } | Output::SelectionBitmap { .. } | Output::Table(_) | Output::File { .. } => {}
        }
        if let (Some((name, reason)), Some(p)) = (why, project) {
            let others = match kept {
                1 => String::new(),
                n => format!(" (and {} more layer{})", n - 1, if n == 2 { "" } else { "s" }),
            };
            result.messages.push(format!("{name}{others} is kept in longitude/latitude, not the project's {}: {reason}", p.label()));
        }
        // A plugin's result naming no system in a drawing's run is taken in its metres (#1971).
        if let Some(first) = assumed.first() {
            let others = if assumed.len() > 1 { format!(" and {} more", assumed.len() - 1) } else { String::new() };
            result.losses.push(LossMessage {
                code: rustgis_data::loss::LossCode::AssumedEngineeringCrs,
                text: format!(
                    "{first}{others} named no coordinate system: read as the drawing's local metres (a plugin names ENGINEERING to say so)"
                ),
            });
        }
        Ok(())
    }

    /// The file `file_name` as `make` builds it, within the room a download has: stopped as it
    /// passes the room, and refused in the words a command's download is.
    fn file_within<T>(&self, file_name: &str, make: impl FnOnce(&rustgis_data::capped::Limit) -> Result<T, String>) -> Result<T, String> {
        let limit = rustgis_data::capped::Limit::new(self.room.map_or(usize::MAX, |room| room.bytes));
        make(&limit).map_err(|e| match self.room {
            Some(room) if limit.passed() => room.refusal(file_name),
            _ => e,
        })
    }

    /// The flat map's projection, built on first use.
    fn flat(&self) -> Option<&(String, rustgis_map::projection::Flat, f64)> {
        let map = &self.snap.map;
        self.flat
            .get_or_init(|| {
                (map.projection != rustgis_map::Projection::Globe).then(|| {
                    let flat = map.flat();
                    let to_meter = match &flat {
                        rustgis_map::projection::Flat::Mercator => 1.0,
                        rustgis_map::projection::Flat::Custom(p) => p.to_meter(),
                    };
                    (map.projection.label(), flat, to_meter)
                })
            })
            .as_ref()
    }
}

/// How a tool's inputs read a raster layer read in place from a file on this computer
/// ([`rustgis_map::raster::RasterLayer::tiled`]).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tiled {
    /// From the file, at the finest level the run can hold ([`tiled_inputs`]): a built-in tool's
    /// run, on its own thread or where the caller waits.
    File,
    /// The overview the layer holds, said: a plugin's run, whose inputs are read on the app's
    /// thread.
    Overview,
    /// By its path: a suite tool stages the file itself.
    ByPath,
}

/// How a run of `pin` reads a raster read in place from a file ([`Tiled`]): a plugin reads the
/// overview the layer holds, a suite tool stages the file by its path, a built-in tool reads it.
fn tiled_for(pin: &crate::policy::ToolPin) -> Tiled {
    #[cfg(feature = "geolibre")]
    if pin.resolved().source() == Some(rustgis_geolibre::SOURCE) {
        return Tiled::ByPath;
    }
    if pin.plugin().is_some() { Tiled::Overview } else { Tiled::File }
}

/// The layer names a suite tool (`geolibre`) stages from `params`, by their files' paths.
#[cfg(not(target_arch = "wasm32"))]
fn staged_by_suite<'a>(spec: &rustgis_analysis::ToolSpec, params: &'a Value) -> Result<Vec<&'a str>, String> {
    #[cfg(feature = "geolibre")]
    {
        rustgis_geolibre::staged_names(spec, params)
    }
    #[cfg(not(feature = "geolibre"))]
    {
        let _ = (spec, params);
        Ok(Vec::new())
    }
}

/// Refuses what a plugin's files to write (`saves`) must not be: a file the session reads
/// ([`refuse_own_source`]), one named twice (the second would replace the first), or one of `reads`,
/// the files the same run reads. The plugin writes its own file, so what RustGIS's writers refuse
/// is refused before it gets the path.
#[cfg(not(target_arch = "wasm32"))]
pub(in crate::cmd) fn refuse_bad_saves<'p>(
    s: &Session,
    saves: impl Iterator<Item = &'p std::path::Path>,
    reads: &[&std::path::Path],
) -> Result<(), String> {
    let mut written = Vec::new();
    let mut named: Vec<&std::path::Path> = Vec::new();
    for path in saves {
        refuse_own_source(s, path)?;
        // Two names of one file (hard links) resolve apart: compared by the file itself too.
        if named.iter().any(|earlier| same_file(earlier, path)) {
            return Err("two parameters name the same file to write; choose a different output file".into());
        }
        named.push(path);
        if let Ok(path) = resolved(path) {
            if written.contains(&path) {
                return Err("two parameters name the same file to write; choose a different output file".into());
            }
            // A new file has no identity to compare yet: where the volume ignores case (the
            // macOS and Windows defaults), names that differ only in case are one file (#4368).
            let folded = fold_case(&path);
            if written.iter().any(|earlier| fold_case(earlier) == folded) {
                return Err("two parameters name files to write that differ only in letter case, which macOS and Windows take as one file; choose a different output file".into());
            }
            written.push(path);
        }
        let same = |read: &&std::path::Path| {
            same_file(read, path) || resolved(read).is_ok_and(|read| resolved(path).is_ok_and(|path| path == read))
        };
        if reads.iter().any(same) {
            return Err("destination is a file the run reads; choose a different output file".into());
        }
    }
    Ok(())
}

/// [`inputs_of`] from the session as it is; `tiled` as there.
fn map_inputs<'a>(
    s: &'a Session,
    spec: Option<&rustgis_analysis::ToolSpec>,
    params: &Value,
    tiled: Tiled,
) -> Result<MapInputs<'a>, String> {
    // A plugin writes its own file, so what RustGIS's writers refuse is refused before it gets
    // the path.
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(spec) = spec {
        use rustgis_plugins::manifest::FileMode;
        // The files the run names with this mode.
        let named = |mode: FileMode| {
            spec.params
                .iter()
                .filter(move |p| rustgis_plugins::tools::path_param(spec.id, p.name).is_some_and(|d| d.kind == "file" && d.mode == mode))
                .filter_map(|p| params.get(p.name).and_then(Value::as_str))
                .map(std::path::Path::new)
        };
        refuse_bad_saves(s, named(FileMode::Save), &named(FileMode::Path).collect::<Vec<_>>())?;
    }
    #[cfg(not(target_arch = "wasm32"))]
    if s.on_window_thread
        && s.steps_running > 0
        && tiled == Tiled::File
        && spec.is_some_and(|t| t.id == "zonalStats")
        && let Some(layer) = params.get("raster").and_then(Value::as_str).and_then(|name| s.map().layer_by_name(name))
        && let Ok(input) = super::workflows::Input::of_layer(layer)
        && let Some(reading) = super::in_blocks::project_candidate(&input)
    {
        reading.refused_in_script(s)?;
    }
    inputs_of(Snapshot::of(s), spec, params, tiled).map(|inputs| MapInputs { waits: s.in_place_wait, ..inputs })
}

/// What [`inputs_of`] gathers before the rows: the layers read whole, converted into the system
/// the run works in ([`work_inputs`]), with their messages and losses.
struct Gathered {
    /// Whether an area read was taken for a system the run then didn't work in.
    stale_area: bool,
    full: std::collections::HashMap<String, Dataset>,
    messages: Vec<String>,
    losses: Vec<LossMessage>,
    left_out_whole: std::collections::HashSet<String>,
    work: Crs,
    unread: std::collections::HashSet<String>,
    /// The layer read a piece at a time, and where what its read says goes among `messages` and
    /// `losses`.
    pieced: Option<(Pieced, (usize, usize))>,
    /// The first input in a local engineering system ([`MapInputs::engineering`]).
    engineering: Option<String>,
}

/// [`Gathered`] for a run, an area read allowed when `area`.
fn gather_inputs(snap: &Snapshot<'_>, spec: Option<&rustgis_analysis::ToolSpec>, params: &Value, area: bool) -> Result<Gathered, String> {
    let Streamed { full, said, narrowed, pieced } =
        streamed_inputs_with(&snap.map, spec, params, snap.env.extent.is_some(), Some(&snap.kept), area)?;
    let (mut messages, mut losses) = (Vec::new(), Vec::new());
    // What the piecewise read says goes after what the reads before it said.
    let pieced = pieced.map(|p| {
        let before = said.iter().take(p.said_at);
        let losses = before.clone().filter(|m| m.loss.is_some()).count();
        let at = (p.said_at - losses, losses);
        (p, at)
    });
    for m in said {
        match m.loss {
            Some(code) => losses.push(LossMessage { code, text: m.text }),
            None => messages.push(m.text),
        }
    }
    let mut full = full;
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(spec) = spec.filter(|t| rustgis_analysis::TOOLS.iter().any(|builtin| std::ptr::eq(builtin, *t))) {
        for parameter in spec.params.iter().filter(|p| p.kind == rustgis_analysis::ParamKind::VectorLayers) {
            for name in rustgis_analysis::layer_list(params.get(parameter.name).unwrap_or(&Value::Null))? {
                if vector_file_input(spec, &snap.map, name) && !full.contains_key(name) {
                    let (dataset, report) = rustgis_data::io::read_path(std::path::Path::new(name)).map_err(|e| format!("{name}: {e}"))?;
                    for message in report.messages.prefixed(name) {
                        match message.loss {
                            Some(code) => losses.push(LossMessage { code, text: message.text }),
                            None => messages.push(message.text),
                        }
                    }
                    full.insert(name.to_string(), dataset);
                }
            }
        }
    }
    let mut left_out_whole = std::collections::HashSet::new();
    let planned = work_system(&snap.map, spec, params, &full);
    let (work, unread, engineering) =
        work_inputs(&snap.map, &snap.tables, spec, params, &mut full, &mut messages, &mut losses, &mut left_out_whole)?;
    // Read in its own system, an area-narrowed layer's pieces are what the run works on,
    // unconverted; in any other, the area is read again whole ([`inputs_of`]). Whole-source
    // pieces convert each piece into `work` on the fly instead.
    let stale_area = narrowed
        && (work != planned
            || pieced.as_ref().is_some_and(|(p, _)| {
                matches!(p.source, PiecedSource::Extent(_)) && full.get(&p.key).is_some_and(|ds| !in_work(ds, work))
            }));
    Ok(Gathered { stale_area, full, messages, losses, left_out_whole, work, unread, pieced, engineering })
}

/// A tool given `"selectedOnly": false` (Check Geometry's, as Needs attention's Check again runs
/// it, or Export Features'): its input's selection set aside in the run's copy of the map and
/// tables, so the rows the run gives it
/// ([`Inputs::query_rows`](rustgis_analysis::Inputs::query_rows)) are those the layer's definition
/// query keeps, never the selection's, which the engine reads into one list with the query. The
/// tool reads `selectedOnly` itself. The value is read as the tool reads it (`"false"` is false);
/// one that isn't true or false leaves the selection, and the tool refuses it. The layer's own
/// selection stays as it is.
fn without_selection<'a>(mut snap: Snapshot<'a>, spec: Option<&rustgis_analysis::ToolSpec>, params: &Value) -> Snapshot<'a> {
    let takes = |t: &&rustgis_analysis::ToolSpec| t.params.iter().any(|p| p.name == "selectedOnly");
    let whole =
        spec.filter(takes).and_then(|t| rustgis_analysis::resolve_params(t, params).ok()).and_then(|p| p.get("selectedOnly")?.as_bool())
            == Some(false);
    let Some(input) = params.get("input").filter(|_| whole && declares_layer(spec, "input")) else { return snap };
    // A name is a layer's, else a standalone table's; a number is a table's id.
    let layer = input.as_str().and_then(|name| snap.map.layer_by_name(name));
    if let Some((id, selected)) = layer.map(|l| (l.id, l.selected_count() > 0)) {
        if selected && let Some(layer) = snap.map.to_mut().layer_mut(id) {
            layer.clear_selection();
        }
        return snap;
    }
    let table = match input.as_str() {
        Some(name) => crate::project::find_table(&snap.tables, name),
        None => snap.tables.iter().position(|t| input.as_u64() == Some(u64::from(t.id))),
    };
    if let Some(i) = table.filter(|i| !snap.tables[*i].selection.is_empty()) {
        snap.tables.to_mut()[i].selection.clear();
    }
    snap
}

/// A tool's inputs from what it read of the session: the streamed layers and files it names read
/// whole, and the rows of each layer it runs on. It reads, so a background run does this on its
/// thread. `tiled` says how the raster layers it reads that are read in place from a file on this
/// computer are read ([`Tiled`]).
fn inputs_of<'a>(
    snap: Snapshot<'a>,
    spec: Option<&rustgis_analysis::ToolSpec>,
    params: &Value,
    tiled: Tiled,
) -> Result<MapInputs<'a>, String> {
    let snap = without_selection(snap, spec, params);
    // An input read for another's area alone was read for the system the run plans to work in:
    // when the run falls back to longitude/latitude, where its edges run otherwise, the inputs
    // are read again, that one whole.
    let mut gathered = gather_inputs(&snap, spec, params, true)?;
    if gathered.stale_area {
        // The first reads go before the whole ones are made, so the two don't add up.
        drop(gathered);
        gathered = gather_inputs(&snap, spec, params, false)?;
    }
    let Gathered { full, mut messages, mut losses, left_out_whole, work, unread, mut pieced, engineering, .. } = gathered;
    // A layer read in pieces stands in the inputs empty: what is checked of its rows, whether any is
    // inside the environment's extent and which its definition query shows, is checked of each
    // piece instead ([`MapInputs::pieces`]).
    if let Some((p, _)) = &mut pieced
        && let Some(e) = snap.env.extent
        && let Some((param, target)) = single_input(spec, params)
        && !spec.is_some_and(|t| (reads_whole(t.id, param) && param == "input") || selects_in(t.id, param))
        && snap.map.layer_by_name(target).is_some_and(|l| {
            !l.is_raster() && (l.selection.is_empty() || spec.is_some_and(|t| reads_whole(t.id, param))) && l.id == p.layer
        })
    {
        p.env_extent = Some(e);
    }
    let mut env = match &pieced {
        Some((p, _)) if p.env_extent.is_some() => EnvRows::default(),
        _ => env_inputs(&snap.map, &full, &snap.env, spec, params, &mut messages, &mut losses)?,
    };
    let mut extent_rows = own_extent_rows(&snap.map, spec, params, &mut env.rows);
    let keep_empty: std::collections::HashSet<String> =
        if env.multi_input { env.rows.keys().cloned().collect() } else { Default::default() };
    narrow_to_queries(&snap.map, &snap.tables, spec, params, &full, &mut env.rows, &keep_empty, &mut messages, &mut losses)?;
    if let Some((p, _)) = &pieced {
        env.rows.remove(&p.key);
    }
    if env.multi_input && !env.restricted.is_empty() && !env.selection_used && !env.rows.values().any(|r| !r.is_empty()) {
        return Err(format!("no features of {} are inside the environment's extent", env.restricted.join(", ")));
    }
    let rows = env.rows;
    // Zones that are the classes too: those the layer's definition query keeps, as elsewhere.
    for (key, inside) in &mut extent_rows {
        let Some(kept) = rows.get(key).filter(|_| spec.is_some_and(|t| t.id == "tabulateIntersection")) else { continue };
        let kept: std::collections::HashSet<usize> = kept.iter().copied().collect();
        inside.retain(|row| kept.contains(row));
        if inside.is_empty() {
            return Err(format!("{key}: its definition query hides every feature inside the environment's extent"));
        }
    }
    check_pending_overviews(&snap.map, spec, params, tiled)?;
    #[cfg(not(target_arch = "wasm32"))]
    let mut held = Vec::new();
    #[cfg(not(target_arch = "wasm32"))]
    let zonal_input = if tiled == Tiled::File && spec.is_some_and(|t| t.id == "zonalStats") {
        params.get("raster").and_then(Value::as_str).and_then(|name| snap.map.layer_by_name(name))
    } else {
        None
    };
    #[cfg(not(target_arch = "wasm32"))]
    let (zonal, zonal_handled) = zonal_blocks::prepare(zonal_input, &mut messages, &mut losses)?;
    #[cfg(not(target_arch = "wasm32"))]
    let rasters = tiled_inputs(&snap.map, spec.filter(|_| !zonal_handled), params, tiled, &mut messages, &mut losses, &mut held)?;
    #[cfg(target_arch = "wasm32")]
    let (rasters, held) = (std::collections::HashMap::new(), Vec::new());
    Ok(MapInputs {
        by_path: tiled == Tiled::ByPath,
        waits: false,
        snap,
        rows,
        extent_rows,
        loaded: full,
        work,
        engineering,
        plugin: spec.is_some_and(|t| rustgis_plugins::split_id(t.id).is_some()),
        geolibre: spec.is_some_and(is_geolibre),
        left_out_whole,
        unread,
        messages,
        losses,
        rasters,
        #[cfg(not(target_arch = "wasm32"))]
        zonal,
        _held: held,
        flat: std::cell::OnceCell::new(),
        view: std::cell::OnceCell::new(),
        room: None,
        pieced,
        pieced_said: std::cell::RefCell::new(rustgis_data::loss::Notes::new()),
        pieced_loops: std::cell::Cell::new(None),
        pieced_ids: std::cell::RefCell::new(None),
        kept: std::cell::OnceCell::new(),
        pieced_tool_name: spec.map_or("The tool", |t| t.name),
    })
}

/// Whether `ds` is held in `work`, the system a run works in, so a tool reads it unconverted.
fn in_work(ds: &Dataset, work: Crs) -> bool {
    ds.coord_crs() == work || ds.coord_crs().to(work).is_ok_and(|to| to.is_identity())
}

/// Layer names a tool parameter can identify as a raster input.
fn raster_param_names(kind: rustgis_analysis::ParamKind, value: &Value, tiled: Tiled) -> Option<Vec<&str>> {
    use rustgis_analysis::ParamKind;
    Some(match kind {
        // A name, or (as a suite tool may take it) an array of names.
        ParamKind::RasterLayer => match value {
            Value::Array(v) => v.iter().filter_map(Value::as_str).collect(),
            v => v.as_str().into_iter().collect(),
        },
        ParamKind::RasterLayers => rustgis_analysis::layer_list(value).unwrap_or_default(),
        // A suite tool stages any input layer or path a parameter names, not what it writes.
        ParamKind::Layer
        | ParamKind::PolygonLayer
        | ParamKind::LineLayer
        | ParamKind::PointLayer
        | ParamKind::VectorLayer
        | ParamKind::VectorLayers
        | ParamKind::Path
            if tiled == Tiled::ByPath =>
        {
            match value {
                Value::String(t) => t.split(';').map(str::trim).collect(),
                Value::Array(v) => v.iter().filter_map(Value::as_str).collect(),
                _ => return None,
            }
        }
        _ => return None,
    })
}

/// Refuse pixel-dependent tools whose input is a remote COG (or other non-tiled raster) whose
/// overview is still being read, instead of returning `None` and letting the tool report that no
/// such raster layer exists.
fn check_pending_overviews(
    map: &rustgis_map::Map,
    spec: Option<&rustgis_analysis::ToolSpec>,
    params: &Value,
    tiled: Tiled,
) -> Result<(), String> {
    let Some(spec) = spec.filter(|t| t.id != "rasterToPmtiles") else { return Ok(()) };
    for parameter in spec.params {
        let value = params.get(parameter.name).unwrap_or(&Value::Null);
        let Some(names) = raster_param_names(parameter.kind, value, tiled) else { continue };
        for name in names {
            let Some(l) = map.layer_by_name(name) else { continue };
            if let Some(rl) = l.raster.as_ref()
                && !rl.tiled
                && rl.overview_reading()
            {
                return Err(format!("{}: {}", l.name, super::raster::OVERVIEW_PENDING));
            }
        }
    }
    Ok(())
}

/// The raster layers `spec`'s parameters name that are read in place from a file on this
/// computer ([`rustgis_map::raster::RasterLayer::tiled`]), each read again from the file for the
/// run, by lowercase name: such a layer holds only the small overview the map draws from zoomed
/// out, and a tool reads the finest level of the file it can hold, the full image when it fits
/// (#2761). Read on the run's thread; one read from an overview is said. The GeoTIFF reader looks
/// at Cancel between its chunks through the progress probe, which a run from [`tool_start`]
/// installs before reading its inputs; a run made where the caller waits stops there only when
/// the caller installed one, else after the read.
/// Read only for [`Tiled::File`]: for [`Tiled::Overview`] each such layer's held overview is said,
/// and for [`Tiled::ByPath`] nothing is read or said, but a file no longer there is refused.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn tiled_inputs(
    map: &rustgis_map::Map,
    spec: Option<&rustgis_analysis::ToolSpec>,
    params: &Value,
    tiled: Tiled,
    messages: &mut Vec<String>,
    losses: &mut Vec<LossMessage>,
    held: &mut Vec<std::sync::Arc<rustgis_data::memory::Holding>>,
) -> Result<std::collections::HashMap<String, std::sync::Arc<rustgis_data::raster::Raster>>, String> {
    let mut read = std::collections::HashMap::new();
    // Raster to PMTiles draws its input as the map does, in place at each zoom's level, and
    // reads no pixels through the run's inputs.
    let Some(spec) = spec.filter(|t| t.id != "rasterToPmtiles") else { return Ok(read) };
    let mut seen = std::collections::HashSet::new();
    let (mut said, mut held_overviews) = (Vec::new(), Vec::new());
    let names: Vec<&str> = if tiled == Tiled::ByPath {
        // A suite tool stages each layer its inputs name, read as it reads them: of any kind, and
        // its options and output's name name none.
        staged_by_suite(spec, params)?
    } else {
        let mut names = Vec::new();
        for parameter in spec.params {
            let value = params.get(parameter.name).unwrap_or(&Value::Null);
            match parameter.kind {
                // A name, or (as a suite tool may take it) an array of names.
                rustgis_analysis::ParamKind::RasterLayer => match value {
                    Value::Array(v) => names.extend(v.iter().filter_map(Value::as_str)),
                    v => names.extend(v.as_str()),
                },
                rustgis_analysis::ParamKind::RasterLayers => names.extend(rustgis_analysis::layer_list(value).unwrap_or_default()),
                _ => {}
            }
        }
        names
    };
    for name in names {
        let Some(l) = map.layer_by_name(name) else { continue };
        let key = l.name.to_ascii_lowercase();
        if tiled == Tiled::ByPath
            && let Some(path) = l.raster.as_ref().and_then(|rl| rl.path.as_deref()).map(std::path::Path::new)
            && rustgis_data::raster::is_mosaic_list(path)
        {
            return Err(format!("{}: {}", l.name, rustgis_data::raster::MOSAIC_TOOL_INPUT_REFUSAL));
        }
        // A raster held whole is staged by its path too while its file is there (`geolibre`):
        // checked under the open guard the layer kept (#4005).
        // As `geolibre::stage` does: by its path while that is there, unless it is part of
        // its file (a subdataset) or a GrADS grid whose UNDEF cells it keeps, given as its pixels.
        if tiled == Tiled::ByPath
            && let Some(rl) = l.raster.as_ref().filter(|rl| !rl.tiled && !rl.in_place && rl.subdataset.is_none() && !rl.undef_kept)
            && let Some(path) = rl.path.as_deref().map(std::path::Path::new).filter(|p| p.exists())
        {
            rl.open_guard.check(path).map_err(|e| format!("{}: {e}", l.name))?;
            continue;
        }
        let Some(rl) = l.raster.as_ref().filter(|rl| rl.tiled) else { continue };
        let Some(path) = rl.path.as_deref() else { continue };
        if !seen.insert(key.clone()) {
            continue;
        }
        // A suite tool stages the file by its path: one no longer there would have it stage
        // the overview the layer holds instead, so it is refused. It doesn't read the
        // overview, so one still being read doesn't hold it.
        if tiled == Tiled::ByPath {
            if !std::path::Path::new(path).is_file() {
                return Err(format!("{}: its file {path} is no longer there: Reload Data or Repair Data Source first", l.name));
            }
            // The suite opens it in a process of its own: checked here, under the open guard
            // the layer kept (#4005).
            rl.open_guard.check(std::path::Path::new(path)).map_err(|e| format!("{}: {e}", l.name))?;
            continue;
        }
        if rl.overview_reading() {
            return Err(format!("{}: {}", l.name, super::raster::OVERVIEW_PENDING));
        }
        // A layer with no pixels says why (the error its read gave), by name, rather than being
        // passed over or refused in words that name neither.
        if tiled == Tiled::Overview {
            let overview =
                super::raster::pixels_of(Some(rl), &l.name, "preparing and reporting inputs for a tiled raster tool", String::new)?;
            if let Some((fw, fh)) = overview.overview {
                held_overviews.push(format!(
                    "{} at the {} × {} overview of the {fw} × {fh} raster it holds",
                    l.name, overview.width, overview.height
                ));
            }
            continue;
        }
        let pixels = super::raster::pixels_of(Some(rl), &l.name, "preparing and reporting inputs for a tiled raster tool", String::new)?;
        let displayed = &*pixels;
        // In the units the layer holds.
        let (r, count, lost) = read_tiled(&l.name, path, displayed, &rl.open_guard)?;
        held.push(count);
        said.push(ReadNote::of(&l.name, &r).losses(lost));
        read.insert(key, r);
    }
    // Said once for the run, every raster named.
    if !held_overviews.is_empty() {
        messages.push(format!(
            "read as the layer holds it, as plugin tools don't read a raster read in place from its file: {}",
            held_overviews.join("; ")
        ));
    }
    let (plain, lost) = tiled_read_said(&said, "the tool's");
    messages.extend(plain);
    losses.extend(lost);
    Ok(read)
}

/// `part` of the raster file read in place at `path` (layer `name`'s, which holds `held`), read
/// from the file at the finest level whose part fits `1 / share` of what a run can hold, in its
/// turn ([`tiled_turn`]), with its count in [`rustgis_data::memory::held`]. On `None`, a
/// [`read_tiled`] fallback verifies the displayed revision again before reading pixels.
/// Each batch item reads its own part. In the units `held` is in: in physical units when the
/// layer's overview was put in them
/// ([`Raster::applied_scales`](rustgis_data::raster::Raster::applied_scales)). Read under the
/// open guard the layer kept, `guard` (#4005).
/// Like [`read_tiled_part`], before [`rustgis_map::raster::physical_units`] is applied to the part.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn read_tiled_part_raw(
    name: &str,
    path: &str,
    part: rustgis_data::raster::Part,
    share: usize,
    held: &rustgis_data::raster::Raster,
    guard: &rustgis_data::open_guard::Kept,
) -> Result<Option<(rustgis_data::raster::PartRead, std::sync::Arc<rustgis_data::memory::Holding>)>, String> {
    let _turn = tiled_turn().map_err(|e| format!("{name}: {e}"))?;
    // Planned in its turn, with what the reads before it hold counted.
    let max = rustgis_data::raster::max_samples() / share.max(1);
    #[cfg(test)]
    let max = PART_SAMPLES.with(std::cell::Cell::get).unwrap_or(max);
    let read = guard
        .with(|| rustgis_data::raster::read_path_part(std::path::Path::new(path), part, max, Some(held)))
        .map_err(|e| format!("{name}: {e}"))?;
    let Some(read) = read else { return Ok(None) };
    let bytes: usize = read.raster.bands.iter().map(|b| b.data.len().saturating_mul(4)).sum();
    Ok(Some((read, std::sync::Arc::new(rustgis_data::memory::Holding::of(bytes as u64)))))
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn read_tiled_part(
    name: &str,
    path: &str,
    part: rustgis_data::raster::Part,
    share: usize,
    held: &rustgis_data::raster::Raster,
    guard: &rustgis_data::open_guard::Kept,
) -> Result<Option<TiledPart>, String> {
    let Some((mut read, count)) = read_tiled_part_raw(name, path, part, share, held, guard)? else {
        return Ok(None);
    };
    let lost = rustgis_map::raster::physical_units(&mut read.raster, !held.applied_scales.is_empty());
    Ok(Some((read, count, lost)))
}

/// A part of a raster file read in place ([`read_tiled_part`]), its count in
/// [`rustgis_data::memory::held`], and what putting it in physical units took away.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) type TiledPart =
    (rustgis_data::raster::PartRead, std::sync::Arc<rustgis_data::memory::Holding>, rustgis_data::raster::ScaleCounts);

/// What a run says of a raster file read in place it read again from its file ([`read_tiled`]):
/// its layer's name, how many of its values were rounded as it was read, and, read coarser than
/// the file, the level's size and the file's, and for a part of the file
/// ([`read_tiled_part`]) the part's size at that level.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone)]
pub(crate) struct ReadNote {
    name: String,
    rounded: u64,
    overview: Option<((u32, u32), (u32, u32))>,
    part: Option<(u32, u32)>,
    /// The count of values rounded is at most `rounded`: some were read twice or more.
    at_most: bool,
    /// Some values were rounded that `rounded` doesn't count: rounded as they were read and again
    /// as they were scaled, how many isn't known ([`rustgis_data::raster::Raster::rounded_some`]).
    some: bool,
    /// What putting its values in physical units took away ([`tiled_read_losses`]).
    losses: rustgis_data::raster::ScaleCounts,
}

#[cfg(not(target_arch = "wasm32"))]
impl ReadNote {
    pub(crate) fn of(name: &str, r: &rustgis_data::raster::Raster) -> ReadNote {
        let overview = r.overview.map(|full| ((r.width, r.height), full));
        ReadNote {
            name: name.to_string(),
            rounded: r.rounded.iter().sum(),
            overview,
            part: None,
            at_most: false,
            some: r.rounded_some.contains(&true),
            losses: Default::default(),
        }
    }

    /// Of a part of a file ([`read_tiled_part`]): read from a level `level` pixels in size of the
    /// file's `full` image.
    pub(crate) fn of_part(name: &str, r: &rustgis_data::raster::Raster, level: (u32, u32), full: (u32, u32)) -> ReadNote {
        let overview = r.overview.map(|_| (level, full));
        ReadNote {
            name: name.to_string(),
            rounded: r.rounded.iter().sum(),
            overview,
            part: Some((r.width, r.height)),
            at_most: false,
            some: r.rounded_some.contains(&true),
            losses: Default::default(),
        }
    }

    /// Of a file read at its full size in pieces, `rounded` of its values rounded as they were.
    pub(crate) fn rounded(name: &str, rounded: u64) -> ReadNote {
        ReadNote { name: name.to_string(), rounded, overview: None, part: None, at_most: false, some: false, losses: Default::default() }
    }

    /// Its count of values rounded is at most the one said when `at_most`: a block read with a
    /// margin reads some values twice.
    pub(crate) fn at_most(mut self, at_most: bool) -> ReadNote {
        self.at_most = at_most;
        self
    }

    /// With some values rounded that its count doesn't hold (how many isn't known).
    pub(crate) fn some(mut self, some: bool) -> ReadNote {
        self.some = some;
        self
    }

    /// With what putting its values in physical units took away.
    pub(crate) fn losses(mut self, losses: rustgis_data::raster::ScaleCounts) -> ReadNote {
        self.losses = losses;
        self
    }

    /// With what reading `r`, another part of the same file some of whose values the part took, and
    /// putting the taken cells in physical units (`losses`) took away. `at_most` marks decode
    /// rounding when `r` held cells beyond the ones taken.
    pub(crate) fn add_part(&mut self, r: &rustgis_data::raster::Raster, losses: rustgis_data::raster::ScaleCounts, at_most: bool) {
        let rounded: u64 = r.rounded.iter().sum();
        self.rounded += rounded;
        self.at_most |= at_most && rounded > 0;
        self.some |= r.rounded_some.contains(&true);
        self.losses = self.losses + losses;
    }
}

/// What putting the raster files read in place a run read again in physical units took away
/// ([`ReadNote::losses`]): one notice of each kind (by code), naming each raster with its count.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn tiled_read_losses(read: &[ReadNote]) -> Vec<LossMessage> {
    // Each raster's counts added up first (a file read a block at a time counts each block).
    let mut each: Vec<(&str, rustgis_data::raster::ScaleCounts)> = Vec::new();
    for note in read {
        match each.iter_mut().find(|(name, _)| *name == note.name) {
            Some((_, counts)) => *counts = *counts + note.losses,
            None => each.push((&note.name, note.losses)),
        }
    }
    let mut by: Vec<(LossCode, Vec<String>)> = Vec::new();
    for (name, counts) in each {
        for lost in counts.notes() {
            let Some(code) = lost.loss else { continue };
            let said = format!("{name} {}", lost.text);
            match by.iter_mut().find(|(c, _)| *c == code) {
                Some((_, all)) => all.push(said),
                None => by.push((code, vec![said])),
            }
        }
    }
    by.into_iter().map(|(code, all)| LossMessage { code, text: format!("as the file was read for the run: {}", all.join("; ")) }).collect()
}

/// All a run says of the raster files read in place it read again from their file: the plain
/// notes of [`tiled_read_notes`], and its losses with [`tiled_read_losses`]'s, one per code, so
/// values rounded as they were read and values scaled to 0 are one [`LossCode::ChangedRounded`].
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn tiled_read_said(read: &[ReadNote], whose: &str) -> (Vec<String>, Vec<LossMessage>) {
    let (mut plain, mut losses) = (Vec::new(), Vec::<LossMessage>::new());
    for note in tiled_read_notes(read, whose) {
        match note.loss {
            Some(code) => losses.push(LossMessage { code, text: note.text }),
            None => plain.push(note.text),
        }
    }
    for lost in tiled_read_losses(read) {
        match losses.iter_mut().find(|l| l.code == lost.code) {
            Some(same) => {
                same.text.push_str("; ");
                same.text.push_str(&lost.text);
            }
            None => losses.push(lost),
        }
    }
    (plain, losses)
}

/// What a run says of the raster files read in place it read again from their file
/// ([`read_tiled`]): one notice of each kind, naming each raster. `whose` says whose results are
/// built on values rounded as they were read; those are a loss ([`LossCode::ChangedRounded`]),
/// the levels read an ordinary note.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn tiled_read_notes(read: &[ReadNote], whose: &str) -> Vec<rustgis_data::loss::Note> {
    let (mut rounded, mut overviews) = (Vec::new(), Vec::new());
    for ReadNote { name, rounded: n, overview, part, at_most, some, .. } in read {
        if *some {
            // Rounded as they were read and again as they were scaled: how many isn't known.
            // When `at_most` is set, `n` is an upper bound rather than a lower bound, so report
            // an unknown count instead of "more than n".
            rounded.push(if *n > 0 && !*at_most {
                format!("{name} more than {n}, how many isn't known")
            } else {
                format!("{name} some, how many isn't known")
            });
        } else if *n > 0 {
            rounded.push(if *at_most { format!("{name} at most {n}") } else { format!("{name} {n}") });
        }
        if let Some(((w, h), (fw, fh))) = overview {
            let part = part.map_or_else(String::new, |(pw, ph)| format!(", a {pw} × {ph} part of it"));
            overviews.push(format!("{name} at its {w} × {h} overview of the {fw} × {fh} raster{part}"));
        }
    }
    let mut notes = Vec::new();
    if !rounded.is_empty() {
        notes.push(rustgis_data::loss::Note::loss(
            LossCode::ChangedRounded,
            format!(
                "values rounded to 32-bit floats as the file was read for the run, {whose} results built on them: {}",
                rounded.join("; ")
            ),
        ));
    }
    if !overviews.is_empty() {
        notes.push(rustgis_data::loss::Note::plain(format!("read at the finest level each can hold: {}", overviews.join("; "))));
    }
    notes
}

/// The raster file read in place at `path` (layer `name`'s), read again from the file at the
/// finest level the run can hold, with its count in [`rustgis_data::memory::held`]: a batch's
/// read of it while the file is unchanged ([`BATCH_READS`]), else read now, in its turn
/// ([`tiled_turn`]). The GeoTIFF reader looks at Cancel between its chunks through the progress
/// probe the run installed. In physical units when `displayed`, the layer's overview, is
/// ([`rustgis_map::raster::physical_units`]), in place on the bands read. Read under the open
/// guard the layer kept, `guard` (#4005).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn read_tiled(
    name: &str,
    path: &str,
    displayed: &rustgis_data::raster::Raster,
    guard: &rustgis_data::open_guard::Kept,
) -> Result<TiledRead, String> {
    let on_disk = std::path::Path::new(path);
    displayed.check_original_file(on_disk).map_err(|e| format!("{name}: {e}"))?;
    let world = rustgis_data::raster::world::beside(on_disk).and_then(|(p, _)| rustgis_data::raster::FileRevision::of(&p));
    // In the units the layer holds: a batch's read is used again only in the same units.
    let scaled = !displayed.applied_scales.is_empty();
    let key = if scaled { format!("{path}#scaled") } else { path.to_string() };
    let kept = BATCH_READS.with(|b| b.borrow().as_ref().and_then(|reads| reads.get(&key).cloned()));
    let (r, count, lost) = match kept.filter(|(raster, _, at, _)| displayed.matches_original_source(raster) && *at == world) {
        Some((r, count, _, lost)) => (r, count, lost),
        None => {
            #[cfg(test)]
            TILED_READS.with(|n| n.set(n.get() + 1));
            // The last file a batch read alone: let go before another is read, so a batch over
            // several files holds one, and doesn't hold it uncounted while the next is planned.
            BATCH_READS.with(|b| {
                if let Some(reads) = b.borrow_mut().as_mut() {
                    reads.clear();
                }
            });
            let _turn = tiled_turn().map_err(|e| format!("{name}: {e}"))?;
            let mut r = guard.with(|| rustgis_data::raster::read_displayed_tiff(on_disk, displayed)).map_err(|e| format!("{name}: {e}"))?;
            let lost = rustgis_map::raster::physical_units(&mut r, scaled);
            let r = std::sync::Arc::new(r);
            // Counted as held from before the next run's turn, for as long as anything (this
            // run, the batch) holds it.
            let bytes: usize = r.bands.iter().map(|b| b.data.len().saturating_mul(4)).sum();
            let count = std::sync::Arc::new(rustgis_data::memory::Holding::of(bytes as u64));
            BATCH_READS.with(|b| {
                if let Some(reads) = b.borrow_mut().as_mut() {
                    reads.insert(key.clone(), (r.clone(), count.clone(), world, lost));
                }
            });
            (r, count, lost)
        }
    };
    Ok((r, count, lost))
}

/// A raster file read in place for a run ([`read_tiled`]): the raster, its count in
/// [`rustgis_data::memory::held`], and what putting it in physical units took away.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) type TiledRead =
    (std::sync::Arc<rustgis_data::raster::Raster>, std::sync::Arc<rustgis_data::memory::Holding>, rustgis_data::raster::ScaleCounts);

/// A raster file read in place for a run, its count in [`rustgis_data::memory::held`], which lasts
/// as long as anything holds it, the revision of its world file (the raster records the
/// revisions of the original TIFF and its PAM sidecars), and what putting it in physical units
/// took away ([`rustgis_map::raster::physical_units`]).
#[cfg(not(target_arch = "wasm32"))]
type CountedRead = (
    std::sync::Arc<rustgis_data::raster::Raster>,
    std::sync::Arc<rustgis_data::memory::Holding>,
    Option<rustgis_data::raster::FileRevision>,
    rustgis_data::raster::ScaleCounts,
);

/// Taken by each read of a raster file read in place for a run ([`tiled_inputs`]): such reads
/// run one at a time across runs, so each plans its size with the ones before it held.
#[cfg(not(target_arch = "wasm32"))]
static TILED_TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// [`TILED_TURN`], waited for while another run reads, looking at the run's Cancel every 50 ms
/// (through the progress probe it installed).
#[cfg(not(target_arch = "wasm32"))]
fn tiled_turn() -> rustgis_data::Result<std::sync::MutexGuard<'static, ()>> {
    loop {
        match TILED_TURN.try_lock() {
            Ok(turn) => return Ok(turn),
            Err(std::sync::TryLockError::Poisoned(e)) => return Ok(e.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => {
                rustgis_data::progress::check()?;
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
thread_local! {
    /// The raster file read in place that a batch's items last read ([`tiled_inputs`]), by path,
    /// kept while the batch runs on this thread ([`BatchReads`]): items reading the same file read
    /// it once, not once an item, and a batch over several files holds one at a time. `None`
    /// outside a batch, where nothing is kept past the run.
    static BATCH_READS: std::cell::RefCell<Option<std::collections::HashMap<String, CountedRead>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(all(test, not(target_arch = "wasm32")))]
thread_local! {
    /// How many raster files read in place [`tiled_inputs`] has read from their file on this
    /// thread, under test.
    pub(crate) static TILED_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// The most samples [`read_tiled_part`] reads of a part on this thread, under test: no small
    /// fixture reaches the real limit.
    pub(crate) static PART_SAMPLES: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// Whether a batch's reads are kept on this thread now ([`BATCH_READS`]), under test.
#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) fn batch_reads_kept() -> bool {
    BATCH_READS.with(|b| b.borrow().is_some())
}

/// Keeps [`BATCH_READS`] while it lives: the outermost batch on this thread starts it and lets
/// it go, so a file it read is held only as long as the batch runs.
#[cfg(not(target_arch = "wasm32"))]
struct BatchReads(bool);

#[cfg(not(target_arch = "wasm32"))]
impl BatchReads {
    fn start() -> BatchReads {
        BatchReads(BATCH_READS.with(|b| {
            let mut b = b.borrow_mut();
            let outer = b.is_none();
            if outer {
                *b = Some(std::collections::HashMap::new());
            }
            outer
        }))
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for BatchReads {
    fn drop(&mut self) {
        if self.0 {
            BATCH_READS.with(|b| *b.borrow_mut() = None);
        }
    }
}

/// Narrows the rows a tool reads of each layer and standalone table to the rows its definition
/// query keeps, as the map draws a layer (#1995, #4075): a selection is cut to kept rows, and an
/// input without one (or a layer with only the environment's extent) reads the kept rows instead
/// of every one. An input whose query hides every row the tool would read is refused, as an empty
/// list of rows means all of them. A layer a tool reads whole whatever its selection
/// ([`reads_whole`]) is read whole, and a notice says how many features its query hides. The query
/// is evaluated in one pass over the dataset's rows, without a check for Cancel, as the map's own
/// filter is.
fn narrow_to_queries(
    map: &rustgis_map::Map,
    tables: &[crate::project::Table],
    spec: Option<&rustgis_analysis::ToolSpec>,
    params: &Value,
    full: &std::collections::HashMap<String, Dataset>,
    rows: &mut std::collections::HashMap<String, Vec<usize>>,
    keep_empty: &std::collections::HashSet<String>,
    messages: &mut Vec<String>,
    losses: &mut Vec<LossMessage>,
) -> Result<(), String> {
    let whole: Vec<&str> = spec
        .iter()
        .flat_map(|t| t.params.iter().filter(|p| reads_whole(t.id, p.name)).filter_map(|p| params.get(p.name)?.as_str()))
        .collect();
    let mut named = layer_names(spec, params);
    // The layer a Select tool selects in is read whole, and its result is cut to the drawn
    // features afterwards ([`fit_to_windows`]): not narrowed here, and never refused (it selects
    // nothing then).
    let selected_in: Vec<&str> = spec
        .iter()
        .flat_map(|t| t.params.iter().filter(|p| selects_in(t.id, p.name)).filter_map(|p| params.get(p.name)?.as_str()))
        .collect();
    for w in whole.iter().chain(&selected_in) {
        if let Some(i) = named.iter().position(|n| n.eq_ignore_ascii_case(w)) {
            named.remove(i);
        }
    }
    // Standalone tables can also be passed by numeric id (numbers in GP layer parameters always
    // identify standalone tables, see `tools::input`), or under parameter aliases (e.g. Join Field).
    let mut table_ids = Vec::new();
    if let Some(spec) = spec {
        use rustgis_analysis::ParamKind as K;
        let is_blank = |v: &Value| v.is_null() || v.as_str().is_some_and(|s| s.trim().is_empty());
        let layers = spec
            .params
            .iter()
            .filter(|p| matches!(p.kind, K::Layer | K::PolygonLayer | K::PointLayer | K::LineLayer | K::VectorLayer | K::VectorLayers));
        for p in layers {
            if reads_whole(spec.id, p.name) || selects_in(spec.id, p.name) {
                continue;
            }
            let aliases = rustgis_analysis::param_aliases(spec, p.name);
            let keys: &[&str] = if aliases.is_empty() { std::slice::from_ref(&p.name) } else { aliases };
            // Take only the first non-blank key in the alias group, matching tool normalization.
            let Some(k) = keys.iter().find(|k| params.get(**k).is_some_and(|v| !is_blank(v))) else { continue };
            let Some(v) = params.get(*k) else { continue };
            let one = std::slice::from_ref(v);
            for item in v.as_array().map_or(one, Vec::as_slice) {
                if let Some(id) = item.as_u64().and_then(|n| u32::try_from(n).ok()) {
                    table_ids.push(id);
                } else if let Some(s) = item.as_str()
                    && *k != p.name
                    && !whole.iter().chain(&selected_in).any(|w| w.eq_ignore_ascii_case(s))
                {
                    named.push(s);
                }
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    let mut query_errors = Vec::new();
    let (mut layer_errors, mut table_errors) = (false, false);
    for name in named {
        let Some(layer) = map.layer_by_name(name) else {
            if let Some(table) = crate::project::find_table(tables, name).and_then(|i| tables.get(i)) {
                table_ids.push(table.id);
            }
            continue;
        };
        let key = layer.name.to_ascii_lowercase();
        if !seen.insert(key.clone()) {
            continue;
        }
        let dataset = full.get(&key).unwrap_or(&layer.dataset);
        // An input of Merge that the environment's extent restricted can end up empty after its
        // definition query; keep that empty subset so other Merge inputs can still contribute, and
        // let `inputs_of` refuse only when none does.
        let allow_empty = keep_empty.contains(&key);
        let resolved = layer.resolve_rows(dataset, rustgis_map::rows::Policy::SelectionAndQuery, rows.get(&key).map(Vec::as_slice))?;
        if let Some(error) = resolved.query_error {
            layer_errors = true;
            query_errors.push(format!("{}: {error}", layer.name));
        }
        if let rustgis_map::rows::Rows::Subset(narrowed) = resolved.rows {
            if narrowed.is_empty() && !allow_empty && !dataset.features.is_empty() {
                return Err(format!("{}: its definition query hides every feature the tool would read", layer.name));
            }
            rows.insert(key, narrowed);
        }
    }
    let mut seen_tables = std::collections::HashSet::new();
    for id in table_ids {
        if !seen_tables.insert(id) {
            continue;
        }
        let Some(table) = tables.iter().find(|t| t.id == id) else { continue };
        let key = table_key(table.id);
        // Never fall back to `full.get(&table.name.to_ascii_lowercase())`: `full` stores layers by
        // lowercase name, which would evaluate the table's query against a same-named layer.
        let dataset = full.get(&key).unwrap_or(&table.dataset);
        let resolved = table.resolve_rows(dataset, rustgis_map::rows::Policy::SelectionAndQuery);
        if let Some(error) = resolved.query_error {
            table_errors = true;
            query_errors.push(format!("{}: {error}", table.name));
        }
        if let rustgis_map::rows::Rows::Subset(narrowed) = resolved.rows {
            if narrowed.is_empty() && !dataset.features.is_empty() {
                return Err(format!("{}: its definition query hides every feature the tool would read", table.name));
            }
            rows.insert(key, narrowed);
        }
    }
    if !query_errors.is_empty() {
        let count = query_errors.len();
        let (kind, queries) = match (layer_errors, table_errors) {
            (true, false) => {
                if count == 1 {
                    ("layer", "that query")
                } else {
                    ("layers", "those queries")
                }
            }
            (false, true) => {
                if count == 1 {
                    ("table", "that query")
                } else {
                    ("tables", "those queries")
                }
            }
            _ => ("inputs", "those queries"),
        };
        // Read without the query: a loss, coded as the commands that say the same do.
        losses.push(LossMessage {
            code: LossCode::AssumedNoQuery,
            text: format!("{count} {kind} with an unreadable definition query; reading without {queries}: {}", query_errors.join("; ")),
        });
    }
    let name = spec.map_or("", |t| t.name);
    let mut told = std::collections::HashSet::new();
    for layer in whole.iter().filter_map(|n| map.layer_by_name(n)).filter(|l| told.insert(l.name.to_ascii_lowercase())) {
        let Some(keep) = layer.query_rows(full.get(&layer.name.to_ascii_lowercase()).unwrap_or(&layer.dataset)) else { continue };
        let hidden = keep.iter().filter(|k| !**k).count();
        if hidden > 0 {
            messages.push(format!(
                "{name}: reads all {} features of {}, including the {hidden} its definition query hides",
                keep.len(),
                layer.name
            ));
        }
    }
    Ok(())
}

/// The layer parameter a Select tool replaces the selection of: read whole, as the tool reads it.
fn selects_in(tool: &str, param: &str) -> bool {
    matches!((tool, param), ("selectByAttributes" | "selectByLocation", "input"))
}

/// The layer parameter whose layer a tool changes in the map, rather than making a new one: the
/// tools whose output is a selection or [`rustgis_analysis::Output::Update`].
pub(crate) fn changed_input(tool: &str, params: &Value) -> Option<&'static str> {
    match tool {
        "selectByAttributes" | "selectByLocation" | "calculateGeometry" => Some("input"),
        "traceNetwork" => {
            params.get("result").and_then(Value::as_str).is_some_and(|r| r.trim().eq_ignore_ascii_case("selection")).then_some("network")
        }
        _ => None,
    }
}

/// The layer parameters a tool reads whole whatever the layer's selection or definition query:
/// the one it updates in place, and the polygons it counts every point against (see the
/// analysis guide). The Select tools read the whole layer too, and their selection is cut to the
/// drawn features instead ([`selects_in`], [`fit_to_windows`]).
fn reads_whole(tool: &str, param: &str) -> bool {
    matches!((tool, param), ("calculateGeometry", "input") | ("countPoints", "polygons"))
}

/// [`streamed_inputs_with`] with an area read allowed, for tests.
#[cfg(test)]
fn streamed_inputs(
    map: &rustgis_map::Map,
    spec: Option<&rustgis_analysis::ToolSpec>,
    params: &Value,
    has_environment_extent: bool,
    kept: Option<&super::kept_read::KeptRead>,
) -> Result<(std::collections::HashMap<String, Dataset>, rustgis_data::loss::Notes), String> {
    streamed_inputs_with(map, spec, params, has_environment_extent, kept, true).map(|read| (read.full, read.said))
}

/// What [`streamed_inputs_with`] read.
struct Streamed {
    full: std::collections::HashMap<String, Dataset>,
    said: rustgis_data::loss::Notes,
    /// Whether an area read was taken.
    narrowed: bool,
    /// The layer read a piece at a time, if any ([`Pieced`]).
    pieced: Option<Pieced>,
}

/// How a layer read in pieces is read: for another layer's area ([`area_read`]), or whole, for a run
/// that couldn't hold it whole ([`pieced_target`]).
enum PiecedSource {
    Extent(rustgis_map::ExtentPieces),
    Whole(rustgis_map::WholePieces),
}

/// A layer a run reads a piece at a time as the tool asks for it ([`Inputs::pieces`]): Clip's
/// input read for the mask's area, when nothing the run does to it (a conversion into another
/// system) needs it whole; or the large input of Select Layer By Location, Count Points or Spatial
/// Join read whole, when the run couldn't hold it. [`streamed_inputs_with`] puts the layer in its
/// inputs with no features.
struct Pieced {
    /// The layer, by lowercase name.
    key: String,
    layer: u32,
    source: PiecedSource,
    /// Where what its read says goes among what the reads say: before the `said`th line.
    said_at: usize,
    /// The environment's extent, when the layer is the run's main input: some feature of a piece
    /// must be inside it ([`env_inputs`]).
    env_extent: Option<rustgis_geom::Extent>,
    /// Whether the run reads only the features its definition query shows ([`narrow_to_queries`]).
    filter_query: bool,
    /// Whether its ids are kept ([`IdRuns`]), for a selection in it to be fitted to its window.
    track_ids: bool,
    /// Whether the tool reads edges, which a conversion into another system bends ([`bent_edges`]).
    reads_edges: bool,
}

/// The bytes of features one piece of a layer read a piece at a time holds ([`Pieced`]).
const PIECE_BYTES: usize = 64 << 20;

#[cfg(test)]
thread_local! {
    /// [`PIECE_BYTES`] for a test, to make several pieces of a small layer.
    static TEST_PIECE_BYTES: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    /// [`load_budget`] for a test, to read a small layer in pieces.
    static TEST_LOAD_BUDGET: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

fn piece_bytes() -> usize {
    #[cfg(test)]
    if let Some(bytes) = TEST_PIECE_BYTES.with(std::cell::Cell::get) {
        return bytes;
    }
    PIECE_BYTES
}

/// What a run may hold of a layer read whole: what a whole read may ([`rustgis_data::source::read_budget`],
/// planned as other limits are with [`rustgis_data::memory::planned`]).
fn load_budget() -> u64 {
    #[cfg(test)]
    if let Some(bytes) = TEST_LOAD_BUDGET.with(std::cell::Cell::get) {
        return bytes;
    }
    rustgis_data::source::read_budget::bytes()
}

/// Whether a run reading streamed layer `l` whole would hold more than [`load_budget`]: its rows
/// as a whole read holds them, counted from what its source says of them (no fewer bytes than its
/// file has), twice when converted into another system. Known before the read only roughly: a
/// whole read refused for its size as it goes is read in pieces then too.
fn too_large_to_load(l: &rustgis_map::Layer, converts: bool) -> bool {
    let Some(info) = l.source.as_ref().and_then(|s| s.info()) else { return false };
    #[cfg(not(target_arch = "wasm32"))]
    let file = l.dataset.source.as_deref().and_then(|p| std::fs::metadata(p).ok()).map_or(0, |m| m.len());
    #[cfg(target_arch = "wasm32")]
    let file = 0;
    let geometry: u64 = match info.geometry_type {
        rustgis_data::GeometryType::Point => 72,
        rustgis_data::GeometryType::Polyline => 160,
        rustgis_data::GeometryType::Polygon => 224,
        rustgis_data::GeometryType::None => 48,
    };
    let row = geometry.saturating_add((info.fields.len() as u64).saturating_mul(8));
    let held = info.count.unwrap_or(0).saturating_mul(row).max(file);
    held.saturating_mul(if converts { 2 } else { 1 }) > load_budget()
}

/// Whether a whole or area read was refused for its size ([`rustgis_data::source::materialize`],
/// [`area_read_of`]). Reads give their errors as text: these are the words their size refusals
/// hold, the budget's and the feature counts' (past the most read at once, or the most an area's
/// request may ask for).
fn refused_for_size(error: &str) -> bool {
    use rustgis_data::source::{AREA_OVER_BUDGET, FEATURE_READ_LIMIT, READ_AT_ONCE, WHOLE_READ_ADVICE};
    [WHOLE_READ_ADVICE, AREA_OVER_BUDGET, READ_AT_ONCE, FEATURE_READ_LIMIT].iter().any(|words| error.contains(words))
}

/// A layer a tool can read whole in pieces when it couldn't hold it ([`Pieced`]): the one whose
/// features it only matches against the other input's, keeping a bit, a count or a target's
/// matches for each. Select Layer By Location's input; Count Points' points, when it gives no
/// statistics or groups (which keep each polygon's points); Spatial Join's join features, onto a
/// target it can hold. Its id, whether the run reads it through its definition query, whether its
/// ids are kept, and whether it would be converted into the other input's system.
fn pieced_target(map: &rustgis_map::Map, spec: Option<&rustgis_analysis::ToolSpec>, params: &Value) -> Option<(u32, bool, bool, bool)> {
    let spec = spec?;
    let given = |k: &str| {
        params
            .get(k)
            .is_some_and(|v| !(v.is_null() || v.as_str().is_some_and(|s| s.trim().is_empty()) || v.as_array().is_some_and(Vec::is_empty)))
    };
    let (read, other, queried, ids) = match spec.id {
        "selectByLocation" => ("input", "select", false, true),
        "countPoints" if !given("statistics") && !given("groupField") => ("points", "polygons", true, false),
        "spatialJoin" => ("join", "target", true, false),
        _ => return None,
    };
    let name = params.get(read).and_then(Value::as_str)?;
    let l = map.layer_by_name(name).filter(|l| reads_full_source(l, Some(spec)))?;
    let other = map.layer_by_name(params.get(other).and_then(Value::as_str)?)?;
    if other.id == l.id || (spec.id == "spatialJoin" && other.is_streamed() && too_large_to_load(other, false)) {
        return None;
    }
    let system = |l: &rustgis_map::Layer| l.source.as_ref().map_or_else(|| l.dataset.coord_crs(), |s| s.coord_crs());
    Some((l.id, queried, ids, system(l) != system(other)))
}

/// Streamed inputs without selections, plus selected PMTiles inputs and Select By Location's input,
/// and whether an area read was taken. Clip and Spatial Join can read only the area one input
/// covers of another ([`area_read`]) when `area` allows. Selected window rows are remapped in
/// `map_inputs`. With each read, return the same reader diagnostics as a whole read. A whole read
/// comes from `kept` when an earlier tool's read of the layer is kept there, and is kept there for
/// the tools that follow.
fn streamed_inputs_with(
    map: &rustgis_map::Map,
    spec: Option<&rustgis_analysis::ToolSpec>,
    params: &Value,
    has_environment_extent: bool,
    kept: Option<&super::kept_read::KeptRead>,
    area: bool,
) -> Result<Streamed, String> {
    let mut full = std::collections::HashMap::new();
    let mut pieced = None;
    let mut said = rustgis_data::loss::Notes::new();
    if spec.is_some_and(|tool| tool.id == "lidarGrid")
        && let Some(points) = params.get("input").and_then(Value::as_str).and_then(|name| map.layer_by_name(name))
        && points.is_streamed()
        && !points.selection.is_empty()
    {
        return Err("Clear the selection on the streamed point layer or load a complete subset before gridding".into());
    }
    let area = area.then(|| area_read(map, spec, params, has_environment_extent)).flatten();
    let target = pieced_target(map, spec, params);
    let mut taken = false;
    // Reads kept give way, least recently used first, when they would lower what this run plans
    // for: one of its own layers too, which it then reads again, as it would without them.
    if let Some(kept) = kept {
        kept.make_way(|_, _| false);
    }
    let whole = |l: &rustgis_map::Layer| {
        match kept {
            Some(kept) => kept.read(l, || l.load_all_counted()),
            None => l.load_all_counted(),
        }
        .map_err(|e| rustgis_data::error::ErrorCode::with_context(&e, &l.name))
    };
    let mut loaded_mask = None;
    // Whether an area read of the layer was tried (its format has one, though the mask may not
    // let it ask for an area); when it wasn't and Clip's input's whole read is refused, the
    // refusal says which format would let Clip read less.
    let mut area_attempted = false;
    'layers: for n in layer_names(spec, params) {
        let key = n.to_ascii_lowercase();
        if full.contains_key(&key) {
            continue;
        }
        if let Some(l) = map.layer_by_name(n).filter(|l| reads_full_source(l, spec)) {
            // The large input of a run that can read it whole in pieces ([`pieced_target`]): read so
            // when the run couldn't hold it, or when its whole read is refused for its size.
            let pieceable = target.filter(|t| t.0 == l.id && pieced.is_none());
            let wants_pieces = pieceable.is_some_and(|t| too_large_to_load(l, t.3));
            let whole_pieces = |said_at: usize| -> Result<Option<(Pieced, Dataset)>, String> {
                let Some((_, filter_query, track_ids, _)) = pieceable else { return Ok(None) };
                let pieces = l.whole_pieces().map_err(|e| rustgis_data::error::ErrorCode::with_context(&e, &l.name))?;
                Ok(pieces.map(|(pieces, schema)| {
                    let source = PiecedSource::Whole(pieces);
                    let reads_edges = spec.is_some_and(rustgis_analysis::ToolSpec::reads_edges);
                    (
                        Pieced { key: key.clone(), layer: l.id, source, said_at, env_extent: None, filter_query, track_ids, reads_edges },
                        schema,
                    )
                }))
            };
            let narrowed = match &area {
                // Clip keeps none of its input once clipped, nor Spatial Join of join features it
                // couldn't hold: read a piece at a time as it goes, where the run works in the
                // system the layer is read in, as it then does.
                Some(a) if (a.clip || wants_pieces) && l.id == a.read.id => 'area: {
                    // Spatial Join reads the join features' area at once first, as it did before
                    // pieces, when that read fits: what the layer as a whole would hold says
                    // nothing of its area. In pieces only when that read is refused for its size
                    // (or holds more than the run may load).
                    if !a.clip {
                        match area_read_of(l, a, &full, &mut loaded_mask, &mut area_attempted, &mut taken, spec, &whole) {
                            Ok(Some(read)) if read.0.features.held_bytes() as u64 <= load_budget() => break 'area Some(read),
                            Ok(_) => taken = false,
                            Err(e) if refused_for_size(&e) && rustgis_data::progress::check().is_ok() => taken = false,
                            Err(e) => return Err(e),
                        }
                    }
                    let mask_key = a.mask.name.to_ascii_lowercase();
                    let pieces = l.extent_pieces(|crs, bounds| {
                        area_attempted = true;
                        if !full.contains_key(&mask_key) && loaded_mask.is_none() && reads_full_source(a.mask, spec) {
                            loaded_mask = Some(whole(a.mask)?);
                        }
                        let dataset = full.get(&mask_key).or(loaded_mask.as_ref().map(|(ds, _)| ds)).unwrap_or(&a.mask.dataset);
                        if crs != Crs::LonLat && !works_in(crs) {
                            return Ok(None);
                        }
                        a.request(dataset, crs, bounds)
                    });
                    match pieces {
                        Ok(Some((pieces, schema))) => {
                            taken = true;
                            let source = PiecedSource::Extent(pieces);
                            let (filter_query, track_ids, reads_edges) = (false, false, false);
                            pieced = Some(Pieced {
                                key: key.clone(),
                                layer: l.id,
                                source,
                                said_at: said.len(),
                                env_extent: None,
                                filter_query,
                                track_ids,
                                reads_edges,
                            });
                            full.insert(key, schema);
                            continue 'layers;
                        }
                        // A request declined, or a system the run converts the layer from: read
                        // as before.
                        Ok(None) if a.clip => area_read_of(l, a, &full, &mut loaded_mask, &mut area_attempted, &mut taken, spec, &whole)?,
                        Err(e) if a.clip => return Err(a.refusal(&rustgis_data::error::ErrorCode::with_context(&e, &l.name))),
                        Err(e) if !refused_for_size(&e) => return Err(rustgis_data::error::ErrorCode::with_context(&e, &l.name)),
                        // Spatial Join's join features are read whole in pieces then, below.
                        _ => {
                            rustgis_data::progress::check().map_err(|e| e.to_string())?;
                            None
                        }
                    }
                }
                Some(a) if l.id == a.read.id => {
                    match area_read_of(l, a, &full, &mut loaded_mask, &mut area_attempted, &mut taken, spec, &whole) {
                        Ok(read) => read,
                        Err(e) if refused_for_size(&e) && rustgis_data::progress::check().is_ok() => match whole_pieces(said.len())? {
                            Some((p, schema)) => {
                                pieced = Some(p);
                                full.insert(key, schema);
                                continue;
                            }
                            None => return Err(e),
                        },
                        Err(e) => return Err(e),
                    }
                }
                Some(a) if l.id == a.mask.id => loaded_mask.take(),
                _ => None,
            };
            if narrowed.is_none()
                && wants_pieces
                && let Some((p, schema)) = whole_pieces(said.len())?
            {
                pieced = Some(p);
                full.insert(key, schema);
                continue;
            }
            let narrowed = match narrowed {
                Some(read) => Some(read),
                None => fields_alone(l, spec, params, has_environment_extent)
                    .map(|fields| match fields {
                        rustgis_analysis::FieldsRead::Selected(keep) => l.load_fields_counted(&keep),
                        rustgis_analysis::FieldsRead::All => l.load_all_fields_counted(),
                    })
                    .transpose()
                    .map_err(|e| rustgis_data::error::ErrorCode::with_context(&e, &l.name))?
                    .flatten(),
            };
            let (ds, unread) = match narrowed {
                Some(read) => read,
                None => match whole(l) {
                    Ok(read) => read,
                    Err(e) if pieceable.is_some() && refused_for_size(&e) && rustgis_data::progress::check().is_ok() => {
                        match whole_pieces(said.len())? {
                            Some((p, schema)) => {
                                pieced = Some(p);
                                full.insert(key, schema);
                                continue;
                            }
                            None => return Err(e),
                        }
                    }
                    Err(e) => {
                        return Err(match &area {
                            Some(a) if a.clip && l.id == a.read.id && !area_attempted => clip_refusal(&e),
                            _ => e,
                        });
                    }
                },
            };
            said.extend(super::whole::Unread::of(l.name.clone(), unread).lines());
            full.insert(key, ds);
        }
    }
    Ok(Streamed { full, said, narrowed: taken, pieced })
}

/// The area read of `l` for `a` ([`AreaRead`]), the mask read ahead into `loaded_mask` when it is
/// read in place and comes later: `None` for a request declined, which reads it whole.
fn area_read_of(
    l: &rustgis_map::Layer,
    a: &AreaRead<'_>,
    full: &std::collections::HashMap<String, Dataset>,
    loaded_mask: &mut Option<(Dataset, rustgis_map::Unreadable)>,
    area_attempted: &mut bool,
    taken: &mut bool,
    spec: Option<&rustgis_analysis::ToolSpec>,
    whole: &dyn Fn(&rustgis_map::Layer) -> Result<(Dataset, rustgis_map::Unreadable), String>,
) -> Result<Option<(Dataset, rustgis_map::Unreadable)>, String> {
    let mask_key = a.mask.name.to_ascii_lowercase();
    let read = l.load_extent_counted(|crs, bounds| {
        *area_attempted = true;
        // A mask read in place that comes later in the list is read ahead of its place there.
        // Keep its read and notices for that place.
        if !full.contains_key(&mask_key) && loaded_mask.is_none() && reads_full_source(a.mask, spec) {
            *loaded_mask = Some(whole(a.mask)?);
        }
        let dataset = full.get(&mask_key).or(loaded_mask.as_ref().map(|(ds, _)| ds)).unwrap_or(&a.mask.dataset);
        a.request(dataset, crs, bounds)
    });
    let refusal = |e: &String| a.refusal(&rustgis_data::error::ErrorCode::with_context(e, &l.name));
    match read {
        Ok(read) => {
            // A request declined (a mask over most of the layer, a pole) reads it whole: nothing
            // narrowed.
            *taken = read.is_some();
            Ok(read)
        }
        // A tool other than Clip read the layer whole before it could read an area, and still
        // does when the area read is refused (a remote GeoParquet's covering lookups can cost
        // more than its whole read). When that is refused for its size too, the area read's
        // refusal says more; any other failure, a Cancel among them, is its own.
        Err(e) if !a.clip => {
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
            Ok(Some(whole(l).map_err(|w| if refused_for_size(&w) && rustgis_data::progress::check().is_ok() { refusal(&e) } else { w })?))
        }
        Err(e) => Err(refusal(&e)),
    }
}

/// A layer a run reads only the area of ([`rustgis_analysis::area_reads`]): the features of `read`
/// whose bounds meet those of `mask`'s features, read as Clip reads its input.
struct AreaRead<'m> {
    read: &'m rustgis_map::Layer,
    mask: &'m rustgis_map::Layer,
    /// Clip, whose mask is polygons and whose refusals name it.
    clip: bool,
    /// Whether `mask` is the run's first input, and so sets the system it works in; `read` is
    /// otherwise.
    mask_first: bool,
}

/// The layer, if any, a run reads for another's area alone, with the same result as reading it
/// whole. Not with an environment extent or a definition query, whose checks see all the rows the
/// run would read; nor for a layer with a selection, which reads only its selected window; nor
/// for a tool that converts its inputs to longitude/latitude, where its edges don't run as the
/// reader's box assumes. Of two that could be, the layer with more features is read for the
/// other's area, and the other is read whole to make it.
fn area_read<'m>(
    map: &'m rustgis_map::Map,
    spec: Option<&rustgis_analysis::ToolSpec>,
    params: &Value,
    has_environment_extent: bool,
) -> Option<AreaRead<'m>> {
    let spec = spec.filter(|t| !has_environment_extent && t.works_in_own_system())?;
    use rustgis_analysis::ParamKind as K;
    let first = spec
        .params
        .iter()
        .find(|p| matches!(p.kind, K::Layer | K::PolygonLayer | K::PointLayer | K::LineLayer | K::VectorLayer | K::VectorLayers));
    let first = first.map(|p| p.name);
    let layer = |name| map.layer_by_name(params.get(name)?.as_str()?);
    rustgis_analysis::area_reads(spec.id, params)
        .into_iter()
        .filter_map(|(read, mask)| {
            let (layer_read, layer_mask) = (layer(read)?, layer(mask)?);
            (reads_full_source(layer_read, Some(spec)) && layer_read.definition_query.is_none() && layer_read.id != layer_mask.id)
                .then_some(AreaRead { read: layer_read, mask: layer_mask, clip: spec.id == "clip", mask_first: first == Some(mask) })
        })
        .reduce(
            |best, next| {
                if next.read.feature_count().unwrap_or(u64::MAX) > best.read.feature_count().unwrap_or(u64::MAX) { next } else { best }
            },
        )
}

impl AreaRead<'_> {
    /// The request for the area `mask`'s features cover ([`clip_extent_request`]), for a source in
    /// `crs` with `bounds`. `None` (a whole read) when the source's system isn't the one the run
    /// works in, where the run's edges run otherwise than the reader's box takes them.
    fn request(&self, mask: &Dataset, crs: Crs, bounds: rustgis_geom::Extent) -> Result<Option<rustgis_data::source::Request>, String> {
        if self.mask_first {
            let work = Some(mask.coord_crs()).filter(|c| works_in(*c)).unwrap_or(Crs::LonLat);
            if work != crs {
                return Ok(None);
            }
        }
        clip_extent_request(mask, crs, bounds, !self.clip)
    }

    /// An area read's refusal, saying for a tool other than Clip what its area is.
    fn refusal(&self, error: &str) -> String {
        if self.clip {
            return error.to_string();
        }
        let clip_area = format!("use a smaller {}", rustgis_data::source::CLIP_AREA);
        // The last: the layer's name comes before it, and could hold the same words.
        match error.rsplit_once(&clip_area) {
            Some((before, after)) => format!("{before}use a layer covering a smaller area than {}{after}", self.mask.name),
            None => error.to_string(),
        }
    }
}

/// A refused whole read of Clip's input, saying what would let Clip read only the area it clips,
/// in place of telling someone who is clipping to clip first. Any other error is kept as it is.
fn clip_refusal(error: &str) -> String {
    let advice = rustgis_data::source::WHOLE_READ_ADVICE;
    // The last: the layer's name comes before it, and could hold the same words.
    match error.rsplit_once(advice) {
        Some((before, after)) => format!(
            "{before}Clip reads only the area it clips from a GeoParquet file: save the layer as GeoParquet and clip that, or filter it first{after}"
        ),
        None => error.to_string(),
    }
}

/// The fields of `l` a tool reads when it reads nothing else of it ([`rustgis_analysis::fields_read`]),
/// so that a layer read in place is read for those alone: a few columns of a large table rather
/// than every field and geometry. `None` when the run reads more of it: an environment extent
/// (which places its rows), a definition query (whose fields and geometry it tests), or the layer
/// named by another of the tool's parameters too.
fn fields_alone(
    l: &rustgis_map::Layer,
    spec: Option<&rustgis_analysis::ToolSpec>,
    params: &Value,
    has_environment_extent: bool,
) -> Option<rustgis_analysis::FieldsRead> {
    if has_environment_extent || l.definition_query.is_some() {
        return None;
    }
    let spec = spec?;
    let mut naming =
        spec.params.iter().filter(|p| params.get(p.name).and_then(Value::as_str).is_some_and(|v| v.eq_ignore_ascii_case(&l.name)));
    let param = naming.next()?;
    if naming.next().is_some() || layer_names(Some(spec), params).iter().filter(|n| n.eq_ignore_ascii_case(&l.name)).count() != 1 {
        return None;
    }
    rustgis_analysis::fields_read(spec.id, param.name, &l.dataset, params)
}

/// Bounds the mask by all its vertices in Clip's working plane, where Clip joins the vertices
/// by straight segments. This covers curved projections without guessing from the four corners
/// of the original bounding box. The pad covers Clip's overlay grid rounding, sized against
/// the entire source so a feature extending well past the mask still gets read.
/// Fall back when the bounds can't be placed, when a mask can reach a pole at any longitude,
/// or when it spans most of both source axes, where a separate spatial read gives little savings.
/// The mask is polygons unless `any_shape`, where its features' bounds make the area whatever they are.
///
/// In longitude/latitude, where the run reads a ring looping around a pole as the area it encloses
/// (#1354), whose stored vertices lie on the loop, away from much of that area, a mask's loop
/// widens the area to the pole on its inside, across the source's longitudes. A loop in the layer
/// read itself can still be left out: the source keeps only features whose stored bounds meet the
/// box asked for.
fn clip_extent_request(
    mask: &Dataset,
    crs: Crs,
    bounds: rustgis_geom::Extent,
    any_shape: bool,
) -> Result<Option<rustgis_data::source::Request>, String> {
    use rustgis_geom::{Coord, Extent, LoopSide, PoleLoop, lonlat_to_plane, plane_to_lonlat};

    if (crs != Crs::LonLat && !works_in(crs))
        || bounds.is_empty()
        || !(any_shape || mask.geometry_type == rustgis_data::GeometryType::Polygon)
    {
        return Ok(None);
    }
    let Ok(to) = mask.coord_crs().to(crs) else { return Ok(None) };
    let geographic = crs == Crs::LonLat;
    let plane = |p| if geographic { lonlat_to_plane(p) } else { p };
    let corners = |e: Extent| [Coord::new(e.min_x, e.min_y), Coord::new(e.max_x, e.max_y)];
    let [lo, hi] = corners(bounds).map(plane);
    let source = Extent::from_points(lo, hi);
    let mut area = Extent::EMPTY;
    let mut valid = lo.is_finite() && hi.is_finite();
    let side = if mask.polygon_on_left { LoopSide::Left } else { LoopSide::Smaller };
    // One outer ring at a time, in longitude/latitude.
    let mut ring = Vec::new();
    for (i, row) in mask.features.rows().enumerate() {
        if i.is_multiple_of(256) {
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
        }
        if geographic && let Some(rustgis_data::Geometry::Polygon(polys)) = row.geometry().as_deref() {
            for outer in polys.iter().filter_map(|rings| rings.first()) {
                ring.clear();
                ring.extend(outer.iter().map(|&p| to.point(p).unwrap_or(Coord::new(f64::NAN, f64::NAN))));
                if let PoleLoop::Inside { north, .. } = rustgis_geom::pole_loop(&ring, side) {
                    let pole = plane(Coord::new(0.0, if north { 90.0 } else { -90.0 })).y;
                    area.expand(Coord::new(source.min_x, pole));
                    area.expand(Coord::new(source.max_x, pole));
                }
            }
        }
        row.for_each_coord(|p| {
            if let Some(p) = to.point(p).filter(|p| !geographic || p.y.abs() < 90.0 - rustgis_geom::POLE_TOLERANCE) {
                area.expand(plane(p));
            } else {
                valid = false;
            }
        });
    }
    if !valid || area.is_empty() {
        return Ok(None);
    }
    let domain = source.union(&area);
    let margin = domain.width().max(domain.height()) / f64::from(1_u32 << 25);
    let area = area.padded(0.0, margin.max(1e-8));
    if !corners(area).iter().all(|p| p.is_finite())
        || (area.width() >= source.width() * 0.75 && area.height() >= source.height() * 0.75 && area.intersects(&source))
    {
        return Ok(None);
    }
    let native = if geographic {
        let [lo, hi] = corners(area).map(plane_to_lonlat);
        Extent::from_points(lo, hi)
    } else {
        area
    };
    // The geographic box identifies a spatial request. The reader uses the exact native
    // box for projected inputs and does its geometry test there.
    let extent = if geographic { native } else { crs.to(Crs::LonLat).ok().map_or(Extent::EMPTY, |to| to.extent(&native)) };
    Ok((!extent.is_empty()).then_some(rustgis_data::source::Request {
        extent: Some(extent),
        limit: rustgis_data::source::MAX_LIMIT,
        own: (!geographic).then_some((crs, native)),
    }))
}

/// Whether a run works in `crs`: [`rustgis_analysis::works_in`].
fn works_in(crs: Crs) -> bool {
    rustgis_analysis::works_in(crs)
}

/// Whether `spec` is a GeoLibre tool's ([`rustgis_geolibre::PREFIX`]).
fn is_geolibre(spec: &rustgis_analysis::ToolSpec) -> bool {
    #[cfg(feature = "geolibre")]
    {
        spec.id.starts_with(rustgis_geolibre::PREFIX)
    }
    #[cfg(not(feature = "geolibre"))]
    {
        let _ = spec;
        false
    }
}

/// The projected system every vector map layer a GeoLibre tool's run names is held in, when
/// [`rustgis_geolibre::own_system`] stages them in it: their systems and extents, read from the
/// layers (`full`, else the map). A layer with no geometry (a table) and a raster take no part;
/// `None` when no layer does.
#[cfg(feature = "geolibre")]
fn geolibre_held_system(
    map: &rustgis_map::Map,
    spec: &rustgis_analysis::ToolSpec,
    params: &Value,
    full: &std::collections::HashMap<String, Dataset>,
) -> Option<Crs> {
    use rustgis_analysis::ParamKind as K;
    let blank = |v: &&Value| v.is_null() || v.as_str().is_some_and(|s| s.trim().is_empty());
    let (mut held, mut extents) = (Vec::new(), Vec::new());
    for p in spec
        .params
        .iter()
        .filter(|p| matches!(p.kind, K::Layer | K::PolygonLayer | K::PointLayer | K::LineLayer | K::VectorLayer | K::VectorLayers))
    {
        if let Some(value) = params.get(p.name).filter(|v| !blank(v)) {
            let names = if p.kind == K::VectorLayers {
                rustgis_analysis::layer_list(value).unwrap_or_default()
            } else {
                value.as_str().into_iter().collect()
            };
            for name in names {
                let ds = full
                    .get(name)
                    .or_else(|| full.get(&name.to_ascii_lowercase()))
                    .or_else(|| map.layer_by_name(name).filter(|l| !l.is_raster()).map(|l| &l.dataset));
                if let Some(ds) = ds.filter(|ds| ds.features.rows().any(|f| f.has_geometry())) {
                    held.push(ds.coord_crs());
                    extents.push(ds.lonlat_extent());
                }
            }
        }
    }
    rustgis_geolibre::own_system(&held, &extents)
}

/// The system a run works in: its first input's own ([`Dataset::coord_crs`]) when the tool works
/// in it and it is one tools work in ([`works_in`]), and a plugin's tool's when it is a local
/// engineering drawing, which the plugin is given in its own metres (#1971); else
/// longitude/latitude. A GeoLibre tool works in its layers' own system when
/// [`geolibre_held_system`] finds one, else in longitude/latitude.
fn work_system(
    map: &rustgis_map::Map,
    spec: Option<&rustgis_analysis::ToolSpec>,
    params: &Value,
    full: &std::collections::HashMap<String, Dataset>,
) -> Crs {
    use rustgis_analysis::ParamKind as K;
    let plugin = spec.is_some_and(|t| rustgis_plugins::split_id(t.id).is_some());
    // A GeoLibre tool is given its map layers as they are held when they are all held in one
    // projected system it stages in ([`rustgis_geolibre::own_system`], #4645); else in
    // longitude/latitude, as every external tool.
    #[cfg(feature = "geolibre")]
    if let Some(spec) = spec.filter(|t| t.id.starts_with(rustgis_geolibre::PREFIX)) {
        return geolibre_held_system(map, spec, params, full).unwrap_or(Crs::LonLat);
    }
    let Some(spec) = spec.filter(|t| t.works_in_own_system() || plugin) else { return Crs::LonLat };
    let blank = |v: &&Value| v.is_null() || v.as_str().is_some_and(|s| s.trim().is_empty());
    // A plugin tool may declare an optional vector layer before the supplied drawing input (#1971):
    // scan all supplied vector parameters so any Engineering drawing selects Crs::Engineering.
    if plugin {
        for kind in spec
            .params
            .iter()
            .filter(|p| matches!(p.kind, K::Layer | K::PolygonLayer | K::PointLayer | K::LineLayer | K::VectorLayer | K::VectorLayers))
        {
            let aliases = rustgis_analysis::param_aliases(spec, kind.name);
            let keys: &[&str] = if aliases.is_empty() { std::slice::from_ref(&kind.name) } else { aliases };
            for value in keys.iter().filter_map(|k| params.get(*k)).filter(|v| !blank(v)) {
                let names = if kind.kind == K::VectorLayers {
                    rustgis_analysis::layer_list(value).unwrap_or_default()
                } else {
                    value.as_str().into_iter().collect()
                };
                for name in names {
                    if full
                        .get(name)
                        .or_else(|| full.get(&name.to_ascii_lowercase()))
                        .or_else(|| map.layer_by_name(name).filter(|l| !l.is_raster()).map(|l| &l.dataset))
                        .is_some_and(|ds| {
                            ds.coord_crs() == Crs::Engineering
                                && (ds.geometry_type != rustgis_data::GeometryType::None || ds.features.rows().any(|f| f.has_geometry()))
                        })
                    {
                        return Crs::Engineering;
                    }
                }
            }
        }
        return Crs::LonLat;
    }
    // The tool's first layer parameter, under its name or one of the names it also accepts
    // (Join Field's `input`), taken as the tool takes it: the first that isn't blank. A table
    // given by its number (read unconverted, [`Inputs::table`]) or by name leaves the run in
    // longitude/latitude, as before: only a map layer decides the system.
    let Some(kind) = spec
        .params
        .iter()
        .find(|p| matches!(p.kind, K::Layer | K::PolygonLayer | K::PointLayer | K::LineLayer | K::VectorLayer | K::VectorLayers))
    else {
        return Crs::LonLat;
    };
    let aliases = rustgis_analysis::param_aliases(spec, kind.name);
    let keys: &[&str] = if aliases.is_empty() { std::slice::from_ref(&kind.name) } else { aliases };
    let value = keys.iter().filter_map(|k| params.get(*k)).find(|v| !blank(v)).unwrap_or(&Value::Null);
    let first = if kind.kind == K::VectorLayers {
        rustgis_analysis::layer_list(value).ok().and_then(|v| v.first().copied())
    } else {
        value.as_str()
    };
    let Some(first) = first else { return Crs::LonLat };
    // Files read whole are kept by the name they were given, streamed layers by lowercase name.
    full.get(first)
        .or_else(|| full.get(&first.to_ascii_lowercase()))
        .or_else(|| map.layer_by_name(first).filter(|l| !l.is_raster()).map(|l| &l.dataset))
        .map(Dataset::coord_crs)
        .filter(|c| works_in(*c))
        .unwrap_or(Crs::LonLat)
}

/// The inputs whose geometry the tool doesn't use, by lowercase name or standalone table key.
fn attributes_only(
    map: &rustgis_map::Map,
    tables: &[crate::project::Table],
    spec: Option<&rustgis_analysis::ToolSpec>,
    params: &Value,
) -> std::collections::HashSet<String> {
    let Some(spec) = spec else { return std::collections::HashSet::new() };
    // Built-in aliases have already been normalized into the declared layer parameters.
    let geometry = spec
        .params
        .iter()
        .filter(|p| p.kind == rustgis_analysis::ParamKind::Layer && spec.reads_geometry_of(p.name))
        .filter_map(|p| params.get(p.name));
    let table_id = |value: &Value| {
        if let Some(name) = value.as_str() {
            match project_input(map, tables, name, false) {
                Some(ProjectInput::Table(t)) => Some(t.id),
                _ => None,
            }
        } else {
            value.as_u64().and_then(|n| u32::try_from(n).ok())
        }
    };
    let same_input = |a: &Value, b: &Value| {
        a.as_str().zip(b.as_str()).is_some_and(|(a, b)| a.eq_ignore_ascii_case(b)) || table_id(a).is_some_and(|id| table_id(b) == Some(id))
    };
    spec.params
        .iter()
        .filter(|p| !spec.reads_geometry_of(p.name))
        .flat_map(|p| {
            let aliases = rustgis_analysis::param_aliases(spec, p.name);
            if aliases.is_empty() { std::slice::from_ref(&p.name) } else { aliases }
        })
        .filter_map(|k| params.get(k))
        .filter(|source| !geometry.clone().any(|target| same_input(source, target)))
        .filter_map(|v| v.as_str().map(str::to_ascii_lowercase).or_else(|| table_id(v).map(table_key)))
        .collect()
}

/// The layers a tool reads, in the system it works in ([`work_system`], [`Inputs::dataset`]):
/// its first input's own for a tool that works in it, every other input converted into it; else
/// longitude/latitude. An input with a place that system can't hold has the run work in
/// longitude/latitude instead, and a message says so (the conversions made for the first attempt
/// are dropped then, and the inputs read again in longitude/latitude, a feature with a place
/// that has none there either read without its geometry, [`inputs_in`]). Returns the system,
/// the keys of the inputs read in their own coordinates for attributes alone, and the first input
/// that is a local engineering drawing ([`refuse_engineering_mix`]).
fn work_inputs(
    map: &rustgis_map::Map,
    tables: &[crate::project::Table],
    spec: Option<&rustgis_analysis::ToolSpec>,
    params: &Value,
    full: &mut std::collections::HashMap<String, Dataset>,
    messages: &mut Vec<String>,
    losses: &mut Vec<LossMessage>,
    left_out_whole: &mut std::collections::HashSet<String>,
) -> Result<(Crs, std::collections::HashSet<String>, Option<String>), String> {
    // A loss with its code; the rest as messages.
    let mut say = |said: Vec<rustgis_data::loss::Note>| {
        for note in said {
            match note.loss {
                Some(code) => losses.push(LossMessage { code, text: note.text }),
                None => messages.push(note.text),
            }
        }
    };
    let work = work_system(map, spec, params, full);
    let mut unread = attributes_only(map, tables, spec, params);
    let engineering = refuse_engineering_mix(map, spec, params, full, work, &unread)?;
    if work != Crs::LonLat {
        match inputs_in(map, tables, spec, params, full, work, &unread, left_out_whole) {
            Ok((converted, said)) => {
                full.extend(converted);
                say(said);
                return Ok((work, unread, engineering));
            }
            // A local engineering drawing has no place in longitude/latitude to fall back on: an
            // input it can't take is the run's error (#1971).
            Err(e) if work == Crs::Engineering => return Err(e),
            Err(e) => {
                // A Cancel isn't a place that can't be held.
                rustgis_data::progress::check().map_err(|e| e.to_string())?;
                let name = spec.map_or("The tool", |t| t.name);
                say(vec![rustgis_data::loss::Note::plain(format!("{name} worked in longitude/latitude, not {}: {e}", work.label()))]);
            }
        }
    }
    // A definition query can read geometry even when the join itself doesn't. Keep the
    // longitude/latitude conversion in that case, including its notice for unplaceable features.
    unread.retain(|key| {
        !map.layer_by_name(key).is_some_and(|layer| {
            let ds = full.get(key).unwrap_or(&layer.dataset);
            layer.definition_query.as_deref().is_some_and(|query| {
                rustgis_data::query::parse_fields(query, ds).is_ok_and(|expr| rustgis_data::query::uses_geometry(&expr))
            })
        })
    });
    let (converted, said) = inputs_in(map, tables, spec, params, full, Crs::LonLat, &unread, left_out_whole)?;
    full.extend(converted);
    say(said);
    Ok((Crs::LonLat, unread, engineering))
}

/// Refuses a tool's run that would take a local engineering drawing for a place on the globe
/// (#1971): one combining it with a georeferenced input, or a built-in tool working on the globe
/// (in longitude/latitude, or measuring on the WGS 84 ellipsoid); a plugin's tool is given it in
/// its own metres instead (`rustgis_plugins::tools`). Inputs read for their attributes alone
/// (`unread`) don't count. The first input that is a drawing, vector or raster, when one is: what
/// the run makes from it holds no place on the globe either ([`MapInputs::hold_results`]).
fn refuse_engineering_mix(
    map: &rustgis_map::Map,
    spec: Option<&rustgis_analysis::ToolSpec>,
    params: &Value,
    full: &std::collections::HashMap<String, Dataset>,
    work: Crs,
    unread: &std::collections::HashSet<String>,
) -> Result<Option<String>, String> {
    use rustgis_analysis::ParamKind as K;
    let Some(spec) = spec else { return Ok(None) };
    let plugin = rustgis_plugins::split_id(spec.id).is_some();
    // The first engineering input, whether one is a vector layer, whether countPoints measures
    // line lengths or polygon areas on the globe, and the first georeferenced input.
    let (mut engineering, mut vector, mut count_points_measures, mut georeferenced) = (None::<&str>, false, false, None::<&str>);
    for p in spec.params {
        let raster = matches!(p.kind, K::RasterLayer | K::RasterLayers);
        if !raster && !matches!(p.kind, K::Layer | K::PolygonLayer | K::PointLayer | K::LineLayer | K::VectorLayer | K::VectorLayers) {
            continue;
        }
        let aliases = rustgis_analysis::param_aliases(spec, p.name);
        let keys: &[&str] = if aliases.is_empty() { std::slice::from_ref(&p.name) } else { aliases };
        for value in keys.iter().filter_map(|k| params.get(*k)) {
            let names = match p.kind {
                K::VectorLayers | K::RasterLayers => rustgis_analysis::layer_list(value).unwrap_or_default(),
                _ => value.as_str().into_iter().collect(),
            };
            for name in names {
                if unread.contains(&name.to_ascii_lowercase()) {
                    continue;
                }
                let system = if raster {
                    map.layer_by_name(name).and_then(|l| l.raster.as_ref()).and_then(super::navigate::raster_system)
                } else {
                    let ds = full
                        .get(name)
                        .or_else(|| full.get(&name.to_ascii_lowercase()))
                        .or_else(|| map.layer_by_name(name).filter(|l| !l.is_raster()).map(|l| &l.dataset));
                    if spec.id == "countPoints"
                        && p.name == "points"
                        && ds.is_some_and(|ds| {
                            matches!(ds.geometry_type, rustgis_data::GeometryType::Polyline | rustgis_data::GeometryType::Polygon)
                        })
                    {
                        count_points_measures = true;
                    }
                    ds.filter(|ds| ds.geometry_type != rustgis_data::GeometryType::None || ds.features.rows().any(|f| f.has_geometry()))
                        .map(Dataset::coord_crs)
                };
                match system {
                    Some(Crs::Engineering) => {
                        engineering.get_or_insert(name);
                        vector |= !raster;
                    }
                    Some(_) => {
                        georeferenced.get_or_insert(name);
                    }
                    None => {}
                }
            }
        }
    }
    let Some(eng) = engineering else { return Ok(None) };
    if let Some(other) = georeferenced {
        return Err(format!(
            "{}: {eng} is a local engineering drawing, with no place on the globe, and {other} is georeferenced: a tool can't combine them",
            spec.name
        ));
    }
    if vector && !plugin && (work == Crs::LonLat || spec.measures_on_the_ground() || count_points_measures) {
        let tail = if spec.id == "calculateGeometry" { "; the attribute table's Calculate Geometry measures it in metres" } else { "" };
        return Err(format!(
            "{} works on the globe, where {eng}, a local engineering drawing, has no place; tools that work in a layer's own plane (such as Clip, Buffer, Dissolve and Near) take it{tail}",
            spec.name
        ));
    }
    Ok(Some(eng.to_string()))
}

/// Copies of the layers a tool reads converted into `work`, by lowercase name: those read whole
/// (streamed layers, files) and each other layer or standalone table with geometry it names whose
/// coordinates are in another system. Nothing is copied for a layer already in `work`. In
/// longitude/latitude, a feature with a place that can't be given there is read without its
/// geometry, and one notice says how many of each layer were.
fn inputs_in(
    map: &rustgis_map::Map,
    tables: &[crate::project::Table],
    spec: Option<&rustgis_analysis::ToolSpec>,
    params: &Value,
    full: &std::collections::HashMap<String, Dataset>,
    work: Crs,
    unread: &std::collections::HashSet<String>,
    left_out_whole: &mut std::collections::HashSet<String>,
) -> Result<(std::collections::HashMap<String, Dataset>, Vec<rustgis_data::loss::Note>), String> {
    let mut converted = std::collections::HashMap::new();
    // The converted inputs with edges that bend ([`bent_edges`]): name, how many, how far.
    let mut bent: Vec<(String, usize, f64)> = Vec::new();
    let reads_edges = work != Crs::LonLat && spec.is_some_and(rustgis_analysis::ToolSpec::reads_edges);
    let mut say = |original: &Dataset, c: &Dataset| -> Result<(), String> {
        if reads_edges {
            let (n, far) = bent_edges(original, c, work)?;
            if n > 0 {
                bent.push((original.name.clone(), n, far));
            }
        }
        Ok(())
    };
    // The inputs with features read without their geometry, a place of theirs having none in
    // longitude/latitude: name, how many. In `work`, another system, such a place sends the run
    // to longitude/latitude instead ([`work_inputs`]), where the feature is read without it,
    // rather than the run refused.
    let mut unplaced: Vec<(String, usize)> = Vec::new();
    let mut convert = |ds: &'_ Dataset| -> Result<Option<Dataset>, String> {
        // A local engineering drawing is never converted (#1971): reached only for a run on
        // engineering inputs alone, or a plugin's tool ([`refuse_engineering_mix`]).
        if ds.coord_crs() == Crs::Engineering {
            return Ok(None);
        }
        if work != Crs::LonLat {
            return Ok(match ds.in_crs(work)? {
                std::borrow::Cow::Owned(c) => Some(c),
                std::borrow::Cow::Borrowed(_) => None,
            });
        }
        let (c, n) = ds.in_lonlat_leaving_out()?;
        if n > 0 {
            unplaced.push((ds.name.clone(), n));
        }
        Ok(match c {
            std::borrow::Cow::Owned(c) => Some(c),
            std::borrow::Cow::Borrowed(_) => None,
        })
    };
    for (key, ds) in full {
        // One without geometry reads alike in any system, as below.
        if unread.contains(&key.to_ascii_lowercase()) || ds.geometry_type == rustgis_data::GeometryType::None {
            continue;
        }
        if let Some(c) = convert(ds)? {
            say(ds, &c)?;
            converted.insert(key.clone(), c);
        }
    }
    // Every text the parameters hold that names a layer, not only layer parameters: a tool may
    // name one elsewhere, and a layer it reads must be in the system it works in. Not the name
    // its output is given, which it doesn't read.
    fn texts<'v>(v: &'v Value, out: &mut Vec<&'v str>) {
        match v {
            Value::String(s) => out.push(s),
            Value::Array(a) => a.iter().for_each(|x| texts(x, out)),
            Value::Object(o) => o.values().for_each(|x| texts(x, out)),
            _ => {}
        }
    }
    let mut names = layer_names(spec, params);
    match params {
        Value::Object(o) => o.iter().filter(|(k, _)| k.as_str() != "output").for_each(|(_, v)| texts(v, &mut names)),
        other => texts(other, &mut names),
    }
    for n in names {
        let key = n.to_ascii_lowercase();
        if full.contains_key(&key) || converted.contains_key(&key) || unread.contains(&key) {
            continue;
        }
        // A layer, or a standalone table with geometry; one without reads alike in any system.
        if let Some(ds) = project_input(map, tables, n, false)
            .filter(|i| !matches!(i, ProjectInput::Layer(l) if l.is_raster()))
            .map(|i| i.dataset())
            .filter(|d| d.geometry_type != rustgis_data::GeometryType::None)
            && let Some(c) = convert(ds)?
        {
            say(ds, &c)?;
            converted.insert(key, c);
        }
    }
    // A standalone table given by its number ([`Inputs::table`]), as one given by name: under a
    // layer parameter (or a name it also accepts), the only place a number is a table's.
    let mut ids = Vec::new();
    if let Some(spec) = spec {
        use rustgis_analysis::ParamKind as K;
        let layers = spec
            .params
            .iter()
            .filter(|p| matches!(p.kind, K::Layer | K::PolygonLayer | K::PointLayer | K::LineLayer | K::VectorLayer | K::VectorLayers));
        for p in layers {
            let aliases = rustgis_analysis::param_aliases(spec, p.name);
            let keys: &[&str] = if aliases.is_empty() { std::slice::from_ref(&p.name) } else { aliases };
            for v in keys.iter().filter_map(|k| params.get(*k)) {
                let one = std::slice::from_ref(v);
                ids.extend(v.as_array().map_or(one, Vec::as_slice).iter().filter_map(Value::as_u64));
            }
        }
    }
    for t in tables.iter().filter(|t| ids.contains(&u64::from(t.id))) {
        let key = table_key(t.id);
        if unread.contains(&key) || t.dataset.geometry_type == rustgis_data::GeometryType::None {
            continue;
        }
        if let Some(c) = convert(&t.dataset)? {
            say(&t.dataset, &c)?;
            converted.insert(key, c);
        }
    }
    // One notice for them all, naming each layer.
    let mut said = Vec::new();
    // The layers read whole (streamed ones, files) with features read without their geometry.
    for (key, ds) in full {
        if unplaced.iter().any(|(name, _)| *name == ds.name) {
            left_out_whole.insert(key.to_ascii_lowercase());
        }
    }
    if !unplaced.is_empty() {
        let name = spec.map_or("The tool", |t| t.name);
        let n: usize = unplaced.iter().map(|(_, n)| n).sum();
        let layers = unplaced.iter().map(|(layer, n)| format!("'{layer}' ({n})")).collect::<Vec<_>>().join(", ");
        // Counted over each whole layer, before the run's rows are narrowed to a selection: some may
        // be rows the tool doesn't read, so it isn't a coded loss.
        said.push(rustgis_data::loss::Note::plain(format!(
            "{name}: {n} feature(s) of {layers} have a place that can't be given in longitude/latitude, so any of them the tool reads have no geometry"
        )));
    }
    if !bent.is_empty() {
        let name = spec.map_or("The tool", |t| t.name);
        let n: usize = bent.iter().map(|(_, n, _)| n).sum();
        let far = bent.iter().map(|(.., far)| *far).fold(0.0, f64::max);
        let layers = bent.iter().map(|(layer, n, _)| format!("'{layer}' ({n})")).collect::<Vec<_>>().join(", ");
        said.push(rustgis_data::loss::Note::plain(format!(
            "{name}: {n} edge(s) of {layers}, converted into {}, are taken straight there, up to {far:.0} m from where a run in longitude/latitude takes them (straight on a Web Mercator map); their vertices are where they were",
            work.label()
        )));
    }
    Ok((converted, said))
}

/// The key a standalone table given by its number is converted under among a run's inputs
/// ([`inputs_in`]): one no layer's name can be.
fn table_key(id: u32) -> String {
    format!("\u{0}table {id}")
}

/// How far, on the ground, an edge converted into another system may move from where a run in
/// longitude/latitude takes it before a run says so: a metre.
const BENT_M: f64 = 1.0;

/// The edges of `original` that `converted`, its geometry converted vertex by vertex into `work`,
/// takes more than [`BENT_M`] from where a run in longitude/latitude takes them: straight in the
/// analysis plane there (Web Mercator, along a parallel for an edge running east), straight in
/// `work` here. A polygon ring's closing edge counts too, when the ring doesn't repeat its first
/// vertex. Their count, and how far the farthest moved, in metres: measured across the chord at a
/// quarter, half and three quarters of the edge (an edge across a transverse Mercator's central
/// meridian bends both ways, its middle staying on the chord), in ground metres whatever `work`'s
/// units. An edge under a kilometre in the analysis plane is skipped: its two readings part by
/// under a metre short of 88.9° from the equator (about L² tan φ / 8R).
pub(crate) fn bent_edges(original: &Dataset, converted: &Dataset, work: Crs) -> Result<(usize, f64), String> {
    use rustgis_geom::{Coord, lonlat_to_plane, plane_to_lonlat};
    /// Its parts' vertices, each with whether it is a polygon's ring, whose closing edge counts.
    fn parts(g: &rustgis_data::Geometry) -> Vec<(&[Coord], bool)> {
        match g {
            rustgis_data::Geometry::Line(parts) => parts.iter().map(|p| (p.as_slice(), false)).collect(),
            rustgis_data::Geometry::Polygon(polys) => polys.iter().flatten().map(|r| (r.as_slice(), true)).collect(),
            rustgis_data::Geometry::Point(_) | rustgis_data::Geometry::MultiPoint(_) => Vec::new(),
        }
    }
    /// The edges of a part: each pair of neighbours, and a ring's closing pair when it isn't
    /// closed already.
    fn edges(part: &[Coord], ring: bool) -> impl Iterator<Item = (Coord, Coord)> + '_ {
        let closing = ring.then(|| part.first().zip(part.last())).flatten().filter(|(a, b)| a != b).map(|(a, b)| (*b, *a));
        part.windows(2).filter_map(|w| Some((*w.first()?, *w.get(1)?))).chain(closing)
    }
    /// The edges of a part as [`edges`] gives them, by the indices of their two ends.
    fn edge_ends(part: &[Coord], ring: bool) -> impl Iterator<Item = (usize, usize)> {
        let n = part.len();
        let closing = (ring && n > 0 && part.first() != part.last()).then(|| (n - 1, 0));
        (1..n).map(|i| (i - 1, i)).chain(closing)
    }
    let (to_lonlat, into, back) = (original.lonlat_conversion()?, Crs::LonLat.to(work)?, work.to(Crs::LonLat)?);
    let (mut n, mut far) = (0usize, 0.0f64);
    for (i, (f, c)) in original.features.rows().zip(converted.features.rows()).enumerate() {
        if i.is_multiple_of(256) {
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
        }
        let (Some(g), Some(h)) = (f.geometry(), c.geometry()) else { continue };
        for ((part, ring), (held, _)) in parts(&g).into_iter().zip(parts(&h)) {
            // Each vertex converted once, not once for each edge it ends, keeping only the last
            // one converted and the first (for a ring's closing edge): the edges come in order.
            let first = part.first().and_then(|c| to_lonlat.point(*c));
            let mut last: Option<(usize, Option<Coord>)> = None;
            let mut at = |i: usize| match last {
                _ if i == 0 => first,
                Some((j, ll)) if j == i => ll,
                _ => {
                    let ll = part.get(i).and_then(|c| to_lonlat.point(*c));
                    last = Some((i, ll));
                    ll
                }
            };
            for ((ia, ib), (c0, c1)) in edge_ends(part, ring).zip(edges(held, ring)) {
                let (Some(a), Some(b)) = (at(ia), at(ib)) else { continue };
                let (pa, pb) = (lonlat_to_plane(a), lonlat_to_plane(b));
                // (Also skipped: a length that is no number, a coordinate being missing.)
                let length = (pb.x - pa.x).hypot(pb.y - pa.y);
                if length.is_nan() || length < 1000.0 {
                    continue;
                }
                let (dx, dy) = (c1.x - c0.x, c1.y - c0.y);
                let chord = dx.hypot(dy);
                // In metres: the chord's ground length over its length in `work`'s units.
                let (Some(e0), Some(e1)) = (back.point(c0), back.point(c1)) else { continue };
                let per_unit = rustgis_geom::wgs84_inverse(e0, e1).0 / chord;
                // (Ends that meet in `work` give no chord to measure across.)
                if !per_unit.is_finite() {
                    continue;
                }
                // How far the edge as a run in longitude/latitude takes it lies across the chord
                // (not along it: where a point is along an edge differs between the planes, a
                // meridian's middle by some 280 m over a degree).
                let across = |t: f64| {
                    let on = plane_to_lonlat(Coord::new(pa.x + t * (pb.x - pa.x), pa.y + t * (pb.y - pa.y)));
                    into.point(on).map(|m| ((m.x - c0.x) * dy - (m.y - c0.y) * dx).abs() / chord * per_unit)
                };
                let d = [0.25, 0.5, 0.75].into_iter().filter_map(across).fold(0.0, f64::max);
                if d > BENT_M {
                    n += 1;
                    far = far.max(d);
                }
            }
        }
    }
    Ok((n, far))
}

/// The executor's source-read choice, shared with pure permission planning.
/// Selected in-memory windows need no whole read, except for the PMTiles exporter.
pub(crate) fn reads_full_source(layer: &rustgis_map::Layer, spec: Option<&rustgis_analysis::ToolSpec>) -> bool {
    layer.is_streamed() && (layer.selection.is_empty() || spec.is_some_and(|t| t.id == "vectorToPmtiles"))
}

/// The layers a tool's parameters name: the values of its layer parameters (all of them, for a
/// tool without a spec), so a field or text value that happens to match a layer's name isn't one.
pub(crate) fn layer_names<'v>(spec: Option<&rustgis_analysis::ToolSpec>, params: &'v Value) -> Vec<&'v str> {
    fn names<'v>(v: &'v Value, out: &mut Vec<&'v str>) {
        match v {
            Value::String(s) => out.push(s),
            Value::Array(a) => a.iter().for_each(|x| names(x, out)),
            Value::Object(o) => o.values().for_each(|x| names(x, out)),
            _ => {}
        }
    }
    use rustgis_analysis::ParamKind as K;
    let mut named = Vec::new();
    match spec {
        Some(spec) => {
            for p in spec.params {
                if let Some(v) = params.get(p.name) {
                    if p.kind == K::VectorLayers {
                        if let Ok(layers) = rustgis_analysis::layer_list(v) {
                            named.extend(layers);
                        }
                    } else if matches!(p.kind, K::Layer | K::PolygonLayer | K::PointLayer | K::LineLayer | K::VectorLayer) {
                        names(v, &mut named);
                    }
                }
            }
        }
        None => names(params, &mut named),
    }
    named
}

/// Every non-empty layer name a tool's parameters supply, vector or raster, in parameter order.
fn named_layers<'v>(spec: Option<&rustgis_analysis::ToolSpec>, params: &'v Value) -> Vec<&'v str> {
    use rustgis_analysis::ParamKind as K;
    let Some(spec) = spec else { return Vec::new() };
    let mut named = Vec::new();
    for p in spec.params {
        let Some(v) = params.get(p.name) else { continue };
        match p.kind {
            K::VectorLayers | K::RasterLayers => {
                if let Ok(layers) = rustgis_analysis::layer_list(v) {
                    named.extend(layers);
                }
            }
            K::Layer | K::PolygonLayer | K::PointLayer | K::LineLayer | K::VectorLayer | K::RasterLayer => match v {
                Value::String(s) if !s.trim().is_empty() => named.push(s.trim()),
                Value::Array(a) => named.extend(a.iter().filter_map(Value::as_str).map(str::trim).filter(|s| !s.is_empty())),
                _ => {}
            },
            _ => {}
        }
    }
    named
}

/// Takes out of `rows` those of the inputs whose extent isn't the layer's for the whole run: one the
/// tool reads whatever is selected or queried ([`reads_whole`]), and Tabulate Intersection's zones
/// where its classes are the same layer, an overlay that stays whole.
fn own_extent_rows(
    map: &rustgis_map::Map,
    spec: Option<&rustgis_analysis::ToolSpec>,
    params: &Value,
    rows: &mut std::collections::HashMap<String, Vec<usize>>,
) -> std::collections::HashMap<String, Vec<usize>> {
    let Some(spec) = spec else { return Default::default() };
    let key = |param: &str| map.layer_by_name(params.get(param)?.as_str()?.trim()).map(|l| l.name.to_ascii_lowercase());
    let own = |param: &str| {
        reads_whole(spec.id, param) || ((spec.id, param) == ("tabulateIntersection", "zones") && key("zones") == key("classes"))
    };
    spec.params.iter().filter(|p| own(p.name)).filter_map(|p| rows.remove_entry(&key(p.name)?)).collect()
}

/// Whether a feature of `ds` is inside the environment's extent `e` ([`env_rows`]): its box in
/// longitude/latitude meets it, as in a run in longitude/latitude (which reads the whole layer
/// converted too): no box in the layer's own system tests that, a box there around the extent
/// missing a feature whose box in longitude/latitude meets it. One with a place that can't be read
/// in longitude/latitude is admitted by its own box meeting the extent's there; a layer that can't
/// be read in longitude/latitude at all admits none (and the run says none is inside).
fn env_meets(ds: &Dataset, e: rustgis_geom::Extent) -> impl Fn(&rustgis_data::Geometry) -> bool + '_ {
    let own = std::cell::OnceCell::new();
    // A test of each, the features kept as they are: not a missing grid's loss. A local
    // engineering drawing's as its map draws it, where its map's extent was taken (#1971).
    let to_lonlat = ds.drawn_conversion().ok().map(rustgis_data::raster::Reprojection::unnoted);
    move |g: &rustgis_data::Geometry| match &to_lonlat {
        Some(to) if to.is_identity() => g.extent().intersects(&e),
        Some(to) => Dataset::geometry_to_lonlat_by(to, g)
            .map_or_else(|_| g.extent().intersects(own.get_or_init(|| ds.extent_from_lonlat(&e))), |g| g.extent().intersects(&e)),
        None => false,
    }
}

/// The rows of `ds` whose bounding box in longitude/latitude meets `e`, plus how many features
/// admitted by `definition_query` (when given) had no geometry and so were left out.
fn extent_rows_of(
    name: &str,
    ds: &Dataset,
    e: rustgis_geom::Extent,
    definition_query: Option<&str>,
) -> Result<(Vec<usize>, usize), String> {
    let meets = env_meets(ds, e);
    // An unreadable query leaves every row unfiltered, matching `Layer::resolve_rows`.
    let query = definition_query.and_then(|q| rustgis_data::rows::Query::compile(Some(q), ds).ok()).filter(|q| q.is_filtered());
    let query_env = rustgis_data::query::Env::default();
    // (Each feature converted: a Cancel is looked for every 256 of them.)
    let mut rows = Vec::new();
    let mut no_geometry = 0usize;
    for (i, r) in ds.features.rows().enumerate() {
        if i.is_multiple_of(256) {
            rustgis_data::progress::check().map_err(|e| format!("{name}: {e}"))?;
        }
        match r.geometry() {
            Some(g) if meets(&g) => rows.push(i),
            Some(_) => {}
            None if query.as_ref().is_none_or(|q| q.matches(ds, i, &query_env)) => no_geometry += 1,
            None => {}
        }
    }
    Ok((rows, no_geometry))
}

/// One loss notice for all null-geometry features left out by the environment's extent across
/// restricted inputs.
fn extent_null_geometry_loss(layers: &[(String, usize)]) -> Option<LossMessage> {
    let total: usize = layers.iter().map(|(_, n)| *n).sum();
    if total == 0 {
        return None;
    }
    let text = match layers {
        [(name, 1)] => {
            format!("{name}: 1 feature without a geometry is not inside the environment's extent, so it was left out")
        }
        [(name, count)] => {
            format!("{name}: {count} features without a geometry are not inside the environment's extent, so they were left out")
        }
        _ => {
            let names: Vec<&str> = layers.iter().map(|(name, _)| name.as_str()).collect();
            format!(
                "{total} features without a geometry in {} are not inside the environment's extent, so they were left out",
                names.join(", ")
            )
        }
    };
    Some(LossMessage { code: LossCode::DroppedFeature, text })
}

/// What [`env_rows`] did for the run's environment extent.
#[derive(Default)]
struct EnvRows {
    rows: std::collections::HashMap<String, Vec<usize>>,
    /// Display names of layers restricted by the extent, in parameter order.
    restricted: Vec<String>,
    /// Layers with null-geometry features left out by the extent, and how many each lost.
    null_geometry: Vec<(String, usize)>,
    /// True when the extent applied to Merge's multi-layer `inputs` parameter.
    multi_input: bool,
    /// True when at least one main input's selection took precedence over the extent.
    selection_used: bool,
    /// True when at least one main input contributes at least one row (selected or inside extent).
    any_contributed: bool,
}

/// The environment's rows for a run, refusing a run whose main input(s) contribute no features
/// inside the extent (which would otherwise process everything, or nothing), and noting when an
/// extent was set on a run naming a layer without restricting anything (such as network or raster
/// tools).
fn env_inputs(
    map: &rustgis_map::Map,
    full: &std::collections::HashMap<String, Dataset>,
    env: &crate::project::GpEnvironment,
    spec: Option<&rustgis_analysis::ToolSpec>,
    params: &Value,
    messages: &mut Vec<String>,
    losses: &mut Vec<LossMessage>,
) -> Result<EnvRows, String> {
    if env.extent.is_none() {
        return Ok(EnvRows::default());
    }
    let out = env_rows(map, full, env, spec, params)?;
    if !out.restricted.is_empty() && !out.any_contributed {
        return Err(format!("no features of {} are inside the environment's extent", out.restricted.join(", ")));
    }
    if let Some(loss) = extent_null_geometry_loss(&out.null_geometry) {
        losses.push(loss);
    }
    if out.restricted.is_empty() && !out.selection_used {
        let named = named_layers(spec, params);
        if let Some(&first) = named.first() {
            let layer = map.layer_by_name(first).map_or(first, |l| l.name.as_str());
            let msg = match spec {
                Some(spec) => format!("the environment's extent wasn't used: {} doesn't cut {layer} to it", spec.name),
                None => format!("the environment's extent wasn't used on {layer}"),
            };
            messages.push(msg);
        }
    }
    Ok(out)
}

/// Whether `name` may name a layer: the tool declares it as one, or not at all, or there is no
/// spec. A plugin's text of a main input's name doesn't, though its value may name a layer (#5994).
fn declares_layer(spec: Option<&rustgis_analysis::ToolSpec>, name: &str) -> bool {
    use rustgis_analysis::ParamKind as K;
    spec.and_then(|t| t.params.iter().find(|p| p.name == name)).is_none_or(|p| {
        matches!(
            p.kind,
            K::Layer | K::PolygonLayer | K::PointLayer | K::LineLayer | K::VectorLayer | K::VectorLayers | K::RasterLayer | K::RasterLayers
        )
    })
}

/// The tool's one main input layer as `params` name it: `target`, then `input`, then `polygons`,
/// then `zones`, passing over one that isn't a layer ([`declares_layer`]).
fn single_input<'v>(spec: Option<&rustgis_analysis::ToolSpec>, params: &'v Value) -> Option<(&'static str, &'v str)> {
    ["target", "input", "polygons", "zones"]
        .into_iter()
        .filter(|k| declares_layer(spec, k))
        .find_map(|k| params.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(|name| (k, name)))
}

/// The rows of the tool's main input(s) inside the environment's extent, when unselected: `target`,
/// then `input`, then `polygons`, then `zones`, or every layer in `inputs` (Merge). Overlay layers
/// (clip, erase, join, points…) and network layers stay whole.
fn env_rows(
    map: &rustgis_map::Map,
    full: &std::collections::HashMap<String, Dataset>,
    env: &crate::project::GpEnvironment,
    spec: Option<&rustgis_analysis::ToolSpec>,
    params: &Value,
) -> Result<EnvRows, String> {
    let mut out = EnvRows::default();
    let Some(e) = env.extent else { return Ok(out) };
    if let Some((param, input)) = single_input(spec, params) {
        // A tool that reads this layer whatever is selected has no selection to put first.
        let whole = spec.is_some_and(|t| reads_whole(t.id, param));
        // Calculate Geometry updates its whole input in place, and a Select tool looks at every
        // feature of its own: nothing is cut, and the run says so.
        if (whole && param == "input") || spec.is_some_and(|t| selects_in(t.id, param)) {
            return Ok(out);
        }
        // The layer the name finds (the first of that name), as the tool will.
        if let Some(l) = map.layer_by_name(input).filter(|l| !l.is_raster()) {
            if !l.selection.is_empty() && !whole {
                out.selection_used = true;
                out.any_contributed = true;
            } else {
                let key = l.name.to_ascii_lowercase();
                let ds = full.get(&key).unwrap_or(&l.dataset);
                let query = (!whole).then_some(l.definition_query.as_deref()).flatten();
                let (rows, no_geometry) = extent_rows_of(&l.name, ds, e, query)?;
                if no_geometry > 0 {
                    out.null_geometry.push((l.name.clone(), no_geometry));
                }
                out.any_contributed = !rows.is_empty();
                out.restricted.push(l.name.clone());
                out.rows.insert(key, rows);
            }
        }
        return Ok(out);
    }
    let has_vector_layers_inputs =
        spec.is_none_or(|t| t.params.iter().any(|p| p.name == "inputs" && p.kind == rustgis_analysis::ParamKind::VectorLayers));
    if has_vector_layers_inputs
        && let Some(v) = params.get("inputs")
        && let Ok(names) = rustgis_analysis::layer_list(v)
    {
        out.multi_input = true;
        let mut seen = std::collections::HashSet::new();
        for name in names {
            if let Some(l) = map.layer_by_name(name) {
                if l.is_raster() {
                    continue;
                }
                let key = l.name.to_ascii_lowercase();
                if !seen.insert(key.clone()) {
                    continue;
                }
                if !l.selection.is_empty() {
                    out.selection_used = true;
                    out.any_contributed = true;
                } else {
                    let ds = full.get(&key).unwrap_or(&l.dataset);
                    let (rows, no_geometry) = extent_rows_of(&l.name, ds, e, l.definition_query.as_deref())?;
                    if no_geometry > 0 {
                        out.null_geometry.push((l.name.clone(), no_geometry));
                    }
                    out.any_contributed |= !rows.is_empty();
                    out.restricted.push(l.name.clone());
                    out.rows.insert(key, rows);
                }
            } else if let Some(ds) = full.get(name)
                && seen.insert(name.to_string())
            {
                let (rows, no_geometry) = extent_rows_of(name, ds, e, None)?;
                if no_geometry > 0 {
                    out.null_geometry.push((name.to_string(), no_geometry));
                }
                out.any_contributed |= !rows.is_empty();
                out.restricted.push(name.to_string());
                out.rows.insert(name.to_string(), rows);
            }
        }
    }
    Ok(out)
}

impl Inputs for MapInputs<'_> {
    #[cfg(not(target_arch = "wasm32"))]
    fn zone_raster(&self, layer: &str) -> Option<&dyn rustgis_analysis::rasterops::ZoneRaster> {
        let name = &self.snap.map.layer_by_name(layer)?.name;
        self.zonal.as_ref().filter(|reader| reader.layer() == name).map(|reader| reader as &dyn rustgis_analysis::rasterops::ZoneRaster)
    }

    fn table_names(&self) -> Vec<String> {
        self.snap.tables.iter().map(|t| t.dataset.name.clone()).collect()
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn open_input(&self, path: &str, what: &str) -> Result<Box<dyn rustgis_analysis::FileReader>, String> {
        if path.is_empty() {
            return Err(format!("{what} is required"));
        }
        rustgis_data::open_guard::check(std::path::Path::new(path)).map_err(|e| format!("{what}: {e}"))?;
        let file = std::fs::File::open(path).map_err(|e| format!("{what} '{path}' can't be opened: {e}"))?;
        let metadata = file.metadata().map_err(|e| format!("{what}: {e}"))?;
        if !metadata.is_file() {
            return Err(format!("{what}: choose a regular file"));
        }
        Ok(Box::new(file))
    }

    fn vector_to_pmtiles(
        &self,
        dataset: &Dataset,
        rows: &[usize],
        min_zoom: u8,
        max_zoom: u8,
        source_layer: &str,
        file_name: &str,
    ) -> Result<(Vec<u8>, Vec<String>), String> {
        use crate::render::rustgis_tiles::vector_export::export_within;
        let out = self.file_within(file_name, |limit| export_within(dataset, rows, min_zoom, max_zoom, source_layer, limit))?;
        Ok((out.bytes, out.messages))
    }
    fn raster_to_pmtiles(&self, layer: &str, min_zoom: u8, max_zoom: u8, webp: bool, file_name: &str) -> Result<Vec<u8>, String> {
        let map = &self.snap.map;
        let layer = map.layer_by_name(layer).ok_or_else(|| format!("no raster layer named '{layer}'"))?;
        let raster = layer.raster.as_ref().ok_or_else(|| format!("no raster layer named '{}'", layer.name))?;
        super::effects::whole_for_tiles(map, layer)?;
        // The export waits for an overview still being read (up to two minutes): only where this
        // run may wait.
        if raster.overview_reading() && !self.waits {
            return Err(format!("{}: {}", layer.name, super::raster::OVERVIEW_PENDING));
        }
        let opacity = map.layer_opacity(layer);
        // Drawn from its file as the map draws it, under the open guard the layer kept (#4005).
        self.file_within(file_name, |limit| {
            raster.open_guard.with(|| {
                let tone = layer.tone.as_ref();
                crate::render::raster_export::export_within(raster, layer.anonymous, tone, min_zoom..=max_zoom, opacity, webp, limit)
            })
        })
    }
    fn dataset(&self, layer: &str) -> Option<&Dataset> {
        // (A standalone table converted for the run is had by its number, [`table_key`].)
        if layer.starts_with('\0') {
            return None;
        }
        self.loaded
            .get(layer)
            .or_else(|| self.loaded.get(&layer.to_ascii_lowercase()))
            // A layer read as it is only in the system the tool works in: one in another system is
            // converted before the run ([`work_inputs`]) when the tool names it, and isn't read
            // in its own coordinates otherwise.
            .or_else(|| {
                project_input(&self.snap.map, &self.snap.tables, layer, false)
                    .map(|i| i.dataset())
                    // A table without geometry reads alike in any system, and so does a layer
                    // the tool reads only the attributes of.
                    .filter(|d| {
                        d.geometry_type == rustgis_data::GeometryType::None
                            || self.unread.contains(&layer.to_ascii_lowercase())
                            || d.coord_crs().to(self.work).is_ok_and(|to| to.is_identity())
                    })
            })
    }
    fn is_raster(&self, layer: &str) -> bool {
        // The layer [`Self::dataset`] finds by that name: what it loads or converts for the run is
        // that same layer ([`inputs_in`]), never a raster.
        self.snap.map.layer_by_name(layer).is_some_and(|l| l.raster.is_some())
    }
    fn table(&self, id: u32) -> Option<&Dataset> {
        // Converted before the run when the tool's parameters give its number ([`inputs_in`]);
        // else read as it is only in the system the tool works in, as a layer is, or when the
        // tool reads only its attributes (Join Field's join table).
        self.loaded.get(&table_key(id)).or_else(|| {
            self.snap.tables.iter().find(|t| t.id == id).map(|t| &t.dataset).filter(|d| {
                d.geometry_type == rustgis_data::GeometryType::None
                    || self.unread.contains(&table_key(id))
                    || d.coord_crs().to(self.work).is_ok_and(|to| to.is_identity())
            })
        })
    }
    fn work_crs(&self) -> Crs {
        self.work
    }
    fn project_crs(&self) -> Option<Crs> {
        self.snap.project
    }
    fn map_crs(&self) -> Result<Crs, String> {
        super::plugins::map_crs(&self.snap.map)
    }
    fn table_selection(&self, id: u32) -> &[usize] {
        self.rows
            .get(&table_key(id))
            .map(Vec::as_slice)
            .unwrap_or_else(|| self.snap.tables.iter().find(|t| t.id == id).map_or(&[], |t| t.selection.as_slice()))
    }
    fn pieces(&self, layer: &str, visit: &mut dyn FnMut(&Dataset) -> Result<(), String>) -> Option<Result<(), String>> {
        let (pieced, _) = self.pieced.as_ref().filter(|(p, _)| p.key == layer.to_ascii_lowercase())?;
        // Without pieces the run would take the empty dataset that stands in for the layer.
        let Some(l) = self.snap.map.layers.iter().find(|l| l.id == pieced.layer) else {
            return Some(Err(format!("{layer}: the layer is no longer in the map")));
        };
        // Errors of the read name the layer, as its read before the run does; the tool's are its own.
        let mut failed = false;
        let (mut rings, mut features) = (0usize, 0usize);
        let mut ids = pieced.track_ids.then(IdRuns::default);
        // What the read before a run checks and says of the layer read whole, said of its pieces
        // once all are read ([`inputs_in`], [`env_inputs`], [`narrow_to_queries`]).
        let mut inside = pieced.env_extent.is_none();
        let (mut unplaced, mut bent, mut bent_far) = (0usize, 0usize, 0.0f64);
        let (mut queried, mut shown, mut read_rows) = (0usize, 0usize, 0usize);
        let work = self.work;
        let reads_edges = work != Crs::LonLat && pieced.reads_edges;
        let mut on_piece = |piece: Dataset| -> Result<(), String> {
            // Pieces of an area are read in the system the run works in ([`streamed_inputs_with`]);
            // pieces of the whole layer are converted into it as the layer read whole would be.
            let mut piece = if in_work(&piece, work) || piece.coord_crs() == Crs::Engineering {
                piece
            } else if matches!(pieced.source, PiecedSource::Extent(_)) {
                failed = true;
                return Err(format!("{}: a piece of its area isn't in the system the run works in", l.name));
            } else if work == Crs::LonLat {
                let (converted, n) = piece.in_lonlat_leaving_out().inspect_err(|_| failed = true)?;
                unplaced += n;
                converted.into_owned()
            } else {
                let converted = piece.in_crs(work).inspect_err(|_| failed = true)?.into_owned();
                if reads_edges {
                    let (n, far) = bent_edges(&piece, &converted, work).inspect_err(|_| failed = true)?;
                    (bent, bent_far) = (bent + n, bent_far.max(far));
                }
                converted
            };
            if let Some(e) = pieced.env_extent.filter(|_| !inside) {
                let meets = env_meets(&piece, e);
                for (i, r) in piece.features.rows().enumerate() {
                    if i.is_multiple_of(256) {
                        rustgis_data::progress::check().map_err(|err| format!("{}: {err}", l.name)).inspect_err(|_| failed = true)?;
                    }
                    if r.geometry().is_some_and(|g| meets(&g)) {
                        inside = true;
                        break;
                    }
                }
            }
            // The rows the layer's definition query shows, as of the layer read whole: `@row_number`
            // counts the rows of the pieces before. A query that doesn't compile shows every row, as
            // [`rustgis_map::Layer::resolve_rows`] has it.
            let offset = read_rows;
            read_rows += piece.features.len();
            let query = rustgis_data::rows::Query::compile(l.definition_query.as_deref(), &piece).ok().filter(|q| q.is_filtered());
            if let Some(query) = query.filter(|_| pieced.filter_query) {
                queried += piece.features.len();
                let keep: Vec<bool> = (0..piece.features.len()).map(|r| query.matches_in_chunk(&piece, r, offset)).collect();
                let mut row = 0usize;
                piece.features.retain_rows(|_| {
                    let kept = keep.get(row).copied().unwrap_or(true);
                    row += 1;
                    kept
                });
                shown += piece.features.len();
            }
            // A projected plane has no pole to loop around.
            if work == Crs::LonLat {
                let (r, f) = rustgis_data::pole_loop_count((0..piece.features.len()).filter_map(|i| piece.features.geometry(i)));
                (rings, features) = (rings + r, features + f);
            }
            // The ids of the rows the tool is given, after the definition query, which its
            // selection's row numbers count.
            if let Some(ids) = ids.as_mut() {
                ids.extend(piece.features.rows().map(|f| f.id()), self.kept_now())
                    .map_err(|e| format!("{}: {e}", l.name))
                    .inspect_err(|_| failed = true)?;
            }
            let done = visit(&piece);
            failed = done.is_err();
            done
        };
        let read = match &pieced.source {
            PiecedSource::Extent(pieces) => l.visit_extent_pieces(pieces, piece_bytes(), &mut on_piece),
            PiecedSource::Whole(pieces) => l.visit_whole_pieces(pieces, piece_bytes(), &mut on_piece),
        };
        self.pieced_loops.set(Some((rings, features)));
        Some(match read {
            Ok(unread) => {
                if !inside {
                    return Some(Err(format!("no features of {} are inside the environment's extent", l.name.to_ascii_lowercase())));
                }
                if queried > 0 && shown == 0 {
                    return Some(Err(format!("{}: its definition query hides every feature the tool would read", l.name)));
                }
                let mut notes = super::whole::Unread::of(l.name.clone(), unread).lines();
                // As [`inputs_in`] says them of a layer read whole.
                let name = self.pieced_tool_name;
                if unplaced > 0 {
                    notes.push(rustgis_data::loss::Note::plain(format!(
                        "{name}: {unplaced} feature(s) of '{}' ({unplaced}) have a place that can't be given in longitude/latitude, so any of them the tool reads have no geometry",
                        l.name
                    )));
                }
                if bent > 0 {
                    notes.push(rustgis_data::loss::Note::plain(format!(
                        "{name}: {bent} edge(s) of '{}' ({bent}), converted into {}, are taken straight there, up to {bent_far:.0} m from where a run in longitude/latitude takes them (straight on a Web Mercator map); their vertices are where they were",
                        l.name,
                        work.label()
                    )));
                }
                *self.pieced_said.borrow_mut() = notes;
                *self.pieced_ids.borrow_mut() = ids;
                Ok(())
            }
            Err(e) if failed => Err(e),
            Err(e) => Err(rustgis_data::error::ErrorCode::with_context(&e, &l.name)),
        })
    }
    fn kept(&self) -> Option<&rustgis_data::memory::Kept> {
        self.pieced.as_ref().map(|_| self.kept_now())
    }
    fn pieces_pole_loops(&self, layer: &str) -> Option<(usize, usize)> {
        self.pieced.as_ref().filter(|(p, _)| p.key == layer.to_ascii_lowercase())?;
        self.pieced_loops.get()
    }
    fn selection(&self, layer: &str) -> &[usize] {
        let Some(l) = self.snap.map.layer_by_name(layer) else {
            if let Some(rows) = self.rows.get(layer) {
                return rows.as_slice();
            }
            // A standalone table, found by name where no layer has it (as [`project_input`] does):
            // its narrowed rows (definition query and selection), else its selection.
            return crate::project::find_table(&self.snap.tables, layer)
                .and_then(|i| self.snap.tables.get(i))
                .map_or(&[], |t| self.rows.get(&table_key(t.id)).map(Vec::as_slice).unwrap_or(&t.selection));
        };
        // Loaded selections and environment extents are already rows of the dataset returned
        // above. An extent containing none is refused before the run by `env_inputs`.
        self.rows.get(&l.name.to_ascii_lowercase()).map(Vec::as_slice).unwrap_or(&l.selection)
    }
    fn is_empty_selection(&self, layer: &str) -> bool {
        match self.snap.map.layer_by_name(layer) {
            Some(l) => self.rows.get(&l.name.to_ascii_lowercase()).is_some_and(Vec::is_empty),
            None => self.rows.get(layer).is_some_and(Vec::is_empty),
        }
    }
    fn extent_rows(&self, layer: &str) -> &[usize] {
        let Some(l) = self.snap.map.layer_by_name(layer) else { return &[] };
        self.extent_rows.get(&l.name.to_ascii_lowercase()).map_or(&[], Vec::as_slice)
    }
    /// The rows the run read for the layer, never its selection: a run given `selectedOnly: false`
    /// had the selection set aside before its rows were read ([`without_selection`]), so these are
    /// what the definition query (and an environment extent) keeps.
    fn query_rows(&self, layer: &str) -> &[usize] {
        // A standalone table's selection was set aside the same way.
        let Some(l) = self.snap.map.layer_by_name(layer) else { return self.selection(layer) };
        self.rows.get(&l.name.to_ascii_lowercase()).map_or(&[], Vec::as_slice)
    }
    fn projection_name(&self) -> Option<String> {
        self.flat().map(|(name, _, _)| name.clone())
    }
    fn project(&self, c: rustgis_geom::Coord) -> Option<rustgis_geom::Coord> {
        let (_, flat, to_meter) = self.flat()?;
        flat.forward(c).map(|m| rustgis_geom::Coord::new(m.x * to_meter, m.y * to_meter))
    }
    fn unproject(&self, m: rustgis_geom::Coord) -> Option<rustgis_geom::Coord> {
        let (_, flat, to_meter) = self.flat()?;
        flat.inverse(rustgis_geom::Coord::new(m.x / to_meter, m.y / to_meter))
    }
    fn map_edge(&self) -> Option<f64> {
        match &self.flat()?.1 {
            rustgis_map::projection::Flat::Mercator => Some(180.0),
            rustgis_map::projection::Flat::Custom(p) => p.edge().map(|e| e.lon),
        }
    }
    fn view_extent(&self) -> Option<rustgis_geom::Extent> {
        *self.view.get_or_init(|| view_extent(&self.snap))
    }
    fn own_dataset(&self, layer: &str) -> Option<Result<&Dataset, String>> {
        // As it is held, whatever the run's system: an `extent` naming it takes its whole box (#4071).
        let l = self.snap.map.layer_by_name(layer).filter(|l| l.raster.is_none())?;
        // One read from its source as the map needs it holds only the rows read so far.
        Some(match l.source {
            Some(_) => Err(format!("'{}' is read from its source as the map needs it, so its whole extent isn't held", l.name)),
            None => Ok(&l.dataset),
        })
    }
    fn raster(&self, layer: &str) -> Option<RasterInput<'_>> {
        let l = self.snap.map.layer_by_name(layer)?;
        let rl = l.raster.as_ref()?;
        let read = self.rasters.get(&l.name.to_ascii_lowercase()).map(std::sync::Arc::as_ref);
        // A layer that is part of its file (its subdataset: a PDF's layer or page, a NetCDF
        // variable) is given as its pixels: a tool given the file reads it whole (#3442). So is a
        // GrADS grid whose UNDEF cells are kept as values: a tool given the .ctl reads them as no
        // data (#3888).
        let whole = rl.subdataset.is_none() && !rl.undef_kept;
        // A suite tool stages a file read in place by its path: a preview without its overview
        // gives its header's grid for what the tool checks of it (its coordinates), not pixels.
        let staged = || rl.drawing_grid().map(std::sync::Arc::as_ref).filter(|_| self.by_path && rl.tiled && whole && rl.path.is_some());
        let pixels = read.or(rl.preview_ok("when no full read was requested, the tool uses its held input").map(std::sync::Arc::as_ref));
        let header_only = pixels.is_none();
        Some(RasterInput {
            raster: pixels.or_else(staged)?,
            path: rl.path.as_deref().filter(|_| whole),
            embedded: rl.embedded.as_deref().filter(|_| whole).map(|b| (rl.file_name.as_deref().unwrap_or("raster.tif"), b.as_slice())),
            header_only,
        })
    }
}

fn run(s: &mut Session, p: &Value) -> CmdResult {
    let tool = ps(p, "tool").ok_or_else(|| rustgis_data::error::ErrorCode::MissingParameter.message("tool is required"))?.to_string();
    let params = p.get("params").cloned().unwrap_or(json!({}));
    // A plugin's command in the web app leaves a GeoLibre tool's run to the app (#3890).
    if let Some(left) = super::plugins::geolibre_runs::left(s, &tool, &params) {
        return left;
    }
    run_tool_saying(s, &tool, &params)
}

/// Whether `inputs` is the wildcard `"*"` (either as a string or a single-element array `["*"]`).
pub(crate) fn is_wildcard_inputs(v: Option<&Value>) -> bool {
    v.and_then(Value::as_str).is_some_and(|val| val == "*")
        || v.and_then(Value::as_array).is_some_and(|arr| arr.len() == 1 && arr.first().and_then(Value::as_str) == Some("*"))
}

/// The most inputs one `gp.batch` runs over.
pub(crate) const MAX_BATCH_ITEMS: usize = 10_000;

/// Whether a folder batch runs files with this lowercase extension.
#[cfg(not(target_arch = "wasm32"))]
fn is_folder_target_ext(ext: &str) -> bool {
    rustgis_data::formats::by_extension(ext).is_some_and(|format| format.batch)
}

/// Whether a file with this lowercase extension may be a Shapefile or GeoPackage sidecar.
#[cfg(not(target_arch = "wasm32"))]
fn is_folder_sidecar_ext(ext: &str) -> bool {
    matches!(ext, "dbf" | "shx" | "prj" | "cpg" | "qpj" | "sbn" | "sbx" | "qix" | "xml" | "gpkg-wal" | "gpkg-shm" | "wal" | "shm")
}

/// Runs a geoprocessing tool in batch across multiple layers or files: under the control of the
/// run it is part of when there is one (a script the app runs on a thread of its own, with Cancel
/// in the status bar), so cancelling that run stops the batch between items and the batch says
/// how many it ran; under its own otherwise.
fn batch(s: &mut Session, p: &Value) -> CmdResult {
    use rustgis_analysis::control::Control;
    let control = rustgis_analysis::control::current().unwrap_or_else(|| if s.stoppable { Control::stoppable() } else { Control::new() });
    run_batch_with(s, p, &control)
}

/// Runs a geoprocessing tool in batch across multiple layers or files with cancellation and progress reporting.
pub fn run_batch_with(s: &mut Session, p: &Value, control: &std::sync::Arc<rustgis_analysis::control::Control>) -> CmdResult {
    // A raster file read in place is read once for the batch, not once an item.
    #[cfg(not(target_arch = "wasm32"))]
    let _reads = BatchReads::start();
    let tool_name = ps(p, "tool").ok_or_else(|| rustgis_data::error::ErrorCode::MissingParameter.message("tool is required"))?;
    let unknown = || {
        rustgis_data::error::ErrorCode::UnknownTool.message(format!(
            "no tool '{}'{}",
            crate::project_log::log_identifier(tool_name),
            rustgis_analysis::tool_suggestions(tool_name)
        ))
    };
    let tool_id = tool_id(tool_name).ok_or_else(unknown)?;
    let spec = rustgis_analysis::tool(tool_id).ok_or_else(unknown)?;

    if p.get("param").is_some_and(|v| !v.is_null() && !v.is_string()) {
        s.notify("gp.batch: 'param' must be a string, ignoring invalid value", false);
    }
    if p.get("batch_param").is_some_and(|v| !v.is_null() && !v.is_string()) {
        s.notify("gp.batch: 'batch_param' must be a string, ignoring invalid value", false);
    }
    if p.get("outputPattern").is_some_and(|v| !v.is_null() && !v.is_string()) {
        s.notify("gp.batch: 'outputPattern' must be a string, ignoring invalid value", false);
    }
    if p.get("output_pattern").is_some_and(|v| !v.is_null() && !v.is_string()) {
        s.notify("gp.batch: 'output_pattern' must be a string, ignoring invalid value", false);
    }
    if p.get("folder").is_some_and(|v| !v.is_null() && !v.is_string()) {
        s.notify("gp.batch: 'folder' must be a string, ignoring invalid value", false);
    }

    if let Value::Object(map) = p {
        let recognized = ["tool", "param", "batch_param", "outputPattern", "output_pattern", "params", "inputs", "folder"];
        let mut unknown_keys: Vec<&str> = map.keys().map(String::as_str).filter(|k| !recognized.contains(k)).collect();
        if !unknown_keys.is_empty() {
            unknown_keys.sort();
            let count = unknown_keys.len();
            let sample = unknown_keys.first().copied().unwrap_or_default();
            let plural = if count == 1 { "option" } else { "options" };
            s.notify(format!("gp.batch: {count} unrecognised {plural} ignored ({sample})"), false);
        }
    }

    // Identify which parameter to bind the input to.
    let param_opt = ps(p, "param");
    let batch_param_opt = ps(p, "batch_param");
    if param_opt.is_some() && batch_param_opt.is_some() {
        s.notify("gp.batch: 'batch_param' ignored because 'param' is set", false);
    }
    let batch_param = param_opt.or(batch_param_opt).unwrap_or_else(|| {
        spec.params
            .iter()
            .find(|param| {
                matches!(
                    param.kind,
                    rustgis_analysis::ParamKind::Layer
                        | rustgis_analysis::ParamKind::PolygonLayer
                        | rustgis_analysis::ParamKind::PointLayer
                        | rustgis_analysis::ParamKind::LineLayer
                        | rustgis_analysis::ParamKind::VectorLayer
                        | rustgis_analysis::ParamKind::RasterLayer
                )
            })
            .map(|param| param.name)
            .unwrap_or("input")
    });

    if !rustgis_analysis::is_accepted_param(spec, batch_param) {
        return Err(format!("tool '{tool_id}' has no parameter '{batch_param}'"));
    }

    if writes_files(spec) {
        return Err(format!("tool '{tool_id}' writes a file, not a layer; gp.batch runs tools that add layers"));
    }
    // A plugin's file to write is one place for every item, each writing over the last.
    let saves =
        |name| rustgis_plugins::tools::path_param(spec.id, name).is_some_and(|p| p.mode == rustgis_plugins::manifest::FileMode::Save);
    if spec.params.iter().any(|p| saves(p.name)) {
        return Err(format!("tool '{tool_id}' writes a file, which every item of a batch would write over; run it once for each input"));
    }

    let pattern_camel = ps(p, "outputPattern");
    let pattern_snake = ps(p, "output_pattern");
    if pattern_camel.is_some() && pattern_snake.is_some() {
        s.notify("gp.batch: 'output_pattern' ignored because 'outputPattern' is set", false);
    }
    let explicit_pattern = pattern_camel.or(pattern_snake);
    let pattern = explicit_pattern.unwrap_or("{input}_{tool}");
    if !pattern.contains("{input}") {
        return Err("outputPattern must include '{input}' to avoid output name collisions".into());
    }
    let tool_has_output = spec.params.iter().any(|param| param.name == "output");

    let base_params = match p.get("params").filter(|v| !v.is_null()) {
        Some(v) if v.is_object() => v.clone(),
        Some(_) => {
            s.notify("gp.batch: 'params' must be an object, ignoring invalid value", false);
            json!({})
        }
        None => json!({}),
    };
    if tool_has_output && base_params.get("output").is_some_and(|v| !v.is_null()) {
        s.notify("params.output is ignored for batch runs; outputPattern determines output names", false);
    }
    if base_params.get(batch_param).is_some_and(|v| !v.is_null()) {
        s.notify(format!("gp.batch: 'params.{batch_param}' is replaced by the batch inputs"), false);
    }
    // The other names the tool reads its input under are dropped from each item too.
    let shadowed: Vec<&str> = rustgis_analysis::param_aliases(spec, batch_param)
        .iter()
        .copied()
        .filter(|alias| *alias != batch_param && base_params.get(*alias).is_some_and(|v| !v.is_null()))
        .collect();
    if !shadowed.is_empty() {
        s.notify(
            format!(
                "gp.batch: {} other name(s) for '{batch_param}' in 'params' replaced by the batch inputs ({})",
                shadowed.len(),
                shadowed.join(", ")
            ),
            false,
        );
    }

    let mut unknown: Vec<&str> = base_params
        .as_object()
        .into_iter()
        .flat_map(|map| map.keys().map(String::as_str))
        .filter(|key| !rustgis_analysis::is_expected_key(spec, &base_params, key) && *key != batch_param)
        .collect();
    if !unknown.is_empty() {
        unknown.sort();
        let sample = unknown.first().copied().unwrap_or_default();
        s.notify(format!("gp.batch: {} unrecognised parameter(s) ignored in 'params' ({sample})", unknown.len()), false);
    }

    // Collect inputs: from "inputs" array or single string, wildcard "*", or "folder" directory path.
    let mut targets: Vec<String> = Vec::new();
    let mut dropped_inputs = 0;

    let is_wildcard = is_wildcard_inputs(p.get("inputs"));

    if is_wildcard {
        let mut skipped_rasters = 0;
        let mut skipped_graphics = 0;
        for layer in &s.map().layers {
            if layer.is_raster() {
                skipped_rasters += 1;
            } else if layer.graphics {
                skipped_graphics += 1;
            } else {
                targets.push(layer.name.clone());
            }
        }
        if skipped_rasters > 0 {
            s.notify(format!("gp.batch: {skipped_rasters} raster layer(s) left out of '*' (it runs vector layers)"), false);
        }
        if skipped_graphics > 0 {
            s.notify(format!("gp.batch: {skipped_graphics} graphics layer(s) left out of '*' (it runs vector layers)"), false);
        }
    } else if let Some(arr) = p.get("inputs").and_then(Value::as_array) {
        for item in arr {
            if let Some(str_val) = item.as_str() {
                if !str_val.trim().is_empty() {
                    targets.push(str_val.to_string());
                } else {
                    dropped_inputs += 1;
                }
            } else {
                dropped_inputs += 1;
            }
        }
    } else if let Some(single_str) = p.get("inputs").and_then(Value::as_str) {
        if !single_str.trim().is_empty() {
            targets.push(single_str.to_string());
        } else {
            dropped_inputs += 1;
        }
    } else if p.get("inputs").is_some_and(|v| !v.is_null()) {
        s.notify("gp.batch: 'inputs' must be an array of layer names/paths or a single layer name", false);
    }

    if dropped_inputs > 0 {
        s.notify(format!("gp.batch: {dropped_inputs} invalid input(s) skipped (not a valid layer name or file path)"), false);
    }

    let folder_given = ps(p, "folder").is_some_and(|f| !f.trim().is_empty());
    if folder_given && (is_wildcard || !targets.is_empty()) {
        s.notify("both 'inputs' and 'folder' were provided; running 'inputs' and ignoring 'folder'", false);
    }

    #[cfg(not(target_arch = "wasm32"))]
    if targets.is_empty()
        && !is_wildcard
        && let Some(folder) = ps(p, "folder").map(str::trim).filter(|f| !f.is_empty())
    {
        let dir = std::path::Path::new(folder);
        if !dir.is_dir() {
            return Err(format!("folder '{folder}' does not exist or is not a directory"));
        }
        let mut files = Vec::new();
        let mut skipped = 0;
        let mut subfolders = 0;
        let mut symlinks = 0;
        let mut non_utf8 = 0;
        let mut unreadable = 0;
        // FIFOs, sockets and devices: neither files, folders nor links.
        let mut special = 0;
        // The folder is read twice so only the files a batch runs are held, however many other
        // entries it has: the first pass finds them and the Shapefile/GeoPackage names, the
        // second counts the sidecar-like files that match neither as skipped.
        let mut shp_stems = std::collections::HashSet::new();
        let mut gpkg_stems = std::collections::HashSet::new();
        let entries = std::fs::read_dir(dir).map_err(|e| format!("folder '{folder}': {e}"))?;
        for entry in entries {
            let Ok(entry) = entry else {
                unreadable += 1;
                continue;
            };
            let Ok(ft) = entry.file_type() else {
                unreadable += 1;
                continue;
            };
            if ft.is_symlink() {
                symlinks += 1;
                continue;
            }
            let path = entry.path();
            if path.to_str().is_none() {
                non_utf8 += 1;
                continue;
            }
            if ft.is_dir() {
                subfolders += 1;
                continue;
            }
            if !ft.is_file() {
                special += 1;
                continue;
            }
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
            if is_folder_target_ext(&ext) {
                if files.len() >= MAX_BATCH_ITEMS {
                    return Err(format!(
                        "folder '{folder}' has more than {MAX_BATCH_ITEMS} supported files, more than a batch runs; split it into smaller folders"
                    ));
                }
                let stem = path.file_stem().and_then(|stem| stem.to_str()).unwrap_or("").to_ascii_lowercase();
                if ext == "shp" {
                    shp_stems.insert(stem);
                } else if ext == "gpkg" {
                    gpkg_stems.insert(stem);
                }
                files.push(path.display().to_string());
            } else if !is_folder_sidecar_ext(&ext) {
                skipped += 1;
            }
        }
        // Errors here were already counted by the first pass.
        let entries = std::fs::read_dir(dir).map_err(|e| format!("folder '{folder}': {e}"))?;
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else { continue };
            if !ft.is_file() || ft.is_symlink() {
                continue;
            }
            let path = entry.path();
            if path.to_str().is_none() {
                continue;
            }
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
            if !is_folder_sidecar_ext(&ext) {
                continue;
            }
            let stem = path.file_stem().and_then(|stem| stem.to_str()).unwrap_or("").to_ascii_lowercase();
            let is_shp_sidecar = (matches!(ext.as_str(), "dbf" | "shx" | "prj" | "cpg" | "qpj" | "sbn" | "sbx" | "qix")
                && shp_stems.contains(&stem))
                || (ext == "xml" && stem.strip_suffix(".shp").map(|s| shp_stems.contains(s)).unwrap_or(false));
            let is_gpkg_sidecar = matches!(ext.as_str(), "gpkg-wal" | "gpkg-shm" | "wal" | "shm")
                && (gpkg_stems.contains(&stem) || stem.strip_suffix(".gpkg").map(|s| gpkg_stems.contains(s)).unwrap_or(false));
            if !is_shp_sidecar && !is_gpkg_sidecar {
                skipped += 1;
            }
        }
        if symlinks > 0 {
            s.notify(format!("folder '{folder}': {symlinks} symlink(s) skipped"), false);
        }
        if non_utf8 > 0 {
            s.notify(format!("folder '{folder}': {non_utf8} file name(s) that are not valid UTF-8 skipped"), false);
        }
        if subfolders > 0 {
            s.notify(format!("folder '{folder}': {subfolders} subfolder(s) skipped"), false);
        }
        if skipped > 0 {
            s.notify(format!("folder '{folder}': {skipped} unsupported files skipped"), false);
        }
        if unreadable > 0 {
            s.notify(format!("folder '{folder}': {unreadable} unreadable directory entries skipped"), true);
        }
        if special > 0 {
            s.notify(format!("folder '{folder}': {special} special file(s) (not regular files) skipped"), false);
        }
        files.sort();
        targets.extend(files);
    }

    #[cfg(target_arch = "wasm32")]
    if targets.is_empty() && !is_wildcard && folder_given {
        return Err("folder batch runs are not supported in the browser; specify 'inputs' as an array of layers".into());
    }

    if targets.is_empty() && is_wildcard {
        return Err("'*' matched no vector layers on the active map; add a vector layer or name the inputs".into());
    }

    #[cfg(not(target_arch = "wasm32"))]
    if targets.is_empty()
        && let Some(folder) = ps(p, "folder").map(str::trim).filter(|f| !f.is_empty())
    {
        return Err(format!("folder '{folder}' has no supported vector files"));
    }

    if targets.is_empty() {
        return Err(
            "no inputs provided (specify 'inputs' as an array of layers/paths, '*' for all layers, or 'folder' as a directory path)".into(),
        );
    }

    // Each item keeps its output as a layer: a hostile list or folder can't make the batch unbounded.
    if targets.len() > MAX_BATCH_ITEMS {
        return Err(format!(
            "{} inputs are more than a batch runs (at most {MAX_BATCH_ITEMS}); split it into smaller batches",
            targets.len()
        ));
    }

    let mut succeeded = Vec::new();
    let mut failed = Vec::new();
    let mut errors = Vec::new();
    let mut interrupted_error = None;
    let mut layer_ids = Vec::new();
    let mut output_names = Vec::new();
    let mut seen_outputs = std::collections::HashSet::new();
    let mut collisions = 0;
    let mut first_collision = None;
    #[cfg_attr(target_arch = "wasm32", expect(unused_mut, reason = "batch inputs are read from files on the desktop only"))]
    let mut reader_warnings: Vec<(String, String, Option<LossCode>)> = Vec::new();
    let mut items_reporting_messages = 0;
    let mut distinct_tool_messages: Vec<(String, Option<LossCode>, usize)> = Vec::new();
    let mut cancelled_after = None;
    let mut next_suffix: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
    #[cfg(not(target_arch = "wasm32"))]
    let mut trimmed_paths = 0;

    for (i, target) in targets.iter().enumerate() {
        if control.is_cancelled() {
            cancelled_after = Some(i);
            break;
        }

        let active_before = s.active_layer;
        let is_file_input = s.map().layer_by_name(target).is_none() && crate::project::find_table(&s.project.tables, target).is_none();

        #[cfg(not(target_arch = "wasm32"))]
        let mut item_reader_warnings: Vec<String> = Vec::new();

        #[cfg(not(target_arch = "wasm32"))]
        let mut temp_layer_id = {
            let trimmed = target.trim();
            let (file_path, was_trimmed) = if std::path::Path::new(target).is_file() {
                (Some(std::path::Path::new(target)), false)
            } else if trimmed != target && std::path::Path::new(trimmed).is_file() {
                (Some(std::path::Path::new(trimmed)), true)
            } else {
                (None, false)
            };
            if is_file_input && let Some(path) = file_path {
                if was_trimmed {
                    trimmed_paths += 1;
                }
                match read_batch_file(s, path) {
                    Ok((dataset, report)) => {
                        for (msg, code) in report.messages.into_iter().map(|m| (m.text, m.loss)) {
                            item_reader_warnings.push(format!("{target}: {msg}"));
                            reader_warnings.push((target.clone(), msg, code));
                        }
                        Some(super::layer::add_dataset(s, dataset))
                    }
                    Err(e) => {
                        let err_str = e.to_string();
                        let rec_params = batch_item_params(spec, &base_params, batch_param, target);
                        let spec = rustgis_analysis::tool(tool_id);
                        let name = spec.map(|t| t.name).unwrap_or("Tool").to_string();
                        let mut record_json = json!({
                            "tool": tool_id,
                            "inputs": [target],
                            "params": base_params,
                            "param": batch_param,
                        });
                        if let Some(pat) = explicit_pattern {
                            record_json["outputPattern"] = json!(pat);
                        }
                        let record_cmd = Some(("gp.batch".to_string(), record_json));
                        s.push_gp_record(GpRecord {
                            tool: name,
                            id: tool_id.to_string(),
                            params: rec_params,
                            command: record_cmd,
                            at: now_ms() / 1000,
                            ok: false,
                            messages: vec![err_str.clone()],
                            millis: 0,
                            outputs: Vec::new(),
                        });
                        if s.project.gp_history.len() > 500 {
                            s.project.gp_history.remove(0);
                        }
                        failed.push(json!({"input": target, "error": err_str.clone()}));
                        errors.push(json!({"input": target, "error": err_str}));
                        s.active_layer = active_before;
                        continue;
                    }
                }
            } else {
                None
            }
        };
        #[cfg(target_arch = "wasm32")]
        let temp_layer_id: Option<u32> = None;

        let target_layer_name = {
            #[cfg(not(target_arch = "wasm32"))]
            {
                if let Some(lid) = temp_layer_id {
                    s.map().layer(lid).map(|l| l.name.clone()).unwrap_or_else(|| target.to_string())
                } else {
                    target.to_string()
                }
            }
            #[cfg(target_arch = "wasm32")]
            {
                target.to_string()
            }
        };

        let base_name = match s.map().layer_by_name(target) {
            Some(layer) => layer.name.as_str(),
            None if crate::project::find_table(&s.project.tables, target).is_some() => target.as_str(),
            None => std::path::Path::new(target.trim()).file_stem().and_then(|stem| stem.to_str()).unwrap_or(target.trim()),
        };
        let out_name = pattern.replace("{input}", base_name).replace("{tool}", tool_id);
        let mut final_out_name = out_name.clone();
        let mut had_collision = None;
        if tool_has_output {
            let collision_exists = |name: &str| {
                seen_outputs.contains(name)
                    || s.map().layer_by_name(name).map(|l| Some(l.id) != temp_layer_id).unwrap_or(false)
                    || crate::project::find_table(&s.project.tables, name).is_some()
            };
            if collision_exists(&final_out_name) {
                let stem = final_out_name.clone();
                let mut counter = next_suffix.get(&stem).copied().unwrap_or(2);
                while collision_exists(&format!("{stem}_{counter}")) {
                    counter += 1;
                }
                final_out_name = format!("{stem}_{counter}");
                had_collision = Some((stem, counter + 1));
            }
        }

        let item = |input: &str| {
            let mut p = batch_item_params(spec, &base_params, batch_param, input);
            if tool_has_output && let Value::Object(ref mut map) = p {
                map.insert("output".to_string(), json!(final_out_name));
            }
            p
        };
        let item_params = item(&target_layer_name);
        let record_params = item(target);

        let cmd_record = if is_file_input {
            let mut record_json = json!({
                "tool": tool_id,
                "inputs": [target],
                "params": base_params,
                "param": batch_param,
            });
            if let Some(pat) = explicit_pattern {
                record_json["outputPattern"] = json!(pat);
            }
            Some(("gp.batch".to_string(), record_json))
        } else {
            None
        };

        #[cfg(not(target_arch = "wasm32"))]
        let mut res_was_selected = false;

        match run_tool_quiet(s, tool_id, &item_params, Some(&record_params), cmd_record.clone(), control) {
            Ok((res, messages)) => {
                succeeded.push(target.clone());
                if !messages.is_empty() {
                    items_reporting_messages += usize::from(messages.iter().any(|(_, code)| code.is_none()));
                    for (text, code) in &messages {
                        if let Some(entry) = distinct_tool_messages.iter_mut().find(|(m, c, _)| m == text && c == code) {
                            entry.2 += 1;
                        } else {
                            distinct_tool_messages.push((text.clone(), *code, 1));
                        }
                    }
                }

                let item_was_selected = res.get("selected").is_some();
                #[cfg(not(target_arch = "wasm32"))]
                {
                    res_was_selected = item_was_selected;
                }

                let mut produced_output = false;

                if let Some(lid) = res.get("layer").and_then(Value::as_u64).and_then(|id| u32::try_from(id).ok()) {
                    #[cfg(not(target_arch = "wasm32"))]
                    {
                        let promote = s.map().layer(lid).is_some_and(|l| l.name == format!("{final_out_name} (2)"))
                            && !s.map().layers.iter().any(|l| Some(l.id) != temp_layer_id && l.name.eq_ignore_ascii_case(&final_out_name));
                        if let Some(temp_id) = temp_layer_id.take() {
                            super::layer::drop_layers_before_rename(s, &[temp_id], promote.then_some((lid, final_out_name.as_str())));
                        }
                        if promote && let Some(l) = s.map_mut().layer_mut(lid) {
                            l.name = final_out_name.clone();
                            l.dataset.name = final_out_name.clone();
                        }
                    }
                    layer_ids.push(lid);
                    let actual_name = s.map().layer(lid).map(|l| l.name.clone()).unwrap_or_else(|| final_out_name.clone());
                    seen_outputs.insert(actual_name.clone());
                    output_names.push(actual_name);
                    produced_output = true;
                }
                if let Some(upd) = res.get("updated").and_then(Value::as_str) {
                    if let Some(l) = s.map().layer_by_name(upd) {
                        layer_ids.push(l.id);
                        seen_outputs.insert(l.name.clone());
                        output_names.push(l.name.clone());
                    } else {
                        seen_outputs.insert(upd.to_string());
                        output_names.push(upd.to_string());
                    }
                    produced_output = true;
                }
                if let Some(lids) = res.get("layers").and_then(Value::as_array) {
                    #[cfg(not(target_arch = "wasm32"))]
                    if let Some(temp_id) = temp_layer_id.take() {
                        super::layer::drop_layers(s, &[temp_id]);
                    }
                    for l in lids {
                        if let Some(lid) = l.as_u64().and_then(|id| u32::try_from(id).ok()) {
                            layer_ids.push(lid);
                            if let Some(layer) = s.map().layer(lid) {
                                seen_outputs.insert(layer.name.clone());
                                output_names.push(layer.name.clone());
                                produced_output = true;
                            }
                        }
                    }
                }
                if let Some(table) = res.get("table").and_then(Value::as_str) {
                    if let Some(orig) = res.get("table_renamed_from").and_then(Value::as_str) {
                        collisions += 1;
                        if first_collision.is_none() {
                            first_collision = Some(format!("'{orig}' → '{table}'"));
                        }
                    }
                    seen_outputs.insert(table.to_string());
                    output_names.push(table.to_string());
                    produced_output = true;
                }
                if let Some(tables) = res.get("tables").and_then(Value::as_array) {
                    for t in tables {
                        if let Some(table) = t.as_str() {
                            seen_outputs.insert(table.to_string());
                            output_names.push(table.to_string());
                            produced_output = true;
                        }
                    }
                }
                if let Some(renamed_list) = res.get("tables_renamed").and_then(Value::as_array) {
                    for item in renamed_list {
                        if let (Some(orig), Some(to)) = (item.get("from").and_then(Value::as_str), item.get("to").and_then(Value::as_str)) {
                            collisions += 1;
                            if first_collision.is_none() {
                                first_collision = Some(format!("'{orig}' → '{to}'"));
                            }
                        }
                    }
                }
                if produced_output {
                    if let Some((stem, next_c)) = had_collision {
                        collisions += 1;
                        if first_collision.is_none() {
                            first_collision = Some(format!("'{out_name}' → '{final_out_name}'"));
                        }
                        next_suffix.insert(stem, next_c);
                    }
                } else if item_was_selected {
                    #[cfg(not(target_arch = "wasm32"))]
                    if let Some(lid) = temp_layer_id {
                        layer_ids.push(lid);
                        seen_outputs.insert(target_layer_name.clone());
                        output_names.push(target_layer_name.clone());
                    }
                } else {
                    succeeded.pop();
                    let err = messages.last().map(|(text, _)| text.clone()).unwrap_or_else(|| "tool produced no output".into());
                    if let Some(last) = s.project.gp_history.last_mut() {
                        let matches_item = last.id == tool_id
                            && (last.params.get(batch_param).and_then(Value::as_str) == Some(target)
                                || last
                                    .command
                                    .as_ref()
                                    .and_then(|(_, c)| c.get("inputs").and_then(Value::as_array))
                                    .and_then(|a| a.first())
                                    .and_then(Value::as_str)
                                    == Some(target));
                        if matches_item {
                            last.ok = false;
                            if !last.messages.contains(&err) {
                                last.messages.push(err.clone());
                            }
                        }
                    }
                    failed.push(json!({"input": target, "error": err.clone()}));
                    let mut err_obj = json!({"input": target, "error": err});
                    if messages.len() > 1 {
                        err_obj["messages"] = json!(messages.iter().map(|(text, _)| text).collect::<Vec<_>>());
                    }
                    errors.push(err_obj);
                    #[cfg(not(target_arch = "wasm32"))]
                    if let Some(temp_id) = temp_layer_id.take() {
                        super::layer::drop_layers(s, &[temp_id]);
                    }
                }
            }
            Err(err) => {
                // On a copy of the session, a tool that runs where the script runs stops the copy
                // there, as in a model: the run here runs it and the items after it.
                #[cfg(not(target_arch = "wasm32"))]
                if err == NOT_AHEAD && matches!(s.tools_ahead, Some(Ahead::Recording(_))) {
                    return Err(err);
                }
                if control.is_cancelled() {
                    cancelled_after = Some(i + 1);
                    interrupted_error = Some(err.clone());
                    errors.push(json!({"input": target, "error": err, "interrupted": true}));
                    #[cfg(not(target_arch = "wasm32"))]
                    if let Some(temp_id) = temp_layer_id.take() {
                        super::layer::drop_layers(s, &[temp_id]);
                    }
                    s.active_layer = active_before;
                    break;
                }
                failed.push(json!({"input": target, "error": err.clone()}));
                errors.push(json!({"input": target, "error": err}));
            }
        }

        #[cfg(not(target_arch = "wasm32"))]
        if !item_reader_warnings.is_empty() {
            let matched = if let Some(record) = s.project.gp_history.last_mut() {
                let matches_item = record.id == tool_id
                    && (record.params.get(batch_param).and_then(Value::as_str) == Some(target)
                        || record
                            .command
                            .as_ref()
                            .and_then(|(_, c)| c.get("inputs").and_then(Value::as_array))
                            .and_then(|a| a.first())
                            .and_then(Value::as_str)
                            == Some(target));
                if matches_item {
                    for msg in &item_reader_warnings {
                        if !record.messages.contains(msg) {
                            record.messages.push(msg.clone());
                        }
                    }
                    true
                } else {
                    false
                }
            } else {
                false
            };
            if !matched {
                let spec = rustgis_analysis::tool(tool_id);
                let name = spec.map(|t| t.name).unwrap_or("Tool").to_string();
                let mut msgs = item_reader_warnings.clone();
                if let Some(last_err) = errors.last().and_then(|e| e.get("error")).and_then(Value::as_str)
                    && !msgs.iter().any(|m| m == last_err)
                {
                    msgs.insert(0, last_err.to_string());
                }
                s.push_gp_record(GpRecord {
                    tool: name,
                    id: tool_id.to_string(),
                    params: record_params.clone(),
                    command: cmd_record.clone(),
                    at: now_ms() / 1000,
                    ok: false,
                    messages: msgs,
                    millis: 0,
                    outputs: Vec::new(),
                });
                if s.project.gp_history.len() > 500 {
                    s.project.gp_history.remove(0);
                }
            }
        }

        #[cfg(not(target_arch = "wasm32"))]
        if let Some(temp_id) = temp_layer_id {
            let was_updated = layer_ids.contains(&temp_id);
            if !was_updated && !res_was_selected {
                super::layer::drop_layers(s, &[temp_id]);
            }
        }
        s.active_layer = active_before;
    }

    #[cfg(not(target_arch = "wasm32"))]
    if trimmed_paths > 0 {
        s.notify(format!("gp.batch: {trimmed_paths} file path(s) trimmed of surrounding whitespace"), false);
    }

    // Every distinct message is named (a loss reported by the fourth kind must not be hidden),
    // up to a bound a hostile run can't flood; all of them are in the result's `messages`.
    const NAMED: usize = 50;
    let mut losses = BatchLosses::default();
    for (text, code, count) in &distinct_tool_messages {
        if let Some(code) = code {
            losses.add(*code, text, *count);
        }
    }
    if items_reporting_messages > 0 {
        let plain = || distinct_tool_messages.iter().filter(|(_, code, _)| code.is_none());
        let sample = plain().take(NAMED).map(|(text, _, count)| batch_message(text, *count)).collect::<Vec<_>>().join("; ");
        let total = plain().count();
        let more = if total > NAMED { format!(" and {} more, in the result", total - NAMED) } else { String::new() };
        s.notify(format!("gp.batch: {items_reporting_messages} item(s) reported messages ({sample}{more})"), false);
    }

    if explicit_pattern.is_some() && !tool_has_output && !succeeded.is_empty() {
        let count = succeeded.len();
        s.notify(
            format!(
                "gp.batch: 'outputPattern' does not apply to '{tool_id}' (it names its outputs itself); {count} item(s) used their own names"
            ),
            false,
        );
    }

    if collisions > 0 {
        let first = first_collision.unwrap_or_default();
        s.notify(format!("gp.batch: {collisions} output name(s) collided and were renamed (first: {first})"), false);
    }

    #[cfg(not(target_arch = "wasm32"))]
    if !reader_warnings.is_empty() {
        // Each warning with its distinct inputs, and how many reads gave it: an input named twice
        // is read twice.
        let mut aggregated: Vec<(&str, Option<LossCode>, Vec<&str>, usize)> = Vec::new();
        for (target, msg, code) in &reader_warnings {
            if let Some((_, _, inputs, reads)) = aggregated.iter_mut().find(|(m, c, _, _)| *m == msg.as_str() && c == code) {
                *reads += 1;
                if !inputs.contains(&target.as_str()) {
                    inputs.push(target.as_str());
                }
            } else {
                aggregated.push((msg.as_str(), *code, vec![target.as_str()], 1));
            }
        }
        for (msg, code, inputs, reads) in aggregated {
            let count = inputs.len();
            let inputs_list = inputs.join(", ");
            let label = if count == 1 { "input" } else { "inputs" };
            match code {
                // Its inputs are named in the example, which the batch's loss notice prefixes.
                Some(code) => losses.add_stated(code, &format!("{count} {label} ({inputs_list}): {msg}"), reads),
                None => s.notify(format!("gp.batch: {count} {label} ({inputs_list}): {msg}"), false),
            }
        }
    }
    losses.say(s);

    if !failed.is_empty() {
        let sample = failed.iter().take(3).filter_map(|v| v.get("input").and_then(Value::as_str)).collect::<Vec<_>>().join(", ");
        let more = if failed.len() > 3 { format!(" and {} more", failed.len() - 3) } else { String::new() };
        s.notify(format!("Batch '{tool_id}': {} failed ({sample}{more})", failed.len()), true);
    }

    let is_cancelled = cancelled_after.is_some();
    let num_ok = succeeded.len();
    let num_err = failed.len();
    let attempted = num_ok + num_err + if interrupted_error.is_some() { 1 } else { 0 };

    let summary_msg = if is_cancelled {
        if let Some(err) = &interrupted_error {
            format!("Batch '{tool_id}' cancelled after {attempted} of {} ({err})", targets.len())
        } else {
            format!("Batch '{tool_id}' cancelled after {attempted} of {}", targets.len())
        }
    } else if num_err == 0 {
        format!("Batch '{tool_id}' complete: all {num_ok} succeeded")
    } else {
        format!("Batch '{tool_id}' complete: {num_ok} succeeded, {num_err} failed")
    };
    s.notify(summary_msg, num_err > 0 || is_cancelled);

    let warnings: Vec<Value> = reader_warnings.iter().map(|(input, msg, _)| json!({"input": input, "warning": msg})).collect();

    let mut ret = json!({
        "tool": tool_id,
        "total": targets.len(),
        "succeeded": num_ok,
        "failed": num_err,
        "layers": layer_ids,
        "outputs": output_names,
        "errors": errors,
        "warnings": warnings,
        "messages": distinct_tool_messages.iter().map(|(m, _, c)| json!({"message": m, "items": c})).collect::<Vec<_>>(),
    });
    if is_cancelled {
        ret["cancelled"] = json!(true);
        ret["attempted"] = json!(attempted);
    }

    if !is_cancelled && num_ok == 0 {
        let details = errors
            .iter()
            .map(|e| {
                let input = e.get("input").and_then(Value::as_str).unwrap_or("?");
                let err = e.get("error").and_then(Value::as_str).unwrap_or("unknown error");
                format!("{input}: {err}")
            })
            .collect::<Vec<_>>()
            .join("; ");
        let err_msg = if num_err == 1 {
            format!("Batch '{tool_id}' failed: {details}")
        } else {
            format!("Batch '{tool_id}' failed: all {num_err} inputs failed: {details}")
        };
        return Err(err_msg);
    }

    Ok(ret)
}

/// Resolves the same tool for execution and permission checks, keeping built-in name precedence.
/// History records may name a tool by its display name rather than its id.
pub fn resolve_tool(name: &str) -> Option<&'static rustgis_analysis::ToolSpec> {
    rustgis_analysis::resolve_published(name).map(|r| r.spec())
}

/// The id of a tool named by its id or its display name (history records keep the name).
pub fn tool_id(name: &str) -> Option<&'static str> {
    resolve_tool(name).map(|t| t.id)
}

/// One point, for a tool run on a place clicked on the map.
struct PointInput(Dataset);

impl Inputs for PointInput {
    fn dataset(&self, layer: &str) -> Option<&Dataset> {
        (layer == self.0.name).then_some(&self.0)
    }
    fn selection(&self, _layer: &str) -> &[usize] {
        &[]
    }
}

/// Buffers a point (the map's right-click Quick Analysis): the Buffer tool on a one-point input
/// that isn't added to the map; the buffer is.
fn buffer_point(s: &mut Session, p: &Value) -> CmdResult {
    use rustgis_data::{Geometry, GeometryType};
    let lon = super::f(p, "lon").ok_or("lon is required")?;
    let lat = super::f(p, "lat").ok_or("lat is required")?;
    if !(-180.0..=180.0).contains(&lon) || !(-90.0..=90.0).contains(&lat) {
        return Err("longitude must be within ±180 and latitude within ±90".into());
    }
    // Its point is longitude/latitude, which a local engineering drawing's map has none of (#1971).
    if s.map().projection == rustgis_map::Projection::Engineering {
        return Err(
            "Buffer Point works on the globe, where a local engineering drawing has no place: buffer a point layer of the drawing instead"
                .into(),
        );
    }
    let mut ds = Dataset::new("Clicked point", GeometryType::Point, Vec::new());
    ds.push_next(Some(Geometry::Point(rustgis_geom::Coord::new(lon, lat))), Vec::new());
    let mut params = json!({"input": ds.name, "distance": p.get("distance").cloned().unwrap_or(Value::Null)});
    // The history keeps this command, with the point, so the run can be copied and run again
    // (#539): its input is no layer of the project.
    let mut command = json!({"lon": lon, "lat": lat, "distance": params["distance"]});
    if let Some(u) = p.get("units") {
        params["units"] = u.clone();
        command["units"] = u.clone();
    }
    if let Some(n) = p.get("name") {
        params["output"] = n.clone();
        command["name"] = n.clone();
    }
    let t0 = now_ms();
    let op = s.point_tool(&params)?;
    let c = s.tool_continuation(&op)?;
    s.check_continuation(&c)?;
    let tool = op.op();
    let res = tool.pin.run(&PointInput(ds), &tool.params, &rustgis_analysis::control::Control::new(), &|| c.check());
    s.check_continuation(&c)?;
    let millis = now_ms().saturating_sub(t0);
    let ran = Ran {
        name: "Buffer".into(),
        id: "buffer".into(),
        command: Some(("gp.bufferPoint".into(), command)),
        started: t0,
        credits: Vec::new(),
    };
    apply(s, ran, params, res, millis)
}

/// Joins attributes from another layer spatially: `target` receives attributes from `join`.
fn spatial_join(s: &mut Session, p: &Value) -> CmdResult {
    run_tool(s, "spatialJoin", p)
}

/// Builds a terrain model and a surface model on the same projected grid.
fn lidar_grid(s: &mut Session, p: &Value) -> CmdResult {
    run_tool(s, "lidarGrid", p)
}

/// Calculates raster summary statistics for polygon zones.
fn zonal_stats(s: &mut Session, p: &Value) -> CmdResult {
    run_tool(s, "zonalStats", p)
}

/// A `gp.batch` item's parameters: `base` with `batch_param` set to `input`. A tool reading the
/// input under another name (Join Field's `input` for `target`) mustn't take a static value given
/// under it in place of each batch input, nor keep the tool dialog's name of the table it replaced
/// (`input_name`, `target_name`), so those go. An alias the tool declares itself goes too (Join
/// Field's `target` beside a `target_layer` batch): `gp.batch` says which names it replaced.
fn batch_item_params(spec: &rustgis_analysis::ToolSpec, base: &Value, batch_param: &str, input: &str) -> Value {
    let mut p = base.clone();
    if let Value::Object(ref mut map) = p {
        for name in rustgis_analysis::param_aliases(spec, batch_param).iter().copied().chain([batch_param]) {
            for key in [name.to_string(), format!("{name}_name")] {
                if key != batch_param && (key == name || !rustgis_analysis::is_accepted_param(spec, &key)) {
                    map.remove(&key);
                }
            }
        }
        map.insert(batch_param.to_string(), json!(input));
    }
    p
}

/// What a tool says of the keys in `params` it doesn't read (#2307), as `Session::run` says it of a
/// command's (#194) and `gp.batch` of its items': "Buffer ignores 'unit' (it reads input,
/// distance, units, dissolve, output)". `None` when it reads them all. A misspelled parameter
/// would otherwise leave the tool at its default without a word: `"unit": "Miles"` buffers in
/// kilometers.
pub(crate) fn ignored_params(spec: &rustgis_analysis::ToolSpec, params: &Value) -> Option<String> {
    let unknown = unread_params(spec, params);
    if unknown.is_empty() {
        return None;
    }
    let reads: Vec<&str> = spec.params.iter().map(|p| p.name).collect();
    crate::ignored_keys(spec.name, unknown, &reads)
}

/// The keys of `params` that tool `spec` doesn't read.
fn unread_params<'a>(spec: &rustgis_analysis::ToolSpec, params: &'a Value) -> Vec<&'a str> {
    let Some(given) = params.as_object() else { return Vec::new() };
    given.keys().map(String::as_str).filter(|k| !rustgis_analysis::is_expected_key(spec, params, k)).collect()
}

/// The refusal of a model's run of tool `spec` with keys of `params` it doesn't read, naming them
/// and the tool's parameters ([`crate::unread_refusal_text`]); None when it reads them all.
pub(crate) fn unread_tool_refusal(spec: &rustgis_analysis::ToolSpec, params: &Value) -> Option<String> {
    let unknown = unread_params(spec, params);
    if unknown.is_empty() {
        return None;
    }
    let reads: Vec<&str> = spec.params.iter().map(|p| p.name).collect();
    let reads = if reads.is_empty() { "none".to_string() } else { reads.join(", ") };
    Some(crate::unread_refusal_text(spec.name, unknown, &reads))
}

/// The run of `tool` admitted, as [`Session::authorize_tool`] admits it, warning which of
/// `params` it ignores ([`ignored_params`]). (A model's own `gp.run` with such keys is refused
/// before it starts: [`Session::unread_refusal`].) A refused run's error says them itself when a
/// required parameter is missing, the likely reason (a failed command takes its warnings back).
/// For the runs started from what a caller wrote (`gp.run`, the app's runs). A command that runs a
/// tool with its own parameters (`gp.spatialJoin`, `gp.zonalStats`) declares the tool's keys as
/// its own, so `Session::run` has said any it ignores, as a command.
pub(crate) fn admitted_saying(
    s: &mut Session,
    tool: &str,
    params: &Value,
) -> Result<crate::policy::Authorized<crate::policy::ToolOp>, String> {
    let op = s.authorize_tool(tool, params)?;
    if let Some(said) = ignored_params(op.op().pin.spec(), params) {
        s.warn(said);
    }
    Ok(op)
}

/// [`run_tool`] for parameters a caller wrote (`gp.run`, a model's step), saying first which of
/// them the tool ignores ([`admitted_saying`]). A failed run takes that warning back, so its
/// error says the keys too when the run fails over its parameters or inside the tool (a run the
/// policy refuses is refused for who asked, not for what it was given).
pub(crate) fn run_tool_saying(s: &mut Session, tool: &str, params: &Value) -> CmdResult {
    let control = run_control(s);
    let op = admitted_saying(s, tool, params)?;
    let spec = op.op().pin.spec();
    s.invoke_tool(op, &control).map_err(|e| saying_unread(spec, params, e))
}

/// [`run_tool_saying`] without the warning about ignored parameters: a model's run says them once
/// for all its steps ([`crate::model::run`]), beside its result or its error, so a run that fails
/// later keeps them. The error still says the keys it doesn't read.
pub(crate) fn run_step(s: &mut Session, tool: &str, params: &Value) -> CmdResult {
    let control = run_control(s);
    let op = s.authorize_tool(tool, params)?;
    let spec = op.op().pin.spec();
    s.invoke_tool(op, &control).map_err(|e| saying_unread(spec, params, e))
}

/// `error` with the keys of `params` that `spec` doesn't read after it — " (given 'unit', which
/// Buffer doesn't read)" — unless it says them already (a refused parameter's does).
fn saying_unread(spec: &rustgis_analysis::ToolSpec, params: &Value, error: String) -> String {
    // The same text the tool adds to a refused parameter's error, made once: an error that ends
    // in it says it already.
    let unread = rustgis_analysis::unread(spec, params);
    if unread.is_empty() || error.ends_with(&unread) {
        return error;
    }
    format!("{error}{unread}")
}

/// The control a tool run in the session takes: where a person at a terminal can stop it with
/// Ctrl-C ([`Session::stoppable`](crate::Session::stoppable)), no work cap
/// ([`rustgis_analysis::control::Control::stoppable`]).
fn run_control(s: &Session) -> std::sync::Arc<rustgis_analysis::control::Control> {
    use rustgis_analysis::control::Control;
    if s.stoppable { Control::stoppable() } else { Control::new() }
}

/// Runs a (built-in) tool and applies its result, as `gp.run` does, under [`run_control`].
pub fn run_tool(s: &mut Session, tool: &str, params: &Value) -> CmdResult {
    let control = run_control(s);
    run_tool_with(s, tool, params, &control)
}

/// [`run_tool`] under `control`: setting its flag from another thread stops the tool at its next
/// check, with an error and nothing applied, and its count follows the tool's progress. One
/// cancelled before it starts reads nothing and runs nothing, and is kept in the history too.
pub fn run_tool_with(
    s: &mut Session,
    tool: &str,
    params: &Value,
    control: &std::sync::Arc<rustgis_analysis::control::Control>,
) -> CmdResult {
    let op = s.authorize_tool(tool, params)?;
    s.invoke_tool(op, control)
}

/// Codes a Cancel raised while holding a tool's outputs in the project's coordinate system;
/// ordinary conversion or engineering-drawing refusals keep their own text.
fn hold_error(name: &str, control: &rustgis_analysis::control::Control, e: String) -> String {
    if control.is_cancelled() && e == rustgis_data::DataError::Cancelled.to_string() {
        ErrorCode::OperationCancelled.message(format!("{name} was cancelled"))
    } else {
        e
    }
}

/// Runs only the immutable tool/schema/load admitted by policy.
pub(crate) fn execute(
    s: &mut Session,
    op: crate::policy::Authorized<crate::policy::ToolOp>,
    control: &std::sync::Arc<rustgis_analysis::control::Control>,
    opts: &RunOpts,
) -> Result<(Value, ToolMessages), String> {
    let crate::policy::ToolOp { pin, params, .. } = op.op();
    pin.current()?;
    let spec = pin.spec();
    let run_of = |t0| Ran { name: spec.name.into(), id: spec.id.into(), command: opts.command.clone(), started: t0, credits: Vec::new() };
    let kept = || recorded(Some(spec), opts.record.clone().unwrap_or_else(|| params.clone()));
    #[cfg(not(target_arch = "wasm32"))]
    let recording = matches!(s.tools_ahead, Some(Ahead::Recording(_)));
    #[cfg(not(target_arch = "wasm32"))]
    let current = rustgis_analysis::control::current().filter(|_| recording);
    #[cfg(not(target_arch = "wasm32"))]
    let control = current.as_ref().unwrap_or(control);
    let t0 = now_ms();
    // A look at Cancel, counted as the work's own checks are (for a test's control): a model's or
    // script's tool on the copy stops here when cancelled between steps.
    if rustgis_data::progress::Probe::cancelled(control.as_ref()) {
        rustgis_data::source::remote::check_still(&rustgis_data::source::remote::current_still())?;
        let e = ErrorCode::OperationCancelled.message(format!("{} was cancelled before it started", spec.name));
        return apply_with(s, run_of(t0), kept(), Err(e), 0, opts);
    }
    let continuation = s.tool_continuation(&op)?;
    // A revoked or stale request is not reclassified as the user's Cancel.
    let cancelled_here = || {
        control.is_cancelled()
            && pin.current().is_ok()
            && continuation.check().is_ok()
            && rustgis_data::source::remote::check_still(&rustgis_data::source::remote::current_still()).is_ok()
    };
    #[cfg(not(target_arch = "wasm32"))]
    let output_slot = match &s.tools_ahead {
        Some(Ahead::Recording(recorded)) => Some(recorded.len()),
        _ => None,
    };
    #[cfg(not(target_arch = "wasm32"))]
    let mut ran = take_ahead(s, pin, params);
    #[cfg(not(target_arch = "wasm32"))]
    if crate::image_grid::script_grids_invalidated(s) {
        return Err("the script inputs changed; run the script again".into());
    }
    #[cfg(not(target_arch = "wasm32"))]
    let replayed_outputs = ran.as_mut().map(|tool| std::mem::take(&mut tool.grid_outputs));
    // Those of the layers a run made ahead read, though one was changed since.
    #[cfg(not(target_arch = "wasm32"))]
    let credits = ran.as_ref().map_or_else(|| continuation.credits.clone(), |tool| tool.credits.clone());
    #[cfg(target_arch = "wasm32")]
    let credits = continuation.credits.clone();
    #[cfg(not(target_arch = "wasm32"))]
    let ran = ran.map(|tool| {
        // Converted on the copy's thread, the run taking it says them as its own.
        s.crs_converted_elsewhere.extend(tool.crs_converted);
        s.crs_used_elsewhere.extend(tool.crs_used);
        (tool.result, tool.full_ids, tool.millis)
    });
    #[cfg(target_arch = "wasm32")]
    let ran = None;
    let (mut res, ids, millis) = match ran {
        Some(ran) => ran,
        None => {
            #[cfg(not(target_arch = "wasm32"))]
            if recording && (pin.plugin().is_some() || writes_files(spec)) {
                return Err(NOT_AHEAD.into());
            }
            #[cfg(not(target_arch = "wasm32"))]
            let read = recording.then(|| Snapshot::owned(s));
            // A tool's file is a download in the browser: refused now when no more can wait, before
            // any of it is made.
            let room = if writes_files(spec) { s.download_room() } else { Ok(None) };
            let room = match room {
                Ok(room) => room,
                Err(e) => return apply_with(s, run_of(t0), kept(), Err(e), 0, opts),
            };
            // Reading the inputs stops on Cancel too, as a run the app starts on a thread does.
            #[cfg(not(target_arch = "wasm32"))]
            let _probe = rustgis_analysis::control::install_progress(Some(control.clone()));
            // A built-in tool run here (the command line, a script on its own thread) reads a
            // raster file read in place, as one the app starts on a thread does.
            let tiled = tiled_for(pin);
            let inputs = match map_inputs(s, Some(spec), params, tiled) {
                Ok(inputs) => MapInputs { room, ..inputs },
                Err(e) => {
                    let e = if cancelled_here() {
                        ErrorCode::OperationCancelled.message(format!("{} was cancelled while it read its inputs", spec.name))
                    } else {
                        e
                    };
                    // A batch item that can't read its input is kept in the history as a failed run.
                    if opts.record.is_some() {
                        return apply_with(s, run_of(t0), kept(), Err(e), now_ms().saturating_sub(t0), opts);
                    }
                    return Err(e);
                }
            };
            let mut res = if let Some(plugin) = pin.plugin() {
                let (_, tool) = rustgis_plugins::split_id(spec.id).ok_or("invalid plugin tool id")?;
                rustgis_analysis::run_under(spec.name, control, || {
                    rustgis_plugins::tools::prepare_pinned(plugin.plugin(), tool, &inputs, params)?
                        .run(&rustgis_plugins::tools::Control::default())
                })
            } else {
                pin.run(&inputs, params, control, &|| continuation.check())
            };
            if let Ok(result) = &mut res {
                let (messages, losses) = inputs.said();
                result.messages.extend(messages);
                result.losses.extend(losses);
                inputs.stamp_findings(result);
            }
            // The conversion stays under this run's Cancel, as in `ToolRun::run`: the tool's own
            // probe ended with it.
            let held = {
                let _probe = rustgis_analysis::control::install_progress(Some(control.clone()));
                res.as_mut().map_or(Ok(()), |r| inputs.hold_results(r))
            };
            if let Err(e) = held {
                res = Err(if cancelled_here() { hold_error(spec.name, control, e) } else { e });
            }
            let ids = inputs.take_full_ids();
            #[cfg(not(target_arch = "wasm32"))]
            let view = inputs.view.get().copied();
            drop(inputs);
            // A file made, with a SaveFile parameter or not, is written where the model or script runs.
            #[cfg(not(target_arch = "wasm32"))]
            if recording && matches!(&res, Ok(r) if matches!(r.output, Output::File { .. })) {
                return Err(NOT_AHEAD.into());
            }
            let millis = now_ms().saturating_sub(t0);
            #[cfg(not(target_arch = "wasm32"))]
            if let (Some(read), Some(Ahead::Recording(ran))) = (read, &mut s.tools_ahead) {
                // Kept for the run that takes it, and still this command's on the copy.
                let crs_converted = rustgis_data::raster::crs::take_approximated();
                s.crs_converted_elsewhere.extend(crs_converted.iter().cloned());
                let crs_used = rustgis_data::raster::crs::take_used();
                s.crs_used_elsewhere.extend(crs_used.iter().cloned());
                ran.push(RanAhead::Tool(Box::new(ToolAhead {
                    pin: pin.clone(),
                    params: params.clone(),
                    read,
                    view,
                    result: res.clone(),
                    full_ids: ids.clone(),
                    millis,
                    credits: credits.clone(),
                    grid_outputs: Vec::new(),
                    crs_converted,
                    crs_used,
                })));
            }
            (res, ids, millis)
        }
    };
    pin.current()?;
    continuation.check()?;
    let keeps = keeps_selection(spec.id, params);
    fit_to_windows(s, &mut res, &ids, keeps);
    let ran = Ran { credits, ..run_of(t0) };
    let applied = apply_with(s, ran, kept(), res, millis, opts);
    #[cfg(not(target_arch = "wasm32"))]
    if let Ok((out, _)) = &applied
        && (recording || replayed_outputs.is_some())
    {
        let outputs = output_layers(s, out);
        if let Some(recorded) = replayed_outputs {
            crate::image_grid::replay_tool_outputs(s, &recorded, &outputs)?;
        } else if let Some(index) = output_slot
            && let Some(Ahead::Recording(recorded)) = &mut s.tools_ahead
            && let Some(RanAhead::Tool(tool)) = recorded.get_mut(index)
        {
            tool.grid_outputs = outputs;
        }
    }
    applied
}

/// The exact layers just installed by a tool, rather than similarly named layers in the map.
#[cfg(not(target_arch = "wasm32"))]
fn output_layers(s: &Session, out: &Value) -> Vec<rustgis_map::Layer> {
    let ids = out.get("layer").into_iter().chain(out.get("layers").and_then(Value::as_array).into_iter().flatten());
    ids.filter_map(Value::as_u64).filter_map(|id| u32::try_from(id).ok()).filter_map(|id| s.map().layer(id).cloned()).collect()
}

/// Counts classified reports across a batch and keeps a bounded sample for each code.
#[derive(Default)]
struct BatchLosses(std::collections::BTreeMap<&'static str, BatchLoss>);

struct BatchLoss {
    code: LossCode,
    reports: usize,
    examples: Vec<String>,
    omitted: usize,
}

impl BatchLosses {
    /// Counts every report, even when its text is beyond the sample.
    fn add(&mut self, code: LossCode, text: &str, count: usize) {
        self.add_stated(code, &batch_message(text, count), count);
    }

    /// [`BatchLosses::add`] for a message that already says how many it covers (`count`):
    /// counted, without a repetition count added to it.
    fn add_stated(&mut self, code: LossCode, text: &str, count: usize) {
        let entry = self.0.entry(code.spec().id).or_insert_with(|| BatchLoss { code, reports: 0, examples: Vec::new(), omitted: 0 });
        entry.reports = entry.reports.saturating_add(count);
        if entry.examples.len() < 3 {
            entry.examples.push(text.to_string());
        } else {
            entry.omitted += 1;
        }
    }

    /// Publishes one warning per code. Full messages are in the batch result.
    fn say(self, s: &mut Session) {
        for loss in self.0.into_values() {
            let sample = loss.examples.join("; ");
            let more = if loss.omitted == 0 { String::new() } else { format!(" and {} more, in the result", loss.omitted) };
            s.notify_loss(loss.code, format!("gp.batch: {} loss report(s) ({sample}{more})", loss.reports).into());
        }
    }
}

/// The text of a distinct batch notice, with its repetition count when it appeared more than once.
fn batch_message(text: &str, count: usize) -> String {
    if count > 1 { format!("{text} (×{count})") } else { text.to_string() }
}

/// Text and optional loss code from a tool that has run.
pub(crate) type ToolMessages = Vec<(String, Option<LossCode>)>;

/// How [`execute`] applies a run: by default as `gp.run` does. A batch item keeps the
/// parameters and command it is replayed with, leaves its messages to the batch's one notice
/// per kind, and adds a table beside one of the same name instead of replacing it.
#[derive(Default)]
pub(crate) struct RunOpts {
    pub(crate) record: Option<Value>,
    pub(crate) command: Option<(String, Value)>,
    pub(crate) quiet: bool,
    pub(crate) keep_tables: bool,
}

/// Runs one batch item through the same policy admission as [`run_tool_with`], returning the
/// tool's messages for the batch to report.
pub(crate) fn run_tool_quiet(
    s: &mut Session,
    tool: &str,
    params: &Value,
    record_params: Option<&Value>,
    command: Option<(String, Value)>,
    control: &std::sync::Arc<rustgis_analysis::control::Control>,
) -> Result<(Value, ToolMessages), String> {
    let op = s.authorize_tool(tool, params)?;
    let opts = RunOpts { record: record_params.cloned(), command, quiet: true, keep_tables: true };
    s.invoke_tool_with(op, control, &opts)
}

/// Whether a tool can read files named by a path or vector-layer-list parameter.
pub fn reads_files(spec: &rustgis_analysis::ToolSpec) -> bool {
    spec.params.iter().any(|p| matches!(p.kind, rustgis_analysis::ParamKind::Path | rustgis_analysis::ParamKind::VectorLayers))
}

/// Whether a tool produces a file rather than a map layer.
pub fn writes_files(spec: &rustgis_analysis::ToolSpec) -> bool {
    spec.params.iter().any(|p| matches!(p.kind, rustgis_analysis::ParamKind::SaveFile { .. }))
}

/// A browser file waiting for delivery: a tool's output, without a success record until
/// acknowledged, or an export's file, which says what it wrote only then.
pub(crate) struct PendingFile {
    pub(crate) continuation: crate::policy::Continuation,
    pub(crate) id: u64,
    pub(crate) file_name: String,
    /// Shared with whatever else holds the file (a raster layer its own), until handed over.
    pub(crate) bytes: Option<Arc<Vec<u8>>>,
    from: Delivery,
}

impl PendingFile {
    /// Whether an export command made it ([`queue_export`]).
    pub(crate) fn is_export(&self) -> bool {
        !matches!(self.from, Delivery::Tool { .. })
    }
}

/// What a pending file's acknowledgment completes.
enum Delivery {
    #[cfg_attr(not(any(target_arch = "wasm32", test)), expect(dead_code, reason = "the desktop writes a tool's file output itself"))]
    Tool { record: Box<GpRecord>, losses: Vec<LossMessage> },
    /// What the export says and does once its file is out, its bytes moved to the queue.
    Export(Box<super::exports::Wrote>),
    /// The download has an identity but still needs more ranges.
    Extract(Box<extract::Job>),
}

/// Queues a tool's file output for download under the name its `output` parameter gives (a name,
/// not a path), else the tool's own.
#[cfg(any(target_arch = "wasm32", test))]
fn queue_file(s: &mut Session, file_name: String, bytes: Vec<u8>, record: GpRecord, losses: Vec<LossMessage>) -> CmdResult {
    let file_name =
        record.params.get("output").and_then(Value::as_str).map(str::trim).filter(|p| !p.is_empty()).unwrap_or(&file_name).to_string();
    if file_name.is_empty() || file_name.contains(['/', '\\']) {
        return Err("output must be a file name, not a path, in the browser".into());
    }
    queue(s, file_name, Arc::new(bytes), Delivery::Tool { record: Box::new(record), losses })
}

/// Queues an export's file for download under its name (`written_path`). The answer says it is
/// pending, with what the file will say, for a caller that reads no notices later.
pub(super) fn queue_export(s: &mut Session, mut wrote: super::exports::Wrote) -> CmdResult {
    let (Some(bytes), Some(file_name)) = (wrote.download.take(), wrote.written_path.clone()) else {
        return Err("this export made no file to download".into());
    };
    // Not exported until the download is taken: the claim goes from the pending answer, and what
    // follows it (what the file leaves out) stays, under the file's name.
    let exported = format!("Exported {file_name}");
    let unclaimed = |message: &str| match message.strip_prefix(&exported) {
        Some("") => None,
        Some(note) if note.starts_with([' ', ';']) => Some(format!("{file_name}{note}")),
        _ => Some(message.to_string()),
    };
    let messages: Vec<String> = wrote.completion_notes().iter().filter_map(|message| unclaimed(message)).collect();
    // A front end that offers the file says so itself, and its browser or phone may not save it:
    // what follows the claim is all that is said once it is taken.
    if s.offers_files() {
        wrote.notes = wrote.notes.into_vec().into_iter().filter_map(|n| unclaimed(n.as_str()).map(|text| n.map_text(|_| text))).collect();
    }
    let mut out = queue(s, file_name, bytes, Delivery::Export(Box::new(wrote)))?;
    out["messages"] = json!(messages);
    Ok(out)
}

/// Why no more can wait for download, of the `cap` bytes that waiting files may hold in all.
pub(crate) fn queue_full(cap: usize) -> String {
    let files = super::exports::MAX_DOWNLOADS;
    // Without a limit on the bytes, only the files can be too many.
    let bytes = if cap == super::exports::NO_DOWNLOAD_LIMIT { String::new() } else { format!(" or {} MiB", super::exports::mib(cap)) };
    format!("file export queue limit reached ({files} files{bytes}); split the task, model, or script into smaller runs")
}

/// Holds `bytes` for the front end to offer as the download `file_name` and acknowledge with
/// `gp.fileDelivered`, within what the queue holds.
fn queue(s: &mut Session, file_name: String, bytes: Arc<Vec<u8>>, from: Delivery) -> CmdResult {
    use super::exports::{MAX_DOWNLOADS, mib};
    // A file held only here gives back its spare room first: an encoder's buffer can be twice
    // its length. One shared (a raster layer's own file) counts whole.
    let bytes = match Arc::try_unwrap(bytes) {
        Ok(mut file) => {
            file.shrink_to_fit();
            Arc::new(file)
        }
        Err(shared) => shared,
    };
    let cap = s.download_cap();
    let held = if cap == super::exports::NO_DOWNLOAD_LIMIT { 0 } else { s.waiting_download_bytes() };
    // An export whose writer takes a limit was stopped at it; this is what holds the others, such as
    // the file a raster layer holds, to it.
    // Measured as the queue counts what waits: by what the file holds, its spare room included.
    let size = bytes.capacity();
    if matches!(from, Delivery::Export(_)) && size > cap {
        return Err(format!(
            "{file_name}: {} MiB, more than the {} MiB a command can download in the browser; {}",
            mib(size),
            mib(cap),
            super::exports::SMALLER
        ));
    }
    if s.waiting_download_count() >= MAX_DOWNLOADS || size > cap.saturating_sub(held) {
        return Err(queue_full(cap));
    }
    s.next_pending = s.next_pending.wrapping_add(1);
    let id = s.next_pending;
    s.file_outputs.push(PendingFile { id, file_name: file_name.clone(), bytes: Some(bytes), from, continuation: s.continuation()? });
    s.request_only = true;
    Ok(json!({"pending": true, "download": id, "file": file_name}))
}

/// Records a completed file delivery: a tool's through the generated-message history seam, an
/// export's by saying what it wrote.
fn file_delivered(s: &mut Session, p: &Value) -> CmdResult {
    let id = p.get("id").and_then(Value::as_u64).ok_or("id is required")?;
    let i = s.file_outputs.iter().position(|f| f.id == id).ok_or("no pending file with that id")?;
    s.gp_file_owner(&s.file_outputs[i].continuation)?;
    if s.file_outputs[i].bytes.is_some() || matches!(s.file_outputs[i].from, Delivery::Extract(_)) {
        return Err("the file has not been handed to the download service".into());
    }
    let file = s.file_outputs.remove(i);
    let error = p.get("error").and_then(Value::as_str);
    if let Some(report) = &mut s.model_run {
        report.file_delivered(id, error);
    }
    let (mut record, losses) = match file.from {
        Delivery::Tool { record, losses } => (*record, losses),
        Delivery::Extract(_) => return Err("PMTiles extraction is still running".into()),
        Delivery::Export(wrote) => {
            // An export leaves the project as it is: no Undo step for finishing one.
            s.request_only = true;
            let mut out = match error {
                None => super::exports::said(s, *wrote)?,
                Some(error) => {
                    s.notify(error.to_string(), true);
                    json!({"messages": [error]})
                }
            };
            out["file"] = json!(file.file_name);
            out["delivered"] = json!(error.is_none());
            return Ok(out);
        }
    };
    record.ok = error.is_none();
    if let Some(error) = error {
        record.messages.push(error.to_string());
    }
    for message in &record.messages {
        if record.ok {
            s.notify_written(message.clone());
        } else {
            s.notify(message.clone(), true);
        }
    }
    for loss in losses {
        if record.ok {
            publish_tool_loss(s, loss.code, &loss.text, true);
        } else {
            s.notify(loss.text.clone(), true);
        }
        record.messages.push(loss.text);
    }
    let out = json!({"file": file.file_name, "delivered": record.ok, "messages": record.messages});
    s.push_gp_record(record);
    if s.project.gp_history.len() > 500 {
        s.project.gp_history.remove(0);
    }
    Ok(out)
}

/// The parameters as the history keeps them: a file picked in the browser (`{"name", "data"}`)
/// by its name, not its contents.
fn recorded(spec: Option<&rustgis_analysis::ToolSpec>, mut params: Value) -> Value {
    for p in spec.into_iter().flat_map(|t| t.params).filter(|p| p.kind == rustgis_analysis::ParamKind::Path) {
        if let Some(v) = params.get_mut(p.name)
            && v.get("data").is_some()
        {
            *v = v.get("name").cloned().unwrap_or(Value::Null);
        }
    }
    params
}

/// What ran, as the history keeps it: the tool's name and id, and the command, when not
/// `gp.run`.
struct Ran {
    name: String,
    id: String,
    command: Option<(String, Value)>,
    /// When it started, in milliseconds since 1970: the time the history shows, also for a run
    /// finished later (a plugin's, a suite's).
    started: u64,
    /// The credits of the layers it read ([`crate::policy::Continuation::credits`]), its vector output
    /// layers' too.
    credits: Vec<String>,
}

#[cfg(not(target_arch = "wasm32"))]
fn write_file_output(s: &Session, path: &std::path::Path, bytes: &[u8]) -> Result<(), String> {
    refuse_own_source(s, path).map_err(|why| rustgis_data::error::ErrorCode::with_context(&why, path.display()))?;
    rustgis_data::io::write_atomic(path, bytes).map_err(|error| super::exports::io_error(&error, path.display()))
}

/// `path` resolved: a new file has no canonical path yet, so its folder is resolved instead, and a
/// file created inside a loaded source directory is refused as well as one replaced there.
#[cfg(not(target_arch = "wasm32"))]
fn resolved(path: &std::path::Path) -> std::io::Result<std::path::PathBuf> {
    path.canonicalize().or_else(|error| {
        let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(std::path::Path::new("."));
        path.file_name().map(|name| parent.canonicalize().map(|p| p.join(name))).unwrap_or(Err(error))
    })
}

/// Whether `source`, a file a layer or table was read from, is `path` or holds it ([`names_file`]).
#[cfg(not(target_arch = "wasm32"))]
pub(in crate::cmd) fn reads(source: &str, path: &std::path::Path) -> bool {
    resolved(path).is_ok_and(|destination| names_file(source, &destination))
}

/// Refuses a destination that holds what the session reads: the open project's file, the source
/// of a layer or a table, or a local tile archive ([`names_file`]). Tool outputs check it once
/// their file is made; the feature and table exports, before they read or write anything.
#[cfg(not(target_arch = "wasm32"))]
pub(in crate::cmd) fn refuse_own_source(s: &Session, path: &std::path::Path) -> Result<(), String> {
    if let Ok(destination) = resolved(path) {
        if s.path.iter().chain(s.opened_package.iter()).any(|project| project.canonicalize().is_ok_and(|project| project == destination)) {
            return Err("destination is the open project's file; choose a different output file".into());
        }
        for map in &s.project.maps {
            for layer in &map.layers {
                let sources = [
                    layer.source.as_ref().and_then(|source| source.path.as_deref()),
                    layer.dataset.source.as_deref(),
                    layer.raster.as_ref().and_then(|raster| raster.path.as_deref()),
                ];
                if sources.into_iter().flatten().any(|source| names_file(rustgis_map::paths::local_path(source), &destination)) {
                    return Err(format!("destination is the source of layer '{}'; choose a different output file", layer.name));
                }
            }
            for tile in &map.tiles {
                let archive = tile.url.strip_prefix("file://").unwrap_or(tile.url.as_str());
                let local = matches!(tile.kind, rustgis_map::TileKind::PmTiles | rustgis_map::TileKind::MbTiles);
                if local && rustgis_map::tiles::is_local_archive(&tile.url) && names_file(archive, &destination) {
                    return Err(format!("destination is the archive of tile layer '{}'; choose a different output file", tile.name));
                }
            }
        }
        for table in &s.project.tables {
            if table.dataset.source.as_deref().is_some_and(|source| names_file(rustgis_map::paths::local_path(source), &destination)) {
                return Err(format!("destination is the source of table '{}'; choose a different output file", table.dataset.name));
            }
        }
    }
    Ok(())
}

/// `path` with its case folded, to compare names as a volume that ignores case does, a component
/// at a time: in each, every letter to its upper case then that to its lower, one letter for one,
/// as Windows' case table maps them, so every case of a letter meets (`Σ`, `σ` and the final `ς`;
/// `ẞ` and `ß`) and nothing grows into two (`ß` stays, `ﬁ` isn't `fi`). A component that isn't
/// Unicode is kept as its bytes.
#[cfg(not(target_arch = "wasm32"))]
fn fold_case(path: &std::path::Path) -> Vec<Vec<u8>> {
    fn one(mut cases: impl Iterator<Item = char>, c: char) -> char {
        match (cases.next(), cases.next()) {
            (Some(single), None) => single,
            _ => c,
        }
    }
    let fold = |name: &str| -> String {
        name.chars()
            .map(|c| {
                let upper = one(c.to_uppercase(), c);
                one(upper.to_lowercase(), upper)
            })
            .collect()
    };
    path.components()
        .map(|c| {
            let c = c.as_os_str();
            c.to_str().map_or_else(|| c.as_encoded_bytes().to_vec(), |name| fold(name).into_bytes())
        })
        .collect()
}

/// Whether `a` and `b` are one file under two paths (a hard link), by the system's file identity.
/// Only where the standard library gives one (Unix): on Windows, whose file index it doesn't give
/// on stable Rust, two hard links to one file are not told apart from two files (#4368,
/// `docs/plugins.md`), though a name in another case is, as canonical paths take the disk's case.
#[cfg(unix)]
fn same_file(a: &std::path::Path, b: &std::path::Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(a), Ok(b)) => a.is_file() && b.is_file() && (a.dev(), a.ino()) == (b.dev(), b.ino()),
        _ => false,
    }
}

#[cfg(all(not(unix), not(target_arch = "wasm32")))]
fn same_file(_: &std::path::Path, _: &std::path::Path) -> bool {
    false
}

/// Whether a loaded source reads `destination`: the file itself, a directory's contents, the
/// archive a ZIP member's path (`archive.zip/member`) lies in, or a Shapefile's companion file.
#[cfg(not(target_arch = "wasm32"))]
fn names_file(source: &str, destination: &std::path::Path) -> bool {
    let source = std::path::Path::new(source);
    if same_file(source, destination) {
        return true;
    }
    if source.canonicalize().is_ok_and(|p| destination.starts_with(p))
        || source.ancestors().skip(1).any(|p| p.canonicalize().is_ok_and(|p| p.as_path() == destination))
    {
        return true;
    }
    let shapefile = source.extension().is_some_and(|e| e.eq_ignore_ascii_case("shp"));
    let dbf = source.extension().is_some_and(|e| e.eq_ignore_ascii_case("dbf"));
    let companion = |ext: &str| source.with_extension(ext).canonicalize().is_ok_and(|p| p.as_path() == destination);
    // Canonical destinations can have a different extension from a linked companion.
    let index_or_prj = shapefile
        && ["shx", "shX", "sHx", "sHX", "Shx", "ShX", "SHx", "SHX", "prj", "prJ", "pRj", "pRJ", "Prj", "PrJ", "PRj", "PRJ"]
            .into_iter()
            .any(companion);
    (shapefile && (rustgis_data::io::DBF_SPELLINGS.iter().any(|ext| companion(ext)) || index_or_prj))
        || ((shapefile || dbf) && rustgis_data::io::CPG_SPELLINGS.iter().any(|ext| companion(ext)))
}

/// Adds a tool's table to the project under its name: in place of a table of that name, or, for
/// a batch item, beside it with a numbered name. Returns the name and the one it was renamed from.
fn put_table(s: &mut Session, mut t: rustgis_data::Dataset, opts: &RunOpts) -> (String, Option<String>) {
    if !opts.keep_tables {
        let n = t.name.clone();
        s.project.put_table(t);
        return (n, None);
    }
    let taken = |s: &Session, name: &str| s.project.tables.iter().any(|existing| existing.name == name);
    let mut renamed_from = None;
    if taken(s, &t.name) {
        let stem = t.name.clone();
        let mut counter = 2u32;
        while taken(s, &format!("{stem}_{counter}")) {
            counter = counter.saturating_add(1);
        }
        renamed_from = Some(std::mem::replace(&mut t.name, format!("{stem}_{counter}")));
    }
    let n = t.name.clone();
    s.project.add_table(t);
    (n, renamed_from)
}

/// Gives the layer `id`, a tool's output just added to the map in view, the `credits` of the layers it
/// was made from (#5081).
fn pass_credits(s: &mut Session, id: u32, credits: &[String]) {
    if let Some(l) = s.map_mut().layer_mut(id) {
        l.set_credits(credits.to_vec());
    }
}

/// Adds a tool's result to the map and the history.
fn apply(s: &mut Session, ran: Ran, params: Value, res: Result<rustgis_analysis::ToolResult, String>, millis: u64) -> CmdResult {
    apply_with(s, ran, params, res, millis, &RunOpts::default()).map(|(v, _)| v)
}

/// [`apply`] as `opts` says, returning the run's messages too.
fn apply_with(
    s: &mut Session,
    ran: Ran,
    params: Value,
    res: Result<rustgis_analysis::ToolResult, String>,
    millis: u64,
    opts: &RunOpts,
) -> Result<(Value, ToolMessages), String> {
    let continuation = s.continuation()?;
    s.check_continuation(&continuation)?;
    let Ran { name, id, command, started, credits } = ran;
    let at = started / 1000;
    let mut result = match res {
        Err(e) => {
            s.push_gp_record(GpRecord {
                tool: name,
                id,
                params,
                command,
                at,
                ok: false,
                messages: vec![e.clone()],
                millis,
                outputs: Vec::new(),
            });
            return Err(e);
        }
        Ok(r) => r,
    };
    // File outputs reach the message publication below only after the native atomic write.
    // Pending browser downloads return above that point and are retained on delivery instead.
    let wrote_file = matches!(&result.output, Output::File { .. });
    // What a check found is kept for its layer once its output has landed.
    let findings = result.findings.take();
    // The first content a tool adds to an empty map (a generator's) is framed, as an added
    // layer is ([`super::map_is_empty`]).
    let empty_before = super::map_is_empty(s);
    let out = match result.output {
        Output::File { file_name, bytes } => {
            #[cfg(test)]
            if s.queue_gp_files {
                let msgs = result.messages.iter().cloned().map(|m| (m, None)).collect();
                return queue_file(
                    s,
                    file_name,
                    bytes,
                    GpRecord { tool: name, id, params, command, at, ok: false, messages: result.messages, millis, outputs: Vec::new() },
                    result.losses,
                )
                .map(|v| (v, msgs));
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                let path = params.get("output").and_then(Value::as_str).map(str::trim).filter(|p| !p.is_empty()).unwrap_or(&file_name);
                if let Err(error) = write_file_output(s, std::path::Path::new(path), &bytes) {
                    result.messages.extend(result.losses.into_iter().map(|loss| loss.text));
                    result.messages.push(error.clone());
                    s.push_gp_record(GpRecord {
                        tool: name,
                        id,
                        params,
                        command,
                        at,
                        ok: false,
                        messages: result.messages,
                        millis,
                        outputs: Vec::new(),
                    });
                    return Err(error);
                }
                json!({"file": path, "bytes": bytes.len()})
            }
            #[cfg(target_arch = "wasm32")]
            {
                let msgs = result.messages.iter().cloned().map(|m| (m, None)).collect();
                return queue_file(
                    s,
                    file_name,
                    bytes,
                    GpRecord { tool: name, id, params, command, at, ok: false, messages: result.messages, millis, outputs: Vec::new() },
                    result.losses,
                )
                .map(|v| (v, msgs));
            }
        }
        Output::Layer(ds) => {
            let id = super::layer::add_dataset(s, ds);
            pass_credits(s, id, &credits);
            json!({"layer": id})
        }
        output @ (Output::Selection { .. } | Output::SelectionBitmap { .. }) => {
            let (layer, rows) = match output {
                Output::SelectionBitmap { layer, rows } => (layer, rows.to_vec()),
                Output::Selection { layer, rows } => (layer, rows),
                _ => return Err("the tool's selection was lost".into()),
            };
            let layer_id = s.map().layer_by_name(&layer).map(|l| l.id).ok_or("the input layer disappeared")?;
            let sel_mode = if id == "selectByLocation" { super::select::mode(&params) } else { super::select::Mode::New };
            super::select::set(s, layer_id, rows, sel_mode);
            let selected = s.map().layer(layer_id).map_or(0, |l| l.selection.len());
            if id == "selectByLocation"
                && let Some(first) = result.messages.first_mut()
                && first.starts_with("Selected ")
            {
                *first = format!("Selected {selected} features in {layer}");
            }
            json!({"selected": selected})
        }
        Output::Update { layer, dataset } => {
            let l = s.map_mut().layers.iter_mut().find(|l| l.name.eq_ignore_ascii_case(&layer)).ok_or("the input layer disappeared")?;
            // Made in the system the tool worked in ([`MapInputs::hold_results`]): taken as made
            // when that is the layer's own, else written back in its own coordinates from
            // longitude/latitude. (A streamed layer whose whole read left a feature out is refused
            // before this: [`MapInputs::hold_results`].)
            // A streamed layer's window may be in another system than its source (longitude/latitude
            // unless the map is in the source's own), while the tool read the whole source: a
            // result in the source's own system is taken as made too, the layer then holding it.
            let own = l.source.as_ref().map(|src| src.coord_crs());
            l.dataset = if dataset.coord_crs() == l.dataset.coord_crs() || Some(dataset.coord_crs()) == own {
                dataset
            } else {
                let lonlat = if dataset.coord_crs() == Crs::LonLat { dataset } else { dataset.in_lonlat()?.into_owned() };
                l.dataset.results_from_lonlat(lonlat)?
            };
            // Under the layer's name now: a background run's layer may have been renamed meanwhile.
            l.dataset.name.clone_from(&l.name);
            // A streamed layer updated by a tool holds the whole result in memory from now on.
            l.dataset.windowed = false;
            l.source = None;
            l.selection.clear();
            l.touch_geometry();
            json!({"updated": layer})
        }
        Output::Table(t) => {
            let (n, renamed_from) = put_table(s, t, opts);
            if let Some(orig) = renamed_from { json!({"table": n, "table_renamed_from": orig}) } else { json!({"table": n}) }
        }
        Output::Layers(outputs) => {
            let mut landed: Vec<(u32, usize)> = Vec::new();
            let mut tables = Vec::new();
            let mut tables_renamed = Vec::new();
            for o in outputs {
                match o {
                    OutputLayer::Vector(ds) => {
                        let id = super::layer::add_dataset(s, ds);
                        pass_credits(s, id, &credits);
                        landed.push((id, s.project.active_map));
                    }
                    OutputLayer::Raster { name, file_name, bytes } => {
                        // One unreadable output doesn't undo the others: it's reported instead. In
                        // physical units, as a file added is: a GeoTIFF a program or a plugin wrote
                        // may give its bands a scale (built-in tools write theirs in physical units).
                        // Scaled where it is decoded, as it lands, in place on its bands.
                        let added =
                            rustgis_data::raster::read_bytes(&file_name, &bytes).map_err(|e| e.with_context(&name)).and_then(|mut r| {
                                rustgis_map::raster::physical_units(&mut r, true);
                                super::raster::add_raster(
                                    s,
                                    &name,
                                    rustgis_map::RasterLayer::from_bytes(r, file_name, bytes).with_scaled(true),
                                )
                            });
                        match added {
                            Ok(v) => {
                                if let Some(id) = v.get("layer").and_then(Value::as_u64).and_then(|id| u32::try_from(id).ok()) {
                                    landed.push((id, s.project.active_map));
                                }
                            }
                            Err(e) => result.messages.push(e),
                        }
                    }
                    OutputLayer::Table(t) => {
                        let (n, renamed_from) = put_table(s, t, opts);
                        tables.push(n.clone());
                        if let Some(orig) = renamed_from {
                            tables_renamed.push(json!({"from": orig, "to": n}));
                        }
                    }
                }
            }
            // Outputs in local engineering vs georeferenced systems land on maps of their own
            // (#1971): active-map ids go in `layers`, and the rest are named by map in `onOtherMaps`.
            let here = s.project.active_map;
            let layers: Vec<u32> = landed.iter().filter(|(_, m)| *m == here).map(|(id, _)| *id).collect();
            let elsewhere: Vec<Value> = landed
                .iter()
                .filter(|(_, m)| *m != here)
                .map(|(id, m)| json!({"map": s.project.maps.get(*m).map(|m| m.name.as_str()), "layer": id}))
                .collect();
            let mut ret = json!({"layers": layers, "tables": tables});
            if !elsewhere.is_empty() {
                ret["onOtherMaps"] = Value::Array(elsewhere);
            }
            if !tables_renamed.is_empty() {
                ret["tables_renamed"] = json!(tables_renamed);
            }
            ret
        }
    };
    if let Some(findings) = findings {
        let input = findings.input.clone();
        if let Err(why) = s.geometry_checks.land(findings, &s.project, s.opened) {
            // Not a loss of the run's data (its output layer is whole): the row is older than it.
            s.warn(why.say(&input));
        }
    }
    let messages: ToolMessages = result
        .messages
        .iter()
        .cloned()
        .map(|m| (m, None))
        .chain(result.losses.iter().map(|loss| (loss.text.clone(), Some(loss.code))))
        .collect();
    if !opts.quiet {
        for (message, code) in &messages {
            if let Some(code) = code {
                publish_tool_loss(s, *code, message, wrote_file);
            } else if wrote_file {
                s.notify_written(message.clone());
            } else {
                s.notify(message.clone(), false);
            }
        }
    }
    result.messages.extend(result.losses.into_iter().map(|loss| loss.text));
    let ids: Vec<u32> = match (out.get("layer"), out.get("layers")) {
        (Some(id), _) => id.as_u64().into_iter().filter_map(|v| u32::try_from(v).ok()).collect(),
        (None, Some(Value::Array(v))) => v.iter().filter_map(Value::as_u64).filter_map(|v| u32::try_from(v).ok()).collect(),
        _ => Vec::new(),
    };
    if empty_before && !ids.is_empty() {
        s.zoom_to_layers(&ids, rustgis_map::ExtentOf::All);
    }
    let mut outputs: Vec<String> = ids.iter().filter_map(|id| s.map().layer(*id).map(|l| l.name.clone())).collect();
    if let Some(other) = out.get("onOtherMaps").and_then(Value::as_array) {
        for entry in other {
            if let (Some(map_name), Some(lid)) =
                (entry.get("map").and_then(Value::as_str), entry.get("layer").and_then(Value::as_u64).and_then(|v| u32::try_from(v).ok()))
                && let Some(layer_name) =
                    s.project.maps.iter().find(|m| m.name == map_name).and_then(|m| m.layer(lid)).map(|l| l.name.clone())
            {
                outputs.push(layer_name);
            }
        }
    }
    s.push_gp_record(GpRecord { tool: name, id, params, command, at, ok: true, messages: result.messages, millis, outputs });
    if s.project.gp_history.len() > 500 {
        s.project.gp_history.remove(0);
    }
    Ok((out, messages))
}

/// Says what reading a tool's inputs lost, as losses with their codes under the tool's name: one
/// notice of each kind, what the inputs said of it joined, whichever input or read gave it.
fn say_input_losses(s: &mut Session, tool: &str, lost: Vec<LossMessage>) {
    let mut by: Vec<(LossCode, Vec<String>)> = Vec::new();
    for loss in lost {
        match by.iter_mut().find(|(c, _)| *c == loss.code) {
            Some((_, all)) => all.push(loss.text),
            None => by.push((loss.code, vec![loss.text])),
        }
    }
    for (code, all) in by {
        publish_tool_loss(s, code, &format!("{tool}: {}", all.join("; ")), false);
    }
}

/// Publishes a typed loss, retaining it through rollback when a file has already been delivered.
fn publish_tool_loss(s: &mut Session, code: LossCode, text: &str, written: bool) {
    let mark = s.notice_mark();
    s.notify_loss(code, text.to_string().into());
    if written {
        s.retain_written_notices(mark);
    }
}

#[cfg(test)]
mod file_tests {
    use super::*;

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn rounding_on_read_and_scaling_to_zero_are_one_notice() {
        let scaled = rustgis_data::raster::ScaleCounts { underflowed: 3, ..Default::default() };
        let read = [ReadNote::rounded("a", 5), ReadNote::rounded("b", 0).losses(scaled)];
        let (plain, losses) = tiled_read_said(&read, "its");
        assert!(plain.is_empty(), "{plain:?}");
        assert_eq!(losses.len(), 1, "{losses:?}");
        assert_eq!(losses[0].code, LossCode::ChangedRounded);
        assert!(losses[0].text.contains("a 5") && losses[0].text.contains("b 3 nonzero"), "{}", losses[0].text);
        // When an upper-bounded count (`at_most`) coexists with `some`, do not claim "more than n".
        let bounded = [ReadNote::rounded("c", 1).at_most(true).some(true)];
        let (_, bounded_losses) = tiled_read_said(&bounded, "its");
        assert_eq!(bounded_losses.len(), 1, "{bounded_losses:?}");
        assert!(
            bounded_losses[0].text.contains("c some, how many isn't known") && !bounded_losses[0].text.contains("more than"),
            "{}",
            bounded_losses[0].text
        );
    }

    #[test]
    fn a_plugin_tools_input_losses_are_said_with_their_codes() {
        let mut s = Session::new(crate::Project::default());
        let mark = s.notice_mark();
        say_input_losses(&mut s, "Make Points", Vec::new());
        assert!(s.notices_since(mark).is_empty(), "a clean read says nothing");
        let lost = vec![
            LossMessage { code: LossCode::DroppedFeature, text: "Sites: 2 rows couldn't be read and were left out".into() },
            LossMessage { code: LossCode::DroppedValue, text: "Sites: 1 value isn't a date and was read as empty, in 'day'".into() },
        ];
        say_input_losses(&mut s, "Make Points", lost);
        let said: Vec<_> = s.notices_since(mark).iter().map(|n| (n.loss(), n.text.clone())).collect();
        assert_eq!(
            said,
            [
                (Some(LossCode::DroppedFeature), "Make Points: Sites: 2 rows couldn't be read and were left out".to_string()),
                (Some(LossCode::DroppedValue), "Make Points: Sites: 1 value isn't a date and was read as empty, in 'day'".to_string()),
            ]
        );
        // One kind from two inputs (a streamed one and a raster read in place): one notice.
        let mark = s.notice_mark();
        let lost = vec![
            LossMessage { code: LossCode::ChangedRounded, text: "Sites: 3 values rounded".into() },
            LossMessage {
                code: LossCode::ChangedRounded,
                text: "as the file was read for the run: dem 2 nonzero value(s) scaled to 0".into(),
            },
        ];
        say_input_losses(&mut s, "Zonal", lost);
        let said: Vec<_> = s.notices_since(mark).iter().map(|n| (n.loss(), n.text.clone())).collect();
        assert_eq!(
            said,
            [(
                Some(LossCode::ChangedRounded),
                "Zonal: Sites: 3 values rounded; as the file was read for the run: dem 2 nonzero value(s) scaled to 0".to_string()
            )]
        );
    }

    #[test]
    fn raster_to_pmtiles_queues_the_archive_without_changing_the_map() {
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let raster = Raster::new(
            "Elevation",
            4,
            4,
            vec![(0..16).map(|v| v as f32).collect()],
            GeoTransform { origin_x: -180.0, origin_y: 80.0, pixel_width: 90.0, pixel_height: -40.0 },
            Crs::LonLat,
            None,
            ColorHint::Gray,
            "Float32",
        )
        .unwrap();
        let mut s = Session::new(crate::Project::default());
        let id = s.map_mut().add_raster("Elevation", rustgis_map::RasterLayer::from_path(raster, "test.tif"));
        s.map_mut().layer_mut(id).unwrap().transparency = 50.0;
        let mut group = rustgis_map::LayerGroup::new("Faded");
        group.children.push(id);
        group.transparency = 50.0;
        s.map_mut().add_group(group);
        let raster = s.map().layer(id).unwrap().raster.as_ref().unwrap();
        let expected = crate::render::raster_export::export(raster, 0, 0, 0.25).unwrap();
        s.queue_gp_files = true;
        let result =
            s.run("gp.run", &json!({"tool": "rasterToPmtiles", "params": {"input": "Elevation", "minZoom": 0, "maxZoom": 0}})).unwrap();
        assert_eq!(result["pending"], true);
        let files = s.take_gp_files();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].1, "Elevation.pmtiles");
        assert!(files[0].2.starts_with(b"PMTiles\x03"));
        assert_eq!(*files[0].2, expected, "layer and group transparency are both applied");
        let params =
            |format: &str| json!({"tool":"rasterToPmtiles","params":{"input":"Elevation","minZoom":0,"maxZoom":0,"format":format}});
        s.run("gp.run", &params("PNG")).unwrap();
        assert_eq!(*s.take_gp_files()[0].2, expected);
        s.run("gp.run", &params(" webp ")).unwrap();
        let webp = s.take_gp_files();
        assert_eq!(webp[0].2[99], 4, "PMTiles v3 WebP tile type");
        assert!(webp[0].2.windows(8).any(|w| w == b"WEBPVP8L"), "lossless WebP payload");
        let error = s.run("gp.run", &params("JPEG")).unwrap_err();
        assert!(error.contains("PNG, WebP"), "{error}");
        assert!(s.take_gp_files().is_empty());
        assert_eq!(s.map().layers.len(), 1);
        assert!(
            s.run("gp.run", &json!({"tool": "rasterToPmtiles", "params": {"input": "Elevation", "minZoom": 2, "maxZoom": 1}})).is_err()
        );
        let missing =
            s.run("gp.run", &json!({"tool": "rasterToPmtiles", "params": {"input": "Missing", "minZoom": 0, "maxZoom": 0}})).unwrap_err();
        assert!(missing.contains("no raster layer named"), "{missing}");
        s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap().data = None;
        let pending =
            s.run("gp.run", &json!({"tool": "rasterToPmtiles", "params": {"input": "Elevation", "minZoom": 0, "maxZoom": 0}})).unwrap_err();
        assert!(pending.contains("pixels are not loaded"), "{pending}");
    }

    /// Unit bytes still enter through Session::run so their late acknowledgment has an owner.
    fn queue_file(s: &mut Session, name: String, bytes: Vec<u8>, record: GpRecord) -> CmdResult {
        if s.registry.get("test.queueFile").is_none() {
            s.registry.commands.push(C::new("test.queueFile", "File export", "Test", |s, p| {
                let record = serde_json::from_value(p["record"].clone()).unwrap();
                let bytes = serde_json::from_value(p["bytes"].clone()).unwrap();
                super::queue_file(s, p["name"].as_str().unwrap().into(), bytes, record, Vec::new())
            }));
        }
        s.run("test.queueFile", &json!({"name":name,"bytes":bytes,"record":record}))
    }

    /// A file queued with spare room (an encoder's buffer) gives it back before it is admitted,
    /// so what waits never passes the limit the queue counts it against.
    #[test]
    fn a_queued_file_is_held_to_the_limit_by_what_it_holds() {
        let mut s = Session::new(crate::Project::default());
        s.download_cap = Some(50);
        s.registry.commands.push(C::new("test.queueRoomy", "File export", "Test", |s, _| {
            let mut file = Vec::with_capacity(100);
            file.extend_from_slice(&[7; 10]);
            super::queue_file(s, "roomy.bin".into(), file, record(), Vec::new())
        }));
        assert_eq!(s.run("test.queueRoomy", &Value::Null).unwrap()["pending"], true);
        assert_eq!(s.waiting_download_bytes(), 10);
    }

    fn record() -> GpRecord {
        GpRecord {
            tool: "File export".into(),
            id: "vectorToPmtiles".into(),
            params: json!({"input": "Cities"}),
            command: None,
            at: 1,
            ok: false,
            messages: vec!["Exported data".into()],
            millis: 3,
            outputs: Vec::new(),
        }
    }

    fn task_session(steps: Value) -> Session {
        let mut s = Session::new(crate::Project::default());
        let mut cities = Dataset::new("Cities", rustgis_data::GeometryType::Point, Vec::new());
        cities.push_next(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(20.0, 30.0))), Vec::new());
        s.map_mut().add_layer(rustgis_map::Layer::new(0, cities));
        s.queue_gp_files = true;
        s.run("task.new", &json!({"name": "Export task", "steps": steps})).unwrap();
        s.mark_saved();
        s
    }

    #[test]
    fn task_with_a_prior_edit_and_final_queued_export_has_one_restorable_undo_step() {
        let mut s = task_session(json!([
            {"title": "Make buffer", "command": "gp.bufferPoint",
             "params": {"lon": 20, "lat": 30, "distance": 100, "name": "Task buffer"}},
            {"title": "Export buffer", "command": "gp.run",
             "params": {"tool": "vectorToPmtiles", "params": {"input": "Task buffer", "minZoom": 0, "maxZoom": 0}}}
        ]));
        let depth = s.undo_depth();
        let result = s.run("task.run", &json!({"task": "Export task"})).unwrap();
        assert_eq!(result["ran"][1]["result"]["pending"], true);
        assert!(s.map().layer_by_name("Task buffer").is_some());
        assert_eq!(s.project.gp_history.len(), 1, "the buffer completed, the export has not");
        assert!(s.dirty());
        assert_eq!(s.undo_depth(), depth + 1, "direct step handlers share one task transaction");
        let files = s.take_gp_files();
        assert_eq!(files.len(), 1);
        assert!(files[0].2.starts_with(b"PMTiles\x03"), "the task ran the real exporter");
        assert!(s.undo());
        assert!(s.map().layer_by_name("Task buffer").is_none());
        assert_eq!(s.map().layers.len(), 1);
        assert!(s.project.gp_history.is_empty());
        assert!(!s.dirty(), "undo restores the saved pre-task project");
    }

    #[test]
    fn file_only_task_with_multiple_exports_and_a_view_step_stays_request_only() {
        let mut s = task_session(json!([
            {"title": "Export first", "command": "gp.run",
             "params": {"tool": "vectorToPmtiles", "params": {"input": "Cities", "minZoom": 0, "maxZoom": 0}}},
            {"title": "Export second", "command": "gp.run",
             "params": {"tool": "vectorToPmtiles", "params": {"input": "Cities", "minZoom": 0, "maxZoom": 0}}},
            {"title": "List tools", "command": "gp.tools"}
        ]));
        let depth = s.undo_depth();
        let result = s.run("task.run", &json!({"task": "Export task"})).unwrap();
        assert_eq!(result["ran"][0]["result"]["pending"], true);
        assert_eq!(result["ran"][1]["result"]["pending"], true);
        assert_eq!(s.take_gp_files().len(), 2);
        assert!(s.project.gp_history.is_empty());
        assert!(!s.dirty());
        assert_eq!(s.undo_depth(), depth);
    }

    /// Browser file bytes are an owned snapshot; native delivery does not target the displayed map.
    #[test]
    fn native_file_delivery_survives_a_map_switch() {
        for take_before_switch in [false, true] {
            let mut s = task_session(json!([]));
            let pending = s.run("gp.run", &json!({"tool":"vectorToPmtiles", "params":{"input":"Cities","minZoom":0,"maxZoom":0}})).unwrap();
            let id = pending["download"].as_u64().unwrap();
            let early = take_before_switch.then(|| s.take_gp_files());
            s.run("map.new", &json!({"name":"Other"})).unwrap();
            let displayed = s.map().instance_id();
            let files = early.unwrap_or_else(|| s.take_gp_files());
            assert_eq!(files.len(), 1, "the native snapshot survives either delivery boundary");
            assert_eq!(files[0].0, id);
            assert!(files[0].2.starts_with(b"PMTiles\x03"), "the real exporter produced the queued file");
            assert!(s.project.gp_history.is_empty(), "bytes alone do not record success");
            assert_eq!(s.acknowledge_gp_file(id, None).unwrap()["delivered"], true);
            assert_eq!(s.map().instance_id(), displayed, "delivery does not activate its origin map");
            assert_eq!(s.project.gp_history.len(), 1);
            assert!(s.project.gp_history[0].ok);
            assert!(s.take_gp_files().is_empty(), "bytes are handed over once");
            assert!(s.acknowledge_gp_file(id, None).is_err(), "delivery is acknowledged once");
        }
    }

    /// Browser-style bytes and final delivery remain one-use and owned by their initiating agent.
    #[test]
    fn permission_policy_file_delivery_owner_and_replay() {
        struct Live(std::sync::atomic::AtomicBool);
        impl crate::policy::Revocation for Live {
            fn allows(&self, _: crate::policy::Effects) -> bool {
                self.0.load(std::sync::atomic::Ordering::SeqCst)
            }
        }
        let mut s = task_session(json!([]));
        let live = std::sync::Arc::new(Live(std::sync::atomic::AtomicBool::new(true)));
        let owner =
            crate::policy::Scope::agent(crate::policy::AgentAccess::Allow, false, "file-owner", Some("file-owner".into()), live.clone());
        let foreign = crate::policy::Scope::agent(
            crate::policy::AgentAccess::Allow,
            false,
            "file-foreign",
            None,
            std::sync::Arc::new(Live(std::sync::atomic::AtomicBool::new(true))),
        );
        let call = crate::policy::Call::tool("vectorToPmtiles", json!({"input":"Cities","minZoom":0,"maxZoom":0}));
        let pending = s.run_scoped(owner.clone(), &call).unwrap();
        let id = pending["download"].as_u64().unwrap();
        assert!(s.run_scoped(foreign.clone(), &crate::policy::Call::command("gp.fileDelivered", json!({"id":id}))).is_err());
        let mark = s.notice_mark();
        assert!(s.with_scope(foreign, |s| s.take_gp_files()).unwrap().is_empty());
        assert!(s.notices_since(mark).is_empty(), "a foreign drain leaves the owner's bytes and notices alone");
        assert_eq!(s.take_gp_files().len(), 1);
        assert!(s.take_gp_files().is_empty());
        assert_eq!(s.acknowledge_gp_file(id, None).unwrap()["delivered"], true);
        assert_eq!(s.undo_actor(), Some(Some("file-owner")));
        assert!(s.acknowledge_gp_file(id, None).is_err());
        s.run_scoped(owner.clone(), &crate::policy::Call::command("edit.undo", Value::Null)).unwrap();
        // Several exports can be revoked together before the UI takes their bytes.
        let mut retired = Vec::new();
        for name in ["first.pmtiles", "second.pmtiles"] {
            let call = crate::policy::Call::tool("vectorToPmtiles", json!({"input":"Cities","minZoom":0,"maxZoom":0,"output":name}));
            let pending = s.run_scoped(owner.clone(), &call).unwrap();
            retired.push(pending["download"].as_u64().unwrap());
        }
        live.0.store(false, std::sync::atomic::Ordering::SeqCst);
        let mark = s.notice_mark();
        assert!(s.take_gp_files().is_empty());
        let errors: Vec<_> = s.notices_since(mark).iter().filter(|notice| notice.error).map(|notice| notice.text.as_str()).collect();
        assert_eq!(
            errors,
            [
                "2 pending file export(s) could not be completed (\"first.pmtiles\", \"second.pmtiles\"): this request's authority was revoked"
            ]
        );
        assert!(s.project.gp_history.is_empty(), "revoked queued files cannot record success");
        assert!(s.take_gp_files().is_empty());
        for id in retired {
            assert!(s.acknowledge_gp_file(id, None).is_err(), "a retired file cannot replay its acknowledgment");
        }
        assert_eq!(s.notices_since(mark).len(), 1, "retired file exports report their count once");
        live.0.store(true, std::sync::atomic::Ordering::SeqCst);
        // A host callback may revoke authority after taking the bytes but before acknowledgment.
        let pending = s.run_scoped(owner.clone(), &call).unwrap();
        let id = pending["download"].as_u64().unwrap();
        assert_eq!(s.take_gp_files().len(), 1);
        live.0.store(false, std::sync::atomic::Ordering::SeqCst);
        let notice_mark = s.notice_mark();
        assert!(s.acknowledge_gp_file(id, None).unwrap_err().contains("revoked"));
        assert!(s.notices_since(notice_mark).is_empty(), "the UI must report failures before command dispatch");
        assert!(s.project.gp_history.is_empty(), "revoked delivery cannot record success");
        live.0.store(true, std::sync::atomic::Ordering::SeqCst);
        let pending = s.run_scoped(owner, &call).unwrap();
        s.run("map.new", &json!({"name":"Other"})).unwrap();
        assert!(s.take_gp_files().is_empty(), "restricted delivery still requires its original active map");
        assert!(s.acknowledge_gp_file(pending["download"].as_u64().unwrap(), None).is_err());
        assert!(s.project.gp_history.is_empty(), "refused restricted delivery cannot record success");
    }

    #[test]
    fn queueing_a_file_is_not_an_edit_before_delivery() {
        let mut s = Session::new(crate::Project::default());
        s.mark_saved();
        let depth = s.undo_depth();
        let pending = queue_file(&mut s, "cities.pmtiles".into(), vec![1, 2, 3], record()).unwrap();
        assert!(!s.dirty(), "generated bytes alone do not change the project");
        assert_eq!(s.undo_depth(), depth, "queueing must not add an empty undo step");
        assert!(s.project.gp_history.is_empty());
        s.take_gp_files();
        let out = s.run("gp.fileDelivered", &json!({"id": pending["download"]})).unwrap();
        assert_eq!(out["delivered"], true);
        assert!(s.dirty(), "acknowledged delivery adds history");
        assert_eq!(s.undo_depth(), depth + 1);
        assert_eq!(s.project.gp_history.len(), 1);
    }

    #[test]
    fn file_download_history_waits_for_delivery_and_records_failure() {
        let mut s = Session::new(crate::Project::default());
        let pending = queue_file(&mut s, "cities.pmtiles".into(), vec![1, 2, 3], record()).unwrap();
        let id = pending["download"].as_u64().unwrap();
        assert_eq!(pending["pending"], true);
        assert!(s.project.gp_history.is_empty());
        assert!(s.run("gp.fileDelivered", &json!({"id": id})).is_err());
        assert!(s.project.gp_history.is_empty());
        assert_eq!(s.take_gp_files(), vec![(id, "cities.pmtiles".into(), std::sync::Arc::new(vec![1, 2, 3]))]);
        assert!(s.take_gp_files().is_empty(), "bytes are handed over once");
        let out = s.run("gp.fileDelivered", &json!({"id": id, "error": "browser rejected download"})).unwrap();
        assert_eq!(out["delivered"], false);
        assert_eq!(s.project.gp_history.len(), 1);
        assert!(!s.project.gp_history[0].ok);
        assert!(s.project.gp_history[0].outputs.is_empty());
        assert!(s.project.gp_history[0].messages.iter().any(|m| m == "browser rejected download"));
        assert!(s.run("gp.fileDelivered", &json!({"id": id})).is_err(), "acknowledged once");
    }

    #[test]
    fn file_download_success_and_project_replacement() {
        let mut s = Session::new(crate::Project::default());
        let pending = queue_file(&mut s, "cities.pmtiles".into(), vec![4], record()).unwrap();
        let id = pending["download"].as_u64().unwrap();
        s.take_gp_files();
        let out = s.run("gp.fileDelivered", &json!({"id": id})).unwrap();
        assert_eq!(out["delivered"], true);
        assert!(s.project.gp_history[0].ok);
        assert!(s.project.gp_history[0].outputs.is_empty(), "a file is not a layer");
        let old = queue_file(&mut s, "old.pmtiles".into(), vec![5], record()).unwrap();
        s.run("project.new", &json!({})).unwrap();
        assert!(s.take_gp_files().is_empty());
        assert!(s.run("gp.fileDelivered", &json!({"id": old["download"]})).is_err());
    }

    #[test]
    fn failed_commands_drop_pending_file_deliveries() {
        let mut s = Session::new(crate::Project::default());
        let r = s.guarded("Failed export task", true, |s| {
            queue_file(s, "cancelled.pmtiles".into(), vec![1], record())?;
            Err("task cancelled".into())
        });
        assert!(r.is_err());
        assert!(s.take_gp_files().is_empty());
        assert!(s.project.gp_history.is_empty());
        for _ in 0..8 {
            queue_file(&mut s, "bounded.pmtiles".into(), vec![1], record()).unwrap();
        }
        assert!(queue_file(&mut s, "too-many.pmtiles".into(), vec![1], record()).is_err());
        assert_eq!(s.take_gp_files().len(), 8);
    }

    /// Draining an old refused file cannot let a new export escape a failed handler's rollback.
    #[test]
    fn failed_commands_cannot_replace_retired_pending_files() {
        let mut s = task_session(json!([]));
        let login = s
            .run("connection.new", &json!({"kind":"wms","address":"https://file-rollback.invalid/wms","auth":"header","keyName":"X-Key"}))
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        s.run("connection.login", &json!({"id":login,"apiKey":"RGSYNTH_file_rollback"})).unwrap();
        let old =
            s.run("gp.run", &json!({"tool":"vectorToPmtiles","params":{"input":"Cities","minZoom":0,"maxZoom":0}})).unwrap()["download"]
                .as_u64()
                .unwrap();
        s.run("connection.logout", &json!({"id":login})).unwrap();
        s.registry.commands.push(C::new("test.replaceFileThenFail", "Failed replacement export", "Test", |s, _| {
            s.take_gp_files();
            s.run("gp.run", &json!({"tool":"vectorToPmtiles","params":{"input":"Cities","minZoom":0,"maxZoom":0}}))?;
            Err("fail after replacing a refused file".into())
        }));
        assert!(s.run("test.replaceFileThenFail", &Value::Null).is_err());
        assert!(s.take_gp_files().is_empty(), "the failed handler's replacement file cannot reach the UI");
        assert!(s.file_outputs.is_empty());
        assert!(s.acknowledge_gp_file(old, None).is_err(), "the old refused file must not be restored either");
        assert!(s.project.gp_history.is_empty());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn native_export_preserves_the_saved_project_file() {
        let root = std::env::temp_dir().join(format!("rustgis-project-output-{}-{}", std::process::id(), now_ms()));
        std::fs::create_dir_all(root.join("nested")).unwrap();
        let project = root.join("Map.rgis");
        let mut s = Session::new(crate::Project::default());
        let mut points = Dataset::new("Points", rustgis_data::GeometryType::Point, Vec::new());
        points.push_next(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(20.0, 30.0))), Vec::new());
        s.map_mut().add_dataset(points);
        s.run("project.saveAs", &json!({"path": project})).unwrap();
        let original = std::fs::read(&project).unwrap();
        let destinations = vec![project.clone(), root.join("nested").join("..").join("Map.rgis")];
        #[cfg(unix)]
        let destinations = {
            let mut destinations = destinations;
            let alias = root.join("alias.rgis");
            std::os::unix::fs::symlink(&project, &alias).unwrap();
            destinations.push(alias);
            destinations
        };
        for destination in destinations {
            let result = s.run(
                "gp.run",
                &json!({"tool": "vectorToPmtiles", "params": {
                    "input": "Points", "minZoom": 0, "maxZoom": 0, "output": destination
                }}),
            );
            assert!(result.is_err(), "export must refuse the saved project: {result:?}");
            assert!(result.unwrap_err().contains("open project's file"));
            assert_eq!(std::fs::read(&project).unwrap(), original);
            assert_eq!(s.path.as_deref(), Some(project.as_path()));
            assert!(s.project.gp_history.last().is_some_and(|record| !record.ok));
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn native_export_preserves_the_opened_project_package() {
        let root = std::env::temp_dir().join(format!("rustgis-package-output-{}-{}", std::process::id(), now_ms()));
        std::fs::create_dir_all(root.join("nested")).unwrap();
        let package = root.join("Map.rgispkg");
        let mut s = Session::new(crate::Project::default());
        let mut points = Dataset::new("Points", rustgis_data::GeometryType::Point, Vec::new());
        points.push_next(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(20.0, 30.0))), Vec::new());
        s.map_mut().add_dataset(points.clone());
        s.run("project.package", &json!({"path": package})).unwrap();
        let original = std::fs::read(&package).unwrap();
        s.run("project.open", &json!({"path": package})).unwrap();
        assert!(s.path.is_none(), "opening a package must still require Save As");
        assert!(s.run("project.save", &Value::Null).is_err());
        let destinations = vec![package.clone(), root.join("nested").join("..").join("Map.rgispkg")];
        #[cfg(unix)]
        let destinations = {
            let mut destinations = destinations;
            let alias = root.join("alias.rgispkg");
            std::os::unix::fs::symlink(&package, &alias).unwrap();
            destinations.push(alias);
            destinations
        };
        let export = |s: &mut Session, destination: &std::path::Path| {
            s.run(
                "gp.run",
                &json!({"tool": "vectorToPmtiles", "params": {
                    "input": "Points", "minZoom": 0, "maxZoom": 0, "output": destination
                }}),
            )
        };
        for destination in destinations {
            let result = export(&mut s, &destination);
            assert!(result.is_err(), "export must refuse the opened package: {result:?}");
            assert!(result.unwrap_err().contains("open project's file"));
            assert_eq!(std::fs::read(&package).unwrap(), original);
            assert!(s.project.gp_history.last().is_some_and(|record| !record.ok));
        }
        let failed = s.guarded("Failed project replacement", true, |s| {
            s.run("project.new", &json!({}))?;
            Err("later step failed".into())
        });
        assert!(failed.is_err());
        assert!(export(&mut s, &package).is_err(), "rollback must restore package protection");
        assert_eq!(std::fs::read(&package).unwrap(), original);
        assert!(s.path.is_none());
        let saved = root.join("Saved.rgis");
        s.run("project.saveAs", &json!({"path": saved})).unwrap();
        assert_eq!(s.path.as_deref(), Some(saved.as_path()));
        assert!(export(&mut s, &package).is_err(), "Save As must not forget the package origin");
        assert_eq!(std::fs::read(&package).unwrap(), original);
        s.run("project.new", &json!({})).unwrap();
        s.map_mut().add_dataset(points);
        export(&mut s, &package).unwrap();
        assert!(std::fs::read(&package).unwrap().starts_with(b"PMTiles\x03"), "the previous package is no longer open");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn points_session() -> Session {
        let mut s = Session::new(crate::Project::default());
        let mut points = Dataset::new("Points", rustgis_data::GeometryType::Point, Vec::new());
        points.push_next(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(20.0, 30.0))), Vec::new());
        s.map_mut().add_dataset(points);
        s
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn native_project_origins_survive_cwd_changes() {
        if std::env::var_os("RUSTGIS_TEST_PROJECT_ORIGIN_CWD").is_none() {
            let root = std::env::temp_dir().join(format!("rustgis-origin-cwd-{}-{}", std::process::id(), now_ms()));
            std::fs::create_dir_all(root.join("elsewhere")).unwrap();
            let mut s = points_session();
            s.run("project.saveAs", &json!({"path": root.join("Opened.rgis")})).unwrap();
            s.run("project.package", &json!({"path": root.join("Pack.rgispkg")})).unwrap();
            // cwd is process-wide: never change it in the parallel suite's parent process.
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "cmd::gp::file_tests::native_project_origins_survive_cwd_changes", "--nocapture"])
                .env("RUSTGIS_TEST_PROJECT_ORIGIN_CWD", "1")
                .current_dir(&root)
                .output()
                .unwrap();
            std::fs::remove_dir_all(root).unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(output.status.success(), "{stdout}\n{}", String::from_utf8_lossy(&output.stderr));
            assert!(stdout.contains("1 passed; 0 failed"), "the isolated child must exercise the guard: {stdout}");
            return;
        }
        let root = std::env::current_dir().unwrap();
        for (mode, name) in [("package", "Pack.rgispkg"), ("project", "Opened.rgis"), ("save", "Saved.rgis")] {
            std::env::set_current_dir(&root).unwrap();
            let mut s = Session::new(crate::Project::default());
            let input = if mode == "save" { "Opened.rgis" } else { name };
            s.run("project.open", &json!({"path": input})).unwrap();
            if mode == "save" {
                s.run("project.saveAs", &json!({"path": name})).unwrap();
            }
            if mode == "package" {
                assert!(s.path.is_none(), "the anchored package is still not a save destination");
            }
            let destination = root.join(name);
            let original = std::fs::read(&destination).unwrap();
            std::env::set_current_dir(root.join("elsewhere")).unwrap();
            let result = s.run(
                "gp.run",
                &json!({"tool": "vectorToPmtiles", "params": {
                    "input": "Points", "minZoom": 0, "maxZoom": 0, "output": destination
                }}),
            );
            assert!(result.is_err(), "{mode}: cwd changes must not allow overwriting the origin: {result:?}");
            assert!(result.unwrap_err().contains("open project's file"));
            assert_eq!(std::fs::read(&destination).unwrap(), original);
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn native_project_origins_follow_undo_redo() {
        let root = std::env::temp_dir().join(format!("rustgis-origin-undo-{}-{}", std::process::id(), now_ms()));
        std::fs::create_dir_all(&root).unwrap();
        for package in [true, false] {
            let mut s = points_session();
            let source = root.join(if package { "Pack.rgispkg" } else { "Saved.rgis" });
            if package {
                s.run("project.package", &json!({"path": source})).unwrap();
                s.run("project.open", &json!({"path": source})).unwrap();
            } else {
                s.run("project.saveAs", &json!({"path": source})).unwrap();
            }
            let original = std::fs::read(&source).unwrap();
            let points = s.map().layer_by_name("Points").unwrap().dataset.clone();
            s.guarded("Replace project", true, |s| s.run("project.new", &json!({"name": "Other"}))).unwrap();
            assert!(s.undo());
            let result = s.run(
                "gp.run",
                &json!({"tool": "vectorToPmtiles", "params": {
                    "input": "Points", "minZoom": 0, "maxZoom": 0, "output": source
                }}),
            );
            assert!(result.is_err(), "undo must restore the project's file protection: {result:?}");
            assert!(result.unwrap_err().contains("open project's file"));
            assert_eq!(std::fs::read(&source).unwrap(), original);
            assert!(s.redo());
            assert!(s.map().layer_by_name("Points").is_none());
            s.run("script.run", &json!({"script": "edit.undo {}"})).unwrap();
            assert!(s.map().layer_by_name("Points").is_some());
            assert!(s.undo(), "undoing a script that used undo must restore its original file origins");
            assert!(s.map().layer_by_name("Points").is_none());
            s.map_mut().add_dataset(points);
            s.run(
                "gp.run",
                &json!({"tool": "vectorToPmtiles", "params": {
                    "input": "Points", "minZoom": 0, "maxZoom": 0, "output": source
                }}),
            )
            .unwrap();
            assert!(std::fs::read(&source).unwrap().starts_with(b"PMTiles\x03"), "redo must not retain the previous project's guard");
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn native_project_origins_survive_failed_nested_undo() {
        let root = std::env::temp_dir().join(format!("rustgis-origin-rollback-{}-{}", std::process::id(), now_ms()));
        std::fs::create_dir_all(&root).unwrap();
        let mut s = points_session();
        let first = root.join("First.rgispkg");
        let second = root.join("Second.rgispkg");
        for source in [&first, &second] {
            s.run("project.package", &json!({"path": source})).unwrap();
        }
        let original = std::fs::read(&second).unwrap();
        s.run("project.open", &json!({"path": first})).unwrap();
        let open_second = format!("project.open {}", json!({"path": second}));
        s.run("script.run", &json!({"script": open_second})).unwrap();
        assert!(s.run("script.run", &json!({"script": "edit.undo {}\nmissing.command {}"})).is_err());
        let result = s.run(
            "gp.run",
            &json!({"tool": "vectorToPmtiles", "params": {
                "input": "Points", "minZoom": 0, "maxZoom": 0, "output": second
            }}),
        );
        assert!(result.is_err(), "a failed script must restore the active package origin: {result:?}");
        assert!(result.unwrap_err().contains("open project's file"));
        assert_eq!(std::fs::read(&second).unwrap(), original);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn native_project_origins_restore_unsaved_after_replacement_saved_later() {
        let root = std::env::temp_dir().join(format!("rustgis-origin-later-save-{}-{}", std::process::id(), now_ms()));
        std::fs::create_dir_all(&root).unwrap();
        for nested in [false, true] {
            let mut s = points_session();
            s.project.name = "A".into();
            s.run("script.run", &json!({"script": "project.new {\"name\":\"B\"}"})).unwrap();
            if nested {
                s.run("script.run", &json!({"script": "edit.undo {}"})).unwrap();
            }
            let saved = root.join(if nested { "A.rgis" } else { "B.rgis" });
            s.run("project.saveAs", &json!({"path": saved})).unwrap();
            let original = std::fs::read(&saved).unwrap();
            assert!(s.undo());
            assert_eq!(s.project.name, if nested { "B" } else { "A" });
            assert!(s.run("project.save", &Value::Null).is_err(), "the restored unsaved project must not save over the later destination");
            assert_eq!(std::fs::read(&saved).unwrap(), original);
            assert!(s.redo());
            assert_eq!(s.path.as_deref(), Some(saved.as_path()));
            s.run("project.save", &Value::Null).unwrap();
            assert_eq!(crate::Project::load(&saved).unwrap().name, if nested { "A" } else { "B" });
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn native_project_origin_keeps_save_as_after_nonreplacement_undo() {
        let root = std::env::temp_dir().join(format!("rustgis-origin-save-as-{}-{}", std::process::id(), now_ms()));
        std::fs::create_dir_all(&root).unwrap();
        for round_trip in [false, true] {
            let mut s = points_session();
            if round_trip {
                let points = s.map().layer_by_name("Points").unwrap().dataset.clone();
                s.run("script.run", &json!({"script": "project.new {}"})).unwrap();
                s.map_mut().add_dataset(points);
                s.run("script.run", &json!({"script": "edit.undo {}\nedit.redo {}"})).unwrap();
            } else {
                s.run("map.rename", &json!({"name": "Edited map"})).unwrap();
            }
            let saved = root.join(if round_trip { "Roundtrip.rgis" } else { "Edited.rgis" });
            s.run("project.saveAs", &json!({"path": saved})).unwrap();
            let original = std::fs::read(&saved).unwrap();
            assert!(s.undo());
            assert_eq!(s.path.as_deref(), Some(saved.as_path()), "undoing a nonreplacement must not undo a later Save As");
            let result = s.run(
                "gp.run",
                &json!({"tool": "vectorToPmtiles", "params": {
                    "input": "Points", "minZoom": 0, "maxZoom": 0, "output": saved
                }}),
            );
            assert!(result.is_err(), "the Save As destination must remain protected: {result:?}");
            assert_eq!(std::fs::read(&saved).unwrap(), original);
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn native_project_origins_keep_earliest_files_when_steps_merge() {
        let root = std::env::temp_dir().join(format!("rustgis-origin-merge-{}-{}", std::process::id(), now_ms()));
        std::fs::create_dir_all(&root).unwrap();
        let mut s = points_session();
        let first = root.join("A.rgis");
        let second = root.join("B.rgis");
        let third = root.join("C.rgis");
        s.run("project.saveAs", &json!({"path": first})).unwrap();
        s.merge_undo("file-edits");
        s.run("map.rename", &json!({"name": "Edited map"})).unwrap();
        for destination in [&second, &third] {
            s.merge_undo("file-edits");
            let script = format!("project.saveAs {}", json!({"path": destination}));
            s.run("script.run", &json!({"script": script})).unwrap();
        }
        let second_bytes = std::fs::read(&second).unwrap();
        let third_bytes = std::fs::read(&third).unwrap();
        assert!(s.undo());
        assert_eq!(s.path.as_deref(), Some(first.as_path()), "merged origin changes must retain the earliest destination");
        s.run("project.save", &Value::Null).unwrap();
        assert_eq!(std::fs::read(&second).unwrap(), second_bytes);
        assert_eq!(std::fs::read(&third).unwrap(), third_bytes);
        assert!(s.redo());
        assert_eq!(s.path.as_deref(), Some(third.as_path()), "redo must restore the final destination");
        s.run("project.save", &Value::Null).unwrap();
        assert_eq!(crate::Project::load(&third).unwrap().name, "C");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn native_export_preserves_standalone_table_sources() {
        let root = std::env::temp_dir().join(format!("rustgis-table-output-{}-{}", std::process::id(), now_ms()));
        std::fs::create_dir_all(root.join("nested")).unwrap();
        let source = root.join("Counts.csv");
        let bytes = b"name,value\nalpha,7\n";
        std::fs::write(&source, bytes).unwrap();
        let mut s = Session::new(crate::Project::default());
        let mut points = Dataset::new("Points", rustgis_data::GeometryType::Point, Vec::new());
        points.push_next(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(20.0, 30.0))), Vec::new());
        s.map_mut().add_dataset(points);
        s.run("layer.addData", &json!({"path": source})).unwrap();
        let table = s.project.tables.first().unwrap();
        assert_eq!(table.dataset.name, "Counts");
        assert_eq!(table.dataset.source.as_deref(), source.to_str());
        for destination in [&source, &root.join("nested").join("..").join("Counts.csv")] {
            let result = s.run(
                "gp.run",
                &json!({"tool": "vectorToPmtiles", "params": {
                    "input": "Points", "minZoom": 0, "maxZoom": 0, "output": destination
                }}),
            );
            assert!(result.is_err(), "export must refuse a loaded table source: {result:?}");
            assert!(result.unwrap_err().contains("source of table 'Counts'"));
            assert_eq!(std::fs::read(&source).unwrap(), bytes);
            assert!(s.project.gp_history.last().is_some_and(|record| !record.ok));
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn native_export_preserves_loaded_workbooks() {
        let root = std::env::temp_dir().join(format!("rustgis-workbook-output-{}-{}", std::process::id(), now_ms()));
        std::fs::create_dir_all(root.join("nested")).unwrap();
        let book = root.join("Counts.xlsx");
        let bytes = rustgis_data::sheets::xlsx(&[("Counts", &[&["name", "value"], &["alpha", "7"]])]);
        std::fs::write(&book, &bytes).unwrap();
        let mut s = points_session();
        s.run("layer.addData", &json!({"path": book})).unwrap();
        assert_eq!(s.project.tables.first().map(|t| t.dataset.source.as_deref()), Some(book.to_str()));
        for destination in [&book, &root.join("nested").join("..").join("Counts.xlsx")] {
            let result = s.run(
                "gp.run",
                &json!({"tool": "vectorToPmtiles", "params": {
                    "input": "Points", "minZoom": 0, "maxZoom": 0, "output": destination
                }}),
            );
            assert!(result.is_err(), "export must refuse a loaded workbook: {result:?}");
            assert!(result.unwrap_err().contains("source of table"));
            assert_eq!(std::fs::read(&book).unwrap(), bytes);
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn native_export_preserves_loaded_source_directories() {
        let root = std::env::temp_dir().join(format!("rustgis-directory-output-{}-{}", std::process::id(), now_ms()));
        let source = root.join("Store.gdb");
        std::fs::create_dir_all(source.join("nested")).unwrap();
        let catalog = source.join("a00000001.gdbtable");
        let rows = source.join("nested").join("rows.bin");
        std::fs::write(&catalog, b"source catalog").unwrap();
        std::fs::write(&rows, b"source rows").unwrap();
        let mut s = points_session();
        let mut table = Dataset::new("Counts", rustgis_data::GeometryType::None, Vec::new());
        table.source = Some(source.display().to_string());
        s.project.add_table(table);
        let destinations = vec![catalog.clone(), source.join("nested").join("..").join("a00000001.gdbtable"), rows.clone()];
        #[cfg(unix)]
        let destinations = {
            let mut destinations = destinations;
            let alias = root.join("database-link");
            std::os::unix::fs::symlink(&source, &alias).unwrap();
            destinations.push(alias.join("a00000001.gdbtable"));
            let file_alias = root.join("catalog-link.pmtiles");
            std::os::unix::fs::symlink(&catalog, &file_alias).unwrap();
            destinations.push(file_alias);
            destinations
        };
        for destination in destinations {
            let result = s.run(
                "gp.run",
                &json!({"tool": "vectorToPmtiles", "params": {
                    "input": "Points", "minZoom": 0, "maxZoom": 0, "output": destination
                }}),
            );
            assert!(result.is_err(), "export must refuse a file in a loaded source directory: {result:?}");
            assert!(result.unwrap_err().contains("source of table 'Counts'"));
            assert_eq!(std::fs::read(&catalog).unwrap(), b"source catalog");
            assert_eq!(std::fs::read(&rows).unwrap(), b"source rows");
        }
        for created in [source.join("new.pmtiles"), source.join("nested").join("new.pmtiles")] {
            let result = s.run(
                "gp.run",
                &json!({"tool": "vectorToPmtiles", "params": {
                    "input": "Points", "minZoom": 0, "maxZoom": 0, "output": created
                }}),
            );
            assert!(result.is_err(), "export must refuse a new file in a loaded source directory: {result:?}");
            assert!(!created.exists(), "nothing may be written into the source directory");
        }
        let sibling = root.join("Store.gdb.pmtiles");
        std::fs::write(&sibling, b"old output").unwrap();
        s.run(
            "gp.run",
            &json!({"tool": "vectorToPmtiles", "params": {
                "input": "Points", "minZoom": 0, "maxZoom": 0, "output": sibling
            }}),
        )
        .unwrap();
        assert!(std::fs::read(&sibling).unwrap().starts_with(b"PMTiles\x03"), "a shared name prefix is not directory membership");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn native_export_preserves_loaded_sources_and_path_aliases() {
        let root = std::env::temp_dir().join(format!("rustgis-source-output-{}-{}", std::process::id(), now_ms()));
        std::fs::create_dir_all(root.join("nested")).unwrap();
        let source = root.join("sites.geojson");
        let bytes = br#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"name":"Site"},"geometry":{"type":"Point","coordinates":[20,30]}}]}"#;
        std::fs::write(&source, bytes).unwrap();
        let destinations = vec![source.clone(), root.join("nested").join("..").join("sites.geojson")];
        #[cfg(unix)]
        let destinations = {
            let mut destinations = destinations;
            let alias = root.join("alias.geojson");
            std::os::unix::fs::symlink(&source, &alias).unwrap();
            destinations.push(alias);
            destinations
        };
        for stream in [false, true] {
            let mut s = Session::new(crate::Project::default());
            s.run("layer.addData", &json!({"path": source, "name": "Sites", "stream": stream})).unwrap();
            for destination in &destinations {
                let error = s
                    .run(
                        "gp.run",
                        &json!({"tool": "vectorToPmtiles", "params": {
                            "input": "Sites", "minZoom": 0, "maxZoom": 0, "output": destination
                        }}),
                    )
                    .unwrap_err();
                assert!(error.contains("source of layer 'Sites'"), "{error}");
                assert_eq!(std::fs::read(&source).unwrap(), bytes, "source must survive a refused export");
                assert!(s.project.gp_history.last().is_some_and(|record| !record.ok));
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn source_paths_name_zip_archives_and_shapefile_companions() {
        let root = std::env::temp_dir().join(format!("rustgis-source-names-{}-{}", std::process::id(), now_ms()));
        std::fs::create_dir_all(&root).unwrap();
        let archive = root.join("roads.zip");
        let companion = root.join("roads.DBF");
        std::fs::write(&archive, b"zip").unwrap();
        std::fs::write(&companion, b"dbf").unwrap();
        let archive_file = archive.canonicalize().unwrap();
        let companion_file = companion.canonicalize().unwrap();
        assert!(names_file(&archive.join("roads.shp").display().to_string(), &archive_file));
        assert!(names_file(&root.join("roads.shp").display().to_string(), &companion_file));
        assert!(!names_file(&root.join("roads.dbf").display().to_string(), &archive_file));
        #[cfg(unix)]
        {
            let target = root.join("crs.txt");
            std::fs::write(&target, b"crs").unwrap();
            std::os::unix::fs::symlink(&target, root.join("roads.PrJ")).unwrap();
            assert!(names_file(&root.join("roads.shp").display().to_string(), &target.canonicalize().unwrap()));
        }
        // All reader spellings are protected, including standalone table declarations.
        for extension in ["shp", "dbf"] {
            let source = root.join(format!("roads.{extension}"));
            std::fs::write(&source, b"source").unwrap();
            for ext in rustgis_data::io::CPG_SPELLINGS {
                let declaration = source.with_extension(ext);
                std::fs::write(&declaration, b"1252").unwrap();
                assert!(names_file(&source.to_string_lossy(), &declaration.canonicalize().unwrap()), "{extension}: {ext}");
            }
        }
        // Attribute-table spelling follows the same list as the Shapefile reader too.
        for ext in rustgis_data::io::DBF_SPELLINGS {
            let table = root.join(format!("roads.{ext}"));
            std::fs::write(&table, b"dbf").unwrap();
            assert!(names_file(&root.join("roads.shp").to_string_lossy(), &table.canonicalize().unwrap()), "{ext}");
        }
        // So does a `.shx` and `.prj` in a mixed case, which the reader takes too.
        for name in ["roads.Prj", "roads.sHx"] {
            let part = root.join(name);
            std::fs::write(&part, b"part").unwrap();
            assert!(names_file(&root.join("roads.shp").to_string_lossy(), &part.canonicalize().unwrap()), "{name}");
            std::fs::remove_file(&part).unwrap();
        }
        let other = root.join("rivers.Prj");
        std::fs::write(&other, b"part").unwrap();
        assert!(!names_file(&root.join("roads.shp").to_string_lossy(), &other.canonicalize().unwrap()));
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Two files to write whose names differ only in case are refused, as a volume that ignores
    /// case (macOS, Windows) makes them one new file; a hard link to a file the run reads is that
    /// file (#4368).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn files_to_write_named_in_two_cases_or_linked_to_a_read_are_refused() {
        let root = std::env::temp_dir().join(format!("rustgis-save-names-{}-{}", std::process::id(), now_ms()));
        std::fs::create_dir_all(&root).unwrap();
        let s = Session::new(crate::Project::default());
        let (upper, lower, other) = (root.join("Out.gpkg"), root.join("out.gpkg"), root.join("report.csv"));
        let error = refuse_bad_saves(&s, [upper.as_path(), lower.as_path()].into_iter(), &[]).unwrap_err();
        assert!(error.contains("differ only in letter case"), "{error}");
        assert!(refuse_bad_saves(&s, [upper.as_path(), other.as_path()].into_iter(), &[]).is_ok());
        // Every case of a letter, the Greek final sigma too.
        let (sigma, final_sigma) = (root.join("Σ.gpkg"), root.join("ς.gpkg"));
        let error = refuse_bad_saves(&s, [sigma.as_path(), final_sigma.as_path()].into_iter(), &[]).unwrap_err();
        assert!(error.contains("differ only in letter case"), "{error}");
        let (capital_sharp, sharp) = (root.join("ẞ.gpkg"), root.join("ß.gpkg"));
        let error = refuse_bad_saves(&s, [capital_sharp.as_path(), sharp.as_path()].into_iter(), &[]).unwrap_err();
        assert!(error.contains("differ only in letter case"), "{error}");
        // A letter whose case is two letters isn't them: `ﬁ` is not `fi`, nor `ß` `ss`.
        for (a, b) in [("ﬁle.gpkg", "file.gpkg"), ("ß.gpkg", "ss.gpkg")] {
            let (a, b) = (root.join(a), root.join(b));
            assert!(refuse_bad_saves(&s, [a.as_path(), b.as_path()].into_iter(), &[]).is_ok(), "{a:?} {b:?}");
        }
        // Names that aren't Unicode are told apart by their bytes.
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let (a, b) = (root.join(std::ffi::OsStr::from_bytes(b"\x80.gpkg")), root.join(std::ffi::OsStr::from_bytes(b"\x81.gpkg")));
            assert!(refuse_bad_saves(&s, [a.as_path(), b.as_path()].into_iter(), &[]).is_ok());
        }
        // In a folder whose name isn't Unicode, the names in it are still compared by case (APFS
        // refuses such a folder).
        #[cfg(all(unix, not(target_vendor = "apple")))]
        {
            use std::os::unix::ffi::OsStrExt;
            let folder = root.join(std::ffi::OsStr::from_bytes(b"\x80"));
            std::fs::create_dir_all(&folder).unwrap();
            let (upper, lower) = (folder.join("Out.gpkg"), folder.join("out.gpkg"));
            let error = refuse_bad_saves(&s, [upper.as_path(), lower.as_path()].into_iter(), &[]).unwrap_err();
            assert!(error.contains("differ only in letter case"), "{error}");
        }
        #[cfg(unix)]
        {
            let read = root.join("input.csv");
            std::fs::write(&read, "a\n1\n").unwrap();
            let link = root.join("linked.csv");
            std::fs::hard_link(&read, &link).unwrap();
            let error = refuse_bad_saves(&s, [link.as_path()].into_iter(), &[read.as_path()]).unwrap_err();
            assert!(error.contains("a file the run reads"), "{error}");
            assert!(refuse_bad_saves(&s, [other.as_path()].into_iter(), &[read.as_path()]).is_ok());
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    /// A tool's raster output whose GeoTIFF gives its band a scale (a GeoLibre program's, a
    /// plugin's) is added in physical units, as a file is, and its project then requires
    /// `raster-scaled` and opens again in them; one without a scale is added as it is and requires
    /// nothing more (#3882).
    #[test]
    fn a_tool_raster_output_is_in_physical_units() {
        use rustgis_data::raster::cog::{Example, example_with};
        let land = |scaled: bool| {
            let mut s = Session::new(crate::Project::default());
            s.registry.commands.push(C::new("test.applyRaster", "Raster tool", "Test", |s, p| {
                let scaled = p["scaled"].as_bool().unwrap_or(false);
                let bytes = example_with(&Example { size: 16, tile: 16, no_overviews: true, scaled, ..Example::default() });
                apply(
                    s,
                    Ran { name: "Raster tool".into(), id: "rasterTool".into(), command: None, started: 1000, credits: Vec::new() },
                    p.clone(),
                    Ok(rustgis_analysis::ToolResult {
                        findings: None,
                        losses: Vec::new(),
                        output: Output::Layers(vec![rustgis_analysis::OutputLayer::Raster {
                            name: "aeti".into(),
                            file_name: "aeti.tif".into(),
                            bytes,
                        }]),
                        messages: Vec::new(),
                    }),
                    3,
                )
            }));
            let mark = s.notice_mark();
            s.run("test.applyRaster", &json!({"scaled": scaled})).unwrap();
            let r = s.map().layer_by_name("aeti").and_then(|l| l.raster.clone()).unwrap();
            let not_applied = s.notices_since(mark).iter().any(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedScale));
            let requires =
                serde_json::to_value(&s.project).unwrap()["requires"].as_array().is_some_and(|r| r.contains(&json!("raster-scaled")));
            // Opened again, it reads its copy in the same units.
            let mut again = Session::new(crate::Project::default());
            again.run("project.openText", &json!({"text": serde_json::to_string(&s.project).unwrap()})).unwrap();
            let reopened = again
                .map()
                .layer_by_name("aeti")
                .and_then(|l| l.raster.clone())
                .and_then(|r| r.preview_ok("checking the written raster").cloned())
                .unwrap();
            assert_eq!(reopened.data_type, r.preview_ok("test fixture").unwrap().data_type);
            (r.preview_ok("checking the written raster").unwrap().data_type.clone(), not_applied, requires)
        };
        assert_eq!(land(true), ("Float32".to_string(), false, true));
        assert_eq!(land(false), ("UInt8".to_string(), false, false));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn native_file_exports_are_atomic_and_never_map_layers() {
        let mut s = Session::new(crate::Project::default());
        let root = std::env::temp_dir().join(format!("rustgis-gp-file-{}-{}", std::process::id(), now_ms()));
        std::fs::create_dir(&root).unwrap();
        let destination = root.join("cities.pmtiles");
        std::fs::write(&destination, b"previous").unwrap();
        s.registry.commands.push(C::new("test.applyFile", "File export", "Test", |s, p| {
            apply(
                s,
                Ran { name: "File export".into(), id: "vectorToPmtiles".into(), command: None, started: 1000, credits: Vec::new() },
                p.clone(),
                Ok(rustgis_analysis::ToolResult {
                    findings: None,
                    losses: Vec::new(),
                    output: Output::File { file_name: "cities.pmtiles".into(), bytes: b"archive".to_vec() },
                    messages: vec!["Exported data".into()],
                }),
                3,
            )
        }));
        let params = json!({"output": destination.display().to_string()});
        let out = s.run("test.applyFile", &params).unwrap();
        assert_eq!(out["bytes"], 7);
        assert_eq!(std::fs::read(&destination).unwrap(), b"archive");
        assert!(s.map().layers.is_empty());
        assert!(s.project.gp_history[0].ok);
        assert!(s.project.gp_history[0].outputs.is_empty());
        let occupied = root.join("occupied");
        std::fs::create_dir(&occupied).unwrap();
        std::fs::write(occupied.join("keep"), b"unchanged").unwrap();
        let params = json!({"output": occupied.display().to_string()});
        assert!(s.guarded("File export", true, |s| s.run("test.applyFile", &params)).is_err());
        assert_eq!(std::fs::read(occupied.join("keep")).unwrap(), b"unchanged");
        assert_eq!(s.project.gp_history.len(), 2, "a failed save must be recorded");
        let failed = &s.project.gp_history[1];
        assert!(!failed.ok);
        assert_eq!(failed.id, "vectorToPmtiles");
        assert_eq!(failed.params["output"], occupied.display().to_string());
        assert_eq!(failed.at, 1);
        assert_eq!(failed.millis, 3);
        assert!(failed.outputs.is_empty());
        assert_eq!(failed.messages.first().map(String::as_str), Some("Exported data"));
        assert!(failed.messages.last().is_some_and(|m| m.contains(occupied.to_string_lossy().as_ref())));
        let previous = s.project.gp_history[0].clone();
        s.project.gp_history.resize(500, previous);
        let params = json!({"output": occupied.display().to_string()});
        assert!(
            s.guarded("Failed export task", true, |s| { s.guarded("File export", true, |s| s.run("test.applyFile", &params)) }).is_err()
        );
        assert_eq!(s.project.gp_history.len(), 500);
        assert!(s.project.gp_history.last().is_some_and(|record| !record.ok));
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 2, "no partial staging file");
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(test)]
mod file_permission_tests {
    use super::*;

    #[test]
    fn file_tools_are_file_access_even_without_an_output_path() {
        let s = Session::new(crate::Project::default());
        let tool = rustgis_analysis::resolve_published("vectorToPmtiles").expect("registered file export tool").spec();
        assert!(writes_files(tool));
        assert!(!reads_files(tool), "output files are not input paths");
        for output in [None, Some("archive"), Some("cities.pmtiles")] {
            let mut params = json!({"input": "Cities", "minZoom": 0, "maxZoom": 0});
            if let Some(output) = output {
                params["output"] = json!(output);
            }
            let p = json!({"tool": "vectorToPmtiles", "params": params});
            assert!(crate::cmd::items::touches_files(&s, "gp.run", &p));
            let reaches = s.registry.get("gp.run").and_then(|spec| crate::cmd::plugins::reaches(spec, &p));
            assert!(matches!(reaches, Some(crate::cmd::plugins::Reach::Files)));
        }
        let node = crate::project::ModelNode {
            kind: crate::project::ModelNodeKind::Tool,
            tool: Some("vectorToPmtiles".into()),
            ..Default::default()
        };
        assert!(crate::model::output_ports(&node).is_empty(), "files must not be wired as layers");
    }

    #[test]
    fn batch_reaches_files_and_is_reserved_to_the_user() {
        let s = Session::new(crate::Project::default());
        let spec = s.registry.get("gp.batch").copied().expect("gp.batch is registered");
        // Every batch, a wildcard over the map's layers included: its items aren't reviewed one by one.
        for p in [
            json!({"tool": "convexHull", "folder": "data_dir"}),
            json!({"tool": "convexHull", "inputs": ["cities.gpkg"]}),
            json!({"tool": "convexHull", "inputs": ["Cities", "Parks"]}),
            json!({"tool": "convexHull", "inputs": "*"}),
        ] {
            assert!(crate::cmd::items::touches_files(&s, "gp.batch", &p), "{p}");
            assert!(matches!(crate::cmd::plugins::reaches(&spec, &p), Some(crate::cmd::plugins::Reach::Files)), "{p}");
        }
        assert!(crate::cmd::plugins::user_only("gp.batch"));
        // A plain gp.run of a built-in tool on project layers still stays in the project.
        assert!(!crate::cmd::items::touches_files(&s, "gp.run", &json!({"tool": "buffer", "params": {"input": "Cities", "distance": 1}})));
    }
}

#[cfg(test)]
mod batch_tests {
    use super::*;

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn tool_inputs_check_the_installed_guard_at_open() {
        use rustgis_data::open_guard::{Guard, with_guard};
        let s = test_session();
        let inputs = map_inputs(&s, None, &json!({}), Tiled::File).unwrap();
        let path = std::env::current_exe().unwrap().canonicalize().unwrap();
        let guard = Guard::new(vec![path.parent().unwrap().to_owned()], std::slice::from_ref(&path), "use another file");
        let open = || inputs.open_input(path.to_str().unwrap(), "Input");
        assert!(with_guard(Some(guard), open).is_err_and(|e| e.contains("use another file")));
        assert!(open().is_ok());
    }

    fn test_session() -> Session {
        let mut s = Session::new(crate::Project::default());
        let mut cities = Dataset::new("Cities", rustgis_data::GeometryType::Point, Vec::new());
        cities.push_next(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(10.0, 20.0))), Vec::new());
        s.map_mut().add_layer(rustgis_map::Layer::new(0, cities));

        let mut parks = Dataset::new("Parks", rustgis_data::GeometryType::Point, Vec::new());
        parks.push_next(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(15.0, 25.0))), Vec::new());
        s.map_mut().add_layer(rustgis_map::Layer::new(1, parks));
        s
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn stale_direct_input_cancel_is_not_a_user_cancellation() {
        let mut errors = Vec::new();
        for look in [1, 2] {
            let mut s = test_session();
            s.run("gp.env", &json!({"extent":[0, 0, 30, 30]})).unwrap();
            let before = serde_json::to_value(&s.map().layers).unwrap();
            let depth = s.undo_depth();
            let control = rustgis_analysis::control::Control::cancelled_at_look(look);
            let request = control.clone();
            let error = rustgis_data::source::remote::with_still(std::sync::Arc::new(move || request.looked() < look), || {
                run_tool_with(&mut s, "buffer", &json!({"input":"Cities", "distance":1}), &control)
            })
            .unwrap_err();
            assert!(control.is_cancelled());
            assert_eq!(serde_json::to_value(&s.map().layers).unwrap(), before);
            assert_eq!(s.undo_depth(), depth);
            errors.push((look, error));
        }
        for (look, error) in errors {
            assert_ne!(ErrorCode::from_message(&error), Some(ErrorCode::OperationCancelled), "check {look}: {error}");
        }
    }

    #[test]
    fn batch_run_over_multiple_layers() {
        let mut s = test_session();
        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "buffer",
                    "inputs": ["Cities", "Parks"],
                    "output_pattern": "{input}_buf",
                    "params": {"distance": 50, "units": "Kilometers"}
                }),
            )
            .unwrap();

        assert_eq!(res["total"], 2);
        assert_eq!(res["succeeded"], 2);
        assert_eq!(res["failed"], 0);
        let outputs = res["outputs"].as_array().unwrap();
        assert_eq!(outputs.len(), 2);
        assert_eq!(outputs[0], "Cities_buf");
        assert_eq!(outputs[1], "Parks_buf");

        assert!(s.map().layer_by_name("Cities_buf").is_some());
        assert!(s.map().layer_by_name("Parks_buf").is_some());
    }

    #[test]
    fn batch_run_wildcard_all_layers() {
        let mut s = test_session();
        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "convexHull",
                    "inputs": "*",
                    "output_pattern": "{input}_hull"
                }),
            )
            .unwrap();

        assert_eq!(res["total"], 2);
        assert_eq!(res["succeeded"], 2);
        assert_eq!(res["failed"], 0);
        assert!(s.map().layer_by_name("Cities_hull").is_some());
        assert!(s.map().layer_by_name("Parks_hull").is_some());
    }

    #[test]
    fn batch_run_fault_tolerance() {
        let mut s = test_session();
        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "buffer",
                    "inputs": ["Cities", "MissingLayer", "Parks"],
                    "params": {"distance": 20}
                }),
            )
            .unwrap();

        assert_eq!(res["total"], 3);
        assert_eq!(res["succeeded"], 2);
        assert_eq!(res["failed"], 1);
        let errs = res["errors"].as_array().unwrap();
        assert_eq!(errs.len(), 1);
        assert_eq!(errs[0]["input"], "MissingLayer");

        // The valid layers succeeded and were added to map
        assert!(s.map().layer_by_name("Cities_buffer").is_some());
        assert!(s.map().layer_by_name("Parks_buffer").is_some());
    }

    #[test]
    fn batch_run_validation_errors() {
        let mut s = test_session();
        // Missing tool
        assert!(s.run("gp.batch", &json!({"inputs": ["Cities"]})).is_err());
        // Nonexistent tool
        assert!(s.run("gp.batch", &json!({"tool": "nonexistent", "inputs": ["Cities"]})).is_err());
        // Missing inputs and folder
        assert!(s.run("gp.batch", &json!({"tool": "buffer"})).is_err());
        // Nonexistent folder
        assert!(s.run("gp.batch", &json!({"tool": "buffer", "folder": "/path/does/not/exist_12345"})).is_err());
    }

    #[test]
    fn batch_run_folder_scanning() {
        let root = std::env::temp_dir()
            .join(format!("rustgis_batch_test_{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir_all(&root).unwrap();

        let f1 = root.join("layer_a.geojson");
        let f2 = root.join("layer_b.geojson");
        let sample_geojson = r#"{"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[1.0,2.0]},"properties":{}}]}"#;
        std::fs::write(&f1, sample_geojson).unwrap();
        std::fs::write(&f2, sample_geojson).unwrap();

        let mut s = Session::new(crate::Project::default());
        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "convexHull",
                    "folder": root.display().to_string(),
                    "output_pattern": "{input}_hull"
                }),
            )
            .unwrap();

        assert_eq!(res["total"], 2);
        assert_eq!(res["succeeded"], 2);
        assert_eq!(res["failed"], 0);
        assert!(s.map().layer_by_name("layer_a_hull").is_some());
        assert!(s.map().layer_by_name("layer_b_hull").is_some());

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn batch_run_dotted_layer_name() {
        let mut s = Session::new(crate::Project::default());
        let mut roads = Dataset::new("Roads.2020", rustgis_data::GeometryType::Point, Vec::new());
        roads.push_next(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(1.0, 2.0))), Vec::new());
        s.map_mut().add_layer(rustgis_map::Layer::new(0, roads));

        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "buffer",
                    "inputs": ["Roads.2020"],
                    "output_pattern": "{input}_buf",
                    "params": {"distance": 10}
                }),
            )
            .unwrap();

        assert_eq!(res["succeeded"], 1);
        let outputs = res["outputs"].as_array().unwrap();
        assert_eq!(outputs[0], "Roads.2020_buf");
        assert!(s.map().layer_by_name("Roads.2020_buf").is_some());
    }

    #[test]
    fn batch_run_output_collision_deduplication() {
        let mut s = test_session();
        let pre = Dataset::new("Cities_buffer", rustgis_data::GeometryType::Point, Vec::new());
        s.map_mut().add_layer(rustgis_map::Layer::new(10, pre));

        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "buffer",
                    "inputs": ["Cities"],
                    "params": {"distance": 10}
                }),
            )
            .unwrap();

        assert_eq!(res["succeeded"], 1);
        let outputs = res["outputs"].as_array().unwrap();
        assert_eq!(outputs[0], "Cities_buffer_2");
        assert!(s.map().layer_by_name("Cities_buffer_2").is_some());
    }

    #[test]
    fn batch_run_output_pattern_must_include_input() {
        let mut s = test_session();
        let res = s.run(
            "gp.batch",
            &json!({
                "tool": "buffer",
                "inputs": ["Cities", "Parks"],
                "outputPattern": "constant_output_name"
            }),
        );
        assert!(res.is_err());
        assert!(res.unwrap_err().contains("must include '{input}'"));
    }

    #[test]
    fn batch_run_folder_skips_unsupported_files() {
        let root = std::env::temp_dir().join(format!(
            "rustgis_batch_test_skip_{}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();

        let f1 = root.join("layer.geojson");
        let txt = root.join("readme.txt");
        let doc = root.join("notes.pdf");
        let sample_geojson = r#"{"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[1.0,2.0]},"properties":{}}]}"#;
        std::fs::write(&f1, sample_geojson).unwrap();
        std::fs::write(&txt, "text file").unwrap();
        std::fs::write(&doc, "pdf file").unwrap();

        let mut s = Session::new(crate::Project::default());
        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "convexHull",
                    "folder": root.display().to_string(),
                    "output_pattern": "{input}_hull"
                }),
            )
            .unwrap();

        assert_eq!(res["total"], 1);
        assert_eq!(res["succeeded"], 1);
        assert!(s.map().layer_by_name("layer_hull").is_some());

        assert!(s.notices.iter().any(|n| n.text.contains("2 unsupported files skipped")));

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn batch_run_folder_includes_gpx_kml_csv() {
        let root = std::env::temp_dir().join(format!(
            "rustgis_batch_test_formats_{}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();

        let csv = root.join("points.csv");
        let gpx = root.join("track.gpx");
        let kml = root.join("places.kml");
        let txt = root.join("info.txt");

        std::fs::write(&csv, "id,val\n1,10\n2,20\n").unwrap();
        std::fs::write(&gpx, r#"<?xml version="1.0"?><gpx version="1.1"><wpt lat="10.0" lon="20.0"><name>W1</name></wpt></gpx>"#).unwrap();
        std::fs::write(
            &kml,
            r#"<?xml version="1.0"?><kml xmlns="http://www.opengis.net/kml/2.2"><Placemark><Point><coordinates>20.0,10.0</coordinates></Point></Placemark></kml>"#,
        )
        .unwrap();
        std::fs::write(&txt, "skip me").unwrap();

        let mut s = Session::new(crate::Project::default());
        let mark = s.notice_mark();
        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "convexHull",
                    "folder": root.display().to_string(),
                    "output_pattern": "{input}_out"
                }),
            )
            .unwrap();

        assert_eq!(res["total"], 3);
        let notices = s.notices_since(mark);
        assert!(notices.iter().any(|n| n.text.contains("1 unsupported files skipped")));

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn batch_run_folder_skips_symlinks() {
        let root = std::env::temp_dir().join(format!(
            "rustgis_batch_test_symlink_{}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();

        let f1 = root.join("valid.geojson");
        let sample_geojson = r#"{"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[1.0,2.0]},"properties":{}}]}"#;
        std::fs::write(&f1, sample_geojson).unwrap();

        let target_file = root.join("target.geojson");
        std::fs::write(&target_file, sample_geojson).unwrap();
        let symlink_file = root.join("link.geojson");

        #[cfg(unix)]
        std::os::unix::fs::symlink(&target_file, &symlink_file).unwrap();
        #[cfg(windows)]
        let _ = std::os::windows::fs::symlink_file(&target_file, &symlink_file);

        let linked = symlink_file.exists();
        if linked {
            let mut s = Session::new(crate::Project::default());
            let res = s
                .run(
                    "gp.batch",
                    &json!({
                        "tool": "convexHull",
                        "folder": root.display().to_string(),
                        "output_pattern": "{input}_hull"
                    }),
                )
                .unwrap();

            assert_eq!(res["total"], 2);
            assert_eq!(res["succeeded"], 2);
            assert!(s.notices.iter().any(|n| n.text.contains("1 symlink(s) skipped")));
        }

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn batch_run_folder_skips_subfolders() {
        let root = std::env::temp_dir().join(format!(
            "rustgis_batch_test_subfolder_{}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();

        let f1 = root.join("layer.geojson");
        let sample_geojson = r#"{"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[1.0,2.0]},"properties":{}}]}"#;
        std::fs::write(&f1, sample_geojson).unwrap();
        let sub = root.join("subfolder");
        std::fs::create_dir_all(&sub).unwrap();

        let mut s = Session::new(crate::Project::default());
        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "convexHull",
                    "folder": root.display().to_string(),
                    "output_pattern": "{input}_hull"
                }),
            )
            .unwrap();

        assert_eq!(res["total"], 1);
        assert_eq!(res["succeeded"], 1);
        assert!(s.notices.iter().any(|n| n.text.contains("1 subfolder(s) skipped")));

        let _ = std::fs::remove_dir_all(root);
    }

    // Apple's APFS refuses a file name that isn't UTF-8 ("Illegal byte sequence").
    #[cfg(all(unix, not(target_vendor = "apple")))]
    #[test]
    fn batch_run_folder_skips_non_utf8_filename() {
        use std::os::unix::ffi::OsStrExt;
        let root = std::env::temp_dir().join(format!(
            "rustgis_batch_test_non_utf8_{}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();

        let f1 = root.join("valid.geojson");
        let sample_geojson = r#"{"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[1.0,2.0]},"properties":{}}]}"#;
        std::fs::write(&f1, sample_geojson).unwrap();

        let bad_name = std::ffi::OsStr::from_bytes(b"bad_\xff.geojson");
        let bad_file = root.join(bad_name);
        let _ = std::fs::write(&bad_file, sample_geojson);

        let mut s = Session::new(crate::Project::default());
        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "convexHull",
                    "folder": root.display().to_string(),
                    "output_pattern": "{input}_hull"
                }),
            )
            .unwrap();

        assert_eq!(res["total"], 1);
        assert_eq!(res["succeeded"], 1);
        assert!(s.notices.iter().any(|n| n.text.contains("1 file name(s) that are not valid UTF-8 skipped")));

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn batch_run_table_output_reported() {
        let mut s = Session::new(crate::Project::default());
        let mut ds = Dataset::new(
            "Cities",
            rustgis_data::GeometryType::Point,
            vec![rustgis_data::Field::new("pop", rustgis_data::FieldType::Integer)],
        );
        ds.push_next(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(10.0, 20.0))), vec![rustgis_data::Value::Int(100)]);
        s.map_mut().add_layer(rustgis_map::Layer::new(0, ds));

        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "summaryStatistics",
                    "inputs": ["Cities"],
                    "params": {"field": "pop"}
                }),
            )
            .unwrap();

        assert_eq!(res["succeeded"], 1);
        let outputs = res["outputs"].as_array().unwrap();
        assert_eq!(outputs.len(), 1);
        assert_eq!(outputs[0], "Cities_Statistics");
        assert!(crate::project::find_table(&s.project.tables, "Cities_Statistics").is_some());
    }

    #[test]
    fn batch_run_table_collision_with_existing_project_table() {
        let mut s = Session::new(crate::Project::default());
        let mut ds = Dataset::new(
            "Cities",
            rustgis_data::GeometryType::Point,
            vec![rustgis_data::Field::new("pop", rustgis_data::FieldType::Integer)],
        );
        ds.push_next(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(10.0, 20.0))), vec![rustgis_data::Value::Int(100)]);
        s.map_mut().add_layer(rustgis_map::Layer::new(0, ds));

        let existing = Dataset::new(
            "Cities_Statistics",
            rustgis_data::GeometryType::None,
            vec![rustgis_data::Field::new("old", rustgis_data::FieldType::Integer)],
        );
        s.project.put_table(existing);

        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "summaryStatistics",
                    "inputs": ["Cities"],
                    "params": {"field": "pop"}
                }),
            )
            .unwrap();

        assert_eq!(res["succeeded"], 1);
        let outputs = res["outputs"].as_array().unwrap();
        assert_eq!(outputs.len(), 1);
        assert_eq!(outputs[0], "Cities_Statistics_2");
        assert!(crate::project::find_table(&s.project.tables, "Cities_Statistics").is_some());
        assert!(crate::project::find_table(&s.project.tables, "Cities_Statistics_2").is_some());
        let ids: std::collections::HashSet<u32> = s.project.tables.iter().map(|t| t.id).collect();
        assert_eq!(ids.len(), s.project.tables.len(), "all table ids must be distinct");
        assert!(s.notices.iter().any(|n| n.text.contains("output name(s) collided and were renamed")));
    }

    #[test]
    fn batch_run_table_collision_duplicate_inputs() {
        let mut s = Session::new(crate::Project::default());
        let mut ds = Dataset::new(
            "Cities",
            rustgis_data::GeometryType::Point,
            vec![rustgis_data::Field::new("pop", rustgis_data::FieldType::Integer)],
        );
        ds.push_next(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(10.0, 20.0))), vec![rustgis_data::Value::Int(100)]);
        s.map_mut().add_layer(rustgis_map::Layer::new(0, ds));

        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "summaryStatistics",
                    "inputs": ["Cities", "Cities"],
                    "params": {"field": "pop"}
                }),
            )
            .unwrap();

        assert_eq!(res["succeeded"], 2);
        let outputs = res["outputs"].as_array().unwrap();
        assert_eq!(outputs.len(), 2);
        assert_eq!(outputs[0], "Cities_Statistics");
        assert_eq!(outputs[1], "Cities_Statistics_2");
        assert!(crate::project::find_table(&s.project.tables, "Cities_Statistics").is_some());
        assert!(crate::project::find_table(&s.project.tables, "Cities_Statistics_2").is_some());
        let ids: std::collections::HashSet<u32> = s.project.tables.iter().map(|t| t.id).collect();
        assert_eq!(ids.len(), s.project.tables.len(), "all table ids must be distinct");
        assert!(s.notices.iter().any(|n| n.text.contains("output name(s) collided and were renamed")));
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn batch_run_table_file_input_no_false_collision_notice() {
        let root = std::env::temp_dir().join(format!(
            "rustgis_batch_file_stat_{}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("cities.geojson");
        std::fs::write(&path, r#"{"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[10.0,20.0]},"properties":{"pop":100}}]}"#).unwrap();

        let mut s = Session::new(crate::Project::default());
        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "summaryStatistics",
                    "inputs": [path.to_str().unwrap()],
                    "params": {"field": "pop"}
                }),
            )
            .unwrap();

        assert_eq!(res["succeeded"], 1);
        let outputs = res["outputs"].as_array().unwrap();
        assert_eq!(outputs.len(), 1);
        assert_eq!(outputs[0], "cities_Statistics");
        assert!(crate::project::find_table(&s.project.tables, "cities_Statistics").is_some());
        assert!(
            !s.notices.iter().any(|n| n.text.contains("output name(s) collided and were renamed")),
            "file-input summaryStatistics must not emit false collision notice"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn batch_run_file_input_pattern_no_false_collision_with_temp_layer() {
        let root = std::env::temp_dir().join(format!(
            "rustgis_batch_file_coll_{}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("cities.geojson");
        std::fs::write(&path, r#"{"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[10.0,20.0]},"properties":{}}]}"#).unwrap();

        let mut s = Session::new(crate::Project::default());
        s.run(
            "model.new",
            &json!({"name":"Buffers", "steps":[
                {"tool":"buffer","params":{"input":"cities","distance":10}}
            ]}),
        )
        .unwrap();
        s.run("map.addTiles", &json!({"url":"https://tiles.example.com/{z}/{x}/{y}.png","name":"Overlay","overlay":true})).unwrap();
        // A saved mask can name a layer that is currently absent.
        s.map_mut().tiles[0].mask = Some("cities".into());
        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "buffer",
                    "inputs": [path.to_str().unwrap()],
                    "outputPattern": "{input}",
                    "params": {"distance": 10}
                }),
            )
            .unwrap();

        assert_eq!(res["succeeded"], 1);
        let outputs = res["outputs"].as_array().unwrap();
        assert_eq!(outputs.len(), 1);
        assert_eq!(outputs[0], "cities");
        assert!(s.map().layer_by_name("cities").is_some());
        assert!(!s.notices.iter().any(|n| n.text.contains("output name(s) collided and were renamed")));
        assert!(!s.notices.iter().any(|n| n.text.contains("model input")), "{:?}", s.notices);
        assert_eq!(s.map().tiles[0].mask, None);
        assert!(s.notices.iter().any(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedMask)));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn batch_run_failed_item_does_not_bump_collision_suffix() {
        let root = std::env::temp_dir().join(format!(
            "rustgis_batch_fail_suffix_{}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let dir1 = root.join("d1");
        let dir2 = root.join("d2");
        std::fs::create_dir_all(&dir1).unwrap();
        std::fs::create_dir_all(&dir2).unwrap();
        let f1 = dir1.join("Cities.geojson");
        let f2 = dir2.join("Cities.geojson");
        std::fs::write(&f1, "bad json").unwrap();
        std::fs::write(&f2, r#"{"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[10.0,20.0]},"properties":{}}]}"#).unwrap();

        let mut s = test_session();
        let pre = Dataset::new("Cities_buffer", rustgis_data::GeometryType::Point, Vec::new());
        s.map_mut().add_layer(rustgis_map::Layer::new(10, pre));

        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "buffer",
                    "inputs": [f1.display().to_string(), f2.display().to_string()],
                    "outputPattern": "{input}_{tool}",
                    "params": {"distance": 10}
                }),
            )
            .unwrap();

        assert_eq!(res["failed"], 1);
        assert_eq!(res["succeeded"], 1);
        let outputs = res["outputs"].as_array().unwrap();
        assert_eq!(outputs.len(), 1);
        assert_eq!(outputs[0], "Cities_buffer_2");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn batch_run_output_layers_only_table_collected() {
        rustgis_analysis::register_external(
            "test_output_layers_table_suite",
            || {
                vec![rustgis_analysis::ToolSpec {
                    id: "test:table_only",
                    name: "Table Only Tool",
                    toolbox: "Test",
                    summary: "",
                    params: &[rustgis_analysis::ParamSpec {
                        name: "input",
                        label: "Input Layer",
                        kind: rustgis_analysis::ParamKind::Layer,
                        required: true,
                        default: "",
                        help: "",
                    }],
                    run: rustgis_analysis::external_placeholder,
                }]
            },
            |_spec, _inputs, _params| {
                let table = Dataset::new(
                    "CustomPluginTable",
                    rustgis_data::GeometryType::None,
                    vec![rustgis_data::Field::new("col", rustgis_data::FieldType::Integer)],
                );
                Ok(rustgis_analysis::ToolResult {
                    findings: None,
                    losses: Vec::new(),
                    output: rustgis_analysis::Output::Layers(vec![rustgis_analysis::OutputLayer::Table(table)]),
                    messages: Vec::new(),
                })
            },
        );

        let mut s = Session::new(crate::Project::default());
        let ds = Dataset::new(
            "InputLayer",
            rustgis_data::GeometryType::Point,
            vec![rustgis_data::Field::new("val", rustgis_data::FieldType::Integer)],
        );
        s.map_mut().add_layer(rustgis_map::Layer::new(0, ds));

        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "test:table_only",
                    "inputs": ["InputLayer"],
                }),
            )
            .unwrap();

        assert_eq!(res["succeeded"], 1);
        let outputs = res["outputs"].as_array().unwrap();
        assert_eq!(outputs.len(), 1);
        assert_eq!(outputs[0], "CustomPluginTable");
        assert!(crate::project::find_table(&s.project.tables, "CustomPluginTable").is_some());
    }

    #[test]
    fn batch_run_non_string_param_notified() {
        let mut s = test_session();
        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "buffer",
                    "inputs": ["Cities"],
                    "param": 123,
                    "params": {"distance": 10}
                }),
            )
            .unwrap();
        assert_eq!(res["succeeded"], 1);
        assert!(s.notices.iter().any(|n| n.text.contains("'param' must be a string")));
    }

    #[test]
    fn batch_run_preserves_tool_progress() {
        let mut s = test_session();
        let control = rustgis_analysis::control::Control::new();
        let res = run_batch_with(
            &mut s,
            &json!({
                "tool": "buffer",
                "inputs": ["Cities", "Parks"],
                "params": {"distance": 10}
            }),
            &control,
        )
        .unwrap();

        assert_eq!(res["total"], 2);
        assert_eq!(res["succeeded"], 2);
        // Progress reflects the last executed tool's completed features (Parks has 1 point feature)
        assert_eq!(control.progress(), Some((1, 1)));
    }

    #[test]
    fn batch_run_invalid_param_rejected() {
        let mut s = test_session();
        let res = s.run(
            "gp.batch",
            &json!({
                "tool": "buffer",
                "inputs": ["Cities"],
                "param": "imput",
                "params": {"distance": 10}
            }),
        );
        assert!(res.is_err());
        assert!(res.unwrap_err().contains("tool 'buffer' has no parameter 'imput'"));
        // The tool dialog's `input_name` isn't warned of, but nor is it a parameter to run over.
        let res = s.run(
            "gp.batch",
            &json!({"tool": "buffer", "inputs": ["Cities"], "param": "input_name", "params": {"input": "Cities", "distance": 10}}),
        );
        assert!(res.is_err_and(|e| e.contains("tool 'buffer' has no parameter 'input_name'")));
        // Each item drops the dialog's name of the table it replaces, so its history doesn't name
        // the wrong one.
        let n = s.project.gp_history.len();
        s.run("gp.batch", &json!({"tool": "buffer", "inputs": ["Cities"], "params": {"input": 7, "input_name": "Old", "distance": 10}}))
            .unwrap();
        let recorded = &s.project.gp_history[n..];
        assert!(!recorded.is_empty() && recorded.iter().all(|h| h.params.get("input_name").is_none()), "{recorded:?}");
    }

    #[test]
    fn batch_run_single_input_string() {
        let mut s = test_session();
        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "buffer",
                    "inputs": "Cities",
                    "params": {"distance": 10}
                }),
            )
            .unwrap();
        assert_eq!(res["total"], 1);
        assert_eq!(res["succeeded"], 1);
        assert!(s.map().layer_by_name("Cities_buffer").is_some());
    }

    #[test]
    fn batch_run_lossy_inputs_notified() {
        let mut s = test_session();
        let mark = s.notice_mark();
        // Lossy input: empty string and non-string in array, plus non-object params
        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "buffer",
                    "inputs": ["Cities", "", 42, "   "],
                    "params": "not_an_object"
                }),
            )
            .unwrap();

        assert_eq!(res["total"], 1);
        assert_eq!(res["succeeded"], 1);
        let notices = s.notices_since(mark);
        assert!(notices.iter().any(|n| n.text.contains("3 invalid input(s) skipped")));
        assert!(notices.iter().any(|n| n.text.contains("'params' must be an object")));

        // Clean input says nothing
        let mut s2 = test_session();
        let mark2 = s2.notice_mark();
        let _ = s2
            .run(
                "gp.batch",
                &json!({
                    "tool": "buffer",
                    "inputs": ["Cities"],
                    "params": {"distance": 10}
                }),
            )
            .unwrap();
        let notices2 = s2.notices_since(mark2);
        assert!(
            !notices2.iter().any(|n| n.text.contains("skipped") || n.text.contains("invalid") || n.text.contains("params")),
            "clean input must give no skip notices: {notices2:?}"
        );
    }

    #[test]
    fn batch_run_file_input_update_retained() {
        let root = std::env::temp_dir().join(format!(
            "rustgis_batch_test_upd_{}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();

        let f1 = root.join("parcels.geojson");
        let sample_geojson = r#"{"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Polygon","coordinates":[[[0.0,0.0],[1.0,0.0],[1.0,1.0],[0.0,1.0],[0.0,0.0]]]},"properties":{}}]}"#;
        std::fs::write(&f1, sample_geojson).unwrap();

        let mut s = Session::new(crate::Project::default());
        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "calculateGeometry",
                    "inputs": [f1.display().to_string()]
                }),
            )
            .unwrap();

        assert_eq!(res["succeeded"], 1);
        let layers = res["layers"].as_array().unwrap();
        assert_eq!(layers.len(), 1, "layers must include the updated layer id");
        let lid = layers[0].as_u64().unwrap() as u32;
        assert!(s.map().layer(lid).is_some());
        let outputs = res["outputs"].as_array().unwrap();
        assert_eq!(outputs.len(), 1);
        assert!(s.map().layer_by_name(outputs[0].as_str().unwrap()).is_some());
        assert_eq!(s.project.gp_history[0].params["input"], f1.display().to_string());

        let (replay_cmd, replay_params) = crate::cmd::history::replay(&s.project.gp_history[0]).unwrap();
        assert_eq!(replay_cmd, "gp.batch");
        assert_eq!(replay_params["tool"], "calculateGeometry");
        assert_eq!(replay_params["inputs"][0], f1.display().to_string());
        let replay_res = s.run(&replay_cmd, &replay_params).unwrap();
        assert_eq!(replay_res["succeeded"], 1);

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn batch_run_cancelled_stops_remaining_items() {
        let mut s = test_session();
        let control = rustgis_analysis::control::Control::new();
        control.cancel();
        let res = run_batch_with(
            &mut s,
            &json!({
                "tool": "buffer",
                "inputs": ["Cities", "Parks"],
                "params": {"distance": 10}
            }),
            &control,
        )
        .unwrap();

        assert_eq!(res["total"], 2);
        assert_eq!(res["attempted"], 0);
        assert_eq!(res["succeeded"], 0);
        assert_eq!(res["failed"], 0);
        assert_eq!(res["cancelled"], true);
        assert!(s.notices.iter().any(|n| n.text.contains("cancelled after 0 of 2")));
    }

    static CANCEL_CTL: std::sync::Mutex<Option<std::sync::Arc<rustgis_analysis::control::Control>>> = std::sync::Mutex::new(None);

    fn cancel_item_runner(
        _spec: &rustgis_analysis::ToolSpec,
        _inputs: &dyn rustgis_analysis::Inputs,
        _params: &serde_json::Value,
    ) -> Result<rustgis_analysis::ToolResult, String> {
        if let Ok(guard) = CANCEL_CTL.lock()
            && let Some(ctl) = guard.as_ref()
        {
            ctl.cancel();
        }
        Err("cancelled in tool".into())
    }

    #[test]
    fn batch_run_cancel_during_item_records_interrupted_error() {
        let control = rustgis_analysis::control::Control::new();
        *CANCEL_CTL.lock().unwrap() = Some(control.clone());
        rustgis_analysis::register_external(
            "test_cancel_during_item_suite",
            || {
                vec![rustgis_analysis::ToolSpec {
                    id: "test:cancel_item",
                    name: "Cancel Item Tool",
                    toolbox: "Test",
                    summary: "",
                    params: &[rustgis_analysis::ParamSpec {
                        name: "input",
                        label: "Input Layer",
                        kind: rustgis_analysis::ParamKind::Layer,
                        required: true,
                        default: "",
                        help: "",
                    }],
                    run: rustgis_analysis::external_placeholder,
                }]
            },
            cancel_item_runner,
        );

        let mut s = Session::new(crate::Project::default());
        s.map_mut().add_layer(rustgis_map::Layer::new(0, Dataset::new("L1", rustgis_data::GeometryType::Point, Vec::new())));
        s.map_mut().add_layer(rustgis_map::Layer::new(1, Dataset::new("L2", rustgis_data::GeometryType::Point, Vec::new())));
        s.map_mut().add_layer(rustgis_map::Layer::new(2, Dataset::new("L3", rustgis_data::GeometryType::Point, Vec::new())));

        let res = run_batch_with(
            &mut s,
            &json!({
                "tool": "test:cancel_item",
                "inputs": ["L1", "L2", "L3"],
            }),
            &control,
        )
        .unwrap();

        *CANCEL_CTL.lock().unwrap() = None;

        assert_eq!(res["total"], 3);
        assert_eq!(res["attempted"], 1);
        assert_eq!(res["failed"], 0);
        assert_eq!(res["succeeded"], 0);
        assert_eq!(res["cancelled"], true);
        assert_eq!(res["errors"].as_array().unwrap().len(), 1);
        assert_eq!(res["errors"][0]["input"], "L1");
        assert_eq!(res["errors"][0]["error"], "[error.operation-cancelled] Cancel Item Tool was cancelled");
        assert_eq!(res["errors"][0]["interrupted"], true);
        assert!(!s.notices.iter().any(|n| n.text.contains("failed")));
        assert!(
            s.notices
                .iter()
                .any(|n| n.text.contains("cancelled after 1 of 3 ([error.operation-cancelled] Cancel Item Tool was cancelled)"))
        );
    }

    static OUTER_CTL: std::sync::Mutex<Option<std::sync::Arc<rustgis_analysis::control::Control>>> = std::sync::Mutex::new(None);
    static OUTER_RUNS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    /// Presses Cancel on the run the batch is part of (not the batch's own control).
    fn cancel_outer_runner(
        _spec: &rustgis_analysis::ToolSpec,
        _inputs: &dyn rustgis_analysis::Inputs,
        _params: &serde_json::Value,
    ) -> Result<rustgis_analysis::ToolResult, String> {
        OUTER_RUNS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if let Ok(guard) = OUTER_CTL.lock()
            && let Some(ctl) = guard.as_ref()
        {
            ctl.cancel();
        }
        Err("cancelled from outside".into())
    }

    #[test]
    fn batch_run_stops_with_the_run_it_is_part_of() {
        rustgis_analysis::register_external(
            "test_cancel_outer_suite",
            || {
                vec![rustgis_analysis::ToolSpec {
                    id: "test:cancel_outer",
                    name: "Cancel Outer Tool",
                    toolbox: "Test",
                    summary: "",
                    params: &[rustgis_analysis::ParamSpec {
                        name: "input",
                        label: "Input Layer",
                        kind: rustgis_analysis::ParamKind::Layer,
                        required: true,
                        default: "",
                        help: "",
                    }],
                    run: rustgis_analysis::external_placeholder,
                }]
            },
            cancel_outer_runner,
        );
        let mut s = Session::new(crate::Project::default());
        for (i, name) in ["L1", "L2", "L3"].into_iter().enumerate() {
            s.map_mut().add_layer(rustgis_map::Layer::new(i as u32, Dataset::new(name, rustgis_data::GeometryType::Point, Vec::new())));
        }
        // The batch runs as a command under the control of the run it is part of (a script run
        // ahead with Cancel in the status bar): cancelling that run stops it after the item under
        // way, and it says how many it ran.
        let control = rustgis_analysis::control::Control::new();
        *OUTER_CTL.lock().unwrap() = Some(control.clone());
        let mut res = None;
        let ran = rustgis_analysis::run_under("Run Script", &control, || {
            res = Some(s.run("gp.batch", &json!({"tool": "test:cancel_outer", "inputs": ["L1", "L2", "L3"]})));
            Ok(())
        });
        *OUTER_CTL.lock().unwrap() = None;
        assert!(ran.is_err(), "the run it is part of was cancelled");
        let res = res.unwrap().unwrap();
        assert_eq!(OUTER_RUNS.load(std::sync::atomic::Ordering::SeqCst), 1, "the items after it never ran");
        assert_eq!(res["cancelled"], true);
        assert_eq!(res["attempted"], 1);
        assert_eq!(res["total"], 3);
        assert!(s.notices.iter().any(|n| n.text.contains("Batch 'test:cancel_outer' cancelled after 1 of 3")), "{:?}", s.notices);
    }

    fn empty_output_runner(
        _spec: &rustgis_analysis::ToolSpec,
        _inputs: &dyn rustgis_analysis::Inputs,
        _params: &serde_json::Value,
    ) -> Result<rustgis_analysis::ToolResult, String> {
        Ok(rustgis_analysis::ToolResult {
            findings: None,
            losses: Vec::new(),
            output: rustgis_analysis::Output::Layers(Vec::new()),
            messages: vec!["custom message from empty tool".to_string()],
        })
    }

    #[test]
    fn batch_run_tool_producing_no_output_is_failure() {
        rustgis_analysis::register_external(
            "test_empty_output_suite",
            || {
                vec![rustgis_analysis::ToolSpec {
                    id: "test:empty_output",
                    name: "Empty Output Tool",
                    toolbox: "Test",
                    summary: "",
                    params: &[rustgis_analysis::ParamSpec {
                        name: "input",
                        label: "Input Layer",
                        kind: rustgis_analysis::ParamKind::Layer,
                        required: true,
                        default: "",
                        help: "",
                    }],
                    run: rustgis_analysis::external_placeholder,
                }]
            },
            empty_output_runner,
        );

        let mut s = Session::new(crate::Project::default());
        let ds = Dataset::new("L1", rustgis_data::GeometryType::Point, Vec::new());
        s.map_mut().add_layer(rustgis_map::Layer::new(0, ds));

        let mark = s.notice_mark();
        let res = s.run(
            "gp.batch",
            &json!({
                "tool": "test:empty_output",
                "inputs": ["L1"],
            }),
        );
        let err = res.unwrap_err();
        assert!(err.contains("Batch 'test:empty_output' failed"));
        assert!(err.contains("custom message from empty tool"));
        assert!(s.notices_since(mark).iter().any(|n| n.text.contains("1 failed (L1)")));
    }

    fn empty_output_multi_message_runner(
        _spec: &rustgis_analysis::ToolSpec,
        _inputs: &dyn rustgis_analysis::Inputs,
        _params: &serde_json::Value,
    ) -> Result<rustgis_analysis::ToolResult, String> {
        Ok(rustgis_analysis::ToolResult {
            findings: None,
            losses: Vec::new(),
            output: rustgis_analysis::Output::Layers(Vec::new()),
            messages: vec!["Processed 10 features".to_string(), "0 features matched criteria".to_string()],
        })
    }

    #[test]
    fn batch_run_tool_producing_no_output_takes_last_message_as_error() {
        rustgis_analysis::register_external(
            "test_empty_output_multi_msg_suite",
            || {
                vec![rustgis_analysis::ToolSpec {
                    id: "test:empty_output_multi_msg",
                    name: "Empty Output Multi Message Tool",
                    toolbox: "Test",
                    summary: "",
                    params: &[rustgis_analysis::ParamSpec {
                        name: "input",
                        label: "Input Layer",
                        kind: rustgis_analysis::ParamKind::Layer,
                        required: true,
                        default: "",
                        help: "",
                    }],
                    run: rustgis_analysis::external_placeholder,
                }]
            },
            empty_output_multi_message_runner,
        );

        let mut s = Session::new(crate::Project::default());
        let ds = Dataset::new("L1", rustgis_data::GeometryType::Point, Vec::new());
        s.map_mut().add_layer(rustgis_map::Layer::new(0, ds));

        let res = s.run(
            "gp.batch",
            &json!({
                "tool": "test:empty_output_multi_msg",
                "inputs": ["L1"],
            }),
        );
        let err = res.unwrap_err();
        assert!(err.contains("0 features matched criteria"));
    }

    fn write_test_shapefile(path: &std::path::Path) {
        let mut ds = Dataset::new("test", rustgis_data::GeometryType::Point, Vec::new());
        ds.push_next(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(10.0, 20.0))), Vec::new());
        rustgis_data::io::write_path(&ds, path).unwrap();
    }

    #[test]
    fn batch_run_folder_skips_shp_xml_sidecar() {
        let root = std::env::temp_dir().join(format!(
            "rustgis_batch_test_shpxml_{}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();

        let f1 = root.join("rivers.shp");
        write_test_shapefile(&f1);
        let f2 = root.join("rivers.shp.xml");
        std::fs::write(&f2, b"<xml></xml>").unwrap();

        let mut s = Session::new(crate::Project::default());
        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "convexHull",
                    "folder": root.display().to_string(),
                }),
            )
            .unwrap();

        assert_eq!(res["total"], 1);
        assert!(!s.notices.iter().any(|n| n.text.contains("unsupported files skipped")));

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn batch_run_folder_unrelated_xml_counted_as_unsupported() {
        let root = std::env::temp_dir().join(format!(
            "rustgis_batch_test_unrelxml_{}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();

        let f1 = root.join("rivers.shp");
        write_test_shapefile(&f1);
        let f2 = root.join("rivers.shp.xml");
        std::fs::write(&f2, b"<xml></xml>").unwrap();
        let f3 = root.join("rivers.xml");
        std::fs::write(&f3, b"<xml></xml>").unwrap();

        let mut s = Session::new(crate::Project::default());
        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "convexHull",
                    "folder": root.display().to_string(),
                }),
            )
            .unwrap();

        assert_eq!(res["total"], 1);
        assert!(s.notices.iter().any(|n| n.text.contains("1 unsupported files skipped")));

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn batch_run_folder_lone_wal_emits_notice() {
        let root = std::env::temp_dir().join(format!(
            "rustgis_batch_test_lonewal_{}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();

        let valid = root.join("valid.geojson");
        let sample_geojson = r#"{"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[1.0,2.0]},"properties":{}}]}"#;
        std::fs::write(&valid, sample_geojson).unwrap();

        let f = root.join("stray.wal");
        std::fs::write(&f, b"stray wal content").unwrap();

        let mut s = Session::new(crate::Project::default());
        let res = s.run(
            "gp.batch",
            &json!({
                "tool": "convexHull",
                "folder": root.display().to_string(),
            }),
        );
        assert!(res.is_ok());
        assert!(s.notices.iter().any(|n| n.text.contains("1 unsupported files skipped")));

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn batch_run_empty_inputs_with_folder_no_bogus_notice() {
        let root = std::env::temp_dir().join(format!(
            "rustgis_batch_test_empty_{}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();

        let f1 = root.join("layer.geojson");
        let sample_geojson = r#"{"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[1.0,2.0]},"properties":{}}]}"#;
        std::fs::write(&f1, sample_geojson).unwrap();

        let mut s = Session::new(crate::Project::default());
        let mark = s.notice_mark();
        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "convexHull",
                    "inputs": [],
                    "folder": root.display().to_string()
                }),
            )
            .unwrap();

        assert_eq!(res["succeeded"], 1);
        let notices = s.notices_since(mark);
        assert!(!notices.iter().any(|n| n.text.contains("both 'inputs' and 'folder'")));

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn batch_run_aggregated_collision_notice() {
        let mut s = test_session();
        let pre1 = Dataset::new("Cities_buffer", rustgis_data::GeometryType::Point, Vec::new());
        let pre2 = Dataset::new("Cities_buffer_2", rustgis_data::GeometryType::Point, Vec::new());
        s.map_mut().add_layer(rustgis_map::Layer::new(10, pre1));
        s.map_mut().add_layer(rustgis_map::Layer::new(11, pre2));

        let mark = s.notice_mark();
        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "buffer",
                    "inputs": ["Cities"],
                    "params": {"distance": 10}
                }),
            )
            .unwrap();

        assert_eq!(res["succeeded"], 1);
        let notices = s.notices_since(mark);
        assert!(notices.iter().any(|n| n.text.contains("1 output name(s) collided and were renamed")));
    }

    #[test]
    fn batch_run_rejects_file_writing_tools() {
        let mut s = test_session();
        let res = s.run(
            "gp.batch",
            &json!({
                "tool": "vectorToPmtiles",
                "inputs": ["Cities"],
            }),
        );
        assert!(res.is_err());
        assert!(res.unwrap_err().contains("writes a file, not a layer"));
    }

    #[test]
    fn batch_run_active_layer_preserved_after_file_batch() {
        let root = std::env::temp_dir().join(format!(
            "rustgis_batch_test_active_{}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();

        let f1 = root.join("cities.geojson");
        let sample_geojson = r#"{"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[1.0,2.0]},"properties":{}}]}"#;
        std::fs::write(&f1, sample_geojson).unwrap();

        let mut s = test_session();
        s.active_layer = Some(1); // "Parks" is active

        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "buffer",
                    "inputs": [f1.display().to_string()],
                    "params": {"distance": 10}
                }),
            )
            .unwrap();

        assert_eq!(res["succeeded"], 1);
        assert_eq!(s.active_layer, Some(1), "user active layer must be preserved");

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn batch_run_selection_tool_on_file_retained() {
        let root = std::env::temp_dir().join(format!(
            "rustgis_batch_test_sel_{}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();

        let f1 = root.join("cities.geojson");
        let sample_geojson = r#"{"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[1.0,2.0]},"properties":{"pop":100}}]}"#;
        std::fs::write(&f1, sample_geojson).unwrap();

        let mut s = Session::new(crate::Project::default());
        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "selectByAttributes",
                    "inputs": [f1.display().to_string()],
                    "params": {"where": "pop > 50"}
                }),
            )
            .unwrap();

        assert_eq!(res["succeeded"], 1);
        let layers = res["layers"].as_array().unwrap();
        assert_eq!(layers.len(), 1, "layers must include the selected layer id");
        let lid = layers[0].as_u64().unwrap() as u32;
        assert!(s.map().layer(lid).is_some());
        let outputs = res["outputs"].as_array().unwrap();
        assert_eq!(outputs.len(), 1);
        assert!(s.map().layer_by_name(outputs[0].as_str().unwrap()).is_some());
        assert_eq!(s.project.gp_history[0].params["input"], f1.display().to_string());

        let (replay_cmd, replay_params) = crate::cmd::history::replay(&s.project.gp_history[0]).unwrap();
        assert_eq!(replay_cmd, "gp.batch");
        assert_eq!(replay_params["tool"], "selectByAttributes");
        assert_eq!(replay_params["inputs"][0], f1.display().to_string());
        assert_eq!(replay_params["param"], "input");
        let replay_res = s.run(&replay_cmd, &replay_params).unwrap();
        assert_eq!(replay_res["succeeded"], 1);

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn batch_run_selection_tool_on_map_layer_outputs_empty() {
        let mut s = Session::new(crate::Project::default());
        let mut ds = Dataset::new(
            "Cities",
            rustgis_data::GeometryType::Point,
            vec![rustgis_data::Field::new("pop", rustgis_data::FieldType::Integer)],
        );
        ds.push_next(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(10.0, 20.0))), vec![rustgis_data::Value::Int(100)]);
        s.map_mut().add_layer(rustgis_map::Layer::new(0, ds));

        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "selectByAttributes",
                    "inputs": ["Cities"],
                    "params": {"where": "pop > 50"}
                }),
            )
            .unwrap();

        assert_eq!(res["succeeded"], 1);
        let outputs = res["outputs"].as_array().unwrap();
        assert!(outputs.is_empty(), "selection on existing map layer must not report layer as an output: {outputs:?}");
        assert_eq!(s.map().layer_by_name("Cities").unwrap().selection.len(), 1);
    }

    #[test]
    fn batch_run_tool_without_output_param_set_emits_no_ignored_notice() {
        let mut s = Session::new(crate::Project::default());
        let mut ds = Dataset::new(
            "Cities",
            rustgis_data::GeometryType::Point,
            vec![rustgis_data::Field::new("pop", rustgis_data::FieldType::Integer)],
        );
        ds.push_next(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(10.0, 20.0))), vec![rustgis_data::Value::Int(100)]);
        s.map_mut().add_layer(rustgis_map::Layer::new(0, ds));

        let mark = s.notice_mark();
        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "summaryStatistics",
                    "inputs": ["Cities"],
                    "params": {"field": "pop", "output": "ignored_or_passthrough"}
                }),
            )
            .unwrap();

        assert_eq!(res["succeeded"], 1);
        let notices = s.notices_since(mark);
        assert!(
            !notices.iter().any(|n| n.text.contains("params.output is ignored")),
            "tool without output param must not emit 'params.output is ignored' notice: {notices:?}"
        );
    }

    #[test]
    fn batch_run_explicit_param_retained_in_history_replay() {
        let root = std::env::temp_dir().join(format!(
            "rustgis_batch_test_exp_param_{}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();

        let f1 = root.join("cities.geojson");
        let sample_geojson = r#"{"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[1.0,2.0]},"properties":{"pop":100}}]}"#;
        std::fs::write(&f1, sample_geojson).unwrap();

        let mut s = Session::new(crate::Project::default());
        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "selectByAttributes",
                    "inputs": [f1.display().to_string()],
                    "param": "input",
                    "params": {"where": "pop > 50"}
                }),
            )
            .unwrap();

        assert_eq!(res["succeeded"], 1);
        let (replay_cmd, replay_params) = crate::cmd::history::replay(&s.project.gp_history[0]).unwrap();
        assert_eq!(replay_cmd, "gp.batch");
        assert_eq!(replay_params["param"], "input");
        let replay_res = s.run(&replay_cmd, &replay_params).unwrap();
        assert_eq!(replay_res["succeeded"], 1);

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn batch_run_aggregates_tool_messages() {
        let mut s = test_session();
        let mark = s.notice_mark();
        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "buffer",
                    "inputs": ["Cities", "Parks"],
                    "params": {"distance": 10}
                }),
            )
            .unwrap();

        assert_eq!(res["succeeded"], 2);
        let notices = s.notices_since(mark);
        assert!(notices.iter().any(|n| n.text.contains("2 item(s) reported messages (Buffer: 1 features at 10 Kilometers (×2))")));
    }

    #[test]
    fn batch_run_different_feature_counts_emits_single_message_notice() {
        let mut s = Session::new(crate::Project::default());
        let mut l1 = Dataset::new("Layer1", rustgis_data::GeometryType::Point, Vec::new());
        l1.push_next(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(10.0, 20.0))), Vec::new());
        s.map_mut().add_layer(rustgis_map::Layer::new(0, l1));

        let mut l2 = Dataset::new("Layer2", rustgis_data::GeometryType::Point, Vec::new());
        l2.push_next(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(15.0, 25.0))), Vec::new());
        l2.push_next(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(16.0, 26.0))), Vec::new());
        s.map_mut().add_layer(rustgis_map::Layer::new(1, l2));

        let mark = s.notice_mark();
        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "buffer",
                    "inputs": ["Layer1", "Layer2"],
                    "params": {"distance": 10}
                }),
            )
            .unwrap();

        assert_eq!(res["succeeded"], 2);
        let recent: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.contains("reported messages")).collect();
        assert_eq!(recent.len(), 1, "must emit exactly one tool messages notice: {recent:?}");
        assert_eq!(
            recent[0].text,
            "gp.batch: 2 item(s) reported messages (Buffer: 1 features at 10 Kilometers; Buffer: 2 features at 10 Kilometers)"
        );
    }

    #[test]
    fn batch_run_different_tool_messages_named_in_notice() {
        let mut s = Session::new(crate::Project::default());
        let mut l1 = Dataset::new("Layer1", rustgis_data::GeometryType::Point, Vec::new());
        l1.push_next(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(10.0, 20.0))), Vec::new());
        s.map_mut().add_layer(rustgis_map::Layer::new(0, l1));

        let mut l2 = Dataset::new("Layer2", rustgis_data::GeometryType::Point, Vec::new());
        l2.push_next(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(15.0, 25.0))), Vec::new());
        l2.push_next(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(16.0, 26.0))), Vec::new());
        s.map_mut().add_layer(rustgis_map::Layer::new(1, l2));

        let mark = s.notice_mark();
        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "buffer",
                    "inputs": ["Layer1", "Layer2"],
                    "params": {"distance": 10}
                }),
            )
            .unwrap();

        assert_eq!(res["succeeded"], 2);
        let notices = s.notices_since(mark);
        let msg_notice = notices.iter().find(|n| n.text.contains("reported messages")).unwrap();
        assert!(msg_notice.text.contains("Buffer: 1 features at 10 Kilometers"));
        assert!(msg_notice.text.contains("Buffer: 2 features at 10 Kilometers"));
    }

    #[test]
    fn batch_run_null_options_emit_no_spurious_notices() {
        let mut s = test_session();
        let mark = s.notice_mark();
        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "buffer",
                    "inputs": ["Cities"],
                    "params": null,
                    "folder": null,
                    "param": null,
                    "outputPattern": null
                }),
            )
            .unwrap();

        assert_eq!(res["succeeded"], 1);
        let notices = s.notices_since(mark);
        assert!(
            !notices.iter().any(|n| n.text.contains("must be an object")
                || n.text.contains("both 'inputs' and 'folder'")
                || n.text.contains("must be a string")
                || n.text.contains("must be an array")),
            "null options must not emit spurious notices: {notices:?}"
        );

        let mark2 = s.notice_mark();
        let res2 = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "buffer",
                    "inputs": ["Cities"],
                    "params": {
                        "input": null,
                        "output": null,
                        "distance": 10
                    }
                }),
            )
            .unwrap();

        assert_eq!(res2["succeeded"], 1);
        let notices2 = s.notices_since(mark2);
        assert!(
            !notices2.iter().any(|n| n.text.contains("output is ignored") || n.text.contains("is replaced by the batch inputs")),
            "null param fields must not emit spurious notices: {notices2:?}"
        );
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn batch_run_output_pattern_on_tool_without_output_emits_notice() {
        let root = std::env::temp_dir().join(format!(
            "rustgis_batch_opt_notice_{}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let p1 = root.join("cities1.geojson");
        let p2 = root.join("cities2.geojson");
        let content = r#"{"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[10.0,20.0]},"properties":{"pop":100}}]}"#;
        std::fs::write(&p1, content).unwrap();
        std::fs::write(&p2, content).unwrap();

        // 1. Run with outputPattern: emits notice
        let mut s = Session::new(crate::Project::default());
        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "summaryStatistics",
                    "inputs": [p1.to_str().unwrap(), p2.to_str().unwrap()],
                    "outputPattern": "{input}_stats",
                    "params": {"field": "pop"}
                }),
            )
            .unwrap();
        assert_eq!(res["succeeded"], 2);
        assert!(
            s.notices.iter().any(|n| n.text.contains(
                "'outputPattern' does not apply to 'summaryStatistics' (it names its outputs itself); 2 item(s) used their own names"
            )),
            "notices: {:?}",
            s.notices
        );

        // 2. Clean run without outputPattern: emits no notice
        let mut s_clean = Session::new(crate::Project::default());
        let res_clean = s_clean
            .run(
                "gp.batch",
                &json!({
                    "tool": "summaryStatistics",
                    "inputs": [p1.to_str().unwrap(), p2.to_str().unwrap()],
                    "params": {"field": "pop"}
                }),
            )
            .unwrap();
        assert_eq!(res_clean["succeeded"], 2);
        assert!(!s_clean.notices.iter().any(|n| n.text.contains("'outputPattern' does not apply")), "clean run must not emit notice");

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn batch_run_unrecognised_option_emits_notice() {
        let mut s = test_session();
        let mark = s.notice_mark();
        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "buffer",
                    "inputs": ["Cities"],
                    "outputpattern": "{input}_out",
                    "params": {"distance": 10}
                }),
            )
            .unwrap();
        assert_eq!(res["succeeded"], 1);
        let recent = s.notices_since(mark);
        assert!(recent.iter().any(|n| n.text.contains("1 unrecognised option ignored (outputpattern)")), "recent notices: {recent:?}");

        // Clean call emits no unrecognised option notice
        let mut s_clean = test_session();
        let mark_clean = s_clean.notice_mark();
        let res_clean = s_clean
            .run(
                "gp.batch",
                &json!({
                    "tool": "buffer",
                    "inputs": ["Cities"],
                    "outputPattern": "{input}_out",
                    "params": {"distance": 10}
                }),
            )
            .unwrap();
        assert_eq!(res_clean["succeeded"], 1);
        let recent_clean = s_clean.notices_since(mark_clean);
        assert!(
            !recent_clean.iter().any(|n| n.text.contains("unrecognised")),
            "clean call must not emit unrecognised option notice: {recent_clean:?}"
        );
    }

    #[test]
    fn batch_run_unrecognised_param_in_params_emits_notice() {
        let mut s = test_session();
        let mark = s.notice_mark();
        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "buffer",
                    "inputs": ["Cities"],
                    "params": {"distanc": 50, "distance": 10}
                }),
            )
            .unwrap();
        assert_eq!(res["succeeded"], 1);
        let recent = s.notices_since(mark);
        assert!(
            recent.iter().any(|n| n.text.contains("1 unrecognised parameter(s) ignored in 'params' (distanc)")),
            "recent notices: {recent:?}"
        );

        // Clean call emits no unrecognised notice
        let mut s_clean = test_session();
        let mark_clean = s_clean.notice_mark();
        let res_clean = s_clean
            .run(
                "gp.batch",
                &json!({
                    "tool": "buffer",
                    "inputs": ["Cities"],
                    "params": {"distance": 10}
                }),
            )
            .unwrap();
        assert_eq!(res_clean["succeeded"], 1);
        let recent_clean = s_clean.notices_since(mark_clean);
        assert!(
            !recent_clean.iter().any(|n| n.text.contains("unrecognised")),
            "clean call must not emit unrecognised notice: {recent_clean:?}"
        );
    }

    /// `gp.run`, a run started in the background and a model's step say which parameters a tool
    /// ignores (#2307), as `gp.batch` does: a misspelled `unit` would otherwise leave Buffer at its
    /// default, kilometers, without a word. The run itself is as before; a clean run says nothing;
    /// a batch says it once, its own way; `model.validate` lists it as a warning, which doesn't
    /// keep the model from running.
    #[test]
    fn a_tool_says_which_parameters_it_ignores() {
        let said = |s: &Session, mark: u64| -> Vec<String> {
            s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains(" ignores ")).collect()
        };
        let buffer = "Buffer ignores 'unit' (it reads input, distance, units, dissolve, output)";
        let mut s = test_session();
        let mark = s.notice_mark();
        s.run("gp.run", &json!({"tool": "buffer", "params": {"input": "Cities", "distance": 100, "unit": "Miles"}})).unwrap();
        assert_eq!(said(&s, mark), [buffer]);
        // The run is as before: the default units, which its own message names.
        assert!(s.notices_since(mark).iter().any(|n| n.text.contains("at 100 Kilometers")));
        let mark = s.notice_mark();
        s.run("gp.run", &json!({"tool": "buffer", "params": {"input": "Cities", "distance": 100, "units": "Miles"}})).unwrap();
        assert!(said(&s, mark).is_empty(), "{:?}", said(&s, mark));
        // The name the tool dialog puts beside a table's id (`input_name`) isn't taken for a stray;
        // `_name` beside a parameter that isn't a layer is.
        let buffer_spec = resolve_tool("buffer").unwrap();
        assert_eq!(ignored_params(buffer_spec, &json!({"input": 7, "distance": 1, "input_name": "Cities"})), None);
        // Beside a layer's name (a built-in tool reads digit text as one), or with no table id at
        // all, it's a stray: no tool reads it.
        for params in [
            json!({"input": "Cities", "distance": 1, "input_name": "Rivers"}),
            json!({"input": "7", "distance": 1, "input_name": "Rivers"}),
            json!({"distance": 1, "input_name": "Rivers"}),
        ] {
            let said = ignored_params(buffer_spec, &params).unwrap();
            assert!(said.starts_with("Buffer ignores 'input_name'"), "{said}");
        }
        let stray = ignored_params(buffer_spec, &json!({"input": "Cities", "distance": 1, "distance_name": "x"})).unwrap();
        assert!(stray.starts_with("Buffer ignores 'distance_name'"), "{stray}");
        // Many keys: the first five, sorted, each cut to 40 characters, then how many more.
        let mark = s.notice_mark();
        let long = "x".repeat(60);
        let mut params = json!({"input": "Cities", "distance": 1, "a": 1, "b": 1, "c": 1, "d": 1, "e": 1, "f": 1});
        params[&long] = json!(1);
        s.run("gp.run", &json!({"tool": "buffer", "params": params})).unwrap();
        let got = said(&s, mark);
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(got[0].starts_with("Buffer ignores 'a', 'b', 'c', 'd', 'e', 2 more"), "{got:?}");
        let mark = s.notice_mark();
        s.run("gp.run", &json!({"tool": "buffer", "params": {"input": "Cities", "distance": 1, &long: 1}})).unwrap();
        assert!(said(&s, mark)[0].contains(&format!("'{}…'", "x".repeat(40))), "{:?}", said(&s, mark));
        // A control character in a key reaches no terminal as it is.
        let mark = s.notice_mark();
        s.run("gp.run", &json!({"tool": "buffer", "params": {"input": "Cities", "distance": 1, "a\n\u{1b}[31mb": 1}})).unwrap();
        assert!(said(&s, mark)[0].starts_with("Buffer ignores 'a??[31mb'"), "{:?}", said(&s, mark));
        // A run refused for want of a parameter that was misspelled says which key it didn't read,
        // in its error: a failed command takes its warnings back.
        let e = s.run("gp.run", &json!({"tool": "clip", "params": {"input": "Cities", "clips": "Parks"}})).unwrap_err();
        assert!(e.ends_with("'Clip Features' is required (given 'clips', which Clip doesn't read)"), "{e}");
        // Any failed run says them, not only one missing a required parameter.
        let e = s
            .run("gp.run", &json!({"tool": "buffer", "params": {"input": "Cities", "distance": 1, "dissolve": "maybe", "unit": "Miles"}}))
            .unwrap_err();
        assert!(e.ends_with(" (given 'unit', which Buffer doesn't read)"), "{e}");
        assert_eq!(e.matches("doesn't read").count(), 1, "{e}");
        let e =
            s.run("gp.run", &json!({"tool": "buffer", "params": {"input": "No Such Layer", "distance": 1, "unit": "Miles"}})).unwrap_err();
        assert!(e.ends_with(" (given 'unit', which Buffer doesn't read)"), "{e}");
        // So does a model's step that fails for it.
        s.run("model.new", &json!({"name": "Clips", "steps": [{"tool": "clip", "params": {"input": "Cities", "clips": "Parks"}}]}))
            .unwrap();
        let e = s.run("model.run", &json!({"name": "Clips"})).unwrap_err();
        assert!(e.contains("(given 'clips', which Clip doesn't read)"), "{e}");
        assert_eq!(e.matches("'clips'").count(), 1, "said once: {e}");
        // A command that runs a tool for its own parameters says a stray key once, as a command.
        let mark = s.notice_mark();
        s.run("gp.spatialJoin", &json!({"target": "Cities", "join": "Parks", "prefx": "j_"})).unwrap();
        let got = said(&s, mark);
        assert!(got.len() == 1 && got[0].starts_with("gp.spatialJoin ignores 'prefx'"), "{got:?}");
        // It declares every key its tool reads, so those aren't taken for strays.
        let mark = s.notice_mark();
        let join = json!({"target": "Cities", "join": "Parks", "match": "Within a distance", "distance": 5000, "units": "Miles", "distanceField": "d"});
        s.run("gp.spatialJoin", &join).unwrap();
        assert!(said(&s, mark).is_empty(), "{:?}", said(&s, mark));
        for (cmd, tool) in [("gp.spatialJoin", "spatialJoin"), ("gp.zonalStats", "zonalStats"), ("lidar.grid", "lidarGrid")] {
            let command = s.registry.get(cmd).and_then(|c| c.param_keys()).unwrap();
            let tool = resolve_tool(tool).unwrap();
            let missing: Vec<&str> = tool.params.iter().map(|p| p.name).filter(|k| !command.contains(k)).collect();
            assert!(missing.is_empty(), "{cmd} doesn't declare {missing:?}");
        }
        // Zonal Statistics reads its raster only as `raster`: a run given the old `layer` is
        // refused, and the error names the key it was given.
        let e = s.run("gp.run", &json!({"tool": "zonalStats", "params": {"layer": "Cities", "polygons": "Parks"}})).unwrap_err();
        assert!(e.ends_with("'Input Raster' is required (given 'layer', which Zonal Statistics doesn't read)"), "{e}");
        // A run started in the background says it too, before its work.
        let mark = s.notice_mark();
        let _run = tool_start(&mut s, "buffer", &json!({"input": "Cities", "distance": 100, "unit": "Miles"})).unwrap();
        assert_eq!(said(&s, mark), [buffer]);
        // A batch says it once, its own way, not once per item as well.
        let mark = s.notice_mark();
        s.run("gp.batch", &json!({"tool": "buffer", "inputs": ["Cities"], "params": {"distance": 10, "unit": "Miles"}})).unwrap();
        assert!(said(&s, mark).is_empty(), "{:?}", said(&s, mark));
        assert!(s.notices_since(mark).iter().any(|n| n.text.contains("unrecognised parameter(s) ignored in 'params' (unit)")));
        // A model: validate warns without refusing it, and its step says it as it runs.
        let step = |p: Value| json!({"name": "Typo", "steps": [{"tool": "buffer", "params": p}]});
        s.run("model.new", &step(json!({"input": "Cities", "distance": 100, "unit": "Miles"}))).unwrap();
        let v = s.run("model.validate", &json!({"name": "Typo"})).unwrap();
        assert_eq!(v["ok"], true, "{v}");
        let warnings = v["warnings"].as_array().unwrap();
        assert_eq!(warnings.len(), 1, "{v}");
        assert_eq!((warnings[0]["code"].as_str(), warnings[0]["message"].as_str()), (Some("unknown-param"), Some(buffer)), "{v}");
        let mark = s.notice_mark();
        s.run("model.run", &json!({"name": "Typo"})).unwrap();
        assert_eq!(said(&s, mark), [buffer]);
        s.run("model.new", &json!({"name": "Clean", "steps": [{"tool": "buffer", "params": {"input": "Cities", "distance": 100}}]}))
            .unwrap();
        let v = s.run("model.validate", &json!({"name": "Clean"})).unwrap();
        assert_eq!(v["warnings"], json!([]), "{v}");
    }

    /// A model saved as steps says each kind of ignored parameter once for its run, with the
    /// steps that give it, and a failed run carries it in its error instead of a notice that
    /// would go back with the run's changes.
    #[test]
    fn a_model_of_steps_says_ignored_parameters_once() {
        let said = |s: &Session, mark: u64| -> Vec<String> {
            s.notices_since(mark).iter().filter(|n| !n.error).map(|n| n.text.clone()).filter(|t| t.contains(" ignores ")).collect()
        };
        let buffer = "Buffer ignores 'unit' (it reads input, distance, units, dissolve, output)";
        let mut s = test_session();
        let twice = json!([
            {"tool": "buffer", "params": {"input": "Cities", "distance": 100, "unit": "Miles"}},
            {"tool": "buffer", "params": {"input": "%1", "distance": 10, "unit": "Miles"}}
        ]);
        s.run("model.new", &json!({"name": "Twice", "steps": twice})).unwrap();
        let mark = s.notice_mark();
        s.run("model.run", &json!({"name": "Twice"})).unwrap();
        assert_eq!(said(&s, mark), [format!("{buffer} (in 2 steps)")]);
        // A failing step after an ignoring one: the error carries the warning, and no warning
        // is left behind for the run that failed (its error is posted as one, as any is).
        let stops = json!([
            {"tool": "buffer", "params": {"input": "Cities", "distance": 100, "unit": "Miles"}},
            {"tool": "buffer", "params": {"distance": 10}}
        ]);
        s.run("model.new", &json!({"name": "Stops", "steps": stops})).unwrap();
        let mark = s.notice_mark();
        let e = s.run("model.run", &json!({"name": "Stops"})).unwrap_err();
        assert!(e.starts_with("[error.missing-parameter] step 2 (buffer)"), "{e}");
        assert!(e.ends_with(&format!("; {buffer}")), "{e}");
        assert!(said(&s, mark).is_empty(), "{:?}", said(&s, mark));
    }

    #[test]
    fn batch_run_params_batch_param_overwritten_notified() {
        let mut s = test_session();
        let mark = s.notice_mark();
        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "buffer",
                    "inputs": ["Cities"],
                    "params": {"input": "Parks", "distance": 10}
                }),
            )
            .unwrap();
        assert_eq!(res["succeeded"], 1);
        let recent = s.notices_since(mark);
        assert!(
            recent.iter().any(|n| n.text.contains("gp.batch: 'params.input' is replaced by the batch inputs")),
            "recent notices: {recent:?}"
        );

        // Clean call without batch_param in params gives no replacement notice
        let mut s_clean = test_session();
        let mark_clean = s_clean.notice_mark();
        let res_clean = s_clean
            .run(
                "gp.batch",
                &json!({
                    "tool": "buffer",
                    "inputs": ["Cities"],
                    "params": {"distance": 10}
                }),
            )
            .unwrap();
        assert_eq!(res_clean["succeeded"], 1);
        let recent_clean = s_clean.notices_since(mark_clean);
        assert!(
            !recent_clean.iter().any(|n| n.text.contains("is replaced by the batch inputs")),
            "clean call must not emit replacement notice: {recent_clean:?}"
        );
    }

    #[test]
    fn batch_run_alias_precedence_emits_notice() {
        let mut s = test_session();

        // Both param and batch_param
        let mark1 = s.notice_mark();
        let res1 = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "buffer",
                    "inputs": ["Cities"],
                    "param": "input",
                    "batch_param": "input",
                    "params": {"distance": 10}
                }),
            )
            .unwrap();
        assert_eq!(res1["succeeded"], 1);
        let recent1 = s.notices_since(mark1);
        assert!(
            recent1.iter().any(|n| n.text.contains("gp.batch: 'batch_param' ignored because 'param' is set")),
            "expected notice for dropped batch_param: {recent1:?}"
        );

        // Clean call with only param
        let mut s_clean1 = test_session();
        let mark_clean1 = s_clean1.notice_mark();
        let res_clean1 = s_clean1
            .run(
                "gp.batch",
                &json!({
                    "tool": "buffer",
                    "inputs": ["Cities"],
                    "param": "input",
                    "params": {"distance": 10}
                }),
            )
            .unwrap();
        assert_eq!(res_clean1["succeeded"], 1);
        let recent_clean1 = s_clean1.notices_since(mark_clean1);
        assert!(
            !recent_clean1.iter().any(|n| n.text.contains("ignored because")),
            "clean call must not emit dropped alias notice: {recent_clean1:?}"
        );

        // Both outputPattern and output_pattern
        let mut s2 = test_session();
        let mark2 = s2.notice_mark();
        let res2 = s2
            .run(
                "gp.batch",
                &json!({
                    "tool": "buffer",
                    "inputs": ["Cities"],
                    "outputPattern": "{input}_pat1",
                    "output_pattern": "{input}_pat2",
                    "params": {"distance": 10}
                }),
            )
            .unwrap();
        assert_eq!(res2["succeeded"], 1);
        let recent2 = s2.notices_since(mark2);
        assert!(
            recent2.iter().any(|n| n.text.contains("gp.batch: 'output_pattern' ignored because 'outputPattern' is set")),
            "expected notice for dropped output_pattern: {recent2:?}"
        );

        // Clean call with only outputPattern
        let mut s_clean2 = test_session();
        let mark_clean2 = s_clean2.notice_mark();
        let res_clean2 = s_clean2
            .run(
                "gp.batch",
                &json!({
                    "tool": "buffer",
                    "inputs": ["Cities"],
                    "outputPattern": "{input}_pat1",
                    "params": {"distance": 10}
                }),
            )
            .unwrap();
        assert_eq!(res_clean2["succeeded"], 1);
        let recent_clean2 = s_clean2.notices_since(mark_clean2);
        assert!(
            !recent_clean2.iter().any(|n| n.text.contains("ignored because")),
            "clean call must not emit dropped alias notice: {recent_clean2:?}"
        );
    }

    #[test]
    fn batch_run_join_field_aliases_accepted_without_unrecognised_notice() {
        let mut s = Session::new(crate::Project::default());
        let mut ds_target = Dataset::new(
            "Tracts",
            rustgis_data::GeometryType::Point,
            vec![rustgis_data::Field::new("GEOID", rustgis_data::FieldType::Text)],
        );
        ds_target.push_next(
            Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(0.0, 0.0))),
            vec![rustgis_data::Value::Text("01".into())],
        );
        s.map_mut().add_layer(rustgis_map::Layer::new(0, ds_target));

        let mut ds_join =
            Dataset::new("Census", rustgis_data::GeometryType::None, vec![rustgis_data::Field::new("FIPS", rustgis_data::FieldType::Text)]);
        ds_join.push_next(None, vec![rustgis_data::Value::Text("01".into())]);
        s.project.add_table(ds_join);

        let mark = s.notice_mark();
        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "joinField",
                    "inputs": ["Tracts"],
                    "params": {
                        "target_field": "GEOID",
                        "join_table": "Census",
                        "join_field": "FIPS",
                        "duplicate_strategy": "First"
                    }
                }),
            )
            .unwrap();
        assert_eq!(res["succeeded"], 1);
        let recent = s.notices_since(mark);
        assert!(
            !recent.iter().any(|n| n.text.contains("unrecognised")),
            "joinField aliases must not emit unrecognised parameter notice: {recent:?}"
        );
    }

    #[test]
    fn batch_input_takes_precedence_over_a_static_alias() {
        let mut s = Session::new(crate::Project::default());
        for (i, name) in ["Tracts", "Blocks", "Other"].into_iter().enumerate() {
            let mut ds = Dataset::new(
                name,
                rustgis_data::GeometryType::Point,
                vec![rustgis_data::Field::new("GEOID", rustgis_data::FieldType::Text)],
            );
            ds.push_next(
                Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(0.0, 0.0))),
                vec![rustgis_data::Value::Text("01".into())],
            );
            s.map_mut().add_layer(rustgis_map::Layer::new(i as u32, ds));
        }
        let mut join =
            Dataset::new("Census", rustgis_data::GeometryType::None, vec![rustgis_data::Field::new("FIPS", rustgis_data::FieldType::Text)]);
        join.push_next(None, vec![rustgis_data::Value::Text("01".into())]);
        s.project.add_table(join);
        let before = s.project.gp_history.len();
        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "joinField",
                    "inputs": ["Tracts", "Blocks"],
                    "param": "target_layer",
                    // `input` names Join Field's target too: it must not stand in for each batch input,
                    // nor its dialog-given name (`input_name`) stay beside each.
                    "params": {"input": "Other", "input_name": "Other", "targetField": "GEOID", "joinTable": "Census", "joinField": "FIPS"}
                }),
            )
            .unwrap();
        assert_eq!(res["succeeded"], 2, "{res}");
        let targets: Vec<_> = s.project.gp_history[before..].iter().map(|r| r.params["target_layer"].clone()).collect();
        assert_eq!(targets, [json!("Tracts"), json!("Blocks")]);
        assert!(s.project.gp_history[before..].iter().all(|r| r.params.get("input").is_none() && r.params.get("input_name").is_none()));
        let other = s.map().layer_by_name("Other").unwrap();
        assert!(!other.dataset.fields.iter().any(|f| f.name == "FIPS"), "the static alias's layer was joined");
    }

    #[test]
    fn batch_item_whose_input_cant_be_read_is_kept_in_the_history() {
        let mut s = test_session();
        let before = s.project.gp_history.len();
        // A name that is neither a layer, a table nor a file: the tool's input can't be mapped.
        let params = json!({"input": 7, "input_name": "Old", "distance": 1});
        let res = s.run("gp.batch", &json!({"tool": "buffer", "inputs": ["Cities", "Nowhere"], "params": params})).unwrap();
        assert_eq!(res["failed"], 1, "{res}");
        let failed: Vec<_> = s.project.gp_history[before..].iter().filter(|r| !r.ok).collect();
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].params["input"], "Nowhere");
        // It doesn't keep the tool dialog's name of the table it replaced either.
        assert!(failed[0].params.get("input_name").is_none(), "{:?}", failed[0].params);
    }

    #[test]
    fn a_batch_over_too_many_inputs_is_refused() {
        let mut s = test_session();
        let inputs = vec![json!("Cities"); super::MAX_BATCH_ITEMS + 1];
        let before = s.map().layers.len();
        let err = s.run("gp.batch", &json!({"tool": "buffer", "inputs": inputs, "params": {"distance": 1}})).unwrap_err();
        assert!(err.contains(&format!("{} inputs", super::MAX_BATCH_ITEMS + 1)), "{err}");
        assert_eq!(s.map().layers.len(), before, "nothing ran");
    }

    #[test]
    fn a_batch_at_the_input_limit_is_accepted() {
        let mut s = test_session();
        let control = rustgis_analysis::control::Control::new();
        control.cancel();
        let inputs = vec![json!("Cities"); super::MAX_BATCH_ITEMS];
        let res = super::run_batch_with(&mut s, &json!({"tool": "buffer", "inputs": inputs, "params": {"distance": 1}}), &control).unwrap();
        assert_eq!(res["total"], super::MAX_BATCH_ITEMS);
        assert_eq!(res["cancelled"], true);
    }

    #[test]
    fn a_folder_over_the_limit_is_refused_before_any_item_runs() {
        let dir = std::env::temp_dir().join(format!("rustgis-batch-limit-{}-{}", std::process::id(), now_ms()));
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..=super::MAX_BATCH_ITEMS {
            std::fs::write(dir.join(format!("{i}.csv")), "x,y\n").unwrap();
        }
        let mut s = test_session();
        let layers = s.map().layers.len();
        let history = s.project.gp_history.len();
        let res = s.run("gp.batch", &json!({"tool": "buffer", "folder": dir, "params": {"distance": 1}}));
        let _ = std::fs::remove_dir_all(&dir);
        let err = res.unwrap_err();
        assert!(err.contains(&format!("more than {} supported files", super::MAX_BATCH_ITEMS)), "{err}");
        assert_eq!(s.map().layers.len(), layers, "no item ran");
        assert_eq!(s.project.gp_history.len(), history, "no item was attempted");
    }

    #[test]
    fn a_folder_of_other_and_orphan_sidecar_files_runs_its_data_files() {
        let dir = std::env::temp_dir().join(format!("rustgis-batch-other-{}-{}", std::process::id(), now_ms()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("pts.csv"), "x,y\n1,2\n").unwrap();
        // Text files, `.xml` files that aren't `<name>.shp.xml` and `.dbf` files with no `.shp`
        // are none of them sidecars of a file the batch runs.
        for i in 0..50 {
            for ext in ["txt", "xml", "dbf"] {
                std::fs::write(dir.join(format!("{i}.{ext}")), "").unwrap();
            }
        }
        let mut s = test_session();
        let res = s.run("gp.batch", &json!({"tool": "buffer", "folder": dir, "params": {"distance": 1}}));
        let _ = std::fs::remove_dir_all(&dir);
        let res = res.unwrap();
        assert_eq!(res["total"], 1, "{res}");
        assert!(s.notices.iter().any(|n| n.text.contains("150 unsupported files skipped")), "{:?}", s.notices);
    }

    #[test]
    fn a_static_alias_dropped_from_each_item_is_reported() {
        let mut s = Session::new(crate::Project::default());
        let mut ds = Dataset::new(
            "Tracts",
            rustgis_data::GeometryType::Point,
            vec![rustgis_data::Field::new("GEOID", rustgis_data::FieldType::Text)],
        );
        ds.push_next(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(0.0, 0.0))), vec![rustgis_data::Value::Text("01".into())]);
        s.map_mut().add_layer(rustgis_map::Layer::new(0, ds));
        let mut join =
            Dataset::new("Census", rustgis_data::GeometryType::None, vec![rustgis_data::Field::new("FIPS", rustgis_data::FieldType::Text)]);
        join.push_next(None, vec![rustgis_data::Value::Text("01".into())]);
        s.project.add_table(join);
        let shared = json!({"targetField": "GEOID", "joinTable": "Census", "joinField": "FIPS"});
        let mark = s.notice_mark();
        s.run("gp.batch", &json!({"tool": "joinField", "inputs": ["Tracts"], "params": shared})).unwrap();
        assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("other name(s)")), "a clean run says nothing");
        let mut with_alias = shared.clone();
        with_alias["input"] = json!("Tracts");
        let mark = s.notice_mark();
        s.run("gp.batch", &json!({"tool": "joinField", "inputs": ["Tracts"], "params": with_alias})).unwrap();
        assert!(
            s.notices_since(mark)
                .iter()
                .any(|n| n.text.contains("1 other name(s) for 'target' in 'params' replaced by the batch inputs (input)")),
            "{:?}",
            s.notices_since(mark)
        );
    }

    #[test]
    fn blank_folder_beside_inputs_is_not_reported() {
        let mut s = test_session();
        let mark = s.notice_mark();
        s.run("gp.batch", &json!({"tool": "buffer", "inputs": ["Cities"], "folder": "  ", "params": {"distance": 1}})).unwrap();
        assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("both 'inputs' and 'folder'")));
    }

    #[test]
    fn batch_run_failed_item_does_not_reserve_output_name() {
        let root = std::env::temp_dir().join(format!(
            "rustgis_batch_test_fail_name_{}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();

        let dir1 = root.join("bad");
        let dir2 = root.join("good");
        std::fs::create_dir_all(&dir1).unwrap();
        std::fs::create_dir_all(&dir2).unwrap();

        let f1 = dir1.join("sample.geojson");
        let f2 = dir2.join("sample.geojson");
        std::fs::write(&f1, "not-valid-json").unwrap();
        std::fs::write(&f2, r#"{"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[1.0,2.0]},"properties":{}}]}"#).unwrap();

        let mut s = Session::new(crate::Project::default());
        let mark = s.notice_mark();
        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "buffer",
                    "inputs": [f1.display().to_string(), f2.display().to_string()],
                    "params": {"distance": 10}
                }),
            )
            .unwrap();

        assert_eq!(res["failed"], 1);
        assert_eq!(res["succeeded"], 1);
        let outputs = res["outputs"].as_array().unwrap();
        assert_eq!(outputs.len(), 1);
        assert_eq!(outputs[0].as_str().unwrap(), "sample_buffer");
        let notices = s.notices_since(mark);
        assert!(!notices.iter().any(|n| n.text.contains("collided and were renamed")));

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn batch_run_shapefile_with_sidecars_not_counted_as_unsupported() {
        let root = std::env::temp_dir().join(format!(
            "rustgis_batch_test_sidecars_{}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();

        write_test_shapefile(&root.join("test.shp"));

        let mut s = Session::new(crate::Project::default());
        let mark = s.notice_mark();
        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "buffer",
                    "folder": root.display().to_string(),
                    "params": {"distance": 10}
                }),
            )
            .unwrap();
        assert_eq!(res["total"], 1);
        let notices = s.notices_since(mark);
        assert!(
            !notices.iter().any(|n| n.text.contains("unsupported files skipped")),
            "shapefile companion files must not be reported as unsupported: {notices:?}"
        );

        std::fs::write(root.join("notes.txt"), b"some notes").unwrap();
        let mut s2 = Session::new(crate::Project::default());
        let mark2 = s2.notice_mark();
        let res2 = s2
            .run(
                "gp.batch",
                &json!({
                    "tool": "buffer",
                    "folder": root.display().to_string(),
                    "params": {"distance": 10}
                }),
            )
            .unwrap();
        assert_eq!(res2["total"], 1);
        let notices2 = s2.notices_since(mark2);
        assert!(
            notices2.iter().any(|n| n.text.contains("1 unsupported files skipped")),
            "exactly 1 unsupported file (notes.txt) should be reported: {notices2:?}"
        );

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn batch_run_tool_messages_notices_since_not_desynced() {
        let mut s = test_session();
        s.notify("Prior notification before batch", false);
        let mark = s.notice_mark();

        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "buffer",
                    "inputs": ["Cities", "Parks"],
                    "params": {"distance": 10}
                }),
            )
            .unwrap();

        assert_eq!(res["succeeded"], 2);
        let recent = s.notices_since(mark);
        assert!(!recent.iter().any(|t| t.text.contains("Prior notification")));
        assert!(recent.iter().any(|t| t.text.contains("2 item(s) reported messages (Buffer: 1 features at 10 Kilometers (×2))")));
    }

    #[test]
    fn batch_run_wildcard_skips_raster_with_notice() {
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let raster = Raster::new(
            "Elevation",
            2,
            2,
            vec![vec![0.0, 1.0, 2.0, 3.0]],
            GeoTransform { origin_x: 0.0, origin_y: 0.0, pixel_width: 1.0, pixel_height: -1.0 },
            Crs::LonLat,
            None,
            ColorHint::Gray,
            "Float32",
        )
        .unwrap();

        let mut s = test_session();
        s.map_mut().add_raster("Elevation", rustgis_map::RasterLayer::from_path(raster, "test.tif"));

        let mark = s.notice_mark();
        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "buffer",
                    "inputs": "*",
                    "params": {"distance": 10}
                }),
            )
            .unwrap();

        assert_eq!(res["succeeded"], 2);
        let notices = s.notices_since(mark);
        assert!(notices.iter().any(|n| n.text.contains("1 raster layer(s) left out of '*' (it runs vector layers)")));

        let mut s2 = test_session();
        let mark2 = s2.notice_mark();
        let _ = s2
            .run(
                "gp.batch",
                &json!({
                    "tool": "buffer",
                    "inputs": "*",
                    "params": {"distance": 10}
                }),
            )
            .unwrap();
        let notices2 = s2.notices_since(mark2);
        assert!(!notices2.iter().any(|n| n.text.contains("raster layer(s)")));
    }

    #[test]
    fn batch_run_wildcard_with_folder_on_raster_only_map_returns_wildcard_error_and_reads_no_files() {
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let raster = Raster::new(
            "Elevation",
            2,
            2,
            vec![vec![0.0, 1.0, 2.0, 3.0]],
            GeoTransform { origin_x: 0.0, origin_y: 0.0, pixel_width: 1.0, pixel_height: -1.0 },
            Crs::LonLat,
            None,
            ColorHint::Gray,
            "Float32",
        )
        .unwrap();

        let root = std::env::temp_dir().join(format!(
            "rustgis_batch_test_wc_folder_{}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();

        let dummy_file = root.join("should_not_run.geojson");
        std::fs::write(&dummy_file, b"{}").unwrap();

        let mut s = Session::new(crate::Project::default());
        s.map_mut().add_raster("Elevation", rustgis_map::RasterLayer::from_path(raster, "test.tif"));

        let control = std::sync::Arc::new(rustgis_analysis::control::Control::new());
        let res = run_batch_with(
            &mut s,
            &json!({
                "tool": "buffer",
                "inputs": "*",
                "folder": root.display().to_string(),
                "params": {"distance": 10}
            }),
            &control,
        );

        let err = res.unwrap_err();
        assert!(err.contains("'*' matched no vector layers on the active map"));
        assert!(s.notices.iter().any(|n| n.text.contains("both 'inputs' and 'folder' were provided")));
        assert!(s.notices.iter().any(|n| n.text.contains("1 raster layer(s) left out of '*'")));
        assert!(s.project.gp_history.is_empty(), "must read no files and run no tools");
        assert_eq!(s.map().layers.len(), 1, "no layers added");

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn batch_run_active_layer_preserved_on_selection_and_update() {
        let root = std::env::temp_dir().join(format!(
            "rustgis_batch_test_act_sel_{}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();

        let f1 = root.join("items.geojson");
        let sample_geojson = r#"{"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Polygon","coordinates":[[[0.0,0.0],[1.0,0.0],[1.0,1.0],[0.0,1.0],[0.0,0.0]]]},"properties":{"val":10}}]}"#;
        std::fs::write(&f1, sample_geojson).unwrap();

        let mut s = test_session();
        s.active_layer = Some(1); // "Parks" is active

        let res_sel = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "selectByAttributes",
                    "inputs": [f1.display().to_string()],
                    "params": {"where": "val > 5"}
                }),
            )
            .unwrap();
        assert_eq!(res_sel["succeeded"], 1);
        assert_eq!(s.active_layer, Some(1), "active layer must remain Parks after selectByAttributes");

        let res_upd = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "calculateGeometry",
                    "inputs": [f1.display().to_string()]
                }),
            )
            .unwrap();
        assert_eq!(res_upd["succeeded"], 1);
        assert_eq!(s.active_layer, Some(1), "active layer must remain Parks after calculateGeometry");

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn batch_run_wildcard_on_empty_map_returns_specific_error() {
        let mut s = Session::new(crate::Project::default());
        let res = s.run(
            "gp.batch",
            &json!({
                "tool": "buffer",
                "inputs": "*",
                "params": {"distance": 10}
            }),
        );
        assert_eq!(res.unwrap_err(), "'*' matched no vector layers on the active map; add a vector layer or name the inputs");
    }

    #[test]
    fn batch_run_preserves_layer_name_with_surrounding_whitespace() {
        let mut s = Session::new(crate::Project::default());
        let mut ds1 = Dataset::new(" Cities ", rustgis_data::GeometryType::Point, Vec::new());
        ds1.push_next(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(10.0, 20.0))), Vec::new());
        s.map_mut().add_layer(rustgis_map::Layer::new(0, ds1));

        let mut ds2 = Dataset::new("Cities", rustgis_data::GeometryType::Point, Vec::new());
        ds2.push_next(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(30.0, 40.0))), Vec::new());
        s.map_mut().add_layer(rustgis_map::Layer::new(1, ds2));

        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "buffer",
                    "inputs": [" Cities "],
                    "params": {"distance": 10}
                }),
            )
            .unwrap();

        assert_eq!(res["succeeded"], 1);
        let outputs = res["outputs"].as_array().unwrap();
        assert_eq!(outputs[0], "Cities _buffer");
        let out_layer = s.map().layer_by_name("Cities _buffer").unwrap();
        let extent = out_layer.dataset.extent();
        assert!(extent.contains(rustgis_geom::Coord::new(10.0, 20.0)));
        assert!(!extent.contains(rustgis_geom::Coord::new(30.0, 40.0)));
    }

    #[test]
    fn batch_run_trimmed_file_path_emits_notice() {
        let root = std::env::temp_dir().join(format!(
            "rustgis_batch_test_trim_{}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();

        let f1 = root.join("cities.geojson");
        let sample_geojson = r#"{"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[1.0,2.0]},"properties":{}}]}"#;
        std::fs::write(&f1, sample_geojson).unwrap();

        let mut s = Session::new(crate::Project::default());
        let padded = format!("  {}  ", f1.display());
        let mark = s.notice_mark();
        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "buffer",
                    "inputs": [padded],
                    "params": {"distance": 10}
                }),
            )
            .unwrap();

        assert_eq!(res["succeeded"], 1);
        let outputs = res["outputs"].as_array().unwrap();
        assert_eq!(outputs[0], "cities_buffer");
        let notices = s.notices_since(mark);
        assert!(notices.iter().any(|n| n.text.contains("1 file path(s) trimmed of surrounding whitespace")));

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn batch_run_empty_folder_returns_specific_error() {
        let root = std::env::temp_dir().join(format!(
            "rustgis_batch_test_empty_folder_{}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();

        let mut s = Session::new(crate::Project::default());
        let res = s.run(
            "gp.batch",
            &json!({
                "tool": "convexHull",
                "folder": root.display().to_string()
            }),
        );
        assert_eq!(res.unwrap_err(), format!("folder '{}' has no supported vector files", root.display()));

        let res_blank = s.run(
            "gp.batch",
            &json!({
                "tool": "convexHull",
                "folder": "   "
            }),
        );
        assert_eq!(
            res_blank.unwrap_err(),
            "no inputs provided (specify 'inputs' as an array of layers/paths, '*' for all layers, or 'folder' as a directory path)"
        );

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn batch_run_file_input_named_like_dataset_records_gp_batch_in_history() {
        let root = std::env::temp_dir().join(format!(
            "rustgis_batch_test_samename_{}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();

        let f1 = root.join("cities.geojson");
        let sample_geojson = r#"{"type":"FeatureCollection","name":"cities.geojson","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[1.0,2.0]},"properties":{}}]}"#;
        std::fs::write(&f1, sample_geojson).unwrap();

        let mut s = Session::new(crate::Project::default());
        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "buffer",
                    "inputs": [f1.display().to_string()],
                    "params": {"distance": 10}
                }),
            )
            .unwrap();

        assert_eq!(res["succeeded"], 1);
        let (replay_cmd, _) = crate::cmd::history::replay(s.project.gp_history.last().unwrap()).unwrap();
        assert_eq!(replay_cmd, "gp.batch");

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn batch_run_numeric_folder_notified_and_ignored() {
        let mut s = test_session();
        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "buffer",
                    "inputs": ["Cities"],
                    "folder": 123,
                    "params": {"distance": 10}
                }),
            )
            .unwrap();
        assert_eq!(res["succeeded"], 1);
        assert!(s.notices.iter().any(|n| n.text.contains("gp.batch: 'folder' must be a string, ignoring invalid value")));
        assert!(!s.notices.iter().any(|n| n.text.contains("both 'inputs' and 'folder' were provided")));
    }

    #[test]
    fn batch_run_all_failed_returns_error_with_failure_details() {
        let mut s = Session::new(crate::Project::default());
        let res = s.run(
            "gp.batch",
            &json!({
                "tool": "buffer",
                "inputs": ["NonExistentLayer1", "NonExistentLayer2"],
                "params": {"distance": 10}
            }),
        );
        let err = res.unwrap_err();
        assert!(err.contains("Batch 'buffer' failed"));
        assert!(err.contains("NonExistentLayer1"));
        assert!(err.contains("NonExistentLayer2"));
        assert!(s.notices.iter().any(|n| n.text.contains("2 failed (NonExistentLayer1, NonExistentLayer2)")));
    }

    #[test]
    fn batch_run_reader_warnings_aggregated_and_retained_in_history_and_result() {
        let root = std::env::temp_dir().join(format!(
            "rustgis_batch_test_reader_warn_{}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();

        let geojson_content = json!({
            "type": "FeatureCollection",
            "features": [{
                "type": "Feature",
                "geometry": {
                    "type": "Point",
                    "coordinates": [10.0, 20.0, 30.0, 7.0]
                },
                "properties": {"name": "Test"}
            }]
        })
        .to_string();

        let files: Vec<_> = (1..=4)
            .map(|i| {
                let p = root.join(format!("file_{i}.geojson"));
                std::fs::write(&p, &geojson_content).unwrap();
                p.display().to_string()
            })
            .collect();

        let mut s = Session::new(crate::Project::default());
        let mark = s.notice_mark();
        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "buffer",
                    "inputs": files,
                    "params": {"distance": 5}
                }),
            )
            .unwrap();

        assert_eq!(res["succeeded"], 4);
        assert_eq!(res["failed"], 0);

        // Result retained full diagnostics in "warnings"
        let warnings = res["warnings"].as_array().unwrap();
        assert_eq!(warnings.len(), 4);
        for (i, w) in warnings.iter().enumerate() {
            assert!(w["input"].as_str().unwrap().contains(&format!("file_{}", i + 1)));
            assert!(w["warning"].as_str().unwrap().contains("more numbers"));
        }

        // Notices aggregated into a single notice per warning kind without truncating later files
        // A loss of measures has its code, so it is said as one loss notice for the batch.
        let notice = s.notices_since(mark).iter().find(|n| n.text.contains("more numbers")).unwrap();
        assert_eq!(notice.loss(), Some(rustgis_data::loss::LossCode::DroppedZm));
        // Beside it, that Buffer's results don't have the heights read.
        assert!(notice.text.starts_with("gp.batch: 8 loss report(s) (Buffer: 1 feature(s) it read had Z or M values"), "{}", notice.text);
        assert!(notice.text.contains("(×4); 4 inputs ("), "{}", notice.text);
        assert_eq!(notice.text.matches("(×").count(), 1, "{}", notice.text);
        assert!(notice.text.contains("file_1.geojson"));
        assert!(notice.text.contains("file_2.geojson"));
        assert!(notice.text.contains("file_3.geojson"));
        assert!(notice.text.contains("file_4.geojson"));
        assert!(!notice.text.contains("and 1 more"));

        // History retains reader warnings for each run
        assert_eq!(s.project.gp_history.len(), 4);
        for record in &s.project.gp_history {
            assert!(record.ok);
            assert!(record.messages.iter().any(|m| m.contains("more numbers")));
        }

        // An input named twice is read, and its loss counted, twice.
        let mark = s.notice_mark();
        s.run("gp.batch", &json!({"tool": "buffer", "inputs": [&files[0], &files[0]], "params": {"distance": 5}})).unwrap();
        let twice = s.notices_since(mark).iter().find(|n| n.text.contains("more numbers")).unwrap().text.clone();
        assert!(twice.starts_with("gp.batch: 4 loss report(s) (Buffer: "), "{twice}");

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn batch_run_setup_failure_records_failed_history_and_attaches_reader_warnings() {
        let root = std::env::temp_dir().join(format!(
            "rustgis_batch_test_setup_fail_{}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();

        // f1 is inside extent [0, 0, 50, 50]
        let f1 = root.join("f1.geojson");
        let content_inside = json!({
            "type": "FeatureCollection",
            "features": [{
                "type": "Feature",
                "geometry": {
                    "type": "Point",
                    "coordinates": [10.0, 20.0, 30.0, 7.0]
                },
                "properties": {"name": "Inside"}
            }]
        })
        .to_string();
        std::fs::write(&f1, content_inside).unwrap();

        // f2 is outside extent [0, 0, 50, 50], with a latitude past the poles (a second reader warning)
        let f2 = root.join("f2.geojson");
        let content_outside = json!({
            "type": "FeatureCollection",
            "features": [{
                "type": "Feature",
                "geometry": {
                    "type": "Point",
                    "coordinates": [100.0, 100.0, 30.0, 7.0]
                },
                "properties": {"name": "Outside"}
            }]
        })
        .to_string();
        std::fs::write(&f2, content_outside).unwrap();

        let mut s = Session::new(crate::Project::default());
        s.project.gp_env.extent = Some(rustgis_geom::Extent::new(0.0, 0.0, 50.0, 50.0));

        let f1_str = f1.display().to_string();
        let f2_str = f2.display().to_string();

        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "buffer",
                    "inputs": [f1_str.clone(), f2_str.clone()],
                    "params": {"distance": 5}
                }),
            )
            .unwrap();

        assert_eq!(res["succeeded"], 1);
        assert_eq!(res["failed"], 1);

        // Result retained diagnostics for both
        let warnings = res["warnings"].as_array().unwrap();
        assert_eq!(warnings.len(), 3);
        assert!(warnings[0]["input"].as_str().unwrap().contains("f1.geojson"));
        for notice in ["more numbers", "latitude past ±90°"] {
            assert!(
                warnings.iter().any(|w| w["input"] == f2_str && w["warning"].as_str().is_some_and(|m| m.contains(notice))),
                "{notice}: {warnings:?}"
            );
        }

        let errors = res["errors"].as_array().unwrap();
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0]["input"], f2_str);
        assert!(errors[0]["error"].as_str().unwrap().contains("environment's extent"));

        // History: each run has its own GpRecord
        assert_eq!(s.project.gp_history.len(), 2);

        // f1 record
        let rec1 = &s.project.gp_history[0];
        assert!(rec1.ok);
        assert_eq!(rec1.params["input"], f1_str);
        assert!(rec1.messages.iter().any(|m| m.contains("more numbers")));
        assert!(!rec1.messages.iter().any(|m| m.contains("environment's extent")));

        // f2 record: created for setup failure, contains its own error and reader warning
        let rec2 = &s.project.gp_history[1];
        assert!(!rec2.ok);
        assert_eq!(rec2.params["input"], f2_str);
        assert!(rec2.messages.iter().any(|m| m.contains("environment's extent")));
        assert!(rec2.messages.iter().any(|m| m.contains("more numbers")));
        assert!(rec2.messages.iter().any(|m| m.contains("latitude past ±90°")));

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn run_missing_layer_returns_error_without_history_record() {
        let mut s = Session::new(crate::Project::default());
        let res = s.run(
            "gp.run",
            &json!({
                "tool": "buffer",
                "params": {"input": "NonExistentLayer", "distance": 10}
            }),
        );
        assert!(res.is_err());
        assert_eq!(s.project.gp_history.len(), 0);
    }

    #[test]
    fn batch_run_read_failure_preserves_output_pattern_in_history() {
        let root = std::env::temp_dir().join(format!(
            "rustgis_batch_test_read_fail_{}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();

        let good = root.join("good.geojson");
        let sample = r#"{"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[1.0,2.0]},"properties":{}}]}"#;
        std::fs::write(&good, sample).unwrap();

        let bad = root.join("bad.geojson");
        std::fs::write(&bad, "not-json").unwrap();

        let mut s = Session::new(crate::Project::default());
        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "buffer",
                    "inputs": [good.display().to_string(), bad.display().to_string()],
                    "outputPattern": "{input}_custom_buf",
                    "params": {"distance": 10}
                }),
            )
            .unwrap();

        assert_eq!(res["succeeded"], 1);
        assert_eq!(res["failed"], 1);

        assert_eq!(s.project.gp_history.len(), 2);
        let bad_rec = &s.project.gp_history[1];
        assert!(!bad_rec.ok);
        let (_, replay_params) = bad_rec.command.as_ref().unwrap();
        assert_eq!(replay_params["outputPattern"], "{input}_custom_buf");

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn batch_run_wildcard_skips_graphics_with_notice() {
        let mut s = Session::new(crate::Project::default());
        let mut ds_vec = Dataset::new("Rivers", rustgis_data::GeometryType::Point, Vec::new());
        ds_vec.push_next(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(10.0, 20.0))), Vec::new());
        s.map_mut().add_layer(rustgis_map::Layer::new(0, ds_vec));

        let mut ds_notes = Dataset::new("Notes", rustgis_data::GeometryType::Point, Vec::new());
        ds_notes.push_next(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(5.0, 5.0))), Vec::new());
        let mut notes_layer = rustgis_map::Layer::new(1, ds_notes);
        notes_layer.graphics = true;
        s.map_mut().add_layer(notes_layer);

        let mark = s.notice_mark();
        let res = s
            .run(
                "gp.batch",
                &json!({
                    "tool": "buffer",
                    "inputs": "*",
                    "params": {"distance": 5}
                }),
            )
            .unwrap();

        assert_eq!(res["succeeded"], 1);
        let outputs = res["outputs"].as_array().unwrap();
        assert_eq!(outputs.len(), 1);
        assert_eq!(outputs[0], "Rivers_buffer");
        let notices = s.notices_since(mark);
        assert!(notices.iter().any(|n| n.text.contains("1 graphics layer(s) left out of '*'")));

        let mut s_empty = Session::new(crate::Project::default());
        let ds_only_notes = Dataset::new("Notes", rustgis_data::GeometryType::Point, Vec::new());
        let mut notes_only_layer = rustgis_map::Layer::new(0, ds_only_notes);
        notes_only_layer.graphics = true;
        s_empty.map_mut().add_layer(notes_only_layer);
        let err = s_empty
            .run(
                "gp.batch",
                &json!({
                    "tool": "buffer",
                    "inputs": "*",
                    "params": {"distance": 5}
                }),
            )
            .unwrap_err();
        assert_eq!(err, "'*' matched no vector layers on the active map; add a vector layer or name the inputs");
    }
}

/// A project dataset chosen with the same precedence as the actual tool input provider.
pub(crate) enum ProjectInput<'a> {
    Layer(&'a rustgis_map::Layer),
    Table(&'a crate::project::Table),
}
impl<'a> ProjectInput<'a> {
    fn dataset(self) -> &'a Dataset {
        match self {
            Self::Layer(l) => &l.dataset,
            Self::Table(t) => &t.dataset,
        }
    }
}
pub(crate) fn project_input<'a>(
    map: &'a rustgis_map::Map,
    tables: &'a [crate::project::Table],
    name: &str,
    raster: bool,
) -> Option<ProjectInput<'a>> {
    map.layer_by_name(name).map(ProjectInput::Layer).or_else(|| {
        (!raster).then(|| crate::project::find_table(tables, name).and_then(|i| tables.get(i)).map(ProjectInput::Table)).flatten()
    })
}
/// Builtin VectorLayers reads absent map names as files before MapInputs' table fallback.
pub(crate) fn vector_file_input(spec: &rustgis_analysis::ToolSpec, map: &rustgis_map::Map, name: &str) -> bool {
    rustgis_analysis::TOOLS.iter().any(|t| std::ptr::eq(t, spec)) && map.layer_by_name(name).is_none()
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod replay_rollback_tests {
    use super::*;
    use rustgis_data::{Field, FieldType, Geometry, GeometryType, Value as Cell};
    fn prepare(s: &Session, params: &Value) -> Result<RanAheads, String> {
        let mut worker = Session::new(s.project.clone());
        worker.active_layer = s.active_layer;
        worker.opened = s.opened;
        worker.view_size = s.view_size;
        worker.set_extensions(s.extensions().clone());
        worker.tools_ahead = Some(Ahead::Recording(Vec::new()));
        worker.grids_ahead = Some(crate::image_grid::Ahead::Recording(Vec::new()));
        worker.run("script.run", params)?;
        Ok(ran_ahead(&mut worker))
    }
    #[test]
    fn annotation_grid_post_apply_replay_error_rolls_back_outputs_history_and_undo() {
        let mut s = Session::new(crate::Project::default());
        let mut samples = Dataset::new("Samples", GeometryType::Point, vec![Field::new("v", FieldType::Double)]);
        for (x, y, v) in [(0., 0., 1.), (2., 0., 2.), (0., 2., 3.), (2., 2., 4.)] {
            samples.push(Some(Geometry::Point(rustgis_geom::Coord::new(x, y))), vec![Cell::Float(v)]);
        }
        // Another layer first, so a rollback that forgets the chosen one would pick it instead.
        s.map_mut().add_dataset(Dataset::new("Other", GeometryType::Point, vec![]));
        let chosen = s.map_mut().add_dataset(samples);
        s.active_layer = Some(chosen);
        s.run("project.rename", &json!({"name":"Before"})).unwrap();
        s.run("project.rename", &json!({"name":"Future"})).unwrap();
        s.run("edit.undo", &json!({})).unwrap();
        s.mark_saved();
        let params = json!({"script":format!("gp.run {}\nraster.imageGrid {}", json!({"tool":"idwInterpolation","params":{"input":"Samples","field":"v","extent":"0,0,2,2","pixelSize":0.5,"output":"Surface"}}), json!({"layer":"Surface"}))});
        let before = serde_json::to_value(&s.project).unwrap();
        let history = (s.undo_depth(), s.undo_label(), s.redo_label(), s.dirty());
        let mut ran = prepare(&s, &params).unwrap();
        // Corrupt only the recorded output identity: the tool's input snapshot and actual
        // output still match, so replay accepts and applies it before binding fails.
        let Some(RanAhead::Tool(tool)) = ran.tools.first_mut() else { panic!("expected prepared tool") };
        tool.grid_outputs[0].name = "Injected output identity mismatch".into();
        s.statistics_need_read_ahead(true);
        let error = super::super::reads::taking(&mut s, "script.run", ran, |s| s.run("script.run", &params)).unwrap_err();
        assert!(error.contains("tool outputs changed"), "{error}");
        assert_eq!(s.tools_taken, 1, "the error must occur after the prepared tool was taken and applied");
        assert_eq!(serde_json::to_value(&s.project).unwrap(), before, "outputs and successful GP history must roll back");
        assert_eq!(s.active_layer, Some(chosen), "the layer chosen before the script must stay chosen");
        assert_eq!((s.undo_depth(), s.undo_label(), s.redo_label(), s.dirty()), history);
        assert!(s.map().layer_by_name("Surface").is_none());
        assert!(s.grids_ahead.is_none() && s.tools_ahead.is_none());
        s.run("edit.redo", &json!({})).unwrap();
        assert_eq!(s.project.name, "Future", "a failed replay must preserve the prior Redo entry");
        s.run("edit.undo", &json!({})).unwrap();
        let ran = prepare(&s, &params).unwrap();
        let answer = super::super::reads::taking(&mut s, "script.run", ran, |s| s.run("script.run", &params)).unwrap();
        assert_eq!(answer["ran"][1]["result"]["width"], 4);
        assert_eq!(s.map().layers.iter().filter(|layer| layer.name == "Surface").count(), 1);
        assert!(s.map().layer_by_name("Surface (2)").is_none());
        assert_eq!(s.undo_depth(), history.0 + 1);
        s.run("edit.undo", &json!({})).unwrap();
        // Undo deliberately bumps geometry revisions to invalidate rendering caches.
        assert!(s.map().layer_by_name("Surface").is_none());
        assert_eq!(s.map().layers.len(), 2);
        assert_eq!(serde_json::to_value(&s.map().layers[0].dataset).unwrap(), before["maps"][0]["layers"][0]["dataset"]);
        assert!(s.project.gp_history.is_empty());
        assert_eq!(s.undo_depth(), history.0);
    }

    /// A run made ahead keeps the credit of the layer as it was read (#5081), not one set since.
    #[test]
    fn a_run_made_ahead_keeps_the_credit_it_read() {
        let mut s = Session::new(crate::Project::default());
        let mut points = Dataset::new("Wells", GeometryType::Point, vec![Field::new("id", FieldType::Integer)]);
        points.push(Some(Geometry::Point(rustgis_geom::Coord::new(10.0, 40.0))), vec![Cell::Int(1)]);
        super::super::layer::add_dataset(&mut s, points);
        s.run("layer.credit", &json!({"layer": "Wells", "credit": "Agency A"})).unwrap();
        let script = "gp.run {\"tool\": \"buffer\", \"params\": {\"input\": \"Wells\", \"distance\": 1, \"output\": \"Made\"}}";
        let params = json!({"script": script});
        let ran = prepare(&s, &params).unwrap();
        s.run("layer.credit", &json!({"layer": "Wells", "credit": "Agency B"})).unwrap();
        super::super::reads::taking(&mut s, "script.run", ran, |s| s.run("script.run", &params)).unwrap();
        assert_eq!(s.tools_taken, 1);
        assert_eq!(s.map().layer_by_name("Made").unwrap().credit_shown(), Some("Agency A"));
    }
}

#[cfg(test)]
mod raster_input_tests {
    use super::*;

    /// A raster file a tool or a plugin makes in a local engineering drawing's run is kept when it
    /// holds the drawing's system, and refused when it has a place on the globe or names none
    /// (#1971).
    #[test]
    fn a_raster_file_made_from_an_engineering_drawing_keeps_its_system() {
        let s = Session::new(crate::Project::default());
        let tiff = |crs| {
            let gt = rustgis_data::raster::GeoTransform { origin_x: 0.0, origin_y: 2.0, pixel_width: 1.0, pixel_height: -1.0 };
            let gray = rustgis_data::raster::ColorHint::Gray;
            let r = rustgis_data::raster::Raster::new("r", 2, 2, vec![vec![1.0; 4]], gt, crs, None, gray, "Float32").unwrap();
            rustgis_data::raster::geotiff::write(&r, 0).unwrap()
        };
        let raster = |bytes: Vec<u8>| rustgis_analysis::ToolResult {
            findings: None,
            output: Output::Layers(vec![rustgis_analysis::OutputLayer::Raster {
                name: "Made".into(),
                file_name: "made.tif".into(),
                bytes,
            }]),
            messages: Vec::new(),
            losses: Vec::new(),
        };
        let inputs = map_inputs(&s, None, &json!({}), Tiled::File).unwrap();
        assert!(inputs.hold_results(&mut raster(tiff(Crs::LonLat))).is_ok());
        let inputs = MapInputs { engineering: Some("Section".into()), ..inputs };
        assert!(inputs.hold_results(&mut raster(tiff(Crs::Engineering))).is_ok());
        for placed in [tiff(Crs::LonLat), Vec::new()] {
            assert!(inputs.hold_results(&mut raster(placed)).unwrap_err().contains("Made would have one"));
        }
    }

    /// A tool's inputs name the project's standalone tables, which a tool naming tables of its own
    /// keeps off (#5183).
    #[test]
    fn a_tools_inputs_name_the_projects_tables() {
        let mut s = Session::new(Default::default());
        let table = rustgis_data::Dataset::new("glr report term", rustgis_data::GeometryType::None, Vec::new());
        s.project.put_table(table);
        let inputs = map_inputs(&s, None, &json!({}), Tiled::File).unwrap();
        assert_eq!(rustgis_analysis::Inputs::table_names(&inputs), ["glr report term"]);
    }

    #[test]
    fn lidar_grid_command_adds_both_models() {
        use rustgis_data::{Field, FieldType, Geometry, GeometryType, Value as Cell};
        let mut s = Session::new(crate::Project::default());
        let mut points = Dataset::new(
            "Cloud",
            GeometryType::Point,
            vec![Field::new("z", FieldType::Double), Field::new("classification", FieldType::Integer)],
        );
        points.held_in = rustgis_data::raster::Crs::Epsg(32618);
        points.crs = Some(points.held_in);
        points.push(Some(Geometry::Point(rustgis_geom::Coord::new(500000., 4500000.))), vec![Cell::Float(8.), Cell::Int(2)]);
        s.map_mut().add_dataset(points);
        s.run("lidar.grid", &json!({"input":"Cloud","cellSize":1,"radius":1})).unwrap();
        assert_eq!(s.map().layers.len(), 3);
        for name in ["Cloud_DTM", "Cloud_DSM"] {
            assert!(s.map().layer_by_name(name).unwrap().is_raster());
        }
    }

    /// A layer that is part of its file (a PDF's layer or page, a NetCDF variable: its subdataset)
    /// reaches a tool as its pixels: given the file, a tool reads it whole, the PDF's page 1 drawn
    /// whole instead of the layer (#3442). A layer that is the whole file is given as the file.
    #[test]
    fn a_layer_that_is_part_of_its_file_reaches_a_tool_as_its_pixels() {
        let mut s = Session::new(crate::Project::default());
        let gt = rustgis_data::raster::GeoTransform { origin_x: 0.0, origin_y: 2.0, pixel_width: 1.0, pixel_height: -1.0 };
        let raster = || {
            let gray = rustgis_data::raster::ColorHint::Gray;
            rustgis_data::raster::Raster::new("r", 2, 2, vec![vec![1.0; 4]], gt, Crs::LonLat, None, gray, "Float32").unwrap()
        };
        let bytes = Arc::new(b"%PDF-1.7".to_vec());
        let mut layers = Vec::new();
        for (id, sub) in [(0, None), (1, Some("1#Roads")), (2, Some("2"))] {
            let mut file = rustgis_map::raster::RasterLayer::from_path(raster(), "/maps/atlas.pdf");
            let mut upload = rustgis_map::raster::RasterLayer::from_shared(raster(), "atlas.pdf", bytes.clone());
            (file.subdataset, upload.subdataset) = (sub.map(str::to_string), sub.map(str::to_string));
            s.map_mut().add_layer(rustgis_map::Layer::new_raster(id, format!("file {id}"), file));
            s.map_mut().add_layer(rustgis_map::Layer::new_raster(id + 10, format!("upload {id}"), upload));
            layers.push((id, sub.is_none()));
        }
        // A NetCDF variable alike: a tool given the file would read its first variable.
        let mut variable = rustgis_map::raster::RasterLayer::from_path(raster(), "/data/clima.nc");
        variable.subdataset = Some("temperature".into());
        s.map_mut().add_layer(rustgis_map::Layer::new_raster(20, "temperature", variable));
        // A GrADS grid whose UNDEF cells are kept as values alike: a tool given the .ctl would
        // read them as no data (#3888); one that reads them as no data is given as the file.
        for (id, kept) in [(30, true), (31, false)] {
            let mut grads = rustgis_map::raster::RasterLayer::from_path(raster(), "/data/S1.ctl");
            grads.undef_kept = kept;
            s.map_mut().add_layer(rustgis_map::Layer::new_raster(id, format!("grads {id}"), grads));
        }
        let inputs = map_inputs(&s, None, &json!({}), Tiled::File).unwrap();
        assert!(inputs.raster("temperature").unwrap().path.is_none(), "a NetCDF variable");
        assert!(inputs.raster("grads 30").unwrap().path.is_none(), "UNDEF kept");
        assert_eq!(inputs.raster("grads 31").unwrap().path, Some("/data/S1.ctl"), "UNDEF as no data");
        for (id, whole) in layers {
            let file = inputs.raster(&format!("file {id}")).unwrap();
            let upload = inputs.raster(&format!("upload {id}")).unwrap();
            assert_eq!(file.path.is_some(), whole, "file {id}");
            assert_eq!(upload.embedded.is_some(), whole, "upload {id}");
            assert_eq!((file.raster.width, upload.raster.width), (2, 2));
        }
    }

    /// A tile export of a raster whose overview is still being read waits for it only where the
    /// run may wait: run where the window's thread would wait, it is refused at once instead.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_tile_export_on_the_window_thread_does_not_wait_for_an_overview() {
        let gt = rustgis_data::raster::GeoTransform { origin_x: 0.0, origin_y: 2.0, pixel_width: 1.0, pixel_height: -1.0 };
        let gray = rustgis_data::raster::ColorHint::Gray;
        let grid = rustgis_data::raster::Raster::new("grid", 1, 1, vec![vec![f32::NAN]], gt, Crs::LonLat, None, gray, "Float32").unwrap();
        let mut s = Session::new(crate::Project::default());
        s.in_place_wait = false;
        // Its overview never lands while the test runs.
        let layer = rustgis_map::raster::RasterLayer::opening_tiled("/data/preview.tif".into(), grid, false, |_| {});
        s.map_mut().add_raster("preview".to_string(), layer);
        let inputs = map_inputs(&s, None, &json!({}), Tiled::File).unwrap();
        let started = web_time::Instant::now();
        let refused = inputs.raster_to_pmtiles("preview", 0, 1, false, "preview.pmtiles").unwrap_err();
        assert!(refused.contains("preview: the raster overview is still being read"), "{refused}");
        assert!(started.elapsed() < std::time::Duration::from_secs(5), "waited {:?}", started.elapsed());
    }

    /// A suite tool stages a preview's file by its path while its overview is still being read,
    /// never its empty stand-in; a run that reads pixels is given nothing in its place.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_suite_tool_is_given_a_previews_file_by_its_path() {
        let gt = rustgis_data::raster::GeoTransform { origin_x: 0.0, origin_y: 2.0, pixel_width: 1.0, pixel_height: -1.0 };
        let gray = rustgis_data::raster::ColorHint::Gray;
        let grid = rustgis_data::raster::Raster::new("grid", 1, 1, vec![vec![f32::NAN]], gt, Crs::LonLat, None, gray, "Float32").unwrap();
        let mut s = Session::new(crate::Project::default());
        let layer = rustgis_map::raster::RasterLayer::opening_tiled("/data/preview.tif".into(), grid, false, |_| {});
        s.map_mut().add_raster("preview".to_string(), layer);
        let inputs = map_inputs(&s, None, &json!({}), Tiled::ByPath).unwrap();
        let staged = inputs.raster("preview").unwrap();
        assert_eq!(staged.path, Some("/data/preview.tif"));
        assert!(staged.header_only);
        let inputs = map_inputs(&s, None, &json!({}), Tiled::Overview).unwrap();
        assert!(inputs.raster("preview").is_none());
    }

    /// A raster layer named where a tool reads features or rows is refused, as a raster, and
    /// nothing is added: it isn't read as an empty table with no geometry (#4242). Each input of
    /// the tools the issue lists, and a raster whose pixels aren't read yet alike.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_raster_layer_given_where_a_tool_reads_features_is_refused() {
        let gt = rustgis_data::raster::GeoTransform { origin_x: 0.0, origin_y: 2.0, pixel_width: 1.0, pixel_height: -1.0 };
        let grid = || {
            let gray = rustgis_data::raster::ColorHint::Gray;
            rustgis_data::raster::Raster::new("grid", 2, 2, vec![vec![1.0; 4]], gt, Crs::LonLat, None, gray, "Float32").unwrap()
        };
        let mut s = Session::new(crate::Project::default());
        s.map_mut().add_raster("dem".to_string(), rustgis_map::raster::RasterLayer::from_path(grid(), "/data/dem.tif"));
        // Its overview never lands while the test runs: no pixels to give a tool.
        let preview = rustgis_map::raster::RasterLayer::opening_tiled("/data/preview.tif".into(), grid(), false, |_| {});
        s.map_mut().add_raster("preview".to_string(), preview);
        let mut points = Dataset::new("pts", rustgis_data::GeometryType::Point, Vec::new());
        points.push(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(0.5, 0.5))), Vec::new());
        s.map_mut().add_dataset(points);
        let cases = [
            ("buffer", json!({"input": "dem", "distance": 10}), "dem", "input"),
            ("buffer", json!({"input": "preview", "distance": 10}), "preview", "input"),
            ("featureToPoint", json!({"input": "dem"}), "dem", "input"),
            ("convexHull", json!({"input": "dem"}), "dem", "input"),
            ("exportFeatures", json!({"input": "dem"}), "dem", "input"),
            ("spatialJoin", json!({"target": "dem", "join": "pts"}), "dem", "target"),
            ("spatialJoin", json!({"target": "pts", "join": "dem"}), "dem", "join"),
            ("selectByLocation", json!({"input": "dem", "select": "pts"}), "dem", "input"),
            ("selectByLocation", json!({"input": "pts", "select": "dem"}), "dem", "select"),
            ("calculateGeometry", json!({"input": "dem"}), "dem", "input"),
            ("zonalStats", json!({"raster": "dem", "polygons": "dem"}), "dem", "polygons"),
            ("tabulateArea", json!({"raster": "dem", "zones": "dem", "zoneField": "id"}), "dem", "zones"),
            ("checkGeometry", json!({"input": "dem"}), "dem", "input"),
            ("erase", json!({"input": "dem", "erase": "pts"}), "dem", "input"),
            ("erase", json!({"input": "pts", "erase": "dem"}), "dem", "erase"),
        ];
        let layers = s.map().layers.len();
        for (tool, params, raster, key) in cases {
            let refused = s.run("gp.run", &json!({"tool": tool, "params": params})).unwrap_err();
            assert_eq!(refused, format!("'{raster}' is a raster layer, and '{key}' doesn't take rasters"), "{tool} {params}");
            assert_eq!(s.map().layers.len(), layers, "{tool} {params} added a layer");
        }
    }

    #[test]
    fn select_by_location_modes_relationships_and_counts() {
        use rustgis_data::{Field, FieldType, Geometry, GeometryType, Value as Cell};
        use rustgis_geom::Coord;
        let rect = |x0: f64, y0: f64, x1: f64, y1: f64| {
            Geometry::Polygon(vec![vec![vec![
                Coord::new(x0, y0),
                Coord::new(x1, y0),
                Coord::new(x1, y1),
                Coord::new(x0, y1),
                Coord::new(x0, y0),
            ]]])
        };
        let mut s = Session::new(crate::Project::default());
        let mut pts = Dataset::new("pts", GeometryType::Point, vec![Field::new("id", FieldType::Integer)]);
        // 0: (0.5, 0.5) in west; 1: (1.5, 0.5) in both; 2: (2.5, 0.5) in east; 3: (5.0, 5.0) outside both.
        for (i, (x, y)) in [(0.5, 0.5), (1.5, 0.5), (2.5, 0.5), (5.0, 5.0)].into_iter().enumerate() {
            pts.push(Some(Geometry::Point(Coord::new(x, y))), vec![Cell::Int(i as i64 + 1)]);
        }
        let mut west = Dataset::new("west", GeometryType::Polygon, vec![]);
        west.push(Some(rect(0.0, 0.0, 2.0, 1.0)), vec![]);
        let mut east = Dataset::new("east", GeometryType::Polygon, vec![]);
        east.push(Some(rect(1.0, 0.0, 3.0, 1.0)), vec![]);
        let mut other = Dataset::new("other", GeometryType::Point, vec![]);
        other.push(Some(Geometry::Point(Coord::new(9.0, 9.0))), vec![]);

        let pts_id = s.map_mut().add_dataset(pts);
        s.map_mut().add_dataset(west);
        s.map_mut().add_dataset(east);
        let other_id = s.map_mut().add_dataset(other);

        let run_loc = |s: &mut Session, params: Value| -> (Value, Vec<String>) {
            let mark = s.notice_mark();
            let out = s.run("gp.run", &json!({"tool": "selectByLocation", "params": params})).unwrap();
            let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
            (out, said)
        };
        let sel = |s: &Session, id: u32| s.map().layer(id).unwrap().selection.clone();

        // Default (no mode, no relationship): behaves as Intersects + new, clearing other layers.
        super::super::select::set(&mut s, other_id, vec![0], super::super::select::Mode::New);
        let (out, said) = run_loc(&mut s, json!({"input": "pts", "select": "west"}));
        assert_eq!(out, json!({"selected": 2}));
        assert_eq!(said, vec!["Selected 2 features in pts"]);
        assert_eq!(sel(&s, pts_id), vec![0, 1]);
        assert!(sel(&s, other_id).is_empty(), "new mode clears other layers' selections");

        // Add: appends row 2 without clearing other layers' selections; reports resulting count (3).
        super::super::select::set(&mut s, other_id, vec![0], super::super::select::Mode::Add);
        let (out, said) = run_loc(&mut s, json!({"input": "pts", "select": "east", "relationship": "within", "mode": "add"}));
        assert_eq!(out, json!({"selected": 3}));
        assert_eq!(said, vec!["Selected 3 features in pts"]);
        assert_eq!(sel(&s, pts_id), vec![0, 1, 2]);
        assert_eq!(sel(&s, other_id), vec![0], "add preserves other layers' selections");

        // Remove: drops rows 0 and 1, leaving row 2; reports resulting count (1).
        let (out, said) = run_loc(&mut s, json!({"input": "pts", "select": "west", "relationship": "Within", "mode": "remove"}));
        assert_eq!(out, json!({"selected": 1}));
        assert_eq!(said, vec!["Selected 1 features in pts"]);
        assert_eq!(sel(&s, pts_id), vec![2]);
        assert_eq!(sel(&s, other_id), vec![0]);

        // Add row 0 back (via Within a distance), then Subset against east keeps only row 2.
        let (out, _) = run_loc(
            &mut s,
            json!({"input": "pts", "select": "west", "relationship": "Within a distance", "distance": 0, "units": "Meters", "mode": "add"}),
        );
        assert_eq!(out, json!({"selected": 3}));
        assert_eq!(sel(&s, pts_id), vec![0, 1, 2]);
        let (out, said) = run_loc(&mut s, json!({"input": "pts", "select": "east", "mode": "subset"}));
        assert_eq!(out, json!({"selected": 2}));
        assert_eq!(said, vec!["Selected 2 features in pts"]);
        assert_eq!(sel(&s, pts_id), vec![1, 2]);
        assert_eq!(sel(&s, other_id), vec![0]);

        // Undo restores the prior selection; Redo reapplies Subset.
        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(sel(&s, pts_id), vec![0, 1, 2]);
        s.run("edit.redo", &json!({})).unwrap();
        assert_eq!(sel(&s, pts_id), vec![1, 2]);

        // Explicit "new" replaces the selection and clears other layers.
        let (out, said) = run_loc(&mut s, json!({"input": "pts", "select": "west", "mode": "new"}));
        assert_eq!(out, json!({"selected": 2}));
        assert_eq!(said, vec!["Selected 2 features in pts"]);
        assert_eq!(sel(&s, pts_id), vec![0, 1]);
        assert!(sel(&s, other_id).is_empty());

        // Bad mode or relationship is refused and leaves the existing selection intact.
        let bad_mode =
            s.run("gp.run", &json!({"tool": "selectByLocation", "params": {"input": "pts", "select": "west", "mode": "xor"}})).unwrap_err();
        assert!(bad_mode.contains("new") && bad_mode.contains("subset"), "{bad_mode}");
        let bad_rel = s
            .run("gp.run", &json!({"tool": "selectByLocation", "params": {"input": "pts", "select": "west", "relationship": "bogus"}}))
            .unwrap_err();
        assert!(bad_rel.contains("Intersects") && bad_rel.contains("Within a distance"), "{bad_rel}");
        assert_eq!(sel(&s, pts_id), vec![0, 1]);

        // Definition query: previously selected hidden row stays on add/remove, drops on subset.
        s.run("layer.definitionQuery", &json!({"layer": "pts", "where": "id >= 2"})).unwrap();
        let (out, _) = run_loc(&mut s, json!({"input": "pts", "select": "east", "mode": "add"}));
        assert_eq!(out, json!({"selected": 3}));
        assert_eq!(sel(&s, pts_id), vec![0, 1, 2]);
        let (out, _) = run_loc(&mut s, json!({"input": "pts", "select": "east", "mode": "subset"}));
        assert_eq!(out, json!({"selected": 2}));
        assert_eq!(sel(&s, pts_id), vec![1, 2]);

        // Background execution (tool_start -> tool_complete -> gp.finish) honours mode too.
        #[cfg(not(target_arch = "wasm32"))]
        {
            s.run("layer.definitionQuery", &json!({"layer": "pts", "where": ""})).unwrap();
            let job = tool_start(&mut s, "selectByLocation", &json!({"input": "pts", "select": "west", "mode": "remove"})).unwrap();
            let pending_id = job.id;
            let done = job.run(&rustgis_analysis::control::Control::new());
            tool_complete(&mut s, pending_id, done).unwrap();
            let out = s.run("gp.finish", &json!({"id": pending_id})).unwrap();
            assert_eq!(out, json!({"selected": 1}));
            assert_eq!(sel(&s, pts_id), vec![2]);
        }

        // A feature the definition query hides that the select layer reaches keeps its selection with
        // Add and Remove: the notice says it is left as it was, not that it "isn't selected"; New and
        // Subset do drop it (#4595).
        s.run("layer.definitionQuery", &json!({"layer": "pts", "where": "id >= 2"})).unwrap();
        for mode in ["add", "remove"] {
            let (_, said) = run_loc(&mut s, json!({"input": "pts", "select": "west", "mode": mode}));
            assert!(said.iter().any(|m| m.contains("aren't drawn") && m.ends_with("so they are left as they were")), "{mode}: {said:?}");
            assert!(said.iter().all(|m| !m.contains("aren't selected")), "{mode}: {said:?}");
        }
        for mode in ["new", "subset"] {
            let (_, said) = run_loc(&mut s, json!({"input": "pts", "select": "west", "mode": mode}));
            assert!(said.iter().any(|m| m.contains("aren't drawn") && m.ends_with("and aren't selected")), "{mode}: {said:?}");
        }
    }
}

#[cfg(test)]
mod clip_read_tests {
    use super::*;
    use rustgis_data::source::{self, FeatureSource, Request, SourceInfo};
    use rustgis_data::{Geometry, GeometryType};
    use rustgis_geom::{Coord, Extent};
    use rustgis_map::source::SourceLayer;

    fn clip_datasets() -> (Dataset, Dataset) {
        let mut mask = Dataset::new("Mask", GeometryType::Polygon, vec![]);
        mask.push(
            Some(Geometry::Polygon(vec![vec![vec![
                Coord::new(2.5, 0.0),
                Coord::new(3.5, 0.0),
                Coord::new(3.5, 1.0),
                Coord::new(2.5, 1.0),
                Coord::new(2.5, 0.0),
            ]]])),
            vec![],
        );
        // A notice from Clip itself must survive either input path.
        mask.push(None, vec![]);

        let mut input =
            Dataset::new("Roads", GeometryType::Polyline, vec![rustgis_data::Field::new("route", rustgis_data::FieldType::Integer)]);
        for (n, (a, b)) in [((2.1, 0.4), (4.0, 0.4)), ((5.2, 2.0), (5.3, 2.2)), ((3.4, 0.8), (3.6, 0.8))].into_iter().enumerate() {
            input.push(
                Some(Geometry::Line(vec![vec![Coord::new(a.0, a.1), Coord::new(b.0, b.1)]])),
                vec![rustgis_data::Value::Int(n as i64 + 1)],
            );
        }
        input.push(None, vec![rustgis_data::Value::Int(4)]);
        let crs = Crs::from_epsg(32631).unwrap();
        input.hold_in(crs).unwrap();
        (mask, input)
    }

    fn fixture() -> (Dataset, Box<dyn FeatureSource>) {
        let (mask, input) = clip_datasets();
        let bytes = source::parquet::write_in(&input, input.coord_crs()).unwrap();
        (mask, source::open_bytes("roads.parquet", bytes, None).unwrap())
    }

    // Model large source metadata without encoding two million fixture rows. The real
    // GeoParquet reader still has to honor the projected request and retain both crossing lines.
    struct LargeSource {
        info: SourceInfo,
        parquet: Box<dyn FeatureSource>,
    }

    impl FeatureSource for LargeSource {
        fn info(&self) -> &SourceInfo {
            &self.info
        }
        fn coord_crs(&self) -> Crs {
            self.parquet.coord_crs()
        }
        fn complete_extent_bounds(&self) -> Option<Extent> {
            self.parquet.complete_extent_bounds()
        }
        fn read_complete_extent(&self, req: &Request) -> rustgis_data::Result<source::Batch> {
            assert_eq!(req.own.map(|(crs, _)| crs), Some(self.coord_crs()));
            self.parquet.read_complete_extent(req)
        }
        fn read(&self, req: &Request) -> rustgis_data::Result<source::Batch> {
            self.parquet.read(req)
        }
    }

    const OVER: &str = "the requested area exceeds the read budget";

    /// A source whose area read is refused, as a remote GeoParquet's can be when its covering
    /// lookups cost more than its whole read.
    struct RefusedArea(Box<dyn FeatureSource>, Option<&'static str>);

    impl FeatureSource for RefusedArea {
        fn info(&self) -> &SourceInfo {
            self.0.info()
        }
        fn coord_crs(&self) -> Crs {
            self.0.coord_crs()
        }
        fn complete_extent_bounds(&self) -> Option<Extent> {
            self.0.complete_extent_bounds()
        }
        fn read_complete_extent(&self, _: &Request) -> rustgis_data::Result<source::Batch> {
            Err(rustgis_data::DataError::Format(format!("{OVER}; use a smaller {}", source::CLIP_AREA)))
        }
        fn read(&self, req: &Request) -> rustgis_data::Result<source::Batch> {
            match self.1 {
                Some(whole) => Err(rustgis_data::DataError::Format(whole.into())),
                None => self.0.read(req),
            }
        }
    }

    /// When the whole read Spatial Join falls back to fails too, its own error is shown, unless it
    /// too is refused for size, where the area read's refusal says more.
    #[test]
    fn spatial_join_says_why_its_whole_read_failed() {
        let (mut mask, input) = clip_datasets();
        mask.hold_in(input.coord_crs()).unwrap();
        for (whole, expected) in [("the file is damaged", "the file is damaged"), ("more than the 10 read at once", OVER)] {
            let (_, parquet) = fixture();
            let mut s = session(mask.clone(), Box::new(RefusedArea(parquet, Some(whole))));
            let p = json!({"target": "Mask", "join": "Roads", "output": "Joined"});
            let Err(e) = s.run("gp.run", &json!({"tool": "spatialJoin", "params": p})) else { panic!("joined") };
            assert!(e.to_string().contains(expected), "{e}");
        }
    }

    /// Spatial Join reads a layer whole, as before it read areas, when the area read is refused;
    /// Clip keeps the area read's refusal.
    #[test]
    fn spatial_join_reads_whole_when_the_area_read_is_refused() {
        let (mut mask, input) = clip_datasets();
        mask.hold_in(input.coord_crs()).unwrap();
        let (_, parquet) = fixture();
        let mut s = session(mask, Box::new(RefusedArea(parquet, None)));
        let spec = rustgis_analysis::TOOLS.iter().find(|t| t.id == "spatialJoin");
        let p = json!({"target": "Mask", "join": "Roads", "output": "Joined"});
        let (data, _) = streamed_inputs(s.map(), spec, &p, false, None).unwrap();
        assert_eq!(data["roads"].features.len(), 4);
        s.run("gp.run", &json!({"tool": "spatialJoin", "params": p})).unwrap();
        assert!(s.map().layer_by_name("Joined").is_some());
        let Err(e) = s.run("gp.run", &json!({"tool": "clip", "params": params()})) else { panic!("clipped") };
        assert!(e.to_string().contains(OVER), "{e}");
    }

    fn session(mask: Dataset, handle: Box<dyn FeatureSource>) -> Session {
        let mut s = Session::new(crate::Project::default());
        s.map_mut().add_dataset(mask);
        s.map_mut().add_streamed("Roads", SourceLayer::from_path("roads.parquet", None, handle));
        s
    }

    fn params() -> Value {
        json!({"input": "Roads", "clip": "Mask", "output": "Clipped"})
    }

    #[test]
    fn lidar_grid_refuses_a_selection_from_a_display_window() {
        let (mask, handle) = fixture();
        let mut s = session(mask, handle);
        let spec = rustgis_analysis::TOOLS.iter().find(|t| t.id == "lidarGrid");
        let p = json!({"input":"Roads"});
        let (full, _) = streamed_inputs(s.map(), spec, &p, false, None).unwrap();
        assert_eq!(full["roads"].features.len(), 4);
        s.map_mut().layers.iter_mut().find(|l| l.name == "Roads").unwrap().selection = vec![0];
        let Err(e) = streamed_inputs(s.map(), spec, &p, false, None) else { panic!("used display selection") };
        assert!(e.contains("Clear the selection"));
    }

    #[test]
    fn clip_extent_read_matches_whole_read() {
        let (mask, handle) = fixture();
        let narrowed = session(mask.clone(), handle);
        assert_clip_matches_whole(narrowed, mask, 3);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn clip_extent_read_uses_gpkg_index_and_falls_back_without_it() {
        let dir = std::env::temp_dir().join(format!("rustgis-clip-gpkg-{}-{}", std::process::id(), now_ms()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("roads.gpkg");
        let (mask, input) = clip_datasets();
        source::gpkg::write_in(&input, &path, input.coord_crs()).unwrap();
        for (indexed, expected) in [(true, 3), (false, 4)] {
            if !indexed {
                let db = rusqlite::Connection::open(&path).unwrap();
                db.execute("DROP TABLE rtree_Roads_geom", []).unwrap();
            }
            let handle = source::open_path(&path, None).unwrap();
            let mut streamed = Session::new(crate::Project::default());
            streamed.map_mut().add_dataset(mask.clone());
            streamed.map_mut().add_streamed("Roads", SourceLayer::from_path(path.to_string_lossy(), None, handle));
            assert_clip_matches_whole(streamed, mask.clone(), expected);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn assert_clip_matches_whole(mut narrowed: Session, mask: Dataset, expected: usize) {
        let mut whole = Session::new(crate::Project::default());
        whole.map_mut().add_dataset(mask);
        let input = narrowed.map().layer_by_name("Roads").unwrap().load_all().unwrap();
        assert_eq!(input.features.len(), 4);
        whole.map_mut().add_dataset(input);

        let p = params();
        let spec = rustgis_analysis::TOOLS.iter().find(|t| t.id == "clip");
        let read = streamed_inputs_with(narrowed.map(), spec, &p, false, None, true).unwrap();
        let mut read_rows = read.full["roads"].features.len();
        if let Some(pieced) = &read.pieced
            && let PiecedSource::Extent(ep) = &pieced.source
        {
            let layer = narrowed.map().layer_by_name("Roads").unwrap();
            layer
                .visit_extent_pieces(ep, 1, &mut |piece| {
                    read_rows += piece.features.len();
                    Ok(())
                })
                .unwrap();
        }
        assert_eq!(read_rows, expected);
        let cmd = json!({"tool": "clip", "params": p});
        narrowed.run("gp.run", &cmd).unwrap();
        whole.run("gp.run", &cmd).unwrap();

        let output = |s: &Session| s.map().layer_by_name("Clipped").unwrap().dataset.clone();
        let (a, b) = (output(&narrowed), output(&whole));
        assert_eq!(a.fields, b.fields);
        assert_eq!(a.coord_crs(), b.coord_crs());
        assert_eq!(a.features, b.features);
        assert_eq!(narrowed.notices, whole.notices);
        assert!(narrowed.notices.iter().any(|n| {
            n.loss() == Some(LossCode::DroppedFeature) && n.text.contains("1 feature(s) of 'Roads' left out: they have no geometry to clip")
        }));
        assert!(narrowed.notices.iter().any(|n| n.text.contains("1 feature(s) of 'Mask' left out")));
    }

    /// Spatial Join reads the streamed layer for the other's area when no feature outside it could
    /// change the result, from GeoParquet and from an indexed GeoPackage, and whole otherwise.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn spatial_join_reads_only_the_area_it_can_match() {
        let dir = std::env::temp_dir().join(format!("rustgis-join-area-{}-{}", std::process::id(), now_ms()));
        std::fs::create_dir(&dir).unwrap();
        let (mut mask, input) = clip_datasets();
        // In the system the roads are read in, so the run works in it whichever input is first.
        mask.hold_in(input.coord_crs()).unwrap();
        let path = dir.join("roads.gpkg");
        source::gpkg::write_in(&input, &path, input.coord_crs()).unwrap();
        let (_, parquet) = fixture();
        for handle in [parquet, source::open_path(&path, None).unwrap()] {
            let narrowed = session(mask.clone(), handle);
            let mut whole = Session::new(crate::Project::default());
            whole.map_mut().add_dataset(mask.clone());
            whole.map_mut().add_dataset(narrowed.map().layer_by_name("Roads").unwrap().load_all().unwrap());
            assert_join_matches_whole(narrowed, whole);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Points as the area (the usual target when points are joined onto lines or polygons): the
    /// box their places cover, as Clip's mask's, the same result as the whole read.
    #[test]
    fn spatial_join_reads_the_area_of_points() {
        let (_, input) = clip_datasets();
        let mut points = Dataset::new("Mask", GeometryType::Point, vec![]);
        for c in [Coord::new(2.5, 0.0), Coord::new(3.5, 1.0)] {
            points.push(Some(Geometry::Point(c)), vec![]);
        }
        points.hold_in(input.coord_crs()).unwrap();
        let (_, parquet) = fixture();
        let mut narrowed = session(points.clone(), parquet);
        let mut whole = Session::new(crate::Project::default());
        whole.map_mut().add_dataset(points);
        whole.map_mut().add_dataset(narrowed.map().layer_by_name("Roads").unwrap().load_all().unwrap());
        let spec = rustgis_analysis::TOOLS.iter().find(|t| t.id == "spatialJoin");
        let params = json!({"target": "Mask", "join": "Roads", "output": "Joined"});
        let (data, _) = streamed_inputs(narrowed.map(), spec, &params, false, None).unwrap();
        // The two roads meeting the points' box, and the one without a place.
        assert_eq!(data["roads"].features.len(), 3);
        let cmd = json!({"tool": "spatialJoin", "params": params});
        narrowed.run("gp.run", &cmd).unwrap();
        whole.run("gp.run", &cmd).unwrap();
        let output = |s: &Session| s.map().layer_by_name("Joined").unwrap().dataset.clone();
        let (a, b) = (output(&narrowed), output(&whole));
        assert_eq!((&a.fields, &a.features), (&b.fields, &b.features));
        assert_eq!(a.features.len(), 2);
    }

    /// A mask looping around a pole (#1354) is read as the area it encloses, away from its stored
    /// vertices: Clip by a loop along 80° N keeps the streamed points north of it, and Spatial Join
    /// onto it finds them, each read by the area widened to the pole, as the whole read does; an
    /// ordinary mask is still read by its area.
    #[test]
    fn area_reads_keep_what_a_loop_around_a_pole_encloses() {
        let parallel =
            |lat: f64| -> Vec<Coord> { (0..12).map(|i| Coord::new(-30.0 * f64::from(i), lat)).chain([Coord::new(0.0, lat)]).collect() };
        let square = |x: f64, y: f64| {
            vec![Coord::new(x, y), Coord::new(x + 10.0, y), Coord::new(x + 10.0, y + 2.0), Coord::new(x, y + 2.0), Coord::new(x, y)]
        };
        let points = |name: &str, at: &[(f64, f64)]| {
            let mut ds = Dataset::new(name, GeometryType::Point, vec![]);
            for &(x, y) in at {
                ds.push(Some(Geometry::Point(Coord::new(x, y))), vec![]);
            }
            ds
        };
        let polygons = |name: &str, rings: Vec<Vec<Coord>>| {
            let mut ds = Dataset::new(name, GeometryType::Polygon, vec![]);
            for r in rings {
                ds.push(Some(Geometry::Polygon(vec![vec![r]])), vec![]);
            }
            ds
        };
        // `streamed` read in place from a GeoParquet file, `held` as it is; and the same whole.
        let sessions = |held: &Dataset, streamed: &Dataset| {
            let mut narrowed = Session::new(crate::Project::default());
            narrowed.map_mut().add_dataset(held.clone());
            let file = format!("{}.parquet", streamed.name);
            let bytes = source::parquet::write_in(streamed, Crs::LonLat).unwrap();
            let handle = source::open_bytes(&file, bytes, None).unwrap();
            narrowed.map_mut().add_streamed(&streamed.name, SourceLayer::from_path(&file, None, handle));
            let mut whole = Session::new(crate::Project::default());
            whole.map_mut().add_dataset(held.clone());
            whole.map_mut().add_dataset(streamed.clone());
            (narrowed, whole)
        };
        let output = |mut s: Session, tool: &str, params: &Value| {
            s.run("gp.run", &json!({"tool": tool, "params": params})).unwrap();
            let out = &s.map().layer_by_name(params["output"].as_str().unwrap()).unwrap().dataset;
            (out.fields.clone(), out.features.clone())
        };

        // Clip of streamed points by a mask along 80° N: the two north of it, as read whole.
        let clip = json!({"input": "Pts", "clip": "Mask", "output": "Clipped"});
        let pts = points("Pts", &[(10.0, 85.0), (100.0, 85.0), (10.0, 70.0)]);
        let (narrowed, whole) = sessions(&polygons("Mask", vec![parallel(80.0)]), &pts);
        let (a, b) = (output(narrowed, "clip", &clip), output(whole, "clip", &clip));
        assert_eq!(a.1.len(), 2);
        assert_eq!(a, b);
        // Read by the area from the loop to the pole, across the source's longitudes: not the
        // points south of it. An ordinary mask is read by its own area, as before.
        let bounds = Extent::new(10.0, -60.0, 100.0, 85.0);
        let asked = |mask: &Dataset| {
            let req = clip_extent_request(mask, Crs::LonLat, bounds, false).unwrap().unwrap();
            req.extent.unwrap()
        };
        let e = asked(&polygons("Mask", vec![parallel(80.0)]));
        // Within the pad Clip's overlay grid takes.
        assert!((e.min_y - 80.0).abs() < 1e-4 && e.max_y > 90.0 - 1e-4 && e.min_x <= 10.0 && e.max_x >= 100.0, "{e:?}");
        let e = asked(&polygons("Mask", vec![square(5.0, 84.0)]));
        assert!((e.min_y - 84.0).abs() < 1e-4 && (e.max_y - 86.0).abs() < 1e-4, "{e:?}");
        let far = points("Pts", &[(10.0, 85.0), (100.0, 85.0), (10.0, 70.0), (10.0, -60.0)]);
        let (narrowed, whole) = sessions(&polygons("Mask", vec![parallel(80.0)]), &far);
        assert_eq!(output(narrowed, "clip", &clip), output(whole, "clip", &clip));

        // Spatial Join onto the loop of streamed points in it: both, as read whole.
        let join = json!({"target": "Caps", "join": "Pts", "match": "Intersects", "output": "Joined"});
        let (narrowed, whole) = sessions(&polygons("Caps", vec![parallel(80.0)]), &points("Pts", &[(10.0, 85.0), (20.0, 86.0)]));
        let (a, b) = (output(narrowed, "spatialJoin", &join), output(whole, "spatialJoin", &join));
        let count = a.0.iter().position(|f| f.name == "join_count").unwrap();
        assert_eq!(a.1.value(0, count).as_f64(), Some(2.0));
        assert_eq!(a, b);
    }

    /// Spatial Join's refusal of an area too large names the layer whose area it is.
    #[test]
    fn spatial_join_refusal_names_the_area_layer() {
        let (mask, parquet) = fixture();
        let s = session(mask, parquet);
        let a = AreaRead {
            read: s.map().layer_by_name("Roads").unwrap(),
            mask: s.map().layer_by_name("Mask").unwrap(),
            clip: false,
            mask_first: true,
        };
        let error = format!("Roads: the requested area exceeds the read budget; use a smaller {} or read less", source::CLIP_AREA);
        assert_eq!(
            a.refusal(&error),
            "Roads: the requested area exceeds the read budget; use a layer covering a smaller area than Mask or read less"
        );
        let clip = AreaRead { clip: true, ..a };
        assert_eq!(clip.refusal(&error), error);
    }

    fn assert_join_matches_whole(mut narrowed: Session, mut whole: Session) {
        let spec = rustgis_analysis::TOOLS.iter().find(|t| t.id == "spatialJoin");
        for (case, (params, read)) in [
            // The roads joined onto the mask, matching only the roads meeting it: those in its area.
            (json!({"target": "Mask", "join": "Roads"}), 3),
            (json!({"target": "Mask", "join": "Roads", "operation": "Join one to many", "keepAll": "Keep only matching"}), 3),
            (json!({"target": "Mask", "join": "Roads", "match": "Within"}), 3),
            (json!({"target": "Mask", "join": "Roads", "match": "Have their center in"}), 3),
            // Only the roads meeting the mask kept: the roads in its area.
            (json!({"target": "Roads", "join": "Mask", "keepAll": "Keep only matching"}), 3),
            (json!({"target": "Roads", "join": "Mask", "keepAll": "Keep only matching", "operation": "Join one to many"}), 3),
            // A distance reaches beyond the mask's area, and every road is kept: read whole.
            (json!({"target": "Mask", "join": "Roads", "match": "Within a distance", "distance": 500_000, "units": "Meters"}), 4),
            (json!({"target": "Mask", "join": "Roads", "match": "Closest"}), 4),
            (json!({"target": "Roads", "join": "Mask"}), 4),
            (json!({"target": "Roads", "join": "Mask", "keepAll": "Keep only matching", "match": "Closest"}), 4),
        ]
        .into_iter()
        .enumerate()
        {
            let (data, _) = streamed_inputs(narrowed.map(), spec, &params, false, None).unwrap();
            assert_eq!(data["roads"].features.len(), read, "{params}");
            let mut params = params;
            let name = format!("Joined{case}");
            params["output"] = json!(name);
            let cmd = json!({"tool": "spatialJoin", "params": params});
            let marks = (narrowed.notice_mark(), whole.notice_mark());
            narrowed.run("gp.run", &cmd).unwrap();
            whole.run("gp.run", &cmd).unwrap();
            let said = |s: &Session, mark| s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss())).collect::<Vec<_>>();
            assert_eq!(said(&narrowed, marks.0), said(&whole, marks.1), "{params}");
            let output = |s: &Session| s.map().layer_by_name(&name).unwrap().dataset.clone();
            let (a, b) = (output(&narrowed), output(&whole));
            assert_eq!((&a.fields, a.coord_crs()), (&b.fields, b.coord_crs()), "{params}");
            assert_eq!(a.features, b.features, "{params}");
            assert!(!a.features.is_empty(), "{params}");
        }
    }

    /// Lines over a 10° square, some without a place, and a mask over its middle with a feature
    /// that has no polygon: Clip keeps some whole, cuts some and leaves some out.
    fn many_lines() -> (Dataset, Dataset) {
        let square = |a: f64, b: f64| {
            Geometry::Polygon(vec![vec![vec![Coord::new(a, a), Coord::new(b, a), Coord::new(b, b), Coord::new(a, b), Coord::new(a, a)]]])
        };
        let mut mask = Dataset::new("Mask", GeometryType::Polygon, vec![]);
        mask.push(Some(square(2.5, 7.5)), vec![]);
        mask.push(None, vec![]);
        let mut lines =
            Dataset::new("Roads", GeometryType::Polyline, vec![rustgis_data::Field::new("route", rustgis_data::FieldType::Integer)]);
        for i in 0..1_500i64 {
            let (x, y) = ((i % 40) as f64 / 4.0, (i / 40) as f64 / 4.0);
            let line = (i % 211 != 0).then(|| Geometry::Line(vec![vec![Coord::new(x, y), Coord::new(x + 0.6, y + 0.3)]]));
            lines.push_next(line, vec![rustgis_data::Value::Int(i)]);
        }
        (mask, lines)
    }

    /// Clip reads its input a piece at a time from an indexed GeoPackage and from GeoParquet, in
    /// several pieces from the GeoPackage, with the same output and notices as from the layer
    /// read whole; a Cancel at any of its checks leaves no output and the layers as they were.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn clip_reads_its_input_a_piece_at_a_time() {
        let dir = std::env::temp_dir().join(format!("rustgis-clip-pieces-{}-{}", std::process::id(), now_ms()));
        std::fs::create_dir(&dir).unwrap();
        let (mask, lines) = many_lines();
        let path = dir.join("roads.gpkg");
        source::gpkg::write_in(&lines, &path, lines.coord_crs()).unwrap();
        let parquet = source::parquet::write_in(&lines, lines.coord_crs()).unwrap();
        let open = |n: usize| match n {
            0 => source::open_path(&path, None).unwrap(),
            _ => source::open_bytes("roads.parquet", parquet.clone(), None).unwrap(),
        };
        let spec = rustgis_analysis::TOOLS.iter().find(|t| t.id == "clip");
        // Over the room made for a piece's first rows, so a piece has more than one of them.
        TEST_PIECE_BYTES.with(|b| b.set(Some(50_000)));
        for n in 0..2 {
            let mut narrowed = session(mask.clone(), open(n));
            let read = streamed_inputs_with(narrowed.map(), spec, &params(), false, None, true).unwrap();
            let pieced = read.pieced.unwrap();
            assert!(read.full["roads"].features.is_empty());
            let layer = narrowed.map().layer_by_name("Roads").unwrap();
            let mut pieces = 0;
            let PiecedSource::Extent(ep) = &pieced.source else { panic!("expected extent pieces") };
            layer
                .visit_extent_pieces(ep, piece_bytes(), &mut |_| {
                    pieces += 1;
                    Ok(())
                })
                .unwrap();
            // The GeoParquet has one row group, which makes one piece.
            assert!(if n == 0 { pieces >= 2 } else { pieces == 1 }, "{pieces}");

            let mut whole = Session::new(crate::Project::default());
            whole.map_mut().add_dataset(mask.clone());
            whole.map_mut().add_dataset(layer.load_all().unwrap());
            let cmd = json!({"tool": "clip", "params": params()});
            let marks = (narrowed.notice_mark(), whole.notice_mark());
            narrowed.run("gp.run", &cmd).unwrap();
            whole.run("gp.run", &cmd).unwrap();
            let said = |s: &Session, mark| s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss())).collect::<Vec<_>>();
            assert_eq!(said(&narrowed, marks.0), said(&whole, marks.1));
            assert!(
                said(&narrowed, marks.0)
                    .iter()
                    .any(|(text, code)| { *code == Some(LossCode::DroppedFeature) && text.contains("8 feature(s) of 'Roads' left out") })
            );
            let output = |s: &Session| s.map().layer_by_name("Clipped").unwrap().dataset.clone();
            let (a, b) = (output(&narrowed), output(&whole));
            assert_eq!((&a.fields, a.coord_crs(), a.geometry_type), (&b.fields, b.coord_crs(), b.geometry_type));
            assert_eq!(a.features, b.features);
            assert!(a.features.len() > 300, "{}", a.features.len());

            // Cancelled at each of its checks in turn, until it finishes before the next.
            let layers = |s: &Session| s.map().layers.iter().map(|l| l.name.clone()).collect::<Vec<_>>();
            for look in 1.. {
                let mut s = session(mask.clone(), open(n));
                let control = rustgis_analysis::control::Control::cancelled_at_look(look);
                let (undo, before) = (s.undo_depth(), layers(&s));
                match run_tool_with(&mut s, "clip", &params(), &control) {
                    Ok(_) => {
                        assert!(look > 2, "{look}");
                        break;
                    }
                    Err(e) => {
                        assert!(e.to_string().contains("cancelled"), "{look}: {e}");
                        assert_eq!(layers(&s), before, "{look}");
                        assert_eq!(s.undo_depth(), undo, "{look}");
                    }
                }
                assert!(look < 10_000);
            }
        }
        TEST_PIECE_BYTES.with(|b| b.set(None));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// What the run checks in a layer's rows before and after a tool is checked in the pieces Clip
    /// reads too: a latitude past 90° is refused, a ring around a pole that isn't read (one wound
    /// seventeen times round) is said, in the words for the layer read whole, and one that is read (along
    /// 80° N, #1354) is read alike, saying nothing.
    #[test]
    fn clip_in_pieces_checks_the_rows_a_run_checks() {
        let line = |c: &[(f64, f64)]| c.iter().map(|&(x, y)| Coord::new(x, y)).collect::<Vec<_>>();
        let mut mask = Dataset::new("Mask", GeometryType::Polygon, vec![]);
        mask.push(Some(Geometry::Polygon(vec![vec![line(&[(0.0, 75.0), (20.0, 75.0), (20.0, 85.0), (0.0, 85.0), (0.0, 75.0)])]])), vec![]);
        let mut past = Dataset::new("Roads", GeometryType::Polyline, vec![]);
        past.push_next(Some(Geometry::Line(vec![line(&[(0.5, 79.5), (0.5, 80.5)])])), vec![]);
        past.push_next(Some(Geometry::Line(vec![line(&[(0.5, 79.5), (0.5, 90.25)])])), vec![]);
        let mut around = Dataset::new("Roads", GeometryType::Polygon, vec![]);
        around.push_next(
            Some(Geometry::Polygon(vec![vec![line(&[(1.0, 79.0), (2.0, 79.0), (2.0, 80.0), (1.0, 80.0), (1.0, 79.0)])]])),
            vec![],
        );
        let mut read = around.clone();
        // Seventeen times round 80° N, more than a ring is read for.
        let mut wound: Vec<Coord> = (0..4 * 17).map(|i| Coord::new(f64::from(i % 4) * 90.0 - 90.0, 80.0)).collect();
        wound.push(Coord::new(-90.0, 80.0));
        around.push_next(Some(Geometry::Polygon(vec![vec![wound]])), vec![]);
        read.push_next(
            Some(Geometry::Polygon(vec![vec![line(&[(0.0, 80.0), (90.0, 80.0), (180.0, 80.0), (-90.0, 80.0), (0.0, 80.0)])]])),
            vec![],
        );
        for (roads, refused, said) in [
            (past, true, Some("1 feature(s) with a latitude past ±90°")),
            (around, false, Some("'Roads': 1 ring in 1 feature goes around a pole")),
            (read, false, None),
        ] {
            let bytes = source::parquet::write_in(&roads, roads.coord_crs()).unwrap();
            let mut pieced = session(mask.clone(), source::open_bytes("roads.parquet", bytes, None).unwrap());
            let spec = rustgis_analysis::TOOLS.iter().find(|t| t.id == "clip");
            assert!(streamed_inputs_with(pieced.map(), spec, &params(), false, None, true).unwrap().pieced.is_some());
            let mut whole = Session::new(crate::Project::default());
            whole.map_mut().add_dataset(mask.clone());
            whole.map_mut().add_dataset(pieced.map().layer_by_name("Roads").unwrap().load_all().unwrap());
            let run = |s: &mut Session| {
                let mark = s.notice_mark();
                let err = s.run("gp.run", &json!({"tool": "clip", "params": params()})).err().map(|e| e.to_string());
                (err, s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss())).collect::<Vec<_>>())
            };
            let (a, b) = (run(&mut pieced), run(&mut whole));
            assert_eq!(a, b);
            assert_eq!(a.0.is_some(), refused, "{a:?}");
            let mut texts = a.0.iter().chain(a.1.iter().map(|(text, _)| text));
            match said {
                Some(said) => assert!(texts.any(|text| text.contains(said)), "{a:?}"),
                None => assert!(!texts.any(|text| text.contains("around a pole")), "{a:?}"),
            }
        }
    }

    #[test]
    fn clip_extent_read_works_when_source_is_over_the_whole_read_cap() {
        let (mask, parquet) = fixture();
        let mut info = parquet.info().clone();
        info.count = Some(source::MAX_LIMIT as u64 + 1);
        let mut s = session(mask, Box::new(LargeSource { info, parquet }));
        let err = s.map().layer_by_name("Roads").unwrap().load_all().unwrap_err();
        assert!(err.contains("more than") && err.contains("read at once"), "{err}");

        s.run("gp.run", &json!({"tool": "clip", "params": params()})).unwrap();
        let rows = &s.map().layer_by_name("Clipped").unwrap().dataset.features;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows.value(0, 0), &rustgis_data::Value::Int(1));
        assert_eq!(rows.value(1, 0), &rustgis_data::Value::Int(3));
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod fields_alone_tests {
    use super::*;
    use rustgis_data::{Field, FieldType, Geometry, GeometryType, Value};
    use rustgis_geom::Coord;

    /// Points with two fields the tools below group by, a number and a field none of them names.
    fn points() -> Dataset {
        let fields = vec![
            Field::new("zone", FieldType::Text),
            Field::new("note", FieldType::Text),
            Field::new("value", FieldType::Double),
            Field::new("tag", FieldType::Text),
        ];
        let mut ds = Dataset::new("pts", GeometryType::Point, fields);
        for i in 0..300u32 {
            let attrs = vec![
                Value::Text(format!("z{}", i % 7)),
                Value::Text(format!("n{i}")),
                Value::Float(f64::from(i) * 1.5),
                Value::Text(format!("t{}", i % 3)),
            ];
            ds.push_next(Some(Geometry::Point(Coord::new(f64::from(i % 20), f64::from(i / 20)))), attrs);
        }
        ds
    }

    /// A table of some of [`points`]' notes, and one they don't have, to join their fields to.
    fn keys() -> Dataset {
        let mut ds = Dataset::new("keys", GeometryType::None, vec![Field::new("note", FieldType::Text)]);
        for note in ["n1", "n5", "n299", "n400"] {
            ds.push_next(None, vec![Value::Text(note.into())]);
        }
        ds
    }

    /// A tool that reads only the fields it names reads only those of a GeoPackage or GeoParquet
    /// read in place, with no geometry, and gives the same table and notices as on the layer read
    /// whole.
    #[test]
    fn a_tool_reads_only_the_fields_it_names() {
        let dir = std::env::temp_dir().join(format!("rustgis-fields-alone-{}-{}", std::process::id(), now_ms()));
        std::fs::create_dir_all(&dir).unwrap();
        let check = |path: &std::path::Path| {
            let mut s = Session::new(crate::Project::default());
            s.map_mut().add_dataset(points());
            s.run("share.exportLayer", &json!({"layer": "pts", "path": path})).unwrap();
            let open = |stream: bool| {
                let mut s = Session::new(crate::Project::default());
                s.run("layer.addData", &json!({"path": path, "name": "pts", "stream": stream})).unwrap();
                s.map_mut().add_dataset(keys());
                s
            };
            let (mut streamed, mut whole) = (open(true), open(false));
            assert!(streamed.map().layer_by_name("pts").unwrap().is_streamed());
            // The view holds every feature, so a selection lands on the same features in both.
            streamed.view_size = (800.0, 600.0);
            streamed.zoom_to(&rustgis_geom::Extent::new(-1.0, -1.0, 21.0, 16.0));
            let view =
                crate::render::View { width: 800.0, height: 600.0, pixels_per_point: 1.0, camera: streamed.map().camera, sky: false };
            crate::render::render_png(streamed.map_mut(), &view).unwrap();
            assert_eq!(streamed.map().layer_by_name("pts").unwrap().dataset.features.len(), 300);
            for (tool, params, read) in [
                ("summaryStatistics", json!({"input": "pts", "field": "value", "case": "zone"}), vec!["zone", "value"]),
                (
                    "summaryStatistics",
                    json!({"input": "pts", "statistics": [{"field": "note", "statistic": "FIRST"}, {"field": "VALUE", "statistic": "SUM"}], "case": ["tag"]}),
                    vec!["note", "value", "tag"],
                ),
                (
                    "pivotTable",
                    json!({"input": "pts", "fields": "zone", "pivot": "tag", "value": "value", "statistic": "SUM"}),
                    vec!["zone", "value", "tag"],
                ),
                (
                    "joinField",
                    json!({"target": "keys", "targetField": "note", "joinTable": "pts", "fields": "value, TAG", "output": "joined"}),
                    vec!["note", "value", "tag"],
                ),
                ("selectByAttributes", json!({"input": "pts", "where": "value > 100 AND tag = 't1'"}), vec!["value", "tag"]),
            ] {
                let spec = rustgis_analysis::TOOLS.iter().find(|t| t.id == tool);
                let (data, _) = streamed_inputs(streamed.map(), spec, &params, false, None).unwrap();
                let names: Vec<&str> = data["pts"].fields.iter().map(|f| f.name.as_str()).collect();
                assert_eq!(names, read, "{tool} {}", path.display());
                assert_eq!(data["pts"].features.len(), 300, "{tool} {}", path.display());
                assert!((0..300).all(|r| data["pts"].features.geometry(r).is_none()), "{tool} {}", path.display());

                let cmd = json!({"tool": tool, "params": params});
                let marks = (streamed.notice_mark(), whole.notice_mark());
                streamed.run("gp.run", &cmd).unwrap();
                whole.run("gp.run", &cmd).unwrap();
                let said = |s: &Session, mark| s.notices_since(mark).iter().map(|n| n.text.clone()).collect::<Vec<_>>();
                assert_eq!(said(&streamed, marks.0), said(&whole, marks.1), "{tool} {}", path.display());
                let (a, b) = (&streamed.project.tables.last().unwrap().dataset, &whole.project.tables.last().unwrap().dataset);
                assert_eq!((&a.name, &a.fields), (&b.name, &b.fields), "{tool} {}", path.display());
                assert_eq!(a.features, b.features, "{tool} {}", path.display());
                let selected = |s: &Session| {
                    let l = s.map().layer_by_name("pts").unwrap();
                    let mut ids: Vec<u64> = l.selection.iter().filter_map(|&r| l.dataset.features.row(r)).map(|f| f.id()).collect();
                    ids.sort_unstable();
                    ids
                };
                assert_eq!(selected(&streamed), selected(&whole), "{tool} {}", path.display());
            }
            // value > 100 and tag t1: i past 66 with i % 3 == 1.
            assert_eq!(whole.map().layer_by_name("pts").unwrap().selection.len(), 78, "{}", path.display());
            for s in [&mut streamed, &mut whole] {
                let id = s.map().layer_by_name("pts").unwrap().id;
                s.map_mut().layer_mut(id).unwrap().selection.clear();
            }

            // Join Field without Transfer Fields transfers every field: all of them are read, and
            // no geometry, with the same table and notices as on the layer read whole.
            let spec = rustgis_analysis::TOOLS.iter().find(|t| t.id == "joinField");
            let params = json!({"target": "keys", "targetField": "note", "joinTable": "pts", "output": "joinedAll"});
            let (data, _) = streamed_inputs(streamed.map(), spec, &params, false, None).unwrap();
            assert_eq!(data["pts"].fields.len(), 4);
            assert_eq!(data["pts"].features.len(), 300, "{}", path.display());
            assert!((0..300).all(|r| data["pts"].features.geometry(r).is_none()), "{}", path.display());
            let cmd = json!({"tool": "joinField", "params": params});
            let marks = (streamed.notice_mark(), whole.notice_mark());
            streamed.run("gp.run", &cmd).unwrap();
            whole.run("gp.run", &cmd).unwrap();
            let said = |s: &Session, mark| s.notices_since(mark).iter().map(|n| n.text.clone()).collect::<Vec<_>>();
            assert_eq!(said(&streamed, marks.0), said(&whole, marks.1), "{}", path.display());
            let (a, b) = (&streamed.project.tables.last().unwrap().dataset, &whole.project.tables.last().unwrap().dataset);
            assert_eq!((&a.name, &a.fields), (&b.name, &b.fields), "{}", path.display());
            assert_eq!(a.features, b.features, "{}", path.display());

            // A definition query tests its own fields: the layer is read whole.
            let id = streamed.map().layer_by_name("pts").unwrap().id;
            streamed.map_mut().layer_mut(id).unwrap().definition_query = Some("note <> 'n0'".into());
            for (tool, params) in [
                ("summaryStatistics", json!({"input": "pts", "field": "value"})),
                ("joinField", json!({"target": "keys", "targetField": "note", "joinTable": "pts", "fields": "value"})),
                ("selectByAttributes", json!({"input": "pts", "where": "value > 100"})),
            ] {
                let spec = rustgis_analysis::TOOLS.iter().find(|t| t.id == tool);
                let (data, _) = streamed_inputs(streamed.map(), spec, &params, false, None).unwrap();
                assert_eq!(data["pts"].fields.len(), 4, "{tool}");
            }
        };
        for file in ["pts.gpkg", "pts.parquet"] {
            check(&dir.join(file));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Join Field without Transfer Fields on a saved layer whose source gained a column reads all
    /// source fields without geometry, keeping the appended column and matching a whole read.
    #[test]
    fn join_field_without_transfer_fields_reads_appended_source_columns() {
        let dir = std::env::temp_dir().join(format!("rustgis-fields-appended-{}-{}", std::process::id(), now_ms()));
        std::fs::create_dir_all(&dir).unwrap();
        let check = |name: &str| {
            let path = dir.join(name);
            let project = dir.join(format!("{name}.rgis"));
            let mut s = Session::new(crate::Project::default());
            s.map_mut().add_dataset(points());
            s.run("share.exportLayer", &json!({"layer": "pts", "path": path})).unwrap();

            // Save a project referencing the 4-field streamed layer and the target keys table.
            let mut saved = Session::new(crate::Project::default());
            saved.run("layer.addData", &json!({"path": path, "name": "pts", "stream": true})).unwrap();
            saved.map_mut().add_dataset(keys());
            saved.run("project.saveAs", &json!({"path": project})).unwrap();
            drop(saved);

            // Replace the source on disk with a 5-field version (appended trailing column).
            let mut fields = points().fields;
            fields.push(Field::new("extra", FieldType::Text));
            let mut full_ds = Dataset::new("pts", GeometryType::Point, fields);
            for i in 0..300u32 {
                let attrs = vec![
                    Value::Text(format!("z{}", i % 7)),
                    Value::Text(format!("n{i}")),
                    Value::Float(f64::from(i) * 1.5),
                    Value::Text(format!("t{}", i % 3)),
                    Value::Text(format!("e{i}")),
                ];
                full_ds.push_next(Some(Geometry::Point(Coord::new(f64::from(i % 20), f64::from(i / 20)))), attrs);
            }
            std::fs::remove_file(&path).unwrap();
            let mut export = Session::new(crate::Project::default());
            export.map_mut().add_dataset(full_ds);
            export.run("share.exportLayer", &json!({"layer": "pts", "path": path})).unwrap();
            drop(export);

            // Reopen the saved project: its saved schema still lists only 4 fields.
            let mut streamed = Session::new(crate::Project::default());
            streamed.run("project.open", &json!({"path": project})).unwrap();
            let layer = streamed.map().layer_by_name("pts").unwrap();
            assert!(layer.is_streamed());
            assert_eq!(layer.dataset.fields.len(), 4, "{}", path.display());

            // Compare fields-alone input read against a whole read on the same reopened layer.
            let spec = rustgis_analysis::TOOLS.iter().find(|t| t.id == "joinField");
            let params = json!({"target": "keys", "targetField": "note", "joinTable": "pts", "output": "joinedAll"});
            let (data, read_notices) = streamed_inputs(streamed.map(), spec, &params, false, None).unwrap();
            let names: Vec<&str> = data["pts"].fields.iter().map(|f| f.name.as_str()).collect();
            assert_eq!(names, vec!["zone", "note", "value", "tag", "extra"], "{}", path.display());
            assert_eq!(data["pts"].features.len(), 300, "{}", path.display());
            assert!((0..300).all(|r| data["pts"].features.geometry(r).is_none()), "{}", path.display());

            let (whole_ds, whole_unread) = layer.load_all_counted().unwrap();
            let whole_notices = crate::cmd::whole::Unread::of(layer.name.clone(), whole_unread).lines();
            assert_eq!(read_notices, whole_notices, "{}", path.display());
            assert_eq!(data["pts"].fields, whole_ds.fields, "{}", path.display());

            // Run Join Field on both the reopened streamed project and a whole-loaded session.
            let mut whole = Session::new(crate::Project::default());
            whole.run("layer.addData", &json!({"path": path, "name": "pts", "stream": false})).unwrap();
            whole.map_mut().add_dataset(keys());
            let cmd = json!({"tool": "joinField", "params": params});
            let mark = streamed.notice_mark();
            streamed.run("gp.run", &cmd).unwrap();
            whole.run("gp.run", &cmd).unwrap();
            assert!(
                streamed.notices_since(mark).iter().any(|n| n.text.contains("not listed in the saved layer") && n.text.contains("'extra'")),
                "{}",
                path.display()
            );
            let (a, b) = (&streamed.project.tables.last().unwrap().dataset, &whole.project.tables.last().unwrap().dataset);
            assert_eq!((&a.name, &a.fields), (&b.name, &b.fields), "{}", path.display());
            assert_eq!(a.features, b.features, "{}", path.display());
            assert!(a.fields.iter().any(|f| f.name == "extra"), "{}", path.display());
        };
        for file in ["pts.gpkg", "pts.parquet"] {
            check(file);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A `LineLayer` tool keeps an engineering line layer's `Crs::Engineering` working system and
    /// honours its definition query (#2643).
    #[test]
    fn line_layer_tool_preserves_engineering_crs_and_definition_query() {
        use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as Attr};
        let mut s = Session::new(crate::Project::default());
        s.map_mut().projection = rustgis_map::Projection::Engineering;
        let mut ds = Dataset::new("Pipes", GeometryType::Polyline, vec![Field::new("keep", FieldType::Integer)]);
        ds.hold_as(rustgis_data::raster::Crs::Engineering, Some(rustgis_data::raster::Crs::Engineering)).unwrap();
        ds.push(Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(10.0, 0.0), Coord::new(20.0, 0.0)]])), vec![Attr::Int(1)]);
        ds.push(Some(Geometry::Line(vec![vec![Coord::new(0.0, 5.0), Coord::new(10.0, 5.0), Coord::new(20.0, 5.0)]])), vec![Attr::Int(0)]);
        let id = s.map_mut().add_dataset(ds);
        // Engineering CRS is preserved through work_system and refuse_engineering_mix.
        s.run("gp.run", &json!({"tool": "splitLineAtVertices", "params": {"input": "Pipes", "output": "PipesSplit"}})).unwrap();
        let split = s.map().layer_by_name("PipesSplit").unwrap();
        assert_eq!(split.dataset.coord_crs(), rustgis_data::raster::Crs::Engineering);
        assert_eq!(split.dataset.features.len(), 4);
        // Definition query narrows the LineLayer input before running the tool.
        s.map_mut().layer_mut(id).unwrap().definition_query = Some("keep = 1".into());
        s.run("gp.run", &json!({"tool": "splitLineAtVertices", "params": {"input": "Pipes", "output": "PipesFiltered"}})).unwrap();
        let filtered = s.map().layer_by_name("PipesFiltered").unwrap();
        assert_eq!(filtered.dataset.coord_crs(), rustgis_data::raster::Crs::Engineering);
        assert_eq!(filtered.dataset.features.len(), 2, "definition query must filter LineLayer input");
    }
}

#[cfg(test)]
mod env_extent_tests {
    use super::*;
    use rustgis_data::{Coord, Field, FieldType, Geometry, GeometryType, Value as Attr};

    fn square(x0: f64, y0: f64, x1: f64, y1: f64) -> Geometry {
        Geometry::Polygon(vec![vec![vec![
            Coord::new(x0, y0),
            Coord::new(x1, y0),
            Coord::new(x1, y1),
            Coord::new(x0, y1),
            Coord::new(x0, y0),
        ]]])
    }

    fn named_points(layer: &str, pts: &[(&str, f64, f64)]) -> Dataset {
        let mut ds = Dataset::new(layer, GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        for &(name, x, y) in pts {
            ds.push_next(Some(Geometry::Point(Coord::new(x, y))), vec![Attr::Text(name.into())]);
        }
        ds
    }

    fn text_col(ds: &Dataset, field: &str) -> Vec<String> {
        let fi = ds.field_index(field).unwrap();
        (0..ds.features.len()).filter_map(|r| ds.value(r, fi).as_str().map(str::to_string)).collect()
    }

    fn notices_from(s: &Session, mark: u64) -> Vec<String> {
        s.notices_since(mark).iter().map(|n| n.text.clone()).collect()
    }

    #[test]
    fn env_extent_restricts_polygons_and_zones_tools() {
        let mut s = Session::new(crate::Project::default());
        let mut zones = Dataset::new("Zones", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
        zones.push_next(Some(square(0.0, 0.0, 2.0, 2.0)), vec![Attr::Text("Near".into())]);
        zones.push_next(Some(square(20.0, 20.0, 22.0, 22.0)), vec![Attr::Text("Far".into())]);
        s.map_mut().add_dataset(zones);

        s.map_mut().add_dataset(named_points("Pts", &[("p1", 1.0, 1.0), ("p2", 21.0, 21.0)]));

        let mut classes = Dataset::new("Classes", GeometryType::Polygon, vec![Field::new("cls", FieldType::Text)]);
        classes.push_next(Some(square(0.0, 0.0, 2.0, 2.0)), vec![Attr::Text("A".into())]);
        classes.push_next(Some(square(20.0, 20.0, 22.0, 22.0)), vec![Attr::Text("B".into())]);
        s.map_mut().add_dataset(classes);

        let gt = rustgis_data::raster::GeoTransform { origin_x: 0.0, origin_y: 24.0, pixel_width: 4.0, pixel_height: -4.0 };
        let dem = rustgis_data::raster::Raster::new(
            "Dem",
            6,
            6,
            vec![vec![10.0; 36]],
            gt,
            Crs::LonLat,
            None,
            rustgis_data::raster::ColorHint::Gray,
            "Float32",
        )
        .unwrap();
        s.map_mut().add_raster("Dem", rustgis_map::RasterLayer::from_path(dem, "dem.tif"));

        // Without an extent: countPoints outputs both polygons and emits no "wasn't used" notice.
        let mark = s.notice_mark();
        s.run("gp.run", &json!({"tool": "countPoints", "params": {"polygons": "Zones", "points": "Pts", "output": "CountAll"}})).unwrap();
        let all = &s.map().layer_by_name("CountAll").unwrap().dataset;
        assert_eq!(text_col(all, "name"), vec!["Near", "Far"]);
        assert!(!notices_from(&s, mark).iter().any(|m| m.contains("wasn't used")));

        // With an extent covering only Near: countPoints, zonalStats, and tabulateIntersection
        // restrict their polygon/zone layer and emit no "wasn't used" notice.
        s.project.gp_env.extent = Some(rustgis_geom::Extent::new(-1.0, -1.0, 5.0, 5.0));

        let mark = s.notice_mark();
        s.run("gp.run", &json!({"tool": "countPoints", "params": {"polygons": "Zones", "points": "Pts", "output": "CountNear"}})).unwrap();
        let near = &s.map().layer_by_name("CountNear").unwrap().dataset;
        assert_eq!(text_col(near, "name"), vec!["Near"]);
        let count_fi = near.field_index("point_count").unwrap();
        assert_eq!(near.value(0, count_fi).as_f64(), Some(1.0));
        assert!(!notices_from(&s, mark).iter().any(|m| m.contains("wasn't used")), "{:?}", notices_from(&s, mark));

        // Summarize Within ignores a selection on its polygons, so the extent still applies.
        let zones_id = s.map().layer_by_name("Zones").unwrap().id;
        s.map_mut().layer_mut(zones_id).unwrap().selection = vec![1];
        s.run("gp.run", &json!({"tool": "countPoints", "params": {"polygons": "Zones", "points": "Pts", "output": "CountSel"}})).unwrap();
        assert_eq!(text_col(&s.map().layer_by_name("CountSel").unwrap().dataset, "name"), vec!["Near"]);
        s.map_mut().layer_mut(zones_id).unwrap().selection.clear();

        // Calculate Geometry updates every row whatever the extent, and says so.
        let mark = s.notice_mark();
        s.run("gp.run", &json!({"tool": "calculateGeometry", "params": {"input": "Zones"}})).unwrap();
        assert!(notices_from(&s, mark).iter().any(|m| m.contains("wasn't used")), "{:?}", notices_from(&s, mark));

        let mark = s.notice_mark();
        s.run(
            "gp.run",
            &json!({
                "tool": "tabulateIntersection",
                "params": {"zones": "Zones", "zoneFields": "name", "classes": "Classes", "output": "TabNear"}
            }),
        )
        .unwrap();
        let tab = &s.project.tables.iter().find(|t| t.name == "TabNear").unwrap().dataset;
        assert_eq!(text_col(tab, "name"), vec!["Near"]);
        assert!(!notices_from(&s, mark).iter().any(|m| m.contains("wasn't used")), "{:?}", notices_from(&s, mark));

        // A Select tool looks at every feature whatever the extent, and says so.
        for params in [
            json!({"tool": "selectByLocation", "params": {"input": "Pts", "select": "Classes"}}),
            json!({"tool": "selectByAttributes", "params": {"input": "Pts", "where": "name <> ''"}}),
        ] {
            let mark = s.notice_mark();
            s.run("gp.run", &params).unwrap();
            assert_eq!(s.map().layer_by_name("Pts").unwrap().selection, vec![0, 1], "{params}");
            assert!(notices_from(&s, mark).iter().any(|m| m.contains("wasn't used")), "{params}: {:?}", notices_from(&s, mark));
        }

        let mark = s.notice_mark();
        s.run("gp.run", &json!({"tool": "zonalStats", "params": {"raster": "Dem", "polygons": "Zones", "output": "ZonalNear"}})).unwrap();
        let zonal = &s.map().layer_by_name("ZonalNear").unwrap().dataset;
        assert_eq!(text_col(zonal, "name"), vec!["Near"]);
        assert!(!notices_from(&s, mark).iter().any(|m| m.contains("wasn't used")), "{:?}", notices_from(&s, mark));
    }

    #[test]
    fn env_extent_restricts_tabulate_area_zones() {
        let mut s = Session::new(crate::Project::default());
        let mut zones = Dataset::new("Zones", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
        zones.push_next(Some(square(0.0, 0.0, 4.0, 4.0)), vec![Attr::Text("Near".into())]);
        zones.push_next(Some(square(20.0, 20.0, 24.0, 24.0)), vec![Attr::Text("Far".into())]);
        s.map_mut().add_dataset(zones);

        let gt = rustgis_data::raster::GeoTransform { origin_x: 0.0, origin_y: 24.0, pixel_width: 4.0, pixel_height: -4.0 };
        let cat = rustgis_data::raster::Raster::new(
            "Cat",
            6,
            6,
            vec![vec![1.0; 36]],
            gt,
            Crs::LonLat,
            None,
            rustgis_data::raster::ColorHint::Gray,
            "Float32",
        )
        .unwrap();
        s.map_mut().add_raster("Cat", rustgis_map::RasterLayer::from_path(cat, "cat.tif"));

        s.project.gp_env.extent = Some(rustgis_geom::Extent::new(-1.0, -1.0, 5.0, 5.0));
        let mark = s.notice_mark();
        s.run(
            "gp.run",
            &json!({
                "tool": "tabulateArea",
                "params": {"raster": "Cat", "zones": "Zones", "zoneField": "name", "measure": "Count", "output": "TabAreaNear"}
            }),
        )
        .unwrap();
        let tab = &s.project.tables.iter().find(|t| t.name == "TabAreaNear").unwrap().dataset;
        assert_eq!(text_col(tab, "name"), vec!["Near"]);
        assert!(!notices_from(&s, mark).iter().any(|m| m.contains("wasn't used")), "{:?}", notices_from(&s, mark));
    }

    #[test]
    fn env_extent_summarize_within_keep_all_keeps_admitted_empty_zones_only() {
        let mut s = Session::new(crate::Project::default());
        let mut zones = Dataset::new("Zones", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
        zones.push_next(Some(square(0.0, 0.0, 2.0, 2.0)), vec![Attr::Text("NearWithPt".into())]);
        zones.push_next(Some(square(3.0, 0.0, 4.0, 2.0)), vec![Attr::Text("NearEmpty".into())]);
        zones.push_next(Some(square(20.0, 20.0, 22.0, 22.0)), vec![Attr::Text("Far".into())]);
        s.map_mut().add_dataset(zones);
        s.map_mut().add_dataset(named_points("Pts", &[("p1", 1.0, 1.0), ("p2", 21.0, 21.0)]));

        s.project.gp_env.extent = Some(rustgis_geom::Extent::new(-1.0, -1.0, 5.0, 5.0));
        let mark = s.notice_mark();
        s.run(
            "gp.run",
            &json!({
                "tool": "countPoints",
                "params": {"polygons": "Zones", "points": "Pts", "keepAll": true, "output": "KeepAllNear"}
            }),
        )
        .unwrap();
        let out = &s.map().layer_by_name("KeepAllNear").unwrap().dataset;
        assert_eq!(text_col(out, "name"), vec!["NearWithPt", "NearEmpty"]);
        let count_fi = out.field_index("point_count").unwrap();
        assert_eq!(out.value(0, count_fi).as_f64(), Some(1.0));
        assert_eq!(out.value(1, count_fi).as_f64(), Some(0.0));
        assert!(!notices_from(&s, mark).iter().any(|m| m.contains("wasn't used")), "{:?}", notices_from(&s, mark));
    }

    /// Tabulate Intersection with one layer as zones and classes: the extent cuts the zones alone.
    #[test]
    fn env_extent_cuts_zones_not_the_same_layers_classes() {
        let mut s = Session::new(crate::Project::default());
        let mut both = Dataset::new("Both", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
        both.push_next(Some(square(0.0, 0.0, 10.0, 10.0)), vec![Attr::Text("A".into())]);
        both.push_next(Some(square(8.0, 8.0, 9.0, 9.0)), vec![Attr::Text("B".into())]);
        both.push_next(Some(square(0.0, 0.0, 0.5, 0.5)), vec![Attr::Text("C".into())]);
        let id = s.map_mut().add_dataset(both);
        s.project.gp_env.extent = Some(rustgis_geom::Extent::new(-1.0, -1.0, 1.0, 1.0));
        let tabulate = |s: &mut Session, output: &str| {
            let params = json!({"zones": "Both", "zoneFields": "name", "classes": "Both", "classFields": "name", "output": output});
            s.run("gp.run", &json!({"tool": "tabulateIntersection", "params": params}))?;
            let tab = &s.project.tables.iter().find(|t| t.name == output).unwrap().dataset;
            let mut pairs: Vec<String> = (0..tab.features.len())
                .map(|r| format!("{}{}", tab.value(r, 0).as_str().unwrap(), tab.value(r, 1).as_str().unwrap()))
                .collect();
            pairs.sort();
            Ok::<_, String>(pairs)
        };
        assert_eq!(tabulate(&mut s, "Whole").unwrap(), ["AA", "AB", "AC", "CA", "CC"]);
        // Its definition query narrows both.
        s.map_mut().layer_mut(id).unwrap().definition_query = Some("name <> 'C'".into());
        assert_eq!(tabulate(&mut s, "Queried").unwrap(), ["AA", "AB"]);
        s.map_mut().layer_mut(id).unwrap().definition_query = Some("name = 'B'".into());
        let err = tabulate(&mut s, "Hidden").unwrap_err();
        assert!(err.contains("inside the environment's extent"), "{err}");
    }

    /// An input of Merge the extent leaves no rows of doesn't decide on which side of their rings the
    /// output's polygons lie.
    #[test]
    fn env_extent_merge_input_without_rows_keeps_the_ring_side() {
        let mut s = Session::new(crate::Project::default());
        for (name, x, on_left) in [("Left", 0.0, true), ("Away", 30.0, false)] {
            let mut ds = Dataset::new(name, GeometryType::Polygon, vec![]);
            ds.push_next(Some(square(x, 0.0, x + 2.0, 2.0)), vec![]);
            ds.polygon_on_left = on_left;
            s.map_mut().add_dataset(ds);
        }
        for (extent, on_left) in [(None, false), (Some(rustgis_geom::Extent::new(-1.0, -1.0, 5.0, 5.0)), true)] {
            s.project.gp_env.extent = extent;
            let output = format!("Merged{on_left}");
            s.run("gp.run", &json!({"tool": "merge", "params": {"inputs": ["Left", "Away"], "output": output}})).unwrap();
            assert_eq!(s.map().layer_by_name(&output).unwrap().dataset.polygon_on_left, on_left);
        }
    }

    #[test]
    fn env_extent_restricts_merge_inputs() {
        let mut s = Session::new(crate::Project::default());
        let id_a = s.map_mut().add_dataset(named_points("A", &[("a_in", 1.0, 1.0), ("a_out", 20.0, 20.0)]));
        s.map_mut().add_dataset(named_points("B", &[("b_in", 2.0, 2.0), ("b_out", 21.0, 21.0)]));
        let id_c = s.map_mut().add_dataset(named_points("C", &[("c_out1", 30.0, 30.0), ("c_out2", 31.0, 31.0)]));
        s.map_mut().add_dataset(named_points("D", &[("d_out", 40.0, 40.0)]));

        s.project.gp_env.extent = Some(rustgis_geom::Extent::new(-1.0, -1.0, 5.0, 5.0));

        // Both inputs contribute inside rows only; no "wasn't used" notice.
        let mark = s.notice_mark();
        s.run("gp.run", &json!({"tool": "merge", "params": {"inputs": ["A", "B"], "output": "MergedAB"}})).unwrap();
        let ab = &s.map().layer_by_name("MergedAB").unwrap().dataset;
        assert_eq!(text_col(ab, "name"), vec!["a_in", "b_in"]);
        assert!(!notices_from(&s, mark).iter().any(|m| m.contains("wasn't used")), "{:?}", notices_from(&s, mark));

        // One input wholly outside is fine and must contribute 0 rows (never all rows).
        let mark = s.notice_mark();
        s.run("gp.run", &json!({"tool": "merge", "params": {"inputs": ["A", "C"], "output": "MergedAC"}})).unwrap();
        let ac = &s.map().layer_by_name("MergedAC").unwrap().dataset;
        assert_eq!(text_col(ac, "name"), vec!["a_in"]);
        assert!(!notices_from(&s, mark).iter().any(|m| m.contains("wasn't used")), "{:?}", notices_from(&s, mark));

        // All inputs wholly outside is refused.
        let err = s.run("gp.run", &json!({"tool": "merge", "params": {"inputs": ["C", "D"], "output": "MergedCD"}})).unwrap_err();
        assert!(err.contains("inside the environment's extent"), "{err}");

        // An input with a selection keeps its selection (even outside the extent), while an
        // unselected empty input still contributes 0 rows.
        s.map_mut().layer_mut(id_c).unwrap().selection = vec![0];
        let mark = s.notice_mark();
        s.run("gp.run", &json!({"tool": "merge", "params": {"inputs": ["A", "C"], "output": "MergedACSel"}})).unwrap();
        let ac_sel = &s.map().layer_by_name("MergedACSel").unwrap().dataset;
        assert_eq!(text_col(ac_sel, "name"), vec!["a_in", "c_out1"]);
        assert!(!notices_from(&s, mark).iter().any(|m| m.contains("wasn't used")), "{:?}", notices_from(&s, mark));

        // Even when the unselected input has no features inside the extent, the selected input
        // contributes so the run succeeds and only the selected row is merged.
        s.project.gp_env.extent = Some(rustgis_geom::Extent::new(50.0, 50.0, 55.0, 55.0));
        let mark = s.notice_mark();
        s.run("gp.run", &json!({"tool": "merge", "params": {"inputs": ["A", "C"], "output": "MergedEmptyPlusSel"}})).unwrap();
        let empty_plus_sel = &s.map().layer_by_name("MergedEmptyPlusSel").unwrap().dataset;
        assert_eq!(text_col(empty_plus_sel, "name"), vec!["c_out1"]);
        assert!(!notices_from(&s, mark).iter().any(|m| m.contains("wasn't used")), "{:?}", notices_from(&s, mark));

        // When every input has a selection, the selection wins and no "wasn't used" notice fires.
        s.map_mut().layer_mut(id_a).unwrap().selection = vec![1];
        let mark = s.notice_mark();
        s.run("gp.run", &json!({"tool": "merge", "params": {"inputs": ["A", "C"], "output": "MergedBothSel"}})).unwrap();
        let both_sel = &s.map().layer_by_name("MergedBothSel").unwrap().dataset;
        assert_eq!(text_col(both_sel, "name"), vec!["a_out", "c_out1"]);
        assert!(!notices_from(&s, mark).iter().any(|m| m.contains("wasn't used")), "{:?}", notices_from(&s, mark));
    }

    #[test]
    fn env_extent_notices_network_and_raster_and_is_quiet_for_buffer_and_no_layer() {
        let mut s = Session::new(crate::Project::default());
        let mut roads = Dataset::new("Roads", GeometryType::Polyline, vec![Field::new("id", FieldType::Integer)]);
        roads.push_next(Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(0.01, 0.0)]])), vec![Attr::Int(1)]);
        roads.push_next(Some(Geometry::Line(vec![vec![Coord::new(0.01, 0.0), Coord::new(0.02, 0.0)]])), vec![Attr::Int(2)]);
        s.map_mut().add_dataset(roads);

        s.map_mut().add_dataset(named_points("Starts", &[("s0", 0.0, 0.0)]));

        let gt = rustgis_data::raster::GeoTransform { origin_x: 0.0, origin_y: 3.0, pixel_width: 1.0, pixel_height: -1.0 };
        let dem = rustgis_data::raster::Raster::new(
            "Dem",
            3,
            3,
            vec![vec![0.0, 20.0, 40.0, 20.0, 40.0, 60.0, 40.0, 60.0, 80.0]],
            gt,
            Crs::LonLat,
            None,
            rustgis_data::raster::ColorHint::Gray,
            "Float32",
        )
        .unwrap();
        s.map_mut().add_raster("Dem", rustgis_map::RasterLayer::from_path(dem, "dem.tif"));

        // Trace Network without an extent: baseline result, no notice.
        let mark = s.notice_mark();
        s.run("gp.run", &json!({"tool": "traceNetwork", "params": {"network": "Roads", "starts": "Starts", "output": "TracePlain"}}))
            .unwrap();
        let trace_plain = s.map().layer_by_name("TracePlain").unwrap().dataset.features.clone();
        assert!(!notices_from(&s, mark).iter().any(|m| m.contains("wasn't used")));

        // Set an extent covering only the first segment (not the second segment at 0.01..0.02).
        s.project.gp_env.extent = Some(rustgis_geom::Extent::new(-0.005, -0.005, 0.005, 0.005));

        // Trace Network runs on the whole network (same result) and says the extent wasn't used.
        let mark = s.notice_mark();
        s.run("gp.run", &json!({"tool": "traceNetwork", "params": {"network": "Roads", "starts": "Starts", "output": "TraceEnv"}}))
            .unwrap();
        let trace_env = &s.map().layer_by_name("TraceEnv").unwrap().dataset.features;
        assert_eq!(*trace_env, trace_plain, "network must not be cut by the environment's extent");
        let notices = notices_from(&s, mark);
        assert!(
            notices.iter().any(|m| m.contains("wasn't used") && m.contains("Trace Network") && m.contains("Roads")),
            "expected extent-unused notice for Trace Network: {notices:?}"
        );

        // Service Area also says the extent wasn't used.
        let mark = s.notice_mark();
        s.run(
            "gp.run",
            &json!({"tool": "serviceArea", "params": {"network": "Roads", "facilities": "Starts", "breaks": "5", "output": "ServiceEnv"}}),
        )
        .unwrap();
        let notices = notices_from(&s, mark);
        assert!(
            notices.iter().any(|m| m.contains("wasn't used") && m.contains("Service Area") && m.contains("Roads")),
            "expected extent-unused notice for Service Area: {notices:?}"
        );

        // A raster main input (Contour) says the extent wasn't used.
        let mark = s.notice_mark();
        s.run("gp.run", &json!({"tool": "contour", "params": {"input": "Dem", "levels": "40", "output": "ContoursEnv"}})).unwrap();
        let notices = notices_from(&s, mark);
        assert!(
            notices.iter().any(|m| m.contains("wasn't used") && m.contains("Contour") && m.contains("Dem")),
            "expected extent-unused notice for Contour: {notices:?}"
        );

        // Buffer with an extent: no "wasn't used" notice.
        let mark = s.notice_mark();
        s.run("gp.run", &json!({"tool": "buffer", "params": {"input": "Starts", "distance": 1, "output": "BufEnv"}})).unwrap();
        assert!(!notices_from(&s, mark).iter().any(|m| m.contains("wasn't used")), "{:?}", notices_from(&s, mark));

        // A tool that names no layer (Tissot): no "wasn't used" notice.
        let mark = s.notice_mark();
        s.run("gp.run", &json!({"tool": "tissot", "params": {"spacing": 90, "radius": 100, "output": "TissotEnv"}})).unwrap();
        assert!(!notices_from(&s, mark).iter().any(|m| m.contains("wasn't used")), "{:?}", notices_from(&s, mark));
    }

    #[test]
    fn env_extent_notes_null_geometry_features_left_out() {
        let mut s = Session::new(crate::Project::default());
        let mut a = named_points("A", &[("a_in", 1.0, 1.0)]);
        a.push_next(None, vec![Attr::Text("a_null".into())]);
        let id_a = s.map_mut().add_dataset(a);

        let mut b = named_points("B", &[("b_in", 2.0, 2.0)]);
        b.push_next(None, vec![Attr::Text("b_null1".into())]);
        b.push_next(None, vec![Attr::Text("b_null2".into())]);
        s.map_mut().add_dataset(b);

        s.map_mut().add_dataset(named_points("Clean", &[("c_in", 1.5, 1.5)]));

        // Without an extent, null-geometry features are kept and no extent notice fires.
        let mark = s.notice_mark();
        s.run("gp.run", &json!({"tool": "merge", "params": {"inputs": ["A", "Clean"], "output": "NoExtent"}})).unwrap();
        assert_eq!(text_col(&s.map().layer_by_name("NoExtent").unwrap().dataset, "name"), vec!["a_in", "a_null", "c_in"]);
        assert!(!notices_from(&s, mark).iter().any(|m| m.contains("without a geometry")), "{:?}", notices_from(&s, mark));

        // Under an extent, null-geometry rows across multiple restricted layers emit one combined
        // DroppedFeature loss notice with the total count and layer names.
        s.project.gp_env.extent = Some(rustgis_geom::Extent::new(-1.0, -1.0, 5.0, 5.0));
        let mark = s.notice_mark();
        s.run("gp.run", &json!({"tool": "merge", "params": {"inputs": ["A", "B"], "output": "WithNulls"}})).unwrap();
        assert_eq!(text_col(&s.map().layer_by_name("WithNulls").unwrap().dataset, "name"), vec!["a_in", "b_in"]);
        let dropped: Vec<_> = s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedFeature)).collect();
        assert_eq!(dropped.len(), 1, "expected one combined DroppedFeature notice: {dropped:?}");
        assert!(
            dropped[0]
                .text
                .contains("3 features without a geometry in A, B are not inside the environment's extent, so they were left out"),
            "{dropped:?}"
        );

        // Single restricted layer with 1 null-geometry row keeps its singular layer-prefixed text.
        let mark = s.notice_mark();
        s.run("gp.run", &json!({"tool": "merge", "params": {"inputs": ["A", "Clean"], "output": "OneNull"}})).unwrap();
        let dropped: Vec<_> = s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedFeature)).collect();
        assert_eq!(dropped.len(), 1, "{dropped:?}");
        assert!(
            dropped[0].text.contains("A: 1 feature without a geometry is not inside the environment's extent, so it was left out"),
            "{dropped:?}"
        );

        // Single restricted layer with 2 null-geometry rows keeps its plural layer-prefixed text.
        let mark = s.notice_mark();
        s.run("gp.run", &json!({"tool": "merge", "params": {"inputs": ["B", "Clean"], "output": "TwoNulls"}})).unwrap();
        let dropped: Vec<_> = s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedFeature)).collect();
        assert_eq!(dropped.len(), 1, "{dropped:?}");
        assert!(
            dropped[0].text.contains("B: 2 features without a geometry are not inside the environment's extent, so they were left out"),
            "{dropped:?}"
        );

        // Query-hidden null-geometry rows are not counted as dropped by the extent, for single-input
        // tools and Merge alike; null-geometry rows the query admits are still reported.
        s.map_mut().layer_mut(id_a).unwrap().definition_query = Some("name = 'a_in'".into());
        for params in [
            json!({"tool": "buffer", "params": {"input": "A", "distance": 1, "output": "BufQueryHidesNull"}}),
            json!({"tool": "merge", "params": {"inputs": ["A", "Clean"], "output": "MergeQueryHidesNull"}}),
        ] {
            let mark = s.notice_mark();
            s.run("gp.run", &params).unwrap();
            assert!(
                !s.notices_since(mark).iter().any(|n| n.loss() == Some(LossCode::DroppedFeature)),
                "{params}: {:?}",
                s.notices_since(mark)
            );
        }
        s.map_mut().layer_mut(id_a).unwrap().definition_query = Some("name <> 'other'".into());
        for params in [
            json!({"tool": "buffer", "params": {"input": "A", "distance": 1, "output": "BufQueryKeepsNull"}}),
            json!({"tool": "merge", "params": {"inputs": ["A", "Clean"], "output": "MergeQueryKeepsNull"}}),
        ] {
            let mark = s.notice_mark();
            s.run("gp.run", &params).unwrap();
            let dropped: Vec<_> = s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedFeature)).collect();
            assert_eq!(dropped.len(), 1, "{params}: {dropped:?}");
            assert!(
                dropped[0].text.contains("A: 1 feature without a geometry is not inside the environment's extent, so it was left out"),
                "{params}: {dropped:?}"
            );
        }
        s.map_mut().layer_mut(id_a).unwrap().definition_query = None;

        // Clean input under an extent: no null-geometry notice.
        let mark = s.notice_mark();
        s.run("gp.run", &json!({"tool": "merge", "params": {"inputs": ["Clean"], "output": "CleanOnly"}})).unwrap();
        assert!(!notices_from(&s, mark).iter().any(|m| m.contains("without a geometry")), "{:?}", notices_from(&s, mark));

        // Selected layer is not restricted by the extent, so no null-geometry notice fires for it.
        s.map_mut().layer_mut(id_a).unwrap().selection = vec![0];
        let mark = s.notice_mark();
        s.run("gp.run", &json!({"tool": "merge", "params": {"inputs": ["A", "Clean"], "output": "SelectedA"}})).unwrap();
        assert!(!notices_from(&s, mark).iter().any(|m| m.contains("without a geometry")), "{:?}", notices_from(&s, mark));
    }

    #[test]
    fn env_extent_merge_input_emptied_by_extent_and_query() {
        let mut s = Session::new(crate::Project::default());
        let id_a = s.map_mut().add_dataset(named_points("A", &[("near", 1.0, 1.0), ("far", 20.0, 20.0)]));
        s.map_mut().layer_mut(id_a).unwrap().definition_query = Some("name = 'far'".into());
        s.map_mut().add_dataset(named_points("B", &[("b_in", 2.0, 2.0)]));
        s.map_mut().add_dataset(named_points("C", &[("c_out", 30.0, 30.0)]));

        s.project.gp_env.extent = Some(rustgis_geom::Extent::new(-1.0, -1.0, 5.0, 5.0));

        // Extent leaves A with `near`, query empties A, but B contributes: Merge succeeds with B only.
        s.run("gp.run", &json!({"tool": "merge", "params": {"inputs": ["A", "B"], "output": "MergedAB"}})).unwrap();
        assert_eq!(text_col(&s.map().layer_by_name("MergedAB").unwrap().dataset, "name"), vec!["b_in"]);

        // Same with C wholly outside too: no input contributes, so the run is refused.
        let err = s.run("gp.run", &json!({"tool": "merge", "params": {"inputs": ["A", "C"], "output": "MergedAC"}})).unwrap_err();
        assert!(err.contains("inside the environment's extent"), "{err}");

        // Single-input tool still refuses when extent + query empties its input.
        let err = s.run("gp.run", &json!({"tool": "buffer", "params": {"input": "A", "distance": 1, "output": "BufA"}})).unwrap_err();
        assert!(err.contains("definition query hides every feature"), "{err}");

        // Without an extent, a query that hides every feature by itself is still refused for Merge.
        s.project.gp_env.extent = None;
        s.map_mut().layer_mut(id_a).unwrap().definition_query = Some("name = 'nobody'".into());
        let err = s.run("gp.run", &json!({"tool": "merge", "params": {"inputs": ["A", "B"], "output": "NoExtentHidden"}})).unwrap_err();
        assert!(err.contains("definition query hides every feature"), "{err}");
    }

    #[test]
    fn env_extent_merge_input_without_rows_keeps_zm() {
        let mut s = Session::new(crate::Project::default());
        let mut a = Dataset::new("A", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        let zm = rustgis_data::Zm::new(Some(vec![12.5]), Some(vec![3.25])).unwrap();
        let shape = rustgis_data::Shape::with_zm(Geometry::Point(Coord::new(0.0, 0.0)), zm).unwrap();
        a.push_next_shape(Some(shape), vec![Attr::Text("a_zm".into())]);
        s.map_mut().add_dataset(a);
        s.map_mut().add_dataset(named_points("B", &[("b_flat", 30.0, 0.0)]));

        // With extent around A only: B contributes no rows, so output keeps A's Z and M.
        s.project.gp_env.extent = Some(rustgis_geom::Extent::new(-1.0, -1.0, 5.0, 5.0));
        let mark = s.notice_mark();
        s.run("gp.run", &json!({"tool": "merge", "params": {"inputs": ["A", "B"], "output": "MergedZM"}})).unwrap();
        let kept = &s.map().layer_by_name("MergedZM").unwrap().dataset;
        assert_eq!(kept.features.len(), 1);
        assert_eq!(kept.features.zm(0).as_deref().and_then(rustgis_data::Zm::z), Some(&[12.5][..]));
        assert_eq!(kept.features.zm(0).as_deref().and_then(rustgis_data::Zm::m), Some(&[3.25][..]));
        assert!(!s.notices_since(mark).iter().any(|n| n.loss() == Some(LossCode::DroppedZm)));

        // Without an extent, both rows contribute and keep their own dimensions.
        s.project.gp_env.extent = None;
        let mark = s.notice_mark();
        s.run("gp.run", &json!({"tool": "merge", "params": {"inputs": ["A", "B"], "output": "MergedBoth"}})).unwrap();
        let kept = &s.map().layer_by_name("MergedBoth").unwrap().dataset;
        assert_eq!(kept.features.len(), 2);
        assert_eq!(kept.features.zm(0).as_deref().and_then(rustgis_data::Zm::z), Some(&[12.5][..]));
        assert_eq!(kept.features.zm(0).as_deref().and_then(rustgis_data::Zm::m), Some(&[3.25][..]));
        assert_eq!(kept.features.zm(1), None);
        assert!(!s.notices_since(mark).iter().any(|n| n.loss() == Some(LossCode::DroppedZm)));
    }

    #[test]
    fn env_extent_ignores_non_vector_layers_inputs_param() {
        static TEXT_INPUTS: [rustgis_analysis::ParamSpec; 2] = [
            rustgis_analysis::ParamSpec {
                name: "inputs",
                label: "Inputs",
                kind: rustgis_analysis::ParamKind::Text,
                required: false,
                default: "",
                help: "",
            },
            rustgis_analysis::ParamSpec {
                name: "layer",
                label: "Layer",
                kind: rustgis_analysis::ParamKind::VectorLayer,
                required: true,
                default: "",
                help: "",
            },
        ];
        fn dummy(_: &dyn rustgis_analysis::Inputs, _: &Value) -> Result<rustgis_analysis::ToolResult, String> {
            Err("unused".into())
        }
        let spec = rustgis_analysis::ToolSpec {
            id: "plugin.demo",
            name: "Demo",
            toolbox: "Plugins",
            summary: "",
            params: &TEXT_INPUTS,
            run: dummy,
        };
        let mut s = Session::new(crate::Project::default());
        s.map_mut().add_dataset(named_points("A", &[("a_out", 20.0, 20.0)]));
        s.map_mut().add_dataset(named_points("B", &[("b_in", 1.0, 1.0)]));
        s.project.gp_env.extent = Some(rustgis_geom::Extent::new(-1.0, -1.0, 5.0, 5.0));

        let full = std::collections::HashMap::new();
        let params = json!({"inputs": "A;B", "layer": "A"});
        let mut messages = Vec::new();
        let mut losses = Vec::new();
        let out = env_inputs(s.map(), &full, &s.project.gp_env, Some(&spec), &params, &mut messages, &mut losses).unwrap();
        assert!(!out.multi_input);
        assert!(out.rows.is_empty());
        assert!(messages.iter().any(|m| m.contains("wasn't used") && m.contains("Demo") && m.contains("A")), "{messages:?}");
    }

    /// The same for the selection a `selectedOnly: false` run sets aside (#5994).
    #[test]
    fn a_text_parameter_named_input_keeps_that_layers_selection() {
        use rustgis_analysis::{ParamKind as K, ParamSpec, ToolSpec};
        const fn p(name: &'static str, kind: K, default: &'static str) -> ParamSpec {
            ParamSpec { name, label: name, kind, required: false, default, help: "" }
        }
        static TEXT: [ParamSpec; 2] = [p("selectedOnly", K::Bool, "true"), p("input", K::Text, "")];
        static LAYER: [ParamSpec; 2] = [p("selectedOnly", K::Bool, "true"), p("input", K::VectorLayer, "")];
        fn dummy(_: &dyn rustgis_analysis::Inputs, _: &Value) -> Result<rustgis_analysis::ToolResult, String> {
            Err("unused".into())
        }
        let mut s = Session::new(crate::Project::default());
        let id = s.map_mut().add_dataset(named_points("A", &[("a", 1.0, 1.0), ("b", 2.0, 2.0)]));
        s.map_mut().layer_mut(id).unwrap().selection.push(0);
        let params = json!({"input": "A", "selectedOnly": false});
        for (declared, left) in [(&TEXT, 1), (&LAYER, 0)] {
            let spec = ToolSpec { id: "plugin.demo", name: "Demo", toolbox: "Plugins", summary: "", params: declared, run: dummy };
            let snap = without_selection(Snapshot::of(&s), Some(&spec), &params);
            assert_eq!(snap.map.layer_by_name("A").unwrap().selected_count(), left);
        }
    }

    /// A plugin's text parameter named as a main input isn't that layer, even when it holds the
    /// layer's name: nothing of the layer is cut or refused, and the layer input after it is cut
    /// (#5994).
    #[test]
    fn a_text_parameter_named_as_an_input_is_not_cut_to_the_extent() {
        use rustgis_analysis::{ParamKind as K, ParamSpec, ToolSpec};
        const fn p(name: &'static str, kind: K) -> ParamSpec {
            ParamSpec { name, label: name, kind, required: false, default: "", help: "" }
        }
        static PARAMS: [ParamSpec; 4] =
            [p("target", K::Text), p("input", K::RasterLayers), p("polygons", K::PolygonLayer), p("zones", K::VectorLayers)];
        fn dummy(_: &dyn rustgis_analysis::Inputs, _: &Value) -> Result<rustgis_analysis::ToolResult, String> {
            Err("unused".into())
        }
        let spec = ToolSpec { id: "plugin.demo", name: "Demo", toolbox: "Plugins", summary: "", params: &PARAMS, run: dummy };
        let mut s = Session::new(crate::Project::default());
        s.map_mut().add_dataset(named_points("A", &[("a_out", 20.0, 20.0)]));
        s.map_mut().add_dataset(named_points("B", &[("b_in", 1.0, 1.0), ("b_out", 20.0, 20.0)]));
        s.project.gp_env.extent = Some(rustgis_geom::Extent::new(-1.0, -1.0, 5.0, 5.0));
        let full = std::collections::HashMap::new();
        let run = |params: Value| {
            let (mut messages, mut losses) = (Vec::new(), Vec::new());
            let out = env_inputs(s.map(), &full, &s.project.gp_env, Some(&spec), &params, &mut messages, &mut losses);
            out.map(|out| (out.restricted, out.rows, messages))
        };
        let (restricted, rows, _) = run(json!({"target": "A"})).unwrap();
        assert!(restricted.is_empty() && rows.is_empty(), "{restricted:?} {rows:?}");
        let (restricted, rows, _) = run(json!({"target": "A", "polygons": "B"})).unwrap();
        assert_eq!(restricted, ["B"]);
        assert_eq!(rows.get("b"), Some(&vec![0]));
        // A parameter that takes a list of layers is a layer input too.
        let (restricted, ..) = run(json!({"zones": "B"})).unwrap();
        assert_eq!(restricted, ["B"]);
        // So is a list of rasters, which is never cut, nor passed over for the input after it.
        let (restricted, ..) = run(json!({"input": "dem", "polygons": "B"})).unwrap();
        assert!(restricted.is_empty(), "{restricted:?}");
    }
}

#[cfg(test)]
mod large_select_tests {
    use super::*;
    use rustgis_data::source::{self, FeatureSource};
    use rustgis_data::{Field, FieldType, Geometry, GeometryType, Value as Attr};
    use rustgis_geom::{Coord, Extent};
    use rustgis_map::source::SourceLayer;

    struct ResetPieced {
        piece: Option<usize>,
        threshold: Option<u64>,
    }
    impl ResetPieced {
        fn force(piece: usize, threshold: u64) -> Self {
            Self {
                piece: TEST_PIECE_BYTES.with(|c| c.replace(Some(piece))),
                threshold: TEST_LOAD_BUDGET.with(|c| c.replace(Some(threshold))),
            }
        }
    }
    impl Drop for ResetPieced {
        fn drop(&mut self) {
            TEST_PIECE_BYTES.with(|c| c.set(self.piece));
            TEST_LOAD_BUDGET.with(|c| c.set(self.threshold));
        }
    }

    fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> Geometry {
        Geometry::Polygon(vec![vec![vec![
            Coord::new(x0, y0),
            Coord::new(x1, y0),
            Coord::new(x1, y1),
            Coord::new(x0, y1),
            Coord::new(x0, y0),
        ]]])
    }

    fn select_fixture() -> (Dataset, Dataset) {
        let mut input = Dataset::new("Parcels", GeometryType::Polygon, vec![Field::new("id", FieldType::Integer)]);
        // 0: strictly inside selector A [0..2, 0..2]
        input.push(Some(rect(0.4, 0.4, 0.8, 0.8)), vec![Attr::Int(1)]);
        // 1: crosses selector A edge (center outside A, at 2.2)
        input.push(Some(rect(1.8, 0.4, 2.6, 0.8)), vec![Attr::Int(2)]);
        // 2: encloses selector B [4.2..4.4, 0.2..0.4]
        input.push(Some(rect(4.0, 0.0, 5.0, 1.0)), vec![Attr::Int(3)]);
        // 3: near selector A (about 11 km east at lon 2.1, lat 0.5 -> wait: 0.1 deg ~ 11.1 km)
        input.push(Some(rect(2.05, 0.45, 2.08, 0.55)), vec![Attr::Int(4)]);
        // 4: far away (lon 10..11)
        input.push(Some(rect(10.0, 10.0, 10.5, 10.5)), vec![Attr::Int(5)]);
        // 5: null geometry (must be excluded even under invert)
        input.push(None, vec![Attr::Int(6)]);
        // 6: inside selector B [4.2..4.4, 0.2..0.4] (exact match / overlap)
        input.push(Some(rect(4.25, 0.25, 4.35, 0.35)), vec![Attr::Int(7)]);

        let mut select = Dataset::new("Zones", GeometryType::Polygon, vec![Field::new("zone", FieldType::Integer)]);
        select.push(Some(rect(0.0, 0.0, 2.0, 2.0)), vec![Attr::Int(10)]);
        select.push(Some(rect(4.2, 0.2, 4.4, 0.4)), vec![Attr::Int(20)]);
        select.push(None, vec![Attr::Int(30)]);
        (input, select)
    }

    /// Creates a pair of sessions: `(streamed_session, loaded_session)` with identical visible
    /// window rows (the full fixture loaded into the streamed layer's window so selection indices
    /// can be compared 1-to-1 with the loaded layer).
    fn pair_sessions(input: &Dataset, select: &Dataset) -> (Session, Session) {
        let bytes = source::parquet::write_in(input, input.coord_crs()).unwrap();
        let handle = source::open_bytes("parcels.parquet", bytes, None).unwrap();
        let mut streamed = Session::new(crate::Project::default());
        let src_layer = SourceLayer::from_path("parcels.parquet", None, handle);
        let sid = streamed.map_mut().add_streamed("Parcels", src_layer);
        // Populate the streamed layer's display window with all rows from its source so
        // window row indices match the loaded layer's row indices 1-to-1.
        let window_ds = streamed.map().layer(sid).unwrap().load_all().unwrap();
        streamed.map_mut().layer_mut(sid).unwrap().dataset = window_ds;
        streamed.map_mut().add_dataset(select.clone());

        let mut loaded = Session::new(crate::Project::default());
        loaded.map_mut().add_dataset(input.clone());
        loaded.map_mut().add_dataset(select.clone());
        (streamed, loaded)
    }

    /// Streamed pieced Select Layer By Location matches the loaded run bit-for-bit across every
    /// relationship, distance, Invert, and selection mode (new, add, remove, subset), including
    /// empty geometry, definition query, selector selection, processing extent, and another CRS.
    #[test]
    fn pieced_select_by_location_matches_loaded_on_every_mode_relationship_and_context() {
        let _reset = ResetPieced::force(1, 0);
        let (input, select) = select_fixture();

        // Confirm pieced path is actually taken for streamed input, and NOT for loaded input.
        let (streamed_check, loaded_check) = pair_sessions(&input, &select);
        let spec = rustgis_analysis::TOOLS.iter().find(|t| t.id == "selectByLocation");
        let probe_params = json!({"input": "Parcels", "select": "Zones", "relationship": "Intersects", "mode": "new"});
        let st = streamed_inputs_with(streamed_check.map(), spec, &probe_params, false, None, true).unwrap();
        assert!(matches!(st.pieced.as_ref().map(|p| &p.source), Some(PiecedSource::Whole(_))), "expected WholePieces");
        assert!(st.full["parcels"].features.is_empty());
        let ld = streamed_inputs_with(loaded_check.map(), spec, &probe_params, false, None, true).unwrap();
        assert!(ld.pieced.is_none(), "loaded layer must stay on today's path");
        // A selection on the streamed layer names rows of its window: the run keeps to the window.
        let mut selected = streamed_check;
        let sid = selected.map().layer_by_name("Parcels").unwrap().id;
        selected.map_mut().layer_mut(sid).unwrap().selection = vec![0, 4];
        let st = streamed_inputs_with(selected.map(), spec, &probe_params, false, None, true).unwrap();
        assert!(st.pieced.is_none(), "a selection keeps the window path");

        let cases = [
            json!({"relationship": "Intersects"}),
            json!({"relationship": "Intersects", "distance": 10.0, "units": "Kilometers"}),
            json!({"relationship": "Contains"}),
            json!({"relationship": "Within"}),
            json!({"relationship": "Have their center in"}),
            json!({"relationship": "Within a distance", "distance": 10.0, "units": "Kilometers"}),
        ];

        for base in &cases {
            for invert in ["No", "Yes"] {
                let (mut s_stream, mut s_load) = pair_sessions(&input, &select);
                let sid = s_stream.map().layer_by_name("Parcels").unwrap().id;
                let lid = s_load.map().layer_by_name("Parcels").unwrap().id;

                // Read in pieces, the layer has no selection to start from.
                for mode in ["new", "add", "remove", "subset"] {
                    s_stream.map_mut().layer_mut(sid).unwrap().selection.clear();
                    s_load.map_mut().layer_mut(lid).unwrap().selection.clear();

                    let mut p = base.clone();
                    let obj = p.as_object_mut().unwrap();
                    obj.insert("input".into(), json!("Parcels"));
                    obj.insert("select".into(), json!("Zones"));
                    obj.insert("invert".into(), json!(invert));
                    obj.insert("mode".into(), json!(mode));

                    let out_s = s_stream.run("gp.run", &json!({"tool": "selectByLocation", "params": p})).unwrap();
                    let out_l = s_load.run("gp.run", &json!({"tool": "selectByLocation", "params": p})).unwrap();
                    assert_eq!(out_s, out_l, "reply mismatch for {p}");
                    assert_eq!(
                        s_stream.map().layer(sid).unwrap().selection,
                        s_load.map().layer(lid).unwrap().selection,
                        "selection mismatch for {p}"
                    );
                }
            }
        }

        // Definition query on input + selection on select layer.
        {
            let (mut s_stream, mut s_load) = pair_sessions(&input, &select);
            s_stream.run("layer.definitionQuery", &json!({"layer": "Parcels", "where": "id >= 2"})).unwrap();
            s_load.run("layer.definitionQuery", &json!({"layer": "Parcels", "where": "id >= 2"})).unwrap();
            let sz_s = s_stream.map().layer_by_name("Zones").unwrap().id;
            let sz_l = s_load.map().layer_by_name("Zones").unwrap().id;
            s_stream.map_mut().layer_mut(sz_s).unwrap().selection = vec![1];
            s_load.map_mut().layer_mut(sz_l).unwrap().selection = vec![1];
            let p = json!({"input": "Parcels", "select": "Zones", "relationship": "Intersects", "mode": "new"});
            let out_s = s_stream.run("gp.run", &json!({"tool": "selectByLocation", "params": p})).unwrap();
            let out_l = s_load.run("gp.run", &json!({"tool": "selectByLocation", "params": p})).unwrap();
            assert_eq!(out_s, out_l);
            assert_eq!(
                s_stream.map().layer_by_name("Parcels").unwrap().selection,
                s_load.map().layer_by_name("Parcels").unwrap().selection
            );
        }

        // Processing extent: Select By Location runs on every feature and notes the extent wasn't
        // used, matching whether the extent covers any feature or not.
        {
            let (mut s_stream, mut s_load) = pair_sessions(&input, &select);
            for extent in [Extent::new(0.0, 0.0, 5.0, 5.0), Extent::new(50.0, 50.0, 51.0, 51.0)] {
                let sid = s_stream.map().layer_by_name("Parcels").unwrap().id;
                let lid = s_load.map().layer_by_name("Parcels").unwrap().id;
                s_stream.map_mut().layer_mut(sid).unwrap().selection.clear();
                s_load.map_mut().layer_mut(lid).unwrap().selection.clear();
                s_stream.project.gp_env.extent = Some(extent);
                s_load.project.gp_env.extent = Some(extent);
                let p = json!({"input": "Parcels", "select": "Zones", "relationship": "Intersects", "mode": "new"});
                let mark_s = s_stream.notice_mark();
                let mark_l = s_load.notice_mark();
                s_stream.run("gp.run", &json!({"tool": "selectByLocation", "params": p})).unwrap();
                s_load.run("gp.run", &json!({"tool": "selectByLocation", "params": p})).unwrap();
                assert_eq!(
                    s_stream.map().layer_by_name("Parcels").unwrap().selection,
                    s_load.map().layer_by_name("Parcels").unwrap().selection
                );
                let notices_s: Vec<String> = s_stream.notices_since(mark_s).iter().map(|n| n.text.clone()).collect();
                let notices_l: Vec<String> = s_load.notices_since(mark_l).iter().map(|n| n.text.clone()).collect();
                assert_eq!(notices_s, notices_l);
                assert!(notices_s.iter().any(|m| m.contains("wasn't used")), "{notices_s:?}");
            }
        }

        // Another coordinate system: input in UTM 31N (EPSG:32631), select in WGS84 (EPSG:4326).
        {
            let utm = Crs::from_epsg(32631).unwrap();
            let mut utm_input = input.clone();
            utm_input.hold_in(utm).unwrap();
            let (mut s_stream, mut s_load) = pair_sessions(&utm_input, &select);
            let p = json!({"input": "Parcels", "select": "Zones", "relationship": "Intersects", "mode": "new"});
            let out_s = s_stream.run("gp.run", &json!({"tool": "selectByLocation", "params": p})).unwrap();
            let out_l = s_load.run("gp.run", &json!({"tool": "selectByLocation", "params": p})).unwrap();
            assert_eq!(out_s, out_l);
            assert_eq!(
                s_stream.map().layer_by_name("Parcels").unwrap().selection,
                s_load.map().layer_by_name("Parcels").unwrap().selection
            );
        }
    }

    /// A streamed source whose whole read is refused for exceeding the whole-read budget still
    /// succeeds via pieced Select Layer By Location (fails without pieced streaming).
    #[test]
    fn pieced_select_by_location_succeeds_when_whole_read_is_refused_for_budget() {
        struct BudgetRefusedWhole(Box<dyn FeatureSource>, std::sync::Arc<std::sync::atomic::AtomicBool>);
        impl FeatureSource for BudgetRefusedWhole {
            fn info(&self) -> &source::SourceInfo {
                self.0.info()
            }
            fn coord_crs(&self) -> Crs {
                self.0.coord_crs()
            }
            fn visits_chunks(&self) -> bool {
                self.0.visits_chunks()
            }
            fn visit_chunks(
                &self,
                extent: Option<Extent>,
                bytes: usize,
                visit: &mut dyn FnMut(Vec<rustgis_data::Feature>) -> rustgis_data::Result<()>,
            ) -> rustgis_data::Result<source::Batch> {
                // The pieces are the whole source in chunks of the forced piece size (1 byte).
                if extent.is_some() || bytes > 1 {
                    return Err(self.refuse());
                }
                self.0.visit_chunks(extent, bytes, visit)
            }
            // Every read but the pieces is refused for its size, an area read as a whole one.
            fn read(&self, _: &source::Request) -> rustgis_data::Result<source::Batch> {
                Err(self.refuse())
            }
        }
        impl BudgetRefusedWhole {
            fn refuse(&self) -> rustgis_data::DataError {
                self.1.store(true, std::sync::atomic::Ordering::Relaxed);
                rustgis_data::DataError::Format(format!("the whole-read budget is 256 MiB. {}.", source::WHOLE_READ_ADVICE))
            }
        }

        // A budget the layer fits: it is read at once first, and that read is refused.
        let _reset = ResetPieced::force(1, u64::MAX);
        let (input, select) = select_fixture();
        let bytes = source::parquet::write_in(&input, input.coord_crs()).unwrap();
        let raw = source::open_bytes("parcels.parquet", bytes, None).unwrap();
        let refused = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut s = Session::new(crate::Project::default());
        let source = Box::new(BudgetRefusedWhole(raw, refused.clone()));
        let sid = s.map_mut().add_streamed("Parcels", SourceLayer::from_path("parcels.parquet", None, source));
        s.map_mut().layer_mut(sid).unwrap().dataset = input.clone();
        s.map_mut().add_dataset(select);

        let p = json!({"input": "Parcels", "select": "Zones", "relationship": "Intersects", "mode": "new"});
        let out = s.run("gp.run", &json!({"tool": "selectByLocation", "params": p})).unwrap();
        assert!(refused.load(std::sync::atomic::Ordering::Relaxed), "a read was tried and refused");
        assert_eq!(out, json!({"selected": 4}));
        assert_eq!(s.map().layer(sid).unwrap().selection, vec![0, 1, 2, 6]);
    }

    /// Cancelling a pieced Select Layer By Location midway selects nothing.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn pieced_select_by_location_cancel_midway_leaves_selection_unchanged() {
        let _reset = ResetPieced::force(1, 0);
        let (input, select) = select_fixture();
        let (mut s, _) = pair_sessions(&input, &select);
        let sid = s.map().layer_by_name("Parcels").unwrap().id;

        let p = json!({"input": "Parcels", "select": "Zones", "relationship": "Intersects", "mode": "new"});
        for look in [1, 2, 4] {
            let job = tool_start(&mut s, "selectByLocation", &p).unwrap();
            let id = job.id;
            let cancel = rustgis_analysis::control::Control::cancelled_at_look(look);
            let done = job.run(&cancel);
            tool_complete(&mut s, id, done).unwrap();
            let res = s.run("gp.finish", &json!({"id": id}));
            assert!(res.is_err(), "expected cancellation error at look {look}");
            assert!(s.map().layer(sid).unwrap().selection.is_empty(), "selection changed on cancel at look {look}");
        }
    }

    /// The refusals readers give for size read as such, so a tool reads in pieces; a Cancel or a
    /// broken file doesn't. An area past the feature read limit is one (an area read refused so
    /// while the whole read is past the budget too).
    #[test]
    fn size_refusals_read_as_refused_for_size() {
        for refused in [
            "parcels: the whole-read budget is 256 MiB. Clip or filter it first, or change the cap in Options.",
            "GeoParquet: the requested area exceeds the read budget; use a smaller clip area",
            "GeoParquet: the requested area exceeds the 10000000 feature read limit; use a smaller clip area",
            "FlatGeobuf: 12 index matches exceed the 10 feature read limit; use a smaller box",
            "parcels: the layer has 20000000 features, more than the 10000000 read at once",
        ] {
            assert!(refused_for_size(refused), "{refused}");
        }
        for other in ["cancelled", "parcels: the file is not a FlatGeobuf file", "GeoParquet: a row group is damaged"] {
            assert!(!refused_for_size(other), "{other}");
        }
    }

    /// A selection of 130 million rows takes a bit a row, and the ids of a read in their order
    /// one run.
    #[test]
    fn row_bitmap_and_id_runs_stay_compact() {
        let mut bitmap = rustgis_analysis::RowBitmap::new();
        bitmap.try_grow(130_000_000, None).unwrap();
        assert!(bitmap.storage_bytes() <= 17 * 1024 * 1024, "bitmap {} bytes", bitmap.storage_bytes());
        bitmap.set(0);
        bitmap.set(65_000_000);
        bitmap.set(129_999_999);
        assert_eq!(bitmap.count_ones(), 3);
        assert_eq!(bitmap.to_vec(), vec![0, 65_000_000, 129_999_999]);

        let kept = rustgis_data::memory::Kept::within(1 << 20);
        let mut runs = IdRuns::default();
        runs.extend(1..=100_000u64, &kept).unwrap();
        runs.extend(100_001..=200_000u64, &kept).unwrap();
        assert_eq!((runs.runs.len(), runs.ids.is_none()), (1, true));
        assert_eq!((runs.id(0), runs.id(199_999), runs.id(200_000)), (Some(1), Some(200_000), None));

        // Ids out of order keep a run each until runs would take more room than the ids.
        let mut few = IdRuns::default();
        few.extend([50u64, 10, 11, 5].into_iter(), &kept).unwrap();
        assert_eq!(few.runs.len(), 3);
        assert_eq!([few.id(0), few.id(1), few.id(2), few.id(3), few.id(4)], [Some(50), Some(10), Some(11), Some(5), None]);
        let mut scattered = IdRuns::default();
        scattered.extend((0..1000u64).map(|k| k * 7 % 1000 * 2), &kept).unwrap();
        assert!(scattered.runs.is_empty() && scattered.ids.as_ref().is_some_and(|ids| ids.len() == 1000));
        assert_eq!((scattered.id(3), scattered.id(999), scattered.id(1000)), (Some(42), Some(1986), None));

        // Runs are charged too: ids with a gap every fifth stay runs (one every four rows), refused at the budget.
        let tight = rustgis_data::memory::Kept::within(4096);
        let mut gaps = IdRuns::default();
        let refused = gaps.extend((0..100_000u64).filter(|k| k % 5 != 4), &tight).unwrap_err();
        assert!(refused.contains("filter it or clip it first"), "{refused}");
        assert!(gaps.ids.is_none() && tight.held() <= 4096);
    }

    /// A background Select Layer By Location that reads its streamed input in pieces, finished
    /// after the window moved, selects the features it chose where they are in the window then:
    /// none, with the notice, when the window holds none of them; exactly them when it holds them
    /// all.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_pieced_background_selection_follows_a_window_moved_before_it_is_finished() {
        use rustgis_analysis::control::Control;
        let _reset = ResetPieced::force(1, 0);
        let mut grid = Dataset::new("Grid", GeometryType::Point, vec![Field::new("i", FieldType::Integer)]);
        for i in 0..50 {
            for j in 0..50 {
                let c = Coord::new(-179.0 + 358.0 * f64::from(i) / 49.0, -80.0 + 160.0 * f64::from(j) / 49.0);
                grid.push(Some(Geometry::Point(c)), vec![Attr::Int(i64::from(i * 50 + j))]);
            }
        }
        let path = std::env::temp_dir().join(format!("rustgis-gp-{}-pieced-moved.fgb", std::process::id()));
        rustgis_data::io::write_path(&grid, &path).unwrap();
        let mut s = Session::new(crate::Project::default());
        s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true, "name": "Grid"})).unwrap();
        let mut area = Dataset::new("Area", GeometryType::Polygon, Vec::new());
        area.crs = Some(Crs::LonLat);
        area.push(Some(rect(0.0, 0.0, 40.0, 40.0)), Vec::new());
        super::super::layer::add_dataset(&mut s, area);
        let render = |s: &mut Session, e: Extent| {
            s.view_size = (800.0, 600.0);
            s.zoom_to(&e);
            let v = crate::render::View { width: 800.0, height: 600.0, pixels_per_point: 1.0, camera: s.map().camera, sky: false };
            crate::render::render_png(s.map_mut(), &v).unwrap();
        };
        let sorted_ids = |s: &Session, rows: &mut dyn Iterator<Item = usize>| -> Vec<u64> {
            let l = s.map().layer_by_name("Grid").unwrap();
            let mut ids: Vec<u64> = rows.filter_map(|r| l.dataset.features.row(r).map(|f| f.id())).collect();
            ids.sort_unstable();
            ids
        };
        let inside = |s: &Session| -> Vec<u64> {
            let l = s.map().layer_by_name("Grid").unwrap();
            let within =
                |g: Option<&Geometry>| matches!(g, Some(Geometry::Point(c)) if (0.0..=40.0).contains(&c.x) && (0.0..=40.0).contains(&c.y));
            sorted_ids(s, &mut (0..l.dataset.features.len()).filter(|&r| within(l.dataset.features.geometry(r).as_deref())))
        };
        let params = json!({"input": "Grid", "select": "Area", "relationship": "Intersects", "mode": "new"});
        let run_until_finish = |s: &mut Session, then: Extent| {
            render(s, Extent::new(0.0, 0.0, 30.0, 30.0));
            let run = tool_start(s, "selectByLocation", &params).unwrap();
            let (id, done) = (run.id, run.run(&Control::new()));
            assert!(
                matches!(&done.result, Ok(r) if matches!(r.output, Output::SelectionBitmap { .. })),
                "the run reads its input in pieces"
            );
            tool_complete(s, id, done).unwrap();
            render(s, then);
            id
        };

        // The window moved to where the area isn't: nothing is selected, and that is said.
        let id = run_until_finish(&mut s, Extent::new(-170.0, -70.0, -100.0, -10.0));
        assert!(inside(&s).is_empty());
        s.run("gp.finish", &json!({"id": id})).unwrap();
        let l = s.map().layer_by_name("Grid").unwrap();
        assert!(l.selection.is_empty(), "selected {:?}", sorted_ids(&s, &mut l.selection.clone().into_iter()));
        let said = &s.project.gp_history.last().unwrap().messages;
        assert!(said.iter().any(|m| m.contains("outside the part of it read for the view")), "{said:?}");

        // Moved to take in the whole area: exactly the features it chose.
        let id = run_until_finish(&mut s, Extent::new(-10.0, -10.0, 60.0, 60.0));
        let expected = inside(&s);
        s.run("gp.finish", &json!({"id": id})).unwrap();
        let selection = s.map().layer_by_name("Grid").unwrap().selection.clone();
        assert!(!expected.is_empty());
        assert_eq!(sorted_ids(&s, &mut selection.into_iter()), expected);
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod large_count_and_join_tests {
    use super::*;
    use rustgis_data::source::{self, FeatureSource};
    use rustgis_data::{Field, FieldType, Geometry, GeometryType, Value as Attr};
    use rustgis_geom::{Coord, Extent};
    use rustgis_map::source::SourceLayer;

    struct ResetPieced {
        piece: Option<usize>,
        threshold: Option<u64>,
    }
    impl ResetPieced {
        fn force(piece: usize, threshold: u64) -> Self {
            Self {
                piece: TEST_PIECE_BYTES.with(|c| c.replace(Some(piece))),
                threshold: TEST_LOAD_BUDGET.with(|c| c.replace(Some(threshold))),
            }
        }
    }
    impl Drop for ResetPieced {
        fn drop(&mut self) {
            TEST_PIECE_BYTES.with(|c| c.set(self.piece));
            TEST_LOAD_BUDGET.with(|c| c.set(self.threshold));
        }
    }

    fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> Geometry {
        Geometry::Polygon(vec![vec![vec![
            Coord::new(x0, y0),
            Coord::new(x1, y0),
            Coord::new(x1, y1),
            Coord::new(x0, y1),
            Coord::new(x0, y0),
        ]]])
    }

    fn fixtures() -> (Dataset, Dataset) {
        let mut zones = Dataset::new("Zones", GeometryType::Polygon, vec![Field::new("zid", FieldType::Integer)]);
        zones.push(Some(rect(0.0, 0.0, 2.0, 2.0)), vec![Attr::Int(1)]);
        zones.push(Some(rect(3.0, 0.0, 5.0, 2.0)), vec![Attr::Int(2)]);
        zones.push(Some(rect(8.0, 8.0, 9.0, 9.0)), vec![Attr::Int(3)]);
        zones.push(None, vec![Attr::Int(4)]);

        let mut pts =
            Dataset::new("Pts", GeometryType::Point, vec![Field::new("val", FieldType::Integer), Field::new("label", FieldType::Text)]);
        pts.push(Some(Geometry::Point(Coord::new(0.5, 0.5))), vec![Attr::Int(10), Attr::Text("a".into())]);
        pts.push(Some(Geometry::Point(Coord::new(0.5, 0.5))), vec![Attr::Int(20), Attr::Text("b".into())]);
        pts.push(Some(Geometry::Point(Coord::new(3.5, 1.0))), vec![Attr::Int(30), Attr::Text("c".into())]);
        pts.push(Some(Geometry::Point(Coord::new(8.05, 8.5))), vec![Attr::Int(40), Attr::Text("d".into())]);
        pts.push(Some(Geometry::Point(Coord::new(9.05, 8.5))), vec![Attr::Int(50), Attr::Text("near".into())]);
        pts.push(None, vec![Attr::Int(60), Attr::Text("empty".into())]);
        (zones, pts)
    }

    fn pair(zones: &Dataset, pts: &Dataset) -> (Session, Session) {
        let bytes = source::parquet::write_in(pts, pts.coord_crs()).unwrap();
        let handle = source::open_bytes("pts.parquet", bytes, None).unwrap();
        let mut streamed = Session::new(crate::Project::default());
        streamed.map_mut().add_dataset(zones.clone());
        streamed.map_mut().add_streamed("Pts", SourceLayer::from_path("pts.parquet", None, handle));

        let mut loaded = Session::new(crate::Project::default());
        loaded.map_mut().add_dataset(zones.clone());
        loaded.map_mut().add_dataset(pts.clone());
        (streamed, loaded)
    }

    /// Streamed pieced Count Points and Spatial Join match loaded runs bit-for-bit, including
    /// definition queries, target selections, processing extents, and cross-CRS inputs.
    #[test]
    fn pieced_count_points_and_spatial_join_match_loaded_in_engine() {
        let _reset = ResetPieced::force(1, 0);
        let (zones, pts) = fixtures();

        // Count Points: default, definition query on points, cross-CRS (zones in UTM 31N).
        for (def_q, use_utm) in [(None, false), (Some("val >= 20"), false), (Some("@row_number <= 2"), false), (None, true)] {
            let mut z = zones.clone();
            if use_utm {
                z.hold_in(Crs::from_epsg(32631).unwrap()).unwrap();
            }
            let (mut s_stream, mut s_load) = pair(&z, &pts);
            if let Some(q) = def_q {
                s_stream.run("layer.definitionQuery", &json!({"layer": "Pts", "where": q})).unwrap();
                s_load.run("layer.definitionQuery", &json!({"layer": "Pts", "where": q})).unwrap();
            }
            let p = json!({"polygons": "Zones", "points": "Pts", "output": "Counts"});
            s_stream.run("gp.run", &json!({"tool": "countPoints", "params": p})).unwrap();
            s_load.run("gp.run", &json!({"tool": "countPoints", "params": p})).unwrap();
            let a = &s_stream.map().layer_by_name("Counts").unwrap().dataset;
            let b = &s_load.map().layer_by_name("Counts").unwrap().dataset;
            assert_eq!(a.fields, b.fields);
            assert_eq!(a.features, b.features, "countPoints mismatch def_q={def_q:?} utm={use_utm}");
        }

        // Spatial Join: Intersects (ExtentPieces), Closest & WithinDistance (WholePieces),
        // definition query on join, selection on target, processing extent, and cross-CRS.
        let join_cases = [
            json!({"target": "Zones", "join": "Pts", "match": "Intersects", "merge": [{"field": "val", "rule": "sum"}, {"field": "label", "rule": "join", "delimiter": ","}], "output": "Out"}),
            json!({"target": "Zones", "join": "Pts", "match": "Intersects", "operation": "Join one to many", "output": "Out"}),
            json!({"target": "Zones", "join": "Pts", "match": "Closest", "distanceField": "dist", "units": "Kilometers", "output": "Out"}),
            json!({"target": "Zones", "join": "Pts", "match": "Within a distance", "distance": 20.0, "units": "Kilometers", "distanceField": "dist", "output": "Out"}),
        ];
        for p in &join_cases {
            let (mut s_stream, mut s_load) = pair(&zones, &pts);
            s_stream.run("gp.run", &json!({"tool": "spatialJoin", "params": p})).unwrap();
            s_load.run("gp.run", &json!({"tool": "spatialJoin", "params": p})).unwrap();
            let a = &s_stream.map().layer_by_name("Out").unwrap().dataset;
            let b = &s_load.map().layer_by_name("Out").unwrap().dataset;
            assert_eq!(a.fields, b.fields);
            assert_eq!(a.features, b.features, "spatialJoin mismatch for {p}");
        }

        // Definition query on join + selection on target + cross-CRS + processing extent.
        {
            let mut z = zones.clone();
            z.hold_in(Crs::from_epsg(32631).unwrap()).unwrap();
            let (mut s_stream, mut s_load) = pair(&z, &pts);
            s_stream.run("layer.definitionQuery", &json!({"layer": "Pts", "where": "val >= 20"})).unwrap();
            s_load.run("layer.definitionQuery", &json!({"layer": "Pts", "where": "val >= 20"})).unwrap();
            let zid_s = s_stream.map().layer_by_name("Zones").unwrap().id;
            let zid_l = s_load.map().layer_by_name("Zones").unwrap().id;
            s_stream.map_mut().layer_mut(zid_s).unwrap().selection = vec![0, 1];
            s_load.map_mut().layer_mut(zid_l).unwrap().selection = vec![0, 1];
            let p = json!({"target": "Zones", "join": "Pts", "match": "Intersects", "output": "Out"});
            s_stream.run("gp.run", &json!({"tool": "spatialJoin", "params": p})).unwrap();
            s_load.run("gp.run", &json!({"tool": "spatialJoin", "params": p})).unwrap();
            assert_eq!(
                s_stream.map().layer_by_name("Out").unwrap().dataset.features,
                s_load.map().layer_by_name("Out").unwrap().dataset.features
            );
        }

        // Processing extent on Spatial Join target (no selection on target).
        {
            let (mut s_stream, mut s_load) = pair(&zones, &pts);
            s_stream.project.gp_env.extent = Some(Extent::new(0.0, 0.0, 5.0, 5.0));
            s_load.project.gp_env.extent = Some(Extent::new(0.0, 0.0, 5.0, 5.0));
            let p = json!({"target": "Zones", "join": "Pts", "match": "Intersects", "output": "Out"});
            s_stream.run("gp.run", &json!({"tool": "spatialJoin", "params": p})).unwrap();
            s_load.run("gp.run", &json!({"tool": "spatialJoin", "params": p})).unwrap();
            assert_eq!(
                s_stream.map().layer_by_name("Out").unwrap().dataset.features,
                s_load.map().layer_by_name("Out").unwrap().dataset.features
            );
        }
    }

    /// Count Points and Spatial Join read in pieces the points or join features whose read at
    /// once is refused for its size.
    #[test]
    fn pieced_count_points_and_spatial_join_succeed_when_whole_read_is_refused_for_budget() {
        struct BudgetRefusedWhole(Box<dyn FeatureSource>, std::sync::Arc<std::sync::atomic::AtomicBool>);
        impl FeatureSource for BudgetRefusedWhole {
            fn info(&self) -> &source::SourceInfo {
                self.0.info()
            }
            fn coord_crs(&self) -> Crs {
                self.0.coord_crs()
            }
            fn visits_chunks(&self) -> bool {
                self.0.visits_chunks()
            }
            fn visit_chunks(
                &self,
                extent: Option<Extent>,
                bytes: usize,
                visit: &mut dyn FnMut(Vec<rustgis_data::Feature>) -> rustgis_data::Result<()>,
            ) -> rustgis_data::Result<source::Batch> {
                // The pieces are the whole source in chunks of the forced piece size (1 byte).
                if extent.is_some() || bytes > 1 {
                    return Err(self.refuse());
                }
                self.0.visit_chunks(extent, bytes, visit)
            }
            // Every read but the pieces is refused for its size, an area read as a whole one.
            fn read(&self, _: &source::Request) -> rustgis_data::Result<source::Batch> {
                Err(self.refuse())
            }
        }
        impl BudgetRefusedWhole {
            fn refuse(&self) -> rustgis_data::DataError {
                self.1.store(true, std::sync::atomic::Ordering::Relaxed);
                rustgis_data::DataError::Format(format!("the whole-read budget is 256 MiB. {}.", source::WHOLE_READ_ADVICE))
            }
        }

        // A budget the points fit: each tool reads them at once first (Count Points the zones'
        // area of them, Spatial Join with Closest all of them), and that read is refused.
        let _reset = ResetPieced::force(1, u64::MAX);
        let (zones, pts) = fixtures();
        let bytes = source::parquet::write_in(&pts, pts.coord_crs()).unwrap();
        let raw = source::open_bytes("pts.parquet", bytes, None).unwrap();
        let refused = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut s = Session::new(crate::Project::default());
        s.map_mut().add_dataset(zones);
        s.map_mut().add_streamed("Pts", SourceLayer::from_path("pts.parquet", None, Box::new(BudgetRefusedWhole(raw, refused.clone()))));

        s.run("gp.run", &json!({"tool": "countPoints", "params": {"polygons": "Zones", "points": "Pts", "output": "Counts"}})).unwrap();
        assert!(refused.swap(false, std::sync::atomic::Ordering::Relaxed), "Count Points tried a read at once");
        let counts = s.map().layer_by_name("Counts").unwrap();
        assert_eq!(counts.dataset.features.len(), 4);
        assert_eq!(counts.dataset.value(0, 1).to_value(), Attr::Int(2));
        assert_eq!(counts.dataset.value(1, 1).to_value(), Attr::Int(1));

        s.run(
            "gp.run",
            // Closest reads the join layer whole: Intersects would read only the zones' area.
            &json!({"tool": "spatialJoin", "params": {"target": "Zones", "join": "Pts", "match": "Closest", "output": "Joined"}}),
        )
        .unwrap();
        assert!(refused.load(std::sync::atomic::Ordering::Relaxed), "Spatial Join tried the whole read");
        let joined = s.map().layer_by_name("Joined").unwrap();
        assert_eq!(joined.dataset.features.len(), 4);
        let counts: Vec<Attr> = (0..4).map(|r| joined.dataset.value(r, 1).to_value()).collect();
        assert_eq!(counts, [Attr::Int(1), Attr::Int(1), Attr::Int(1), Attr::Int(0)]);
    }
}
