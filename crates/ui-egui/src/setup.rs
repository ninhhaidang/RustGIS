//! Setups (#5462): a `.rgissetup` file that holds how RustGIS looks and starts, such as for a
//! class. One that is opened is laid over the preferences until the app closes: what it names is
//! read from it, and what is changed meanwhile of that stays in it, so the user's own preferences
//! are as they left them. It holds no path, password or connection, and runs nothing.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use egui::{Align2, Ui};
use rustgis_engine::extensions;
use rustgis_engine::map::{Basemap, Projection, Rgba};
use serde_json::{Map, Value, json};

use crate::ribbon::{self, groups};
use crate::{LeftPane, RightPane, RustGisApp, i18n, theme};

/// The extension of a setup file.
pub const EXT: &str = "rgissetup";
const FORMAT: &str = "rustgis-setup";
const VERSION: u64 = 1;
/// The longest name a setup shows.
const MAX_NAME: usize = 60;

/// The parts a setup can hold: (id for `ui.setup`'s `parts`, label, ticked at first in Save Setup).
/// The interface scale starts out unticked: how large someone needs the text is their own.
const PARTS: [(&str, &str, bool); 13] = [
    ("ribbon", "Ribbon tabs and groups", true),
    ("quickAccess", "Quick Access buttons", true),
    ("panes", "Open panes and the tab in front", true),
    ("basemap", "Basemap and paper color of new maps", true),
    ("projection", "Projection of new maps", true),
    ("extent", "Extent of new maps", true),
    ("start", "Start with the sample or a blank map", true),
    ("theme", "Theme", true),
    ("scale", "Interface scale", false),
    ("language", "Language", true),
    ("worldview", "Worldview", true),
    ("units", "Measurement units", true),
    ("extensions", "Extensions turned on or off", true),
];

/// The setups that come with RustGIS: their id, their name, and the tabs they show beside Settings
/// and Help.
const BUILT_IN: [(&str, &str, &[&str]); 2] =
    [("explore", "Explore a Map", &["Home", "View"]), ("make", "Make a Map", &["Home", "Style", "Labeling", "Publish"])];

/// The parts a user can keep as their own whatever setup is opened, and the preference that holds
/// those chosen.
const OWN_PARTS: [&str; 5] = ["theme", "scale", "language", "worldview", "units"];
const MINE: &str = "setup_mine";

/// The preferences that hold the ribbon's hidden tabs and groups, which Show Everything sets aside.
const RIBBON: [&str; 2] = ["hidden_tabs", "hidden_groups"];

/// The panes a setup can open: those that need no layer, document or service of their own.
const LEFT: [(&str, LeftPane); 3] = [("contents", LeftPane::Contents), ("catalog", LeftPane::Catalog), ("sources", LeftPane::Sources)];
const RIGHT: [(&str, RightPane); 11] = [
    ("geoprocessing", RightPane::Geoprocessing),
    ("symbology", RightPane::Symbology),
    ("history", RightPane::History),
    ("editing", RightPane::Editing),
    ("workflows", RightPane::Workflows),
    ("script", RightPane::Script),
    ("tasks", RightPane::Tasks),
    ("sql", RightPane::Sql),
    ("bookmarks", RightPane::Bookmarks),
    ("labeling", RightPane::Labeling),
    ("layerProperties", RightPane::LayerProperties),
];

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

type Overlay = Rc<RefCell<BTreeMap<String, String>>>;
type Load = Rc<dyn Fn(&str) -> Option<String>>;
type Save = Rc<dyn Fn(&str, &str)>;
type Panes = (Option<LeftPane>, Option<RightPane>, Vec<RightPane>);

/// The setup in use, if any, and Save Setup's window.
#[derive(Default)]
pub struct SetupState {
    active: Option<Active>,
    /// The preferences the setup names, read before the user's own.
    overlay: Overlay,
    /// The shell's own hooks, once the overlay is laid over them.
    own: Option<(Option<Load>, Option<Save>)>,
    /// The extensions the setup in use names: a switch of any other is saved as the user's own.
    extensions: Rc<RefCell<BTreeSet<String>>>,
    /// Save Setup's window, while it is open.
    saving: Option<Saving>,
    /// The parts no setup changes, as last chosen, where the preference couldn't be saved.
    mine: Option<String>,
}

struct Active {
    name: String,
    /// What the setup hides, set aside while Show Everything is on.
    everything: Option<[Option<String>; 2]>,
    /// The panes open before it, when it names some.
    panes: Option<Panes>,
    /// The language before it: a visit's own (the web app's `?lang=`) is saved nowhere.
    language: String,
}

struct Saving {
    name: String,
    parts: Vec<(&'static str, &'static str, bool)>,
    /// What its ribbon hides, at first what the ribbon hides now.
    hidden: ribbon::HiddenOnRibbon,
}

impl SetupState {
    pub fn name(&self) -> Option<&str> {
        self.active.as_ref().map(|a| a.name.as_str())
    }

    /// Reads of the preferences `own` with those the setup in use names, if one is, read before them.
    pub(crate) fn over(&self, own: impl Fn(&str) -> Option<String> + 'static) -> Box<dyn Fn(&str) -> Option<String>> {
        let over = self.overlay.clone();
        Box::new(move |key| {
            let named = over.borrow().get(key).cloned();
            named.or_else(|| own(key))
        })
    }

    fn everything(&self) -> bool {
        self.active.as_ref().is_some_and(|a| a.everything.is_some())
    }
}

/// What a setup file asks for, read against what this version has.
#[derive(Default)]
struct Read {
    /// The preferences it names, as they are saved.
    prefs: BTreeMap<String, String>,
    panes: Option<Panes>,
    tab: Option<String>,
    /// The extensions it turns on or off.
    extensions: BTreeSet<String>,
    /// What it names that isn't here, or that can't be used.
    skipped: Vec<String>,
    /// The parts it names that the user keeps as their own.
    mine: BTreeSet<&'static str>,
}

impl Read {
    fn skip(&mut self, what: &str) {
        self.skipped.push(theme::clip(what));
    }

    /// What was skipped, the first of it when it is long.
    fn names(&self) -> String {
        let shown = self.skipped.iter().take(12).cloned().collect::<Vec<_>>().join(", ");
        let more = if self.skipped.len() > 12 { ", …" } else { "" };
        format!("{shown}{more}")
    }

    fn set(&mut self, key: &str, value: impl Into<String>) {
        self.prefs.insert(key.into(), value.into());
    }
}

