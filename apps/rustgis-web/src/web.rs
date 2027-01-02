//! The browser shell: file picker, downloads, drag-and-drop, the unsaved-changes guard and the
//! eframe web runner.

use crate::body::{self, STALL_MS, unless_stalled};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use rustgis_ui_egui::rustgis_engine::{
    data::diagnostics::{
        Capture,
        fetch_reason::{BROWSER_UNREACHABLE, LARGER_THAN, STALLED},
    },
    data::error::ErrorCode,
    sources::message_with_address,
};
use rustgis_ui_egui::{FindChords, Inbox, RustGisApp, Services, Slot};

use crate::parts::Notes;
use wasm_bindgen::JsCast as _;

const CANVAS_ID: &str = "rustgis_canvas";
const LOADING_ID: &str = "rustgis_loading";

/// The console logger, without the drawing library's warnings. tiny-skia warns of every path
/// it can't fill, stroke or dash (a vector tile's shapes shrunk to nothing, dashes past its
/// limits): thousands a frame on a vector tile map, each written to the console with a stack
/// trace, which made the map crawl and the page run out of memory.
struct Logger(eframe::WebLogger);

impl log::Log for Logger {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        worth_logging(metadata) && self.0.enabled(metadata)
    }

    fn log(&self, record: &log::Record<'_>) {
        if worth_logging(record.metadata()) {
            self.0.log(record);
        }
    }

    fn flush(&self) {
        self.0.flush();
    }
}

/// Whether a message is worth the console: of tiny-skia's, only errors.
fn worth_logging(metadata: &log::Metadata<'_>) -> bool {
    let target = metadata.target();
    let tiny_skia = target == "tiny_skia" || target.starts_with("tiny_skia::");
    !tiny_skia || metadata.level() <= log::Level::Error
}

pub fn start() {
    log::set_max_level(log::LevelFilter::Info);
    log::set_boxed_logger(Box::new(Logger(eframe::WebLogger::new(log::LevelFilter::Info)))).ok();
    wasm_bindgen_futures::spawn_local(async {
        let Some(document) = web_sys::window().and_then(|w| w.document()) else {
            log::error!("no document");
            return;
        };
        let Some(canvas) = document.get_element_by_id(CANVAS_ID).and_then(|e| e.dyn_into::<web_sys::HtmlCanvasElement>().ok()) else {
            log::error!("missing <canvas id=\"{CANVAS_ID}\">");
            return;
        };
        let dirty = Rc::new(Cell::new(false));
        // Inside another page (`?embed`) the page holds the work, so leaving it doesn't ask.
        let embedded = flag(&query(), "embed");
        // Inside another page the host page's `window.rustgisHost` is ignored (see `host.rs`).
        crate::host_js::set_embedded(embedded);
        let preview = shared_preview();
        if !embedded && let Err(e) = guard_unload(dirty.clone()) {
            log::error!("no unsaved-changes guard: {e}");
        }
        let taken: TakenKeys = TakenKeys::default();
        if let Err(e) = keep_app_shortcuts(taken.clone()) {
            log::error!("the browser keeps its own shortcuts: {e}");
        }
        let mut options = eframe::WebOptions::default();
        if query().contains("webgl")
            && let eframe::egui_wgpu::WgpuSetup::CreateNew(create) = &mut options.wgpu_options.wgpu_setup
        {
            create.instance_descriptor.backends = eframe::wgpu::Backends::GL;
        }
        // `?lang=de` picks the interface language for this visit, also of what is said should the app
        // not start.
        let asked = param(&query(), "lang").and_then(|code| {
            let known = rustgis_ui_egui::i18n::Lang::from_code(&code);
            if known.is_none() {
                log::warn!("?lang={code}: no such interface language; following the browser's");
            }
            known
        });
        rustgis_ui_egui::i18n::set_current(asked.unwrap_or_else(rustgis_ui_egui::i18n::system_lang));
        let allow_links = crate::embed::startup_links_allowed(embedded);
        // `?setup=<url>` is read before the app starts: the map it starts with is the setup's.
        install_fetcher();
        let setup = match params(&query(), "setup", 1).into_iter().next().filter(|_| allow_links) {
            // Beside the app on a self-hosted page, its name is enough (`?setup=lesson1.rgissetup`).
            Some(url) => {
                let url = crate::host_js::resolve(&url);
                Some((fetch_setup(&url).await, url))
            }
            None => None,
        };
        let result = eframe::WebRunner::new()
            .start(
                canvas,
                options,
                Box::new(move |cc| {
                    let inbox: Inbox = Inbox::default();
                    let font_inbox: Inbox = Inbox::default();
                    let notes = Notes::default();
                    let host_queue = crate::host_js::Queue::default();
                    let q = query();
                    let project = if allow_links { params(&q, "project", 1).into_iter().next() } else { None };
                    let mut app = RustGisApp::with_sample().with_services(services(
                        inbox.clone(),
                        font_inbox,
                        notes.clone(),
                        cc.egui_ctx.clone(),
                        embedded,
                        preview,
                        host_queue.clone(),
                    ));
                    app.embedded = embedded;
                    app.web_preview = preview;
                    if let Some(l) = asked {
                        app.ui.language = l.code().to_string();
                    }
                    if let Some((fetched, url)) = setup {
                        app.open_setup_link(&url, fetched, asked);
                    }
                    // Settings › Start-up, unless `?blank`, `?projection=EPSG:3010` (a preset id,
                    // `mercator`, `globe`) or `?extent=minLon,minLat,maxLon,maxLat` says otherwise
                    // for this visit.
                    let start = rustgis_ui_egui::Start {
                        blank: (embedded || project.is_some() || flag(&q, "blank")).then_some(true),
                        projection: param(&q, "projection").filter(|c| !c.is_empty()),
                        extent: param(&q, "extent").filter(|c| !c.is_empty()),
                        ..Default::default()
                    };
                    if let Err(e) = app.start(&start) {
                        log::warn!("start-up: {e}");
                    }
                    // `?gpu` (or `?gpu=0`) turns the GPU map on (off) for this visit.
                    if let Some(v) = param(&q, "gpu").or_else(|| flag(&q, "gpu").then(String::new)) {
                        let on = !matches!(v.as_str(), "0" | "false" | "off");
                        if let Err(e) = app.run("ui.map.gpu", serde_json::json!({"on": on, "remember": false})) {
                            log::warn!("?gpu: {e}");
                        }
                    }
                    // `#zoom/lat/lon/bearing/pitch` (a MapLibre map link) places the map; without
                    // it, `?extent=` or `?data=`, the first `?style=` opens at the style's own view.
                    let fragment = hash();
                    // A fragment that is no map position (`#about`) is left alone.
                    let linked = project.is_none() && rustgis_engine::cmd::navigate::is_map_link(&fragment) && {
                        let r = app.run("map.goToLink", serde_json::json!({"url": fragment}));
                        if let Err(e) = &r {
                            log::warn!("{fragment}: {e}");
                        }
                        r.is_ok()
                    };
                    // `?embed` starts blank and receives its project over postMessage; startup
                    // address parameters run only in standalone visits.
                    if allow_links {
                        // `?project=<url>` opens a native project or imports a GeoLibre map asynchronously.
                        // Keep this startup path exclusive: other links could otherwise add data
                        // to different maps depending on when the import completes.
                        if let Some(url) = &project {
                            if let Err(e) = app.run("ui.openUrl", serde_json::json!({"url": url})) {
                                app.session.notify(format!("?project={}", message_with_address(url, &e)), true);
                            }
                            let skipped: Vec<&str> =
                                ["data", "stac", "style", "tiles", "zarr"].into_iter().filter(|k| !params(&q, k, 1).is_empty()).collect();
                            if !skipped.is_empty() {
                                let list = skipped.iter().map(|k| format!("?{k}=")).collect::<Vec<_>>().join(", ");
                                app.session.notify(
                                    rustgis_ui_egui::i18n::fmt(
                                        "?project= opens a project or imports a map, so {list} links were left out",
                                        &[("list", &list)],
                                    ),
                                    false,
                                );
                            }
                        }
                        let links = if project.is_some() { "" } else { q.as_str() };
                        let placed = linked || param(&q, "extent").is_some_and(|e| !e.is_empty()) || !params(links, "data", 1).is_empty();
                        // `?data=<url>` (repeatable) adds data by web address, downloaded in the
                        // background, the map zoomed to the first file that lands with something to
                        // show (unless a `#` map link placed it); `?style=<url>` adds a MapLibre style;
                        // `?tiles=<template>` a tile layer. Links that share a map. What fails is said
                        // in a notice.
                        app.add_link_data(params(links, "data", 16), !linked);
                        // `?stac=<url>`: a STAC item (its default asset is added, signed when it is a
                        // Planetary Computer one) or a collection (STAC Search opens on it).
                        // One link: the dialog follows one document at a time, so others are said to
                        // be skipped rather than lost.
                        let stac = params(links, "stac", 4);
                        if let Some(url) = stac.first()
                            && let Err(e) = app.run("ui.stacLink", serde_json::json!({"url": url}))
                        {
                            app.session.notify(format!("?stac={}", message_with_address(url, &e)), true);
                        }
                        if stac.len() > 1 {
                            app.session
                                .notify(format!("only the first ?stac= link is opened ({} more were left out)", stac.len() - 1), false);
                        }
                        let mut style_view = project.is_none() && !placed;
                        for (key, kind) in [("style", Some("style")), ("tiles", None)] {
                            for url in params(links, key, 8) {
                                let mut p = serde_json::json!({"url": url});
                                if let Some(kind) = kind {
                                    p["kind"] = serde_json::json!(kind);
                                    if style_view {
                                        p["view"] = serde_json::json!(true);
                                    }
                                }
                                match app.run("map.addTiles", p) {
                                    // The first style added opens at its view, not one that failed.
                                    Ok(_) => style_view &= kind.is_none(),
                                    Err(e) => app.session.notify(format!("?{key}={}", message_with_address(&url, &e)), true),
                                }
                            }
                        }
                        // `?zarr=<url>` opens Add Zarr Variable on a store, its variables listed.
                        // Read as `?data=` is, so a `+` in the address stays a `+`.
                        if let Some(url) = params(links, "zarr", 1).into_iter().next()
                            && let Err(e) = app.run("ui.addZarr", serde_json::json!({"address": url}))
                        {
                            app.session.notify(format!("?zarr={}", message_with_address(&url, &e)), true);
                        }
                        // `?registry=<url>` opens the Plugin Manager on another plugin registry for this
                        // visit (a pull request's preview, say); installing still asks as usual.
                        if let Some(url) = param(&q, "registry").filter(|u| !u.is_empty())
                            && let Err(e) = app.run("ui.plugins", serde_json::json!({"open": true, "registry": url, "tab": "browse"}))
                        {
                            log::warn!("?registry={url}: {e}");
                        }
                    } else {
                        crate::embed::notify_skipped_startup_links(&mut app.session, &q, embedded);
                    }
                    if preview {
                        app.session.notify(
                            rustgis_ui_egui::tl!(
                                "This is a pull request preview. Previews share the browser's storage with each other, so this one saves nothing there: settings, AI provider keys and addresses, and plugin settings last until the page closes."
                            )
                            .to_string(),
                            false,
                        );
                    }
                    // The host page's `onReady` gets its command handle; under `?embed` the host page is ignored.
                    for (text, error) in crate::host_js::ready(&host_queue, &cc.egui_ctx, &notes) {
                        app.session.notify(text, error);
                    }
                    let embed = if embedded {
                        match Embed::listen(cc.egui_ctx.clone()) {
                            Ok(e) => Some(e),
                            Err(e) => {
                                log::error!("?embed: {e}");
                                None
                            }
                        }
                    } else {
                        None
                    };
                    Ok(Box::new(WebShell { app, inbox, notes, dirty, embed, host_queue, taken, taken_print: None }))
                }),
            )
            .await;
        if let Some(el) = document.get_element_by_id(LOADING_ID) {
            match result {
                Ok(()) => el.remove(),
                Err(e) => {
                    el.set_text_content(None);
                    // The browser orders right-to-left text itself.
                    let failed = rustgis_ui_egui::i18n::fmt_raw("RustGIS failed to start: {error}", &[("error", &format!("{e:?}"))]);
                    for line in [failed, rustgis_ui_egui::tl_raw!("A browser with WebGPU or WebGL2 is required.").to_string()] {
                        if let Ok(p) = document.create_element("p") {
                            let _ = p.set_attribute("dir", "auto");
                            p.set_text_content(Some(&line));
                            let _ = el.append_child(&p);
                        }
                    }
                }
            }
        }
    });
}

