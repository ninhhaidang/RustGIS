//! A part of the main window in a window of its own (#3824, #3930): a system window where the app
//! can open one, and a window inside it where it can't (the browser). The Script editor, the
//! attribute table, the layout, the right pane's tabs and the side-by-side view's second map use
//! it. Each part is a [`Part`]: what it draws, and what it does as it leaves the main window and
//! comes back; this module does the rest, the same for each: the window, the wait for a question
//! in the main window, the keys, going back, and remembering the window.
//!
//! Which parts are out, and where each system window was, are the user's settings
//! ([`PREF`]), not the project's: the monitors belong to the computer.

use egui::{Pos2, Rect, Ui, Vec2, ViewportBuilder, ViewportCommand, ViewportId};
use serde_json::{Map, Value, json};

use crate::RustGisApp;
use crate::inuse::Pane;

/// The preference that keeps, for each part (by [`Part::KEY`]), whether it is out and where its
/// window was: `{"table": {"out": true, "x": 1930, "y": 40, "w": 900, "h": 520}, …}`.
pub(crate) const PREF: &str = "detached_windows";

/// How long a system window stays where it was moved or sized to before that is saved: a drag
/// isn't saved at every step.
const SETTLE_SECONDS: f64 = 0.5;

/// How much of a window's title bar must be on a monitor for its saved place to be used: less
/// than that, and it opens over the main window instead.
const TITLE_BAR: Vec2 = Vec2::new(64.0, 16.0);

/// A part of the main window that can go to a window of its own.
pub(crate) trait Part {
    /// The part's name in [`PREF`], and its window's id.
    const KEY: &'static str;
    /// The window's size until the user gives it another, in points.
    const SIZE: [f32; 2];
    /// The smallest the window can be made.
    const MIN_SIZE: [f32; 2];
    /// The pane the system window's shortcuts act in, as if it were in use in the main window.
    const PANE: Pane;
    /// The window's title.
    fn title() -> &'static str;
    /// The window's title as it is now, for a part whose title follows what it shows.
    fn window_title(_app: &RustGisApp) -> String {
        Self::title().to_string()
    }
    fn state(app: &mut RustGisApp) -> &mut Detached;
    fn state_ref(app: &RustGisApp) -> &Detached;
    /// Whether the window has something to show while the part is out: without it, the window
    /// isn't drawn, and the part stays out for the next time.
    fn shown(_app: &RustGisApp) -> bool {
        true
    }
    /// What each pass of the window does first, before it reads its keys and again after them.
    fn begin(_app: &mut RustGisApp) {}
    /// What the part is for, which changes as it starts over in another project: the keys that
    /// came with a shortcut that opened one wait.
    fn project(app: &RustGisApp) -> Option<u64>;
    /// Whether the window is to come forward this frame.
    fn forward(app: &RustGisApp) -> bool {
        Self::state_ref(app).forward
    }
    /// As the window begins to wait for the main window: whether the keys are to be given back
    /// once it is answered.
    fn hold_keys(_app: &mut RustGisApp, _ctx: &egui::Context) -> bool {
        false
    }
    /// Gives the keys back, once the main window is answered.
    fn give_keys_back(_app: &mut RustGisApp) {}
    /// The system window's own keys without Ctrl (⌘), taken after its shortcuts.
    fn own_keys(_app: &mut RustGisApp, _ctx: &egui::Context) {}
    /// The part, in its window.
    fn body(app: &mut RustGisApp, ui: &mut Ui);
    /// What the system window draws over its body, after it.
    fn over(_app: &mut RustGisApp, _ctx: &egui::Context) {}
    /// The part has gone out (`true`) or come back to the main window.
    fn moved(app: &mut RustGisApp, out: bool);
}