/// `ui.setup`: `{"open": path}` or `{"save": path, "name", "parts", "tabs", "groups"}` (`true` in
/// place of the path asks for the file; the ribbon it saves is the one in use, or the `tabs` and
/// `groups` to show, as the file has them), `{"builtIn": id}`, `{"everything": bool}`,
/// `{"keep": true}`, `{"leave": true}` or `{"mine": [part]}`, the parts no setup changes. With
/// none, it changes nothing. Returns the setup in use.
pub(crate) fn command(app: &mut RustGisApp, p: &Value) -> Result<Value, String> {
    const ACTIONS: [&str; 7] = ["open", "save", "builtIn", "everything", "keep", "leave", "mine"];
    let given: Vec<&str> = ACTIONS.into_iter().filter(|a| p.get(a).is_some_and(|v| !v.is_null())).collect();
    if given.len() > 1 {
        return Err(tl!("ui.setup takes one of open, save, builtIn, everything, keep, leave and mine").into());
    }
    if app.embedded && !given.is_empty() {
        return Err(tl!("An embedded RustGIS takes no setups").into());
    }
    if let Some(&action) = given.first() {
        let value = &p[action];
        match (action, value) {
            ("open", Value::Bool(true)) => return ask_open(app),
            ("open", Value::String(path)) if !path.trim().is_empty() => open_file(app, path.trim())?,
            ("save", Value::Bool(true)) if ["name", "parts", "tabs", "groups"].iter().all(|k| p.get(k).is_none_or(Value::is_null)) => {
                app.setup.saving = Some(Saving {
                    name: app.setup.name().unwrap_or_default().to_string(),
                    parts: parts(app),
                    hidden: (app.ui.hidden_tabs.clone(), app.ui.hidden_groups.clone()),
                });
            }
            ("save", Value::Bool(true)) => return save(app, p, None),
            ("save", Value::String(path)) if !path.trim().is_empty() => return save(app, p, Some(path.trim())),
            ("builtIn", id) => open_built_in(app, id)?,
            ("mine", list) => set_mine(app, list)?,
            ("everything", Value::Bool(on)) => show_everything(app, *on)?,
            ("keep", Value::Bool(true)) => keep(app)?,
            ("leave", Value::Bool(true)) => leave(app)?,
            ("open" | "save", _) => {
                return Err(i18n::fmt("{action} is a file's path, or true to choose it", &[("action", action)]));
            }
            _ => return Err(i18n::fmt("{action} must be true or false, and keep and leave take only true", &[("action", action)])),
        }
    }
    Ok(json!({"name": app.setup.name(), "everything": app.setup.everything(), "mine": mine(app)}))
}

/// Opens the setup of [`BUILT_IN`] named `id`, as its file would be: with every group of its tabs.
fn open_built_in(app: &mut RustGisApp, id: &Value) -> Result<(), String> {
    let (_, name, tabs) = BUILT_IN.iter().find(|(i, ..)| id.as_str() == Some(*i)).ok_or_else(|| {
        let ids = BUILT_IN.map(|(id, ..)| id).join(", ");
        i18n::fmt("builtIn is one of: {names}", &[("names", &ids)])
    })?;
    let setup = json!({"format": FORMAT, "version": VERSION, "name": tl!(*name), "interface": {"tabs": tabs, "groups": {}, "tab": "Home"}});
    open_text(app, tl!(*name), tl!(*name), &setup.to_string())
}

/// The parts no setup changes. Read as they are saved, so another window's choice counts too.
fn mine(app: &RustGisApp) -> Vec<&'static str> {
    let saved = saved_mine(app);
    OWN_PARTS.into_iter().filter(|part| saved.split(',').any(|s| s == *part)).collect()
}

/// What [`mine`] is read from: names between commas, those of a newer version too.
fn saved_mine(app: &RustGisApp) -> String {
    app.setup.mine.clone().or_else(|| app.services.load_pref.as_ref()?(MINE)).unwrap_or_default()
}

/// Sets the parts no setup changes. The setup in use stays as it is.
fn set_mine(app: &mut RustGisApp, list: &Value) -> Result<(), String> {
    let known = |v: &Value| OWN_PARTS.into_iter().find(|part| v.as_str() == Some(*part));
    let parts: Option<Vec<&str>> = list.as_array().and_then(|list| list.iter().map(known).collect());
    let parts = parts.ok_or_else(|| i18n::fmt("mine is a list of: {names}", &[("names", &OWN_PARTS.join(", "))]))?;
    // Each once, in one order, and after them those only a newer version knows, which stay.
    let was = saved_mine(app);
    let newer = was.split(',').filter(|part| !part.is_empty() && !OWN_PARTS.contains(part));
    let parts = OWN_PARTS.into_iter().filter(|part| parts.contains(part)).chain(newer).collect::<Vec<_>>().join(",");
    if let Some(save) = &app.services.save_pref {
        save(MINE, &parts);
    }
    // A browser may refuse to save it: the choice then lasts while the app is open.
    let saved = app.services.load_pref.as_ref().and_then(|load| load(MINE));
    app.setup.mine = (saved.as_ref() != Some(&parts)).then_some(parts);
    Ok(())
}

/// The name of `part`, as Save Setup has it.
fn part_label(part: &str) -> &'static str {
    PARTS.iter().find(|(id, ..)| *id == part).map_or("", |(_, label, _)| tl!(*label))
}

fn ask_open(app: &mut RustGisApp) -> Result<Value, String> {
    // The browser and phones give the file's bytes to the inbox, which knows it by its extension.
    if !app.services.path_picker
        && let Some(open) = &app.services.open_async
    {
        open("setup");
        return Ok(Value::Null);
    }
    app.ask_open_file(None, &[EXT], Some(tl!("RustGIS setup")), |app, picked| {
        if let Some(path) = picked {
            open_file(app, &path)?;
        }
        Ok(Value::Null)
    })
}

/// Whether a file of this name is a setup.
pub fn is_setup(name: &str) -> bool {
    std::path::Path::new(name.trim()).extension().is_some_and(|e| e.eq_ignore_ascii_case(EXT))
}

pub(crate) fn open_file(app: &mut RustGisApp, path: &str) -> Result<(), String> {
    let path = std::path::Path::new(path);
    let text = theme::read_text(path).map_err(|e| cant_open(&path.display().to_string(), &too_large(e)))?;
    let file = path.display().to_string();
    open_text(app, &file, &stem(&file), &text)
}

/// Why the setup `file` of `size` bytes isn't read, when it is too large: the browser asks before
/// it takes the file's contents into memory.
pub fn file_too_large(file: &str, size: f64) -> Option<String> {
    (is_setup(file) && size > theme::MAX_THEME_BYTES as f64).then(|| cant_open(file, tl!("it is too large to be a setup")))
}

/// The most bytes a setup may have: what is asked of a web address.
pub const MAX_BYTES: usize = theme::MAX_THEME_BYTES as usize;

/// Opens the setup at the web address `url` (the web app's `?setup=`), given what the address
/// answered.
pub(crate) fn open_link(app: &mut RustGisApp, url: &str, fetched: Result<Vec<u8>, String>) -> Result<(), String> {
    // Without the query: a signed address holds its key there.
    let shown = rustgis_engine::sources::address_in_message(url);
    let bytes = fetched.map_err(|e| {
        // The reason can hold the address, key and all. Its code, if any, stays first.
        let said = rustgis_engine::sources::message_with_address(url, &e);
        let said = rustgis_engine::data::error::Fail::from_legacy(said);
        let reason = said.body().strip_prefix(&shown).and_then(|r| r.strip_prefix(": ")).unwrap_or(said.body());
        let text = cant_open(&shown, reason);
        match said.code() {
            Some(code) => code.message(text),
            None => text,
        }
    })?;
    if bytes.len() > MAX_BYTES {
        return Err(cant_open(&shown, tl!("it is too large to be a setup")));
    }
    let text = std::str::from_utf8(&bytes).map_err(|e| cant_open(&shown, &e.to_string()))?;
    open_text(app, &shown, &link_stem(url), text)
}