/// Map tiles and other downloads come through the browser's fetch (the app repaints when they
/// arrive).
fn install_fetcher() {
    rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::cache::set_fetcher_with_origin(|url, ceiling, done, omit| {
        wasm_bindgen_futures::spawn_local(crate::request::handoff(
            move |capture, still| async move { fetch_reached(&url, ceiling, capture, still, omit).await },
            done,
        ));
    });
}

/// How long the app waits for the setup its address names before it starts without it, and how
/// often it looks whether the setup has come.
const SETUP_WAIT: std::time::Duration = std::time::Duration::from_secs(15);
const SETUP_LOOK_MS: i32 = 50;

/// The setup at `url`, downloaded as any file is, or why it isn't here.
async fn fetch_setup(url: &str) -> Result<Vec<u8>, String> {
    let slot = std::sync::Arc::new(std::sync::Mutex::new(None));
    let land = slot.clone();
    rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::cache::download_detailed_with_origin(
        url,
        rustgis_ui_egui::SETUP_MAX_BYTES,
        Box::new(move |r| {
            let r = r.map(|fetched| fetched.bytes).map_err(|failure| failure.coded_message());
            *land.lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
        }),
    );
    let take = || slot.lock().unwrap_or_else(|e| e.into_inner()).take();
    let began = web_time::Instant::now();
    let landed = crate::request::landed_within(take, || began.elapsed() < SETUP_WAIT, || delay(SETUP_LOOK_MS)).await?;
    // Given up on, the download still ends by itself, and nothing reads it.
    landed.unwrap_or_else(|| Err(rustgis_ui_egui::tl!("it took too long to arrive").into()))
}

/// Up to `max` values of a query parameter that may repeat (`?data=a&data=b`), percent-decoded.
/// A `+` stays a `+` (it is one in a web address): a value holding `&`, `#` or a space must be
/// percent-encoded.
fn params(q: &str, key: &str, max: usize) -> Vec<String> {
    q.trim_start_matches('?')
        .split('&')
        .filter_map(|kv| kv.strip_prefix(key)?.strip_prefix('='))
        .filter(|raw| !raw.trim().is_empty())
        .take(max)
        .filter_map(|raw| js_sys::decode_uri_component(raw).ok().and_then(|s| s.as_string()))
        .filter(|v| !v.trim().is_empty())
        .collect()
}

/// A query parameter's value, percent-decoded.
fn param(q: &str, key: &str) -> Option<String> {
    let raw = q.trim_start_matches('?').split('&').find_map(|kv| kv.strip_prefix(key)?.strip_prefix('='))?;
    js_sys::decode_uri_component(&raw.replace('+', " ")).ok().and_then(|s| s.as_string())
}

/// Whether a query flag is set (`?blank`, `?embed`).
fn flag(q: &str, key: &str) -> bool {
    q.trim_start_matches('?').split('&').any(|kv| kv == key)
}

fn query() -> String {
    web_sys::window().and_then(|w| w.location().search().ok()).unwrap_or_default()
}

/// The page address's fragment (`#…`), as MapLibre's map links carry a position.
fn hash() -> String {
    web_sys::window().and_then(|w| w.location().hash().ok()).unwrap_or_default()
}

/// Reads dropped files asynchronously (browsers can't read them synchronously) into the inbox,
/// and mirrors the unsaved-changes flag for the `beforeunload` guard.
struct WebShell {
    app: RustGisApp,
    inbox: Inbox,
    /// Notices from files read off the frame.
    notes: Notes,
    dirty: Rc<Cell<bool>>,
    embed: Option<Embed>,
    /// Commands the host page asked for (`window.rustgisHost`, see `host.rs`), run on the next frame.
    host_queue: crate::host_js::Queue,
    /// The app's Ctrl (⌘) shortcuts, kept current for [`keep_app_shortcuts`].
    taken: TakenKeys,
    /// [`RustGisApp::shortcuts_fingerprint`] and [`RustGisApp::script_find_keys`] when `taken`
    /// was last filled.
    taken_print: Option<(u64, FindChords)>,
}

/// The app's Ctrl (⌘) shortcuts as (Alt, Shift, key), [`RustGisApp::command_keys`], and the Script
/// box's find chords, [`RustGisApp::script_find_keys`], shared with the page's key listener.
type TakenKeys = Rc<RefCell<(Vec<(bool, bool, egui::Key)>, FindChords)>>;

/// The link to the page that embeds the app (`?embed`; see `embed.rs`).
struct Embed {
    parent: web_sys::Window,
    /// Messages from the parent, as JSON, waiting for the next frame.
    queue: Rc<RefCell<Vec<serde_json::Value>>>,
    /// The origin of the parent's first message: the only one answered.
    origin: Rc<RefCell<Option<String>>>,
    changes: crate::embed::Changes,
}

impl Embed {
    /// Takes messages from the parent window and tells it the app is ready.
    fn listen(ctx: egui::Context) -> Result<Embed, String> {
        let err = |e: wasm_bindgen::JsValue| format!("{e:?}");
        let window = web_sys::window().ok_or("no window")?;
        let parent = window.parent().map_err(err)?.ok_or("no parent window")?;
        let (queue, origin) = (Rc::new(RefCell::new(Vec::new())), Rc::new(RefCell::new(None::<String>)));
        let (q, o, from) = (queue.clone(), origin.clone(), parent.clone());
        let on_message = wasm_bindgen::closure::Closure::<dyn FnMut(web_sys::MessageEvent)>::new(move |e: web_sys::MessageEvent| {
            if !e.source().is_some_and(|s| js_sys::Object::is(&s, &from)) {
                return;
            }
            let sender = e.origin();
            if !crate::embed::valid_origin(&sender) {
                return;
            }
            let mut origin = o.borrow_mut();
            if origin.as_deref().is_some_and(|known| known != sender) {
                return;
            }
            let Some(text) = js_sys::JSON::stringify(&e.data()).ok().and_then(|t| t.as_string()) else {
                return;
            };
            let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
                return;
            };
            if crate::embed::parse(&value).is_some() {
                origin.get_or_insert(sender);
                q.borrow_mut().push(value);
                ctx.request_repaint();
            }
        });
        window.add_event_listener_with_callback("message", on_message.as_ref().unchecked_ref()).map_err(err)?;
        on_message.forget();
        let embed = Embed { parent, queue, origin, changes: crate::embed::Changes::default() };
        // Nothing to hide in it, so it goes to whichever page embeds the app.
        embed.post(&crate::embed::ready(), "*");
        Ok(embed)
    }

    fn post(&self, msg: &serde_json::Value, origin: &str) {
        match js_sys::JSON::parse(&msg.to_string()) {
            Ok(v) => {
                if let Err(e) = self.parent.post_message(&v, origin) {
                    log::error!("couldn't post to the embedding page: {e:?}");
                }
            }
            Err(e) => log::error!("couldn't post to the embedding page: {e:?}"),
        }
    }

    /// Posts to the page that sent the first message; nothing before it has.
    fn answer(&self, msg: &serde_json::Value) {
        if let Some(origin) = self.origin.borrow().clone() {
            self.post(msg, &origin);
        }
    }

    /// Runs the page's messages, then posts the project once a change here has settled.
    fn exchange(&mut self, app: &mut RustGisApp, ctx: &egui::Context) {
        use crate::embed::{Msg, key, parse};
        let queued = std::mem::take(&mut *self.queue.borrow_mut());
        for value in queued {
            match parse(&value) {
                Some(Msg::Project(text)) => match app.open_peer_text(&text) {
                    Ok(_) => self.changes.seen(key(&app.session)),
                    Err(e) => app.session.notify(e, true),
                },
                Some(Msg::Run { id, command, params }) => {
                    let outcome = if crate::embed::runnable(&command) {
                        app.run(&command, params)
                    } else {
                        Err(format!("{command}: only the app's own commands (ui.*) run from the embedding page"))
                    };
                    self.answer(&crate::embed::result(id, outcome));
                }
                None => {}
            }
        }
        match self.changes.due(key(&app.session), web_time::Instant::now()) {
            (true, _) => match app.session.peer_text(rustgis_engine::Peer::Embedder) {
                Ok((text, report)) => {
                    self.answer(&crate::embed::project(&text));
                    report.notify(&mut app.session);
                }
                Err(e) => app.session.notify(e, true),
            },
            (false, Some(wait)) => ctx.request_repaint_after(wait),
            (false, None) => {}
        }
    }
}

impl WebShell {
    /// Keeps the key listener's shortcuts current: the shortcuts can be changed in the app, and
    /// the Script box takes its find chords only while it has the focus. Rebuilt only when one of
    /// them changed.
    fn follow_keys(&mut self, ctx: &egui::Context) {
        let find = self.app.script_find_keys(ctx);
        let print = (self.app.shortcuts_fingerprint(), find);
        if self.taken_print.as_ref() != Some(&print) {
            *self.taken.borrow_mut() = (self.app.command_keys(), print.1.clone());
            self.taken_print = Some(print);
        }
    }
}

impl eframe::App for WebShell {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        // The GPU map backend draws inside egui's wgpu pass; hand over the render state.
        self.app.set_render_state(frame.wgpu_render_state().cloned());
        let dropped = ctx.input_mut(|i| std::mem::take(&mut i.raw.dropped_files));
        let files: Vec<web_sys::File> = dropped
            .iter()
            .filter_map(|f| {
                let file = f.web_file().cloned();
                if file.is_none() {
                    log::error!("a dropped file without its browser file");
                }
                file
            })
            .collect();
        if !files.is_empty() {
            let (inbox, notes, ctx) = (self.inbox.clone(), self.notes.clone(), ctx.clone());
            wasm_bindgen_futures::spawn_local(async move {
                read_together(files, "", true, &inbox, notes).await;
                ctx.request_repaint();
            });
        }
        let notes = std::mem::take(&mut *self.notes.lock().unwrap_or_else(|e| e.into_inner()));
        for (text, error) in notes {
            self.app.session.notify(text, error);
        }
        let asked = self.host_queue.borrow_mut().take();
        for command in asked {
            let (id, params) = command.command();
            if let Err(e) = self.app.run(id, params) {
                self.app.session.notify(message_with_address(command.url(), &e), true);
            }
        }
        if let Some(embed) = &mut self.embed {
            embed.exchange(&mut self.app, ctx);
        }
        self.app.logic(ctx);
        self.dirty.set(self.app.session.dirty());
        self.follow_keys(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.app.ui(ui);
        // The pass may have moved the focus into the Script box, or out of it: a key pressed
        // before the next frame's `logic` is judged by where the focus is now.
        self.follow_keys(ui.ctx());
    }
}

