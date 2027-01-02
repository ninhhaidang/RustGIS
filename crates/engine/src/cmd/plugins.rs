//! Plugins: install, list, enable and remove them, and run their commands against the session.
//!
//! A plugin command (`plugin:<plugin>/<command>`) runs through [`Session::run`] like any other:
//! one undo step, restored if it fails. While it runs, the plugin reaches the project through
//! the requests [`Bridge`] answers: RustGIS commands by id, and a few `host.*` requests for
//! reading layers and fetching documents (`host.fetch`, see [`fetch`]). What it may run depends
//! on the permissions it declared.

use std::sync::Arc;

use rustgis_plugins::{Host, Permission, Plugin};
use serde_json::{Value, json};

use super::{b, ps, uint};
use crate::{CmdResult, CommandSpec as C, Session};

#[path = "plugin_fetch.rs"]
pub mod fetch;
#[path = "plugin_geolibre.rs"]
pub mod geolibre_runs;
#[path = "plugin_summary.rs"]
pub mod summary;

pub fn commands() -> Vec<C> {
    vec![
        C::new("plugin.list", "Plugins", "Plugins › Manage", list).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Reserved)).view(),
        C::new("plugin.install", "Install Plugin", "Plugins › Manage", install).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Reserved).with(crate::policy::Effect::Files))
            .view()
            .params(r#"{"path": "a .rgplugin package, or a plugin folder (for development)"}"#),
        C::new("plugin.uninstall", "Uninstall Plugin", "Plugins › Manage", uninstall).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Reserved)).view().params(r#"{"id": plugin id}"#),
        C::new("plugin.enable", "Enable Plugin", "Plugins › Manage", enable).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Reserved)).view().params(r#"{"id": plugin id, "enabled"?: bool}"#),
        C::new("plugin.registry", "Browse Plugins", "Plugins › Manage", browse).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Reserved).with(crate::policy::Effect::Files))
            .view()
            .params(r#"{"url"?: "registry.json (default: https://plugins.rustgis.app/registry.json)"}"#),
        C::new("plugin.installFromRegistry", "Install Plugin From Registry", "Plugins › Manage", install_from_registry).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Reserved).with(crate::policy::Effect::Files))
            .view()
            .params(r#"{"id": plugin id, "url"?: registry.json}"#),
        C::new("plugin.panel", "Plugin Panel State", "Plugins", panel).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Reserved)).view().params(
            r#"{"id": plugin id, "values"?: {widget id: true/false, a whole number, [low, high] (a range), a form object of field values, a tree node's or a dropdown option's id, a date "YYYY-MM-DD", or a pick's place: {"lon", "lat"} or {"bbox": [west, south, east, north]} in degrees (null for none)}, "refresh"?: bool (run the panel's state command)}"#,
        ),
        C::new("plugin.prepare", "Prepare Plugin Environment", "Plugins › Manage", prepare).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Reserved))
            .read_ahead(PREPARING, true, |_, p, _| Ok(prepare_ahead(p).into()))
            .view()
            .params(r#"{"id": plugin id (a process plugin that declares "python": downloads its Python and packages)}"#),
    ]
}

/// A plugin's panel state (the panel's widgets' values and what the plugin said about them):
/// sets values first, then runs the panel's state command with `refresh`. The panel's front
/// end uses it to open the panel and for widgets that run no command.
fn panel(s: &mut Session, p: &Value) -> CmdResult {
    let id = ps(p, "id").ok_or("id is required")?;
    let plugin = rustgis_plugins::get(id).ok_or_else(|| format!("no plugin '{id}'"))?;
    if !plugin.enabled {
        return Err(format!("the plugin {} is disabled", plugin.manifest.name));
    }
    let decl = plugin.manifest.panel.clone().ok_or_else(|| format!("{} has no panel", plugin.manifest.name))?;
    let before = s.panel_state(id, &decl).clone();
    if let Some(values) = p.get("values") {
        let (values, moved) = placed(s, &decl, values);
        let state = s.panel_state(id, &decl);
        let set = state.set_values(&decl, &values);
        let dropped = state.value_report(&decl, &values, &set);
        for text in [dropped.notice(), moved].into_iter().flatten() {
            s.warn(format!("{}: {text}", plugin.manifest.name));
        }
    }
    if b(p, "refresh").unwrap_or(false) && !decl.state.is_empty() {
        // Refreshed, whether it works or not: a failure is said, not run again on every frame.
        s.panels_to_refresh.remove(id);
        // A failed refresh leaves the values as they were, as a failed command does.
        if let Err(e) = s.run(&rustgis_plugins::command_id(id, &decl.state), &json!({})) {
            *s.panel_state(id, &decl) = before;
            return Err(e);
        }
    }
    let state = s.plugin_panel(id).ok_or("the panel is unavailable")?;
    serde_json::to_value(state).map_err(|e| e.to_string())
}

/// Panel values given (`{"<widget>": value}`) with each pick's place also in the active map's
/// coordinates, worked out here whatever was given for them: `x` and `y` for a point, `extent`
/// (`[xmin, ymin, xmax, ymax]`, the box around it) for a box, and `crs`, the map's coordinate
/// system (`EPSG:3857` for Web Mercator and the globe). A place the projection can't show, or one
/// on another body's map, keeps only its degrees. Both are said, in the notice beside the values
/// (`None` when there is nothing to say), as are map coordinates given other than the map's,
/// which the map's replace. A place the panel can't read is left to its own report.
fn placed(s: &Session, decl: &rustgis_plugins::PanelDecl, given: &Value) -> (Value, Option<String>) {
    use rustgis_map::projection::Flat;
    let Some(given) = given.as_object() else { return (given.clone(), None) };
    if !decl.items.iter().any(|d| d.kind == "pick" && given.contains_key(d.key())) {
        return (Value::Object(given.clone()), None);
    }
    let (mut replaced, mut unplaced, mut clamped) = (Vec::new(), Vec::new(), Vec::new());
    let mut out = given.clone();
    let map = s.map();
    let flat = Flat::of(&map.projection);
    // A local engineering drawing's map: x and y are its metres, and the degrees a pick was read
    // in name no place on the globe, so they are left out (#1971).
    let engineering = map.projection == rustgis_map::Projection::Engineering;
    let crs = match (&map.projection, &flat) {
        _ if engineering => "ENGINEERING".to_string(),
        (rustgis_map::Projection::Custom(code), Flat::Custom(_)) => match rustgis_map::projection::lookup(code) {
            Ok((_, label)) if label.starts_with("EPSG:") || label.starts_with("ESRI:") => label,
            Ok((proj4, _)) => proj4,
            Err(_) => code.clone(),
        },
        _ => "EPSG:3857".to_string(),
    };
    for d in decl.items.iter().filter(|d| d.kind == "pick") {
        let Some(v) = out.get_mut(d.key()).and_then(Value::as_object_mut) else { continue };
        let was: Vec<(&str, Value)> = ["x", "y", "extent", "crs"].into_iter().filter_map(|k| Some((k, v.remove(k)?))).collect();
        // On a drawing's map, a pick given directly in local metres (with no geographic fields) is
        // kept as given for `pick_value` to validate (#1971).
        if engineering && !["lon", "lat", "bbox"].iter().any(|k| v.contains_key(*k)) {
            for (k, value) in was {
                v.insert(k.to_string(), value);
            }
            continue;
        }
        let num = |v: Option<&Value>| v.and_then(Value::as_f64).filter(|x| x.is_finite());
        let mut add = Vec::new();
        if !map.body().is_earth() {
            // Another body's map: no coordinates of Earth's to give.
        } else if d.picks_box() {
            let b: Option<Vec<f64>> = v.get("bbox").and_then(Value::as_array).map(|a| a.iter().filter_map(|x| num(Some(x))).collect());
            if let Some(&[west, south, east, north]) = b.as_deref() {
                // A box across the antimeridian is measured through it.
                let east = if east < west { east + 360.0 } else { east };
                let e = flat.extent(&crate::geom::Extent::new(west, south, east, north));
                if !e.is_empty() && [e.min_x, e.min_y, e.max_x, e.max_y].iter().all(|x| x.is_finite()) {
                    add.push(("extent", json!([e.min_x, e.min_y, e.max_x, e.max_y])));
                }
            }
        } else if let (Some(lon), Some(lat)) = (num(v.get("lon")), num(v.get("lat")))
            && let Some(m) = flat.forward_checked(crate::geom::Coord::new(lon, lat)).filter(|m| m.is_finite())
        {
            add.push(("x", json!(m.x)));
            add.push(("y", json!(m.y)));
        }
        if !add.is_empty() {
            add.push(("crs", json!(crs)));
        }
        let valid_geo = rustgis_plugins::panel::pick_value(d, &Value::Object(v.clone())).is_some_and(|p| !p.is_null());
        if valid_geo {
            if add.is_empty() {
                unplaced.push(d.key().to_string());
            }
            // Web Mercator (the globe's map coordinates too) stops at about 85° of latitude: a
            // place past it has its map coordinates at that edge.
            let lats: Vec<f64> = match v.get("bbox").and_then(Value::as_array) {
                Some(b) if d.picks_box() => [b.get(1), b.get(3)].into_iter().filter_map(num).collect(),
                _ => num(v.get("lat")).into_iter().collect(),
            };
            if matches!(flat, Flat::Mercator) && !engineering && !add.is_empty() && lats.iter().any(|l| l.abs() > crate::geom::MAX_LAT) {
                clamped.push(d.key().to_string());
            }
            let kept = |k: &str, a: &Value| add.iter().any(|(n, b)| *n == k && same_value(a, b));
            // With nothing of the map's to put there, given ones are left out: said as unplaced.
            if !add.is_empty() && was.iter().any(|(k, a)| !kept(k, a)) {
                replaced.push(d.key().to_string());
            }
        }
        if engineering {
            if valid_geo {
                for k in ["lon", "lat", "bbox"] {
                    v.remove(k);
                }
                for (k, value) in add {
                    v.insert(k.to_string(), value);
                }
            }
        } else {
            for (k, value) in add {
                v.insert(k.to_string(), value);
            }
        }
    }
    let mut said = Vec::new();
    if !replaced.is_empty() {
        let n = replaced.len();
        said.push(format!(
            "{n} pick(s) given map coordinates (x, y, extent or crs) other than the active map's, replaced by the map's: {}",
            replaced.join(", ")
        ));
    }
    if !unplaced.is_empty() {
        let why = if map.body().is_earth() { "the map's projection can't show them" } else { "the map is of another body" };
        let n = unplaced.len();
        said.push(format!("{n} pick(s) kept in degrees only, with no map coordinates ({why}): {}", unplaced.join(", ")));
    }
    if !clamped.is_empty() {
        let n = clamped.len();
        said.push(format!("{n} pick(s) past Web Mercator's ±85.05° latitude, their map coordinates at its edge: {}", clamped.join(", ")));
    }
    (Value::Object(out), (!said.is_empty()).then(|| said.join("; ")))
}

/// Whether a given map coordinate is the map's: numbers to a billionth (of themselves, or of 1
/// near 0), arrays item by item, anything else as it is.
fn same_value(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(_), Value::Number(_)) => {
            a.as_f64().zip(b.as_f64()).is_some_and(|(a, b)| (a - b).abs() <= 1e-9 * a.abs().max(b.abs()).max(1.0))
        }
        (Value::Array(a), Value::Array(b)) => a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same_value(a, b)),
        _ => a == b,
    }
}

/// Makes a Python plugin's environment (it can take minutes: downloads).
/// What preparing an environment is called while it runs.
const PREPARING: &str = "Prepare Plugin Environment";

/// Downloads the environment's Python and packages on the thread that runs the read, minutes the
/// first time. A plugin that isn't installed is the command's to refuse.
#[cfg(not(target_arch = "wasm32"))]
fn prepare_ahead(p: &Value) -> Option<super::reads::ReadWork> {
    let id = ps(p, "id").filter(|id| rustgis_plugins::get(id).is_some())?.to_string();
    Some(super::reads::ahead(PREPARING, format!("plugin.prepare:{id}"), move || make_env(&id)))
}

#[cfg(target_arch = "wasm32")]
fn prepare_ahead(_: &Value) -> Option<super::reads::ReadWork> {
    None
}

#[cfg(not(target_arch = "wasm32"))]
fn make_env(id: &str) -> Result<std::path::PathBuf, String> {
    rustgis_plugins::pyenv::prepare(id, &mut |line| log::info!("plugin {id}: {line}"))
}

fn prepare(s: &mut Session, p: &Value) -> CmdResult {
    let id = ps(p, "id").ok_or("id is required")?;
    #[cfg(not(target_arch = "wasm32"))]
    {
        let made = super::reads::take::<Result<std::path::PathBuf, String>>(s, &format!("plugin.prepare:{id}"));
        let python = made.unwrap_or_else(|| make_env(id))?;
        Ok(json!({"id": id, "python": python.display().to_string()}))
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = s;
        Err(format!("{id}: Python environments need the desktop app or rustgis-cli"))
    }
}