/// Opens a setup the browser or a phone gave as bytes.
pub(crate) fn open_bytes(app: &mut RustGisApp, file: &str, bytes: &[u8]) -> Result<(), String> {
    if let Some(why) = file_too_large(file, bytes.len() as f64) {
        return Err(why);
    }
    let text = std::str::from_utf8(bytes).map_err(|e| cant_open(file, &e.to_string()))?;
    open_text(app, file, &stem(file), text)
}

fn cant_open(file: &str, reason: &str) -> String {
    i18n::fmt("The setup {file} can't be opened, so nothing changed: {reason}", &[("file", file), ("reason", reason)])
}

/// The setup in `text`, or why this version can't read it: a newer version's is refused whole.
fn parse(text: &str) -> Result<Value, String> {
    let setup = serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?;
    if setup.get("format").and_then(Value::as_str) != Some(FORMAT) {
        return Err(tl!("it isn't a RustGIS setup").into());
    }
    match setup.get("version").and_then(Value::as_u64) {
        Some(version) if version > VERSION => Err(tl!("it was made by a newer RustGIS, so update this one to use it").into()),
        Some(_) => Ok(setup),
        None => Err(tl!("it isn't a RustGIS setup").into()),
    }
}

/// The name a setup file gives a setup that has none of its own.
fn stem(file: &str) -> String {
    std::path::Path::new(file).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

/// The same for one at the web address `url`: empty when it names no setup file, as its last part
/// is then a folder or the host.
fn link_stem(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or_default();
    // Its spaces and accents are escaped.
    if is_setup(path) { rustgis_engine::data::address::percent_decode(&stem(path)) } else { String::new() }
}

/// Applies the setup in `text` until the app closes, in place of one already in use. `stem` names
/// it when the setup has no name of its own.
fn open_text(app: &mut RustGisApp, file: &str, stem: &str, text: &str) -> Result<(), String> {
    if app.embedded {
        return Err(tl!("An embedded RustGIS takes no setups").into());
    }
    // Checked whole before anything changes, the setup in use included.
    let setup = parse(text).map_err(|reason| cant_open(file, &reason))?;
    let name = setup.get("name").and_then(Value::as_str).map(clean_name).filter(|n| !n.is_empty());
    let name = name.or_else(|| Some(clean_name(stem)).filter(|n| !n.is_empty())).unwrap_or_else(|| tl!("Setup").to_string());
    // What the setup before it changed goes first: this one's gaps are the user's own.
    if app.setup.active.is_some() {
        leave(app)?;
    }
    // An extension just turned on or off is the user's: written before the setup's are read.
    crate::extensionsui::persist(app);
    let language = app.ui.language.clone();
    // The panes before the extensions: one that goes off closes its own.
    let panes = (app.ui.left, app.ui.right, app.ui.right_open.clone());
    lay_over(app);
    let mut read = Read::default();
    // The extensions first: they bring tabs the setup may name.
    read_settings(app, &mut read, &setup, &mine(app));
    if let Some(on) = read.prefs.get(crate::extensionsui::SETTING) {
        *app.setup.extensions.borrow_mut() = std::mem::take(&mut read.extensions);
        app.setup.overlay.borrow_mut().insert(crate::extensionsui::SETTING.into(), on.clone());
        let assistant = extensions::ASSISTANT.id;
        app.extensions.off_by_setup =
            app.session.extensions().is_on(assistant) && setup["settings"]["extensions"][assistant] == Value::Bool(false);
        crate::extensionsui::reload(app);
    }
    read_map(&mut read, &setup);
    read_interface(app, &mut read, &setup);
    read_rest(&mut read, &setup);

    let keys: Vec<String> = read.prefs.keys().cloned().collect();
    app.setup.overlay.borrow_mut().extend(std::mem::take(&mut read.prefs));
    // Put back as the setup is left, when it changes them: by naming panes, or an extension with one.
    let closed = panes != (app.ui.left, app.ui.right, app.ui.right_open.clone());
    let named = read.panes.take();
    let before = (closed || named.is_some()).then_some(panes);
    if let Some(named) = named {
        set_panes(app, named);
    }
    app.setup.active = Some(Active { name: name.clone(), everything: None, panes: before, language });
    app.reload_prefs(&keys);
    app.set_new_map_look();
    if let Some(tab) = read.tab.take() {
        app.ui.tab = tab;
    }
    front_tab(app);

    app.session.notify(
        i18n::fmt("The setup {name} is in use until RustGIS closes: your own settings are kept as they were.", &[("name", &name)]),
        false,
    );
    if !read.skipped.is_empty() {
        let names = read.names();
        let count = read.skipped.len().to_string();
        let text = i18n::fmt(
            "Of the setup {name}, skipped ({count}), as not here or not usable: {names}",
            &[("name", &name), ("count", &count), ("names", &names)],
        );
        app.session.notify(text, false);
    }
    if !read.mine.is_empty() {
        let names = read.mine.iter().map(|part| part_label(part)).collect::<Vec<_>>().join(", ");
        app.session.notify(i18n::fmt("Kept as yours, and not as in the setup: {names}", &[("names", &names)]), false);
    }
    Ok(())
}

/// Skips the sections this version doesn't have, and a name that isn't text (the file's is used).
fn read_rest(read: &mut Read, setup: &Value) {
    for key in setup.as_object().into_iter().flat_map(Map::keys) {
        if !["format", "version", "name", "interface", "map", "settings"].contains(&key.as_str()) {
            read.skip(key);
        }
    }
    if let Some(name) = setup.get("name").filter(|n| !n.is_string()) {
        read.skip(&named("name", name));
    }
}

/// A setup's name on one line, without what a tab row can't draw.
fn clean_name(name: &str) -> String {
    name.chars().filter(|c| !c.is_control()).collect::<String>().trim().chars().take(MAX_NAME).collect()
}

/// Lays the setup's preferences over the shell's hooks, once: what a setup names is read from it
/// and, while it is in use, saved in it.
fn lay_over(app: &mut RustGisApp) {
    if app.setup.own.is_some() {
        return;
    }
    let load: Option<Load> = app.services.load_pref.take().map(Rc::from);
    let save: Option<Save> = app.services.save_pref.take().map(Rc::from);
    let own = load.clone();
    app.services.load_pref = Some(app.setup.over(move |key| own.as_ref().and_then(|load| load(key))));
    let (over, own, own_load, extensions) = (app.setup.overlay.clone(), save.clone(), load.clone(), app.setup.extensions.clone());
    app.services.save_pref = Some(Box::new(move |key, value| {
        if let Some(named) = over.borrow_mut().get_mut(key) {
            // One setting holds every extension's switch: those the setup doesn't name are the user's.
            if key == crate::extensionsui::SETTING
                && let Some(save) = &own
                && let Some(text) = own_switches(own_load.as_ref().and_then(|load| load(key)), named, value, &extensions.borrow())
            {
                save(key, &text);
            }
            *named = value.to_string();
            return;
        }
        if let Some(save) = &own {
            save(key, value);
        }
    }));
    app.setup.own = Some((load, save));
}

/// The user's own `extensions` setting with the switches changed from `was` to `now`, but for those
/// of the setup, `setup_ids`; `None` when none of them changed, or when the user's can't be read.
fn own_switches(own: Option<String>, was: &str, now: &str, setup_ids: &BTreeSet<String>) -> Option<String> {
    let read = |text: &str| serde_json::from_str::<Map<String, Value>>(text).unwrap_or_default();
    let was = read(was);
    let mut state = extensions::State::from_setting(own.as_deref()).0;
    let mut changed = false;
    for (id, on) in read(now) {
        if let Some(switch) = on.as_bool().filter(|_| !setup_ids.contains(&id) && was.get(&id) != Some(&on)) {
            changed |= state.set(&id, switch).is_ok();
        }
    }
    state.to_setting().filter(|_| changed)
}

/// The user's own saved value of `key`, whatever the setup in use says.
fn own_pref(app: &RustGisApp, key: &str) -> Option<String> {
    app.setup.own.as_ref().and_then(|(load, _)| load.as_ref()).and_then(|load| load(key))
}

/// Reads the settings of `setup`, except the parts that are `mine`: those are only noted in
/// `read.mine`.
fn read_settings(app: &RustGisApp, read: &mut Read, setup: &Value, mine: &[&'static str]) {
    let Some(settings) = part(read, setup, "settings") else { return };
    for (key, value) in settings {
        let named_part = if key == "worldviewDetail" { "worldview" } else { key };
        if let Some(part) = mine.iter().find(|part| **part == named_part) {
            read.mine.insert(part);
            continue;
        }
        let text = value.as_str().map(str::trim);
        let used = match key.as_str() {
            "theme" => match text {
                Some("auto") => {
                    read.set("theme", "");
                    read.set("dark", "auto");
                    read.set("dark_fallback", if app.ui.dark { "true" } else { "false" });
                    true
                }
                Some(name) => match app.themes.iter().find(|t| t.name == name) {
                    Some(t) => {
                        read.set("theme", &*t.name);
                        read.set("dark", if t.dark { "true" } else { "false" });
                        read.set("dark_fallback", if t.dark { "true" } else { "false" });
                        true
                    }
                    None => false,
                },
                None => false,
            },
            "scale" => value.as_f64().filter(|f| theme::clamp_scale(*f as f32) == *f as f32).is_some_and(|f| {
                read.set("ui_scale", theme::clamp_scale(f as f32).to_string());
                true
            }),
            "language" => text.filter(|c| *c == i18n::AUTO || i18n::Lang::from_code(c).is_some()).is_some_and(|c| {
                read.set("language", c.to_ascii_lowercase());
                true
            }),
            "worldview" => {
                let code = text.and_then(|c| {
                    if c == i18n::AUTO { Some(c) } else { rustgis_engine::sample::Worldview::from_code(c).map(|w| w.code()) }
                });
                code.is_some_and(|c| {
                    read.set("worldview", c);
                    true
                })
            }
            "worldviewDetail" => text.and_then(rustgis_engine::sample::Detail::from_code).is_some_and(|d| {
                read.set("worldview_detail", d.code());
                true
            }),
            "units" => text.filter(|u| ["metric", "imperial"].contains(u)).is_some_and(|u| {
                read.set("measurement_units", u);
                true
            }),
            "extensions" => match value.as_object() {
                Some(chosen) => {
                    // Over the user's own choices, so an extension the setup doesn't name stays as it is.
                    let own = own_pref(app, crate::extensionsui::SETTING);
                    let mut all = own.and_then(|t| serde_json::from_str::<Map<String, Value>>(&t).ok()).unwrap_or_default();
                    for (id, on) in chosen {
                        if extensions::get(id).is_some() && on.is_boolean() {
                            all.insert(id.clone(), on.clone());
                            read.extensions.insert(id.clone());
                        } else {
                            read.skip(id);
                        }
                    }
                    read.set(crate::extensionsui::SETTING, Value::Object(all).to_string());
                    true
                }
                None => false,
            },
            _ => false,
        };
        if !used {
            read.skip(&named(key, value));
        }
    }
}

fn read_map(read: &mut Read, setup: &Value) {
    let Some(map) = part(read, setup, "map") else { return };
    let basemap = map.get("basemap").and_then(Value::as_str).map(str::trim);
    let chosen = basemap.and_then(rustgis_engine::cmd::navigate::basemap_named);
    for (key, value) in map {
        let used = match key.as_str() {
            "basemap" if basemap == Some("theme") => {
                read.set("start_basemap", "");
                true
            }
            "basemap" => chosen.is_some_and(|b| {
                let paper = map.get("color").and_then(Value::as_str).and_then(Rgba::from_opaque_hex).filter(|_| b == Basemap::Blank);
                read.set("start_basemap", crate::start_basemap_pref(Some((b, paper))));
                true
            }),
            // Read with the basemap; only the blank one has a paper.
            "color" => chosen == Some(Basemap::Blank) && value.as_str().and_then(Rgba::from_opaque_hex).is_some(),
            "projection" => value.as_str().and_then(|c| Projection::from_code(c).ok()).is_some_and(|p| {
                read.set("start_projection", if p == Projection::WebMercator { String::new() } else { p.code() });
                true
            }),
            "extent" if value.is_null() => {
                read.set("start_extent", "");
                true
            }
            "extent" => rustgis_engine::cmd::navigate::lonlat_extent(Some(value)).is_some_and(|e| {
                let text = [e.min_x, e.min_y, e.max_x, e.max_y].map(|x| format!("{x:.6}")).join(",");
                // One too small for how it is saved has no size left.
                let kept = crate::parse_extent(&text).is_some();
                if kept {
                    read.set("start_extent", text);
                }
                kept
            }),
            "start" => value.as_str().filter(|s| ["sample", "blank"].contains(s)).is_some_and(|s| {
                let with = if s == "blank" { crate::StartWith::Blank } else { crate::StartWith::Sample };
                read.set("start_project", with.pref());
                true
            }),
            _ => false,
        };
        if !used {
            read.skip(&named(key, value));
        }
    }
}

fn read_interface(app: &RustGisApp, read: &mut Read, setup: &Value) {
    let Some(interface) = part(read, setup, "interface") else { return };
    let tabs: Vec<String> =
        ribbon::all_tabs(app).into_iter().map(|(id, _)| id).filter(|id| !ribbon::FIXED_TABS.contains(&id.as_str())).collect();
    for (key, value) in interface {
        let used = match (key.as_str(), value) {
            ("tabs", Value::Array(shown)) => {
                let shown = names(read, shown, |n| ribbon::FIXED_TABS.contains(&n) || tabs.iter().any(|t| t == n));
                // A plugin's tab is never in a saved setup: one the file doesn't list stays as the user has it.
                let left_shown = |t: &String| t.starts_with("plugin:") && !app.ui.hidden_tabs.contains(t);
                let mut hidden: Vec<&str> = tabs.iter().filter(|t| !shown.contains(t) && !left_shown(t)).map(String::as_str).collect();
                // So does one that isn't here now (its extension is off, or a newer version wrote it).
                hidden.extend(app.ui.hidden_tabs.iter().filter(|t| !tabs.contains(*t)).map(String::as_str));
                read.set("hidden_tabs", hidden.join(","));
                true
            }
            ("groups", Value::Object(by_tab)) => {
                // The groups of plugins, and those that aren't here now, stay as the user has them, as
                // their tabs do.
                let plugin = |tab: &str, group: &str| tab.starts_with("plugin:") || group.starts_with("plugin:");
                let mut hidden: Vec<(String, String)> = app
                    .ui
                    .hidden_groups
                    .iter()
                    .filter(|(t, g)| plugin(t, g) || !groups::of_tab(app, t).iter().any(|(id, _)| id == g))
                    .cloned()
                    .collect();
                for (tab, shown) in by_tab {
                    let all: Vec<String> = groups::of_tab(app, tab).into_iter().map(|(id, _)| id).collect();
                    let Some(list) = shown.as_array().filter(|_| !all.is_empty()) else {
                        read.skip(tab);
                        continue;
                    };
                    let shown = names(read, list, |n| all.iter().any(|g| g == n));
                    // None of the groups it shows is here: the tab is left whole, not empty.
                    if shown.is_empty() && !list.is_empty() {
                        continue;
                    }
                    hidden.retain(|(t, g)| t != tab || !shown.contains(g));
                    hidden.extend(all.into_iter().filter(|g| !shown.contains(g) && !plugin(tab, g)).map(|g| (tab.clone(), g)));
                }
                read.set("hidden_groups", json!(hidden).to_string());
                true
            }
            ("quickAccess", Value::Array(ids)) => {
                let known = |id: &str| app.session.registry.get(id).is_some() || crate::uicmds::ui_command(id).is_some();
                let mut ids = names(read, ids, known);
                // The buttons of the user's plugins, which a saved setup leaves out, stay, and so do those
                // of a newer version.
                let kept = |id: &&String| (id.contains(':') || !known(id)) && !ids.contains(id);
                let kept: Vec<String> = app.ui.quick_access.iter().filter(kept).cloned().collect();
                ids.extend(kept);
                read.set("quick_access", ids.join(","));
                true
            }
            ("panes", Value::Object(panes)) => {
                let find_right = |n: &str| RIGHT.iter().find(|(id, _)| *id == n).map(|(_, p)| *p);
                let find_left = |n: &str| LEFT.iter().find(|(id, _)| *id == n).map(|(_, p)| *p);
                // A side it doesn't name, or can't be used, stays as it is; null closes it.
                let (mut left, mut right, mut open) = (app.ui.left, app.ui.right, app.ui.right_open.clone());
                for (key, value) in panes {
                    let pane = value.as_str();
                    let used = match (key.as_str(), value) {
                        ("left", Value::Null) => {
                            left = None;
                            true
                        }
                        ("right", Value::Null) => {
                            right = None;
                            true
                        }
                        ("left", _) => pane.and_then(find_left).is_some_and(|p| {
                            left = Some(p);
                            true
                        }),
                        ("right", _) => pane.and_then(find_right).is_some_and(|p| {
                            right = Some(p);
                            true
                        }),
                        ("open", Value::Array(list)) => {
                            let known: Vec<RightPane> =
                                names(read, list, |n| find_right(n).is_some()).iter().filter_map(|n| find_right(n)).collect();
                            if !known.is_empty() || list.is_empty() {
                                open = known;
                            }
                            true
                        }
                        _ => false,
                    };
                    if !used {
                        read.skip(&named(key, value));
                    }
                }
                read.panes = Some((left, right, open));
                true
            }
            ("tab", Value::String(tab)) if ribbon::tab_exists(app, tab) => {
                read.tab = Some(tab.clone());
                true
            }
            _ => false,
        };
        if !used {
            read.skip(&named(key, value));
        }
    }
}

/// Section `key` of a setup; one that isn't a section is skipped, and said.
fn part<'a>(read: &mut Read, setup: &'a Value, key: &str) -> Option<&'a Map<String, Value>> {
    let value = setup.get(key)?;
    if value.as_object().is_none() {
        read.skip(key);
    }
    value.as_object()
}