/// Reads files picked or dropped together into the inbox, all at once, each Shapefile's loose
/// parts zipped into one (`gather_shapefiles`) so it opens as a layer; `mark` starts each name.
async fn read_together(mut files: Vec<web_sys::File>, mark: &str, data_upload: bool, inbox: &Inbox, notes: Notes) {
    let mut read = Vec::new();
    // The assistant's pictures: no more are read than a message takes, and those left out, or
    // too large, are said once each kind.
    let pictures = mark == rustgis_ui_egui::ASSISTANT_PICK;
    let most = rustgis_ui_egui::rustgis_assistant::attach::MAX_PER_MESSAGE;
    if pictures && files.len() > most {
        let names: Vec<String> = files.drain(most..).map(|f| f.name()).collect();
        let text = rustgis_ui_egui::i18n::fmt(
            "{names} weren't attached: a message takes at most {n} pictures",
            &[("names", &names.join(", ")), ("n", &most.to_string())],
        );
        notes.lock().unwrap_or_else(|e| e.into_inner()).push((text, true));
    }
    let metadata: Vec<_> = files.iter().map(|file| (file.name(), file.size())).collect();
    let markers = if mark.is_empty() || mark == rustgis_ui_egui::SHAPEFILE_PICK {
        crate::picker::cst_markers(metadata.iter().map(|(name, _)| name.clone()))
    } else {
        Default::default()
    };
    let (refused, errors) =
        if data_upload { crate::picker::refused_uploads(mark, &metadata, &markers) } else { (vec![false; files.len()], Vec::new()) };
    notes.lock().unwrap_or_else(|e| e.into_inner()).extend(errors.into_iter().map(|error| (error, true)));
    let mut too_large = Vec::new();
    for ((file, (name, size)), refused) in files.into_iter().zip(metadata).zip(refused) {
        if refused {
            continue;
        }
        // Data sidecars travel as presence markers; script and tool pickers keep their own reads.
        if markers.contains(&name.to_ascii_lowercase()) {
            read.push((name, Vec::new()));
            continue;
        }
        if mark.is_empty() && rustgis_engine::map::cim::is_file(&name) && size > rustgis_engine::map::cim::MAX_BYTES as f64 {
            let mb = (rustgis_engine::map::cim::MAX_BYTES >> 20).to_string();
            let text = rustgis_ui_egui::i18n::fmt("{name} is larger than {mb} MB", &[("name", &name), ("mb", &mb)]);
            notes.lock().unwrap_or_else(|e| e.into_inner()).push((text, true));
            continue;
        }
        let shortcut = mark == rustgis_ui_egui::SHORTCUT_PICK || (mark.is_empty() && name.to_ascii_lowercase().ends_with(".rgisshortcuts"));
        if shortcut && size > rustgis_ui_egui::SHORTCUT_FILE_MAX_BYTES as f64 {
            notes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push((rustgis_ui_egui::tl!("Shortcut file exceeds the size limit.").into(), true));
            continue;
        }
        if mark.is_empty()
            && let Some(text) = rustgis_ui_egui::setup_file_too_large(&name, size)
        {
            notes.lock().unwrap_or_else(|e| e.into_inner()).push((text, true));
            continue;
        }
        if mark.starts_with(rustgis_ui_egui::GCP_PICK) && size > rustgis_ui_egui::GCP_FILE_MAX_BYTES as f64 {
            let text = rustgis_ui_egui::gcp_file_too_large(&name);
            notes.lock().unwrap_or_else(|e| e.into_inner()).push((text, true));
            continue;
        }
        // Refuse oversized tool inputs before allocating their contents in Wasm.
        if mark == rustgis_ui_egui::TOOL_FILE_PICK && size > rustgis_engine::plugins::tools::MAX_FILE as f64 {
            let mb = (rustgis_engine::plugins::tools::MAX_FILE >> 20).to_string();
            let text = rustgis_ui_egui::i18n::fmt("{name} is larger than {mb} MB", &[("name", &name), ("mb", &mb)]);
            notes.lock().unwrap_or_else(|e| e.into_inner()).push((text, true));
            continue;
        }
        if mark == rustgis_ui_egui::SCRIPT_PICK && size > rustgis_ui_egui::SCRIPT_FILE_MAX_BYTES as f64 {
            let text = rustgis_ui_egui::i18n::fmt("{file} is larger than 1 MB", &[("file", &name)]);
            notes.lock().unwrap_or_else(|e| e.into_inner()).push((text, true));
            continue;
        }
        if pictures && size > rustgis_ui_egui::ASSISTANT_FILE_MAX_BYTES as f64 {
            too_large.push(name);
            continue;
        }
        if mark.starts_with(rustgis_ui_egui::MARKER_PICK) && size > rustgis_ui_egui::MARKER_FILE_MAX_BYTES as f64 {
            notes.lock().unwrap_or_else(|e| e.into_inner()).push((rustgis_ui_egui::marker_file_too_large().into(), true));
            continue;
        }
        if let Some(bytes) = crate::parts::read_file(file, notes.clone()).await {
            read.push((name, bytes));
        }
    }
    crate::picker::discard_failed_cst_markers(&mut read, &markers);
    if let Some(first) = too_large.first() {
        let why = rustgis_ui_egui::rustgis_assistant::attach::too_large(first.clone());
        let text = if too_large.len() == 1 {
            rustgis_ui_egui::i18n::note(&why)
        } else {
            // In logical order inside the count's message, which is put in display form once.
            let first = rustgis_ui_egui::i18n::note_raw(&why);
            rustgis_ui_egui::i18n::fmt(
                "{n} pictures weren't attached, such as {first}",
                &[("n", &too_large.len().to_string()), ("first", &first)],
            )
        };
        notes.lock().unwrap_or_else(|e| e.into_inner()).push((text, true));
    }
    // Requests with IDs expect an empty answer when cancelled or when their file cannot be read.
    if read.is_empty() && crate::picker::answers_empty(mark) {
        inbox.lock().unwrap_or_else(|e| e.into_inner()).push((mark.to_string(), Vec::new()));
    }
    let (read, problems) = rustgis_ui_egui::rustgis_engine::data::io::gather_shapefiles(read);
    notes.lock().unwrap_or_else(|e| e.into_inner()).extend(problems.into_iter().map(|p| (p, true)));
    inbox.lock().unwrap_or_else(|e| e.into_inner()).extend(read.into_iter().map(|(name, bytes)| (format!("{mark}{name}"), bytes)));
}

/// A pull request preview (`<meta name="rustgis-preview">`, added by the workflow that publishes
/// it). Every preview shares one origin with every other, whose pages are unreviewed code: what
/// one saves in the browser, another can read or change. A preview therefore keeps its settings
/// in memory for the visit (`embed::visit_prefs`) and reads nothing saved there; `index.html`
/// clears what earlier previews left and installs no service worker.
fn shared_preview() -> bool {
    web_sys::window().and_then(|w| w.document()).and_then(|d| d.query_selector("meta[name=\"rustgis-preview\"]").ok().flatten()).is_some()
}

fn storage() -> Option<web_sys::Storage> {
    web_sys::window().and_then(|w| w.local_storage().ok().flatten())
}

/// Where plugins keep what they remember (`host.settings`, `host.setSettings`): one localStorage
/// entry per plugin, `rustgis.plugin-settings.<id>`; embedded or in a pull request preview, memory
/// for the visit (as the preferences are: the page that embeds the app must not read what the user
/// saved on the site, and another preview must not read or change what this one saved).
/// A failure is reported to the plugin as a fixed text: what the browser's exception holds could
/// include what was being saved.
fn plugin_settings_storage(embedded: bool) -> rustgis_ui_egui::rustgis_engine::plugins::settings::BrowserStorage {
    use rustgis_ui_egui::rustgis_engine::plugins::settings::BrowserStorage;
    if embedded {
        let kept = Rc::new(RefCell::new(HashMap::<String, String>::new()));
        let (read, write, remove) = (kept.clone(), kept.clone(), kept);
        return BrowserStorage {
            read: Box::new(move |id: &str| -> Result<Option<String>, String> { Ok(read.borrow().get(id).cloned()) }),
            write: Box::new(move |id: &str, text: &str| -> Result<(), String> {
                write.borrow_mut().insert(id.to_string(), text.to_string());
                Ok(())
            }),
            remove: Box::new(move |id: &str| -> Result<(), String> {
                remove.borrow_mut().remove(id);
                Ok(())
            }),
        };
    }
    fn local_storage() -> Result<web_sys::Storage, String> {
        storage().ok_or_else(|| "the browser's storage isn't available".to_string())
    }
    fn key(id: &str) -> String {
        format!("rustgis.plugin-settings.{id}")
    }
    BrowserStorage {
        read: Box::new(|id: &str| -> Result<Option<String>, String> {
            local_storage()?.get_item(&key(id)).map_err(|_| "the browser refused the read".to_string())
        }),
        write: Box::new(|id: &str, text: &str| -> Result<(), String> {
            local_storage()?
                .set_item(&key(id), text)
                .map_err(|_| "the browser refused the write (its storage may be full or blocked)".to_string())
        }),
        remove: Box::new(|id: &str| -> Result<(), String> {
            local_storage()?.remove_item(&key(id)).map_err(|_| "the browser refused the removal".to_string())
        }),
    }
}

/// Decodes a PNG, JPEG or WebP picture with the browser's decoder (`createImageBitmap`, off the
/// page's thread) into the tile cache's RAW pixels: decoded in WebAssembly instead, a map's
/// arriving tiles held up its frames for tens of milliseconds each.
async fn decode_picture(bytes: &[u8]) -> Result<Vec<u8>, wasm_bindgen::JsValue> {
    use rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::cache::RAW;
    let window = web_sys::window().ok_or("no window")?;
    let parts = js_sys::Array::of1(&js_sys::Uint8Array::from(bytes));
    let blob = web_sys::Blob::new_with_u8_array_sequence(&parts)?;
    // No premultiplying or colour conversion on the way in (the canvas premultiplies, so pixels
    // nearly transparent come back a little rounded: no matter for a map tile).
    let options = web_sys::ImageBitmapOptions::new();
    options.set_premultiply_alpha(web_sys::PremultiplyAlpha::None);
    options.set_color_space_conversion(web_sys::ColorSpaceConversion::None);
    let bitmap: web_sys::ImageBitmap =
        wasm_bindgen_futures::JsFuture::from(window.create_image_bitmap_with_blob_and_image_bitmap_options(&blob, &options)?)
            .await?
            .dyn_into()?;
    let (w, h) = (bitmap.width(), bitmap.height());
    let pixels = read_bitmap(&bitmap, w, h);
    // Closed whatever happened: its memory goes now, not when the garbage collector finds it.
    bitmap.close();
    let pixels = pixels?;
    let mut raw = Vec::with_capacity(RAW.len() + 8 + pixels.len());
    raw.extend_from_slice(RAW);
    raw.extend_from_slice(&w.to_le_bytes());
    raw.extend_from_slice(&h.to_le_bytes());
    raw.extend_from_slice(&pixels);
    Ok(raw)
}

/// The straight RGBA pixels of a `w × h` bitmap, drawn into a canvas read back on the CPU.
fn read_bitmap(bitmap: &web_sys::ImageBitmap, w: u32, h: u32) -> Result<Vec<u8>, wasm_bindgen::JsValue> {
    if w == 0 || h == 0 || w > 4096 || h > 4096 {
        return Err("a picture of the wrong size".into());
    }
    let canvas = web_sys::OffscreenCanvas::new(w, h)?;
    let attributes = js_sys::Object::new();
    js_sys::Reflect::set(&attributes, &"willReadFrequently".into(), &true.into())?;
    let ctx: web_sys::OffscreenCanvasRenderingContext2d =
        canvas.get_context_with_context_options("2d", &attributes)?.ok_or("no 2D canvas")?.dyn_into()?;
    ctx.draw_image_with_image_bitmap(bitmap, 0.0, 0.0)?;
    Ok(ctx.get_image_data(0.0, 0.0, f64::from(w), f64::from(h))?.data().0)
}