/// Whether a part is in its window, and a move or a call for it that waits for the frame to be
/// drawn.
#[derive(Default)]
pub(crate) struct Detached {
    pub(crate) out: bool,
    /// Asked to move it (`true`: out), done once the frame has drawn it where it is: one part
    /// can't be in two places in a frame.
    asked: Option<bool>,
    /// The window is to come forward: the part was opened while it is out.
    pub(crate) forward: bool,
    /// Where the part's tab was among the right pane's, to put it back there.
    pub(crate) tab: Option<usize>,
    /// The part comes back closed: its tab doesn't open again (a pane closed while in its window).
    pub(crate) closing: bool,
    /// The part had the keys when it began to wait for the main window, which gives them back.
    refocus: bool,
    /// What the main window had up as the window's last pass ended: what comes up between two, a
    /// run's question, is told as what the window's own keys open.
    seen: Asked,
    /// Where the system window was last, as saved.
    saved: Option<Place>,
    /// Where the system window was opened this time: its builder keeps it while it is drawn, as a
    /// builder that changed would move the window back.
    placed: Option<(Option<Pos2>, Vec2)>,
    /// Where the window is now, and since when, until it has stayed there long enough to be saved.
    moving: Option<(Place, f64)>,
}

/// Where a system window was: its outer position, where the system reports one (Wayland
/// doesn't), and its inner size, in points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Place {
    pos: Option<Pos2>,
    size: Vec2,
}

/// The saved windows as read, and the monitors the desktop app reports.
#[derive(Default)]
pub(crate) struct Saved {
    /// [`PREF`] as read: the parts this version doesn't know are written back as they were.
    all: Map<String, Value>,
    /// [`PREF`] couldn't be read: it is never saved over.
    unreadable: bool,
    /// The monitors, in points, for the windows placed this frame; `None` where they aren't known.
    monitors: Option<Vec<Rect>>,
    /// The parts whose entries are still to be saved: another copy of the app had the
    /// preferences busy.
    pending: Vec<&'static str>,
    /// When to try those again.
    retry_at: f64,
}

#[cfg(test)]
impl Detached {
    pub(crate) fn forget_place_for_tests(&mut self) {
        self.placed = None;
    }
}

/// In a test, the Detach of an open menu: the lowest of them, under a header's (#4113).
#[cfg(all(test, not(target_arch = "wasm32")))]
#[expect(clippy::expect_used, reason = "a test with no Detach in sight fails there")]
pub(crate) fn menu_detach<'h>(h: &'h egui_kittest::Harness<'static, RustGisApp>) -> egui_kittest::Node<'h> {
    use egui_kittest::kittest::Queryable;
    h.query_all_by_label("Detach").max_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y)).expect("a Detach")
}

#[cfg(test)]
impl Saved {
    pub(crate) fn monitors_for_tests(&self) -> Option<&[Rect]> {
        self.monitors.as_deref()
    }
}

/// The window's id among the app's viewports.
pub(crate) fn viewport<P: Part>() -> ViewportId {
    ViewportId::from_hash_of(("detached_window", P::KEY))
}

/// Where `ui.<part>.window` with `params` puts the part (`true`: in its window), a move already
/// asked for counted: `{"detached": …}`; without it, the other of the two.
pub(crate) fn target<P: Part>(app: &RustGisApp, params: &Value) -> Result<bool, String> {
    let w = P::state_ref(app);
    match params.get("detached") {
        None | Some(Value::Null) => Ok(!w.asked.unwrap_or(w.out)),
        Some(Value::Bool(out)) => Ok(*out),
        Some(_) => Err(tl!("\"detached\" is true or false").to_string()),
    }
}

/// `ui.<part>.window {"detached": …}`; without it, the other of the two.
pub(crate) fn command<P: Part>(app: &mut RustGisApp, params: &Value) -> Result<(), String> {
    let out = target::<P>(app, params)?;
    let w = P::state(app);
    w.asked = (out != w.out).then_some(out);
    // Asked out again: a close asked for before is off.
    w.closing &= !out;
    Ok(())
}

/// Asks to put the part back in the main window, as Attach does.
pub(crate) fn attach<P: Part>(app: &mut RustGisApp) {
    let w = P::state(app);
    w.asked = w.out.then_some(false);
}

/// Whether the part's window, a system window, draws what goes with it (the Script's Details…)
/// rather than the main window.
pub(crate) fn in_system_window<P: Part>(app: &RustGisApp, ctx: &egui::Context) -> bool {
    P::state_ref(app).out && !ctx.embed_viewports()
}