/// The names in `list` that are `known`, each once; the others are skipped, and said.
fn names(read: &mut Read, list: &[Value], known: impl Fn(&str) -> bool) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for value in list {
        match value.as_str() {
            Some(name) if known(name) => {
                if !out.iter().any(|n| n == name) {
                    out.push(name.to_string());
                }
            }
            Some(name) => read.skip(name),
            None => read.skip(&value.to_string()),
        }
    }
    out
}

/// A setting that was skipped, with its value when that is a word.
fn named(key: &str, value: &Value) -> String {
    value.as_str().map_or_else(|| key.to_string(), |v| format!("{key} {v}"))
}

fn set_panes(app: &mut RustGisApp, (left, right, open): Panes) {
    app.ui.left = left;
    app.ui.right = None;
    // A pane in its window keeps it: no tab for it too.
    app.ui.right_open = open.into_iter().filter(|p| !app.ui.pane_out(*p)).collect();
    if let Some(pane) = right {
        app.ui.open_right(pane);
    }
}

/// Leaves a tab that is hidden now for the first one that shows.
fn front_tab(app: &mut RustGisApp) {
    if app.ui.hidden_tabs.contains(&app.ui.tab) {
        let shown = ribbon::all_tabs(app).into_iter().map(|(id, _)| id).find(|id| !app.ui.hidden_tabs.contains(id));
        app.ui.tab = shown.unwrap_or_else(|| "Settings".into());
    }
}