/// Loads the installed plugins (desktop and command line); returns what failed to load.
pub fn load_installed() -> Vec<String> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        rustgis_plugins::store::load_installed()
    }
    #[cfg(target_arch = "wasm32")]
    {
        Vec::new()
    }
}

/// Installs a package's bytes: natively it is copied into the plugins folder too; in the
/// browser it is loaded for this session (the web app keeps the package itself).
pub fn install_bytes(bytes: &[u8]) -> Result<Arc<Plugin>, String> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        rustgis_plugins::store::install_bytes(bytes)
    }
    #[cfg(target_arch = "wasm32")]
    {
        let pkg = rustgis_plugins::Package::from_zip(bytes)?;
        rustgis_plugins::load(pkg, "browser")
    }
}

fn list(_: &mut Session, _: &Value) -> CmdResult {
    #[cfg(not(target_arch = "wasm32"))]
    let folder = rustgis_plugins::store::dir().map(|d| d.display().to_string());
    #[cfg(target_arch = "wasm32")]
    let folder: Option<String> = None;
    Ok(json!({"plugins": rustgis_plugins::list().iter().map(|p| p.info()).collect::<Vec<_>>(), "folder": folder}))
}

fn install(_: &mut Session, p: &Value) -> CmdResult {
    let path = ps(p, "path").map(str::trim).filter(|s| !s.is_empty()).ok_or("path is required")?;
    #[cfg(not(target_arch = "wasm32"))]
    {
        let plugin = rustgis_plugins::store::install_path(std::path::Path::new(path))?;
        Ok(plugin.info())
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = path;
        Err("in the browser, install plugins from the Plugin Manager".into())
    }
}

fn uninstall(_: &mut Session, p: &Value) -> CmdResult {
    let id = ps(p, "id").ok_or("id is required")?;
    #[cfg(not(target_arch = "wasm32"))]
    rustgis_plugins::store::uninstall(id)?;
    #[cfg(target_arch = "wasm32")]
    {
        if rustgis_plugins::get(id).is_none() {
            return Err(format!("no plugin '{id}'"));
        }
        rustgis_plugins::settings::remove(id)?;
        rustgis_plugins::unload(id);
    }
    Ok(json!({"uninstalled": id}))
}

fn enable(_: &mut Session, p: &Value) -> CmdResult {
    let id = ps(p, "id").ok_or("id is required")?;
    let on = b(p, "enabled").unwrap_or(true);
    #[cfg(not(target_arch = "wasm32"))]
    rustgis_plugins::store::set_enabled(id, on)?;
    #[cfg(target_arch = "wasm32")]
    rustgis_plugins::set_enabled(id, on)?;
    Ok(json!({"id": id, "enabled": on}))
}

/// The registry at `url` with each plugin's installed version. Applies its blocklist.
#[cfg(not(target_arch = "wasm32"))]
fn fetch_registry(s: &mut Session, url: &str) -> Result<Vec<rustgis_plugins::registry::Entry>, String> {
    use rustgis_plugins::registry;
    let text = registry::fetch(url, registry::MAX_REGISTRY_BYTES)?;
    let (entries, skipped) = registry::parse_with_notice(&String::from_utf8_lossy(&text), url)?;
    if let Some(skipped) = skipped {
        s.warn(skipped);
    }
    // A blocklist that can't be fetched or read (one that isn't text included: a replaced byte in
    // an id would match nothing) leaves the list in force, with a warning. Another registry may
    // have no blocklist (it blocks nothing); the hosted one always has one.
    let blocklist = registry::blocklist_url(url);
    let applied = match registry::fetch(&blocklist, 4 * 1024 * 1024) {
        Ok(b) => {
            std::str::from_utf8(&b).map_err(|e| format!("it isn't text: {e}")).and_then(|t| rustgis_plugins::store::save_blocklist(url, t))
        }
        Err(e) if registry::is_default(url) => Err(e),
        Err(_) => Ok(Vec::new()),
    };
    match applied {
        // A warning, not an error: the list was read and the withdrawal applied as asked.
        Ok(pulled) if !pulled.is_empty() => {
            s.warn(format!("{} plugin(s) were withdrawn from the plugin registry and turned off: {}", pulled.len(), pulled.join(", ")))
        }
        Ok(_) => {}
        Err(e) => s.warn(format!("{blocklist}: {e}; the last blocklist read, if any, stays in force")),
    }
    Ok(entries)
}

/// A registry entry with what's installed, for the Plugin Manager and the command line.
pub fn entry_status(e: &rustgis_plugins::registry::Entry) -> Value {
    let installed = rustgis_plugins::get(&e.id).map(|p| p.manifest.version.clone());
    // Not offered when it can't be installed here (a newer RustGIS needed, or no package for this
    // platform).
    let update = e.available() && installed.as_deref().is_some_and(|v| rustgis_plugins::manifest::version_cmp(&e.version, v).is_gt());
    let mut v = serde_json::to_value(e).unwrap_or(Value::Null);
    if let Some(o) = v.as_object_mut() {
        o.insert("installed".into(), json!(installed));
        o.insert("update".into(), json!(update));
        o.insert("blocked".into(), json!(rustgis_plugins::blocked(&e.id, &e.sha256).map(|b| b.reason)));
        // Said for every plugin (the registry leaves it out for WebAssembly ones): a process
        // plugin isn't sandboxed.
        o.insert("runtime".into(), json!(e.runtime));
        // Whether it can be installed here, and if not, why: it needs a newer RustGIS, or its
        // packages are for other platforms.
        o.insert("available".into(), json!(e.available()));
        if !e.available() {
            o.insert("unavailable".into(), json!(e.unavailable()));
        }
    }
    v
}

/// `plugin.registry`: the registry's plugins, each with its installed version (see
/// [`fetch_registry`]).
fn browse(s: &mut Session, p: &Value) -> CmdResult {
    let url = ps(p, "url").map(str::trim).filter(|s| !s.is_empty()).unwrap_or(rustgis_plugins::registry::DEFAULT_URL);
    // Not fetched where nothing in it could be installed.
    rustgis_plugins::may_install()?;
    #[cfg(not(target_arch = "wasm32"))]
    {
        Ok(Value::Array(fetch_registry(s, url)?.iter().map(entry_status).collect()))
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (s, url);
        Err("in the browser, browse plugins in the Plugin Manager".into())
    }
}

/// Checks a downloaded package against its registry entry, then installs it.
pub fn install_checked(e: &rustgis_plugins::registry::Entry, bytes: &[u8]) -> Result<Arc<Plugin>, String> {
    if !e.available() {
        return Err(format!("{}; it wasn't installed", e.unavailable()));
    }
    let got = rustgis_plugins::package::sha256_hex(bytes);
    if !got.eq_ignore_ascii_case(&e.sha256) {
        return Err(format!("{}: the download doesn't match the registry (SHA-256 {got}); it wasn't installed", e.name));
    }
    let pkg = rustgis_plugins::Package::from_zip(bytes)?;
    if pkg.manifest.id != e.id {
        return Err(format!("{}: the package is '{}', not '{}'", e.name, pkg.manifest.id, e.id));
    }
    // A registry that called a program sandboxed (or the other way round) is out of date: what
    // the user was shown before installing must be what runs.
    if pkg.manifest.runtime != e.runtime {
        use rustgis_plugins::manifest::Runtime;
        let runtime = |r| match r {
            Runtime::Wasm => "WebAssembly",
            Runtime::Process => "process",
            Runtime::Skills => "skills",
        };
        return Err(format!(
            "{}: the package is a {} plugin, but the registry lists it as a {} plugin; it wasn't installed",
            e.name,
            runtime(pkg.manifest.runtime),
            runtime(e.runtime)
        ));
    }
    install_bytes(bytes)
}

/// Installs the plugin `id` from the registry, checked against its entry (see [`install_checked`]),
/// after applying the registry's blocklist.
fn install_from_registry(s: &mut Session, p: &Value) -> CmdResult {
    let id = ps(p, "id").ok_or("id is required")?;
    let url = ps(p, "url").map(str::trim).filter(|s| !s.is_empty()).unwrap_or(rustgis_plugins::registry::DEFAULT_URL);
    rustgis_plugins::may_install()?;
    #[cfg(not(target_arch = "wasm32"))]
    {
        let entries = fetch_registry(s, url)?;
        let e = entries.iter().find(|e| e.id == id).ok_or_else(|| format!("the registry has no plugin '{id}'"))?;
        // Not downloaded only to be refused: it needs a newer RustGIS, or its packages are for
        // other platforms.
        if !e.available() {
            return Err(e.unavailable());
        }
        let bytes = rustgis_plugins::registry::fetch(&e.package, rustgis_plugins::package::MAX_PACKAGE)?;
        Ok(install_checked(e, &bytes)?.info())
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (s, id, url);
        Err("in the browser, install plugins from the Plugin Manager".into())
    }
}

/// A `'static` copy of a label (undo entries keep `&'static str`), shared between calls.
pub(crate) fn leak(s: &str) -> &'static str {
    static STRINGS: std::sync::Mutex<Option<std::collections::HashSet<&'static str>>> = std::sync::Mutex::new(None);
    let Ok(mut set) = STRINGS.lock() else { return Box::leak(s.to_string().into_boxed_str()) };
    let set = set.get_or_insert_with(Default::default);
    if let Some(&have) = set.get(s) {
        return have;
    }
    let new: &'static str = Box::leak(s.to_string().into_boxed_str());
    set.insert(new);
    new
}

/// Parameter locations shared with the log's reach heuristic.
pub(crate) const PLACE_KEYS: &[&str] = crate::policy::PLACE_KEYS;
pub const SQL: &str = "layer.addSql";
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    Files,
    Network,
    Plugin(&'static str),
}
/// Compatibility projection of the engine's additive declarations.
pub fn user_only(id: &str) -> bool {
    use crate::policy::Effect;
    id.starts_with("plugin.")
        || crate::cmd::all().iter().find(|c| c.id == id).is_some_and(|c| {
            [Effect::Automation, Effect::Reserved, Effect::Replaces, Effect::History].into_iter().any(|e| c.effects.contains(e))
        })
}
pub fn reaches(spec: &C, params: &Value) -> Option<Reach> {
    use crate::policy::Effect;
    let e = crate::policy::command_effects(spec, params);
    if e.contains(Effect::Plugin) {
        return ps(params, "tool").and_then(super::gp::resolve_tool).map(|t| Reach::Plugin(t.id));
    }
    if e.contains(Effect::Files) {
        Some(Reach::Files)
    } else if e.contains(Effect::Network) {
        Some(Reach::Network)
    } else {
        None
    }
}

/// The project's layers as `host.layers` answers them.
fn layers_of(s: &Session) -> Value {
    let active = s.active_layer;
    Value::Array(
        s.map()
            .layers
            .iter()
            .map(|l| {
                let (heights, measures) = super::project::heights_and_measures(l);
                json!({
                    "id": l.id, "name": l.name, "raster": l.is_raster(), "visible": l.visible,
                    "geometry": format!("{:?}", l.dataset.geometry_type), "features": l.feature_count(),
                    "loaded": l.dataset.features.len(), "streamed": l.is_streamed(),
                    "selected": l.selection.len(), "active": Some(l.id) == active,
                    // A local engineering drawing has no place on the globe to give a box of (#1971).
                    "extent": (layer_crs(l) != Some(rustgis_data::raster::Crs::Engineering)).then(|| super::project::bbox(l.extent())),
                    "transparency": super::project::percent(l.transparency),
                    "crs": layer_crs(l).map(crs_name),
                    "verticalCrs": (!l.is_raster()).then(|| rustgis_data::exchange::vertical_of(&l.dataset)).flatten(),
                    "heights": heights, "measures": measures,
                    "group": s.map().group_of(l.id).map(|g| g.name.as_str()),
                    "fields": l.dataset.fields.iter().map(|f| json!({"name": f.name, "type": format!("{:?}", f.ty)})).collect::<Vec<_>>(),
                })
            })
            .collect(),
    )
}

/// The coordinate system a layer's own coordinates are in (what `share.exportLayer` keeps when it
/// is not given a `crs`): a vector layer's dataset system, longitude/latitude when it has none;
/// a raster's, once read (`None` before that).
fn layer_crs(l: &rustgis_map::Layer) -> Option<rustgis_data::raster::Crs> {
    use rustgis_data::raster::Crs;
    match &l.raster {
        Some(r) => r.preview_ok("reading raster CRS metadata").map(|d| d.crs),
        None => Some(l.dataset.crs.unwrap_or(Crs::LonLat)),
    }
}

/// A system as `host.layers` names it: `EPSG:<code>`, else its WKT, else its PROJ definition, so a
/// layer whose system is known is never given the `null` of a raster not yet read.
fn crs_name(crs: rustgis_data::raster::Crs) -> String {
    if crs == rustgis_data::raster::Crs::Engineering {
        return "ENGINEERING".into();
    }
    if crs.epsg() > 0 { format!("EPSG:{}", crs.epsg()) } else { rustgis_data::raster::wkt::to_wkt(crs).unwrap_or_else(|| crs.code()) }
}