/// How long NASA's Harmony may take to answer at all, where a fetch gives up when it stalls (a
/// tile, a part of a file read in place, the probe of an address): it makes the file it is asked
/// for (a NISAR subset took 45 to 80 seconds) before it sends a byte, then the answer's parts come
/// as any other's (#3884). A whole download the user named has no limit at all, Harmony's
/// included (`cache::gives_up_when_stalled`): it waits as long as the browser does.
const HARMONY_ANSWER_MS: i32 = 180_000;

/// A refusal's text (`HTTP 503`), with how long the server asked to be left when it says so in a
/// `Retry-After` header the browser lets the page read (its CORS rules must expose it).
fn refused(resp: &web_sys::Response) -> String {
    let wait = resp.headers().get("retry-after").ok().flatten();
    rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::failure::with_retry_after(
        format!("HTTP {}", resp.status()),
        resp.status(),
        wait.as_deref(),
    )
}

/// Downloads `url`, or the byte range it asks for (a PMTiles archive's part: see
/// `rustgis_tiles::cache::split_range`). A status in `omit` is an expected answer (a tile past a
/// map's edge): its failure isn't recorded, only noted once per server, as on the desktop. A
/// request carrying a login is recorded by its plain address and scrubbed text
/// ([`RequestDiagnostics::failed`]), never its binding or credential.
async fn fetch_bytes(
    url: &str,
    capture: Capture,
    still: Option<rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::cache::Still>,
    omit: &'static [u16],
) -> Result<Vec<u8>, String> {
    use rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::address::Reach;
    fetch_reached(url, Reach::Local, capture, still, omit).await.map(|fetched| fetched.bytes)
}

/// GET carries its inherited reach into final URL preparation and returns the normalized
/// credential-free destination with its bytes. Fetch never follows an opaque redirect.
async fn fetch_reached(
    url: &str,
    ceiling: rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::address::Reach,
    capture: Capture,
    still: Option<rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::cache::Still>,
    omit: &'static [u16],
) -> Result<rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::cache::Fetched, String> {
    use rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::{cache::RequestDiagnostics, failure::Failure};
    let mut diagnostics = RequestDiagnostics::with_capture(url, "GET", capture);
    diagnostics.omit_statuses(omit);
    // Whether it failed at its read's overall time limit: what it answers is then recorded as such.
    let past = std::cell::Cell::new(false);
    let answer = async {
        use rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::{address, cache, copernicus, earthdata, logins};
        let (promise, abort, range, tail, max, url, bound, authenticated, follows, carries) = crate::request::prepare_and_send(
            &still,
            || async {
                let window = web_sys::window().ok_or("no window")?;
                let gives_up = cache::gives_up_when_stalled(url, ceiling);
                // A data download carries its caller's budget (at most MAX_DOWNLOAD); other fetches use 64 MB.
                let (url, limit) = cache::split_download_limit(url);
                let max = limit.map(|n| n as u64).unwrap_or(64 << 20);
                let (url, tail) = cache::split_tail(url);
                let (url, range) = cache::split_range(url);
                if let Some((a, b)) = range
                    && cache::range_len(a, b).is_none()
                {
                    return Err("byte range is inverted or its length overflows".into());
                }
                // Share native GET routing: explicit service logins outrank implicit S3 endpoint signing.
                let bound = url;
                // The request context isn't held across the awaits, so preparation re-enters it: a
                // scope without reserved authority signs with no implicit S3 connection.
                let prepared = cache::with_optional_still(still.clone(), || cache::prepare_get(url))?;
                let url = prepared.url.as_str();
                let destination = check_destination(url, ceiling)?;
                // A connection's own ArcGIS token (already in the login's address) outranks the portal
                // sign-in: with one applied, the sign-in's token is neither renewed nor added.
                let target = logins::inherit(bound, url);
                let bare = prepared.bare();
                let mut login = if bare { None } else { logins::apply(&target).map_err(str::to_string)? };
                let explicit = login.as_ref().is_some_and(|applied| applied.arcgis);
                // An ArcGIS sign-in's token, for the portal and the servers it covers, renewed first when it
                // is about to expire. It goes as the request's `token` parameter, not a header: ArcGIS's
                // query endpoints answer the header's CORS preflight with an error.
                if !bare && !explicit {
                    crate::arcgis::renew_if_due(url, still.clone()).await;
                    crate::copernicus::renew_if_due(url, still.clone()).await;
                    cache::check_still(&still)?;
                    // The renewal suspended this request: its login is looked at once more.
                    login = logins::apply(&target).map_err(str::to_string)?;
                }
                let login_url = login.as_ref().map_or(url, |applied| applied.url.as_str());
                let arcgis = if bare || explicit {
                    None
                } else {
                    rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::arcgis_auth::with_token(login_url)
                };
                // A Copernicus Data Space sign-in's token goes to its data hosts only, as on the
                // desktop; the request then refuses any redirect, so it never leaves them.
                let copernicus = crate::request::copernicus_authorization(bare, login.is_some(), url);
                // An Earthdata Login token goes to its data hosts only, as on the desktop (#3884).
                // Harmony answers web pages; the DAACs' file servers refuse them, which the error
                // then says.
                let earthdata = crate::request::earthdata_authorization(bare, login.is_some(), url);
                // Only the request carries credentials: messages and cache keys keep the original address.
                let request = arcgis.as_deref().unwrap_or(login_url);
                // URL parsing in a browser can normalize a numeric or escaped hostname. Judge
                // that actual destination against the already checked, prepared address.
                let normalized = web_sys::Url::new(request).map_err(|_| "not a valid request address")?.href();
                address::check_reach(&normalized, ceiling)?;
                let others = prepared.signed || arcgis.is_some() || login.is_some() || copernicus.is_some();
                let authenticated = others || earthdata.is_some();
                let redirects = crate::request::redirects_for(earthdata.is_some(), others, url);
                let err = |e: wasm_bindgen::JsValue| {
                    if authenticated { "the browser couldn't process the authenticated request".to_string() } else { format!("{e:?}") }
                };
                let login_header = login.as_ref().and_then(|applied| applied.header.as_ref());
                let asked = match (range, tail) {
                    (Some((a, b)), _) => Some(format!("bytes={a}-{b}")),
                    (None, Some(n)) => Some(format!("bytes=-{n}")),
                    (None, None) => None,
                };
                let init = web_sys::RequestInit::new();
                // A cached success can belong to an earlier login at this same address.
                if login.is_some() {
                    init.set_cache(web_sys::RequestCache::NoStore);
                }
                // A tile, document or picture that stalls is given up (see `STALL_MS`), and so is a
                // read held to an overall time limit (a data cube summary's) past it.
                let limited = cache::read_time_limit(&still).is_some();
                // A limited read can't be held to its limit without one: refused, not read unlimited.
                let abort = match (limited, gives_up) {
                    (true, _) => Some(
                        web_sys::AbortController::new().map_err(|_| "the browser couldn't make a request it can stop, so this read, which is held to a time limit, isn't sent")?,
                    ),
                    (false, true) => web_sys::AbortController::new().ok(),
                    (false, false) => None,
                };
                if let Some(a) = &abort {
                    init.set_signal(Some(&a.signal()));
                }
                let token = copernicus.as_ref().or(earthdata.as_ref());
                if asked.is_some() || !prepared.headers.is_empty() || login_header.is_some() || token.is_some() {
                    let headers = web_sys::Headers::new().map_err(err)?;
                    if let Some(r) = &asked {
                        headers.set("Range", r).map_err(err)?;
                    }
                    for (k, v) in &prepared.headers {
                        if !login_header.is_some_and(|(name, _)| name.eq_ignore_ascii_case(k)) {
                            headers.set(k, v).map_err(err)?;
                        }
                    }
                    if let Some((name, value)) = login_header {
                        headers.set(name, value).map_err(err)?;
                    }
                    if let Some(auth) = token {
                        headers.set("Authorization", auth).map_err(err)?;
                    }
                    init.set_headers(&headers);
                }
                // Fetch hides a manual redirect's Location, so the app cannot check its next
                // destination: refused unless the Earthdata token is the request's one credential and
                // it goes to Harmony, whose redirect is followed and its landing address checked
                // below (`redirects_for`).
                init.set_redirect(redirect_mode(redirects));
                // Anonymous requests and those carrying a login omit cookies. OSM requires a
                // referrer for public tiles (#6306). Send only the origin, never the page path or query.
                if arcgis.is_some() || login.is_some() || token.is_some() || prepared.anonymous {
                    let policy = if crate::request::public_osm_tile_origin(&normalized, prepared.anonymous, authenticated) {
                        web_sys::ReferrerPolicy::Origin
                    } else {
                        web_sys::ReferrerPolicy::NoReferrer
                    };
                    init.set_referrer_policy(policy);
                    init.set_credentials(web_sys::RequestCredentials::Omit);
                }
                let follows = redirects == crate::request::Redirects::Follow;
                Ok((window, normalized, init, abort, range, tail, max, destination, bound.to_string(), authenticated, follows, !bare && login.is_none()))
            },
            |(window, request, init, abort, range, tail, max, url, bound, authenticated, follows, carries)| {
                (window.fetch_with_str_and_init(&request, &init), abort, range, tail, max, url, bound, authenticated, follows, carries)
            },
        )
        .await?;
        let err = |e: wasm_bindgen::JsValue| {
            if authenticated { "the browser couldn't process the authenticated request".to_string() } else { format!("{e:?}") }
        };
        // Harmony makes its file before it answers: its answer is waited for longer.
        let answer_ms = if earthdata::answers_pages(&url) { HARMONY_ANSWER_MS } else { STALL_MS };
        // The browser's own timer ran out: a network timeout (#4972), as the native transport's is.
        let stalled = |ms: i32| ErrorCode::NetworkTimeout.message(format!("{STALLED} {} seconds", ms / 1000));
        // A data cube summary's read (#3883) is held to an overall time limit from when it is
        // sent: its answer and its whole body come in by then, or it fails, naming the file and
        // the limit, and nothing of it is kept.
        let limit = cache::read_time_limit(&still);
        let deadline = limit.map(|limit| web_time::Instant::now() + limit);
        let past_limit = || {
            past.set(true);
            limit.map_or_else(String::new, |limit| {
                ErrorCode::NetworkTimeout.message(message_with_address(&url, &cache::past_read_limit(limit)))
            })
        };
        let result = async {
            // A refused fetch is an opaque TypeError ("Failed to fetch") by design. Keep its message
            // only on requests without a login: even a browser's error may repeat credentials.
            let (wait, limited) = body::step_ms(answer_ms, deadline, web_time::Instant::now()).unwrap_or((1, true));
            let resp: web_sys::Response = unless_stalled(promise, abort.as_ref(), wait)
                .await
                .ok_or_else(|| {
                    diagnostics.timed_out();
                    if limited { past_limit() } else { stalled(answer_ms) }
                })?
                .map_err(|e| {
                    // A NASA file server that refuses every web page: where to read it instead.
                    if let Some(said) = crate::request::page_refused(&url) {
                        return said;
                    }
                    let why = if authenticated {
                        "the authenticated request failed".to_string()
                    } else {
                        e.dyn_ref::<js_sys::Error>().map(|e| String::from(e.message())).unwrap_or_else(|| err(e))
                    };
                    format!(
                        "{BROWSER_UNREACHABLE} (offline, blocked by a browser extension or the network, or the server doesn't accept requests from web pages): {why}"
                    )
                })?
                .dyn_into()
                .map_err(err)?;
            diagnostics.answered(resp.status());
            if resp.status() == 0
                && let Some(said) = crate::request::page_refused(&url)
            {
                return Err(said);
            }
            check_redirect(&resp)?;
            // A redirect followed (the Earthdata token's, #3884): one to Earthdata Login is the
            // token refused, as on the desktop; the final address is held to the request's reach
            // before any of its bytes are used.
            let reached = if follows && resp.redirected() {
                let at = resp.url();
                if earthdata::is_login(&at) {
                    return Err(earthdata::refused_message(&url));
                }
                Some(check_destination(&at, ceiling)?)
            } else {
                None
            };
            // A data host refusing the request (or the token): say what to do.
            if resp.status() == 401 && copernicus::is_data_host(&url) {
                return Err(copernicus::refused_message(&url));
            }
            // As on the desktop, by the address that answered: a presigned hop isn't NASA's.
            if crate::request::earthdata_refused(resp.status(), carries, reached.as_deref().unwrap_or(&url)) {
                return Err(earthdata::refused_message(&url));
            }
            if !resp.ok() {
                return Err(refused(&resp));
            }
            // A range or the last bytes answered (206) with other octets than asked for: never read
            // as them (#4126, #4590), and its body let go, as `body::read` does with the answers it refuses.
            let content_range = resp.headers().get("content-range").ok().flatten();
            if let Some(why) = crate::request::other_octets_refused(&url, range, tail, resp.status(), content_range.as_deref()) {
                if let Some(stream) = resp.body() {
                    body::cancel(stream.cancel());
                }
                return Err(why);
            }
            let bytes = body::read(&resp, max, range, tail, abort.as_ref(), deadline, err).await.map_err(|error| match error {
                body::Error::Range => message_with_address(&url, cache::NO_RANGES),
                body::Error::LongerPart => message_with_address(&url, &cache::longer_part(range, tail)),
                body::Error::TooLarge(limit) => format!("{LARGER_THAN} {limit} bytes"),
                body::Error::HeaderTooLarge(len) => format!("{len} bytes is too large"),
                body::Error::Stalled => {
                    diagnostics.timed_out();
                    stalled(STALL_MS)
                }
                body::Error::PastLimit => {
                    diagnostics.timed_out();
                    past_limit()
                }
                body::Error::Read(why) => why,
            })?;
            // Nor is one holding fewer octets than it names (#4590).
            let sent = resp.headers().get("content-length").ok().flatten().and_then(|v| v.trim().parse().ok());
            if resp.status() == 206
                && (range.is_some() || tail.is_some())
                && let Some(why) = cache::short_part(content_range.as_deref(), sent, bytes.len() as u64)
            {
                return Err(message_with_address(&url, &why));
            }
            let validators = cache::Validators::from_headers(
                resp.headers().get("etag").ok().flatten().as_deref(),
                resp.headers().get("last-modified").ok().flatten().as_deref(),
            );
            // A followed redirect's file comes from where it was read (no login rode it there).
            let origin = match &reached {
                Some(at) => address::Origin::named(at).narrow_reach(ceiling),
                None => address::Origin::named(&url).retain_binding(&bound)?,
            };
            Ok(cache::Fetched { validators, bytes, origin })
        }
        .await;
        cache::check_still(&still)?;
        logins::check(&bound).map_err(str::to_string)?;
        result.map_err(|error| crate::request::fetch_error(&url, error, authenticated))
    }
    .await;
    let answer = diagnostics.record(answer.map_err(|e| Failure::new(url, e))).map_err(|failure| failure.message);
    // Recorded as it is answered, so a reader knows it by what it is (`cache::is_past_read_limit`).
    if let (true, Err(message)) = (past.get(), &answer) {
        rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::cache::note_past_read_limit(message);
    }
    answer
}