/// The window, while the part is in it, and then a move asked for.
pub(crate) fn show<P: Part>(app: &mut RustGisApp, ctx: &egui::Context) {
    if P::state_ref(app).out && P::shown(app) {
        window::<P>(app, ctx);
    } else if P::state_ref(app).placed.is_some() {
        // Out, with nothing to show (the table closed): the system window is gone, and the next
        // one opens where this one was last.
        if settle(P::state(app)) {
            save::<P>(app);
        }
    }
    P::state(app).forward = false;
    let Some(out) = P::state(app).asked.take() else { return };
    let w = P::state(app);
    w.out = out;
    if !out {
        w.seen = Asked::default();
        w.refocus = false;
        settle(w);
        app.ui.field_menu.forget(viewport::<P>());
    }
    P::moved(app, out);
    save::<P>(app);
    ctx.request_repaint();
}

/// The Detach button's size: the same in each part's header.
pub(crate) const BUTTON: Vec2 = Vec2::new(22.0, 22.0);

/// The Detach button (#4113): the same icon and size in the parts' headers (by the right pane's
/// and the table's ✕, at the end of the view's tab strip, at the second map's top right), named
/// "Detach" for screen readers, with `hover` saying what goes to a window of its own.
/// At `at`, or next in `ui`'s layout. `backed` gives it the pane's colour behind it, for a button
/// over the map. Whether it was clicked.
pub(crate) fn button(ui: &mut Ui, at: Option<Rect>, hover: &str, backed: bool) -> bool {
    let t = crate::theme::Tokens::get(ui.ctx());
    let resp = match at {
        Some(r) => ui.interact(r, ui.scope_id().with(("detach_button", hover)), egui::Sense::click()),
        None => ui.allocate_exact_size(BUTTON, egui::Sense::click()).1,
    };
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tl!("Detach")));
    let r = resp.rect;
    let painter = ui.painter();
    if backed {
        painter.rect_filled(r, egui::CornerRadius::same(4), t.pane);
        painter.rect_stroke(r, egui::CornerRadius::same(4), egui::Stroke::new(1.0, t.border), egui::StrokeKind::Inside);
    }
    if resp.hovered() {
        painter.rect_filled(r, egui::CornerRadius::same(4), t.hover);
    }
    crate::icons::paint(painter, r.shrink(4.0), "detach", t.text_dim, t.accent);
    resp.on_hover_text(hover).clicked()
}

/// The system window gone: where it was, moved and gone before it settled, is kept all the same,
/// and the next one is placed again. Whether that changed what is saved.
fn settle(w: &mut Detached) -> bool {
    w.placed = None;
    let Some((at, _)) = w.moving.take() else { return false };
    w.saved = Some(at);
    true
}

/// What every frame does once the parts' windows are drawn: the monitors given for them are
/// forgotten, as they may change before the next opens, and settings left to save while another
/// copy of the app had them busy are tried again, every two seconds.
pub(crate) fn end_frame(app: &mut RustGisApp, ctx: &egui::Context) {
    app.ui.detached.monitors = None;
    if app.ui.detached.pending.is_empty() {
        return;
    }
    let now = ctx.input(|i| i.time);
    if now >= app.ui.detached.retry_at {
        flush(app);
        app.ui.detached.retry_at = now + 2.0;
    }
    if !app.ui.detached.pending.is_empty() {
        ctx.request_repaint_after(std::time::Duration::from_secs(2));
    }
}