/// The map's flat coordinate system, for `"crs": "map"`: Web Mercator for the globe too (as a
/// pick's map coordinates), or the projection's EPSG system. A projection with no EPSG code is
/// refused before anything is registered: a plugin can set a `local:lon,lat` view per point, and
/// each would otherwise add a system to the process-wide table. Not for another body's map.
pub(crate) fn map_crs(m: &rustgis_map::Map) -> Result<rustgis_data::raster::Crs, String> {
    use rustgis_data::raster::Crs;
    if !m.body().is_earth() {
        return Err(format!("the map of {} has no coordinate system a plugin can be given", m.body().name));
    }
    match &m.projection {
        rustgis_map::Projection::Globe | rustgis_map::Projection::WebMercator => Ok(Crs::WebMercator),
        rustgis_map::Projection::Engineering => Ok(Crs::Engineering),
        rustgis_map::Projection::Custom(code) => {
            let (_, label) = rustgis_map::projection::lookup(code)?;
            let epsg = label
                .strip_prefix("EPSG:")
                .and_then(|n| n.parse::<u32>().ok())
                .or_else(|| rustgis_data::raster::crs::vn2000_epsg(&label).map(u32::from))
                .and_then(Crs::from_epsg);
            epsg.ok_or_else(|| format!("{label} isn't a coordinate system RustGIS can name in GeoJSON; use an EPSG code"))
        }
    }
}

/// The system `host.features` was asked for with `crs` ([`rustgis_data::asked_crs`]): `None` for
/// WGS 84 (absent, or named so), `"layer"` the layer's own, `"map"` the map's, else an EPSG code
/// (`"EPSG:32637"` or `"32637"`). Every refusal starts with `crs:`.
fn asked_crs(m: &rustgis_map::Map, l: &rustgis_map::Layer, p: &Value) -> Result<Option<rustgis_data::raster::Crs>, String> {
    rustgis_data::asked_crs::Asked::parse(p.get("crs"))?.resolve(
        &l.name,
        l.dataset.coord_crs(),
        || layer_crs(l).ok_or_else(|| format!("{}'s coordinate system isn't known yet", l.name)),
        || map_crs(m),
    )
}

/// Answers a running plugin's requests.
struct Bridge<'a> {
    s: &'a mut Session,
    plugin: Arc<Plugin>,
    /// What this call fetched (`host.fetch`).
    fetches: fetch::Calls,
    /// Each layer and ordered field list once. The plugin can edit the schema between reads.
    counted: std::collections::HashSet<(u64, [u8; 32])>,
    renames: rustgis_data::io::FieldRenames,
}

impl<'a> Bridge<'a> {
    fn new(s: &'a mut Session, plugin: Arc<Plugin>, fetches: fetch::Calls) -> Self {
        Self { s, plugin, fetches, counted: Default::default(), renames: Default::default() }
    }

    fn finish(self) {
        if let Some(note) = self.renames.geojson_note("host.features") {
            self.s.say(note);
        }
    }

    fn need(&self, p: Permission, what: &str) -> Result<(), String> {
        if p == Permission::Edit {
            return self.s.host_effect(crate::policy::Effects::NONE.with(crate::policy::Effect::Edits), "host.addLayer");
        }
        if p == Permission::Network {
            return self.s.host_effect(crate::policy::Effects::NONE.with(crate::policy::Effect::Network), "host.fetch");
        }
        if self.plugin.manifest.has(p) {
            Ok(())
        } else {
            Err(format!("{} needs the '{}' permission to {what}", self.plugin.manifest.name, p.code()))
        }
    }

    fn layers(&self) -> Value {
        layers_of(self.s)
    }

    /// A layer's features as GeoJSON: all of them, or its selection (`"selected": true`), at
    /// most `limit`. In longitude/latitude, or in `crs` (`"layer"`, `"map"` or a coordinate
    /// system) when given, with a GeoJSON `crs` member naming it, as `host.addLayer` reads.
    /// Features that can't be placed in it are refused, not dropped.
    ///
    /// Runs on the calling thread, like every host request: a request answers in one piece
    /// (there is nothing to hand a background run's result back to). On the desktop a plugin
    /// command runs on the window's thread with no progress probe or Cancel, and a host request
    /// already running runs to its end: the plugin's run-time cap does not bound this work.
    /// Large layers can therefore hold the window; there is no feature or vertex size cap.
    /// The loop checks a run's Cancel ([`rustgis_data::progress`]) every 512 features ([`rustgis_data::asked_crs::features_in`])
    /// only when the caller carries a progress probe; on the window thread that check is a no-op.
    fn features(&mut self, p: &Value) -> CmdResult {
        let id = self.s.layer_id(p)?;
        let l = self.s.map().layer(id).ok_or("no such layer")?;
        if l.is_raster() {
            return Err(format!("{} is a raster layer", l.name));
        }
        let target = match asked_crs(self.s.map(), l, p)? {
            // A local engineering drawing always answers in its own metres (#1971).
            None if l.dataset.coord_crs() == rustgis_data::raster::Crs::Engineering => Some(rustgis_data::raster::Crs::Engineering),
            t => t,
        };
        let limit = uint(p, "limit").and_then(|n| usize::try_from(n).ok()).unwrap_or(usize::MAX);
        let rows: Vec<usize> = if b(p, "selected") == Some(true) { l.selection.clone() } else { (0..l.dataset.features.len()).collect() };
        let slice = rows.get(..limit.min(rows.len())).unwrap_or(&[]);
        let (ds, member) = rustgis_data::asked_crs::features_in(&l.dataset, slice, target)?;
        let mut gj = rustgis_data::io::to_geojson(&ds);
        let asked = rustgis_data::exchange::Asked { measures: b(p, "measures") == Some(true), vertical: b(p, "verticalCrs") == Some(true) };
        let given = target.unwrap_or(rustgis_data::raster::Crs::LonLat);
        rustgis_data::exchange::add(&mut gj, &ds, &l.dataset, given, asked);
        if let (Some(m), Some(o)) = (member, gj.as_object_mut()) {
            o.insert("crs".into(), m);
        }
        // The row of each feature, for selecting or editing it afterwards.
        if let Some(fs) = gj.get_mut("features").and_then(Value::as_array_mut) {
            for (f, row) in fs.iter_mut().zip(rows.iter()) {
                if let Some(o) = f.as_object_mut() {
                    o.insert("row".into(), json!(row));
                }
            }
        }
        if !ds.features.is_empty() {
            // Keep a fixed-size key, with name boundaries included in the digest.
            use sha2::Digest as _;
            let mut names = sha2::Sha256::new();
            for field in &ds.fields {
                names.update(field.name.len().to_le_bytes());
                names.update(field.name.as_bytes());
            }
            if self.counted.insert((l.instance_id(), names.finalize().into())) {
                self.renames.add_geojson(&ds);
            }
        }
        // GeoJSON doesn't say the polygons lie on the left of their rings (#1354): a layer the
        // plugin returns reads its rings around a pole as their smaller side. Counted from the
        // layer, before a system asked for moves them.
        if l.dataset.polygon_on_left {
            let scan = rustgis_plugins::tools::rings_losing_side(&l.dataset, slice.iter().copied())?;
            if scan.changing > 0 {
                let least = if scan.unchecked > 0 { "at least " } else { "" };
                let apart = if scan.unchecked > 0 {
                    format!("; {} ring(s) couldn't be checked: a place of theirs can't be converted to longitude/latitude", scan.unchecked)
                } else {
                    String::new()
                };
                self.s.notify_loss(
                    rustgis_data::loss::LossCode::DroppedRingSide,
                    format!(
                        "host.features: the source of {} says its polygons lie on the left of their rings, which GeoJSON doesn't carry: {least}{} ring(s) going around a pole read as their smaller side in a layer the plugin adds from them{apart}",
                        l.name, scan.changing
                    )
                    .into(),
                );
            } else if scan.unchecked > 0 {
                self.s.notify_loss(
                    rustgis_data::loss::LossCode::DroppedRingSide,
                    format!(
                        "host.features: the rings of {} couldn't be checked: {} ring(s) have a place that can't be converted to longitude/latitude, so whether they read as their smaller side is unknown",
                        l.name, scan.unchecked
                    )
                    .into(),
                );
            }
        }
        Ok(gj)
    }

    fn add_layer(&mut self, p: &Value) -> CmdResult {
        self.need(Permission::Edit, "add layers")?;
        let name = ps(p, "name").map(str::trim).filter(|n| !n.is_empty()).unwrap_or(&self.plugin.manifest.name).to_string();
        let gj = p.get("geojson").ok_or("geojson is required")?;
        let (ds, report) = rustgis_data::exchange::read(gj, &name).map_err(|e| e.to_string())?;
        // Not a command: counted as the commands it runs are ([`Session::shared_step`]).
        self.s.shared_steps.edited = true;
        let id = super::layer::add_dataset(self.s, ds);
        for note in report.messages.prefixed(&name) {
            self.s.say(note);
        }
        Ok(json!({"layer": id, "skipped": report.skipped}))
    }

    /// Runs a command a plugin asked for, as the plugin may: a RustGIS command's bug is said as
    /// one, with its incident reference.
    fn command(&mut self, id: &str, params: &Value) -> CmdResult {
        if id.starts_with(rustgis_plugins::PREFIX) {
            return Err("plugins can't run other plugins' commands".into());
        }
        // Routing receipts belong to engine-issued downloads, never guest JSON.
        let unnumbered;
        let params = if matches!(id, "layer.addUrl" | "layer.addDownload") && params.get("request").is_some() {
            unnumbered = fetch::without_request(params);
            &unnumbered
        } else {
            params
        };
        if let Some(connection) = params.get("connection").and_then(Value::as_str).map(str::trim)
            && self.s.connections.connections.iter().any(|c| c.id == connection && crate::service_logins::is_service(c))
        {
            return Err(format!("plugins can't use a saved web-service connection's login ('{id}')"));
        }
        let spec = *self.s.registry.get(id).ok_or_else(|| self.s.unknown_command(id))?;
        let label = spec.label;
        let (blocked, _, _) = self.s.conditions(&spec, params);
        if let Some(why) = blocked {
            return Err(self.s.condition_error(&spec, params, why));
        }
        // Without `network`, no command may bring in a tile address (a map file read from text
        // carries its tile layers), or introduce a new legend address on an existing tile layer
        // (clearing or removing legends requires no network). On violation, each pre-existing map's
        // whole tile set rolls back to its snapshot, so the command's other tile edits (visibility,
        // opacity) are undone with the address that broke the rule. Where a layer
        // fetches from is decided by its address, kind, subdomains, row order and legend addresses.
        // Its name, attribution and opacity never reach a server, and its tile size reaches one
        // only as `{width}`/`{height}` (256 or 512).
        let tile_base = |t: &rustgis_map::TileLayer| (t.url.clone(), t.kind, t.subdomains.clone(), t.tms);
        let tile_sources = |s: &Session| {
            let bases: std::collections::HashSet<_> = s.project.maps.iter().flat_map(|m| &m.tiles).map(tile_base).collect();
            let legends: std::collections::HashSet<String> =
                s.project.maps.iter().flat_map(|m| &m.tiles).flat_map(|t| t.legends.iter().map(|l| l.url.clone())).collect();
            (bases, legends)
        };
        let before = (!self.plugin.manifest.has(Permission::Network)).then(|| {
            let sources = tile_sources(self.s);
            let snapshots: std::collections::HashMap<u64, Vec<rustgis_map::TileLayer>> =
                self.s.project.maps.iter().map(|m| (m.instance_id(), m.tiles.clone())).collect();
            (sources, snapshots)
        });
        // The plugin command took the undo snapshot: the commands it runs are part of it, and say
        // what they did in its account ([`Session::shared_step`]).
        let mut res = crate::service_logins::anonymously(self.s, true, |s| {
            let op = s.authorize(id, params)?;
            super::workflows::steps_of(s, |s| s.invoke(op, crate::policy::Txn::Shared))
        })
        .unwrap_or_else(|payload| {
            // A RustGIS command the plugin ran hit a bug: said as ours, with its reference.
            let incident = rustgis_data::incident::caught(payload.as_ref());
            Err(rustgis_data::incident::message(label, false, &incident.id))
        });
        if let Some(((bases, legends), mut snapshots)) = before {
            let allowed = |t: &rustgis_map::TileLayer| bases.contains(&tile_base(t)) && t.legends.iter().all(|l| legends.contains(&l.url));
            let violated = self.s.project.maps.iter().flat_map(|m| &m.tiles).any(|t| !allowed(t));
            if violated {
                for m in &mut self.s.project.maps {
                    if let Some(saved) = snapshots.remove(&m.instance_id()) {
                        m.tiles = saved;
                    } else {
                        m.tiles.retain(allowed);
                    }
                }
                res = Err(format!("{} needs the 'network' permission to add tile layers or legend addresses", self.plugin.manifest.name));
            }
        }
        self.s.fix_active_layer();
        res
    }
}