/// POSTs a request body as its content type and reads the answer (at most the request's
/// `Post::max`), without following redirects; an error status is `HTTP <status>`.
async fn post_body(
    url: &str,
    ceiling: rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::address::Reach,
    post: &rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::cache::Post,
    capture: Capture,
    still: Option<rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::cache::Still>,
) -> Result<rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::cache::Fetched, String> {
    use rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::{cache::RequestDiagnostics, failure::Failure};
    let mut diagnostics = RequestDiagnostics::with_capture(url, "POST", capture);
    let answer = async {
        use rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::{cache, logins, s3};
        let (promise, authenticated) = crate::request::prepare_and_send(
            &still,
            || async {
                let window = web_sys::window().ok_or("no window")?;
                logins::check(url).map_err(str::to_string)?;
                // Preparation supplies the reached URL, never GET signing headers for a POST.
                // The request context isn't held across the awaits, so preparation re-enters it
                // (a scope without reserved authority signs with no implicit S3 connection).
                let prepared = cache::with_optional_still(still.clone(), || s3::prepare(logins::inner(url)))?;
                if prepared.signed {
                    return Err("S3 signed JSON POST requests are not supported.".into());
                }
                let destination = check_destination(&prepared.url, ceiling)?;
                let target = logins::inherit(url, &destination);
                let login = if prepared.anonymous { None } else { logins::apply(&target).map_err(str::to_string)? };
                let request = match &login {
                    Some(applied) => check_destination(&applied.url, ceiling)?,
                    None => destination,
                };
                let err = |e: wasm_bindgen::JsValue| {
                    if login.is_some() { "the browser couldn't process the authenticated request".to_string() } else { format!("{e:?}") }
                };
                let init = web_sys::RequestInit::new();
                init.set_method("POST");
                init.set_redirect(web_sys::RequestRedirect::Error);
                let headers = web_sys::Headers::new().map_err(err)?;
                let login_header = login.as_ref().and_then(|applied| applied.header.as_ref());
                for (name, value) in [("Content-Type", post.content_type), ("Accept", post.accept())] {
                    if !login_header.is_some_and(|(login_name, _)| login_name.eq_ignore_ascii_case(name)) {
                        headers.set(name, value).map_err(err)?;
                    }
                }
                if let Some((name, value)) = login_header {
                    headers.set(name, value).map_err(err)?;
                }
                init.set_headers(&headers);
                init.set_body(&wasm_bindgen::JsValue::from_str(&post.body));
                // No referrer from a credential-bearing address; an anonymous request sends no cookies.
                if login.is_some() || prepared.anonymous {
                    init.set_referrer_policy(web_sys::ReferrerPolicy::NoReferrer);
                    init.set_credentials(web_sys::RequestCredentials::Omit);
                }
                Ok((window, request, init, login.is_some()))
            },
            |(window, request, init, authenticated)| (window.fetch_with_str_and_init(&request, &init), authenticated),
        )
        .await?;
        let err = |e: wasm_bindgen::JsValue| {
            if authenticated { "the browser couldn't process the authenticated request".to_string() } else { format!("{e:?}") }
        };
        let result = async {
            let resp: web_sys::Response = wasm_bindgen_futures::JsFuture::from(promise)
                .await
                .map_err(|_| format!("{BROWSER_UNREACHABLE} (offline, or the server doesn't accept requests from web pages)"))?
                .dyn_into()
                .map_err(err)?;
            diagnostics.answered(resp.status());
            if !resp.ok() {
                return Err(refused(&resp));
            }
            // Too large by its header: refused before it is read. Else read a chunk at a time, so
            // an answer larger than allowed is cut off as soon as it is, never held whole.
            if let Ok(Some(len)) = resp.headers().get("content-length").map(|v| v.and_then(|s| s.parse::<u64>().ok()))
                && len > post.max as u64
            {
                return Err(format!("{len} bytes is too large"));
            }
            let mut bytes: Vec<u8> = Vec::new();
            if let Some(body) = resp.body() {
                let reader: web_sys::ReadableStreamDefaultReader =
                    body.get_reader().dyn_into().map_err(|_| "the response has no readable body".to_string())?;
                loop {
                    let chunk = wasm_bindgen_futures::JsFuture::from(reader.read()).await.map_err(err)?;
                    if js_sys::Reflect::get(&chunk, &"done".into()).ok().and_then(|d| d.as_bool()).unwrap_or(true) {
                        break;
                    }
                    let value = js_sys::Uint8Array::new(&js_sys::Reflect::get(&chunk, &"value".into()).map_err(err)?);
                    if bytes.len().saturating_add(value.length() as usize) > post.max {
                        body::cancel(reader.cancel());
                        return Err(format!("{LARGER_THAN} {} bytes", post.max));
                    }
                    bytes.extend_from_slice(&value.to_vec());
                }
            }
            let destination = check_destination(&resp.url(), ceiling)?;
            let origin = cache::Fetched {
                validators: Default::default(),
                bytes,
                origin: rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::address::Origin::named(&destination)
                    .retain_binding(url)?
                    .narrow_reach(ceiling),
            };
            Ok(origin)
        }
        .await;
        cache::check_still(&still)?;
        logins::check(url).map_err(str::to_string)?;
        result.map_err(|error| crate::request::fetch_error(url, error, authenticated))
    }
    .await;
    diagnostics.record(answer.map_err(|e| Failure::new(url, e))).map_err(|failure| failure.message)
}