fn window<P: Part>(app: &mut RustGisApp, ctx: &egui::Context) {
    P::begin(app);
    // A modal dialog or a question up in the main window: the part waits for its answer.
    let waits = crate::chrome::behind_a_dialog(app, ctx);
    let forward = P::forward(app);
    if ctx.embed_viewports() {
        // Within the app window that holds it, kept over the view where there is one, as the app
        // window is resized too: the ribbon and the view's tabs stay in reach. With no view drawn,
        // the app window less 48 by 96 points, once `inside_the_app` takes its 24 off.
        let area = app.ui.in_use.view().unwrap_or_else(|| ctx.content_rect().shrink2(egui::vec2(12.0, 36.0)));
        inside_the_app::<P>(app, ctx, area, forward);
        return;
    }
    let main = ctx.input(|i| i.viewport().outer_rect);
    // Asked for once, where it was last: a size that followed the main window's would resize the
    // part's with it.
    let (pos, size) = place::<P>(app, main);
    let mut builder = ViewportBuilder::default().with_title(P::window_title(app)).with_inner_size(size).with_min_inner_size(P::MIN_SIZE);
    if let Some(pos) = pos {
        builder = builder.with_position(pos);
    }
    ctx.show_viewport_immediate(viewport::<P>(), builder, |ui, _| {
        let ctx = ui.ctx().clone();
        crate::widgets::note_escape(&ctx);
        if ctx.input(|i| i.viewport().close_requested()) {
            P::state(app).asked = Some(false);
        }
        let seen = std::mem::take(&mut P::state(app).seen);
        if waits {
            hold::<P>(app, &ctx);
        } else if std::mem::take(&mut P::state(app).refocus) {
            P::give_keys_back(app);
        }
        crate::fieldmenu::play(app, &ctx);
        crate::chrome::window_shortcuts(app, &ctx, P::PANE);
        if !waits {
            P::own_keys(app, &ctx);
        }
        // What a shortcut just did counts for the keys that came with it: another project, or
        // something the main window now asks.
        let opened = P::project(app);
        P::begin(app);
        let waits = waits || opened != P::project(app) || crate::chrome::behind_a_dialog(app, &ctx);
        if waits {
            hold::<P>(app, &ctx);
        }
        egui::CentralPanel::default().show(ui, |ui| {
            if waits {
                // What greys the part out, where the main window can't come forward to show it.
                let what = if app.ui.command_search.is_some() {
                    tl!("Command Search is open in the main window.")
                } else if app.ui.shortcut_editor.capturing() {
                    tl!("The shortcut editor in the main window waits for an answer.")
                } else {
                    tl!("A question waits for its answer in the main window.")
                };
                ui.add(egui::Label::new(egui::RichText::new(what).strong()).wrap());
                ui.disable();
            }
            P::body(app, ui);
        });
        P::over(app, &ctx);
        crate::fieldmenu::show(app, &ctx);
        // Gone to another window, its menu is closed: only this pass can close it. As the focus is
        // lost, not whenever it isn't reported: a system may report it late.
        if ctx.input(|i| i.events.contains(&egui::Event::WindowFocused(false))) {
            app.ui.field_menu.leave(viewport::<P>());
        }
        let asked = asked_of_the_main_window(app);
        P::state(app).seen = asked;
        // Only as something comes up: an answered one leaves the user where they are.
        if asked != seen && asked != Asked::default() {
            come_forward(&ctx, ViewportId::ROOT);
        } else if forward {
            come_forward(&ctx, viewport::<P>());
        }
        follow_place::<P>(app, &ctx);
    });
}

/// Brings window `to` forward, and asks the system to draw the user's attention to it too, which
/// is what a window that can't raise itself (Wayland) gets.
pub(crate) fn come_forward(ctx: &egui::Context, to: ViewportId) {
    ctx.send_viewport_cmd_to(to, ViewportCommand::Focus);
    ctx.send_viewport_cmd_to(to, ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational));
}

/// The window where the app can't open one of the system's (the browser): its keys, dialogs and
/// menus are the app's own. Drawn here rather than by egui's stand-in for a viewport, which
/// opens in the top corner and can't be closed.
fn inside_the_app<P: Part>(app: &mut RustGisApp, ctx: &egui::Context, area: Rect, forward: bool) {
    let size = Vec2::from(P::SIZE).min(area.size() - egui::vec2(24.0, 24.0)).max(Vec2::ZERO);
    let mut open = true;
    let shown = egui::Window::new(P::window_title(app))
        .id(egui::Id::unique(("detached_window", P::KEY)))
        .open(&mut open)
        .collapsible(false)
        .default_pos(area.center() - size / 2.0)
        .constrain_to(area)
        .default_size(size)
        .min_size(P::MIN_SIZE)
        .show(ctx, |ui| P::body(app, ui));
    if let Some(shown) = shown.filter(|_| forward) {
        ctx.move_to_top(shown.response.layer_id);
    }
    if !open {
        P::state(app).asked = Some(false);
    }
}

