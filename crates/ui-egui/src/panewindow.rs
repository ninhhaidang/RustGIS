//! The right pane's tabs in windows of their own (#3930, part 4): `ui.pane.window {"pane": …,
//! "detached": …}`, or Detach in a tab's menu. Each pane has a window of its own, so several can
//! be out at once; its tab closes in the right pane meanwhile, and comes back where it was.
//!
//! The panes that follow the map's tools or a choice made elsewhere in the main window (Annotate,
//! Editing, Directions, Workflows, Web Data…) stay in the right pane. A plugin's panel goes: its
//! one window holds the panel last opened, and a pick made from it waits on the main map (#5475).

use egui::Ui;
use rustgis_engine::plugins::panel::MAX_TITLE;
use serde_json::Value;

use crate::detach::{self, Detached, Part};
use crate::inuse::Pane;
use crate::theme::Tokens;
use crate::{RightPane, RustGisApp};

/// How many panes go to windows of their own.
pub(crate) const COUNT: usize = 19;

/// The panes that go to windows of their own, each with its name in the user's settings
/// (`detach::PREF`). The name less `pane.` is what `ui.pane.window`'s `"pane"` takes.
pub(crate) const PANES: [(RightPane, &str); COUNT] = [
    (RightPane::Assistant, "pane.Assistant"),
    (RightPane::Symbology, "pane.Symbology"),
    (RightPane::Labeling, "pane.Labeling"),
    (RightPane::Geoprocessing, "pane.Geoprocessing"),
    (RightPane::LayerProperties, "pane.LayerProperties"),
    (RightPane::History, "pane.History"),
    (RightPane::Bookmarks, "pane.Bookmarks"),
    (RightPane::Sql, "pane.Sql"),
    (RightPane::Notebook, "pane.Notebook"),
    (RightPane::Report, "pane.Report"),
    (RightPane::Presentation, "pane.Presentation"),
    (RightPane::Infographics, "pane.Infographics"),
    (RightPane::Shares, "pane.Shares"),
    (RightPane::Tasks, "pane.Tasks"),
    (RightPane::Jobs, "pane.Jobs"),
    (RightPane::Profile, "pane.Profile"),
    (RightPane::Diagnostics, "pane.Diagnostics"),
    (RightPane::DiagnosticLog, "pane.DiagnosticLog"),
    (RightPane::Plugin, "pane.Plugin"),
];

/// Where `pane` is in [`PANES`], if it goes to a window of its own.
pub(crate) fn index(pane: RightPane) -> Option<usize> {
    PANES.iter().position(|(p, _)| *p == pane)
}

/// The name `ui.pane.window` takes for `pane`, if it goes to a window of its own.
pub(crate) fn name(pane: RightPane) -> Option<&'static str> {
    index(pane).and_then(|i| PANES.get(i)).and_then(|(_, key)| key.strip_prefix("pane."))
}

/// Right pane [`PANES`]`[I]`, as a part of the main window that goes to a window of its own.
pub(crate) struct PaneWindow<const I: usize>;

impl<const I: usize> Part for PaneWindow<I> {
    const KEY: &'static str = PANES[I].1;
    // As wide as the right pane opens, and taller.
    const SIZE: [f32; 2] = [420.0, 640.0];
    const MIN_SIZE: [f32; 2] = [300.0, 320.0];
    // A pane of its own, as the right pane is: not the one last used in the main window, whose
    // rows or layers a key here would take.
    const PANE: Pane = Pane::Other;

