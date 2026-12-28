//! The Data Sources pane: favourites, recent sources, folders, named connections and a library
//! of public sources. Rows add a source or open its browser through the existing commands.
//! Sources and connections are kept with the app's preferences, never with secrets.

use egui::{RichText, Sense, Ui, vec2};
use rustgis_engine::connections::{Connection, DATABASE_KINDS};
use rustgis_engine::sources::{Source, library};
use serde_json::{Value, json};

use crate::theme::{Tokens, semibold};
use crate::{RustGisApp, icons};

/// The preference the sources are kept under.
pub const PREF: &str = "data_sources";

/// Preference loading and generation-keyed snapshots for the pane.
#[derive(Default)]
pub struct State {
    loaded: bool,
    /// The sources as last shown, and their generation.
    shown: Option<(u64, std::sync::Arc<rustgis_engine::sources::Sources>)>,
    connections: Option<(u64, std::sync::Arc<Vec<Connection>>)>,
    /// The kinds of notice said of the stored sources, with the count each was said at: reading
    /// them again at a save says a kind again only when more is affected than was said.
    said: Vec<(&'static str, usize)>,
    /// Whether a save refused to write over unreadable stored sources has been said since the
    /// last save that happened.
    refusal_said: bool,
    /// What this session last wrote: a save that finds it stored has nothing to lay its changes
    /// over.
    last_written: Option<String>,
    /// What the first read of them found stored: until this session writes, a save that finds it
    /// still stored reads nothing new.
    last_read: Option<String>,
    /// Busy answers and failed writes in a row since the last save that happened (or was
    /// refused), counted apart: each backs off on its own count, whichever comes between.
    busy_tries: u32,
    failed_tries: u32,
    /// When a data sources save that didn't happen (the preferences busy, unreadable or
    /// failing) is tried again.
    retry: Retry,
    /// Since when another copy of the app has kept the preferences busy.
    busy_since: Option<web_time::Instant>,
    /// When the other preferences left to save (`retry_prefs`) are tried again.
    prefs_retry: Retry,
    /// The generation of the sources when a save was refused because a newer RustGIS stored
    /// them in a form this one can't read: not tried again until they change once more.
    refused_at: Option<u64>,
}

/// When a save that didn't happen is tried again, so a frame doesn't retry it each time:
/// shared by the data sources and the app's other preferences.
#[derive(Default)]
struct Retry {
    at: Option<web_time::Instant>,
    /// Failed tries in a row.
    failures: u32,
    /// The delay the last failure set.
    last: std::time::Duration,
}

impl Retry {
    fn due(&self, now: web_time::Instant) -> bool {
        self.at.is_none_or(|at| now >= at)
    }
    /// One more failure in a row: tried again after `first`, doubling each time up to `most`.
    fn failed(&mut self, now: web_time::Instant, first: std::time::Duration, most: std::time::Duration) {
        self.failures = self.failures.saturating_add(1);
        self.last = first.saturating_mul(1 << self.failures.saturating_sub(1).min(16)).min(most);
        self.at = Some(now + self.last);
    }
    fn done(&mut self) {
        *self = Retry::default();
    }
    /// How long until it is due, if it waits.
    fn wait(&self, now: web_time::Instant) -> Option<std::time::Duration> {
        self.at.map(|at| at.saturating_duration_since(now))
    }
}

/// How soon a save is tried again while another copy of the app saves its preferences: after a
/// quarter second, doubling up to five seconds while it stays busy, as the other settings are.
const BUSY_RETRY: (std::time::Duration, std::time::Duration) = (std::time::Duration::from_millis(250), std::time::Duration::from_secs(5));
/// How long another copy may keep them busy before that is said.
const BUSY_SAY: std::time::Duration = std::time::Duration::from_secs(10);
/// A failed data sources save is tried again after a second, doubling up to a minute.
const FAILED_RETRY: (std::time::Duration, std::time::Duration) = (std::time::Duration::from_secs(1), std::time::Duration::from_secs(60));

/// The sources to show this frame: the last snapshot unless they changed since.
fn snapshot(app: &mut RustGisApp) -> std::sync::Arc<rustgis_engine::sources::Sources> {
    let generation = app.session.sources.generation;
    match &app.ui.sources.shown {
        Some((g, s)) if *g == generation => s.clone(),
        _ => {
            let s = std::sync::Arc::new(app.session.sources.clone());
            app.ui.sources.shown = Some((generation, s.clone()));
            s
        }
    }
}

pub(crate) fn connections_snapshot(app: &mut RustGisApp) -> std::sync::Arc<Vec<Connection>> {
    let generation = app.session.connections.generation;
    match &app.ui.sources.connections {
        Some((g, list)) if *g == generation => list.clone(),
        _ => {
            let list = std::sync::Arc::new(app.session.connections.connections.clone());
            app.ui.sources.connections = Some((generation, list.clone()));
            list
        }
    }
}

/// Reads the sources kept with the preferences, once.
pub fn load(app: &mut RustGisApp) {
    if app.ui.sources.loaded {
        return;
    }
    app.ui.sources.loaded = true;
    // A change made before this first read (a source just added, which is what usually brings
    // it on) is still to be saved, with the stored lists.
    let changed = app.session.sources.generation != app.ui.sources_saved;
    if let Some(text) = app.services.load_pref.as_ref().and_then(|load| load(PREF)) {
        // What this session already has (added, saved or made favourite before the first read)
        // stays; the stored lists are added after it. What of them isn't used here is said.
        let stored = rustgis_engine::sources::Sources::from_json(&text);
        let replaced = app.session.sources.merge(stored);
        app.session.say_replaced_source_details(replaced);
        app.ui.sources.last_read = Some(text);
        // After the merge: sources it moved past a list's limit are said too.
        say_unread(app);
    }
    if !changed {
        app.ui.sources_saved = app.session.sources.generation;
    }
}

/// Says what of the stored sources isn't used here: each kind once, and again when more of it
/// is affected than was said (another window's newer sources, more rows unreadable).
fn say_unread(app: &mut RustGisApp) {
    for (kind, count, said) in app.session.sources.unread_by_kind() {
        say_more(app, kind, count, said);
    }
}

/// Says `said` unless its kind was said at `count` or more already.
fn say_more(app: &mut RustGisApp, kind: &'static str, count: usize, said: String) {
    let known = &mut app.ui.sources.said;
    match known.iter_mut().find(|(k, _)| *k == kind) {
        Some((_, at)) if *at >= count => return,
        Some((_, at)) => *at = count,
        None => known.push((kind, count)),
    }
    app.session.warn(said);
}

/// Keeps the sources with the preferences when they changed. Where another copy of the app
/// keeps them too (the desktop), what is stored is read again and this session's changes laid
/// over it ([`Sources::rebase`](rustgis_engine::sources::Sources::rebase)), so neither copy
/// writes over the other's. A save that doesn't happen (another copy saving, the stored
/// sources unreadable, the file failing) leaves the changes to save, tried again later
/// ([`retry_in`]); it never waits.
pub fn save(app: &mut RustGisApp) {
    if !app.ui.sources.loaded {
        load(app);
    }
    if app.session.sources.generation == app.ui.sources_saved {
        return;
    }
    if app.services.update_pref.is_none() {
        app.ui.sources_saved = app.session.sources.generation;
        if let Some(save) = &app.services.save_pref {
            save(PREF, &app.session.sources.to_json());
        }
        return;
    }
    // Refused for a newer RustGIS's stored sources: tried again only after another change here.
    if !app.ui.sources.retry.due(web_time::Instant::now()) || app.ui.sources.refused_at == Some(app.session.sources.generation) {
        return;
    }
    attempt(app);
}

/// One try at saving the data sources through `update_pref`: what it came to.
fn attempt(app: &mut RustGisApp) -> Option<crate::PrefUpdate> {
    let update = app.services.update_pref.as_ref()?;
    let now = web_time::Instant::now();
    let (mut next, mut unreadable, mut fresh) = (None, None, false);
    let (sources, last) = (&app.session.sources, app.ui.sources.last_written.as_deref());
    // What this session last wrote, else what its first read found: what was said of it is known.
    let known = last.or(app.ui.sources.last_read.as_deref());
    let outcome = update(PREF, &mut |stored| {
        // What is stored isn't what this session last wrote or first read: another window changed
        // it, and what reading it leaves out is counted from it alone.
        fresh = stored.filter(|s| !s.trim_start_matches('\u{feff}').trim().is_empty()).is_some_and(|s| Some(s) != known);
        let mut rebased = sources.clone();
        match rebased.rebase(stored, last) {
            Ok(()) => {
                let text = rebased.to_json();
                next = Some((rebased, text.clone()));
                Some(text)
            }
            // Never written over: the changes wait until it can be read (or is removed).
            Err(why) => {
                unreadable = Some(why);
                None
            }
        }
    });
    // The next try is timed from when this write returned, not from before it: a slow failure
    // otherwise schedules it in the past, and the frame's end would try again at once.
    let after = web_time::Instant::now();
    let state = &mut app.ui.sources;
    match (outcome, next) {
        (crate::PrefUpdate::Saved, Some((sources, text))) => {
            state.retry.done();
            (state.busy_tries, state.failed_tries) = (0, 0);
            (state.busy_since, state.refusal_said, state.last_written, state.refused_at) = (None, false, Some(text), None);
            // Saved: a later busy spell or refusal is said again. What the write left out of what
            // it read (secrets, cut names, repeated rows) is gone from the store, so what a fresh
            // read finds of them is new, and said whatever was said before.
            let consumed = |kind: &str| fresh && matches!(kind, "secrets" | "cut" | "repeated");
            state.said.retain(|(kind, _)| *kind != "busy" && *kind != "newer-format" && !consumed(kind));
            let replaced = sources.replaced_details().saturating_sub(app.session.sources.replaced_details());
            app.session.sources = sources;
            app.session.say_replaced_source_details(replaced);
            app.ui.sources_saved = app.session.sources.generation;
            say_unread(app);
        }
        (crate::PrefUpdate::Busy, _) => {
            let since = *state.busy_since.get_or_insert(now);
            // Busy answers count apart from failed writes.
            state.retry.failures = state.busy_tries;
            state.retry.failed(after, BUSY_RETRY.0, BUSY_RETRY.1);
            state.busy_tries = state.retry.failures;
            if now.duration_since(since) >= BUSY_SAY {
                let said =
                    crate::tl!("The data sources aren't saved yet: another copy of RustGIS keeps its preferences busy. Trying again.");
                say_more(app, "busy", 1, said.to_string());
            }
        }
        // A newer RustGIS stored them in a form this one can't read: never written over, not
        // tried again on a timer (only after another change here), and said once.
        (crate::PrefUpdate::Refused, _) => {
            state.busy_since = None;
            state.retry.done();
            (state.busy_tries, state.failed_tries) = (0, 0);
            state.refused_at = Some(app.session.sources.generation);
            let said = crate::tl!(
                "The data sources aren't saved: a newer RustGIS saved them in a form this version can't read, so they are kept as they are."
            );
            say_more(app, "newer-format", 1, said.to_string());
        }
        _ => {
            state.busy_since = None;
            state.retry.failures = state.failed_tries;
            state.retry.failed(after, FAILED_RETRY.0, FAILED_RETRY.1);
            state.failed_tries = state.retry.failures;
            // Said when a save refuses, though the same was said when the sources were read.
            if let Some(why) = unreadable
                && !state.refusal_said
            {
                state.refusal_said = true;
                app.session.warn(why);
            }
        }
    }
    Some(outcome)
}

/// As the app closes: the data sources and the other settings left to save are tried once more
/// whatever their retry delay, all within one `wait` while another copy of the app keeps the
/// preferences busy (closing isn't the path that must answer at once). What still isn't saved
/// is logged with why and said in this session's messages; with the window closing, only the
/// log keeps it for later (the next start doesn't say it).
pub fn save_prefs_at_exit(app: &mut RustGisApp, wait: std::time::Duration) {
    let deadline = web_time::Instant::now() + wait;
    save_sources_at_exit(app, deadline);
    // The windows of their own and checked shortcut saves: only busy keeps them, as anything else
    // isn't tried again.
    let windows_left = crate::detach::save_at_exit(app, deadline).then_some(crate::PrefsLeft::Busy);
    let shortcuts_left = crate::shortcutui::save_at_exit(app, deadline).then_some(crate::PrefsLeft::Busy);
    let left = app.services.retry_prefs.as_ref().and_then(|retry| retry(deadline.saturating_duration_since(web_time::Instant::now())));
    if let Some(left) = left.or(windows_left).or(shortcuts_left) {
        let (why, said) = match left {
            crate::PrefsLeft::Busy => {
                ("another copy of RustGIS kept its preferences busy", crate::tl!("another copy of RustGIS kept its preferences busy"))
            }
            crate::PrefsLeft::Failed => ("they couldn't be written", crate::tl!("they couldn't be written")),
        };
        log::warn!("some settings changed in this session weren't saved: {why}");
        app.session
            .warn(crate::i18n::fmt("Some settings changed in this session weren't saved as RustGIS closed: {why}.", &[("why", said)]));
    }
}

/// The data sources' part of [`save_prefs_at_exit`], until `deadline`.
fn save_sources_at_exit(app: &mut RustGisApp, deadline: web_time::Instant) {
    if !app.ui.sources.loaded || app.session.sources.generation == app.ui.sources_saved || app.services.update_pref.is_none() {
        return;
    }
    loop {
        let outcome = attempt(app);
        if app.session.sources.generation == app.ui.sources_saved {
            return;
        }
        let busy = outcome == Some(crate::PrefUpdate::Busy);
        if !busy || web_time::Instant::now() >= deadline {
            let (why, said) = match outcome {
                Some(crate::PrefUpdate::Busy) => {
                    ("another copy of RustGIS kept its preferences busy", crate::tl!("another copy of RustGIS kept its preferences busy"))
                }
                Some(crate::PrefUpdate::Refused) => (
                    "a newer RustGIS saved them in a form this version can't read",
                    crate::tl!("a newer RustGIS saved them in a form this version can't read"),
                ),
                // Never written over what is stored while it can't be read.
                Some(crate::PrefUpdate::Unchanged) => {
                    ("the stored sources couldn't be read", crate::tl!("the stored sources couldn't be read"))
                }
                _ => ("they couldn't be written", crate::tl!("they couldn't be written")),
            };
            log::warn!("the data sources changed in this session weren't saved: {why}");
            app.session.warn(crate::i18n::fmt(
                "The data sources changed in this session weren't saved as RustGIS closed: {why}.",
                &[("why", said)],
            ));
            return;
        }
        // Never past the deadline: the next try then sees it reached and says so.
        #[cfg(not(target_arch = "wasm32"))]
        std::thread::sleep(deadline.saturating_duration_since(web_time::Instant::now()).min(std::time::Duration::from_millis(50)));
    }
}

/// At the end of a frame's interface: what a save during it left to save while another copy
/// saved its preferences (the data sources, from a command the interface ran, and the other
/// settings) asks for the frame that tries it again, which an idle window wouldn't otherwise
/// draw: `logic` looked before this frame's panes and commands saved. The same backoff as there,
/// so a save that keeps failing doesn't wake the window more often.
pub fn wake_after_ui(app: &mut RustGisApp, ctx: &egui::Context) {
    if let Some(retry) = retry_in(app) {
        ctx.request_repaint_after(retry);
    }
    if let Some(retry) = retry_prefs(app) {
        ctx.request_repaint_after(retry);
    }
}

/// How soon a data sources save left to do is tried again, if one is: the frame that tries it
/// is asked for.
pub fn retry_in(app: &RustGisApp) -> Option<std::time::Duration> {
    if app.session.sources.generation == app.ui.sources_saved || app.ui.sources.refused_at == Some(app.session.sources.generation) {
        return None;
    }
    app.ui.sources.retry.wait(web_time::Instant::now())
}

/// Saves again the app's other preferences left to save while another copy saved its own
/// (`Services::retry_prefs`): with nothing left, looked for each frame (which reads no file and
/// takes no lock), so one a save this frame left is tried at once; with something left, tried
/// after a quarter second, doubling up to five seconds, so a long-held lock or a failing write
/// doesn't cost every frame, nor wake an idle window more often. How soon it is tried again, if
/// anything is left (none: no frame is asked for).
pub fn retry_prefs(app: &mut RustGisApp) -> Option<std::time::Duration> {
    let retry = app.services.retry_prefs.as_ref()?;
    let now = web_time::Instant::now();
    let state = &mut app.ui.sources.prefs_retry;
    if !state.due(now) {
        return state.wait(now);
    }
    let left = retry(std::time::Duration::ZERO).is_some();
    // A change dropped because another copy saved the setting meanwhile: what the window keeps of
    // it is read again, so it isn't written back later.
    let overtaken = app.services.overtaken_prefs.as_ref().map(|take| take()).unwrap_or_default();
    if !overtaken.is_empty() {
        app.reload_prefs(&overtaken);
    }
    // Timed from when the write returned, as `attempt` does.
    let after = web_time::Instant::now();
    let state = &mut app.ui.sources.prefs_retry;
    if left {
        state.failed(after, BUSY_RETRY.0, BUSY_RETRY.1);
        state.wait(after)
    } else {
        state.done();
        None
    }
}

/// Loads connections before commands can run, importing legacy saved endpoints only once.
pub fn load_connections(app: &mut RustGisApp) {
    use rustgis_engine::{connections::Connections, sources::Sources};
    let Some(load) = &app.services.load_pref else { return };
    if let Some(text) = load(rustgis_engine::connections::PREF) {
        app.session.load_connections(&text);
    } else {
        let imported =
            Connections::import(&Sources::from_json(&load(PREF).unwrap_or_default()), &load(crate::s3ui::SAVED).unwrap_or_default());
        // Even an empty import is saved, so removing everything cannot re-import old entries.
        if let Some(save) = &app.services.save_pref {
            save(rustgis_engine::connections::PREF, &imported.to_json());
        }
        app.session.connections = imported;
    }
    app.ui.connections_saved = app.session.connections.generation;
}

/// Keeps command and assistant changes with the app's preferences, never the project.
pub fn save_connections(app: &mut RustGisApp) {
    if app.session.connections.generation == app.ui.connections_saved {
        return;
    }
    app.ui.connections_saved = app.session.connections.generation;
    if let Some(save) = &app.services.save_pref {
        save(rustgis_engine::connections::PREF, &app.session.connections.to_json());
    }
}

/// The icon of a source kind (Favourites, Recent and Library); connections have [`crate::connectionui::icon`].
fn icon_of(kind: &str) -> &'static str {
    match kind {
        "file" => "add_data",
        "url" => "link",
        "tiles" => "basemap",
        "service" => "globe_view",
        "database" => "database",
        "zarr" => "cube",
        "stac" => "search",
        "s3" => "bucket",
        _ => "add_data",
    }
}