fn none_in_use() -> String {
    tl!("No setup is in use").to_string()
}

/// Shows every tab and group, or goes back to those of the setup.
fn show_everything(app: &mut RustGisApp, on: bool) -> Result<(), String> {
    let active = app.setup.active.as_mut().ok_or_else(none_in_use)?;
    if on == active.everything.is_some() {
        return Ok(());
    }
    let mut overlay = app.setup.overlay.borrow_mut();
    if on {
        active.everything = Some(RIBBON.map(|key| overlay.insert(key.into(), if key == "hidden_groups" { "[]" } else { "" }.into())));
    } else if let Some(kept) = active.everything.take() {
        for (key, value) in RIBBON.into_iter().zip(kept) {
            match value {
                Some(value) => overlay.insert(key.into(), value),
                None => overlay.remove(key),
            };
        }
    }
    drop(overlay);
    app.reload_prefs(&RIBBON.map(String::from));
    front_tab(app);
    Ok(())
}

/// Saves what the setup names as the user's own settings; it is no longer a setup in use.
fn keep(app: &mut RustGisApp) -> Result<(), String> {
    if app.setup.active.is_none() {
        return Err(none_in_use());
    }
    let Some(save) = app.setup.own.as_ref().and_then(|(_, save)| save.clone()) else {
        return Err(tl!("Settings aren't kept here, so the setup can't be made your default").into());
    };
    show_everything(app, false)?;
    // A saved list that couldn't be read is never written over, here as elsewhere.
    let groups_unreadable = own_pref(app, "hidden_groups").is_some_and(|t| serde_json::from_str::<Vec<(String, String)>>(&t).is_err());
    let extensions_unreadable =
        extensions::State::from_setting(own_pref(app, crate::extensionsui::SETTING).as_deref()).0.to_setting().is_none();
    let name = app.setup.active.take().map(|a| a.name).unwrap_or_default();
    let mut left_out = false;
    // Off is the user's own choice now, unless it couldn't be saved over their setting.
    app.extensions.off_by_setup &= extensions_unreadable;
    let hidden_before = own_pref(app, "hidden_tabs").unwrap_or_default();
    for (key, mut value) in std::mem::take(&mut *app.setup.overlay.borrow_mut()) {
        if key == "hidden_tabs" {
            // The tabs of a newer version, which this one doesn't list, stay hidden there.
            let mut tabs: Vec<&str> = value.split(',').filter(|t| !t.is_empty()).collect();
            for tab in hidden_before.split(',').map(str::trim).filter(|t| !t.is_empty() && ribbon::unknown_tab(t)) {
                if !tabs.contains(&tab) {
                    tabs.push(tab);
                }
            }
            value = tabs.join(",");
        }
        if (key == "hidden_groups" && groups_unreadable) || (key == crate::extensionsui::SETTING && extensions_unreadable) {
            left_out = true;
            continue;
        }
        save(&key, &value);
    }
    app.ui.hidden_groups_unreadable = groups_unreadable;
    if groups_unreadable {
        app.ui.hidden_groups_unsaved = app.ui.hidden_groups.clone();
    }
    app.extensions.unreadable = extensions_unreadable;
    app.set_new_map_look();
    app.session.notify(i18n::fmt("The settings of the setup {name} are your own now.", &[("name", &name)]), false);
    if left_out {
        app.session.notify(
            tl!("Your saved hidden groups or extensions can't be read, so they are left as they are: those of the setup last until the app closes.").to_string(),
            false,
        );
    }
    Ok(())
}