impl Bridge<'_> {
    /// Whether host request `op` only reads (or says something): no undo step for it.
    #[cfg(not(target_arch = "wasm32"))]
    fn reads_only(op: &str) -> bool {
        matches!(op, "host.info" | "host.layers" | "host.features" | "host.view" | "host.notify")
    }
}

/// The most characters of a plugin's notice shown.
const MAX_PLUGIN_NOTICE: usize = 500;

/// What `host.notify` shows of a plugin's `text`: all of it up to [`MAX_PLUGIN_NOTICE`]
/// characters, else that much and how long it was, so the cut is said (#2639).
fn plugin_notice(text: &str) -> String {
    let n = text.chars().count();
    if n <= MAX_PLUGIN_NOTICE {
        return text.to_string();
    }
    format!("{}… (cut from {n} characters)", text.chars().take(MAX_PLUGIN_NOTICE).collect::<String>())
}

impl Host for Bridge<'_> {
    fn call(&mut self, op: &str, params: &Value) -> Result<Value, String> {
        match op {
            "host.info" => Ok(json!({"rustgis": rustgis_plugins::manifest::RUSTGIS_VERSION, "abi": rustgis_plugins::manifest::ABI,
                "plugin": self.plugin.manifest.id, "permissions": self.plugin.manifest.permissions})),
            "host.layers" => Ok(self.layers()),
            "host.features" => self.features(params),
            "host.view" => Ok(view_of(self.s)),
            "host.notify" => {
                let text = plugin_notice(ps(params, "text").unwrap_or_default());
                let error = b(params, "error").unwrap_or(false);
                self.s.notify(format!("{}: {text}", self.plugin.manifest.name), error);
                Ok(Value::Null)
            }
            "host.addLayer" => self.add_layer(params),
            "host.fetch" => {
                // The address, and what the plugin answers, can carry what it read from the project.
                self.need(Permission::Network, "fetch from the web")?;
                let c = self.s.continuation()?;
                // Says why, where the still below would only cancel.
                c.check()?;
                let after = c.clone();
                let still = Arc::new(move || c.check().is_ok());
                // A restore during the fetch ends it as the still's generic cancellation: say why.
                crate::render::rustgis_tiles::cache::with_still(still, || self.fetches.fetch(params))
                    .map_err(|e| after.check().err().unwrap_or(e))
            }
            _ if op.starts_with("host.") => Err(format!("unknown request '{op}'")),
            _ => self.command(op, params),
        }
    }

    fn log(&mut self, text: &str) {
        log::info!("{}: {text}", self.plugin.manifest.id);
    }
}

impl Session {
    /// Runs a plugin command (`plugin:<plugin>/<command>`) as one undoable step.
    pub(crate) fn run_plugin(&mut self, op: crate::policy::Authorized<crate::policy::CommandOp>) -> CmdResult {
        let crate::policy::CommandOp::Plugin { cmd, pin, params } = op.op() else { return Err("not a plugin command".into()) };
        #[cfg_attr(target_arch = "wasm32", expect(unused_mut, reason = "only the desktop caps the timeout"))]
        let mut cmd = cmd.clone();
        // On the desktop a command runs on the window's own thread, which draws nothing and can't
        // be cancelled until the command answers: a `timeout` longer than the usual two minutes
        // holds there for the command line, Python and scripts only, and a command stopped at the
        // two minutes says so (#1562).
        #[cfg(not(target_arch = "wasm32"))]
        let capped = window_capped(self.on_window_thread, cmd.decl.timeout);
        #[cfg(not(target_arch = "wasm32"))]
        if capped.is_some() {
            cmd.decl.timeout = None;
        }
        if !rustgis_plugins::is_current(pin.plugin()) {
            return Err("the plugin was disabled, updated or removed".into());
        }
        // A folder or a file to write that its dialog declares reaches the program as a full path
        // (it runs in the plugin's own folder), whether it comes from the dialog, a script or the
        // command line; a file to write is checked against what the session reads below (#3382).
        // A deferred retry compares the parameters admitted, not these (`retry_plugin`).
        let admitted = params;
        let params = rustgis_plugins::tools::command_paths(&cmd.plugin.manifest, &cmd.decl.form, params)?;
        let params = &params;
        let id = rustgis_plugins::command_id(&cmd.plugin.manifest.id, &cmd.decl.id);
        let id = id.as_str();
        let label = leak(&cmd.decl.label);
        let mutates = cmd.mutates();
        let plugin = cmd.plugin.clone();
        #[cfg(not(target_arch = "wasm32"))]
        let (plugin_is_session, plugin_name) = (plugin.manifest.session, plugin.manifest.name.clone());
        // A session's program may start with this command: what it changes from its first
        // command on is told to it, so the map as it was is noted first.
        // What its program sent since the last poll (after answering its last command, or as it
        // exited) is answered as between its commands, each request its own undo step, not part
        // of this command's.
        // The command's own merge key (a held key repeating it) is the command's, not theirs.
        #[cfg(not(target_arch = "wasm32"))]
        let merge = self.merge.take();
        #[cfg(not(target_arch = "wasm32"))]
        for _ in 0..rustgis_plugins::session::DRAIN_BATCHES {
            let id = &plugin.manifest.id;
            if !(plugin.manifest.session && rustgis_plugins::session::is_running(id)) {
                break;
            }
            let exited = rustgis_plugins::session::has_exited(id);
            if self.poll_plugin_session(id, self.leave_downloads) == 0 && !exited {
                break;
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.merge = merge;
        }
        // A file to write is none the session reads, checked once a running session's requests
        // are answered, as one of them may have loaded it (#3382).
        #[cfg(not(target_arch = "wasm32"))]
        {
            use rustgis_plugins::manifest::FileMode;
            let saves = cmd.decl.form.iter().filter(|p| p.kind == "file" && p.mode == FileMode::Save);
            let saves = saves.filter_map(|p| params.get(&p.name).and_then(Value::as_str)).map(std::path::Path::new);
            super::gp::refuse_bad_saves(self, saves, &[])?;
        }
        // A program this command starts (none running, or the last one gone) takes the map as it
        // is now, not what an earlier program was last told.
        #[cfg(not(target_arch = "wasm32"))]
        if plugin.manifest.session && !rustgis_plugins::session::is_running(&plugin.manifest.id) {
            self.plugin_watch.seen.retain(|(p, _)| *p != plugin.manifest.id);
        }
        #[cfg(not(target_arch = "wasm32"))]
        if plugin.manifest.session && !self.plugin_watch.seen.iter().any(|(p, _)| *p == plugin.manifest.id) {
            let view = view_of(self);
            let now = seen(self, &view);
            self.plugin_watch.seen.push((plugin.manifest.id.clone(), now));
        }
        // A plugin with a panel gets its values with every command (`panel` in the request),
        // after the ones `params` sets (`{"panel": {"id": value}}`, which is taken out of them),
        // and may answer the panel's new state. A failed command leaves the values as they were.
        let pid = plugin.manifest.id.clone();
        let panel = plugin.manifest.panel.clone();
        let given = admitted;
        let mut params = params;
        let mut stripped;
        let mut refused = rustgis_plugins::Dropped::default();
        let mut moved = None;
        let (before, request) = match &panel {
            Some(decl) => {
                // A pick's place in the map's coordinates too, from the map it was picked on.
                let given = params.get("panel").map(|g| placed(self, decl, g));
                let state = self.panel_state(&pid, decl);
                let before = state.clone();
                let mut changed = Vec::new();
                if let Some((given, said)) = &given {
                    moved.clone_from(said);
                    changed = state.set_values(decl, given);
                    refused = state.value_report(decl, given, &changed);
                    stripped = params.clone();
                    if let Some(o) = stripped.as_object_mut() {
                        o.remove("panel");
                    }
                    params = &stripped;
                }
                (Some(before), Some(state.request(&changed)))
            }
            None => (None, None),
        };
        // The values a widget's command was given that the panel couldn't take, and later what
        // the plugin's answer left out, are said (as the plugin's).
        let name = cmd.plugin.manifest.name.clone();
        // The panel's state command runs each time the panel opens: when nothing it asked for
        // could change the project, it is no undo step. Other commands keep theirs.
        let state_command = panel.as_ref().is_some_and(|d| !d.state.is_empty() && d.state == cmd.decl.id);
        let mut pending = Vec::new();
        let mut run = 0;
        let mut requested = Vec::new();
        let mut suspended = Vec::new();
        let queued_before = self.queued_authority();
        // The downloads this call leaves to the app: its own, apart from a calling command's.
        let outer = self.call_requests.replace(Vec::new());
        let outer_summaries = std::mem::take(&mut self.call_summaries);
        let outer_runs = std::mem::take(&mut self.call_geolibre_runs);
        let outer_command = self.call_plugin_command.replace(id.to_string());
        let outer_baseline = self.call_geolibre_baseline.take();
        if geolibre_runs::leaves_runs(self) && self.leave_downloads {
            self.call_geolibre_baseline = Some(geolibre_runs::CallBaseline::of(self));
        }
        let mark = self.notice_mark();
        let res = self.guarded(label, mutates, |s| {
            let fetches = fetch::Calls::for_plugin(&plugin.manifest.id).leaving(s.leave_downloads).in_run(s.retry_run);
            let mut bridge = Bridge::new(s, plugin, fetches);
            let res = rustgis_plugins::run_command_with_panel(&cmd, &mut bridge, params, request);
            #[cfg(not(target_arch = "wasm32"))]
            let res = res.map_err(|e| match capped {
                Some(t) if e.ends_with(rustgis_plugins::RAN_TOO_LONG) => capped_error(&e, t),
                _ => e,
            });
            let asked = bridge.s.call_requests.as_mut().map(std::mem::take).unwrap_or_default();
            if res.is_ok() && (!bridge.fetches.pending.is_empty() || !asked.is_empty()) {
                // Waiting for a fetch (the browser) or a download left to the app: whatever the
                // call did is undone, quietly, and the command runs again from the start once
                // the answers are in and the downloads added (#1202).
                pending = std::mem::take(&mut bridge.fetches.pending);
                run = bridge.fetches.run();
                requested = asked;
                // Retain the exact engine-issued requests only for successful suspension.
                // A genuine guest error/panic keeps guarded's ordinary retirement behavior.
                suspended = bridge.s.suspend_plugin_requests(&queued_before, &requested);
                bridge.s.quiet_failure = true;
                return Err(String::new());
            }
            // Nor is a command that only left downloads for the front end: they add their layers, each
            // its own undo step, when they land. Any other plugin command that may edit keeps its step
            // even if it changed nothing, as a built-in command that mutates does unless it says it
            // changed nothing, which a plugin's answer can't (`a_pending_answer_is_no_undo_step`); two
            // tests pin it (`plugin_settings_are_kept_per_plugin_across_sessions_updates_and_toggles`,
            // `shape_conversion_plugin_handled_rejection_is_atomic_and_has_no_inner_undo`). A script or
            // task takes none when no line edited (see #2622).
            let steps = bridge.s.shared_steps;
            bridge.s.request_only = res.is_ok() && (state_command || steps.requested) && !steps.edited;
            bridge.finish();
            res
        });
        if let Some(decl) = &panel {
            let mut dropped = None;
            match (&res, self.plugin_panels.get_mut(&pid)) {
                (Ok(answer), Some(state)) => {
                    if let Some(update) = answer.get("panel") {
                        dropped = state.apply(decl, update).notice();
                    }
                }
                (Err(_), Some(state)) => {
                    if let Some(before) = before {
                        *state = before;
                    }
                }
                _ => {}
            }
            if let Some(text) = dropped {
                self.warn(format!("{name}: {text}"));
            }
        }
        self.call_requests = outer;
        // The summaries this call left to read off the frame (#3183), read once it is kept.
        let summaries = std::mem::replace(&mut self.call_summaries, outer_summaries);
        // And the GeoLibre runs it left to the app (#3890), queued once it is kept.
        let runs = std::mem::replace(&mut self.call_geolibre_runs, outer_runs);
        self.call_plugin_command = outer_command;
        self.call_geolibre_baseline = outer_baseline;
        // A session's program this command found failed, and started again: the command line
        // has no poll, so this is where it hears of it.
        #[cfg(not(target_arch = "wasm32"))]
        if plugin_is_session && let Some(ended) = rustgis_plugins::session::take_ended(&pid) {
            self.say_session_ended(&plugin_name, ended);
        }
        if pending.is_empty() && requested.is_empty() {
            self.leave_geolibre_runs(runs, id);
            // Suspended attempts restore their input state and run again. Publish its losses
            // only when this attempt is terminal, so a download retry cannot repeat them.
            for text in [refused.notice(), moved].into_iter().flatten() {
                self.warn(format!("{name}: {text}"));
            }
            return res;
        }
        // Restore only the original opaque authorities removed by intentional suspension.
        // No JSON request can create a fresh User admission after the rollback.
        let suspended_keys: Vec<u64> = suspended.iter().map(|q| q.key).collect();
        let giving_up = self.retry_tries >= fetch::MAX_RETRIES;
        if !giving_up && let Err(e) = self.restore_plugin_requests(suspended) {
            self.leave_geolibre_runs(runs, id);
            return Err(e);
        }
        // A service's document is read here, once the run is kept: the app adds nothing for it,
        // and with no command waiting nothing would take it.
        let documents: Vec<(u64, Value)> =
            requested.iter().filter(|(n, asked)| !giving_up && fetch::is_document(asked) && !self.url_waits.has(*n)).cloned().collect();
        // So is a summary this call left (one asked for again is already being read).
        let summarised: Vec<u64> =
            requested.iter().filter(|(_, asked)| !giving_up && summary::is_summary(asked)).map(|(n, _)| *n).collect();
        // The errors this run said stay: the next run, doing the same again, doesn't repeat them.
        let earlier = self.rerun_said.len();
        let said: Vec<String> = self.notices_since(mark).iter().filter(|n| n.error).map(|n| n.text.clone()).collect();
        self.rerun_said.extend(said);
        // The panel's values went back with the failed call: the run again sets them again.
        let res = self.retry_plugin(id, given, run, pending, requested);
        self.rerun_said.truncate(earlier);
        if let Err(e) = &res {
            self.discard_plugin_requests(&suspended_keys);
            self.notify(e.clone(), true);
        } else {
            for (n, asked) in &documents {
                self.url_waits.read_document(*n, asked);
            }
            for left in summaries.into_iter().filter(|l| summarised.contains(&l.number())) {
                self.url_waits.read_summary(left, id);
            }
        }
        self.leave_geolibre_runs(runs, id);
        res
    }

    /// A plugin's panel state, made from its manifest the first time.
    pub fn plugin_panel(&mut self, plugin: &str) -> Option<&rustgis_plugins::PanelState> {
        // A plugin uninstalled, disabled or updated without a panel leaves no state behind.
        let Some(p) = rustgis_plugins::get(plugin).filter(|p| p.enabled && p.manifest.panel.is_some()) else {
            self.plugin_panels.remove(plugin);
            self.panels_to_refresh.remove(plugin);
            return None;
        };
        let decl = p.manifest.panel.as_ref()?;
        Some(self.panel_state(plugin, decl))
    }

    /// Whether `plugin`'s panel state was made again from a changed declaration (the plugin was
    /// updated) since its state command last ran, which then needs to run again to fill it
    /// (#2550). Asking clears it: the caller runs `plugin.panel` with `"refresh": true`.
    pub fn take_panel_refresh(&mut self, plugin: &str) -> bool {
        self.panels_to_refresh.remove(plugin)
    }

    /// The kept state of `plugin`'s panel `decl`: made from the declaration the first time, and
    /// made again when the plugin was updated with other widgets since. Made again, it has lost
    /// what the state command set, so the panel is marked for a refresh (opening a panel runs
    /// the command anyway, so a state made the first time isn't).
    fn panel_state(&mut self, plugin: &str, decl: &rustgis_plugins::PanelDecl) -> &mut rustgis_plugins::PanelState {
        let state = self.plugin_panels.entry(plugin.to_string()).or_insert_with(|| rustgis_plugins::PanelState::new(decl));
        if !state.matches(decl) {
            *state = rustgis_plugins::PanelState::new(decl);
            if !decl.state.is_empty() {
                self.panels_to_refresh.insert(plugin.to_string());
            }
        }
        state
    }
}

/// Answers a session plugin's requests made between its commands: each one that can change the
/// project is an undo step of its own; one that only reads runs as it is, leaving no step.
#[cfg(not(target_arch = "wasm32"))]
struct Between<'a> {
    s: &'a mut Session,
    plugin: Arc<Plugin>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Host for Between<'_> {
    /// Keeps separately logged requests isolated, while reads retain the polling command's capture.
    fn call(&mut self, op: &str, params: &Value) -> Result<Value, String> {
        let plugin = self.plugin.clone();
        let bridge = |s: &mut Session| {
            let fetches = fetch::Calls::for_plugin(&plugin.manifest.id);
            let mut bridge = Bridge::new(s, plugin.clone(), fetches);
            let res = bridge.call(op, params);
            let steps = bridge.s.shared_steps;
            bridge.finish();
            (res, steps.edited, steps.requested)
        };
        // A fetch waits on the app's thread: between commands the program fetches for itself.
        if op == "host.fetch" {
            return Err("'host.fetch' is for commands; between them, a session's program fetches what it needs itself".into());
        }
        // An undo step only for what can change the project, as for an agent's command: a read
        // leaves the user's undo and redo history alone.
        let reads = Bridge::reads_only(op);
        let mutates =
            plugin.manifest.has(Permission::Edit) && (op == "host.addLayer" || self.s.registry.get(op).is_some_and(|c| c.mutates));
        // Reads remain part of the polling command; only requests with their own entries are isolated.
        if reads {
            return self
                .s
                .as_session_plugin(plugin.clone(), |s| {
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| bridge(s).0))
                        .unwrap_or_else(|payload| Err(crate::bug(&format!("'{op}'"), payload.as_ref())))
                })
                .and_then(|r| r);
        }
        // With the plugin's authority, exactly as during one of its commands.
        // Earlier queued requests have their own entries, separate from the command polling them.
        rustgis_data::provenance::without(|| {
            self.s
                .as_session_plugin(plugin.clone(), |s| {
                    // A command that drains queued requests already records their effects. An
                    // idle edit has no enclosing command and needs its own recovery entry.
                    let journal = if mutates && s.run.is_none() {
                        s.journal_command_caller = None;
                        crate::journal::Before::capture(s, op, params)
                    } else {
                        None
                    };
                    let _inputs = s.capture_project_inputs().then(rustgis_data::provenance::Capture::start);
                    let (at, start) = (crate::project_log::now_ms(), web_time::Instant::now());
                    let res = s.guarded(leak(&plugin.manifest.name), mutates, |s| {
                        let (res, changed, requested) = bridge(s);
                        // Only left downloads for the app (they add their layers when they land): no step.
                        // The same rule as a plugin command's (see `run_plugin`).
                        s.request_only = res.is_ok() && requested && !changed;
                        // The answer goes to the program, which says what it makes of a refusal.
                        s.quiet_failure = res.is_err();
                        res
                    });
                    // No command of its own carries it into the session log: it goes in by itself, as
                    // a command run would.
                    if s.log.on() && (op == "host.addLayer" || crate::project_log::is_logged(s, op, params)) {
                        let (kept, partial) = crate::project_log::kept_and_partial(params);
                        let project = (crate::project_log::kept_name(&s.title()), s.opened);
                        let mut e = crate::project_log::entry(project, op, kept, partial, &res, at, start.elapsed());
                        e.plugin = Some(plugin.manifest.id.clone());
                        s.log_entry(e, false);
                    }
                    if let Some(journal) = journal {
                        journal.record(s, op, params, &res);
                    }
                    res
                })
                .and_then(|r| r)
        })
    }

    fn log(&mut self, text: &str) {
        log::info!("{}: {text}", self.plugin.manifest.id);
    }
}