/// Asks for an address's headers (`HEAD`): a TIFF header's announced length and the type. The
/// browser shows a page `X-TIFF-Header-Length` only when the server exposes it
/// (`Access-Control-Expose-Headers`); without it, the header is read as any other file's.
async fn head(
    url: &str,
    ceiling: rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::address::Reach,
    capture: Capture,
    still: Option<rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::cache::Still>,
) -> Result<rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::cache::Head, String> {
    use rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::{cache::RequestDiagnostics, failure::Failure};
    let mut diagnostics = RequestDiagnostics::with_capture(url, "HEAD", capture);
    // Whether it failed at its read's overall time limit, as `fetch_reached` records it.
    let past = std::cell::Cell::new(false);
    let answer = async {
        use rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::{cache, earthdata, logins, s3};
        let sent = crate::request::prepare_and_send(
            &still,
            || async {
                let window = web_sys::window().ok_or("no window")?;
                logins::check(url).map_err(str::to_string)?;
                let bound = url;
                // The request context isn't held across the awaits, so preparation re-enters it
                // (a scope without reserved authority signs with no implicit S3 connection).
                let prepared = cache::with_optional_still(still.clone(), || s3::prepare(logins::inner(url)))?;
                // A request signed for S3 is signed for a GET.
                if prepared.signed {
                    return Ok(None);
                }
                let destination = check_destination(&prepared.url, ceiling)?;
                let target = logins::inherit(bound, &destination);
                let login = if prepared.anonymous { None } else { logins::apply(&target).map_err(str::to_string)? };
                let request = match &login {
                    Some(applied) => check_destination(&applied.url, ceiling)?,
                    None => destination.clone(),
                };
                // The Earthdata Login token, as `fetch_reached` sends it (#3884).
                let earthdata = crate::request::earthdata_authorization(prepared.anonymous, login.is_some(), &destination);
                let authenticated = login.is_some() || earthdata.is_some();
                let redirects = crate::request::redirects_for(earthdata.is_some(), login.is_some(), &destination);
                let err = |e: wasm_bindgen::JsValue| {
                    if authenticated { "the browser couldn't process the authenticated request".to_string() } else { format!("{e:?}") }
                };
                let init = web_sys::RequestInit::new();
                init.set_method("HEAD");
                init.set_redirect(redirect_mode(redirects));
                // A read held to an overall time limit (a data cube summary's, #3883) can be
                // stopped at it, as `fetch_reached` does; refused when the browser can't.
                let abort = match cache::read_time_limit(&still) {
                    Some(_) => Some(web_sys::AbortController::new().map_err(
                        |_| "the browser couldn't make a request it can stop, so this read, which is held to a time limit, isn't sent",
                    )?),
                    None => None,
                };
                if let Some(a) = &abort {
                    init.set_signal(Some(&a.signal()));
                }
                let login_header = login.as_ref().and_then(|applied| applied.header.as_ref());
                if !prepared.headers.is_empty() || login_header.is_some() || earthdata.is_some() {
                    let headers = web_sys::Headers::new().map_err(err)?;
                    for (k, v) in &prepared.headers {
                        if !login_header.is_some_and(|(name, _)| name.eq_ignore_ascii_case(k)) {
                            headers.set(k, v).map_err(err)?;
                        }
                    }
                    if let Some((name, value)) = login_header {
                        headers.set(name, value).map_err(err)?;
                    }
                    if let Some(auth) = &earthdata {
                        headers.set("Authorization", auth).map_err(err)?;
                    }
                    init.set_headers(&headers);
                }
                // No referrer from a credential-bearing address; an anonymous request sends no cookies.
                if authenticated || prepared.anonymous {
                    init.set_referrer_policy(web_sys::ReferrerPolicy::NoReferrer);
                    init.set_credentials(web_sys::RequestCredentials::Omit);
                }
                let follows = redirects == crate::request::Redirects::Follow;
                Ok(Some((window, request, init, abort, destination, authenticated, follows, !prepared.anonymous && login.is_none())))
            },
            |request| {
                request.map(|(window, request, init, abort, url, authenticated, follows, carries)| {
                    (window.fetch_with_str_and_init(&request, &init), abort, url, authenticated, follows, carries)
                })
            },
        )
        .await?;
        let Some((promise, abort, reached, authenticated, follows, carries)) = sent else { return Ok(cache::Head::default()) };
        // Held to the read's overall time limit from when it is sent: past it, aborted and failed,
        // naming the file and the limit, as `fetch_reached` does.
        let limit = cache::read_time_limit(&still);
        let deadline = limit.map(|limit| web_time::Instant::now() + limit);
        let err = |e: wasm_bindgen::JsValue| {
            if authenticated { "the browser couldn't process the authenticated request".to_string() } else { format!("{e:?}") }
        };
        let result = async {
            let answered = match (limit, deadline) {
                (Some(limit), Some(deadline)) => {
                    let (wait, _) = body::step_ms(i32::MAX, Some(deadline), web_time::Instant::now()).unwrap_or((1, true));
                    unless_stalled(promise, abort.as_ref(), wait).await.ok_or_else(|| {
                        diagnostics.timed_out();
                        past.set(true);
                        ErrorCode::NetworkTimeout.message(message_with_address(url, &cache::past_read_limit(limit)))
                    })?
                }
                _ => wasm_bindgen_futures::JsFuture::from(promise).await,
            };
            let resp: web_sys::Response = answered
                .map_err(|_| {
                    // A NASA file server that refuses every web page: where to read it instead.
                    crate::request::page_refused(&reached)
                        .unwrap_or_else(|| format!("{BROWSER_UNREACHABLE} (offline, or the server doesn't accept requests from web pages)"))
                })?
                .dyn_into()
                .map_err(err)?;
            diagnostics.answered(resp.status());
            if resp.status() == 0
                && let Some(said) = crate::request::page_refused(&reached)
            {
                return Err(said);
            }
            check_redirect(&resp)?;
            // A redirect followed (the Earthdata token's): to Earthdata Login, the token refused;
            // elsewhere, held to the request's reach before its headers are used.
            let answered = if follows && resp.redirected() {
                let at = resp.url();
                if earthdata::is_login(&at) {
                    return Err(earthdata::refused_message(&reached));
                }
                Some(check_destination(&at, ceiling)?)
            } else {
                None
            };
            // As the GET does, by the address that answered: a presigned hop isn't NASA's.
            if crate::request::earthdata_refused(resp.status(), carries, answered.as_deref().unwrap_or(&reached)) {
                return Err(earthdata::refused_message(&reached));
            }
            if !resp.ok() {
                return Err(refused(&resp));
            }
            let header = |k: &str| resp.headers().get(k).ok().flatten();
            Ok(cache::Head {
                tiff_header_length: header("x-tiff-header-length").as_deref().and_then(cache::tiff_header_length),
                content_type: header("content-type"),
                // Seen only where the server exposes it to pages.
                accepts_ranges: header("accept-ranges").as_deref().is_some_and(cache::accepts_byte_ranges),
            })
        }
        .await;
        cache::check_still(&still)?;
        logins::check(url).map_err(str::to_string)?;
        result.map_err(|error| crate::request::fetch_error(&reached, error, authenticated))
    }
    .await;
    let answer = diagnostics.record(answer.map_err(|e| Failure::new(url, e))).map_err(|failure| failure.message);
    if let (true, Err(message)) = (past.get(), &answer) {
        rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::cache::note_past_read_limit(message);
    }
    answer
}

/// Checks the URL as the browser parses it, before any request or login renewal is sent.
fn check_destination(url: &str, ceiling: rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::address::Reach) -> Result<String, String> {
    crate::request::destination(url, ceiling, |url| {
        web_sys::Url::new(url).map(|normalized| normalized.href()).map_err(|_| "not a valid request address".into())
    })
}

/// The Fetch redirect mode of a request's [`crate::request::Redirects`].
fn redirect_mode(redirects: crate::request::Redirects) -> web_sys::RequestRedirect {
    match redirects {
        crate::request::Redirects::Manual => web_sys::RequestRedirect::Manual,
        crate::request::Redirects::Follow => web_sys::RequestRedirect::Follow,
        crate::request::Redirects::Refuse => web_sys::RequestRedirect::Error,
    }
}

/// A manual redirect is an opaque, zero-status response: Fetch exposes no Location to check.
/// Other zero-status responses are unusable too; none is treated as a successful download.
fn check_redirect(response: &web_sys::Response) -> Result<(), String> {
    if response.status() == 0 {
        Err(rustgis_ui_egui::tl!("The browser cannot verify this redirect's destination. Use the final service address.").into())
    } else {
        Ok(())
    }
}

/// Makes an HTTP request (the AI assistant's calls to its model), returning the response of any
/// status.
async fn http(
    req: rustgis_ui_egui::rustgis_assistant::HttpRequest,
) -> Result<rustgis_ui_egui::rustgis_assistant::HttpResponse, rustgis_ui_egui::rustgis_assistant::Error> {
    use rustgis_ui_egui::rustgis_assistant::provider::{allowed_url, reply_limit};
    use rustgis_ui_egui::rustgis_assistant::{Error, error::TransportFailure};
    let limit = reply_limit(&req);
    let err = |e: wasm_bindgen::JsValue| format!("{e:?}");
    if !allowed_url(&req.url) {
        return Err(crate::request::disallowed_assistant_url_error(&req.url).into());
    }
    let window = web_sys::window().ok_or("no window")?;
    let init = web_sys::RequestInit::new();
    init.set_method(req.method);
    // The API key is never carried on to another address; no cookies or referrer leave with it.
    init.set_redirect(web_sys::RequestRedirect::Error);
    init.set_credentials(web_sys::RequestCredentials::Omit);
    init.set_referrer_policy(web_sys::ReferrerPolicy::NoReferrer);
    let headers = web_sys::Headers::new().map_err(err)?;
    for (k, v) in &req.headers {
        headers.set(k, v).map_err(err)?;
    }
    init.set_headers(&headers);
    if let Some(body) = &req.body {
        init.set_body(&wasm_bindgen::JsValue::from_str(body));
    }
    // A failed fetch here is usually the provider refusing browser requests (CORS) or no network.
    let resp: web_sys::Response = wasm_bindgen_futures::JsFuture::from(window.fetch_with_str_and_init(&req.url, &init))
        .await
        .map_err(|_| {
            Error::transport(
                TransportFailure::Unavailable,
                "couldn't reach the provider (offline, or it doesn't accept requests from web pages)",
            )
        })?
        .dyn_into()
        .map_err(err)?;
    let status = resp.status();
    // The headers the assistant reads (a browser shows only those the provider exposes).
    let headers: Vec<(String, String)> = rustgis_ui_egui::rustgis_assistant::provider::KEPT_HEADERS
        .into_iter()
        .filter_map(|h| Some((h.to_string(), resp.headers().get(h).ok().flatten()?)))
        .collect();
    // Too large by its header: refused before it is read.
    if let Ok(Some(len)) = resp.headers().get("content-length").map(|v| v.and_then(|s| s.parse::<u64>().ok()))
        && len > limit as u64
    {
        return Err(format!("{len} bytes is too large").into());
    }
    let buf = wasm_bindgen_futures::JsFuture::from(resp.array_buffer().map_err(err)?).await.map_err(err)?;
    let bytes = js_sys::Uint8Array::new(&buf);
    if bytes.length() as usize > limit {
        return Err(format!("{} bytes is too large", bytes.length()).into());
    }
    Ok(rustgis_ui_egui::rustgis_assistant::HttpResponse { status, body: bytes.to_vec(), headers })
}

/// The browser's clipboard, where a page may read it: a secure context (HTTPS, or this computer)
/// whose `navigator.clipboard` has `readText`.
fn clipboard() -> Option<web_sys::Clipboard> {
    let window = web_sys::window().filter(web_sys::Window::is_secure_context)?;
    let navigator = window.navigator();
    let clipboard = js_sys::Reflect::get(&navigator, &"clipboard".into()).ok().filter(|c| !c.is_null_or_undefined())?;
    js_sys::Reflect::get(&clipboard, &"readText".into()).ok().filter(wasm_bindgen::JsValue::is_function)?;
    Some(navigator.clipboard())
}

/// Waits `ms`; an error when no timer can be set (the caller gives up rather than spin).
pub(crate) async fn delay(ms: i32) -> Result<(), String> {
    let window = web_sys::window().ok_or("no window")?;
    let mut timed = Ok(());
    let promise = js_sys::Promise::new(&mut |resolve, _| {
        timed = window.set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, ms).map(drop);
    });
    timed.map_err(|_| "the browser could not schedule a timer".to_string())?;
    wasm_bindgen_futures::JsFuture::from(promise).await.map(drop).map_err(|e| format!("{e:?}"))
}