/// The dialog up in the main window, and what else it may have up to be answered or used.
type Asked = (Option<&'static str>, [bool; 7]);

/// Holds what the window's keys type or run while the part waits. Disabled, it drops the keys:
/// they are given back once the main window is answered, as is a call for them that came
/// meanwhile.
fn hold<P: Part>(app: &mut RustGisApp, ctx: &egui::Context) {
    let keys = P::hold_keys(app, ctx);
    P::state(app).refocus |= keys;
    ctx.input_mut(|i| i.events.retain(|e| !types(e)));
}

/// What the main window shows to be answered or used: it comes forward when this changes.
fn asked_of_the_main_window(app: &RustGisApp) -> Asked {
    let up = [
        app.ui.command_search.is_some(),
        app.ui.backstage,
        crate::saveprompt::waiting(app),
        app.map.deleting.is_some(),
        app.mb.asking(),
        app.ui.shortcut_editor.capturing(),
        app.workflow.georef_asking(),
    ];
    (app.dialogs.open, up)
}

/// Whether an event types or runs something.
fn types(e: &egui::Event) -> bool {
    matches!(e, egui::Event::Key { .. } | egui::Event::Text(_) | egui::Event::Paste(_) | egui::Event::Cut | egui::Event::Ime(_))
}

/// Where the system window opens, and how large: where it was last, unless that is off every
/// monitor the desktop app reports, then over the middle of the main window (`main`, its outer
/// rectangle). Decided as it opens and kept while it is out.
fn place<P: Part>(app: &mut RustGisApp, main: Option<Rect>) -> (Option<Pos2>, Vec2) {
    if let Some(placed) = P::state_ref(app).placed {
        return placed;
    }
    let saved = P::state_ref(app).saved;
    let size = saved.map_or(Vec2::from(P::SIZE), |s| s.size.max(Vec2::from(P::MIN_SIZE)));
    let pos = match saved.and_then(|s| s.pos) {
        Some(pos) if on_a_monitor(pos, size, app.ui.detached.monitors.as_deref()) => Some(pos),
        Some(_) => main.map(|m| m.center() - size / 2.0),
        // Never moved, or no position given (Wayland): where the system puts a new window.
        None => None,
    };
    P::state(app).placed = Some((pos, size));
    (pos, size)
}

/// Whether enough of the title bar of a window at `pos`, `size` wide, is on one of `monitors` to
/// be taken with the mouse. Not knowing the monitors, the place is taken as it is.
fn on_a_monitor(pos: Pos2, size: Vec2, monitors: Option<&[Rect]>) -> bool {
    let Some(monitors) = monitors else { return true };
    let bar = Rect::from_min_size(pos, egui::vec2(size.x, TITLE_BAR.y * 2.0));
    monitors.iter().any(|m| {
        let on = m.intersect(bar);
        on.width() >= TITLE_BAR.x && on.height() >= TITLE_BAR.y
    })
}

/// Follows where the system window is (from inside its pass), and saves it once it has stayed
/// there for [`SETTLE_SECONDS`]. Minimized or maximized, the place it had is kept. Where the
/// system gives no position (Wayland), its size is still kept.
fn follow_place<P: Part>(app: &mut RustGisApp, ctx: &egui::Context) {
    let (outer, inner, minimized, maximized, now, shown) = ctx.input(|i| {
        let v = i.viewport();
        (v.outer_rect, v.inner_rect, v.minimized, v.maximized, i.time, i.viewport_rect())
    });
    if minimized == Some(true) || maximized == Some(true) {
        return;
    }
    let size = inner.map_or(shown.size(), |r| r.size());
    if !size.is_finite() || size.x < 1.0 || size.y < 1.0 {
        return;
    }
    let w = P::state(app);
    // No position given (Wayland): the one saved, if any, is kept.
    let pos = outer.map(|r| r.min.round()).filter(|p| p.is_finite()).or(w.saved.and_then(|s| s.pos));
    let at = Place { pos, size: size.round() };
    if w.saved == Some(at) {
        w.moving = None;
        return;
    }
    match w.moving {
        Some((was, since)) if was == at => {
            if now - since >= SETTLE_SECONDS {
                w.saved = Some(at);
                w.moving = None;
                save::<P>(app);
            } else {
                ctx.request_repaint_after(std::time::Duration::from_secs_f64(SETTLE_SECONDS));
            }
        }
        _ => {
            w.moving = Some((at, now));
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(SETTLE_SECONDS));
        }
    }
}

