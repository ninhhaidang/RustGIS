//! The Script editor in a window of its own (#3824): a system window where the app can open one
//! and a window inside it where it can't (the browser), with the script's lines numbered.

use egui::text_edit::TextEditOutput;
use egui::{Ui, ViewportBuilder, ViewportCommand, ViewportId};
use serde_json::Value;

use crate::theme::Tokens;
use crate::{RightPane, RustGisApp};

/// The window's id among the app's viewports.
fn viewport() -> ViewportId {
    ViewportId::from_hash_of("script_window")
}

/// Whether the editor is in its window, and a move or a call for it that waits for the frame to
/// be drawn.
#[derive(Default)]
pub(crate) struct Detached {
    pub(crate) out: bool,
    /// Asked to move it (`true`: out), done once the frame has drawn it where it is: one box
    /// can't be in two places in a frame.
    asked: Option<bool>,
    /// The window is to come forward: the Script was opened while it holds the editor.
    pub(crate) forward: bool,
    /// Where the Script's tab was among the right pane's, to put it back there.
    tab: Option<usize>,
    /// The box had the keys when the editor began to wait for the main window, which gives them
    /// back.
    refocus: bool,
    /// What the main window had up as the window's last pass ended: what comes up between two, a
    /// run's question, is told as what the window's own keys open.
    seen: Asked,
}

/// `ui.script.window {"detached": …}`; without it, the other of the two.
pub(crate) fn command(app: &mut RustGisApp, params: &Value) -> Result<(), String> {
    let w = &mut app.workflow.script_window;
    let out = match params.get("detached") {
        None | Some(Value::Null) => !w.asked.unwrap_or(w.out),
        Some(Value::Bool(out)) => *out,
        Some(_) => return Err(tl!("\"detached\" is true or false").to_string()),
    };
    w.asked = (out != w.out).then_some(out);
    Ok(())
}

/// Whether the Script Results window is drawn by the script's system window rather than the main
/// one.
pub(crate) fn owns_details(app: &RustGisApp, ctx: &egui::Context) -> bool {
    app.workflow.script_window.out && !ctx.embed_viewports()
}

/// What the Script pane shows while the editor is in its window.
pub(crate) fn placeholder(app: &mut RustGisApp, ui: &mut Ui) {
    egui::Frame::NONE.inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
        ui.label(tl!("The script is in a window of its own."));
        if ui.button(tl!("Bring it back")).clicked() {
            app.workflow.script_window.asked = Some(false);
        }
    });
}

/// The window, while the editor is in it, and then a move asked for.
pub(crate) fn show(app: &mut RustGisApp, ctx: &egui::Context) {
    if app.workflow.script_window.out {
        window(app, ctx);
    }
    app.workflow.script_window.forward = false;
    let Some(out) = app.workflow.script_window.asked.take() else { return };
    app.workflow.script_window.out = out;
    if out {
        app.workflow.script_window.tab = app.ui.right_open.iter().position(|p| *p == RightPane::Script);
        app.ui.close_right(RightPane::Script);
    } else {
        app.ui.field_menu.forget(viewport());
        app.workflow.script_window.seen = Asked::default();
        app.workflow.script_window.refocus = false;
        app.ui.open_right(RightPane::Script);
        if let (Some(was), Some(now)) =
            (app.workflow.script_window.tab.take(), app.ui.right_open.iter().position(|p| *p == RightPane::Script))
        {
            let tab = app.ui.right_open.remove(now);
            app.ui.right_open.insert(was.min(app.ui.right_open.len()), tab);
        }
    }
    ctx.request_repaint();
}

