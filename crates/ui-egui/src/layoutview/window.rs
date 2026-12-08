//! The open layout in a window of its own, for a second monitor (#3930): the main window's view
//! shows the map again, so the map and the sheet are both in sight. It is the same layout, not a
//! copy: the Layout ribbon tab, the Format pane and the `layout.*` commands go on acting on it, as
//! `active_layout` doesn't change.

use crate::RustGisApp;
use crate::inuse::Pane;
use crate::theme::Tokens;
use egui::Ui;

pub(crate) struct Window;

impl crate::detach::Part for Window {
    const KEY: &'static str = "layout";
    const SIZE: [f32; 2] = [900.0, 520.0];
    const MIN_SIZE: [f32; 2] = [480.0, 360.0];
    const PANE: Pane = Pane::Layout;

    fn title() -> &'static str {
        tl!("Layout")
    }

    fn state(app: &mut RustGisApp) -> &mut crate::detach::Detached {
        &mut app.layout.window
    }

    fn state_ref(app: &RustGisApp) -> &crate::detach::Detached {
        &app.layout.window
    }

    /// With a layout open, and only in the desktop interface: the touch one shows a layout in its
    /// own view.
    fn shown(app: &RustGisApp) -> bool {
        app.chrome.is_none() && !app.ui.backstage && app.session.active_layout.is_some()
    }

    fn project(app: &RustGisApp) -> Option<u64> {
        Some(app.session.opened)
    }

    /// Esc stops the drawing tool or map navigation, as in the main window.
    fn own_keys(app: &mut RustGisApp, ctx: &egui::Context) {
        let busy = app.layout.tool.is_some() || app.layout.navigate;
        if busy && !ctx.egui_wants_keyboard_input() && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            app.layout.cancel_tool();
        }
    }

    fn body(app: &mut RustGisApp, ui: &mut Ui) {
        let t = Tokens::get(ui.ctx());
        let layer = ui.layer_id();
        let rect = egui::Frame::NONE
            .fill(t.pane)
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                super::show(app, ui);
            })
            .response
            .rect;
        // In the browser the window is the main window's: a press in it puts the layout in use,
        // for the keys that follow.
        if ui.ctx().embed_viewports() {
            app.ui.in_use.drawn(Pane::Layout, layer, rect);
        }
    }

    fn moved(app: &mut RustGisApp, _out: bool) {
        // Drawn again at the size of where it now is.
        app.layout.key = None;
    }
}

/// The layout's window, while it is out. Another layout opened, or the same one opened again,
/// brings it forward.
pub(crate) fn show_window(app: &mut RustGisApp, ctx: &egui::Context) {
    let showing = app.session.active_layout;
    if app.layout.window.out && showing.is_some() && showing != app.layout.window_showing {
        app.layout.window.forward = true;
    }
    app.layout.window_showing = showing;
    crate::detach::show::<Window>(app, ctx);
}

/// Whether the layout's window is out, whether or not a layout is open (`active_layout` says that).
/// The touch interface has no such window, whatever the settings say.
pub(crate) fn detached(app: &RustGisApp) -> bool {
    app.layout.window.out && app.chrome.is_none()
}

/// Whether the keys of `pane` act on the open layout: in the main window's view while the layout
/// is there, else in the layout's window.
pub(crate) fn on_layout(app: &RustGisApp, pane: Pane) -> bool {
    app.session.active_layout.is_some() && (!detached(app) || pane == Pane::Layout)
}