/// What session plugins were last told of the map, to tell them what changes.
#[derive(Debug, Default)]
#[cfg_attr(target_arch = "wasm32", expect(dead_code, reason = "session plugins run on the desktop only"))]
pub(crate) struct Watch {
    /// Each running program's, by plugin id.
    seen: Vec<(String, Seen)>,
    /// The layers' symbology and fields and the web tile layers, fingerprinted, with the
    /// project's [`Session::state`] and the time it was taken at. It's taken again when an edit
    /// changes the state (a read or a move of the view doesn't), and at least every
    /// [`RESTYLE_EVERY`] for what changes it without one: not every frame.
    styled: Option<(u64, web_time::Instant, u64)>,
    /// The selection, fingerprinted, with the [`Session::revision`] and the time it was taken
    /// at: selecting changes no project state but runs a command, which bumps the revision; what
    /// changes it without one (a streamed layer reading another window) is caught within
    /// [`RESTYLE_EVERY`].
    selected: Option<(u64, web_time::Instant, u64)>,
}

/// How often a session plugin's layer symbology is looked at again without a command.
#[cfg(not(target_arch = "wasm32"))]
const RESTYLE_EVERY: web_time::Duration = web_time::Duration::from_secs(1);

/// Fingerprints of what a session plugin hears about.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Seen {
    view: u64,
    /// Their list and order, which is active, names, visibility, opacity, symbology, fields and
    /// features (a layer read in place: its source's count too), and the web tile layers.
    layers: u64,
    selection: u64,
    /// Bumped when another project replaces the open one ([`Session::opened`]).
    project: u64,
}

/// What a session plugin would be told of the map now, `view` being [`view_of`] it.
#[cfg(not(target_arch = "wasm32"))]
fn seen(s: &mut Session, view: &Value) -> Seen {
    use std::hash::{Hash, Hasher};
    let hash = |f: &dyn Fn(&mut std::collections::hash_map::DefaultHasher)| {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        f(&mut h);
        h.finish()
    };
    let styled = match s.plugin_watch.styled {
        Some((state, at, styled)) if state == s.state() && at.elapsed() < RESTYLE_EVERY => styled,
        _ => {
            let map = s.map();
            let styled = hash(&|h| {
                for l in &map.layers {
                    serde_json::to_string(&(&l.renderer, &l.labels, &l.line_strokes, &l.fill_layers, l.raster.as_ref().map(|r| &r.style)))
                        .unwrap_or_default()
                        .hash(h);
                    for f in &l.dataset.fields {
                        (&f.name, format!("{:?}", f.ty)).hash(h);
                    }
                }
                serde_json::to_string(&map.tiles).unwrap_or_default().hash(h);
            });
            s.plugin_watch.styled = Some((s.state(), web_time::Instant::now(), styled));
            styled
        }
    };
    // A large selection is many rows to walk: again only after a command. Layers with nothing
    // selected don't count: adding one changes no selection.
    let selection = match s.plugin_watch.selected {
        Some((revision, at, selection)) if revision == s.revision && at.elapsed() < RESTYLE_EVERY => selection,
        _ => {
            let map = s.map();
            let selection = hash(&|h| {
                for l in map.layers.iter().filter(|l| !l.selection.is_empty()) {
                    (l.id, &l.selection).hash(h);
                }
            });
            s.plugin_watch.selected = Some((s.revision, web_time::Instant::now(), selection));
            selection
        }
    };
    let map = s.map();
    let view = hash(&|h| {
        view.to_string().hash(h);
        if map.projection == rustgis_map::Projection::Engineering {
            (map.camera.center.x.to_bits(), map.camera.center.y.to_bits()).hash(h);
        }
    });
    // The rest is a few numbers a layer: looked at every frame.
    let layers = hash(&|h| {
        (styled, s.active_layer).hash(h);
        for l in &map.layers {
            (l.id, &l.name, l.visible, l.transparency.to_bits(), l.geometry_rev, l.dataset.features.len()).hash(h);
            // A layer read in place is counted by its source, which can come in before any view is read.
            l.feature_count().hash(h);
            // Which rows these are: an edit writes new ones and undo puts the old ones back, so it
            // changes even where undo brings `geometry_rev` back to the edit's number.
            (l.dataset.features.allocation_key().as_ptr() as usize).hash(h);
            // A raster's bounds, which `host.layers` answers, are known once it's read.
            l.raster
                .as_ref()
                .and_then(|r| r.preview_ok("refreshing the raster bounds for host.layers"))
                .map(|d| {
                    let e = d.extent();
                    [e.min_x, e.min_y, e.max_x, e.max_y].map(f64::to_bits)
                })
                .hash(h);
        }
        // The group each layer is in, by name: renamed, regrouped or nested elsewhere.
        for g in &map.groups {
            (g.id, &g.name, &g.children, g.parent).hash(h);
        }
    });
    Seen { view, layers, selection, project: s.opened }
}

/// The view as `host.view` answers it.
fn view_of(s: &Session) -> Value {
    let c = &s.map().camera;
    // A local engineering drawing's map shows no place on the globe (#1971).
    let center = (s.map().projection != rustgis_map::Projection::Engineering).then(|| c.center_lonlat()).map(|c| [c.x, c.y]);
    json!({"center": center, "scale": s.map().scale(), "projection": s.map().projection.code(), "bearing": c.bearing, "pitch": c.pitch})
}

impl Session {
    /// Says that a session plugin's program failed; one that ended by itself (its window closed)
    /// goes quietly.
    #[cfg(not(target_arch = "wasm32"))]
    fn say_session_ended(&mut self, name: &str, ended: rustgis_plugins::session::Ended) {
        if ended.unread {
            self.notify(
                format!("{name}: its program kept sending after it exited (something it left running), and the rest wasn't answered; it was stopped"),
                true,
            );
        }
        if let Some(reason) = ended.reason {
            self.notify(format!("{name} was stopped: {reason}"), true);
        } else if ended.failed {
            let why = ended.last_error.map(|l| format!(": {l}")).unwrap_or_default();
            self.notify(format!("{name} stopped unexpectedly{why}"), true);
        }
    }