fn text<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str).filter(|s| !s.is_empty())
}

/// What Elevation From Tiles is run with for a saved source of tiles that hold heights. What is
/// saved goes on as it is, for the command to refuse what it can't read; a number saved as text, as
/// the sources keep them, goes as a number.
fn elevation_params(s: &Source) -> Value {
    let mut p = json!({"tiles": s.address, "name": s.name});
    for k in ["encoding", "attribution", "maxZoom"] {
        if let Some(v) = s.extra.get(k) {
            let number = v.as_str().filter(|_| k == "maxZoom").and_then(|z| z.trim().parse::<u64>().ok());
            p[k] = number.map_or_else(|| v.clone(), |z| json!(z));
        }
    }
    p
}

/// Adds a source, or opens the dialog that browses it (a service's layers, a database's tables,
/// a STAC API's collections), connected.
pub fn open(app: &mut RustGisApp, s: &Source) -> Result<(), String> {
    let x = &s.extra;
    match s.kind.as_str() {
        "file" => match text(x, "layer") {
            // Read on a thread of its own, with the QGIS style beside it, as Add Data reads it.
            Some(l) => {
                let l = l.to_string();
                crate::layerchooser::with_package_folder(app, &s.address, move |app, path| {
                    crate::layerchooser::add(app, json!({"path": path, "layer": l}))
                })
                .map(|_| ())
            }
            // A file holding several layers asks which to add, as Add Data does (#934).
            None => crate::layerchooser::add_file(app, &s.address).map(|_| ()),
        },
        "url" => {
            let mut p = json!({"url": s.address, "name": s.name});
            if let Some(l) = text(x, "layer") {
                p["layer"] = json!(l);
            }
            for flag in rustgis_engine::sources::URL_FLAGS {
                if s.flag(flag) {
                    p[flag] = json!(true);
                }
            }
            if s.flag("coverage")
                && let Some(crs) = text(x, "coverageCrs")
            {
                p["coverageCrs"] = json!(crs);
            }
            if let Some(bbox) = text(x, "bbox") {
                p["bbox"] = serde_json::from_str(bbox).map_err(|_| tl!("The saved area coordinates are invalid").to_string())?;
                if let Some(filter) = text(x, "where") {
                    p["where"] = json!(filter);
                }
            }
            app.run("ui.addUrl", p).map(|_| ())
        }
        "tiles" if text(x, "encoding").is_some() => {
            crate::analysispane::run_elsewhere(app, "rasterFunctions", "raster.elevationFromTiles", elevation_params(s));
            Ok(())
        }
        "tiles" => {
            let mut p = json!({"url": s.address, "name": s.name});
            for k in ["kind", "attribution"] {
                if let Some(v) = text(x, k) {
                    p[k] = json!(v);
                }
            }
            if let Some(z) = text(x, "maxZoom").and_then(|z| z.parse::<u32>().ok()) {
                p["maxZoom"] = json!(z);
            }
            app.run("map.addTiles", p).map(|_| ())
        }
        "service" => {
            app.run("ui.dialog", json!({"name": "addService"}))?;
            app.run("ui.addService", json!({"url": s.address, "type": text(x, "type").unwrap_or("auto")})).map(|_| ())
        }
        "database" => {
            app.run("ui.dialog", json!({"name": "addDatabase"}))?;
            app.dialogs.a = s.address.clone();
            if let Some(l) = text(x, "layer") {
                app.dialogs.c = l.to_string();
            }
            Ok(())
        }
        "zarr" => app.run("ui.addZarr", json!({"address": s.address})).map(|_| ()),
        "stac" if text(x, "api").is_some() => {
            // The panel's own switch: it also drops a catalog walk still on its way from the last
            // API, which would otherwise land in this listing through this connection.
            crate::stacui::switch_api(&mut app.ui.stac, &s.address);
            app.ui.stac.preset = None;
            app.run("ui.dialog", json!({"name": "stac"})).map(|_| ())
        }
        "stac" => app.run("ui.stacLink", json!({"url": s.address})).map(|_| ()),
        "sample" => app.run("layer.addSample", json!({"name": s.address})).map(|_| ()),
        "s3" => {
            crate::s3ui::open_connection(app, &s.address);
            app.run("ui.dialog", json!({"name": "s3"})).map(|_| ())
        }
        other => Err(format!("unknown source kind '{other}'")),
    }
}