/// The entry of one part in [`PREF`].
fn entry(w: &Detached) -> Value {
    let mut e = json!({"out": w.out});
    if let (Some(s), Some(o)) = (w.saved, e.as_object_mut()) {
        o.insert("w".into(), json!(s.size.x));
        o.insert("h".into(), json!(s.size.y));
        if let Some(pos) = s.pos {
            o.insert("x".into(), json!(pos.x));
            o.insert("y".into(), json!(pos.y));
        }
    }
    e
}

/// Reads one part's entry into its state: whether it is out, and where its window was.
fn read_entry(w: &mut Detached, e: Option<&Value>) {
    let Some(e) = e else { return };
    w.out = e.get("out").and_then(Value::as_bool).unwrap_or(false);
    let n = |k: &str| e.get(k).and_then(Value::as_f64).filter(|v| v.is_finite() && v.abs() < 1.0e6).map(|v| v as f32);
    let pos = n("x").zip(n("y")).map(|(x, y)| egui::pos2(x, y));
    w.saved = match (n("w"), n("h")) {
        (Some(width), Some(height)) if width > 0.0 && height > 0.0 => Some(Place { pos, size: egui::vec2(width, height) }),
        _ => None,
    };
}

/// Saves whether part `P` is out and where its window was. On the desktop, only its entry is
/// changed in what is saved now, which another copy of the app may have changed since; where one
/// copy keeps the settings (the browser), the whole preference is saved, with the parts this
/// version doesn't know as they were read.
fn save<P: Part>(app: &mut RustGisApp) {
    if app.ui.detached.unreadable || app.embedded {
        return;
    }
    let e = entry(P::state_ref(app));
    app.ui.detached.all.insert(P::KEY.into(), e);
    if app.services.update_pref.is_none() {
        app.save_pref(PREF, &Value::Object(app.ui.detached.all.clone()).to_string());
        return;
    }
    if !app.ui.detached.pending.contains(&P::KEY) {
        app.ui.detached.pending.push(P::KEY);
    }
    flush(app);
}

/// Saves the entries of the parts still to be saved into what is saved now. Busy (another copy of
/// the app saving), they wait for [`end_frame`]; a preference that isn't one this version can
/// read is left as it is.
fn flush(app: &mut RustGisApp) {
    let Some(update) = app.services.update_pref.as_ref() else { return };
    let parts: Vec<(&str, Value)> =
        app.ui.detached.pending.iter().filter_map(|k| app.ui.detached.all.get(*k).map(|e| (*k, e.clone()))).collect();
    if parts.is_empty() {
        return;
    }
    let done = update(PREF, &mut |now| {
        let mut all = match now.filter(|t| !t.trim().is_empty()).map(serde_json::from_str::<Value>) {
            None => Map::new(),
            Some(Ok(Value::Object(all))) => all,
            Some(_) => return None,
        };
        for (k, e) in &parts {
            all.insert((*k).to_string(), e.clone());
        }
        Some(Value::Object(all).to_string())
    });
    if done != crate::PrefUpdate::Busy {
        app.ui.detached.pending.clear();
    }
}