    /// Answers what plugin `id`'s program sent since the last call, between its commands (leaving
    /// downloads to the app when `defer`), and says
    /// if it failed, or if a command found it failed. Returns how many of its lines it handled.
    #[cfg(not(target_arch = "wasm32"))]
    fn poll_plugin_session(&mut self, id: &str, defer: bool) -> usize {
        use rustgis_plugins::session;
        let Some(plugin) = rustgis_plugins::get(id).filter(|p| p.enabled) else {
            session::stop(id);
            return 0;
        };
        // A download it asks for is left to the app when there is one to take it (`defer`: the
        // desktop's frame, or a command the app runs leaving its downloads); otherwise (the
        // command line, Python) it's fetched now, as a command run there fetches it.
        let polled = if defer {
            self.with_deferred_downloads(|s| session::poll(id, &mut Between { s, plugin: plugin.clone() }))
        } else {
            session::poll(id, &mut Between { s: self, plugin: plugin.clone() })
        };
        for ended in polled.ended.into_iter().chain(session::take_ended(id)) {
            self.say_session_ended(&plugin.manifest.name, ended);
        }
        polled.handled
    }

    /// Answers what session plugins' programs asked since the last call, and tells each what
    /// changed on the map since it was last told. The desktop app calls it every frame. Returns
    /// how many of their lines it handled.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn poll_plugin_sessions(&mut self) -> usize {
        use rustgis_plugins::session;
        session::polled();
        let mut handled = 0;
        for id in session::running() {
            handled += self.poll_plugin_session(&id, true);
        }
        let running = session::running();
        self.plugin_watch.seen.retain(|(id, _)| running.contains(id));
        if running.is_empty() {
            self.plugin_watch.styled = None;
            self.plugin_watch.selected = None;
            return handled;
        }
        let view = view_of(self);
        let now = seen(self, &view);
        for id in running {
            let Some((_, was)) = self.plugin_watch.seen.iter_mut().find(|(p, _)| *p == id) else {
                // Started without a command (none yet): it asks for what it needs first.
                self.plugin_watch.seen.push((id, now));
                continue;
            };
            let was = std::mem::replace(was, now);
            if was.view != now.view {
                session::event(&id, &json!({"event": "view", "view": view}));
            }
            if was.layers != now.layers {
                session::event(&id, &json!({"event": "layers"}));
            }
            if was.project != now.project {
                session::event(&id, &json!({"event": "project"}));
            }
            if was.selection != now.selection {
                session::event(&id, &json!({"event": "selection"}));
            }
        }
        handled
    }
}

/// The `timeout` a plugin command declares that the desktop window's thread doesn't give it:
/// longer than the usual two minutes ([`Session::on_window_thread`]).
#[cfg(not(target_arch = "wasm32"))]
fn window_capped(on_window_thread: bool, timeout: Option<u64>) -> Option<u64> {
    timeout.filter(|t| on_window_thread && *t > rustgis_plugins::process::COMMAND_TIMEOUT.as_secs())
}