/// Goes back to the user's own settings.
fn leave(app: &mut RustGisApp) -> Result<(), String> {
    // An extension just turned on or off that the setup doesn't name is the user's: written before
    // theirs are read again.
    crate::extensionsui::persist(app);
    let active = app.setup.active.take().ok_or_else(none_in_use)?;
    // Off after this, it is by the user's own setting.
    app.extensions.off_by_setup = false;
    let keys: Vec<String> = std::mem::take(&mut *app.setup.overlay.borrow_mut()).into_keys().collect();
    app.reload_prefs(&keys);
    if keys.iter().any(|k| k == "language") && app.ui.language != active.language {
        app.ui.language = active.language;
        app.language_changed();
    }
    app.set_new_map_look();
    if let Some(panes) = active.panes {
        set_panes(app, panes);
    }
    front_tab(app);
    Ok(())
}

/// The parts Save Setup offers: all but the start when it is a project on this computer.
fn parts(app: &RustGisApp) -> Vec<(&'static str, &'static str, bool)> {
    PARTS.into_iter().filter(|(id, ..)| *id != "start" || !app.ui.start_with.opens_a_file()).collect()
}

/// Whether a setup can be saved at `path`: nothing is there, an empty file (as some file dialogs
/// leave) or a setup of which this version uses everything. Else why not.
fn replaceable(app: &mut RustGisApp, path: &std::path::Path) -> Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.to_string()),
        Ok(_) => {}
    }
    let text = theme::read_text(path).map_err(too_large)?;
    if text.is_empty() {
        return Ok(());
    }
    let mut read = Read::default();
    let setup = parse(&text)?;
    // Read with every extension on: the tab and groups of one that is off are ones this version knows.
    let was = app.session.replace_extensions(extensions::State::default());
    // All of it counts, also what the user keeps as their own.
    read_settings(app, &mut read, &setup, &[]);
    read_map(&mut read, &setup);
    read_interface(app, &mut read, &setup);
    app.session.replace_extensions(was);
    read_rest(&mut read, &setup);
    if read.skipped.is_empty() {
        return Ok(());
    }
    Err(i18n::fmt("it holds what this RustGIS can't use, which would be lost ({names})", &[("names", &read.names())]))
}

fn too_large(e: theme::Over) -> String {
    match e {
        theme::Over::TooBig => tl!("it is too large to be a setup").to_string(),
        theme::Over::Reason(reason) => reason,
    }
}

/// `ui.setup {"save": …}`: writes what is set now to `path`, or to the file chosen.
fn save(app: &mut RustGisApp, p: &Value, path: Option<&str>) -> Result<Value, String> {
    let name = match p.get("name") {
        None | Some(Value::Null) => String::new(),
        Some(name) => clean_name(name.as_str().ok_or_else(|| tl!("name must be text").to_string())?),
    };
    let known: Vec<&str> = PARTS.iter().map(|(id, ..)| *id).collect();
    let chosen: Vec<&str> = match p.get("parts") {
        None | Some(Value::Null) => parts(app).into_iter().filter(|(.., on)| *on).map(|(id, ..)| id).collect(),
        Some(Value::Array(list)) => list
            .iter()
            .map(|v| known.iter().copied().find(|id| v.as_str() == Some(*id)))
            .collect::<Option<_>>()
            .ok_or_else(|| i18n::fmt("parts is a list of: {names}", &[("names", &known.join(", "))]))?,
        Some(_) => return Err(i18n::fmt("parts is a list of: {names}", &[("names", &known.join(", "))])),
    };
    let hidden = match asked_ribbon(app, p)? {
        Some(_) if !chosen.contains(&"ribbon") => return Err(tl!("tabs and groups need the ribbon part").into()),
        Some(hidden) => hidden,
        None => (app.ui.hidden_tabs.clone(), app.ui.hidden_groups.clone()),
    };
    let stem = path.and_then(|p| std::path::Path::new(p).file_stem()).map(|s| clean_name(&s.to_string_lossy()));
    let name = Some(name).filter(|n| !n.is_empty()).or(stem).unwrap_or_else(|| tl!("Setup").to_string());
    let text = format!("{:#}\n", to_file(app, &name, &chosen, &hidden));
    let write = |app: &mut RustGisApp, path: &str, text: &str| {
        // A file there is written over only when it is a setup this version reads whole: what a newer
        // one wrote would be lost.
        if let Err(reason) = replaceable(app, std::path::Path::new(path)) {
            return Err(i18n::fmt(
                "{name} isn't written over, so save under another name: {reason}",
                &[("name", path), ("reason", &reason)],
            ));
        }
        rustgis_engine::data::io::write_atomic(std::path::Path::new(path), text.as_bytes()).map_err(|e| e.to_string())?;
        app.session.notify(i18n::fmt("Saved {name}", &[("name", path)]), false);
        Ok(json!({"path": path}))
    };
    if let Some(path) = path {
        return write(app, path, &text);
    }
    let stem: String = name.chars().map(|c| if c.is_alphanumeric() || " -_.".contains(c) { c } else { '_' }).collect();
    let stem = stem.trim_matches([' ', '.']);
    let file = format!("{}.{EXT}", if stem.is_empty() { "Setup" } else { stem });
    if app.services.download.is_some() {
        let mark = app.session.notice_mark();
        if app.download_bytes(&file, text.into_bytes()) {
            return Ok(Value::Null);
        }
        // The notice's own words, so it isn't said twice.
        let said = app.session.notices_since(mark).iter().rev().find(|n| n.error).map(|n| n.text.to_string());
        return Err(said.unwrap_or_else(|| tl!("The setup wasn't saved").into()));
    }
    app.ask_save(&file, &[EXT], tl!("RustGIS setup"), move |app, picked| picked.map_or(Ok(Value::Null), |path| write(app, &path, &text)))
}