/// One source's row: its icon and name (a click adds or opens it), and a menu.
fn row(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens, s: &Source, list: Option<&str>) {
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
        let icon = if s.kind == "sample" { crate::ribbon::sample_icon(&s.address) } else { icon_of(&s.kind) };
        icons::paint(ui.painter(), r, icon, t.icon, t.accent);
        let resp = ui.link(&s.name).on_hover_text(&s.address);
        if resp.clicked()
            && let Err(e) = open(app, s)
        {
            app.session.notify(e, true);
        }
        resp.context_menu(|ui| {
            let fav = app.session.sources.favourites.iter().any(|f| f.is(&s.kind, &s.address));
            let p = json!({"kind": s.kind, "address": s.address, "name": s.name, "extra": s.extra});
            if !fav && ui.button(tl!("Add to Favourites")).clicked() {
                let _ = app.run("sources.favourite", p.clone());
                ui.close();
            }
            if fav && ui.button(tl!("Remove from Favourites")).clicked() {
                let mut q = p.clone();
                q["on"] = json!(false);
                let _ = app.run("sources.favourite", q);
                ui.close();
            }
            if let Some(list) = list.filter(|l| *l != "favourites")
                && ui.button(tl!("Remove")).clicked()
            {
                let _ = app.run("sources.remove", json!({"list": list, "kind": s.kind, "address": s.address}));
                ui.close();
            }
            if ui.button(tl!("Copy Address")).clicked() {
                ui.ctx().copy_text(s.address.clone());
                ui.close();
            }
        });
    });
}