    fn title() -> &'static str {
        tl!(crate::panes::right_title(PANES[I].0).0)
    }

    /// A plugin's panel is named by its title, as its tab is.
    fn window_title(app: &RustGisApp) -> String {
        if PANES[I].0 != RightPane::Plugin {
            return Self::title().to_string();
        }
        // The plugin's words, or its translation's: a system takes no NUL in a window's title.
        let title = crate::pluginpanel::title(app);
        title.chars().map(|c| if c.is_control() { ' ' } else { c }).take(MAX_TITLE).collect()
    }

    fn state(app: &mut RustGisApp) -> &mut Detached {
        &mut app.ui.pane_windows[I]
    }

    fn state_ref(app: &RustGisApp) -> &Detached {
        &app.ui.pane_windows[I]
    }

    /// Only in the desktop interface (the touch one has no right pane's tabs), not under the File
    /// menu's backstage, as the right pane, and not once the pane is closed or its extension off:
    /// a pane closed is never drawn again, so it loads or asks nothing. A plugin's panel out in
    /// the settings waits for a panel to be opened: which one was open isn't kept.
    fn shown(app: &RustGisApp) -> bool {
        let pane = PANES[I].0;
        app.chrome.is_none()
            && !app.ui.backstage
            && !app.ui.pane_windows[I].closing
            && (pane != RightPane::Plugin || app.ui.plugin_panel.plugin.is_some())
            && app.session.extensions().blocks(crate::panes::right_title(pane).1).is_none()
    }

    fn project(app: &RustGisApp) -> Option<u64> {
        Some(app.session.opened)
    }

    /// Esc ends a pick the plugin's panel waits for, as it does in the main window, unless a popup
    /// is open to take it. The key is left for the panel: egui has already taken the focus from a
    /// box being typed in, which reads this Esc to discard what was typed.
    fn own_keys(app: &mut RustGisApp, ctx: &egui::Context) {
        if PANES[I].0 == RightPane::Plugin && !egui::Popup::is_any_open(ctx) && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            app.ui.plugin_panel.end_pick_once_drawn();
        }
    }

    /// The pick Esc ended: only now, so the panel was drawn as it was when the key went down, and a
    /// box in it is still the one that lost the focus.
    fn over(app: &mut RustGisApp, ctx: &egui::Context) {
        if PANES[I].0 == RightPane::Plugin && crate::pluginpanel::end_pick(app) {
            ctx.request_repaint();
        }
    }

    fn body(app: &mut RustGisApp, ui: &mut Ui) {
        let t = Tokens::get(ui.ctx());
        egui::Frame::NONE.fill(t.pane).show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            window_header::<Self>(app, ui);
            // As wide as the window: wider content is clipped, never reported to the window, which
            // would widen to fit it, as in the right pane (#307).
            let rect = ui.available_rect_before_wrap();
            let mut body = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(*ui.layout()));
            crate::panes::pane_body(app, &mut body, PANES[I].0, &t);
            ui.advance_cursor_after_rect(rect);
            // In a system window, a colour dragged here ends with this window's input, on the
            // frame it is let go, as the main window ends one in its panes (#4084). (Inside the
            // app window, as in the browser, the main window's `panes::show` ends it first.)
            crate::panes::finish_drags(app, ui);
        });
    }

    fn moved(app: &mut RustGisApp, out: bool) {
        detach::move_tab(app, PANES[I].0, out, |app| &mut app.ui.pane_windows[I]);
    }
}

/// egui counts clicks across widgets. Closing a tab can put another tab or the free
/// strip under the pointer. Require both clicks to land on the same target (#5085), which `key`
/// remembers for one header. Nothing moves between two clicks a slow frame gets at once.
pub(crate) fn header_clicks(ui: &Ui, key: egui::Id) -> impl Fn(&egui::Response) -> bool + use<> {
    let release = |e: &&egui::Event| matches!(e, egui::Event::PointerButton { button: egui::PointerButton::Primary, pressed: false, .. });
    let together = ui.input(|i| i.events.iter().filter(release).count() > 1);
    let previous = if ui.input(|i| i.pointer.primary_clicked()) {
        ui.ctx().data_mut(|data| {
            let previous = data.get_temp::<egui::Id>(key);
            data.remove::<egui::Id>(key);
            previous
        })
    } else {
        None
    };
    move |response| {
        if response.double_clicked() {
            return together || previous == Some(response.id);
        }
        if response.clicked_by(egui::PointerButton::Primary) {
            response.ctx.data_mut(|data| data.insert_temp(key, response.id));
        }
        false
    }
}

/// Only the free space beside Attach belongs to this gesture. The system title bar
/// retains the platform's own double-click action. It isn't focusable: Attach is the Tab stop.
fn window_header<P: Part>(app: &mut RustGisApp, ui: &mut Ui) {
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let twice = header_clicks(ui, ui.scope_id().with("pane_header_click"));
            let attach = ui.button(tl!("Attach")).on_hover_text(tl!("Put the pane back in the side pane"));
            let free = egui::Rect::from_x_y_ranges(ui.available_rect_before_wrap().x_range(), attach.rect.y_range());
            if attach.clicked() || (free.is_positive() && twice(&ui.interact(free, ui.scope_id().with(P::KEY), egui::Sense::CLICK))) {
                detach::attach::<P>(app);
            }
        });
    });
}