/// Reads [`PREF`] as the app starts (`text`, as saved): the parts that were out are out again,
/// their windows where they were. Text that isn't what it saves is said, and never saved over.
pub(crate) fn restore(app: &mut RustGisApp, text: Option<&str>) {
    let Some(text) = text.filter(|t| !t.trim().is_empty()) else { return };
    let Ok(Value::Object(all)) = serde_json::from_str::<Value>(text) else {
        app.ui.detached.unreadable = true;
        app.session.notify(
            tl!("The windows of their own saved last time can't be read: they are left as they are, and where windows are put now lasts only until the app closes.")
                .to_string(),
            false,
        );
        return;
    };
    read_entry(&mut app.workflow.script_window, all.get(crate::scriptwindow::Script::KEY));
    read_entry(&mut app.table.window, all.get(crate::table::Window::KEY));
    read_entry(&mut app.layout.window, all.get(crate::layoutview::Window::KEY));
    read_entry(&mut app.ws.split_window, all.get(crate::splitwindow::Window::KEY));
    for (w, (_, key)) in app.ui.pane_windows.iter_mut().zip(crate::panewindow::PANES) {
        read_entry(w, all.get(key));
    }
    app.ui.detached.all = all;
}

impl RustGisApp {
    /// Whether a window of its own is about to open, and its saved place is to be checked against
    /// the monitors: the desktop app then gives them ([`Self::set_monitors`]).
    pub fn wants_monitors(&self) -> bool {
        self.ui.detached.monitors.is_none()
            && (opening::<crate::scriptwindow::Script>(self)
                || opening::<crate::table::Window>(self)
                || opening::<crate::layoutview::Window>(self)
                || opening::<crate::splitwindow::Window>(self)
                || self.ui.pane_windows.iter().any(opens))
    }

    /// The monitors, each in points as a window's position is given (`outer_rect`), for the
    /// windows opening this frame: a saved place off all of them isn't used. Forgotten as the
    /// frame ends.
    pub fn set_monitors(&mut self, monitors: Vec<Rect>) {
        self.ui.detached.monitors = Some(monitors);
    }
}

/// Whether part `P`'s system window may open this frame at a saved position: also while it has
/// nothing to show yet, as what it shows (a table) may be opened later in the same frame.
fn opening<P: Part>(app: &RustGisApp) -> bool {
    opens(P::state_ref(app))
}

fn opens(w: &Detached) -> bool {
    w.out && w.placed.is_none() && w.saved.is_some_and(|s| s.pos.is_some())
}

/// A right pane going to its window (`out`) or coming back: its tab closes, and comes back where
/// it was among the others, unless the pane was closed in its window.
pub(crate) fn move_tab(app: &mut RustGisApp, pane: crate::RightPane, out: bool, state: fn(&mut RustGisApp) -> &mut Detached) {
    if out {
        state(app).tab = app.ui.right_open.iter().position(|p| *p == pane);
        app.ui.close_right(pane);
        return;
    }
    if std::mem::take(&mut state(app).closing) {
        state(app).tab = None;
        return;
    }
    app.ui.open_right(pane);
    if let (Some(was), Some(now)) = (state(app).tab.take(), app.ui.right_open.iter().position(|p| *p == pane)) {
        let moved = app.ui.right_open.remove(now);
        app.ui.right_open.insert(was.min(app.ui.right_open.len()), moved);
    }
}