fn header(ui: &mut Ui, title: &str, open: bool, body: impl FnOnce(&mut Ui)) {
    egui::CollapsingHeader::new(RichText::new(title).font(semibold(12.5))).id_salt(("sources", title)).default_open(open).show(ui, body);
}

fn empty(ui: &mut Ui, what: &str) {
    ui.label(RichText::new(what).small().weak());
}

fn connections(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens, list: &[Connection]) {
    crate::connectiontree::prune(app);
    // A project's S3 sources waiting for the saved connection that reads them.
    if !app.session.s3_pending.is_empty()
        && ui
            .button(tl!("Choose S3 connection…"))
            .on_hover_text(tl!("Some of the project's S3 sources wait for you to choose the saved connection that reads them"))
            .clicked()
        && let Err(e) = app.run("ui.s3Connections", Value::Null)
    {
        app.session.notify(e, true);
    }
    ui.horizontal(|ui| {
        ui.menu_button(tl!("New Connection ▾"), |ui| {
            for (kind, label) in crate::connectionui::KINDS {
                if cfg!(target_arch = "wasm32") && DATABASE_KINDS.contains(&kind) {
                    continue;
                }
                if ui.button(tl!(label)).clicked() {
                    if let Err(e) = app.run("ui.connection", json!({"kind": kind})) {
                        app.session.notify(e, true);
                    }
                    ui.close();
                }
                // An Esri enterprise geodatabase is a SQL Server connection, entered as ArcGIS
                // Pro asks for it or from its .sde file.
                if kind == "sqlserver" && ui.button(tl!("Enterprise Geodatabase…")).clicked() {
                    if let Err(e) = app.run("ui.connection", json!({"kind": "sqlserver", "form": true})) {
                        app.session.notify(e, true);
                    }
                    ui.close();
                }
            }
        });
        if ui.small_button("⟳").on_hover_text(tl!("Refresh every connection's lists")).clicked() {
            for c in list.iter().filter(|c| DATABASE_KINDS.contains(&c.kind.as_str())) {
                app.session.database_logins.retry_saved(&c.id);
            }
            crate::connectiontree::refresh(app, None);
        }
    });
    if list.is_empty() {
        empty(ui, tl!("Connections you add are listed here"));
    }
    let mut groups = std::collections::BTreeMap::new();
    for c in list.iter().filter(|c| !c.group.is_empty()) {
        groups.entry(c.group.to_lowercase()).or_insert(c.group.as_str());
    }
    for (lower, group) in groups {
        egui::CollapsingHeader::new(group).id_salt(("connections", &lower)).default_open(true).show(ui, |ui| {
            for c in list.iter().filter(|c| c.group.to_lowercase() == lower) {
                connection_row(app, ui, t, c);
            }
        });
    }
    for c in list.iter().filter(|c| c.group.is_empty()) {
        connection_row(app, ui, t, c);
    }
}