/// What the ribbon to save hides, when the command names the `tabs` and `groups` it shows (as a
/// setup file does). They stand in for the user's own ribbon: with only one of them, the other hides
/// nothing. A name that isn't here is refused: it would be lost from the file.
fn asked_ribbon(app: &RustGisApp, p: &Value) -> Result<Option<ribbon::HiddenOnRibbon>, String> {
    let given = ["tabs", "groups"].into_iter().filter_map(|k| p.get(k).filter(|v| !v.is_null()).map(|v| (k.to_string(), v.clone())));
    let interface: Map<String, Value> = given.collect();
    if interface.is_empty() {
        return Ok(None);
    }
    let lists = |v: &Value| v.as_object().is_some_and(|by_tab| by_tab.values().all(Value::is_array));
    if interface.iter().any(|(key, v)| if key == "tabs" { !v.is_array() } else { !lists(v) }) {
        return Err(tl!("tabs is a list of tabs, and groups has a list of groups for each tab").into());
    }
    let mut read = Read::default();
    // What is a plugin's is known here, but no setup holds it.
    let by_tab = interface.get("groups").and_then(Value::as_object);
    let in_groups = by_tab
        .into_iter()
        .flatten()
        .flat_map(|(tab, list)| list.as_array().into_iter().flatten().filter_map(Value::as_str).chain([tab.as_str()]));
    let in_tabs = interface.get("tabs").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str);
    in_tabs.chain(in_groups).filter(|name| name.starts_with("plugin:")).for_each(|name| read.skip(name));
    read_interface(app, &mut read, &json!({"interface": interface}));
    if !read.skipped.is_empty() {
        return Err(i18n::fmt("No such tab or group: {names}", &[("names", &read.names())]));
    }
    let tabs = read.prefs.get("hidden_tabs").map(|t| t.split(',').filter(|t| !t.is_empty()).map(String::from).collect());
    let groups = read.prefs.get("hidden_groups").and_then(|t| serde_json::from_str(t).ok());
    Ok(Some((tabs.unwrap_or_default(), groups.unwrap_or_default())))
}

/// The tabs and groups that show with those `hidden`, as a setup file has them: a tab is among the
/// groups only when it hides one. Nothing of plugins.
fn shown_on_ribbon(app: &RustGisApp, (hidden_tabs, hidden_groups): &ribbon::HiddenOnRibbon) -> (Vec<String>, Map<String, Value>) {
    let tabs = own_tabs(app).into_iter().map(|(id, _)| id);
    let mut by_tab = Map::new();
    for tab in tabs.clone() {
        let hidden = |g: &str| hidden_groups.iter().any(|(t, h)| *t == tab && h == g);
        let all: Vec<(String, String)> = own_groups(app, &tab);
        if all.iter().any(|(id, _)| hidden(id)) {
            by_tab.insert(tab.clone(), all.into_iter().map(|(id, _)| id).filter(|id| !hidden(id)).collect());
        }
    }
    (tabs.filter(|t| !hidden_tabs.contains(t)).collect(), by_tab)
}

/// The tabs a setup can hide, as (id, caption): not those that always show, nor plugins'.
fn own_tabs(app: &RustGisApp) -> Vec<(String, String)> {
    let mut tabs = ribbon::all_tabs(app);
    tabs.retain(|(id, _)| !ribbon::FIXED_TABS.contains(&id.as_str()) && !id.starts_with("plugin:"));
    tabs
}

/// The groups of `tab` a setup can hide, as (id, caption): none of plugins'.
fn own_groups(app: &RustGisApp, tab: &str) -> Vec<(String, String)> {
    groups::of_tab(app, tab).into_iter().filter(|(id, _)| !id.starts_with("plugin:")).collect()
}

/// The setup file of what is set now, with the `chosen` parts and a ribbon without what is
/// `hidden`. Every value is one of RustGIS's own names, a number or the name of the theme, so no
/// path, password or connection can be in it; what is a plugin's is left out.
fn to_file(app: &RustGisApp, name: &str, chosen: &[&str], hidden: &ribbon::HiddenOnRibbon) -> Value {
    let has = |id: &str| chosen.contains(&id);
    let ui = &app.ui;
    let (mut interface, mut map, mut settings) = (Map::new(), Map::new(), Map::new());
    if has("ribbon") {
        let (tabs, by_tab) = shown_on_ribbon(app, hidden);
        interface.insert("tabs".into(), json!(tabs));
        interface.insert("groups".into(), Value::Object(by_tab));
    }
    if has("quickAccess") {
        interface.insert("quickAccess".into(), ui.quick_access.iter().filter(|id| !id.contains(':')).cloned().collect());
    }
    if has("panes") {
        let right = |pane: RightPane| RIGHT.iter().find(|(_, p)| *p == pane).map(|(id, _)| *id);
        let open: Vec<&str> = ui.right_open.iter().filter_map(|p| right(*p)).collect();
        let left = ui.left.and_then(|pane| LEFT.iter().find(|(_, p)| *p == pane).map(|(id, _)| *id));
        interface.insert("panes".into(), json!({"left": left, "right": ui.right.and_then(right), "open": open}));
        if !ui.tab.starts_with("plugin:") {
            interface.insert("tab".into(), json!(ui.tab));
        }
    }
    if has("basemap") {
        map.insert("basemap".into(), json!(ui.start_basemap.map_or("theme", |(b, _)| b.code())));
        if let Some(paper) = ui.start_basemap.and_then(|(_, paper)| paper) {
            map.insert("color".into(), json!(paper.hex()));
        }
    }
    if has("projection") {
        map.insert("projection".into(), json!(if ui.start_projection.is_empty() { "mercator" } else { &ui.start_projection }));
    }
    if has("extent") {
        map.insert("extent".into(), json!(ui.start_extent));
    }
    if has("start") && !ui.start_with.opens_a_file() {
        map.insert("start".into(), json!(if ui.start_with == crate::StartWith::Blank { "blank" } else { "sample" }));
    }
    if has("theme") {
        let name = match ui.theme_name.as_str() {
            _ if ui.dark_follows_system => "auto",
            "" if ui.dark => "Dark",
            "" => "Light",
            name => name,
        };
        settings.insert("theme".into(), json!(name));
    }
    if has("scale") {
        settings.insert("scale".into(), json!((f64::from(ui.interface_scale) * 1000.0).round() / 1000.0));
    }
    if has("language") {
        settings.insert("language".into(), json!(ui.language));
    }
    if has("worldview") {
        settings.insert("worldview".into(), json!(ui.worldview));
        settings.insert("worldviewDetail".into(), json!(ui.worldview_detail));
    }
    if has("units") {
        settings.insert("units".into(), json!(if ui.measurement_imperial { "imperial" } else { "metric" }));
    }
    if has("extensions") {
        let on = extensions::ALL.iter().map(|e| (e.id.to_string(), json!(app.session.extensions().is_on(e.id)))).collect();
        settings.insert("extensions".into(), Value::Object(on));
    }
    let mut file = json!({"format": FORMAT, "version": VERSION, "name": name});
    for (key, section) in [("interface", interface), ("map", map), ("settings", settings)] {
        if !section.is_empty() {
            file[key] = Value::Object(section);
        }
    }
    file
}

