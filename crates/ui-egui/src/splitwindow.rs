//! The side-by-side view's second map in a window of its own, for a second monitor (#3930, part
//! 5): the main window's view gives the whole room to the active map. It is the same second map,
//! drawn as in the right half: read-only, at its own camera (the active one's while views are
//! linked), with the linked cursor. Panning and zooming in it, and a 3D view there, are not part
//! of it.

use egui::{Rect, Sense, Ui, pos2, vec2};
use serde_json::Value;

use crate::RustGisApp;
use crate::detach::{self, Detached, Part};
use crate::inuse::Pane;
use crate::theme::Tokens;

pub(crate) struct Window;

impl Part for Window {
    const KEY: &'static str = "splitMap";
    const SIZE: [f32; 2] = [720.0, 540.0];
    const MIN_SIZE: [f32; 2] = [320.0, 240.0];
    const PANE: Pane = Pane::Other;

    fn title() -> &'static str {
        tl!("Second Map")
    }

    fn state(app: &mut RustGisApp) -> &mut Detached {
        &mut app.ws.split_window
    }

    fn state_ref(app: &RustGisApp) -> &Detached {
        &app.ws.split_window
    }

    /// While a second map is shown, and only in the desktop interface, which the File menu hides
    /// as it does the main window's view.
    fn shown(app: &RustGisApp) -> bool {
        app.chrome.is_none() && !app.ui.backstage && other(app).is_some()
    }

    fn project(app: &RustGisApp) -> Option<u64> {
        Some(app.session.opened)
    }

    fn body(app: &mut RustGisApp, ui: &mut Ui) {
        let Some(other) = other(app) else { return };
        let t = Tokens::get(ui.ctx());
        let rect = ui.available_rect_before_wrap();
        ui.allocate_rect(rect, Sense::hover());
        crate::mapview::split_view(app, ui, other, rect, &t);
        if corner_button(ui, rect, tl!("Attach"), tl!("Put the second map back beside the active one")) {
            detach::attach::<Self>(app);
        }
    }

    fn moved(_app: &mut RustGisApp, _out: bool) {}
}

/// The second map, while it is another map than the active one.
pub(crate) fn other(app: &RustGisApp) -> Option<usize> {
    crate::mapview::split_map(app).filter(|i| *i != app.session.project.active_map)
}

/// Whether the second map is in its window rather than beside the active one. The touch interface
/// has no such window, whatever the settings say.
pub(crate) fn detached(app: &RustGisApp) -> bool {
    app.ws.split_window.out && app.chrome.is_none()
}

/// `ui.splitView`'s `"window"`: where the second map is asked to go (`true`: its window), if it is.
pub(crate) fn asked(app: &RustGisApp, params: &Value) -> Result<Option<bool>, String> {
    match params.get("window") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(true)) if app.chrome.is_some() => {
            Err(tl!("The second map goes to a window of its own only in the desktop interface.").to_string())
        }
        Some(Value::Bool(window)) => Ok(Some(*window)),
        Some(_) => Err(tl!("\"window\" is true or false").to_string()),
    }
}

/// Moves the second map to its window or back beside the active one.
pub(crate) fn go(app: &mut RustGisApp, window: bool) -> Result<(), String> {
    detach::command::<Window>(app, &serde_json::json!({"detached": window}))
}

/// The second map's window, while it is out.
pub(crate) fn show(app: &mut RustGisApp, ctx: &egui::Context) {
    detach::show::<Window>(app, ctx);
}

/// A button at the top right of `rect`, over the map: whether it was clicked.
pub(crate) fn corner_button(ui: &mut Ui, rect: Rect, label: &str, hover: &str) -> bool {
    let size = vec2(88.0, 24.0);
    let at = Rect::from_min_size(pos2(rect.max.x - size.x - 8.0, rect.min.y + 6.0), size);
    ui.put(at, egui::Button::new(label)).on_hover_text(hover).clicked()
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