/// Runs `$f::<PaneWindow<I>>($args)` for pane `$i` of [`PANES`].
macro_rules! for_pane {
    ($i:expr, $($f:ident)::+, $($a:expr),*) => {
        match $i {
            0 => $($f)::+::<PaneWindow<0>>($($a),*),
            1 => $($f)::+::<PaneWindow<1>>($($a),*),
            2 => $($f)::+::<PaneWindow<2>>($($a),*),
            3 => $($f)::+::<PaneWindow<3>>($($a),*),
            4 => $($f)::+::<PaneWindow<4>>($($a),*),
            5 => $($f)::+::<PaneWindow<5>>($($a),*),
            6 => $($f)::+::<PaneWindow<6>>($($a),*),
            7 => $($f)::+::<PaneWindow<7>>($($a),*),
            8 => $($f)::+::<PaneWindow<8>>($($a),*),
            9 => $($f)::+::<PaneWindow<9>>($($a),*),
            10 => $($f)::+::<PaneWindow<10>>($($a),*),
            11 => $($f)::+::<PaneWindow<11>>($($a),*),
            12 => $($f)::+::<PaneWindow<12>>($($a),*),
            13 => $($f)::+::<PaneWindow<13>>($($a),*),
            14 => $($f)::+::<PaneWindow<14>>($($a),*),
            15 => $($f)::+::<PaneWindow<15>>($($a),*),
            16 => $($f)::+::<PaneWindow<16>>($($a),*),
            17 => $($f)::+::<PaneWindow<17>>($($a),*),
            _ => $($f)::+::<PaneWindow<18>>($($a),*),
        }
    };
}

// Every pane has its arm above.
const _: () = assert!(COUNT == 19);

/// Whether `viewport` is the system window of a pane that is out and drawn: a colour drag held in
/// one that went back ends (#4084).
pub(crate) fn drawn(app: &RustGisApp, viewport: egui::ViewportId) -> bool {
    (0..COUNT).any(|i| for_pane!(i, drawn_as, app, viewport))
}

fn drawn_as<P: Part>(app: &RustGisApp, viewport: egui::ViewportId) -> bool {
    P::state_ref(app).out && P::shown(app) && detach::viewport::<P>() == viewport
}

/// `ui.pane.window {"pane": …, "detached": …}`; without `"detached"`, the other of the two.
pub(crate) fn command(app: &mut RustGisApp, params: &Value) -> Result<(), String> {
    let given = params.get("pane").and_then(Value::as_str).unwrap_or_default();
    let found = PANES.iter().position(|(_, key)| key.strip_prefix("pane.").is_some_and(|n| n.eq_ignore_ascii_case(given)));
    // `{"close": true}` closes the pane, in its window or as its tab, as its own command does.
    if let Some(i) = found
        && params.get("close").and_then(Value::as_bool) == Some(true)
    {
        crate::panes::close_pane_of(app, crate::panes::right_title(PANES[i].0).1);
        return Ok(());
    }
    if app.chrome.is_some() {
        return Err(tl!("A pane goes to a window of its own only in the desktop interface.").to_string());
    }
    // The AI Assistant's pane goes nowhere while its extension is off, as its own command says.
    if given.eq_ignore_ascii_case("Assistant")
        && let Some(why) = app.session.extensions().blocks(crate::panes::right_title(RightPane::Assistant).1)
    {
        return Err(why);
    }
    let Some(i) = found else {
        let names: Vec<&str> = PANES.iter().filter_map(|(_, key)| key.strip_prefix("pane.")).collect();
        return Err(crate::i18n::fmt("\"pane\" is one of {names}", &[("names", &names.join(", "))]));
    };
    // With no plugin's panel to show, a window would open with nothing in it, or not at all.
    if PANES[i].0 == RightPane::Plugin && app.ui.plugin_panel.plugin.is_none() && for_pane!(i, detach::target, app, params)? {
        return Err(tl!("No plugin panel is open.").to_string());
    }
    for_pane!(i, detach::command, app, params)
}

/// Closes pane `pane`'s window, if it is in one: it goes back without its tab. Whether it was. A
/// move out asked for and not done yet is dropped either way, as the pane closes.
pub(crate) fn close(app: &mut RustGisApp, pane: RightPane) -> bool {
    let Some(i) = index(pane) else { return false };
    let out = app.ui.pane_out(pane);
    if let Some(w) = app.ui.pane_windows.get_mut(i) {
        w.closing |= out;
    }
    // Put in view while out (a pane set): it isn't any more, or the next frame would open it again.
    if out && app.ui.right == Some(pane) {
        app.ui.right = app.ui.right_open.iter().copied().find(|p| !app.ui.pane_out(*p));
    }
    for_pane!(i, detach::attach, app);
    // Out until the panes' windows are drawn: the closed panel's pick takes no click meanwhile.
    if out && pane == RightPane::Plugin {
        crate::pluginpanel::cancel_pick(app);
    }
    out
}

/// The panes' windows, while they are out, and then the moves asked for.
pub(crate) fn show(app: &mut RustGisApp, ctx: &egui::Context) {
    // The touch interface has no pane windows: one out from the settings shows as a pane there.
    if app.chrome.is_some() {
        app.ui.pane_windows.iter_mut().for_each(|w| w.out = false);
        return;
    }
    for i in 0..COUNT {
        for_pane!(i, detach::show, app, ctx);
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
