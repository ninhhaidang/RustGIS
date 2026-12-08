//! The open layout in a window of its own, for a second monitor (#3930): the main window's view
//! shows the map again, so the map and the sheet are both in sight. It is the same layout, not a
//! copy: the Layout ribbon tab and the `layout.*` commands go on acting on it, as `active_layout`
//! doesn't change. The selected element's Format pane goes with it, beside the sheet, as in QGIS's
//! layout window; the main window's Format pane formats a text on the map meanwhile.

use crate::RustGisApp;
use crate::inuse::Pane;
use crate::theme::Tokens;
use egui::Ui;

pub(crate) struct Window;

/// The Format pane's width beside the sheet, as the main window's right pane opens.
const FORMAT_WIDTH: f32 = 320.0;
/// The narrowest it is where the window has the room, as the main window's right pane: wider
/// than any one of its controls.
const FORMAT_MIN: f32 = 260.0;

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
        // The system window has lost the keys (the main window or another app was clicked): text
        // being typed in its Format pane is saved. Its field no longer has them either (egui says
        // so while its window isn't the one in front), and would drop the text.
        if !ui.ctx().embed_viewports() && !ui.input(|i| i.focused) {
            super::commit_drafts(app);
        }
        let layer = ui.layer_id();
        let rect = egui::Frame::NONE
            .fill(t.pane)
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                // The pane first, so the sheet takes the room left of it: half the window at most,
                // but at least `FORMAT_MIN`, as the main window's right pane, while the window has
                // that much room, even if that is more than half. A window squeezed into a small
                // view (the browser's) gives the sheet less, and below `FORMAT_MIN` gives the pane
                // all of it and the sheet none.
                let room = ui.available_width();
                let max = (room / 2.0).max(FORMAT_MIN).min(room);
                egui::Panel::right("layout_window_format")
                    .resizable(true)
                    .default_size(FORMAT_WIDTH.min(max))
                    .size_range(FORMAT_MIN.min(max)..=max)
                    .frame(egui::Frame::NONE.fill(t.pane))
                    .show(ui, |ui| {
                        // As wide as the user made it: wider content is never reported to the
                        // panel, as in the main window's right pane (#307). Rows wider than it
                        // scroll sideways, as a narrow window leaves the pane narrow.
                        let rect = ui.available_rect_before_wrap();
                        let mut body = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(*ui.layout()));
                        egui::ScrollArea::both().auto_shrink([false, false]).show(&mut body, |ui| {
                            egui::Frame::NONE.inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| super::format(app, ui, &t));
                        });
                        ui.advance_cursor_after_rect(rect);
                    });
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

    fn moved(app: &mut RustGisApp, out: bool) {
        // Drawn again at the size of where it now is.
        app.layout.key = None;
        // Text typed into the Format pane goes with the window it was typed in: its field in the
        // other window is another one, which doesn't have the keys.
        super::commit_drafts(app);
        // Back in the view, the element selected in the window opens the right pane on it, as
        // selecting it there does.
        if !out {
            app.layout.formatted = None;
        }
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