/// Tries once more, until `deadline`, to save the windows' settings left while another copy of
/// the app had them busy, as the app closes. Whether some are still left.
pub(crate) fn save_at_exit(app: &mut RustGisApp, deadline: web_time::Instant) -> bool {
    while !app.ui.detached.pending.is_empty() {
        flush(app);
        if app.ui.detached.pending.is_empty() || web_time::Instant::now() >= deadline {
            break;
        }
        #[cfg(not(target_arch = "wasm32"))]
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    !app.ui.detached.pending.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_off_every_monitor_is_not_used() {
        let monitors = [Rect::from_min_size(Pos2::ZERO, egui::vec2(1920.0, 1080.0))];
        let size = egui::vec2(900.0, 520.0);
        assert!(on_a_monitor(egui::pos2(100.0, 100.0), size, Some(&monitors)));
        // The second monitor, gone.
        assert!(!on_a_monitor(egui::pos2(2000.0, 100.0), size, Some(&monitors)));
        // Only the window's right edge on the monitor: its title bar can't be taken.
        assert!(!on_a_monitor(egui::pos2(1880.0, 100.0), size, Some(&monitors)));
        assert!(!on_a_monitor(egui::pos2(100.0, -500.0), size, Some(&monitors)));
        // Monitors not known: as saved.
        assert!(on_a_monitor(egui::pos2(5000.0, 5000.0), size, None));
    }

    #[test]
    fn a_saved_place_is_used_on_a_monitor_and_centred_over_the_main_window_off_them() {
        use crate::table::Window;
        let main = Rect::from_min_size(egui::pos2(100.0, 50.0), egui::vec2(1600.0, 900.0));
        let monitor = vec![Rect::from_min_size(Pos2::ZERO, egui::vec2(1920.0, 1080.0))];
        let mut app = RustGisApp::with_sample();
        app.table.window.saved = Some(Place { pos: Some(egui::pos2(300.0, 200.0)), size: egui::vec2(700.0, 400.0) });
        app.table.window.out = true;
        app.session.table_layer = app.session.map().layers.first().map(|l| l.id);
        assert!(app.wants_monitors());
        app.set_monitors(monitor.clone());
        assert_eq!(place::<Window>(&mut app, Some(main)), (Some(egui::pos2(300.0, 200.0)), egui::vec2(700.0, 400.0)));
        // Decided once, while it is drawn.
        app.ui.detached.monitors = None;
        assert!(!app.wants_monitors());
        let mut app = RustGisApp::with_sample();
        app.table.window.saved = Some(Place { pos: Some(egui::pos2(2100.0, 200.0)), size: egui::vec2(700.0, 400.0) });
        app.set_monitors(monitor);
        assert_eq!(place::<Window>(&mut app, Some(main)), (Some(main.center() - egui::vec2(350.0, 200.0)), egui::vec2(700.0, 400.0)));
        // Never moved: where the system puts it, as large as the part likes.
        let mut app = RustGisApp::with_sample();
        assert_eq!(place::<Window>(&mut app, Some(main)), (None, Vec2::from(Window::SIZE)));
    }

    #[test]
    fn an_entry_reads_back_as_written() {
        let place = Place { pos: Some(egui::pos2(-1800.0, 40.0)), size: egui::vec2(900.0, 520.0) };
        let w = Detached { out: true, saved: Some(place), ..Detached::default() };
        let mut back = Detached::default();
        read_entry(&mut back, Some(&entry(&w)));
        assert!(back.out);
        assert_eq!(back.saved, Some(place));
        // A size with no position (Wayland).
        let place = Place { pos: None, size: egui::vec2(640.0, 480.0) };
        let mut back = Detached::default();
        read_entry(&mut back, Some(&entry(&Detached { saved: Some(place), ..Detached::default() })));
        assert_eq!(back.saved, Some(place));
        // Junk: nothing out, no place.
        let mut junk = Detached::default();
        read_entry(&mut junk, Some(&json!({"out": "yes", "x": "a", "w": -3})));
        assert!(!junk.out);
        assert_eq!(junk.saved, None);
    }

    #[test]
    fn georeference_question_registers_as_asked_of_the_main_window() {
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let mut app = RustGisApp::with_sample();
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.5, pixel_height: -0.5 };
        let mut add = |name: &str| {
            let r = Raster::new(name, 2, 2, vec![vec![0.0; 4]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
            app.session.map_mut().add_raster(name, rustgis_engine::map::RasterLayer::from_path(r, "x.tif"))
        };
        let (a, b) = (add("scan A"), add("scan B"));
        assert_eq!(asked_of_the_main_window(&app), Asked::default());
        app.run_ui("ui.georeference", &json!({"layer": a})).unwrap();
        app.workflow.georef.push((true, ["1".into(), "2".into(), "3".into(), "4".into()]));
        app.run_ui("ui.georeference", &json!({"layer": b})).unwrap();
        assert_ne!(asked_of_the_main_window(&app), Asked::default());
    }
}