fn window(app: &mut RustGisApp, ctx: &egui::Context) {
    crate::analysispane::start_over_in_another_project(app);
    // A modal dialog or a question up in the main window: the editor waits for its answer.
    let waits = crate::chrome::behind_a_dialog(app, ctx);
    let forward = app.workflow.script_window.forward || app.workflow.script_focus_requested;
    // As large as the editor likes. A system window is asked for it once: a size that followed
    // the main window's would resize the script's with it.
    let size = egui::vec2(760.0, 680.0);
    if ctx.embed_viewports() {
        // Within the app window that holds it.
        inside_the_app(app, ctx, size.min(ctx.content_rect().size() - egui::vec2(48.0, 96.0)).max(egui::Vec2::ZERO), forward);
        return;
    }
    let builder = ViewportBuilder::default().with_title(tl!("Script")).with_inner_size(size).with_min_inner_size([360.0, 320.0]);
    ctx.show_viewport_immediate(viewport(), builder, |ui, _| {
        let t = Tokens::get(ui.ctx());
        let ctx = ui.ctx().clone();
        if ctx.input(|i| i.viewport().close_requested()) {
            app.workflow.script_window.asked = Some(false);
        }
        let seen = std::mem::take(&mut app.workflow.script_window.seen);
        if waits {
            hold(app, &ctx);
        } else if std::mem::take(&mut app.workflow.script_window.refocus) {
            app.workflow.script_focus_requested = true;
        }
        crate::fieldmenu::play(app, &ctx);
        crate::chrome::window_shortcuts(app, &ctx);
        // What a shortcut just did counts for the keys that came with it: another project, or
        // something the main window now asks.
        let opened = app.workflow.script_project();
        crate::analysispane::start_over_in_another_project(app);
        let waits = waits || opened != app.workflow.script_project() || crate::chrome::behind_a_dialog(app, &ctx);
        if waits {
            hold(app, &ctx);
        }
        egui::CentralPanel::default().show(ui, |ui| {
            if waits {
                // What greys the editor out, where the main window can't come forward to show it.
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
            crate::analysispane::script_editor(app, ui, &t);
        });
        crate::analysispane::script_details(app, &ctx);
        crate::fieldmenu::show(app, &ctx);
        // Gone to another window, its menu is closed: only this pass can close it. As the focus is
        // lost, not whenever it isn't reported: a system may report it late.
        if ctx.input(|i| i.events.contains(&egui::Event::WindowFocused(false))) {
            app.ui.field_menu.leave(viewport());
        }
        let asked = asked_of_the_main_window(app);
        app.workflow.script_window.seen = asked;
        // Only as something comes up: an answered one leaves the user where they are.
        if asked != seen && asked != Asked::default() {
            come_forward(&ctx, ViewportId::ROOT);
        } else if forward {
            come_forward(&ctx, viewport());
        }
    });
}

/// Brings window `to` forward, and asks the system to draw the user's attention to it too, which
/// is what a window that can't raise itself (Wayland) gets.
fn come_forward(ctx: &egui::Context, to: ViewportId) {
    ctx.send_viewport_cmd_to(to, ViewportCommand::Focus);
    ctx.send_viewport_cmd_to(to, ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational));
}

/// The window where the app can't open one of the system's (the browser): its keys, dialogs and
/// menus are the app's own. Drawn here rather than by egui's stand-in for a viewport, which
/// opens in the top corner and can't be closed.
fn inside_the_app(app: &mut RustGisApp, ctx: &egui::Context, size: egui::Vec2, forward: bool) {
    let mut open = true;
    let shown = egui::Window::new(tl!("Script"))
        .id(egui::Id::unique("script_window"))
        .open(&mut open)
        .collapsible(false)
        .default_pos(ctx.content_rect().center() - size / 2.0)
        .default_size(size)
        .min_size([360.0, 320.0])
        .show(ctx, |ui| {
            let t = Tokens::get(ui.ctx());
            crate::analysispane::script_editor(app, ui, &t);
        });
    if let Some(shown) = shown.filter(|_| forward) {
        ctx.move_to_top(shown.response.layer_id);
    }
    if !open {
        app.workflow.script_window.asked = Some(false);
    }
}

/// The dialog up in the main window, and what else it may have up to be answered or used.
type Asked = (Option<&'static str>, [bool; 6]);

/// Holds what the window's keys type or run while the editor waits. Disabled, the box drops the
/// keys: they are given back once the main window is answered, as is a call for them that came
/// meanwhile.
fn hold(app: &mut RustGisApp, ctx: &egui::Context) {
    let had = ctx.memory(|m| m.has_focus(egui::Id::unique("script_text")));
    app.workflow.script_window.refocus |= had | std::mem::take(&mut app.workflow.script_focus_requested);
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
    ];
    (app.dialogs.open, up)
}

/// Whether an event types or runs something.
fn types(e: &egui::Event) -> bool {
    matches!(e, egui::Event::Key { .. } | egui::Event::Text(_) | egui::Event::Paste(_) | egui::Event::Cut | egui::Event::Ime(_))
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