/// The browser's services. Embedded, settings live in memory for the visit: the page that embeds
/// the app must not read what the user saved on the site.
/// `?embed` and a pull request preview never touch browser storage: embedded, preferences aren't
/// kept (the page that embeds the app holds the work) and plugin settings last for the visit; in a
/// preview, both last for the visit.
fn services(
    inbox: Inbox,
    font_inbox: Inbox,
    notes: Notes,
    ctx: egui::Context,
    embedded: bool,
    preview: bool,
    host_queue: crate::host_js::Queue,
) -> Services {
    rustgis_ui_egui::rustgis_engine::cooperative::install(|resume| {
        wasm_bindgen_futures::spawn_local(async move {
            let result = delay(0).await.map_err(|_| "the browser could not schedule the next part of the read".to_string());
            resume(result);
        });
    });
    // Their pictures are decoded by the browser, off the page's thread.
    rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::cache::set_image_decoder(|bytes, done| {
        wasm_bindgen_futures::spawn_local(async move {
            match decode_picture(&bytes).await {
                Ok(raw) => done(Ok(raw)),
                // The browser can't: decoded in WebAssembly instead.
                Err(e) => {
                    log::debug!("the browser didn't decode a picture: {e:?}");
                    done(Err(bytes))
                }
            }
        });
    });
    // So are HEAD requests (a GeoTIFF made on request saying how long its header is).
    rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::cache::set_header(|url, ceiling, done| {
        wasm_bindgen_futures::spawn_local(crate::request::handoff(
            move |capture, still| async move { head(&url, ceiling, capture, still).await },
            done,
        ));
    });
    // So are JSON documents POSTed (the NLDI's flowtrace).
    rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::cache::set_poster_with_origin(|url, ceiling, post, done| {
        wasm_bindgen_futures::spawn_local(crate::request::handoff(
            move |capture, still| async move { post_body(&url, ceiling, &post, capture, still).await },
            done,
        ));
    });
    // So are the token requests of ArcGIS connections made from a user and password.
    rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::arcgis_token::set_generator(crate::arcgis::generate_token);
    let open_inbox = inbox.clone();
    let font_ctx = ctx.clone();
    let (gl_list_ctx, gl_run_ctx) = (ctx.clone(), ctx.clone());
    let font_sink = font_inbox.clone();
    let fetch_ctx = ctx.clone();
    let http_ctx = ctx.clone();
    let (pref_notes, pref_ctx) = (notes.clone(), ctx.clone());
    let (checked_notes, checked_ctx) = (notes.clone(), ctx.clone());
    // Report each distinct browser storage failure kind at most once per session (even when kinds
    // alternate) so repeated edits under full or unavailable storage never flood notices or
    // repaint loops.
    let storage_errs_said: Rc<std::cell::RefCell<std::collections::BTreeSet<String>>> =
        Rc::new(std::cell::RefCell::new(std::collections::BTreeSet::new()));
    let checked_storage_errs = storage_errs_said.clone();
    fn report_storage_err(
        said: &std::cell::RefCell<std::collections::BTreeSet<String>>,
        notes: &Notes,
        ctx: &egui::Context,
        key: &str,
        detail: String,
    ) {
        log::warn!("couldn't save preference {key} to browser storage: {detail}");
        if !said.borrow_mut().insert(detail.clone()) {
            return;
        }
        let text = rustgis_ui_egui::i18n::fmt(
            "Settings could not be saved in browser storage ({detail}). Changes apply only to this session.",
            &[("detail", &detail)],
        );
        notes.lock().unwrap_or_else(|e| e.into_inner()).push((text, false));
        ctx.request_repaint();
    }
    let (load_pref, save_pref) = if preview && !embedded {
        crate::embed::visit_prefs()
    } else {
        crate::embed::pref_pair(
            embedded,
            |key: &str| storage().and_then(|s| s.get_item(&format!("rustgis.{key}")).ok().flatten()),
            move |key: &str, value: &str| {
                let Some(s) = storage() else {
                    report_storage_err(
                        &storage_errs_said,
                        &pref_notes,
                        &pref_ctx,
                        key,
                        rustgis_ui_egui::tl!("localStorage is unavailable").to_string(),
                    );
                    return;
                };
                if let Err(err) = s.set_item(&format!("rustgis.{key}"), value) {
                    let detail =
                        js_sys::Reflect::get(&err, &"name".into()).ok().and_then(|n| n.as_string()).unwrap_or_else(|| format!("{err:?}"));
                    report_storage_err(&storage_errs_said, &pref_notes, &pref_ctx, key, detail);
                }
            },
        )
    };
    // Browser `localStorage` has no cross-tab lock (HTML standard), so this adapter validates
    // synchronously against the live `localStorage` entry immediately before writing rather than
    // holding a cross-process lock as native desktop/mobile do.
    let update_pref_checked: Option<
        Box<dyn Fn(&str, &mut dyn FnMut(Option<&str>) -> Result<Option<String>, ()>) -> rustgis_ui_egui::PrefUpdate>,
    > = if embedded || preview {
        None
    } else {
        Some(Box::new(move |key: &str, value: &mut dyn FnMut(Option<&str>) -> Result<Option<String>, ()>| {
            use rustgis_ui_egui::PrefUpdate;
            let Some(s) = storage() else {
                report_storage_err(
                    &checked_storage_errs,
                    &checked_notes,
                    &checked_ctx,
                    key,
                    rustgis_ui_egui::tl!("localStorage is unavailable").to_string(),
                );
                return PrefUpdate::Failed;
            };
            let full_key = format!("rustgis.{key}");
            let held = match s.get_item(&full_key) {
                Ok(v) => v,
                Err(err) => {
                    let detail =
                        js_sys::Reflect::get(&err, &"name".into()).ok().and_then(|n| n.as_string()).unwrap_or_else(|| format!("{err:?}"));
                    report_storage_err(&checked_storage_errs, &checked_notes, &checked_ctx, key, detail);
                    return PrefUpdate::Failed;
                }
            };
            match value(held.as_deref()) {
                Err(()) => PrefUpdate::Refused,
                Ok(None) => PrefUpdate::Unchanged,
                Ok(Some(next)) => match s.set_item(&full_key, &next) {
                    Ok(()) => PrefUpdate::Saved,
                    Err(err) => {
                        let detail = js_sys::Reflect::get(&err, &"name".into())
                            .ok()
                            .and_then(|n| n.as_string())
                            .unwrap_or_else(|| format!("{err:?}"));
                        report_storage_err(&checked_storage_errs, &checked_notes, &checked_ctx, key, detail);
                        PrefUpdate::Failed
                    }
                },
            }
        }))
    };
    // Plugins' settings, bound before `with_services` restores the plugins that were installed.
    rustgis_ui_egui::rustgis_engine::plugins::settings::set_browser_storage(plugin_settings_storage(embedded || preview));
    let arcgis_ctx = ctx.clone();
    let copernicus_ctx = ctx.clone();
    let clipboard_ctx = ctx.clone();
    let (save_notes, save_ctx) = (notes.clone(), ctx.clone());
    Services {
        save_project: None,
        // The browser's camera isn't asked yet (a phone's shell asks its own).
        take_photo: None,
        // The browser gives egui's own fields its typing: no text field of its own is needed.
        enter_text: None,
        // A text field's Paste: the page reads the clipboard (Firefox and Safari show a Paste
        // button to confirm, Chrome asks once); only over HTTPS, where the browser offers it.
        read_clipboard: clipboard().map(|clipboard| -> Box<dyn Fn(Slot<Result<String, String>>)> {
            Box::new(move |slot| {
                let (clipboard, ctx) = (clipboard.clone(), clipboard_ctx.clone());
                wasm_bindgen_futures::spawn_local(async move {
                    let read = wasm_bindgen_futures::JsFuture::from(clipboard.read_text()).await;
                    let text = read.map(|v| v.as_string().unwrap_or_default()).map_err(|e| {
                        // A refusal is a DOMException: its name says why (NotAllowedError).
                        js_sys::Reflect::get(&e, &"name".into()).ok().and_then(|n| n.as_string()).unwrap_or_else(|| format!("{e:?}"))
                    });
                    *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(text);
                    ctx.request_repaint();
                });
            })
        }),
        arcgis_sign_in: Some(Box::new(move |portal, client_id, slot| crate::arcgis::sign_in(portal, client_id, slot, arcgis_ctx.clone()))),
        copernicus_sign_in: Some(Box::new(move |username, password, totp, slot| {
            crate::copernicus::sign_in(username, password, totp, slot, copernicus_ctx.clone())
        })),
        load_pref: Some(load_pref),
        save_pref: Some(save_pref),
        // One copy of RustGIS a page keeps its preferences: nothing stored to merge with.
        update_pref: None,
        update_pref_checked,
        retry_prefs: None,
        // Nothing is left to save, so nothing is dropped.
        overtaken_prefs: None,
        pref_waits: None,
        read_pref: None,
        load_access_pref: None,
        // No keychain in the browser: script on the page could read anything stored (#754).
        secrets: None,
        // No autosave in the browser yet: localStorage is too small for a project (#873).
        recovery: None,
        fetch_font: Some(Box::new(move |url: &str| {
            let (url, inbox, ctx) = (url.to_string(), font_sink.clone(), font_ctx.clone());
            let request = url.clone();
            // Use the bounded internet-only transport, as native fallback fonts do.
            rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::cache::download_public_limited(
                &request,
                rustgis_ui_egui::rustgis_engine::render::fonts::MAX_FONT_BYTES,
                Box::new(move |answer| {
                    let bytes = answer.unwrap_or_else(|e| {
                        log::warn!("couldn't load fallback font: {e}");
                        Vec::new()
                    });
                    inbox.lock().unwrap_or_else(|e| e.into_inner()).push((url, bytes));
                    ctx.request_repaint();
                }),
            );
        })),
        font_inbox: Some(font_inbox),
        open_async: Some(Box::new(move |purpose: &str| {
            let inbox = open_inbox.clone();
            let notes = notes.clone();
            let ctx = ctx.clone();
            // A file picked for Add Delimited Text carries its dialog's options.
            // So does a file picked for a tool's file parameter, which goes to the Tools pane.
            let tool_exts = purpose.strip_prefix(rustgis_ui_egui::TOOL_FILE_PURPOSE);
            let worker_pick = tool_exts.and_then(|s| s.strip_prefix('@')).and_then(|s| s.split_once('|'));
            let worker_key = worker_pick.map(|(key, _)| key.to_owned());
            if let Some(key) = &worker_key {
                crate::worker::begin_pick(key);
            }
            let tool_exts = worker_pick.map(|(_, exts)| exts).or(tool_exts);
            let dxf = purpose.strip_prefix("dxf:");
            let delimited = purpose.strip_prefix("text:");
            let marker = purpose.strip_prefix("marker:");
            let georef = purpose.strip_prefix("georefPoints:");
            let mark = if let Some(id) = dxf {
                format!("{}{id}:", rustgis_ui_egui::DXF_PICK)
            } else if let Some(id) = delimited {
                format!("{}{id}:", rustgis_ui_egui::DELIMITED_REQUEST_PICK)
            } else if let Some(id) = marker {
                format!("{}{id}:", rustgis_ui_egui::MARKER_PICK)
            } else if let Some(id) = georef {
                format!("{}{id}:", rustgis_ui_egui::GCP_PICK)
            } else {
                match (purpose, tool_exts) {
                    ("shortcuts", _) => rustgis_ui_egui::SHORTCUT_PICK,
                    ("script", _) => rustgis_ui_egui::SCRIPT_PICK,
                    ("shapefile", _) => rustgis_ui_egui::SHAPEFILE_PICK,
                    ("assistantPicture", _) => rustgis_ui_egui::ASSISTANT_PICK,
                    (_, Some(_)) => rustgis_ui_egui::TOOL_FILE_PICK,
                    _ => "",
                }
                .to_string()
            };
            let dialog = if let Some(exts) = tool_exts {
                let exts: Vec<&str> = exts.split(',').filter(|e| !e.is_empty()).collect();
                if exts.is_empty() { rfd::AsyncFileDialog::new() } else { rfd::AsyncFileDialog::new().add_filter(exts.join(", "), &exts) }
            } else if purpose == "shortcuts" {
                rfd::AsyncFileDialog::new().add_filter(rustgis_ui_egui::tl!("Keyboard shortcuts"), crate::picker::SHORTCUT_EXTS)
            } else if purpose == "script" {
                rfd::AsyncFileDialog::new().add_filter(rustgis_ui_egui::tl!("Script"), crate::picker::SCRIPT_EXTS)
            } else if georef.is_some() {
                rfd::AsyncFileDialog::new().add_filter(rustgis_ui_egui::tl!("Control points"), crate::picker::GCP_POINTS_EXTS)
            } else if purpose == "shapefile" {
                rfd::AsyncFileDialog::new().add_filter(rustgis_ui_egui::tl!("Shapefile"), crate::picker::SHAPEFILE_EXTS)
            } else if let Some(exts) = crate::picker::filter_extensions(purpose) {
                let label = if purpose == "project" {
                    rustgis_ui_egui::tl!("Projects and JSON data (RustGIS, QGIS, GeoLibre)")
                } else if purpose == "geolibre" {
                    rustgis_ui_egui::tl!("GeoLibre project")
                } else {
                    rustgis_ui_egui::tl!("RustGIS items")
                };
                rfd::AsyncFileDialog::new().add_filter(label, exts)
            } else if purpose == "arcgisProject" {
                rfd::AsyncFileDialog::new().add_filter(rustgis_ui_egui::tl!("ArcGIS Pro layers"), crate::picker::ARCGIS_PROJECT_EXTS)
            } else if purpose == "qgisProject" {
                rfd::AsyncFileDialog::new().add_filter(rustgis_ui_egui::tl!("QGIS project"), crate::picker::QGIS_PROJECT_EXTS)
            } else if purpose == "ramp" {
                rfd::AsyncFileDialog::new().add_filter(rustgis_ui_egui::tl!("Colour ramps"), crate::picker::RAMP_EXTS)
            } else if purpose == "layout" {
                rfd::AsyncFileDialog::new().add_filter(rustgis_ui_egui::tl!("RustGIS layout"), crate::picker::LAYOUT_EXTS)
            } else if purpose == "setup" {
                rfd::AsyncFileDialog::new().add_filter(rustgis_ui_egui::tl!("RustGIS setup"), crate::picker::SETUP_EXTS)
            } else if purpose == "plugin" {
                rfd::AsyncFileDialog::new().add_filter(rustgis_ui_egui::tl!("RustGIS plugin"), crate::picker::PLUGIN_EXTS)
            } else if delimited.is_some() {
                rfd::AsyncFileDialog::new()
                    .add_filter(rustgis_ui_egui::tl!("Delimited text and spreadsheets"), crate::picker::DELIMITED_EXTS)
            } else if dxf.is_some() {
                rfd::AsyncFileDialog::new().add_filter(rustgis_ui_egui::tl!("DXF drawing"), crate::picker::DXF_EXTS)
            } else if purpose == "assistantPicture" {
                rfd::AsyncFileDialog::new()
                    .add_filter(rustgis_ui_egui::tl!("Pictures"), rustgis_ui_egui::rustgis_assistant::attach::EXTENSIONS)
            } else if marker.is_some() {
                rfd::AsyncFileDialog::new().add_filter(rustgis_ui_egui::tl!("Pictures"), rustgis_ui_egui::MARKER_EXTENSIONS)
            } else if purpose == "picture" {
                rfd::AsyncFileDialog::new().add_filter(rustgis_ui_egui::tl!("Pictures"), crate::picker::PICTURE_EXTS)
            } else {
                rfd::AsyncFileDialog::new().add_filter(rustgis_ui_egui::tl!("Vector and raster data"), &crate::picker::data_extensions())
            };
            // Data may come several files at once (photos gather in one layer), as may the
            // assistant's pictures.
            let many = matches!(purpose, "data" | "shapefile" | "assistantPicture");
            let data_upload = matches!(purpose, "data" | "shapefile" | "project") || dxf.is_some() || delimited.is_some();
            // The host page's own picker, when it has one, is asked now (it may need this click's user
            // activation); `null` from it leaves the pick to the browser's dialog below.
            let host_tool = worker_pick.map(|(_, exts)| format!("{}{exts}", rustgis_ui_egui::TOOL_FILE_PURPOSE));
            let purpose = host_tool.as_deref().unwrap_or(purpose);
            let host_pick = crate::host_js::call_pick(purpose, many);
            let (host_purpose, host_queue) = (purpose.to_string(), host_queue.clone());
            wasm_bindgen_futures::spawn_local(async move {
                if let Some(call) = host_pick {
                    match crate::host_js::take_pick(call, &host_purpose, many, &mark, data_upload, &notes, &host_queue).await {
                        crate::host_js::Taken::Files(files) => {
                            if let Some(key) = worker_key {
                                crate::worker::picked(&key, files.first(), &inbox);
                            } else {
                                read_together(files, &mark, data_upload, &inbox, notes).await;
                            }
                            ctx.request_repaint();
                            return;
                        }
                        crate::host_js::Taken::Fallthrough => {}
                    }
                }
                let files: Vec<rfd::FileHandle> =
                    if many { dialog.pick_files().await.unwrap_or_default() } else { dialog.pick_file().await.into_iter().collect() };
                if let Some(key) = worker_key {
                    crate::worker::picked(&key, files.first().map(|f| f.inner()), &inbox);
                } else {
                    read_together(files.iter().map(|f| f.inner().clone()).collect(), &mark, data_upload, &inbox, notes).await;
                }
                ctx.request_repaint();
            });
        })),
        path_picker: false,
        #[cfg(not(target_arch = "wasm32"))]
        path_inbox: None,
        open_options: None,
        // The host page's `save`, when it has one, may answer later: the file is then downloaded
        // after all if it says no or fails, and a failure is an error notice (`finish_save`).
        download: Some(Box::new(move |name: &str, bytes: std::sync::Arc<Vec<u8>>| match crate::host_js::start_save(name, &bytes) {
            None => download(name, &bytes),
            Some(Err(e)) => {
                save_notes.lock().unwrap_or_else(|e| e.into_inner()).push((e, true));
                save_ctx.request_repaint();
                download(name, &bytes)
            }
            Some(Ok(call)) => {
                wasm_bindgen_futures::spawn_local(finish_save(call, name.to_string(), bytes, save_notes.clone(), save_ctx.clone()));
                Ok(())
            }
        })),
        inbox: Some(inbox),
        geolibre_manifests: Some(Box::new(move |slot| crate::geolibre::manifests(slot, gl_list_ctx.clone()))),
        analysis_run: Some(crate::worker::run),
        analysis_cancel: Some(crate::worker::cancel),
        analysis_release: Some(crate::worker::release),
        geolibre_run: Some(Box::new(move |job, slot| crate::geolibre::run(job, slot, gl_run_ctx.clone()))),
        http: Some(Box::new(move |req, slot| {
            let ctx = http_ctx.clone();
            wasm_bindgen_futures::spawn_local(async move {
                let r = http(req).await;
                *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
                ctx.request_repaint();
            });
        })),
        fetch: Some(Box::new(move |url: &str, slot| {
            let (url, ctx) = (url.to_string(), fetch_ctx.clone());
            let capture = Capture::current();
            let still = rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::cache::current_still();
            wasm_bindgen_futures::spawn_local(async move {
                let r = fetch_bytes(&url, capture, still, &[]).await.map_err(|e| message_with_address(&url, &e));
                *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
                ctx.request_repaint();
            });
        })),
    }
}