/// A command's error when it was stopped at the desktop's two minutes, not its own `timeout`.
#[cfg(not(target_arch = "wasm32"))]
fn capped_error(error: &str, timeout: u64) -> String {
    format!(
        "{error} after {} seconds: in the app a plugin command may run for {0} seconds at most (its own limit of {timeout} \
         seconds holds on the command line and in Python); a plugin tool runs longer work in the background",
        rustgis_plugins::process::COMMAND_TIMEOUT.as_secs()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A plugin's notice past 500 characters is cut and says how long it was; a short one is shown
    /// as it is (#2639).
    #[test]
    fn a_long_plugin_notice_says_it_was_cut() {
        assert_eq!(plugin_notice("done"), "done");
        let edge = "a".repeat(MAX_PLUGIN_NOTICE);
        assert_eq!(plugin_notice(&edge), edge);
        let long = plugin_notice(&"é".repeat(MAX_PLUGIN_NOTICE + 7));
        assert!(long.starts_with(&"é".repeat(MAX_PLUGIN_NOTICE)) && long.ends_with("… (cut from 507 characters)"), "{long}");
    }

    /// Why a session plugin's program was stopped is said; one that ended by itself says nothing.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_stopped_session_program_says_why() {
        use rustgis_plugins::session::Ended;
        let mut s = Session::new(crate::Project::default());
        let mark = s.notice_mark();
        s.say_session_ended("Globe", Ended { failed: false, last_error: None, unread: false, reason: None });
        assert!(s.notices_since(mark).is_empty(), "a clean end says nothing");
        let why = "it sent a line longer than 256 MB";
        s.say_session_ended("Globe", Ended { failed: true, last_error: Some("boom".into()), unread: false, reason: Some(why.into()) });
        let said: Vec<&str> = s.notices_since(mark).iter().map(|n| n.text.as_str()).collect();
        assert_eq!(said, [format!("Globe was stopped: {why}")], "the reason, not the last error line");
    }

    /// A geometry edit and its undo each change what a session plugin is told of the layers,
    /// though undo, putting the old rows back, brings `geometry_rev` back to the edit's number.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn an_undone_geometry_edit_is_a_layer_change() {
        let mut s = Session::new(crate::Project::default());
        let fc = r#"{"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {}, "geometry": {"type": "Point", "coordinates": [1, 2]}}]}"#;
        let (ds, _) = rustgis_data::io::read_geojson(fc, "Pts").unwrap();
        super::super::layer::add_dataset(&mut s, ds);
        s.run("edit.enable", &json!({"on": true})).unwrap();
        let view = view_of(&s);
        let before = seen(&mut s, &view);
        s.run("edit.setGeometry", &json!({"layer": "Pts", "row": 0, "geometry": {"type": "Point", "coordinates": [3, 4]}})).unwrap();
        let edited = seen(&mut s, &view);
        assert_ne!(before.layers, edited.layers);
        assert!(s.undo());
        let undone = seen(&mut s, &view);
        assert_ne!(edited.layers, undone.layers);
    }

    /// The round trip of #1969: a plugin changes one height of a GeoPackage's line and gives back its
    /// measures and vertical system; saved and opened again, all are there. Without heights none are
    /// made up, and without a stated system the heights are in an unknown one. Unasked, a plugin is
    /// given neither.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn measures_and_the_vertical_system_go_through_a_plugin() {
        use rustgis_data::crs_block::CrsBlock;
        use rustgis_data::{Coord, Dataset, Geometry, GeometryType, Shape, Zm, ZmDrops};
        let pkg = rustgis_plugins::Package::from_zip(&rustgis_plugins::testing::package("eng-measures", &["edit"])).unwrap();
        rustgis_plugins::load(pkg, "test").unwrap();
        let plugin = rustgis_plugins::get("eng-measures").unwrap();
        let dir = std::env::temp_dir().join(format!("rustgis-plugin-measures-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = |name: &str| dir.join(name).display().to_string();
        let mut s = Session::new(crate::Project::default());
        for (name, z) in [("zm", Some(vec![0.0, 105.0])), ("m", None)] {
            let mut ds = Dataset::new(name, GeometryType::Polyline, Vec::new());
            let line = Geometry::Line(vec![vec![Coord::new(3.0, 55.0), Coord::new(3.1, 55.0)]]);
            ds.push(Some(line.clone()), Vec::new());
            let zm = Zm::new(z, Some(vec![1200.0, 1215.0])).unwrap();
            ds.features.set_shape(0, Some(Shape::with_zm(line, zm).unwrap()), &mut ZmDrops::default());
            ds.record_vertical(CrsBlock::of_epsg(5773));
            rustgis_data::io::write_path(&ds, std::path::Path::new(&file(&format!("{name}.gpkg")))).unwrap();
            s.run("layer.addData", &json!({"path": file(&format!("{name}.gpkg")), "stream": false})).unwrap();
        }
        let layers = layers_of(&s);
        let of = |name: &str| layers.as_array().unwrap().iter().find(|l| l["name"] == name).unwrap()["verticalCrs"].clone();
        assert_eq!((&of("zm")["code"], &of("zm")["unitToMetre"], of("m")), (&json!("EPSG:5773"), &json!(1.0), Value::Null));

        let held = |name: &str| {
            layers.as_array().unwrap().iter().find(|l| l["name"] == name).map(|l| (l["heights"].clone(), l["measures"].clone()))
        };
        assert_eq!(held("zm"), Some((json!("all"), json!("all"))));
        assert_eq!(held("m"), Some((json!("none"), json!("all"))));
        // Read in place, of the features loaded: unknown while there are none.
        let rows = s.map().layers.iter().find(|l| l.name == "zm").unwrap().dataset.features.clone();
        s.run("layer.addData", &json!({"path": file("zm.gpkg"), "stream": true})).unwrap();
        for (loaded, said) in [(rustgis_data::Features::default(), Value::Null), (rows, json!("all"))] {
            s.map_mut().layers.iter_mut().find(|l| l.is_streamed()).unwrap().dataset.features = loaded;
            let layer = layers_of(&s).as_array().unwrap().iter().find(|l| l["streamed"] == true).unwrap().clone();
            assert_eq!((&layer["heights"], &layer["measures"]), (&said, &said));
            // What the Assistant is given of a layer named in a request says it too.
            let layer = s.map().layers.iter().find(|l| l.is_streamed()).unwrap();
            let described = crate::cmd::project::layer_description(layer, false);
            assert_eq!((&described["heights"], &described["streamed"]), (&said, &json!(true)));
            assert_eq!(described["loaded"], layer.dataset.features.len());
        }
        s.map_mut().layers.retain(|l| !l.is_streamed());

        let mut bridge = Bridge::new(&mut s, plugin, fetch::Calls::for_plugin("eng-measures"));
        let plain = bridge.call("host.features", &json!({"layer": "zm"})).unwrap();
        assert!(plain.get("verticalCrs").is_none() && plain["features"][0].get("measures").is_none());
        let asked = |name: &str| json!({"layer": name, "measures": true, "verticalCrs": true, "crs": "layer"});
        let mut got = bridge.call("host.features", &asked("zm")).unwrap();
        got["features"][0]["geometry"]["coordinates"][1][2] = json!(106);
        bridge.call("host.addLayer", &json!({"name": "raised", "geojson": got})).unwrap();
        // The code of the layer's own system is that of a compound one, which says it too.
        got.as_object_mut().unwrap().remove("verticalCrs");
        bridge.call("host.addLayer", &json!({"name": "by-crs", "geojson": got})).unwrap();
        got.as_object_mut().unwrap().remove("crs").unwrap();
        bridge.call("host.addLayer", &json!({"name": "unstated", "geojson": got})).unwrap();
        let measured = bridge.call("host.features", &asked("m")).unwrap();
        bridge.call("host.addLayer", &json!({"name": "measured", "geojson": measured})).unwrap();
        got["features"][0]["measures"] = json!([1200]);
        let e = bridge.call("host.addLayer", &json!({"name": "short", "geojson": got})).unwrap_err();
        assert!(e.contains("feature 1 has 1 measures for 2 vertices"), "{e}");

        for (name, z, vertical) in [
            ("raised", Some([0.0, 106.0]), CrsBlock::of_epsg(5773)),
            ("by-crs", Some([0.0, 106.0]), CrsBlock::of_epsg(5773)),
            ("unstated", Some([0.0, 106.0]), Some(CrsBlock::unknown())),
            ("measured", None, None),
        ] {
            let path = file(&format!("{name}-out.gpkg"));
            // In a named system: a layer without its own is written in the project's, here a compound one.
            s.run("share.exportLayer", &json!({"layer": name, "path": path, "crs": "EPSG:4326"})).unwrap();
            let (back, _) = rustgis_data::io::read_path(std::path::Path::new(&path)).unwrap();
            let zm = back.features.zm(0).unwrap();
            assert_eq!(zm.z(), z.as_ref().map(<[f64; 2]>::as_slice), "{name}");
            assert_eq!(zm.m(), Some([1200.0, 1215.0].as_slice()), "{name}");
            assert_eq!(back.crs_block, vertical, "{name}");
            assert_eq!(s.map().layer_by_name(name).unwrap().dataset.crs_block, vertical, "{name}");
        }
        drop(s);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Heights reach a plugin as the third number of each position, and a layer it adds from them
    /// has them: a height of 0, and vertices at the same x and y with heights of their own (#726).
    /// A number past the height is said dropped.
    #[test]
    fn heights_go_to_a_plugin_and_come_back() {
        let pkg = rustgis_plugins::Package::from_zip(&rustgis_plugins::testing::package("eng-heights", &["edit"])).unwrap();
        rustgis_plugins::load(pkg, "test").unwrap();
        let plugin = rustgis_plugins::get("eng-heights").unwrap();
        let mut s = Session::new(crate::Project::default());
        let fc = |ring: Value| json!({"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Polygon","coordinates":[ring]}}]});
        let z = |s: &Session, layer: usize| {
            s.map().layers[layer].dataset.features.zm(0).as_deref().and_then(rustgis_data::Zm::z).map(<[f64]>::to_vec)
        };
        let lost = |s: &Session, mark| {
            let coded = |n: &&crate::Notice| n.loss() == Some(rustgis_data::loss::LossCode::DroppedZm);
            s.notices_since(mark).iter().filter(coded).map(|n| n.text.clone()).collect::<Vec<_>>()
        };
        let mark = s.notice_mark();
        let ring = json!([[0, 0, 0], [4, 0, 0], [4, 4, 0], [4, 4, 10], [0, 0, 0]]);
        let mut bridge = Bridge::new(&mut s, plugin.clone(), fetch::Calls::for_plugin("eng-heights"));
        bridge.call("host.addLayer", &json!({"name": "Face", "geojson": fc(ring)})).unwrap();
        for crs in [json!(null), json!("EPSG:32631")] {
            let got = bridge.call("host.features", &json!({"layer": "Face", "crs": crs})).unwrap();
            let heights: Vec<_> =
                got["features"][0]["geometry"]["coordinates"][0].as_array().unwrap().iter().map(|p| p[2].clone()).collect();
            assert_eq!(heights, [json!(0.0), json!(0.0), json!(0.0), json!(10.0), json!(0.0)], "{crs}");
            bridge.call("host.addLayer", &json!({"name": "Back", "geojson": got})).unwrap();
        }
        assert_eq!(s.map().layers.len(), 3);
        for layer in 0..3 {
            assert_eq!(z(&s, layer), Some(vec![0.0, 0.0, 0.0, 10.0, 0.0]), "layer {layer}");
        }
        assert_eq!(lost(&s, mark), Vec::<String>::new());

        // A GeoPackage's LineStringZ and PolygonZ, through a plugin, saved with the project, opened
        // and exported to a GeoPackage again.
        let dir = std::env::temp_dir().join(format!("rustgis-plugin-heights-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = |name: &str| dir.join(name);
        use rustgis_data::{Coord, Geometry, GeometryType};
        let at = |x: f64, y: f64| Coord::new(x, y);
        let borehole = vec![at(175.0, -41.0); 3];
        let face = vec![at(0.0, 0.0), at(4.0, 0.0), at(4.0, 4.0), at(4.0, 4.0), at(0.0, 0.0)];
        for (name, kind, geometry, heights) in [
            ("borehole", GeometryType::Polyline, Geometry::Line(vec![borehole]), vec![0.0, -12.5, -40.0]),
            ("wall", GeometryType::Polygon, Geometry::Polygon(vec![vec![face]]), vec![0.0, 0.0, 0.0, 10.0, 0.0]),
        ] {
            let mut ds = rustgis_data::Dataset::new(name, kind, vec![]);
            ds.push(Some(geometry.clone()), vec![]);
            let shape = rustgis_data::Shape::with_zm(geometry, rustgis_data::Zm::new(Some(heights.clone()), None).unwrap()).unwrap();
            ds.features.set_shape(0, Some(shape), &mut rustgis_data::ZmDrops::default());
            rustgis_data::io::write_path(&ds, &file(&format!("{name}.gpkg"))).unwrap();
            s.run("layer.addData", &json!({"path": file(&format!("{name}.gpkg"))})).unwrap();
            let through = format!("{name} through");
            let mut bridge = Bridge::new(&mut s, plugin.clone(), fetch::Calls::for_plugin("eng-heights"));
            let got = bridge.call("host.features", &json!({"layer": name})).unwrap();
            bridge.call("host.addLayer", &json!({"name": through, "geojson": got})).unwrap();
            let project = file(&format!("{name}.rgis"));
            s.run("project.saveAs", &json!({"path": project})).unwrap();
            let mut opened = Session::new(crate::Project::default());
            opened.run("project.open", &json!({"path": project})).unwrap();
            let out = file(&format!("{name}-out.gpkg"));
            opened.run("share.exportLayer", &json!({"layer": through, "path": out})).unwrap();
            assert_eq!(lost(&opened, 0), Vec::<String>::new());
            let back = rustgis_data::io::read_path(&out).unwrap().0;
            assert_eq!(back.features.zm(0).as_deref().and_then(rustgis_data::Zm::z), Some(heights.as_slice()), "{name}");
        }
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(lost(&s, mark), Vec::<String>::new());
        let ring = json!([[0, 0, 1, 9], [4, 0, 1, 9], [4, 4, 1, 9], [0, 0, 1, 9]]);
        Bridge::new(&mut s, plugin, fetch::Calls::for_plugin("eng-heights"))
            .call("host.addLayer", &json!({"name": "Measured", "geojson": fc(ring)}))
            .unwrap();
        let said = lost(&s, mark);
        assert!(said.len() == 1 && said[0].contains("Measured: 1 feature had a position with more numbers"), "{said:?}");
    }

    /// One notice counts each layer's changed names once, even when A is read twice.
    #[test]
    fn geojson_input_renames_are_reported_by_host_features() {
        use rustgis_data::{Dataset, Field, FieldType, GeometryType};
        use rustgis_plugins::testing;
        let read = |name: &str, limit: u32| json!({"op":"host.features","params":{"layer":name,"limit":limit}});
        let wasm = testing::wasm_with_host_calls_by_command(&[
            ('h', &[read("A", 0), read("Clean", 2)]),
            ('f', &[read("A", 0), read("A", 1), read("A", 2), read("B", 2)]),
            ('e', &[read("A", 1), json!({"op":"edit.addField","params":{"layer":"A","name":"v_1","type":"long"}}), read("A", 1)]),
            ('g', &[read("A", 1), json!({"op":"layer.addUrl","params":{"url":"https://example.invalid/points.csv"}})]),
        ]);
        let manifest = testing::manifest("eng-rename", &["edit", "network"]);
        let package = testing::zip_of(&[("plugin.json", manifest.as_bytes()), ("plugin.wasm", &wasm)]);
        rustgis_plugins::load(rustgis_plugins::Package::from_zip(&package).unwrap(), "test").unwrap();
        let mut s = Session::new(crate::Project::default());
        for (name, second) in [("Clean", "v_1"), ("A", "v"), ("B", "v")] {
            let fields = ["v", second].map(|n| Field::new(n, FieldType::Integer)).to_vec();
            let mut ds = Dataset::new(name, GeometryType::Point, fields);
            for _ in 0..2 {
                ds.push(None, (3..=4).map(rustgis_data::Value::Int).collect());
            }
            crate::cmd::layer::add_dataset(&mut s, ds);
        }
        let changed = |n: &&crate::Notice| n.loss() == Some(rustgis_data::loss::LossCode::ChangedFieldName);
        let mark = s.notice_mark();
        s.run("plugin:eng-rename/h", &json!({})).unwrap();
        assert_eq!(s.notices_since(mark).iter().filter(changed).count(), 0);
        let fc = s.run("plugin:eng-rename/f", &json!({})).unwrap();
        assert_eq!(fc["features"][0]["properties"], json!({"v":3,"v_1":4}));
        let notes: Vec<_> = s.notices_since(mark).iter().filter(changed).collect();
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].text.contains("2 field names were") && notes[0].text.matches("A: ").count() == 1 && notes[0].text.contains("B: "));
        // Adding v_1 reserves that spelling, so the second v now has to become v_2.
        let mark = s.notice_mark();
        let fc = s.run("plugin:eng-rename/e", &json!({})).unwrap();
        assert_eq!(fc["features"][0]["properties"]["v_2"], 4);
        let notes: Vec<_> = s.notices_since(mark).iter().filter(changed).collect();
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].text.contains("A: 'v' → 'v_1'") && notes[0].text.contains("A: 'v' → 'v_2'"));
        let mark = s.notice_mark();
        let pending = s.run_leaving_downloads("plugin:eng-rename/g", &json!({})).unwrap();
        assert_eq!(pending["pending"], true);
        assert_eq!(s.notices_since(mark).iter().filter(changed).count(), 0);
        #[cfg(not(target_arch = "wasm32"))]
        {
            let plugin = rustgis_plugins::get("eng-rename").unwrap();
            Between { s: &mut s, plugin }.call("host.features", &json!({"layer":"A"})).unwrap();
            assert_eq!(s.notices_since(mark).iter().filter(changed).count(), 1);
        }
        rustgis_plugins::unload("eng-rename");
    }

    /// A layer whose source says its polygons lie on the left of their rings, read by a plugin as
    /// GeoJSON, which can't say so: its rings around a pole are said (#1354); not a layer without
    /// the flag.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_plugin_reading_polygons_on_the_left_is_told_the_side_is_dropped() {
        use rustgis_data::{Dataset, GeometryType};
        let pkg = rustgis_plugins::Package::from_zip(&rustgis_plugins::testing::package("eng-left", &[])).unwrap();
        rustgis_plugins::load(pkg, "test").unwrap();
        let plugin = rustgis_plugins::get("eng-left").unwrap();
        let mut s = Session::new(crate::Project::default());
        for (name, left) in [("Plain", false), ("Left", true)] {
            let mut ring: Vec<rustgis_geom::Coord> = [0.0, -90.0, 180.0, 90.0].iter().map(|x| rustgis_geom::Coord::new(*x, 80.0)).collect();
            ring.push(rustgis_geom::Coord::new(0.0, 80.0));
            let mut ds = Dataset::new(name, GeometryType::Polygon, vec![]);
            ds.push(Some(rustgis_data::Geometry::Polygon(vec![vec![ring]])), vec![]);
            ds.polygon_on_left = left;
            crate::cmd::layer::add_dataset(&mut s, ds);
        }
        let dropped = |n: &&crate::Notice| n.loss() == Some(rustgis_data::loss::LossCode::DroppedRingSide);
        // Eastward the left is already the smaller side; held in a polar projection, the westward
        // ring still loses its side.
        for (name, lon, held) in [("East", [0.0, 90.0, 180.0, -90.0, 0.0], None), ("Polar", [0.0, -90.0, 180.0, 90.0, 0.0], Some(3413))] {
            let ring = lon.iter().map(|x| rustgis_geom::Coord::new(*x, 80.0)).collect();
            let mut ds = Dataset::new(name, GeometryType::Polygon, vec![]);
            ds.push(Some(rustgis_data::Geometry::Polygon(vec![vec![ring]])), vec![]);
            ds.polygon_on_left = true;
            if let Some(epsg) = held {
                ds.hold_in(rustgis_data::raster::Crs::Epsg(epsg)).unwrap();
            }
            crate::cmd::layer::add_dataset(&mut s, ds);
        }
        // A missing place in a layer held in a geographic system other than longitude/latitude
        // can't be checked: the side is unknown, and the notice still carries the loss code.
        let mut ring: Vec<rustgis_geom::Coord> =
            [(10.0, 10.0), (f64::NAN, 10.0), (10.0, 20.0)].iter().map(|(x, y)| rustgis_geom::Coord::new(*x, *y)).collect();
        ring.push(rustgis_geom::Coord::new(10.0, 10.0));
        let mut ds = Dataset::new("Unchecked", GeometryType::Polygon, vec![]);
        ds.push(Some(rustgis_data::Geometry::Polygon(vec![vec![ring]])), vec![]);
        ds.polygon_on_left = true;
        ds.hold_in(rustgis_data::raster::Crs::Epsg(4269)).unwrap();
        crate::cmd::layer::add_dataset(&mut s, ds);
        let mark = s.notice_mark();
        for name in ["Plain", "East"] {
            Between { s: &mut s, plugin: plugin.clone() }.call("host.features", &json!({"layer": name})).unwrap();
        }
        assert_eq!(s.notices_since(mark).iter().filter(dropped).count(), 0);
        Between { s: &mut s, plugin: plugin.clone() }.call("host.features", &json!({"layer": "Polar"})).unwrap();
        assert_eq!(s.notices_since(mark).iter().filter(dropped).count(), 1);
        let mark = s.notice_mark();
        Between { s: &mut s, plugin: plugin.clone() }.call("host.features", &json!({"layer": "Unchecked"})).unwrap();
        let notes: Vec<_> = s.notices_since(mark).iter().filter(dropped).collect();
        assert!(notes.len() == 1 && notes[0].text.contains("Unchecked") && notes[0].text.contains("unknown"), "{notes:?}");
        let mark = s.notice_mark();
        Between { s: &mut s, plugin }.call("host.features", &json!({"layer": "Left"})).unwrap();
        let notes: Vec<_> = s.notices_since(mark).iter().filter(dropped).collect();
        assert!(notes.len() == 1 && notes[0].text.contains("Left") && notes[0].text.contains("1 ring(s)"), "{notes:?}");
        rustgis_plugins::unload("eng-left");
    }

    /// A plugin tool given a layer whose polygons lie on the left of their rings says so as
    /// `host.features` does, counting the rows the tool was given: the selected ones (#5280).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_plugin_tool_given_polygons_on_the_left_is_told_the_side_is_dropped() {
        use rustgis_data::{Dataset, GeometryType};
        // Another test loading a plugin meanwhile takes the published tools down until they are
        // listed again, and `gp.run` then finds none.
        if crate::tests::isolate_process_test("cmd::plugins::tests::a_plugin_tool_given_polygons_on_the_left_is_told_the_side_is_dropped") {
            return;
        }
        let pkg = rustgis_plugins::Package::from_zip(&rustgis_plugins::testing::package("eng-left-tool", &["edit"])).unwrap();
        rustgis_plugins::load(pkg, "test").unwrap();
        let mut s = Session::new(crate::Project::default());
        // Westward, the left of an 80° N ring is the far side; eastward it is the cap, the smaller
        // side whichever way it is read, so nothing is lost.
        let (west, east) = ([0.0, -90.0, 180.0, 90.0, 0.0], [0.0, 90.0, 180.0, -90.0, 0.0]);
        for (name, left, lon, held) in
            [("Plain", false, west, None), ("Left", true, west, None), ("East", true, east, None), ("Polar", true, west, Some(3413))]
        {
            let mut ds = Dataset::new(name, GeometryType::Polygon, vec![]);
            for _ in 0..2 {
                let ring = lon.iter().map(|x| rustgis_geom::Coord::new(*x, 80.0)).collect();
                ds.push(Some(rustgis_data::Geometry::Polygon(vec![vec![ring]])), vec![]);
            }
            ds.polygon_on_left = left;
            if let Some(epsg) = held {
                ds.hold_in(rustgis_data::raster::Crs::Epsg(epsg)).unwrap();
            }
            crate::cmd::layer::add_dataset(&mut s, ds);
        }
        let said = |s: &mut Session, layer: &str| {
            let mark = s.notice_mark();
            s.run("gp.run", &json!({"tool": "plugin:eng-left-tool/m", "params": {"input": layer}})).unwrap();
            let dropped = |n: &&crate::Notice| n.loss() == Some(rustgis_data::loss::LossCode::DroppedRingSide);
            s.notices_since(mark).iter().filter(dropped).map(|n| n.text.clone()).collect::<Vec<_>>()
        };
        assert!(said(&mut s, "Plain").is_empty());
        assert!(said(&mut s, "East").is_empty());
        let polar = said(&mut s, "Polar");
        assert!(polar.len() == 1 && polar[0].contains("2 ring(s)"), "{polar:?}");
        let notes = said(&mut s, "Left");
        assert!(notes.len() == 1 && notes[0].contains("Left") && notes[0].contains("2 ring(s)"), "{notes:?}");
        s.run("select.byAttributes", &json!({"layer": "Left", "where": "$id = 1"})).unwrap();
        let notes = said(&mut s, "Left");
        assert!(notes.len() == 1 && notes[0].contains("1 ring(s)"), "{notes:?}");
        rustgis_plugins::unload("eng-left-tool");
    }

    /// A plugin's local engineering drawing (#1971) is added to a map of its own and read back in
    /// its own metres, named ENGINEERING; asked for in another system, it is refused.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn engineering_layers_reach_plugins_in_their_own_metres() {
        let pkg = rustgis_plugins::Package::from_zip(&rustgis_plugins::testing::package("eng-engineering", &["edit"])).unwrap();
        rustgis_plugins::load(pkg, "test").unwrap();
        let plugin = rustgis_plugins::get("eng-engineering").unwrap();
        let mut s = Session::new(crate::Project::default());
        let fc = json!({"type": "FeatureCollection", "crs": {"type": "name", "properties": {"name": "ENGINEERING"}},
            "features": [{"type": "Feature", "properties": {}, "geometry": {"type": "LineString", "coordinates": [[0, 0], [250.5, -40.25]]}}]});
        Between { s: &mut s, plugin: plugin.clone() }.call("host.addLayer", &json!({"name": "Section", "geojson": fc})).unwrap();
        assert_eq!(s.map().projection, rustgis_map::Projection::Engineering);
        let back = Between { s: &mut s, plugin: plugin.clone() }.call("host.features", &json!({"layer": "Section"})).unwrap();
        assert_eq!(back["crs"]["properties"]["name"], "ENGINEERING");
        assert_eq!(back["features"][0]["geometry"]["coordinates"], json!([[0.0, 0.0], [250.5, -40.25]]));
        let error = Between { s: &mut s, plugin }.call("host.features", &json!({"layer": "Section", "crs": "EPSG:4326"})).unwrap_err();
        assert!(error.contains("local engineering system"), "{error}");
        rustgis_plugins::unload("eng-engineering");
    }

    /// The declaration check sees a plugin's host call too (#2696): a command declared as not
    /// mutating that adds a layer is noted, and fails the command the user ran when it returns.
    #[test]
    fn a_host_call_that_changes_layers_is_noted() {
        let pkg = rustgis_plugins::Package::from_zip(&rustgis_plugins::testing::package("eng-declared", &["edit"])).unwrap();
        rustgis_plugins::load(pkg, "test").unwrap();
        let plugin = rustgis_plugins::get("eng-declared").unwrap();
        let mut s = Session::new(crate::Project::default());
        s.registry.commands.push(
            crate::CommandSpec::new("test.quietMap", "Quiet map", "Test", |s, _| {
                crate::cmd::layer::add_dataset(s, rustgis_data::Dataset::new("Quiet", rustgis_data::GeometryType::Point, vec![]));
                Ok(Value::Null)
            })
            .view(),
        );
        let points = s
            .map_mut()
            .add_layer(rustgis_map::Layer::new(0, rustgis_data::Dataset::new("points", rustgis_data::GeometryType::Point, vec![])));
        let fetches = fetch::Calls::for_plugin("eng-declared");
        let mut bridge = Bridge::new(&mut s, plugin, fetches);
        let error = bridge.call("noSuchCommand", &json!({})).unwrap_err();
        assert_eq!(rustgis_data::error::ErrorCode::from_message(&error), Some(rustgis_data::error::ErrorCode::UnknownCommand), "{error}");
        assert!(error.contains("unknown command 'noSuchCommand'"));
        for (params, code) in [
            (json!({}), rustgis_data::error::ErrorCode::NoActiveLayer),
            (json!({"layer": "missing raster"}), rustgis_data::error::ErrorCode::LayerNotFound),
            (json!({"layer": points}), rustgis_data::error::ErrorCode::WrongLayerType),
        ] {
            let error = bridge.call("raster.info", &params).unwrap_err();
            assert_eq!(rustgis_data::error::ErrorCode::from_message(&error), Some(code), "{error}");
        }
        let _ = bridge.call("test.quietMap", &json!({}));
        assert!(bridge.s.declaration_broken.as_deref().is_some_and(|e| e.contains("test.quietMap")));
        rustgis_plugins::unload("eng-declared");
    }

    /// A layer read in place whose source's count changes (a source that opens after the layer is
    /// added, before any view is read) is a layer change, though the features held are the same.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_changed_source_count_is_a_layer_change() {
        use rustgis_data::source::{Batch, FeatureSource, Request, SourceInfo};
        struct Says(SourceInfo);
        impl FeatureSource for Says {
            fn info(&self) -> &SourceInfo {
                &self.0
            }
            fn read(&self, _: &Request) -> rustgis_data::Result<Batch> {
                Ok(Batch::default())
            }
        }
        let mut ds = rustgis_data::Dataset::new("pts", rustgis_data::GeometryType::Point, vec![]);
        ds.push(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(1.0, 2.0))), vec![]);
        let bytes = std::sync::Arc::new(rustgis_data::source::fgb::write(&ds).unwrap());
        let info = rustgis_data::source::open_shared("pts.fgb", bytes, None).unwrap().info().clone();
        let layer = |count| {
            let says = Says(SourceInfo { count, ..info.clone() });
            rustgis_map::source::SourceLayer::from_path("pts.fgb", None, Box::new(says))
        };
        let mut s = Session::new(crate::Project::default());
        let id = s.map_mut().add_streamed("pts".to_string(), layer(None));
        let view = view_of(&s);
        let unknown = seen(&mut s, &view);
        if let Some(l) = s.map_mut().layer_mut(id) {
            l.source = Some(layer(Some(300)));
        }
        let counted = seen(&mut s, &view);
        assert_ne!(unknown.layers, counted.layers, "the count came in, nothing loaded changed");
        if let Some(l) = s.map_mut().layer_mut(id) {
            l.source = Some(layer(Some(301)));
        }
        assert_ne!(counted.layers, seen(&mut s, &view).layers);
    }

    /// A command that only left a download for the front end changed nothing, and a later one
    /// doesn't hide an earlier edit: the plugin's command keeps its undo step.
    #[test]
    fn a_request_after_an_edit_keeps_the_edit() {
        let pkg = rustgis_plugins::Package::from_zip(&rustgis_plugins::testing::package("eng-bridge", &["edit", "network"])).unwrap();
        rustgis_plugins::load(pkg, "test").unwrap();
        let plugin = rustgis_plugins::get("eng-bridge").unwrap();
        let mut s = Session::new(crate::Project::default());
        s.leave_downloads = true;
        let fetches = fetch::Calls::for_plugin("eng-bridge");
        let mut bridge = Bridge::new(&mut s, plugin, fetches);
        bridge.call("layer.addUrl", &json!({"url": "https://x.org/a.geojson"})).unwrap();
        let steps = bridge.s.shared_steps;
        assert!(steps.requested && !steps.edited, "a request alone changes nothing");
        bridge.call("map.new", &json!({"name": "B"})).unwrap();
        bridge.call("layer.addUrl", &json!({"url": "https://x.org/b.geojson"})).unwrap();
        let steps = bridge.s.shared_steps;
        assert!(steps.requested && steps.edited, "the edit is still one");
        assert!(!bridge.s.request_only, "the bridge took the flag");
        assert_eq!(s.take_url_requests().len(), 2);
        rustgis_plugins::unload("eng-bridge");
    }

    /// A plugin can't choose a download's number: the app gives it, so one plugin can't land or
    /// share another command's wait (#1202).
    #[test]
    fn a_plugin_cant_choose_a_downloads_number() {
        let pkg = rustgis_plugins::Package::from_zip(&rustgis_plugins::testing::package("eng-number", &["edit", "network"])).unwrap();
        rustgis_plugins::load(pkg, "test").unwrap();
        let mut s = Session::new(crate::Project::default());
        s.run_leaving_downloads(
            "plugin:eng-number/f",
            &json!({
                "op":"layer.addUrl", "params":{"url":"https://x.org/a.geojson", "request":99}
            }),
        )
        .unwrap();
        let taken = s.take_url_requests();
        assert_eq!(taken.len(), 1);
        assert_ne!(taken[0].params()["request"], json!(99));
        rustgis_plugins::unload("eng-number");
    }

    /// A command run again answers one landed download as often as it asks for it in that run:
    /// the same address asked twice isn't downloaded again (#1202).
    #[test]
    fn a_rerun_answers_a_download_asked_twice() {
        let mut s = Session::new(crate::sample::world_project());
        let l7 = u64::from(s.map().layers[0].id);
        s.leave_downloads = true;
        let asked = json!({"url": "https://x.org/a.geojson"});
        s.rerun_landed = vec![(asked.clone(), Ok(json!({"layer": l7})), Default::default())];
        for _ in 0..2 {
            assert_eq!(s.run("layer.addUrl", &asked).unwrap(), json!({"layer": l7}));
        }
        assert!(s.take_url_requests().is_empty(), "nothing asked again");
        // Asked with spaces around the address (kept trimmed): the same answer.
        let padded = json!({"url": "  https://x.org/a.geojson "});
        assert_eq!(s.run("layer.addUrl", &padded).unwrap(), json!({"layer": l7}));
        assert!(s.take_url_requests().is_empty(), "nothing asked again");
        // A layer undone while the command waited: said, not named.
        s.rerun_landed = vec![(asked.clone(), Ok(json!({"layer": 4_000_000})), Default::default())];
        let e = s.run("layer.addUrl", &asked).unwrap_err();
        assert!(e.contains("removed or undone"), "{e}");
    }

    /// On the desktop window's thread a plugin command keeps the usual two minutes, and a command
    /// stopped there says its longer limit holds elsewhere; off it, the declared limit holds.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_long_timeout_is_capped_on_the_window_thread() {
        assert_eq!(window_capped(true, Some(600)), Some(600));
        assert_eq!(window_capped(true, Some(120)), None);
        assert_eq!(window_capped(true, Some(30)), None);
        assert_eq!(window_capped(true, None), None);
        assert_eq!(window_capped(false, Some(600)), None);
        let e = capped_error(&format!("Download: {}", rustgis_plugins::RAN_TOO_LONG), 600);
        assert!(e.contains("after 120 seconds") && e.contains("600 seconds holds on the command line"), "{e}");
    }
}