fn connection_row(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens, c: &Connection) {
    let unavailable = DATABASE_KINDS.contains(&c.kind.as_str()) && cfg!(target_arch = "wasm32");
    if unavailable {
        ui.horizontal(|ui| {
            connection_header(app, ui, t, c, true);
        });
        return;
    }
    // A click on the name opens the row: the datasets the connection offers are listed under it.
    let state =
        egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), ui.make_persistent_id(("connection", &c.id)), false);
    let open = state.is_open();
    let mut clicked = false;
    let mut header = state.show_header(ui, |ui| clicked = connection_header(app, ui, t, c, false));
    if clicked {
        header.set_open(!open);
    }
    header.body(|ui| crate::connectiontree::show(app, ui, t, c));
}

/// A connection's icon, name, kind and menu. True when the name was clicked.
fn connection_header(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens, c: &Connection, unavailable: bool) -> bool {
    let icon = crate::connectionui::connection_icon(c);
    let (r, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
    icons::paint(ui.painter(), r, icon, t.icon, t.accent);
    let response = if unavailable {
        ui.link(RichText::new(&c.name).weak()).on_hover_text(tl!("Database connections are used by the desktop app"))
    } else {
        ui.link(&c.name).on_hover_text(if c.kind == "s3" && c.address.is_empty() { tl!("Amazon S3") } else { &c.address })
    };
    // The status precedes the kind: the narrow pane clips trailing row text.
    if DATABASE_KINDS.contains(&c.kind.as_str()) && c.remembered {
        ui.label(RichText::new(tl!("Saved password")).small().weak());
    }
    // The saved-keys marker (the store isn't asked while drawing).
    if c.kind == "s3" && c.saved_keys {
        if app.session.database_logins.has_store() {
            ui.label(RichText::new(tl!("Saved keys")).small().weak())
                .on_hover_text(tl!("This computer keeps this connection's keys: logging in reads them."));
        } else {
            ui.label(RichText::new(tl!("Saved keys unavailable")).small().weak())
                .on_hover_text(tl!("Keys were saved for this connection, but there is no credential store here to read them from."));
        }
    }
    if rustgis_engine::service_logins::is_service(c) && c.remembered {
        let label = if app.session.database_logins.has_store() { tl!("Saved login") } else { tl!("Saved login unavailable") };
        ui.label(RichText::new(label).small().weak());
    }
    ui.label(RichText::new(tl!(crate::connectionui::label(&c.kind))).small().weak());
    response.context_menu(|ui| {
        let mut items = vec![
            (tl!("Edit…"), "ui.connection", json!({"id":c.id})),
            (tl!("Test"), "ui.connection", json!({"id":c.id,"test":true})),
            (tl!("Duplicate"), "connection.duplicate", json!({"id":c.id})),
        ];
        if unavailable {
            items.remove(1);
        }
        for (label, command, params) in items {
            if ui.button(label).clicked() {
                if let Err(e) = app.run(command, params) {
                    app.session.notify(crate::connectionui::translated(&e), true);
                }
                ui.close();
            }
        }
        if !unavailable {
            let keys = c.kind == "s3" && c.options.get("credentials").is_some_and(|v| v == "keys");
            let service_login = rustgis_engine::service_logins::is_service(c) && !c.auth.is_empty();
            if (DATABASE_KINDS.contains(&c.kind.as_str()) || keys || service_login) && ui.button(tl!("Log In…")).clicked() {
                crate::connectionui::log_in(app, &c.id);
                ui.close();
            }
            if DATABASE_KINDS.contains(&c.kind.as_str()) && c.remembered && ui.button(tl!("Forget Saved Password")).clicked() {
                match app.run("connection.forgetPassword", json!({"id":c.id})) {
                    Ok(_) => crate::connectiontree::refresh(app, Some(&c.id)),
                    Err(e) => app.session.notify(crate::connectionui::translated(&e), true),
                }
                ui.close();
            }
            if service_login
                && c.remembered
                && ui.add_enabled(app.session.database_logins.has_store(), egui::Button::new(tl!("Forget Saved Login"))).clicked()
            {
                match app.run("connection.forgetLogin", json!({"id":c.id})) {
                    Ok(_) => {
                        crate::connectiontree::refresh(app, Some(&c.id));
                        app.session.notify(tl!("The saved login was forgotten; a login in this session keeps working.").to_string(), false);
                    }
                    Err(e) => app.session.notify(crate::connectionui::translated(&e), true),
                }
                ui.close();
            }
            if service_login && rustgis_engine::service_logins::logged_in(&app.session, c) && ui.button(tl!("Log Out")).clicked() {
                match app.run("connection.logout", json!({"id": c.id})) {
                    Ok(_) => {
                        crate::connectiontree::refresh(app, Some(&c.id));
                        app.session.notify(tl!("Logged out. Log in explicitly to use this connection again.").to_string(), false);
                    }
                    Err(e) => app.session.notify(crate::connectionui::translated(&e), true),
                }
                ui.close();
            }
            if ui.button(tl!("Refresh")).clicked() {
                if DATABASE_KINDS.contains(&c.kind.as_str()) {
                    app.session.database_logins.retry_saved(&c.id);
                }
                crate::connectiontree::refresh(app, Some(&c.id));
                ui.close();
            }
            // The kind's own add dialog, as a click on the connection opened it before.
            if ui.button(tl!("Add With Options…")).clicked() {
                if let Err(e) = crate::connectionui::open_connection(app, c) {
                    app.session.notify(crate::connectionui::translated(&e), true);
                }
                ui.close();
            }
            if c.kind == "s3" && c.saved_keys && ui.button(tl!("Forget Saved Keys")).clicked() {
                match crate::connectionui::forget_keys(app, &c.id) {
                    Ok(()) => app.session.notify(
                        tl!("The keys saved on this computer were forgotten; a login in this session keeps working.").to_string(),
                        false,
                    ),
                    Err(e) => app.session.notify(crate::connectionui::translated(&e), true),
                }
                ui.close();
            }
        }
        if !c.address.is_empty() && ui.button(tl!("Copy Address")).clicked() {
            ui.ctx().copy_text(c.address.clone());
            ui.close();
        }
        if ui.button(tl!("Remove")).clicked() {
            match app.run("connection.remove", json!({"id":c.id})) {
                Ok(_) => crate::connectiontree::refresh(app, Some(&c.id)),
                Err(e) => app.session.notify(crate::connectionui::translated(&e), true),
            }
            ui.close();
        }
    });
    !unavailable && response.clicked()
}

pub fn show(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    load(app);
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        egui::Frame::NONE.inner_margin(egui::Margin::symmetric(10, 8)).show(ui, |ui| {
            ui.label(
                RichText::new(tl!("Click a source to add it, or to open its browser connected. Right-click for favourites."))
                    .small()
                    .weak(),
            );
            // A snapshot shared across frames, taken again only when the sources change.
            let src = snapshot(app);
            header(ui, tl!("Favourites"), true, |ui| {
                if src.favourites.is_empty() {
                    empty(ui, tl!("Right-click a source to add it here"));
                }
                for s in &src.favourites {
                    row(app, ui, t, s, Some("favourites"));
                }
            });
            header(ui, tl!("Recent"), true, |ui| {
                if src.recent.is_empty() {
                    empty(ui, tl!("Data you add is listed here"));
                }
                for s in &src.recent {
                    row(app, ui, t, s, Some("recent"));
                }
            });
            // A web page can't reach local folders.
            if !cfg!(target_arch = "wasm32") {
                header(ui, tl!("Folders"), false, |ui| {
                    let folders = app.session.project.folders.clone();
                    for f in folders {
                        ui.horizontal(|ui| {
                            let (r, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                            icons::paint(ui.painter(), r, "add_folder", t.icon, t.accent);
                            if ui.link(&f).on_hover_text(tl!("Browse it in the Browser")).clicked() {
                                app.table.folder = Some(std::path::PathBuf::from(&f));
                                app.ui.left = Some(crate::LeftPane::Catalog);
                            }
                        });
                    }
                    if ui.small_button(tl!("Add Folder…")).clicked() {
                        let _ = app.run("ui.addFolder", Value::Null);
                    }
                });
            }
            let list = connections_snapshot(app);
            header(ui, tl!("Connections"), true, |ui| connections(app, ui, t, &list));
            header(ui, tl!("Library"), false, |ui| {
                let mut groups: Vec<&str> = Vec::new();
                let lib = library();
                for (g, _) in lib {
                    // Elevation From Tiles runs on the desktop only, so hide the Elevation library group in the browser.
                    if cfg!(target_arch = "wasm32") && *g == "Elevation" {
                        continue;
                    }
                    if !groups.contains(g) {
                        groups.push(g);
                    }
                }
                for g in groups {
                    egui::CollapsingHeader::new(tl!(g)).id_salt(("library", g)).default_open(false).show(ui, |ui| {
                        for (_, s) in lib.iter().filter(|(x, _)| x == &g) {
                            row(app, ui, t, s, None);
                        }
                    });
                }
            });
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A saved package layer with a relative address, asked for while a project opens, is read
    /// from that project's folder, with the folder to unpack in asked for or not (#5086).
    #[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
    #[test]
    fn a_relative_package_layer_asked_during_an_open_is_read_in_the_opened_project() {
        if std::env::var_os(rustgis_engine::data::dirs::PACKAGES_ENV).is_some_and(|v| !v.is_empty()) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let project = |name: &str| {
            let folder = dir.path().join(name);
            std::fs::create_dir(&folder).unwrap();
            let file = folder.join(format!("{name}.rgis"));
            let mut s = rustgis_engine::Session::new(rustgis_engine::Project::default());
            s.run("project.save", &serde_json::json!({"path": file})).unwrap();
            (folder, file)
        };
        let ((_, out), (into, into_file)) = (project("Out"), project("Into"));
        // Only the project being opened has the package. A file stands where each folder it
        // could unpack to would be, so that the failure names it and nothing is written.
        std::fs::write(into.join("Chile.ppkx"), [0u8; 32]).unwrap();
        let [kept, chosen] = ["kept", "chosen"].map(|name| {
            let file = dir.path().join(name);
            std::fs::write(&file, "").unwrap();
            file
        });
        let source = rustgis_engine::sources::Source {
            kind: "file".into(),
            name: "roads".into(),
            address: "Chile.ppkx".into(),
            extra: serde_json::json!({"layer": "p30/roads.geojson"}),
        };
        for (ask, unpacked_in) in [(false, &kept), (true, &chosen)] {
            let mut app = crate::RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
            app.session.run("project.open", &serde_json::json!({"path": out})).unwrap();
            app.session.set_packages_folder(Some(kept.clone()));
            app.reads_off_frame = true;
            app.run("ui.askPackagesFolder", serde_json::json!({"on": ask})).unwrap();
            crate::dialogs::PICKED.with(|p| *p.borrow_mut() = Some(chosen.display().to_string()));
            app.run("project.open", serde_json::json!({"path": into_file})).unwrap();
            assert!(crate::readjob::opening(&app));
            let mark = app.session.notice_mark();
            super::open(&mut app, &source).unwrap();
            let started = web_time::Instant::now();
            while crate::readjob::land(&mut app) {
                assert!(started.elapsed().as_secs() < 60, "the reads didn't land");
                std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the reads run on their own threads
            }
            let said = app.session.notices_since(mark);
            assert!(said.iter().any(|n| n.text.contains(&unpacked_in.display().to_string())), "ask {ask}: {said:?}");
        }
    }

    /// A saved source naming a layer of a package asks for the folder to unpack it in too (#5086).
    #[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
    #[test]
    fn a_saved_package_layer_asks_where_to_unpack() {
        // The variable is used over any choice, and nothing is asked.
        if std::env::var_os(rustgis_engine::data::dirs::PACKAGES_ENV).is_some_and(|v| !v.is_empty()) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        // 32 bytes are all that is read of a package before the folder it unpacks to is looked
        // through, and a file stands where that folder would be: nothing is written.
        let package = dir.path().join("Chile.ppkx");
        std::fs::write(&package, [0u8; 32]).unwrap();
        let path = package.display().to_string();
        let chosen = dir.path().join("chosen");
        std::fs::write(&chosen, "").unwrap();
        let mut app = crate::RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        app.run("ui.askPackagesFolder", serde_json::json!({"on": true})).unwrap();
        let source = rustgis_engine::sources::Source {
            kind: "file".into(),
            name: "roads".into(),
            address: path.clone(),
            extra: serde_json::json!({"layer": "p30/roads.geojson"}),
        };
        crate::dialogs::PICKED.with(|p| *p.borrow_mut() = None);
        super::open(&mut app, &source).expect("cancelled, nothing is added");
        crate::dialogs::PICKED.with(|p| *p.borrow_mut() = Some(chosen.display().to_string()));
        let error = super::open(&mut app, &source).unwrap_err();
        assert!(error.contains(&chosen.display().to_string()), "{error}");
    }

    /// What a save left to save asks for the frame that tries it again: a data sources save that
    /// found another copy saving, as a command run during `ui` leaves one; nothing left, nothing
    /// asked for.
    #[test]
    fn a_data_sources_save_left_asks_for_its_retry() {
        let services = crate::Services { update_pref: Some(Box::new(|_, _| crate::PrefUpdate::Busy)), ..Default::default() };
        let mut app = RustGisApp::with_sample().with_services(services);
        let ctx = egui::Context::default();
        let wakes = |app: &mut RustGisApp| {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| wake_after_ui(app, ui.ctx()));
            output.textures_delta.clear();
            ctx.has_requested_repaint()
        };
        // A new context asks for its first frames itself.
        for _ in 0..4 {
            let mut output = ctx.run_ui(egui::RawInput::default(), |_| {});
            output.textures_delta.clear();
        }
        save(&mut app);
        assert!(!wakes(&mut app), "nothing left");
        app.session.note_source(rustgis_engine::sources::Source {
            kind: "file".into(),
            name: "a".into(),
            address: "/a.csv".into(),
            extra: serde_json::Value::Null,
        });
        save(&mut app);
        assert!(retry_in(&app).is_some(), "left to save");
        assert!(wakes(&mut app), "its retry asked for");
    }

    /// Single settings whose change here was dropped, as another copy saved them meanwhile, are
    /// read again into what the window keeps, so a later save doesn't write the dropped value
    /// back; the connections, never dropped, are left as they are.
    #[test]
    fn settings_another_copy_saved_are_read_again() {
        use std::sync::{Arc, Mutex};
        let store: Arc<Mutex<std::collections::HashMap<String, String>>> = Arc::default();
        let dropped: Arc<Mutex<Vec<String>>> = Arc::default();
        let (load, take) = (store.clone(), dropped.clone());
        let services = crate::Services {
            load_pref: Some(Box::new(move |key| load.lock().unwrap().get(key).cloned())),
            retry_prefs: Some(Box::new(|_| None)),
            overtaken_prefs: Some(Box::new(move || std::mem::take(&mut *take.lock().unwrap()))),
            ..Default::default()
        };
        let mut app = RustGisApp::with_sample().with_services(services);
        assert!(app.ui.ask_layers);
        // Another copy saved these since; the change made here to them was dropped.
        let theirs =
            serde_json::json!({"connections": [{"id": "c1", "name": "Theirs", "kind": "wms", "address": "https://theirs.example/wms"}]});
        store.lock().unwrap().extend([
            (rustgis_engine::connections::PREF.to_string(), theirs.to_string()),
            ("ask_file_layers".to_string(), "off".to_string()),
            ("sharp_tiles".to_string(), "off".to_string()),
        ]);
        // Nothing dropped: nothing read again.
        retry_prefs(&mut app);
        assert!(app.ui.ask_layers && app.ui.sharp_tiles);
        let generation = app.session.connections.generation;
        dropped.lock().unwrap().extend([
            "ask_file_layers".to_string(),
            "sharp_tiles".to_string(),
            rustgis_engine::connections::PREF.to_string(),
        ]);
        app.ui.sources.prefs_retry.at = None;
        retry_prefs(&mut app);
        assert!(!app.ui.ask_layers && !app.ui.sharp_tiles, "read again");
        assert_eq!(app.session.connections.generation, generation, "the connections aren't read again");
        assert!(!app.session.connections.connections.iter().any(|c| c.name == "Theirs"));
    }

    /// A data sources save that finds another copy saving is tried again after a quarter second,
    /// doubling while it stays busy, up to five seconds; a save that happens starts again.
    #[test]
    fn a_busy_data_sources_save_backs_off() {
        use std::sync::{Arc, Mutex};
        let busy = Arc::new(Mutex::new(true));
        let held = busy.clone();
        let services = crate::Services {
            update_pref: Some(Box::new(move |_, value| {
                if *held.lock().unwrap() {
                    return crate::PrefUpdate::Busy;
                }
                value(None).map_or(crate::PrefUpdate::Unchanged, |_| crate::PrefUpdate::Saved)
            })),
            ..Default::default()
        };
        let mut app = RustGisApp::with_sample().with_services(services);
        let source = |n: &str| rustgis_engine::sources::Source {
            kind: "file".into(),
            name: n.into(),
            address: format!("/{n}.csv"),
            extra: serde_json::Value::Null,
        };
        app.session.note_source(source("a"));
        let mut delays = Vec::new();
        for _ in 0..7 {
            // Due now, whatever the delay was.
            app.ui.sources.retry.at = None;
            save(&mut app);
            delays.push(app.ui.sources.retry.last.as_millis());
        }
        assert_eq!(delays, [250, 500, 1000, 2000, 4000, 5000, 5000]);
        *busy.lock().unwrap() = false;
        app.ui.sources.retry.at = None;
        save(&mut app);
        assert_eq!(retry_in(&app), None, "saved");
        assert_eq!((app.ui.sources.retry.failures, app.ui.sources.busy_tries), (0, 0));
    }

    /// Busy answers and failed writes each count their own retries: a write failing after a busy
    /// spell waits a failure's first delay, and busy again goes on from its own count, so
    /// alternating still backs off to each one's cap.
    #[test]
    fn busy_and_failed_saves_back_off_apart() {
        use std::sync::{Arc, Mutex};
        let answer = Arc::new(Mutex::new(crate::PrefUpdate::Busy));
        let given = answer.clone();
        let services = crate::Services { update_pref: Some(Box::new(move |_, _| *given.lock().unwrap())), ..Default::default() };
        let mut app = RustGisApp::with_sample().with_services(services);
        app.session.note_source(rustgis_engine::sources::Source {
            kind: "file".into(),
            name: "a".into(),
            address: "/a.csv".into(),
            extra: serde_json::Value::Null,
        });
        let delay = |app: &mut RustGisApp, outcome: crate::PrefUpdate| {
            *answer.lock().unwrap() = outcome;
            app.ui.sources.retry.at = None;
            save(app);
            app.ui.sources.retry.last.as_millis()
        };
        let (busy, failed) = (crate::PrefUpdate::Busy, crate::PrefUpdate::Failed);
        let first = FAILED_RETRY.0.as_millis();
        let delays: Vec<u128> = [busy, busy, failed, failed, busy, failed].into_iter().map(|o| delay(&mut app, o)).collect();
        assert_eq!(delays, [250, 500, first, 2 * first, 1000, 4 * first]);
        // Alternating still reaches each cap.
        let alternating: Vec<u128> = (0..16).map(|i| delay(&mut app, if i % 2 == 0 { busy } else { failed })).collect();
        assert_eq!(alternating[14..], [BUSY_RETRY.1.as_millis(), FAILED_RETRY.1.as_millis()]);
    }
    use rustgis_engine::render::rustgis_tiles::{
        address::{Origin, Reach},
        cache,
    };

    /// A service's features added by address are read page by page when added again from Recent,
    /// as they were the first time.
    #[test]
    fn a_service_read_by_address_is_read_in_pages_again_from_recent() {
        let first = "https://recent-pages.example/collections/parcels/items";
        let next = "https://recent-pages.example/collections/parcels/items?page=2";
        let _turn = crate::fetching::turn();
        cache::set_fetcher_with_origin(move |url, ceiling, done, _| {
            let clean = cache::split_download_limit(&url).0.to_string();
            let links = if clean == first { json!([{"rel":"next","type":"application/geo+json","href":next}]) } else { json!([]) };
            let body = json!({"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[0,0]},"properties":{}}],"links":links});
            let origin = Origin::with_observed_reach(&clean, Reach::Public.narrow(ceiling)).unwrap();
            done(Ok(cache::Fetched { validators: Default::default(), bytes: body.to_string().into_bytes(), origin }));
        });
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let read = |app: &mut RustGisApp| {
            for _ in 0..4 {
                crate::serviceui::poll_pages(app, &egui::Context::default());
            }
            app.session.map().layers.last().map(|l| l.dataset.features.len())
        };
        app.run("ui.addUrl", json!({"url": first, "name": "Parcels", "service": true})).unwrap();
        assert_eq!(read(&mut app), Some(2), "{:?}", app.dialogs.error);
        let recent = app.session.sources.recent.first().cloned().unwrap();
        assert_eq!((recent.kind.as_str(), recent.address.as_str()), ("url", first));
        open(&mut app, &recent).unwrap();
        assert_eq!(read(&mut app), Some(2), "{:?}", app.dialogs.error);
        assert_eq!(app.session.map().layers.len(), 2);
    }

    /// A WCS coverage added by address is asked for again from Recent as a coverage, in the system
    /// it was asked in the first time.
    #[test]
    fn a_coverage_is_added_again_from_recent_in_the_system_it_was_asked_in() {
        let _turn = crate::fetching::turn();
        cache::set_fetcher(|_, _| {});
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let url = "https://wcs-recent.invalid/wcs?SERVICE=WCS&VERSION=2.0.1&REQUEST=GetCoverage&COVERAGEID=dem";
        let added = json!({"id": 1, "url": url, "name": "Terrain", "coverage": true, "coverageCrs": "EPSG:2056"});
        let recent = rustgis_engine::sources::clean(rustgis_engine::sources::added_by("layer.addDownload", &added).unwrap()).unwrap();
        open(&mut app, &recent).unwrap();
        let asked = app.ui.downloads.last().map(|d| (d.params["coverage"].clone(), d.params["coverageCrs"].clone()));
        assert_eq!(asked, Some((json!(true), json!("EPSG:2056"))));
    }

    /// Clicking an encoded elevation tile source in the Library runs `raster.elevationFromTiles`
    /// instead of adding raw height-encoded RGB pixels as a tile basemap layer.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn an_elevation_tile_source_starts_elevation_from_tiles_not_a_tile_layer() {
        let _turn = crate::fetching::turn();
        cache::set_fetcher(|_, done| done(Err("offline".into())));
        let mut app = RustGisApp::with_sample();
        let tiles_before = app.session.map().tiles.len();
        let elevation = library().iter().find(|(g, _)| *g == "Elevation").map(|(_, s)| s.clone()).expect("Elevation group in library");
        open(&mut app, &elevation).unwrap();
        assert_eq!(app.session.map().tiles.len(), tiles_before, "elevation tiles are not added as a colour tile layer");
        assert!(app.workflow.job.is_some(), "expected background job to start, got error: {:?}", app.workflow.error);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while crate::analysispane::land_job(&mut app) {
            assert!(std::time::Instant::now() < deadline, "elevation job did not finish");
            std::thread::yield_now();
        }
        assert!(
            app.workflow.error.as_deref().is_some_and(|e| e.contains("no elevation tile could be read")),
            "expected elevation tile error, got {:?}",
            app.workflow.error
        );
    }

    /// A saved source of heights that stops at zoom 9 is asked for no finer tile, and credited (#5183).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_saved_elevation_source_is_read_at_its_own_finest_zoom() {
        let _turn = crate::fetching::turn();
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let heard = asked.clone();
        cache::set_fetcher(move |url, done| {
            heard.lock().unwrap().push(url.to_string());
            done(Err("offline".into()));
        });
        let mut app = RustGisApp::with_sample();
        app.session.map_mut().camera.res = 10.0;
        let extra = json!({"encoding": "terrarium", "maxZoom": "9", "attribution": "A survey"});
        let saved = json!({"kind": "tiles", "name": "Survey", "address": "https://dem.example/{z}/{x}/{y}.png", "extra": extra});
        app.session.run("sources.save", &saved).unwrap();
        let source = app.session.sources.saved.first().cloned().unwrap();
        assert_eq!(elevation_params(&source)["attribution"], "A survey");
        let with = |k: &str, v: Value| {
            let mut other = source.clone();
            other.extra[k] = v;
            elevation_params(&other)
        };
        for (k, v) in [("maxZoom", json!("nine")), ("maxZoom", json!("")), ("maxZoom", json!(9.5)), ("attribution", json!(1))] {
            assert!(app.session.run("raster.elevationFromTiles", &with(k, v.clone())).unwrap_err().contains(k), "{k} {v}");
        }
        assert_eq!(
            (&with("maxZoom", json!(9))["maxZoom"], &with("maxZoom", json!("4294967296"))["maxZoom"]),
            (&json!(9), &json!(4_294_967_296_u64))
        );
        open(&mut app, &source).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while crate::analysispane::land_job(&mut app) {
            assert!(std::time::Instant::now() < deadline, "elevation job did not finish");
            std::thread::yield_now();
        }
        let asked = asked.lock().unwrap();
        assert!(!asked.is_empty() && asked.iter().all(|url| url.contains("dem.example/9/")), "{asked:?}");
    }
}