/// The projection and extent the setup in use names for new maps. Without one they are for the start
/// of RustGIS alone, which a setup opened later would miss.
pub(crate) fn new_map_view(app: &RustGisApp) -> (Option<Projection>, Option<rustgis_engine::geom::Extent>) {
    let named = |key: &str| app.setup.active.is_some() && app.setup.overlay.borrow().contains_key(key);
    let projection = Some(app.ui.start_projection.as_str()).filter(|c| !c.is_empty() && named("start_projection"));
    let extent =
        app.ui.start_extent.filter(|_| named("start_extent")).map(|[x0, y0, x1, y1]| rustgis_engine::geom::Extent::new(x0, y0, x1, y1));
    (projection.and_then(|c| Projection::from_code(c).ok()), extent)
}

/// Whether the setup in use hides the button of a command at `location` (`Home › Navigate › …`,
/// untranslated), for Command Search to say so.
pub(crate) fn hides(app: &RustGisApp, location: &str) -> bool {
    if app.setup.active.is_none() {
        return false;
    }
    // Only what the setup names is its doing: the rest is hidden by the user.
    let names = |key: &str| app.setup.overlay.borrow().contains_key(key);
    let mut steps = location.split(" › ");
    let caption = steps.next().unwrap_or_default();
    let extension = extensions::ALL.iter().find(|e| e.tab == Some(caption)).map(|e| extensions::tab_id(e.id));
    let tab = extension.as_deref().unwrap_or(caption);
    // The tabs always whole, whatever a list names of them.
    if crate::ribbon::FIXED_TABS.contains(&tab) {
        return false;
    }
    names("hidden_tabs") && app.ui.hidden_tabs.iter().any(|t| t == tab)
        || names("hidden_groups") && steps.next().is_some_and(|group| app.ui.hidden_groups.iter().any(|(t, g)| t == tab && g == group))
}

/// The menu of the setup in use, from its name on the tab row.
pub(crate) fn menu(app: &mut RustGisApp, ui: &mut Ui) {
    let row = |ui: &mut Ui, app: &mut RustGisApp, label: &str, params: Value| {
        if ui.button(label).clicked() {
            let _ = app.run_said("ui.setup", params);
            ui.close();
        }
    };
    row(ui, app, tl!("Keep as My Default"), json!({"keep": true}));
    let mut on = app.setup.everything();
    if ui.checkbox(&mut on, tl!("Show Everything")).on_hover_text(tl!("Every tab and group, until this is cleared.")).clicked() {
        let _ = app.run_said("ui.setup", json!({"everything": on}));
        ui.close();
    }
    row(ui, app, tl!("Leave This Setup"), json!({"leave": true}));
}

/// The setups that come with RustGIS, one a row (Settings › Setup › Built-in Setups).
pub(crate) fn built_in_menu(app: &mut RustGisApp, ui: &mut Ui) {
    for (id, name, _) in BUILT_IN {
        if ui.button(tl!(name)).clicked() {
            let _ = app.run_said("ui.setup", json!({"builtIn": id}));
            ui.close();
        }
    }
}

/// The parts no setup changes, a checkbox each (Settings › Setup › Always Mine).
pub(crate) fn mine_menu(app: &mut RustGisApp, ui: &mut Ui) {
    let mut chosen = mine(app);
    for part in OWN_PARTS {
        let mut on = chosen.contains(&part);
        if ui.checkbox(&mut on, part_label(part)).on_hover_text(tl!("Counts from the next setup you open.")).clicked() {
            if on {
                chosen.push(part);
            } else {
                chosen.retain(|p| *p != part);
            }
            let _ = app.run_said("ui.setup", json!({"mine": chosen}));
        }
    }
}

/// The tabs and groups the setup being saved will show. The ribbon itself stays as it is.
fn ribbon_editor(app: &RustGisApp, ui: &mut Ui, hidden: &mut ribbon::HiddenOnRibbon) {
    egui::CollapsingHeader::new(tl!("Choose the tabs and groups")).show(ui, |ui| {
        ui.weak(tl!("For the setup only: your ribbon stays as it is."));
        match ribbon::ribbon_tree(ui, &own_tabs(app), |tab| own_groups(app, tab), hidden) {
            Some((tab, None)) => match hidden.0.iter().position(|t| *t == tab) {
                Some(at) => drop(hidden.0.remove(at)),
                None => hidden.0.push(tab),
            },
            Some((tab, Some(group))) => match hidden.1.iter().position(|(t, g)| *t == tab && *g == group) {
                Some(at) => drop(hidden.1.remove(at)),
                None => hidden.1.push((tab, group)),
            },
            None => {}
        }
    });
}

/// Save Setup's window, while it's open.
pub(crate) fn show(app: &mut RustGisApp, ctx: &egui::Context) {
    let Some(mut saving) = app.setup.saving.take() else { return };
    let (mut open, mut done) = (true, false);
    egui::Window::new(tl!("Save Setup"))
        .id(egui::Id::unique("save_setup_window"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .pivot(Align2::CENTER_CENTER)
        .default_pos(ctx.content_rect().center())
        .show(ctx, |ui| {
            ui.set_max_width(360.0);
            ui.label(tl!(
                "A setup holds how RustGIS looks and starts now. It has no passwords, connections or paths, so it can be shared."
            ));
            ui.horizontal(|ui| {
                let label = ui.label(tl!("Name"));
                ui.add(egui::TextEdit::singleline(&mut saving.name).char_limit(MAX_NAME)).labelled_by(label.id);
            });
            // Save and Cancel stay in sight under the list, however long the tree is opened.
            let room = (ctx.content_rect().height() - 200.0).max(80.0);
            egui::ScrollArea::vertical().max_height(room).auto_shrink([false, true]).show(ui, |ui| {
                for (id, label, on) in &mut saving.parts {
                    ui.checkbox(on, tl!(*label));
                    if *id == "ribbon" && *on {
                        ribbon_editor(app, ui, &mut saving.hidden);
                    }
                }
            });
            ui.horizontal(|ui| {
                let any = saving.parts.iter().any(|(.., on)| *on);
                if ui.add_enabled(any, egui::Button::new(tl!("Save…"))).clicked() {
                    let parts: Vec<&str> = saving.parts.iter().filter(|(.., on)| *on).map(|(id, ..)| *id).collect();
                    let mut p = json!({"save": true, "name": saving.name, "parts": parts});
                    if parts.contains(&"ribbon") {
                        let (tabs, groups) = shown_on_ribbon(app, &saving.hidden);
                        (p["tabs"], p["groups"]) = (json!(tabs), Value::Object(groups));
                    }
                    let _ = app.run_said("ui.setup", p);
                    done = true;
                }
                done |= ui.button(tl!("Cancel")).clicked();
            });
        });
    if open && !done {
        app.setup.saving = Some(saving);
    }
}
