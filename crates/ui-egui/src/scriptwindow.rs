//! The Script editor in a window of its own (#3824): a system window where the app can open one
//! and a window inside it where it can't (the browser), with the script's lines numbered.

use egui::Ui;
use egui::text_edit::TextEditOutput;
use serde_json::Value;

use crate::detach::{self, Detached, Part};
use crate::inuse::Pane;
use crate::theme::Tokens;
use crate::{RightPane, RustGisApp};

/// The Script editor, as a part of the main window that goes to a window of its own.
pub(crate) struct Script;

impl Part for Script {
    const KEY: &'static str = "script";
    // As large as the editor likes.
    const SIZE: [f32; 2] = [760.0, 680.0];
    const MIN_SIZE: [f32; 2] = [360.0, 320.0];
    // A pane of its own, as the Script pane is: not the one last used in the main window, whose
    // rows or layers a key here would take.
    const PANE: Pane = Pane::Other;

    fn title() -> &'static str {
        tl!("Script")
    }

    fn state(app: &mut RustGisApp) -> &mut Detached {
        &mut app.workflow.script_window
    }

    fn state_ref(app: &RustGisApp) -> &Detached {
        &app.workflow.script_window
    }

    fn begin(app: &mut RustGisApp) {
        crate::analysispane::start_over_in_another_project(app);
    }

    fn project(app: &RustGisApp) -> Option<u64> {
        app.workflow.script_project()
    }

    fn forward(app: &RustGisApp) -> bool {
        app.workflow.script_window.forward || app.workflow.script_focus_requested
    }

    fn hold_keys(app: &mut RustGisApp, ctx: &egui::Context) -> bool {
        let had = ctx.memory(|m| m.has_focus(egui::Id::unique("script_text")));
        had | std::mem::take(&mut app.workflow.script_focus_requested)
    }

    fn give_keys_back(app: &mut RustGisApp) {
        app.workflow.script_focus_requested = true;
    }

    fn body(app: &mut RustGisApp, ui: &mut Ui) {
        let t = Tokens::get(ui.ctx());
        crate::analysispane::script_editor(app, ui, &t);
    }

    fn over(app: &mut RustGisApp, ctx: &egui::Context) {
        crate::analysispane::script_details(app, ctx);
    }

    fn moved(app: &mut RustGisApp, out: bool) {
        if out {
            app.workflow.script_window.tab = app.ui.right_open.iter().position(|p| *p == RightPane::Script);
            app.ui.close_right(RightPane::Script);
        } else {
            app.ui.open_right(RightPane::Script);
            if let (Some(was), Some(now)) =
                (app.workflow.script_window.tab.take(), app.ui.right_open.iter().position(|p| *p == RightPane::Script))
            {
                let tab = app.ui.right_open.remove(now);
                app.ui.right_open.insert(was.min(app.ui.right_open.len()), tab);
            }
        }
    }
}

/// The window's id among the app's viewports.
#[cfg(test)]
fn viewport() -> egui::ViewportId {
    detach::viewport::<Script>()
}

/// `ui.script.window {"detached": …}`; without it, the other of the two.
pub(crate) fn command(app: &mut RustGisApp, params: &Value) -> Result<(), String> {
    detach::command::<Script>(app, params)
}

/// Whether the Script Results window is drawn by the script's system window rather than the main
/// one.
pub(crate) fn owns_details(app: &RustGisApp, ctx: &egui::Context) -> bool {
    detach::in_system_window::<Script>(app, ctx)
}

/// What the Script pane shows while the editor is in its window.
pub(crate) fn placeholder(app: &mut RustGisApp, ui: &mut Ui) {
    egui::Frame::NONE.inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
        ui.label(tl!("The script is in a window of its own."));
        if ui.button(tl!("Bring it back")).clicked() {
            detach::attach::<Script>(app);
        }
    });
}

/// The window, while the editor is in it, and then a move asked for.
pub(crate) fn show(app: &mut RustGisApp, ctx: &egui::Context) {
    detach::show::<Script>(app, ctx);
}

/// The room the line numbers of `script` take, in points.
pub(crate) fn numbers_width(ui: &Ui, script: &str) -> i8 {
    let digits = script.split('\n').count().to_string().len().max(2);
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    let digit = ui.fonts_mut(|f| f.glyph_width(&font, '0'));
    (digit * digits as f32 + 8.0).min(f32::from(i8::MAX)) as i8
}

/// Each line of the text whose first row is in `view`, with that row's top and bottom, both in the
/// galley's own coordinates: a line that wraps is one, as a run's error names them. The rows past
/// the view aren't walked.
fn numbered(galley: &egui::Galley, view: egui::Rangef) -> Vec<(usize, egui::Rangef)> {
    let (mut line, mut first, mut out) = (1, true, Vec::new());
    for row in &galley.rows {
        let y = row.rect().y_range();
        if y.min > view.max {
            break;
        }
        if first && y.max >= view.min {
            out.push((line, y));
        }
        first = row.ends_with_newline;
        line += usize::from(row.ends_with_newline);
    }
    out
}

/// The line numbers, to the left of the box's text.
pub(crate) fn paint_numbers(ui: &Ui, out: &TextEditOutput, room: f32) {
    let origin = crate::widgets::text_origin(out);
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    let color = ui.visuals().weak_text_color();
    let right = out.response.rect.left() + room - 4.0;
    let clip = ui.clip_rect().y_range();
    for (line, rows) in numbered(&out.galley, egui::Rangef::new(clip.min - origin.y, clip.max - origin.y)) {
        ui.painter().text(egui::pos2(right, rows.min + origin.y), egui::Align2::RIGHT_TOP, line, font.clone(), color);
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