/// Finishes a save the host page took: said when it stored the file, downloaded when it left the
/// file to the browser. When its promise rejects, the delivery was already reported as offered, so
/// the file is downloaded after all (never lost) and the host's failure is an error notice.
async fn finish_save(call: wasm_bindgen::JsValue, name: String, bytes: std::sync::Arc<Vec<u8>>, notes: Notes, ctx: egui::Context) {
    let mut say = Vec::new();
    let step = crate::host::save_step(crate::host_js::saved(call).await, &name);
    match step {
        crate::host::SaveStep::Stored(text) => say.push((text, false)),
        crate::host::SaveStep::Fallthrough | crate::host::SaveStep::Failed(_) => {
            if let crate::host::SaveStep::Failed(text) = step {
                say.push((text, true));
            }
            if let Err(e) = download(&name, &bytes) {
                say.push((e, true));
            }
        }
    }
    if say.is_empty() {
        return;
    }
    notes.lock().unwrap_or_else(|e| e.into_inner()).extend(say);
    ctx.request_repaint();
}

/// Saves bytes through a temporary `<a download>` link.
fn download(name: &str, bytes: &[u8]) -> Result<(), String> {
    let err = |e: wasm_bindgen::JsValue| format!("{e:?}");
    let window = web_sys::window().ok_or("no window")?;
    let document = window.document().ok_or("no document")?;
    let body = document.body().ok_or("no body")?;
    let a: web_sys::HtmlAnchorElement = document.create_element("a").map_err(err)?.dyn_into().map_err(|_| "not an anchor".to_string())?;
    let array = js_sys::Uint8Array::from(bytes);
    let parts = js_sys::Array::new();
    parts.push(&array);
    let props = web_sys::BlobPropertyBag::new();
    props.set_type("application/octet-stream");
    let blob = web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &props).map_err(err)?;
    let url = web_sys::Url::create_object_url_with_blob(&blob).map_err(err)?;
    a.set_href(&url);
    a.set_download(name);
    // Some browsers only follow links that are in the document.
    if let Err(error) = body.append_child(&a) {
        let _ = web_sys::Url::revoke_object_url(&url);
        return Err(err(error));
    }
    // Schedule cleanup before submission: a timer error must not mark an already offered file
    // as failed. The browser may start reading the URL after `click` returns.
    let cleanup_url = url.clone();
    let revoke = wasm_bindgen::closure::Closure::once_into_js(move || {
        let _ = web_sys::Url::revoke_object_url(&cleanup_url);
    });
    if let Err(error) = window.set_timeout_with_callback_and_timeout_and_arguments_0(revoke.unchecked_ref(), 10_000) {
        a.remove();
        let _ = web_sys::Url::revoke_object_url(&url);
        return Err(err(error));
    }
    a.click();
    a.remove();
    Ok(())
}

/// Keeps the browser from acting on the app's Ctrl (⌘) shortcuts too: ⌘D duplicating a layout
/// element mustn't bookmark the page, ⌘Y (redo) open its history, or ⌘= (zoom in) zoom it. eframe
/// stops only ⌘, ⌘O, ⌘P and ⌘S. Seen first (the capture phase), the default is prevented but the
/// key still reaches egui. Browsers keep a few for themselves whatever a page does (⌘T, ⌘N, ⌘W).
fn keep_app_shortcuts(taken: TakenKeys) -> Result<(), String> {
    let window = web_sys::window().ok_or("no window")?;
    let on_key = wasm_bindgen::closure::Closure::<dyn FnMut(web_sys::KeyboardEvent)>::new(move |e: web_sys::KeyboardEvent| {
        // AltGr reports as Ctrl+Alt on Windows: it types a character, it isn't a shortcut.
        if e.get_modifier_state("AltGraph") {
            return;
        }
        // As eframe reads it, Ctrl or ⌘ is egui's command on every platform, so the app's
        // shortcut runs on either and the browser's is kept from both.
        let command = e.ctrl_key() || e.meta_key();
        let (keys, find) = &*taken.borrow();
        if RustGisApp::takes_browser_key(keys, &e.key(), &e.code(), command, e.alt_key(), e.shift_key())
            || find.takes(&e.key(), &e.code(), command, e.alt_key(), e.shift_key())
        {
            e.prevent_default();
        }
    });
    window.add_event_listener_with_callback_and_bool("keydown", on_key.as_ref().unchecked_ref(), true).map_err(|e| format!("{e:?}"))?;
    on_key.forget();
    Ok(())
}

/// Closing, reloading or leaving the tab with unsaved changes asks first.
fn guard_unload(dirty: Rc<Cell<bool>>) -> Result<(), String> {
    let window = web_sys::window().ok_or("no window")?;
    let on_unload = wasm_bindgen::closure::Closure::<dyn FnMut(web_sys::BeforeUnloadEvent)>::new(move |e: web_sys::BeforeUnloadEvent| {
        if dirty.get() {
            e.prevent_default();
            e.set_return_value("unsaved");
        }
    });
    window.add_event_listener_with_callback("beforeunload", on_unload.as_ref().unchecked_ref()).map_err(|e| format!("{e:?}"))?;
    on_unload.forget();
    Ok(())
}
