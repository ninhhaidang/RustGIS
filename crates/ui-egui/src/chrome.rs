//! Window chrome: the header (logo, Quick Access Toolbar, title, command search), the status bar,
//! keyboard shortcuts, the command search palette, About and notifications.

use egui::{Align2, CornerRadius, Key, KeyboardShortcut, Modifiers, Rect, Sense, Stroke, Ui, pos2, vec2};
use serde_json::{Value, json};

use crate::inuse::{KeyPress, Late, Pane};
use crate::mapview::Toast;
use crate::theme::{Tokens, regular, semibold};
use crate::widgets::{row_button, selectable_menu_row, small, text_w, why_disabled};
use crate::{RustGisApp, icons};

/// The native title bar the header is drawn into (macOS: a transparent title bar over a
/// full-size content view). The app reads it from the window system; `None` means the system
/// draws its own title bar above the header.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TitlebarMetrics {
    /// Width the window buttons (close, minimise, zoom) take from the left edge, in points.
    pub left_inset: f32,
    /// Height of the native title bar, in points; the window buttons are centred in it.
    pub height: f32,
    /// What double-clicking the title bar does, per the system setting.
    pub double_click: DoubleClick,
}

/// The system's "double-click a window's title bar to…" setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DoubleClick {
    Zoom,
    Minimize,
    Nothing,
}

impl TitlebarMetrics {
    /// What to assume before the window system has answered: the usual strip of window buttons.
    pub const FALLBACK: TitlebarMetrics = TitlebarMetrics { left_inset: 80.0, height: HEADER_HEIGHT, double_click: DoubleClick::Zoom };
}

/// The window command for a double-click on the header; `maximized` is the window's current state.
pub fn double_click_command(action: DoubleClick, maximized: bool) -> Option<egui::ViewportCommand> {
    match action {
        DoubleClick::Zoom => Some(egui::ViewportCommand::Maximized(!maximized)),
        DoubleClick::Minimize => Some(egui::ViewportCommand::Minimized(true)),
        DoubleClick::Nothing => None,
    }
}

/// Size and left padding of the header.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeaderLayout {
    pub height: f32,
    pub left_pad: f32,
    /// Space kept free at the bottom so the content centres on the window buttons when the native
    /// title bar is shorter than the header.
    pub bottom_pad: f32,
}

/// The usual header height, and the least a unified one gets; the title bar size is
/// `TitlebarMetrics::height`, which the app falls back to this for.
pub const HEADER_HEIGHT: f32 = 34.0;
const HEADER_PAD: f32 = 10.0;
/// How long the status bar names the MCP relay agent's last call beside the client count.
#[cfg(not(target_arch = "wasm32"))]
const RELAY_ACTION_SHOWN: std::time::Duration = std::time::Duration::from_secs(10);
/// Most a native title bar can add, and the widest strip of window buttons, in points.
const MAX_TITLEBAR_HEIGHT: f32 = 80.0;
const MAX_LEFT_INSET: f32 = 120.0;

pub fn header_layout(titlebar: Option<TitlebarMetrics>) -> HeaderLayout {
    // Whatever the window system reports is clamped; NaN falls back to the plain header.
    let clamp = |v: f32, lo: f32, hi: f32| if v.is_nan() { lo } else { v.clamp(lo, hi) };
    match titlebar {
        None => HeaderLayout { height: HEADER_HEIGHT, left_pad: HEADER_PAD, bottom_pad: 0.0 },
        Some(m) => {
            let native = clamp(m.height, 0.0, MAX_TITLEBAR_HEIGHT);
            let height = native.max(HEADER_HEIGHT);
            HeaderLayout { height, left_pad: clamp(m.left_inset, HEADER_PAD, MAX_LEFT_INSET), bottom_pad: height - native }
        }
    }
}

/// Draws the project controls and command search, giving the toolbar priority when the window narrows.
pub fn header(app: &mut RustGisApp, ui: &mut Ui) {
    let t = Tokens::get(ui.ctx());
    let layout = header_layout(app.ui.titlebar);
    egui::Panel::top("header")
        .exact_size(layout.height)
        .show_separator_line(false)
        .frame(egui::Frame::NONE.fill(t.header).inner_margin(egui::Margin {
            left: layout.left_pad.round() as i8,
            right: HEADER_PAD as i8,
            top: 0,
            bottom: layout.bottom_pad.round() as i8,
        }))
        .show(ui, |ui| {
            let full = ui.max_rect();
            // In a unified title bar the header is the window's title bar: drag it to move the
            // window, double-click to zoom. Registered first so the buttons above it win clicks.
            if app.ui.titlebar.is_some() {
                let bar = Rect::from_min_max(
                    pos2(full.min.x - layout.left_pad, full.min.y),
                    pos2(full.max.x + HEADER_PAD, full.max.y + layout.bottom_pad),
                );
                let drag = ui.interact(bar, egui::Id::unique("header_drag"), Sense::click_and_drag());
                if drag.double_clicked() {
                    let maximized = ui.ctx().input(|i| i.viewport().maximized).unwrap_or(false);
                    let action = app.ui.titlebar.map_or(DoubleClick::Zoom, |m| m.double_click);
                    if let Some(cmd) = double_click_command(action, maximized) {
                        ui.ctx().send_viewport_cmd(cmd);
                    }
                } else if drag.drag_started() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }
            }
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing = vec2(2.0, 0.0);
                let separate_search =
                    full.max.x - ui.cursor().min.x >= COMPACT_SEARCH_WIDTH + TOOLBAR_GAP + crate::widgets::SMALL_ICON_BUTTON_WIDTH;
                header_branding(ui, app, full.max.x, &t);
                quick_access(ui, app, full.max.x, separate_search);
                if !separate_search {
                    return;
                }
                // Everything right of the Quick Access Toolbar is laid out by measuring, so on a
                // narrow window the search box shrinks to an icon and the title shortens or hides
                // instead of overlapping other controls.
                let qat_end = ui.cursor().min.x + TOOLBAR_GAP;
                // Command search on the right: full width when there is room, a round icon button
                // otherwise. It never reaches into the toolbar.
                let label = tl!("Command Search");
                // As egui reads the keys: ⌘ on a Mac, the browser's too (from its user agent).
                let hint = if ui.ctx().os().is_mac() { "⌘K" } else { "Ctrl+K" };
                let right = full.max.x;
                let room = right - qat_end;
                let full_w = (text_w(ui, label, regular(12.0)) + text_w(ui, hint, regular(11.0)) + 70.0).clamp(200.0, 260.0);
                // Room kept for the title next to the search box.
                let reserve = (text_w(ui, &crate::i18n::shaped(&app.session.project.name), semibold(12.5)) + 16.0).min(160.0);
                let sw = if room >= full_w + reserve + 24.0 {
                    full_w
                } else if room >= 150.0 + reserve {
                    (room - reserve).clamp(150.0, full_w)
                } else {
                    COMPACT_SEARCH_WIDTH
                };
                let sr = Rect::from_min_max(pos2(right - sw, full.center().y - 12.0), pos2(right, full.center().y + 12.0));
                let resp = ui.interact(sr, egui::Id::unique("command_search_box"), Sense::click());
                ui.painter().rect_filled(sr, CornerRadius::same(12), if resp.hovered() { t.hover } else { t.input });
                ui.painter().rect_stroke(sr, CornerRadius::same(12), Stroke::new(1.0, t.border), egui::StrokeKind::Inside);
                let compact = sw < 100.0;
                let icon_x = if compact { sr.center().x } else { sr.min.x + 16.0 };
                icons::paint(
                    ui.painter(),
                    Rect::from_center_size(pos2(icon_x, sr.center().y), vec2(14.0, 14.0)),
                    "search",
                    t.text_dim,
                    t.accent,
                );
                if !compact {
                    let show_hint = sw >= full_w - 1.0;
                    let text_room = sr.width() - 40.0 - if show_hint { text_w(ui, hint, regular(11.0)) + 12.0 } else { 0.0 };
                    if text_w(ui, label, regular(12.0)) <= text_room {
                        ui.painter().text(pos2(sr.min.x + 30.0, sr.center().y), Align2::LEFT_CENTER, label, regular(12.0), t.text_dim);
                    }
                    if show_hint {
                        ui.painter().text(pos2(sr.max.x - 12.0, sr.center().y), Align2::RIGHT_CENTER, hint, regular(11.0), t.text_disabled);
                    }
                }
                let resp = if compact { resp.on_hover_text(format!("{label} ({hint})")) } else { resp };
                if resp.clicked() {
                    app.ui.command_search = Some(String::new());
                }
                // Title: centred when it fits, otherwise in the free gap; the map name and then the
                // project name drop out when there is no room.
                let title = crate::i18n::shaped(&format!("{}{}", app.session.project.name, if app.session.dirty() { " •" } else { "" }));
                // Paint the separator separately so a right-to-left map name does not make the
                // shaper reverse the separator onto the far side of the map name.
                let sep = "  —  ";
                let map = crate::i18n::shaped(&app.session.map().name);
                let (title_w, sep_w, map_w) =
                    (text_w(ui, &title, semibold(12.5)), text_w(ui, sep, regular(12.0)), text_w(ui, &map, regular(12.0)));
                let sub_w = sep_w + map_w;
                let (a, b) = (qat_end + 8.0, sr.min.x - 16.0);
                if b > a {
                    let with_sub = title_w + sub_w <= b - a;
                    let tw = if with_sub { title_w + sub_w } else { title_w };
                    if tw <= b - a {
                        let cx = (full.center().x - tw / 2.0).min(b - tw).max(a);
                        ui.painter().text(pos2(cx, full.center().y), Align2::LEFT_CENTER, &title, semibold(12.5), t.text);
                        if with_sub {
                            ui.painter().text(pos2(cx + title_w, full.center().y), Align2::LEFT_CENTER, sep, regular(12.0), t.text_dim);
                            ui.painter().text(
                                pos2(cx + title_w + sep_w, full.center().y),
                                Align2::LEFT_CENTER,
                                &map,
                                regular(12.0),
                                t.text_dim,
                            );
                        }
                    }
                }
            });
        });
}

const HISTORY: &str = "ui.undoHistory";
const COMPACT_SEARCH_WIDTH: f32 = 26.0;
const TOOLBAR_GAP: f32 = 8.0;
const HISTORY_MENU_WIDTH: f32 = 260.0;

/// Gives the overflow and search buttons priority over branding on a narrow canvas.
fn header_branding(ui: &mut Ui, app: &mut RustGisApp, right: f32, tokens: &Tokens) {
    let spacing = ui.spacing().item_spacing.x;
    let controls = COMPACT_SEARCH_WIDTH + TOOLBAR_GAP + crate::widgets::SMALL_ICON_BUTTON_WIDTH + spacing;
    let room = right - ui.cursor().min.x - controls;
    let logo = 24.0;
    let gutter = 10.0;
    if room < logo + gutter + spacing {
        return;
    }
    let (rect, _) = ui.allocate_exact_size(vec2(logo, logo), Sense::hover());
    app.paint_logo(ui, rect);
    let name = tl!("RustGIS");
    let font = semibold(13.0);
    let name_gap = 6.0;
    if right - ui.cursor().min.x - controls >= gutter + name_gap + text_w(ui, name, font.clone()) + spacing {
        ui.add_space(name_gap);
        ui.label(egui::RichText::new(name).font(font).color(tokens.text));
    }
    ui.add_space(gutter);
}

/// Fits as many toolbar items as the header has room for. At the narrowest width, search joins the overflow.
fn quick_access(ui: &mut Ui, app: &mut RustGisApp, right: f32, separate_search: bool) {
    // A pinned command of an extension that is off stays pinned, and isn't shown (#1752).
    let mut pinned = app.ui.quick_access.clone();
    pinned.retain(|id| !crate::extensionsui::hidden(app, id));
    let mut items = vec![
        ("project.new", "new", "New project"),
        ("ui.open", "open", "Open project"),
        ("ui.save", "save", "Save project"),
        ("edit.undo", "undo", "Undo"),
        ("edit.redo", "redo", "Redo"),
        (HISTORY, "history", "Undo History"),
    ];
    items.extend(pinned.iter().map(|id| {
        let label = crate::ribbon::QUICK.iter().find(|q| q.0 == id).map(|q| q.1).or_else(|| crate::keymap::ui_label(id)).unwrap_or(id);
        (id.as_str(), crate::ribbon::quick_icon(id), label)
    }));
    if !separate_search && !pinned.iter().any(|id| id == "ui.commandSearch") {
        items.push(("ui.commandSearch", "search", "Command Search"));
    }
    let spacing = ui.spacing().item_spacing.x;
    let width = crate::widgets::SMALL_ICON_BUTTON_WIDTH + spacing;
    // The spacing between toolbar buttons does not need another slot after the last button.
    let search_space = if separate_search { COMPACT_SEARCH_WIDTH + TOOLBAR_GAP } else { 0.0 };
    let slots = ((right - search_space - ui.cursor().min.x + spacing) / width).max(0.0) as usize;
    let direct = if items.len() <= slots { items.len() } else { slots.saturating_sub(1) };
    let (visible, overflow) = items.split_at(direct);
    for &(id, icon, label) in visible {
        if id == HISTORY {
            let button = small(ui, app, icon, "", label, "ui.menu", Value::Null, false);
            history_popup(&button).show(|ui| undo_history_rows(ui, app, button.clicked()));
        } else {
            let tooltip = match id {
                "edit.undo" => app.session.undo_label().map(|action| crate::i18n::fmt("Undo {action}", &[("action", tl_raw!(action))])),
                "edit.redo" => app.session.redo_label().map(|action| crate::i18n::fmt("Redo {action}", &[("action", tl_raw!(action))])),
                _ => None,
            };
            small(ui, app, icon, "", tooltip.as_deref().unwrap_or(label), id, Value::Null, false);
        }
    }
    if slots > 0 && !overflow.is_empty() {
        let button = small(ui, app, "chevron_down", "", "More Quick Access commands", "ui.menu", Value::Null, false);
        use egui::containers::menu::MenuConfig;
        let close = egui::PopupCloseBehavior::CloseOnClickOutside;
        let info = egui::UiStackInfo::new(egui::UiKind::Menu)
            .with_tag_value(MenuConfig::MENU_CONFIG_TAG, MenuConfig::default().close_behavior(close));
        egui::Popup::menu(&button).close_behavior(close).info(info).show(|ui| {
            for &(id, icon, label) in overflow {
                if id == HISTORY {
                    crate::widgets::submenu_row(ui, icon, tl!(label), |ui| undo_history_rows(ui, app, false));
                } else if crate::widgets::menu_row(ui, icon, tl!(label), "", crate::widgets::enabled(app, id)).clicked() {
                    let _ = app.run_by_user(id, Value::Null);
                    ui.close();
                }
            }
        });
    }
}

/// Creates a popup where clicks on the scrollbar keep the history list open.
fn history_popup(button: &egui::Response) -> egui::Popup<'_> {
    egui::Popup::menu(button).width(HISTORY_MENU_WIDTH).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
}

/// Shows all retained states. Activating a row queues the steps that lead to that state.
fn undo_history_rows(ui: &mut Ui, app: &mut RustGisApp, opening: bool) {
    ui.set_width(HISTORY_MENU_WIDTH);
    ui.strong(tl!("Undo History"));
    if !app.session.can_undo() && !app.session.can_redo() {
        ui.label(tl!("No project changes to undo or redo."));
        return;
    }
    let current = app.session.undo_depth();
    let position = app.session.history_position();
    // A step labels the state reached by applying it. The oldest state precedes all the
    // retained steps, including when the stack has reached its limit.
    let changes = app.session.undo_labels().chain(app.session.redo_labels());
    let states: Vec<_> = std::iter::once(None).chain(changes.map(Some)).collect();
    // Invalidate pointer gestures when commands change the history or its current position.
    ui.push_id(position, |ui| {
        egui::ScrollArea::vertical().max_height(300.0).auto_shrink([false, true]).show(ui, |ui| {
            for (index, action) in states.into_iter().enumerate().rev() {
                let (icon, command) = match index.cmp(&current) {
                    std::cmp::Ordering::Less => ("undo", Some("edit.undo")),
                    std::cmp::Ordering::Equal => ("history", None),
                    std::cmp::Ordering::Greater => ("redo", Some("edit.redo")),
                };
                let selected = command.is_none();
                let label = if selected {
                    let action = action.map_or_else(|| tl_raw!("Earliest available state"), crate::i18n::t_raw);
                    crate::i18n::fmt("Current: {action}", &[("action", action)])
                } else {
                    action.map_or_else(|| tl!("Earliest available state"), crate::i18n::t).into()
                };
                let row = selectable_menu_row(ui, icon, &label, selected);
                if selected && opening {
                    row.scroll_to_me(Some(egui::Align::Center));
                }
                if row.clicked()
                    && let Some(command) = command
                {
                    let total = index.abs_diff(current);
                    app.ui.history_jump = Some(HistoryJump { command, position, total, done: 0, cancel_pressed: false });
                    ui.ctx().request_repaint();
                    ui.close();
                }
            }
        });
    });
}

/// The remaining steps and the project history they were selected from.
pub(crate) struct HistoryJump {
    command: &'static str,
    position: (u64, u64),
    total: usize,
    done: usize,
    cancel_pressed: bool,
}

impl HistoryJump {
    /// `total` Undo steps from the history position `position`, as the Messages pane's Undo to
    /// before this asks: a long jump has the same progress and Cancel as Undo History's.
    pub(crate) fn undo(position: (u64, u64), total: usize) -> Self {
        Self { command: "edit.undo", position, total, done: 0, cancel_pressed: false }
    }

    /// Restores a reply with the same progress and cancellation as an Undo jump.
    pub(crate) fn redo(position: (u64, u64), total: usize) -> Self {
        Self { command: "edit.redo", position, total, done: 0, cancel_pressed: false }
    }
}

/// What `edit.undo` answers when it only left a Move Scan: no step was undone (`Reads::cancel_scan_moves`), and an Undo jump does
/// not count it as one.
pub(crate) const LEFT_MOVE_SCAN: &str = "raster.moveScan";

/// Advances a jump within the frame budget. Each step uses the UI's normal undo/redo cleanup.
/// A step already in progress finishes before yielding. Project changes invalidate the rest.
pub(crate) fn advance_history_jump(app: &mut RustGisApp, ctx: &egui::Context) {
    if app.ui.backstage
        || crate::saveprompt::waiting(app)
        || app.save_prompt.closing
        || app.dialogs.open.is_some()
        || ctx.memory(|memory| memory.top_modal_layer()).is_some()
        || ctx.current_pass_index() != 0
    {
        return;
    }
    let Some(mut jump) = app.ui.history_jump.take() else { return };
    if jump.cancel_pressed {
        app.ui.history_jump = Some(jump);
        return;
    }
    if app.session.history_position() != jump.position {
        app.session.notify(tl!("The history jump stopped because the project changed."), false);
        return;
    }
    ctx.request_repaint();
    #[cfg(not(target_arch = "wasm32"))]
    if jump.command == "edit.undo" && jump.done == 0 {
        app.leave_scan_moves_for_jump();
    }
    let start = web_time::Instant::now();
    while jump.done < jump.total {
        match app.run_by_user(jump.command, Value::Null) {
            Err(_) => return,
            // Leaving a queued Move Scan went back no step (#5932): the jump still takes every step it asked.
            Ok(v) if v.get("cancelled").and_then(Value::as_str) == Some(LEFT_MOVE_SCAN) => continue,
            Ok(_) => jump.done += 1,
        }
        if jump.done < jump.total && start.elapsed() >= std::time::Duration::from_millis(8) {
            jump.position = app.session.history_position();
            app.ui.history_jump = Some(jump);
            return;
        }
    }
}

/// Shows map readouts and progress controls for work the user can cancel.
pub fn status_bar(app: &mut RustGisApp, ui: &mut Ui) {
    let t = Tokens::get(ui.ctx());
    egui::Panel::bottom("status")
        .exact_size(26.0)
        .show_separator_line(false)
        .frame(egui::Frame::NONE.fill(t.status_bar).inner_margin(egui::Margin { left: 10, right: 10, top: 0, bottom: 0 }))
        .show(ui, |ui| {
            let r = ui.max_rect();
            ui.painter().line_segment([pos2(r.min.x - 10.0, r.min.y), pos2(r.max.x + 10.0, r.min.y)], Stroke::new(1.0, t.border));
            // Changing readouts never resize the map: layout and paint stay inside the fixed
            // strip even when a system font or a coordinate needs more room.
            let mut content = ui.new_child(egui::UiBuilder::new().max_rect(r));
            content.shrink_clip_rect(r);
            let ui = &mut content;
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing = vec2(10.0, 0.0);
                // The readouts take the room the right-hand group leaves (as wide as it was last
                // frame) and scroll sideways past it in a narrow window, rather than run under it.
                let right = egui::Id::unique("status_right_width");
                let room = ui.available_width() - ui.data(|d| d.get_temp::<f32>(right)).unwrap_or(0.0) - 10.0;
                let size = vec2(room.max(0.0), ui.available_height());
                ui.allocate_ui_with_layout(size, egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    // Download controls stay in reach while the map readouts scroll past them.
                    if !app.ui.downloads.is_empty() || reads_under_way(app) {
                        downloads_status(app, ui, &t);
                        sep(ui, &t);
                    }
                    crate::widgets::floating_scrolling_row(ui, "status_readouts", |ui| readouts(app, ui, &t));
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    // The CPU/GPU backend toggle, then the frame rate (live while the map moves,
                    // "— fps" when idle), then the last render's cost.
                    let gpu = app.map.gpu_enabled;
                    let resp = ui.add(
                        egui::Label::new(egui::RichText::new(if gpu { "GPU" } else { "CPU" }).size(11.0).monospace().color(if gpu {
                            t.accent_text
                        } else {
                            t.text_dim
                        }))
                        .sense(Sense::click()),
                    );
                    if resp.on_hover_text(tl!("Switch between GPU and CPU map rendering")).clicked() {
                        let _ = app.run("ui.map.gpu", Value::Null);
                    }
                    sep(ui, &t);
                    let fps = app.map.fps(ui.input(|i| i.time)).map(|n| format!("{n} fps")).unwrap_or_else(|| "— fps".into());
                    ui.label(egui::RichText::new(fps).size(11.0).monospace().color(t.text_disabled))
                        .on_hover_text(tl!("Map frames per second (live while the map moves)"));
                    sep(ui, &t);
                    ui.label(egui::RichText::new(format!("{} ms", app.map.render_ms)).size(11.0).color(t.text_disabled))
                        .on_hover_text(tl!("Last map render time"));
                    sep(ui, &t);
                    // The MCP relay: while it runs, an attached agent works in this session, so
                    // its authenticated client count is shown and a click stops it. Desktop only.
                    #[cfg(not(target_arch = "wasm32"))]
                    {
                        if let Some((text, running)) = crate::jupyterui::status(app) {
                            let color = if running { t.accent_text } else { t.text_dim };
                            let resp = ui.add(egui::Label::new(egui::RichText::new(text).size(11.5).color(color)).sense(Sense::click()));
                            resp.widget_info(|| {
                                egui::WidgetInfo::labeled(egui::Role::Button, true, tl!("Stop JupyterLab and its kernels"))
                            });
                            if resp.on_hover_text(tl!("Stop JupyterLab and its kernels")).clicked() {
                                let _ = app.run("ui.jupyterLab", json!({"stop": true}));
                            }
                            sep(ui, &t);
                        }
                        if let Some((n, last, full)) = app.relay.as_ref().map(|r| (r.attached_clients(), r.last_action(), r.full_access())) {
                            // Full access is shown apart: agents may run anything then.
                            let (mut text, mut hover, mut color) = if full {
                                (
                                    crate::i18n::fmt("MCP relay · full access · {n} attached", &[("n", &n.to_string())]),
                                    tl!("Agents have full access: they may run scripts, tasks, models and plugins. Click to stop the MCP relay")
                                        .to_string(),
                                    t.red,
                                )
                            } else {
                                (
                                    crate::i18n::fmt("MCP relay · {n} attached", &[("n", &n.to_string())]),
                                    tl!("Stop MCP relay").to_string(),
                                    if n > 0 { t.accent_text } else { t.text_dim },
                                )
                            };
                            // What the agent just ran, while the user watches it work: for a few
                            // seconds beside the count, and on hover until the next call.
                            if let Some(a) = last {
                                let ago = a.at.elapsed();
                                if ago < RELAY_ACTION_SHOWN {
                                    text = format!("{text} · {}", a.label);
                                    if !a.ok {
                                        color = t.red;
                                    }
                                    ui.ctx().request_repaint_after(RELAY_ACTION_SHOWN.saturating_sub(ago));
                                }
                                let said = if a.ok { "Last agent call: {call} ({secs} s ago)" } else { "Last agent call failed: {call} ({secs} s ago)" };
                                hover = format!(
                                    "{hover}\n{}",
                                    crate::i18n::fmt(said, &[("call", &a.detail), ("secs", &ago.as_secs().to_string())])
                                );
                            }
                            let resp = ui.add(egui::Label::new(egui::RichText::new(text).size(11.5).color(color)).sense(Sense::click()));
                            if resp.on_hover_text(hover).clicked() {
                                let _ = app.run("ui.mcpRelay", json!({"stop": true}));
                            }
                            sep(ui, &t);
                        } else if app.file_bridge.is_some() {
                            // Agents on with the relay down (its port taken): the file bridge alone.
                            let resp = ui.add(
                                egui::Label::new(egui::RichText::new(tl!("File bridge only")).size(11.5).color(t.amber)).sense(Sense::click()),
                            );
                            let hover = tl!("The MCP relay couldn't start; agents can still use the file bridge. Click to turn agents off");
                            if resp.on_hover_text(hover).clicked() {
                                let _ = app.run("ui.mcpRelay", json!({"stop": true}));
                            }
                            sep(ui, &t);
                        }
                    }
                    // The assistant's full access, shown with its pane closed too; a click ends it.
                    if crate::assistant::access(app) == rustgis_assistant::AssistantAccess::Full
                        && app.session.extensions().is_on(rustgis_engine::extensions::ASSISTANT.id)
                    {
                        let text = egui::RichText::new(tl!("Assistant: full access")).size(11.5).color(t.red);
                        let resp = ui.add(egui::Label::new(text).sense(Sense::click()));
                        let hover = tl!("The assistant runs files, the internet, scripts and plugins without asking. Click to go back to Ask");
                        if resp.on_hover_text(hover).clicked() {
                            crate::assistant::set_access(app, rustgis_assistant::AssistantAccess::Ask);
                        }
                        sep(ui, &t);
                    }
                    if ui.small_button(tl!("Messages")).on_hover_text(tl!("Review messages and failed network requests")).clicked() {
                        app.ui.messages_tab = Some(crate::diagnosticlog::Tab::History);
                        app.ui.open_right(crate::RightPane::DiagnosticLog);
                    }
                    let count = crate::diagnosticlog::observe(app);
                    if count > 0
                        && ui.add(
                            egui::Button::new(egui::RichText::new(crate::diagnosticlog::badge_label(count)).strong())
                                .small()
                                .fill(t.amber.gamma_multiply(0.15))
                                .stroke(Stroke::new(1.0, t.amber)),
                        )
                            .on_hover_text(tl!("Review what needs attention in this project"))
                            .clicked()
                    {
                        app.ui.messages_tab = Some(crate::diagnosticlog::Tab::NeedsAttention);
                        app.ui.open_right(crate::RightPane::DiagnosticLog);
                    }
                    // What the readouts leave room for: this group without the notice, which is cut to fit.
                    let width = ui.min_rect().width();
                    ui.data_mut(|d| d.insert_temp(right, width));
                    // Cut to the room left (the whole notice on hover), so it doesn't run
                    // over the selection count and coordinates. A click opens its history.
                    if let Some(running) = crate::pluginstart::running(app) {
                        ui.add(egui::Label::new(egui::RichText::new(running).size(11.5).color(t.accent)).truncate());
                    } else if let Some(waiting) = crate::pluginpanel::pick_hint(app) {
                        // A plugin's pick says what it waits for on the map.
                        ui.add(egui::Label::new(egui::RichText::new(waiting).size(11.5).color(t.accent)).truncate());
                    } else if let Some((n, text)) = app.session.notices.iter().rev().find(|n| !n.is_source_attention()).map(|n| {
                        // An error's short form, as its toast says it; the whole notice on hover.
                        let text = match notice_brief(app, n) {
                            Some((Some(title), cause)) => crate::i18n::fmt("{command}: {cause}", &[("command", &title), ("cause", &cause)]),
                            Some((None, cause)) => crate::i18n::display(&cause),
                            None => notice_text(n),
                        };
                        (n, text)
                    })
                        // With less room it would be a lone "…" over the readouts; Messages has it.
                        && ui.available_width() >= 48.0
                        && ui.add(
                            egui::Button::new(egui::RichText::new(&text).size(11.5).color(if n.error { t.red } else { t.text_dim }))
                                .frame(false)
                                .small()
                                .truncate(),
                        )
                        .on_hover_text(notice_hover(n))
                        .clicked() {
                        app.ui.messages_tab = Some(crate::diagnosticlog::Tab::History);
                        app.ui.open_right(crate::RightPane::DiagnosticLog);
                    }
                });
            });
        });
}

/// The jump's progress and Cancel on the desktop status bar or the phone's work strip.
fn history_jump_status(app: &mut RustGisApp, ui: &mut Ui) -> bool {
    let Some(jump) = &mut app.ui.history_jump else { return false };
    let action = if jump.command == "edit.undo" { tl_raw!("Undo") } else { tl_raw!("Redo") };
    let words = crate::i18n::fmt(
        "{action} {done} of {total}",
        &[("action", action), ("done", &jump.done.to_string()), ("total", &jump.total.to_string())],
    );
    let cancel = if app.chrome.is_some() {
        let button = ui.add(egui::Button::new(egui::RichText::new(tl!("Cancel")).size(16.0)).min_size(vec2(FINGER_CANCEL, FINGER)));
        ui.label(egui::RichText::new(words).size(14.0));
        button
    } else {
        ui.label(words);
        ui.small_button(tl!("Cancel"))
    }
    .on_hover_text(tl!("Stop at the state reached so far"));
    // A press and its release may arrive in different frames.
    jump.cancel_pressed = cancel.is_pointer_button_down_on();
    if cancel.clicked() {
        app.ui.history_jump = None;
    }
    true
}

/// The status bar's readouts and the work under way, left to right: the scale, the camera, the
/// pointer's coordinates and the map's system, the selection, and jobs with their Cancel.
fn readouts(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    ui.spacing_mut().item_spacing = vec2(10.0, 0.0);
    if history_jump_status(app, ui) {
        sep(ui, t);
    }
    // Scale: typed (1:12,345, 12345, 25k, …) and set with Enter, or picked from the
    // list. Esc, or clicking away, leaves the map's scale as it was.
    let scale = app.session.scale();
    let shown = rustgis_engine::map::graphics::scale_ratio(scale);
    let mut text = app.ui.scale_text.take().unwrap_or_else(|| shown.clone());
    let mut edit = egui::TextEdit::singleline(&mut text).id_salt("status_scale").desired_width(96.0).show(ui);
    // Clicking in selects the scale, so typing replaces it.
    if edit.response.gained_focus() {
        let end = edit.galley.text().chars().count();
        edit.state.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(end))));
        edit.state.store(ui.ctx(), edit.response.id);
    }
    let r = edit.response.response.on_hover_text(tl!("Type a scale, such as 1:12,345, 12345 or 25k, and press Enter"));
    // The box's own focus, not the window's: switching windows keeps a half-typed scale.
    if ui.ctx().memory(|m| m.has_focus(r.id)) {
        app.ui.scale_text = Some(text);
    } else if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && text != shown {
        match parse_scale(&text) {
            Some(s) => {
                let _ = app.run("map.setScale", json!({"scale": s}));
            }
            None => app.session.notify(crate::i18n::fmt("'{text}' isn't a scale: type one such as 1:12,345", &[("text", &text)]), true),
        }
    }
    let presets = ui
        .add(egui::Button::new("▾").small().frame(false))
        .on_hover_text(tl!("Scale list (set the scales in Settings › Zoom › Scale List)"));
    crate::widgets::show_menu(&presets, egui::PopupCloseBehavior::CloseOnClick, |ui| {
        // The list set in Settings, or the default; the one closest to the map's scale, when it
        // is that scale but for rounding, is marked.
        let scales = crate::scalelistui::scales(app).to_vec();
        let off = |s: f64| (scale / s - 1.0).abs();
        let current = scales.iter().copied().filter(|s| off(*s) < 1e-6).min_by(|a, b| off(*a).total_cmp(&off(*b)));
        for s in scales {
            if crate::widgets::choice_row(ui, current == Some(s), format!("1:{}", crate::ribbon::fmt_thousands(s))).clicked() {
                let _ = app.run("map.setScale", json!({"scale": s}));
                ui.close();
            }
        }
    });
    // The map's zoom level, bearing and pitch; clicking them on a turned or tilted map
    // faces north and looks straight down again.
    let cam = app.session.map().camera;
    let zoom = app.session.zoom().map_or_else(|| "—".to_string(), |z| format!("{z:.1}"));
    let text = crate::i18n::fmt(
        "Zoom {z} · Bearing {b}° · Pitch {p}°",
        // Rounded first, then + 0.0: a bearing just below zero reads 0, not -0.
        &[("z", &zoom), ("b", &format!("{:.0}", cam.bearing.round() + 0.0)), ("p", &format!("{:.0}", cam.pitch.round() + 0.0))],
    );
    let level = cam.bearing.round() == 0.0 && cam.pitch.round() == 0.0;
    let resp = ui.add(
        egui::Label::new(egui::RichText::new(text).monospace().size(11.5).color(if level { t.text_dim } else { t.accent_text }))
            .sense(Sense::click()),
    );
    let resp = resp.on_hover_text(tl!(
        "Zoom: the map's zoom level, as web maps count it. Bearing: the direction the top of the map faces, clockwise from north. Pitch: the tilt from looking straight down. Click to reset bearing and pitch."
    ));
    if resp.clicked() && !level {
        let _ = app.run("map.resetNorth", json!({}));
    }
    // The pointer's coordinates and the map's coordinate system change on a click, so
    // they are buttons, framed to look it. The two buttons' padding takes what the three
    // narrower gaps give up, so the bar, full in a narrow window, stays about as wide.
    let (gap, padding) = (ui.spacing().item_spacing.x, ui.spacing().button_padding.x);
    ui.spacing_mut().item_spacing.x = 6.0;
    ui.spacing_mut().button_padding.x = 3.0;
    sep(ui, t);
    // Pointer coordinates: on a local engineering drawing's map, in its metres, as degrees, UTM
    // and MGRS name no place there (#1971).
    let format = crate::coordreadout::on_map(app.map.coord_format, app.session.map());
    let earth = app.session.map().body().is_earth();
    // Kept after the pointer leaves the map, so a click here still shows the position;
    // dimmed then, to tell it from a live one.
    let kept = app.map.kept_pointer_lonlat(app.session.map().instance_id(), app.session.opened);
    let live = app.map.pointer_lonlat.is_some();
    // Layer coordinates name their system, the active layer's, which the map's beside
    // them isn't.
    let system = format.system(app.session.map(), app.session.active_layer);
    let mut text = format.readout(kept, earth, system.as_ref());
    // Named only beside a position: with none yet, the dash stands alone.
    if let Some(s) = system.as_ref().filter(|_| format == crate::CoordReadout::Layer && kept.is_some()) {
        text = format!("{text}  {}", s.name());
    }
    // Dimmed, not disabled: in its frame, disabled text would look like a button that is off.
    let color = if live { t.text } else { t.text_dim };
    let resp = ui.add(egui::Button::new(egui::RichText::new(text).monospace().size(11.5).color(color)).small());
    // A drawing's map reads in its metres whatever format is chosen: a click there would step
    // through formats it doesn't show.
    if app.session.map().projection == rustgis_engine::map::Projection::Engineering {
        let _ = resp.on_hover_text(tl!("A local engineering drawing's map reads in its own metres"));
    } else if resp.on_hover_text(format.hover()).clicked() {
        let _ = app.run("ui.coordinateFormat", Value::Null);
    }
    let projection = match &app.session.map().projection {
        rustgis_engine::map::Projection::Globe => tl!("WGS 84 / Globe").to_string(),
        rustgis_engine::map::Projection::WebMercator => tl!("WGS 84 / Web Mercator").to_string(),
        p => tl!(p.label().as_str()).to_string(),
    };
    let resp = ui.add(egui::Button::new(egui::RichText::new(projection).size(11.0)).small());
    if resp.on_hover_text(tl!("Change the map's coordinate system")).clicked() {
        let _ = app.run("ui.dialog", json!({"name": "coordinateSystem"}));
    }
    ui.spacing_mut().item_spacing.x = gap;
    ui.spacing_mut().button_padding.x = padding;
    sep(ui, t);
    let n = app.session.map().selection_count();
    ui.label(egui::RichText::new(crate::i18n::fmt("Selected Features: {n}", &[("n", &n.to_string())])).size(11.5).color(if n > 0 {
        t.accent_text
    } else {
        t.text_dim
    }));
    if n > 0 {
        let (r, resp) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::click());
        icons::paint(ui.painter(), r, "clear_sel", t.icon, t.accent);
        if resp.on_hover_text(tl!("Clear selection")).clicked() {
            let _ = app.run("select.clear", Value::Null);
        }
    }
    // An export writing its file: its progress and Cancel.
    #[cfg(not(target_arch = "wasm32"))]
    if app.export_job.is_some() {
        sep(ui, t);
        crate::exportjob::status(app, ui, t);
    }
    #[cfg(target_arch = "wasm32")]
    if crate::surfaceui::busy(app) {
        sep(ui, t);
        crate::surfaceui::status(app, ui);
    }
    // A file read for Add Data, or a layer's features for Load All.
    #[cfg(not(target_arch = "wasm32"))]
    if crate::readjob::showing(app) {
        sep(ui, t);
        crate::readjob::status(app, ui, t);
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        source_open_status(app, ui, t);
        overview_status(app, ui, t);
        table_sort_status(app, ui, t);
    }
    // Data cubes' summaries plugin commands left to read off the frame (#3183), with callbacks in
    // the browser (#3883).
    summaries_status(app, ui, t);
    geolibre_run_status(app, ui, t);
    crate::geocodeui::status(app, ui);
}

/// How the strip of work running off the frame is drawn: in the desktop's status bar, or at a
/// finger's size for a shell with its own interface ([`RustGisApp::chrome`]).
#[derive(Clone, Copy)]
pub(crate) struct StripSize {
    /// The size of its words.
    pub(crate) text: f32,
    finger: bool,
}

impl StripSize {
    pub(crate) fn of(app: &RustGisApp) -> StripSize {
        let finger = app.chrome.is_some();
        StripSize { text: if finger { 14.0 } else { 11.5 }, finger }
    }

    /// A job's progress bar, `fraction` of the way.
    pub(crate) fn progress(self, ui: &mut Ui, fraction: f32) {
        let height = if self.finger { 20.0 } else { 12.0 };
        ui.add(egui::ProgressBar::new(fraction).show_percentage().desired_width(120.0).desired_height(height));
    }

    /// A job's Cancel where a finger's strip has it, before the job's words, so it is in sight
    /// however long they are. Says whether it was tapped; nothing in the status bar.
    pub(crate) fn cancel_first(self, ui: &mut Ui, enabled: bool) -> bool {
        let size = vec2(FINGER_CANCEL, FINGER);
        self.finger && ui.add_enabled(enabled, egui::Button::new(egui::RichText::new(tl!("Cancel")).size(16.0)).min_size(size)).clicked()
    }

    /// A job's Cancel where the status bar has it, after the job's words. Says whether it was
    /// clicked; nothing in a finger's strip.
    pub(crate) fn cancel_last(self, ui: &mut Ui, enabled: bool) -> bool {
        !self.finger && ui.add_enabled(enabled, egui::Button::new(tl!("Cancel")).small()).clicked()
    }
}

/// The height of what a finger taps, in points (Android's guidance is 48).
pub(crate) const FINGER: f32 = 48.0;
/// The width of a finger's strip's Cancel.
const FINGER_CANCEL: f32 = 88.0;

/// Shows progress and Cancel while local and database layers reopen off the frame, including
/// hidden maps: one row for them all.
#[cfg(not(target_arch = "wasm32"))]
fn source_open_status(app: &RustGisApp, ui: &mut Ui, t: &Tokens) {
    let sources: Vec<_> = app
        .session
        .project
        .maps
        .iter()
        .flat_map(|m| &m.layers)
        .filter_map(|l| l.source.as_ref())
        .filter_map(|s| s.opening_progress().map(|p| (s, p)))
        .collect();
    if sources.is_empty() {
        return;
    }
    let size = StripSize::of(app);
    let cancellable = sources.iter().any(|(_, (_, _, cancelled))| !cancelled);
    sep(ui, t);
    ui.spinner();
    let mut cancel = size.cancel_first(ui, cancellable);
    // A GDAL layer or DuckDB table converted again as its project opens (#4605, #5113) is opened,
    // not read for dates.
    let label = if sources
        .iter()
        .any(|(source, _)| source.lidar_crs.is_some() || source.is_database() || source.duckdb.is_some() || source.reconverting())
    {
        tl!("Opening layers…")
    } else {
        tl!("Reading dates…")
    };
    ui.label(egui::RichText::new(label).size(size.text).color(t.text_dim));
    let (done, total) =
        sources.iter().fold((0u64, 0u64), |(done, total), (_, (d, n, _))| (done.saturating_add(*d), total.saturating_add(*n)));
    if total > 0 && sources.iter().all(|(_, (_, n, _))| *n > 0) {
        size.progress(ui, (done as f32 / total as f32).min(1.0));
    }
    cancel |= size.cancel_last(ui, cancellable);
    if cancel {
        for (source, _) in sources {
            source.cancel_opening();
        }
    }
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
}

/// The data cubes' summaries plugin commands left to read off the frame (#3183), and those asked
/// for directly in the web app (#3883), each naming its command, with its progress and Cancel: the
/// command runs again (or its layers are added) once its summary has landed, or says it was
/// cancelled. In the browser they are read with callbacks, the bar moving as they come.
fn summaries_status(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    let under_way = app.session.plugin_summaries();
    if under_way.is_empty() {
        return;
    }
    let size = StripSize::of(app);
    let mut cancel = None;
    for summary in &under_way {
        sep(ui, t);
        ui.spinner();
        if size.cancel_first(ui, !summary.cancelled) {
            cancel = Some(summary.id);
        }
        // A summary read with callbacks knows its steps once its cube's files are found: until
        // then only the spinner shows it is running.
        if summary.total > 0 {
            size.progress(ui, summary.done as f32 / summary.total as f32);
        }
        if size.cancel_last(ui, !summary.cancelled) {
            cancel = Some(summary.id);
        }
        // Its words last, cut short where the bar has no room for them, so its progress and
        // Cancel always show: a plugin command's, or one asked for directly in the web app
        // (#3883), by its label.
        let title = crate::pluginstart::title(app, &summary.command);
        let reading = if rustgis_engine::plugins::split_id(&summary.command).is_some() {
            crate::i18n::fmt("Reading for {command}…", &[("command", &title)])
        } else {
            crate::i18n::fmt("{command}…", &[("command", &title)])
        };
        ui.add(egui::Label::new(egui::RichText::new(reading).size(size.text).color(t.text_dim)).truncate());
    }
    if let Some(id) = cancel {
        app.session.cancel_plugin_summary(id);
    }
    // The bar moves while the slices are read, on their thread or as their reads answer.
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
}

/// The GeoLibre run a plugin command or the assistant left to the app in the web app (#3890),
/// naming its tool and who waits for it, with Cancel: the command runs again once the run has
/// landed (the assistant's call goes on), or says it was cancelled. A cancelled run the page
/// started still holds the runner until it ends, so it stays, its Cancel off. The runner gives no
/// count, so only the spinner shows it is running.
fn geolibre_run_status(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    // The assistant's generation, for its run.
    let (running, cancelled, assistant) = match (&app.gp.left_run, &app.gp.assistant_run) {
        (Some((running, _, cancelled)), _) => (running.clone(), *cancelled, None),
        (None, Some((generation, running, _, cancelled))) => (running.clone(), *cancelled, Some(*generation)),
        (None, None) => return,
    };
    let size = StripSize::of(app);
    sep(ui, t);
    ui.spinner();
    let mut cancel = size.cancel_first(ui, !cancelled);
    cancel |= size.cancel_last(ui, !cancelled);
    let title = if assistant.is_some() { tl!("AI Assistant").to_string() } else { crate::pluginstart::title(app, &running.command) };
    let text = if cancelled {
        crate::i18n::fmt("Cancelling {tool}…", &[("tool", &running.name)])
    } else {
        crate::i18n::fmt("Running {tool} for {command}…", &[("tool", &running.name), ("command", &title)])
    };
    ui.add(egui::Label::new(egui::RichText::new(text).size(size.text).color(t.text_dim)).truncate());
    if cancel && !cancelled {
        if let Some(generation) = assistant {
            if let Some((.., cancelled)) = app.gp.assistant_run.as_mut() {
                *cancelled = true;
            }
            crate::assistant::geolibre_landed(app, generation, &running, None, &ui.ctx().clone());
        } else {
            if let Some((.., cancelled)) = app.gp.left_run.as_mut() {
                *cancelled = true;
            }
            app.session.geolibre_run_cancelled(&running);
        }
    }
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
}

/// Whether work is running that the status bar or a shell's busy strip shows with its progress and
/// Cancel: an export, a tool run, a file or a layer being read, a download, a plugin command's
/// summary or GeoLibre run, or the attribute table's rows being sorted.
pub(crate) fn background_busy(app: &RustGisApp) -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    if crate::table::sorting(app) {
        return true;
    }
    command_work_busy(app)
}

/// [`background_busy`] without the attribute table's sort, which no command started.
pub(crate) fn command_work_busy(app: &RustGisApp) -> bool {
    #[cfg(target_arch = "wasm32")]
    if crate::surfaceui::busy(app) {
        return true;
    }

    #[cfg(not(target_arch = "wasm32"))]
    if app.export_job.is_some()
        || app.gp.tool_run.is_some()
        || app.gp.plugin_run.is_some()
        || crate::readjob::showing(app)
        || sources_opening(app)
        || overviews_opening(app).next().is_some()
    {
        return true;
    }
    if !app.session.plugin_summaries().is_empty() || app.gp.left_run.is_some() || app.gp.assistant_run.is_some() {
        return true;
    }
    app.ui.history_jump.is_some() || !app.ui.downloads.is_empty() || reads_under_way(app)
}

/// That work's progress and Cancel, as the status bar draws them, for a shell without one.
pub(crate) fn background_status(app: &mut RustGisApp, ui: &mut Ui) {
    #[cfg(target_arch = "wasm32")]
    crate::surfaceui::status(app, ui);

    let t = Tokens::get(ui.ctx());
    if history_jump_status(app, ui) {
        sep(ui, &t);
    }
    #[cfg(not(target_arch = "wasm32"))]
    if app.export_job.is_some() {
        crate::exportjob::status(app, ui, &t);
    }
    #[cfg(not(target_arch = "wasm32"))]
    tool_run_status(app, ui, &t);
    #[cfg(not(target_arch = "wasm32"))]
    if crate::readjob::showing(app) {
        crate::readjob::status(app, ui, &t);
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        source_open_status(app, ui, &t);
        overview_status(app, ui, &t);
        table_sort_status(app, ui, &t);
    }
    summaries_status(app, ui, &t);
    geolibre_run_status(app, ui, &t);
    if !app.ui.downloads.is_empty() || reads_under_way(app) {
        downloads_status(app, ui, &t);
    }
}

/// A built-in or plugin tool running off the window's thread, with its progress and Cancel, for a
/// shell without the Tools pane (the phone's busy strip).
#[cfg(not(target_arch = "wasm32"))]
fn tool_run_status(app: &RustGisApp, ui: &mut Ui, t: &Tokens) {
    let size = StripSize::of(app);
    if let Some(job) = &app.gp.tool_run {
        if app.export_job.is_some() {
            sep(ui, t);
        }
        let cancellable = !job.control.is_cancelled();
        ui.spinner();
        let mut cancel = size.cancel_first(ui, cancellable);
        let name = rustgis_engine::analysis::tool(job.tool).map(|tool| tool.name).unwrap_or(job.tool);
        // Two labels, not one sentence put together from translated pieces.
        ui.label(egui::RichText::new(tl!("Running…")).size(size.text).color(t.text_dim));
        ui.label(egui::RichText::new(tl!(name)).size(size.text).strong());
        if let Some((done, total)) = job.control.progress() {
            size.progress(ui, done as f32 / total.max(1) as f32);
        }
        cancel |= size.cancel_last(ui, cancellable);
        if cancel {
            job.control.cancel();
        }
    }
    if let Some(job) = &app.gp.plugin_run {
        if app.export_job.is_some() || app.gp.tool_run.is_some() {
            sep(ui, t);
        }
        let cancellable = !job.control.is_cancelled();
        ui.spinner();
        let mut cancel = size.cancel_first(ui, cancellable);
        let name = rustgis_engine::analysis::tool(job.tool).map(|tool| tool.name).unwrap_or(job.tool);
        // Two labels, not one sentence put together from translated pieces.
        ui.label(egui::RichText::new(tl!("Running…")).size(size.text).color(t.text_dim));
        ui.label(egui::RichText::new(tl!(name)).size(size.text).strong());
        cancel |= size.cancel_last(ui, cancellable);
        if cancel {
            job.control.cancel();
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn overviews_opening(app: &RustGisApp) -> impl Iterator<Item = &rustgis_engine::map::raster::RasterLayer> {
    app.session.project.maps.iter().flat_map(|m| &m.layers).filter_map(|l| l.raster.as_ref()).filter(|r| r.overview_progress().is_some())
}

#[cfg(not(target_arch = "wasm32"))]
fn overview_status(app: &RustGisApp, ui: &mut Ui, t: &Tokens) {
    if overviews_opening(app).next().is_none() {
        return;
    }
    let size = StripSize::of(app);
    sep(ui, t);
    ui.spinner();
    let mut cancel = size.cancel_first(ui, true);
    let label = ui.label(egui::RichText::new(tl!("Reading raster overviews…")).size(size.text).color(t.text_dim));
    let (done, total) = overviews_opening(app)
        .filter_map(|raster| raster.overview_progress())
        .fold((0u64, 0u64), |(done, total), (d, n)| (done.saturating_add(d), total.saturating_add(n)));
    if total > 0 {
        label.on_hover_text(crate::i18n::fmt(
            "{done} of {total} pieces read",
            &[("done", &done.to_string()), ("total", &total.to_string())],
        ));
    }
    cancel |= size.cancel_last(ui, true);
    if cancel {
        for overview in overviews_opening(app) {
            overview.cancel_overview();
        }
    }
}

/// The attribute table's rows being sorted off the frame, with Cancel, which leaves them in the
/// order shown. A sort has no count to show.
#[cfg(not(target_arch = "wasm32"))]
fn table_sort_status(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    if !crate::table::sorting(app) {
        return;
    }
    let size = StripSize::of(app);
    sep(ui, t);
    ui.spinner();
    let mut cancel = size.cancel_first(ui, true);
    ui.label(egui::RichText::new(tl!("Sorting the table…")).size(size.text).color(t.text_dim));
    cancel |= size.cancel_last(ui, true);
    if cancel {
        crate::table::cancel_sort(app);
    }
}

/// Whether a restored local layer is still opening ([`source_open_status`] shows its progress).
#[cfg(not(target_arch = "wasm32"))]
fn sources_opening(app: &RustGisApp) -> bool {
    app.session.project.maps.iter().flat_map(|m| &m.layers).filter_map(|l| l.source.as_ref()).any(|s| s.opening_progress().is_some())
}

/// Whether Parquet tables are being read by range, or windows, a service's features or PDF pages
/// off the frame (PDF pages on the desktop only).
fn reads_under_way(app: &RustGisApp) -> bool {
    if !app.ui.table_reads.is_empty() || !app.ui.window_reads.is_empty() || !app.ui.service_pages.is_empty() {
        return true;
    }
    #[cfg(not(target_arch = "wasm32"))]
    return !app.ui.page_reads.is_empty() || !app.ui.page_queue.is_empty();
    #[cfg(target_arch = "wasm32")]
    false
}

/// The downloads under way in the status bar, each with how far it has come and its Cancel
/// (`RustGisApp::cancel_download`): one in the bar itself, several as a menu of them.
fn downloads_status(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    let under_way = app.downloads_under_way();
    let size = StripSize::of(app);
    let mut cancel = None;
    ui.spinner();
    match under_way.as_slice() {
        [] => {}
        [one] => download_row(ui, t, size, one, &mut cancel),
        many => {
            ui.scope(|ui| {
                // A finger opens the menu too; what the strip draws after it keeps its own size.
                if size.finger {
                    ui.spacing_mut().interact_size.y = FINGER;
                }
                ui.menu_button(crate::i18n::fmt("{n} downloads", &[("n", &many.len().to_string())]), |ui| {
                    for d in many {
                        ui.horizontal(|ui| download_row(ui, t, size, d, &mut cancel));
                    }
                });
            });
        }
    }
    // The bar moves while the bytes come in on their threads.
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
    if let Some(id) = cancel {
        app.cancel_download(id);
    }
}

/// One download in the status bar: what it is doing, its address (cut short, whole on hover), its
/// progress and its Cancel. A whole download counts bytes and a vector area read counts candidate
/// rows. The spinner shows work while its total is unknown.
fn download_row(ui: &mut Ui, t: &Tokens, size: StripSize, d: &crate::UnderWay, cancel: &mut Option<u64>) {
    let hint = tl!("Stop this download; nothing is added");
    if size.cancel_first(ui, true) || (!size.finger && ui.small_button(tl!("Cancel")).on_hover_text(hint).clicked()) {
        *cancel = Some(d.id);
    }
    let received = d.progress.as_ref().map_or(0, |p| p.received());
    let fraction = d.progress.as_ref().and_then(|p| p.fraction());
    let doing = match (&d.progress, fraction) {
        (None, _) => match d.rows {
            Some((done, total)) => {
                crate::i18n::fmt("Reading… {done} / {total} rows", &[("done", &done.to_string()), ("total", &total.to_string())])
            }
            None => tl!("Reading…").to_string(),
        },
        (Some(_), None) if received > 0 => {
            crate::i18n::fmt("Downloading… {mb} MB", &[("mb", &format!("{:.1}", received as f64 / 1_048_576.0))])
        }
        (Some(_), _) => tl!("Downloading…").to_string(),
    };
    ui.add(egui::Label::new(egui::RichText::new(doing).size(size.text).color(t.text_dim)).truncate());
    if let Some(f) = fraction.or_else(|| d.rows.map(|(done, total)| done as f32 / total as f32)) {
        size.progress(ui, f);
    }
    let short: String =
        if d.shown.chars().count() > 48 { format!("{}…", d.shown.chars().take(47).collect::<String>()) } else { d.shown.clone() };
    ui.add(egui::Label::new(egui::RichText::new(short).size(size.text)).truncate()).on_hover_text(&d.shown);
}

fn sep(ui: &mut Ui, t: &Tokens) {
    let (r, _) = ui.allocate_exact_size(vec2(1.0, 14.0), Sense::hover());
    ui.painter().rect_filled(r, 0.0, t.border_strong);
}

/// A map scale typed into the status bar, as its denominator: `1:12,345`, `1/12345`, `12345`,
/// `12 345`, `12'345`, `12.345` (dots grouping thousands, as many languages write it), `25k` or
/// `2.5m`, or larger than life as `2:1` (#902). None unless it's a plain number of at least 1: no
/// exponents, and commas or apostrophes only between groups of three digits (`1:2,5m` is a typo,
/// not 25 million).
pub(crate) fn parse_scale(text: &str) -> Option<f64> {
    let t: String = text.to_lowercase().chars().filter(|c| !c.is_whitespace()).collect();
    if let Some(up) = t.strip_suffix(":1").or_else(|| t.strip_suffix("/1")).filter(|u| !u.contains([':', '/'])) {
        // Times life size, as the status bar writes it: a dot is a decimal point (`1.5:1`), commas
        // group thousands (`2,000:1`), and there are no `k`/`m` suffixes.
        let times = if up.contains('.') {
            up.bytes().all(|b| b.is_ascii_digit() || b == b'.').then(|| up.parse::<f64>().ok()).flatten()?
        } else if up.ends_with(['k', 'm']) {
            return None;
        } else {
            parse_scale(up)?
        };
        return (times.is_finite() && times > 0.0).then_some(1.0 / times);
    }
    let chars: Vec<char> = t.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        if matches!(c, ',' | '\'' | '’') {
            let before = i.checked_sub(1).and_then(|j| chars.get(j)).is_some_and(|c| c.is_ascii_digit());
            let group = chars.get(i + 1..i + 4).is_some_and(|g| g.iter().all(|c| c.is_ascii_digit()));
            if !before || !group || chars.get(i + 4).is_some_and(|c| c.is_ascii_digit()) {
                return None;
            }
        }
    }
    let t: String = t.chars().filter(|c| !matches!(c, ',' | '_' | '\'' | '’')).collect();
    let t = t.strip_prefix("1:").or_else(|| t.strip_prefix("1/")).unwrap_or(&t);
    let (num, unit) = match (t.strip_suffix('k'), t.strip_suffix('m')) {
        (Some(n), _) => (n, 1e3),
        (_, Some(n)) => (n, 1e6),
        _ => (t, 1.0),
    };
    let mut groups = num.split('.');
    let grouped = unit == 1.0
        && groups.next().is_some_and(|g| (1..=3).contains(&g.len()))
        && num.contains('.')
        && groups.all(|g| g.len() == 3 && g.bytes().all(|b| b.is_ascii_digit()));
    let num = if grouped { num.replace('.', "") } else { num.to_string() };
    if !num.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return None;
    }
    let v = num.parse::<f64>().ok()? * unit;
    (v.is_finite() && v >= 1.0).then_some(v)
}

/// Global keyboard shortcuts.
pub fn shortcuts(app: &mut RustGisApp, ctx: &egui::Context) {
    // A menu's search box took an Escape (#5255): the held key's repeats go no further.
    if crate::widgets::take_menu_search_escape(ctx) {
        crate::inuse::drop_repeats(app, Key::Escape);
    }
    if behind_a_dialog(app, ctx) {
        return;
    }
    // Before any key is read: what is typed for a table cell about to show is that cell's.
    crate::table::hold_typing(app, ctx, false);
    let typing = typing(app, ctx);
    // A text field focused, not any widget (a button reached with Tab): it has an undo of its own.
    let text_field = ctx.text_edit_focused();
    // Close a menu before the map can read the same Escape as cancelling a sketch or drag. A
    // field, completion menu or CRS list in the popup keeps its existing Escape behaviour, and a
    // menu's filtered list clears its filter first (#5255).
    let popup_open = egui::Popup::is_any_open(ctx);
    if popup_open
        && !typing
        && !text_field
        && !crate::widgets::menu_search_holds_text(ctx)
        && ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape))
    {
        egui::Popup::close_all(ctx);
        crate::inuse::drop_repeats(app, Key::Escape);
    }
    // The Project page covers the map: Escape leaves it, as its Back arrow does, and goes no further.
    // Not from behind a dialog, which need not be modal, nor on the repeats of a key held since before.
    let pressed = |i: &egui::InputState| {
        i.events.iter().any(|e| matches!(e, egui::Event::Key { key: Key::Escape, pressed: true, repeat: false, .. }))
    };
    if app.ui.backstage
        && app.dialogs.open.is_none()
        && !popup_open
        && !typing
        && !text_field
        && ctx.input_mut(|i| pressed(i) && i.consume_key(Modifiers::NONE, Key::Escape))
    {
        app.ui.backstage = false;
        crate::inuse::drop_repeats(app, Key::Escape);
        return;
    }
    let escape_free = || {
        app.map.sketch_len() == 0
            && !app.session.map().view.first_person
            && !crate::boxedit::drawing(app)
            && !crate::circleedit::drawing(app)
            // A frame being drawn on a layout in this window.
            && !((app.layout.tool.is_some() || app.layout.drawing_text() || app.layout.navigate) && !crate::layoutview::detached(app))
    };
    // The layer chooser handles plain Escape beside its Cancel button, after shortcuts.
    // Leave it there only when no field, dialog or drawing owns the key.
    let chooser_escape = !app.ui.choosing.is_empty()
        && app.dialogs.open.is_none()
        && !typing
        && !text_field
        && crate::widgets::escaped_this_pass(ctx).is_none()
        && !crate::inuse::clicking(app)
        && escape_free();
    // Escape cancels a dialog, from its own box or button, or with nothing focused (#5376). It isn't
    // modal: once another pane takes the focus, Escape is that pane's. What is being drawn keeps the
    // one that ends it, a drag the one that cancels it, an open list or a composition its own.
    if let Some(which) = app.dialogs.open.filter(|which| crate::dialogs::escape_cancels(which))
        && !popup_open
        && !crate::completion::menu_is_open(ctx)
        && !crate::crspicker::list_is_open(ctx)
        && !crate::inuse::clicking(app)
        && match crate::widgets::escaped_this_pass(ctx).or_else(|| ctx.memory(|m| m.focused())) {
            // An expression box's suggestion list or signature takes it first.
            Some(id) => {
                !crate::exprcomplete::owns_escape(ctx, id)
                    && ctx.read_response(id).is_some_and(|r| r.layer_id.id == crate::dialogs::window_layer(which).id)
            }
            None => escape_free(),
        }
        && ctx.input_mut(|i| {
            !i.events.iter().any(|e| matches!(e, egui::Event::Ime(_))) && pressed(i) && i.consume_key(Modifiers::NONE, Key::Escape)
        })
    {
        // Closed by the dialog itself, which drops what it was reading ([`crate::dialogs::show`]).
        app.dialogs.cancel = Some(which);
        ctx.request_repaint();
        crate::inuse::drop_repeats(app, Key::Escape);
        return;
    }
    if app.ui.history_jump.is_some()
        && app.dialogs.open.is_none()
        && !crate::crspicker::list_is_open(ctx)
        && ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape))
    {
        app.ui.history_jump = None;
    }
    crate::modeldesigner::shortcuts(app, ctx);
    // The pane the user last pressed or scrolled in: a held key's repeats stop when it isn't the
    // pane they are held from ([`repeat_stops`]), and the clipboard keys fall back to it.
    let pane = crate::inuse::pane(app);
    // What to run now, each with the pane that was in use as its key went down, and what to run
    // once the panes are drawn ([`late_keys`]).
    let mut run: Vec<(String, Value, Pane)> = Vec::new();
    let mut late: Vec<Late> = Vec::new();
    // A sketch on the map in view, not a layout, Model Designer or first-person movement, with no
    // text taking the keys: each key's, by the pane it went down in.
    let in_text = typing || text_field;
    let keymap = &app.ui.keymap;
    ctx.input_mut(|i| {
        // Each key goes by the pane it belongs to ([`crate::inuse::take_keys`]): the pane it went
        // down in, or, held, is held from.
        let take = |events: &mut Vec<egui::Event>, wants: &dyn Fn(&KeyPress) -> bool| crate::inuse::take_keys(app, None, events, wants);
        // While a line or polygon is being drawn, Backspace and Undo take its last vertex off, in
        // the order they came: Undo undoes the project once no vertex is left ([`run_keys`]). A
        // key that went down in a layout's window is the layout's, and Backspace in the layer list
        // removes the layers picked there (below).
        if app.map.sketching() {
            let order = keymap.match_order();
            let undo = |k: &KeyPress| {
                order
                    .iter()
                    .find(|b| b.chord.key == k.key && k.modifiers.matches_logically(b.chord.modifiers()))
                    .is_some_and(|b| plain_undo(b))
            };
            let back = |k: &KeyPress| k.pane != Pane::Layers && k.key == Key::Backspace && k.modifiers.is_none();
            for k in take(&mut i.events, &|k| sketch_takes_keys(app, k.pane, in_text) && (back(k) || undo(k))) {
                run.push((if back(&k) { SKETCH_BACK } else { SKETCH_UNDO }.into(), Value::Null, k.pane));
            }
        }
        for b in keymap.match_order() {
            // While a text field has focus, it keeps the keys it acts on: those without Ctrl (⌘),
            // which type text, and undo and redo, whatever they're bound to (#685), as Model Designer
            // leaves them.
            if text_takes(Some(b.chord), typing, text_field) {
                continue;
            }
            let wants = |k: &KeyPress| {
                k.key == b.chord.key
                    && k.modifiers.matches_logically(b.chord.modifiers())
                    && !(popup_open && b.chord.key == Key::Escape && !b.chord.command)
                    && !(chooser_escape && k.key == Key::Escape && k.modifiers.is_none())
                    // First-person movement pauses the unmodified shortcuts, except Escape, Home and
                    // Delete, for the keys that went down on the map: elsewhere (a layout in view
                    // included) they keep their meaning.
                    && !(app.session.map().view.first_person
                        && k.pane == Pane::View
                        && !crate::layoutview::on_layout(app, k.pane)
                        && !b.chord.command
                        && !b.chord.alt
                        && !b.chord.shift
                        && !matches!(b.chord.key, Key::Escape | Key::Home | Key::Delete))
                    // Select All is the text's while a text field has the focus, and is left alone
                    // where there are no features to select: in a layout, in Model Designer and in
                    // a standalone table's view.
                    && !(b.command == "select.all" && select_all_left_alone(app, k.pane, in_text))
                    // Duplicating needs a selected layout element where the key went down, and
                    // not a text field being typed in; otherwise the key is left alone.
                    && !(b.command == "layout.duplicateElement" && (!element_in(app, k.pane) || typing))
                    // With a layout element selected there, the arrows nudge it (below), whatever
                    // else they run; the nudge never takes Ctrl (⌘), so a shortcut with it still
                    // runs.
                    && !(!b.chord.command && ARROWS.contains(&k.key) && nudges_in(app, k.pane))
            };
            let pressed = take(&mut i.events, &wants);
            // A held key's repeats run once a frame, and not at all on a frame it was pressed.
            let mut repeated = pressed.iter().any(|k| !k.repeat);
            for k in pressed {
                let (id, params) = (b.command.clone(), b.params.clone());
                if k.repeat {
                    if std::mem::replace(&mut repeated, true) || (follows_click(&id) && repeat_stops(app, k.pane, pane)) {
                        continue;
                    }
                    run.push((id, params, k.pane));
                } else if k.after_click && follows_click(&id) {
                    // A key that acts on what a click picks waits for the click to be taken.
                    late.push(Late { id, params, pane: k.pane, chord: Some(b.chord) });
                } else {
                    run.push((id, params, k.pane));
                }
            }
        }
        if !typing {
            // A Mac keyboard's delete key is Backspace: it deletes a layout element too, and
            // removes the layers picked in the layer list. In the layer list only the key alone,
            // pressed, counts; for a layout's element, Shift or Alt may be held besides, and a
            // repeat counts too.
            let wants = |k: &KeyPress| {
                k.key == Key::Backspace
                    && k.modifiers.matches_logically(Modifiers::NONE)
                    && if k.pane == Pane::Layers { !k.repeat && k.modifiers.is_none() } else { element_in(app, k.pane) }
            };
            let pressed = take(&mut i.events, &wants);
            let mut repeated = pressed.iter().any(|k| !k.repeat);
            for k in pressed {
                let (id, params) = ("edit.delete".to_string(), Value::Null);
                if k.repeat {
                    if !std::mem::replace(&mut repeated, true) && !repeat_stops(app, k.pane, pane) {
                        run.push((id, params, k.pane));
                    }
                } else if k.after_click {
                    late.push(Late { id, params, pane: k.pane, chord: None });
                } else {
                    run.push((id, params, k.pane));
                }
            }
            // Arrow keys nudge the selected layout element where they went down, further with
            // Shift; held, it keeps going.
            nudge_keys(i, |events, wants| take(events, wants), |pane| nudges_in(app, pane), &mut run);
            // Clipboard keys arrive as events, not key presses. In the layer list they act on the
            // layers a click picks, so one that came while a click was under way waits for the
            // click to be taken, as Delete does.
            let (mut nth, mut waits) = (0, false);
            for e in &i.events {
                let (id, params) = match e {
                    egui::Event::Copy => ("ui.copy", Value::Null),
                    egui::Event::Cut => ("ui.cut", Value::Null),
                    egui::Event::Paste(text) => ("edit.paste", json!({"text": text})),
                    _ => continue,
                };
                let (key_pane, after_click) = crate::inuse::clipboard(app, nth).unwrap_or((pane, false));
                nth += 1;
                // Once one waits, those after it wait too, so they run in the order they came.
                waits |= key_pane == Pane::Layers && after_click;
                if waits {
                    late.push(Late { id: id.into(), params, pane: key_pane, chord: None });
                } else {
                    run.push((id.into(), params, key_pane));
                }
            }
        }
    });
    // After the shortcuts, so a key the user bound to a command still runs it.
    if !typing {
        crate::table::take_keys(app, ctx);
    }
    let dialogs = dialogs_up(app);
    crate::inuse::keep_late(app, late, dialogs);
    run_keys(app, ctx, &run);
}

/// The arrow keys.
const ARROWS: [Key; 4] = [Key::ArrowLeft, Key::ArrowRight, Key::ArrowUp, Key::ArrowDown];

/// The arrow keys that nudge the selected layout element, each where `take` says it belongs if
/// `nudges` says the element is there, further with Shift; held, it keeps going.
fn nudge_keys(
    i: &mut egui::InputState,
    take: impl FnOnce(&mut Vec<egui::Event>, &dyn Fn(&KeyPress) -> bool) -> Vec<KeyPress>,
    nudges: impl Fn(Pane) -> bool,
    run: &mut Vec<(String, Value, Pane)>,
) {
    use crate::layoutview::{NUDGE_FAST_MM, NUDGE_MM};
    // Shift first: a plain arrow's pattern takes Shift-arrows too.
    let step = |k: &KeyPress| {
        if k.modifiers.matches_logically(Modifiers::SHIFT) {
            Some(NUDGE_FAST_MM)
        } else {
            k.modifiers.matches_logically(Modifiers::NONE).then_some(NUDGE_MM)
        }
    };
    let pressed = take(&mut i.events, &|k| ARROWS.contains(&k.key) && step(k).is_some() && nudges(k.pane));
    // A held arrow's repeats nudge once a frame, and not at all on a frame it was pressed, as a
    // shortcut's repeats run.
    let mut repeated: Vec<Key> = pressed.iter().filter(|k| !k.repeat).map(|k| k.key).collect();
    for k in pressed {
        if k.repeat {
            if repeated.contains(&k.key) {
                continue;
            }
            repeated.push(k.key);
        }
        let Some(step) = step(&k) else { continue };
        let (dx, dy) = match k.key {
            Key::ArrowLeft => (-1.0, 0.0),
            Key::ArrowRight => (1.0, 0.0),
            Key::ArrowUp => (0.0, -1.0),
            _ => (0.0, 1.0),
        };
        run.push(("ui.layoutNudge".into(), json!({"dx": dx * step, "dy": dy * step}), k.pane));
    }
}

/// Whether the arrows pressed in `pane` nudge the layout's selected element: it is there, and the
/// attribute table wasn't in use there (they are its cells').
fn nudges_in(app: &RustGisApp, pane: Pane) -> bool {
    element_in(app, pane) && pane != Pane::Table
}

/// An element selected in the open layout, with `pane`'s keys acting on it: the layout is in the
/// view, or `pane` is its window's.
fn element_in(app: &RustGisApp, pane: Pane) -> bool {
    crate::layoutview::on_layout(app, pane) && !app.layout.drawing_text() && app.layout.selected.is_some()
}

/// Whether Undo takes off the last vertex of what is being drawn: a sketch on the map in view,
/// not a layout (the keys of `pane` acting on it), Model Designer or first-person movement, with
/// no text taking the keys.
fn sketch_takes_keys(app: &RustGisApp, pane: Pane, in_text: bool) -> bool {
    app.map.sketching() && !crate::layoutview::on_layout(app, pane) && !app.mb.shown() && !app.session.map().view.first_person && !in_text
}

/// Whether `b` is Undo's one step.
fn plain_undo(b: &crate::keymap::Binding) -> bool {
    b.command == "edit.undo" && (b.params.is_null() || b.params.as_object().is_some_and(serde_json::Map::is_empty))
}

/// The shortcuts of a window that holds only a part of the app (the Script editor's, the attribute
/// table's): those with Ctrl (⌘), as [`shortcuts`] takes them, acting as in `pane`, the part's,
/// not the one last used in the main window. A key without it, and the clipboard's, are the
/// window's own, never the map's or the layers': in the table's, Delete deletes its selected rows,
/// as it does in the table under the map, and in the layout's, Delete and Backspace delete the
/// element selected, the arrows nudge it and Rename (F2) renames the layout, unless a cell, a box
/// or a menu has the key.
pub(crate) fn window_shortcuts(app: &mut RustGisApp, ctx: &egui::Context, pane: Pane) {
    if behind_a_dialog(app, ctx) {
        return;
    }
    if pane == Pane::Table {
        crate::table::hold_typing(app, ctx, true);
    }
    let (typing, text_field) = (typing(app, ctx), ctx.text_edit_focused());
    // No cell, box or menu has the keys: the window's own keys act on what it shows.
    let bare = !typing && !text_field && !egui::Popup::is_any_open(ctx) && ctx.memory(|m| m.focused()).is_none();
    let delete_here = matches!(pane, Pane::Table | Pane::Layout) && bare;
    // In the layout's, Rename (F2) renames the layout.
    let rename_here = pane == Pane::Layout && bare;
    let element = element_in(app, pane);
    let sketching = sketch_takes_keys(app, pane, typing || text_field);
    let mut run: Vec<(String, Value, Pane)> = Vec::new();
    let keymap = &app.ui.keymap;
    ctx.input_mut(|i| {
        for b in keymap.match_order() {
            if (!b.chord.command && !(delete_here && b.command == "edit.delete") && !(rename_here && b.command == "layer.rename"))
                || crate::keymap::is_clipboard(b.chord)
                || text_takes(Some(b.chord), typing, text_field)
                || (b.command == "select.all" && select_all_left_alone(app, pane, typing || text_field))
                || (b.command == "layout.duplicateElement" && (!element || typing))
            {
                continue;
            }
            // One command for each press, as in the main window; a held key's repeats run once a
            // frame, and not at all on a frame it was pressed.
            let wants = |k: &KeyPress| k.key == b.chord.key && k.modifiers.matches_logically(b.chord.modifiers());
            let pressed = crate::inuse::take_keys(app, Some(pane), &mut i.events, wants);
            let id = if sketching && plain_undo(b) { SKETCH_UNDO } else { b.command.as_str() };
            for _ in 0..once_a_frame(&pressed) {
                run.push((id.to_string(), b.params.clone(), pane));
            }
        }
        // In the layout's window, the element selected is deleted with Backspace too (a Mac's
        // delete key) and nudged with the arrows, as in the main window.
        if pane == Pane::Layout && element && bare {
            if i.consume_key(Modifiers::NONE, Key::Backspace) {
                run.push(("edit.delete".into(), Value::Null, pane));
            }
            nudge_keys(i, |events, wants| crate::inuse::take_keys(app, Some(pane), events, wants), |_| true, &mut run);
        }
    });
    run_keys(app, ctx, &run);
}

/// Whether the keys are a dialog's (Save changes?, Restore unsaved changes?, Command Search…):
/// Escape answers it rather than switching tools, and Ctrl+N can't start what it asks about.
pub(crate) fn behind_a_dialog(app: &RustGisApp, ctx: &egui::Context) -> bool {
    app.ui.command_search.is_some()
        || crate::saveprompt::waiting(app)
        || ctx.memory(|m| m.top_modal_layer()).is_some()
        || app.ui.shortcut_editor.capturing()
}

/// The dialogs and questions that are up, whether the File menu's backstage covers the window, and
/// the project, as one number: it differs once a click (or a key of the same frame) has opened or
/// answered one, or another project has taken this one's place. (egui says a modal dialog is up
/// only from the frame after it first shows.)
fn dialogs_up(app: &RustGisApp) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    let asked = (app.map.deleting.is_some(), app.mb.asking(), crate::saveprompt::waiting(app), app.workflow.georef_asking());
    (app.dialogs.open, asked, app.ui.command_search.is_some(), app.ui.backstage, app.session.opened).hash(&mut hasher);
    hasher.finish()
}

/// How many times a binding runs for the presses of its key taken in a frame of a window that
/// holds only a part of the app: once for each press, or once for its repeats if it wasn't
/// pressed on the frame, as [`shortcuts`] runs them.
fn once_a_frame(pressed: &[KeyPress]) -> usize {
    match pressed.iter().filter(|k| !k.repeat).count() {
        0 => usize::from(!pressed.is_empty()),
        presses => presses,
    }
}

/// Whether a held key's repeat of a command that acts on what a click picks ([`follows_click`])
/// does nothing, held from `held` with `pane` in use. In the layer list, each removal makes the
/// next layer the active one, so a held Delete would take the list from there down. A key held
/// since another pane was in use stays that pane's (Delete held in the layer list, then the wheel
/// turned over the map, must not reach the map's features). And while a click is under way, the
/// key's first press didn't act either.
fn repeat_stops(app: &RustGisApp, held: Pane, pane: Pane) -> bool {
    pane == Pane::Layers || crate::inuse::clicking(app) || held != pane
}

/// Whether text is being typed. The search box (or a table cell, or the Script pane's find bar)
/// had the focus until egui took it away on Escape: that Escape clears the box (leaves the cell as
/// it was, closes the bar), not the tool. An open list (a clause's Functions) keeps the same keys
/// as a box, those without Ctrl (⌘): Escape closes it.
fn typing(app: &RustGisApp, ctx: &egui::Context) -> bool {
    let pass = ctx.cumulative_pass_nr();
    ctx.egui_wants_keyboard_input()
        // Escape releases the vertex coordinate field before shortcuts run.
        // Leave it for that field rather than switching to the Explore tool.
        || (app.layout.drawing_text() && crate::widgets::escaped_this_pass(ctx).is_some())
        || crate::completion::menu_is_open(ctx)
        || crate::crspicker::list_is_open(ctx)
        || crate::searchbox::had_focus(&app.ui.search, pass)
        // Not the pass count of the table's own window, once it holds the cells.
        || ((!app.table.window.out || ctx.embed_viewports() || ctx.viewport_id() != egui::ViewportId::ROOT)
            && crate::table::had_focus(&app.table, pass))
        // Not the pass count of the script's own window, once it holds the find bar.
        || ((!app.workflow.script_window.out || ctx.embed_viewports() || ctx.viewport_id() != egui::ViewportId::ROOT)
            && app.workflow.script_find.had_focus(pass))
}

/// Whether a text field keeps a key for itself (`chord`: the shortcut, or `None` for a key that
/// is none): while one has the focus it keeps the keys it acts on, those without Ctrl (⌘), which
/// type text, and undo and redo, whatever they're bound to (#685), as Model Designer leaves them.
fn text_takes(chord: Option<crate::keymap::Chord>, typing: bool, text_field: bool) -> bool {
    match chord {
        Some(chord) => (typing && !chord.command) || (text_field && chord.is_text_undo()),
        None => typing,
    }
}

/// Whether Select All's key is left alone, with `pane` in use: while text is typed or a text field
/// has the focus (`in_text`: the key selects its text), and where there are no features to select
/// (a layout, Model Designer, an attribute table showing neither a layer nor a standalone table).
/// A standalone table's rows are selected with it while its table is the pane in use, a layout
/// open or not.
fn select_all_left_alone(app: &RustGisApp, pane: Pane, in_text: bool) -> bool {
    let standalone_in_use = pane == Pane::Table && app.session.table_layer.is_none() && app.session.table_standalone.is_some();
    in_text
        || (crate::layoutview::on_layout(app, pane) && !standalone_in_use)
        || app.mb.shown()
        || (pane == Pane::Table && app.session.table_layer.is_none() && app.session.table_standalone.is_none())
}

/// Whether command `id` acts on what a click picks (the layer, the tab, the features). A frame
/// reads its keys before it draws the panes, where a click is taken, so on a slow frame a layer
/// clicked and Delete pressed would remove the layer picked before: the key of such a command,
/// pressed while a click is under way, runs in [`late_keys`].
fn follows_click(id: &str) -> bool {
    matches!(id, "edit.delete" | "layer.rename" | "select.all")
}

/// Runs the keys [`shortcuts`] left for the end of the frame, now that the panes have taken its
/// click and the dialogs it opened are up. A key pressed while a button is still down came
/// before anyone could know what the click picks: it is dropped, as is one that a text field
/// takes when the click put the cursor in one, and one whose click opened or answered a dialog
/// (Delete Layout?), which the key was not for.
pub fn late_keys(app: &mut RustGisApp, ctx: &egui::Context) {
    let (late, dialogs) = crate::inuse::take_late(app);
    if late.is_empty() || crate::inuse::down(app) || behind_a_dialog(app, ctx) || dialogs != dialogs_up(app) {
        return;
    }
    let (typing, text_field) = (typing(app, ctx), ctx.text_edit_focused());
    // Select All is judged again, now that the click may have put the cursor in a text field or
    // brought a layout into view.
    let dropped = |key: &Late| {
        text_takes(key.chord, typing, text_field) || (key.id == "select.all" && select_all_left_alone(app, key.pane, typing || text_field))
    };
    let run: Vec<(String, Value, Pane)> = late.into_iter().filter(|key| !dropped(key)).map(|key| (key.id, key.params, key.pane)).collect();
    // The panes and dialogs were drawn before these keys run: another frame shows what they did.
    if !run.is_empty() {
        ctx.request_repaint();
    }
    run_keys(app, ctx, &run);
}

/// What [`run_keys`] runs for Backspace while a line or polygon is being drawn: it takes the last
/// vertex off. Not a command id.
const SKETCH_BACK: &str = "sketch vertex back";

/// What [`run_keys`] runs for Undo while a line or polygon is being drawn: it takes the last
/// vertex off, or undoes the project's last change once none is left. Not a command id.
const SKETCH_UNDO: &str = "sketch vertex undo";

/// Runs the commands of the keys pressed, each with the pane that was in use as its key went
/// down: what a key does depends on the tool, the view and the pane.
fn run_keys(app: &mut RustGisApp, ctx: &egui::Context, run: &[(String, Value, Pane)]) {
    for (id, p, pane) in run {
        let (id, p, pane) = (id.as_str(), p.clone(), *pane);
        // Undo taken while drawing: the last vertex, else the project's last change, as ever.
        let id = match id {
            SKETCH_UNDO if app.map.remove_last_sketch_vertex() => continue,
            SKETCH_UNDO => "edit.undo",
            id => id,
        };
        if id == "tool.set" {
            let explore = p.get("tool").and_then(Value::as_str) == Some("explore");
            // In the layout's window, Esc (the explore tool) stops the layout's tool alone, as the
            // system window's own Esc does: the map's tool and sketch stay. Another tool set there
            // is set as anywhere else.
            if pane == Pane::Layout && explore {
                app.layout.cancel_tool();
                continue;
            }
            app.map.cancel_sketch();
            // A layout in a window of its own keeps its drawing tool when the key is the main
            // window's.
            if !crate::layoutview::detached(app) {
                app.layout.cancel_tool();
            }
        }
        // An arrow key nudged the selected layout element (unless it's locked): a held key, or
        // taps close together, are one step to undo.
        if id == "ui.layoutNudge" {
            let (dx, dy) = (p["dx"].as_f64().unwrap_or(0.0), p["dy"].as_f64().unwrap_or(0.0));
            if let (Some(li), Some(el)) = (app.session.active_layout, app.layout.selected)
                && let Some(layout) = app.session.project.layouts.get(li)
                && let Some(element) = layout.element(el).filter(|e| !e.locked)
            {
                // An anchored element's anchor moves by the same distance on the page, not its box.
                let instance = layout.instance_id();
                let nudge = crate::layoutview::nudged(layout, &app.session.project.maps, element, (dx, dy));
                if nudge.is_none() {
                    crate::layoutview::say_no_place(&mut app.session);
                }
                if let Some(mut p) = nudge {
                    p["layout"] = json!(li);
                    p["element"] = json!(el);
                    let key = app.layout.nudge_key(instance, el, ctx.input(|i| i.time));
                    app.session.merge_undo(key);
                    let _ = app.run("layout.update", p);
                }
            }
            continue;
        }
        // Ctrl+D (Cmd+D on a Mac) duplicates the selected layout element and selects the copy.
        if id == "layout.duplicateElement" {
            if let (Some(li), Some(el)) = (app.session.active_layout, app.layout.selected)
                && let Ok(v) = app.run(id, json!({"layout": li, "element": el}))
            {
                app.layout.selected = v["element"].as_u64().and_then(|v| u32::try_from(v).ok());
            }
            continue;
        }
        // Esc cancels a held box gesture before leaving the drawing tool on another press.
        if id == "tool.set"
            && p.get("tool").and_then(serde_json::Value::as_str) == Some("explore")
            && app.session.tool == rustgis_engine::Tool::RotatedBox
            && crate::boxedit::drawing(app)
        {
            crate::boxedit::cancel(app);
            continue;
        }
        if id == "tool.set"
            && p.get("tool").and_then(serde_json::Value::as_str) == Some("explore")
            && app.session.tool == rustgis_engine::Tool::Circle
            && crate::circleedit::drawing(app)
        {
            crate::circleedit::cancel(app);
            continue;
        }
        // While a line or polygon is being drawn on the map, Backspace takes its last vertex off.
        if id == SKETCH_BACK {
            app.map.remove_last_sketch_vertex();
            continue;
        }
        // A Delete bound with its own target (a standalone table's "table" and "rows") deletes
        // that wherever it is pressed: the contextual deletes below are the plain key's.
        let targeted_delete = id == "edit.delete" && ["table", "rows"].iter().any(|k| p.get(*k).is_some_and(|v| !v.is_null()));
        // In the layer list, Delete removes the layers picked there, never the features selected
        // on the map, a layout's element or a vertex (#2945).
        if id == "edit.delete" && !targeted_delete && pane == Pane::Layers {
            remove_picked_layers(app);
            continue;
        }
        // There, Copy, Cut and Paste are for the layers picked too, as the layer menu's Copy
        // Layer and Paste Layer are (#2944).
        if pane == Pane::Layers && layer_clipboard_key(app, id, &p) {
            continue;
        }
        // In the attribute table, Select All is for the layer it shows, which needn't be the
        // active one, and takes only the rows a filter leaves.
        if id == "select.all"
            && p.get("layer").is_none()
            && pane == Pane::Table
            && let Some(layer) = app.session.table_layer
        {
            let _ = match crate::table::rows_left_shown(app) {
                Some(rows) => app.run("select.rows", json!({"layer": layer, "rows": rows, "mode": "new"})),
                None => app.run("select.all", json!({"layer": layer})),
            };
            continue;
        }
        // In a standalone table's view, Select All selects its rows and Delete deletes them, never
        // the features selected on the map. Its selection is the view's own.
        if pane == Pane::Table && id == "select.all" && p.get("layer").is_none() && crate::table::select_all_shown_table(app) {
            continue;
        }
        if pane == Pane::Table
            && id == "edit.delete"
            && !targeted_delete
            && let Some((table, rows)) = crate::table::shown_table_selection(app)
        {
            let params = json!({"table": table});
            let why = if rows.is_empty() {
                Some("nothing is selected")
            } else {
                crate::table::rows_moving(app, table).or_else(|| app.session.why_blocked("edit.delete", &params))
            };
            match why {
                Some(why) => cannot_run(app, tl_raw!("Delete"), tl_raw!(why)),
                None => {
                    crate::table::delete_picked_rows(app, table);
                }
            }
            continue;
        }
        // On the tabs, and in a layout, Rename (F2) is for the map or layout in view, as a
        // double-click on its tab is; elsewhere it renames the active layer (below).
        if id == "layer.rename"
            && p.get("name").is_none()
            && p.get("layer").is_none()
            && let Some(dialog) = renames_view(app, pane)
        {
            let _ = app.run("ui.dialog", json!({"name": dialog}));
            continue;
        }
        // In a layer's table, Delete is the toolbar's Delete selected rows: never a layout's
        // element, the vertex being edited or a feature selected in another layer.
        if pane == Pane::Table
            && id == "edit.delete"
            && !targeted_delete
            && let Some(layer) = app.session.table_layer
        {
            match crate::table::layer_delete_refusal(app, layer) {
                Some(why) => cannot_run(app, tl_raw!("Delete"), tl_raw!(why)),
                None => crate::table::delete_layer_rows(app, layer),
            }
            continue;
        }
        // With Edit Vertices, Delete removes the chosen vertex rather than the feature.
        if id == "edit.delete"
            && !targeted_delete
            && !crate::layoutview::on_layout(app, pane)
            && app.session.tool == rustgis_engine::Tool::EditVertices
            && crate::vertexedit::delete_chosen(app)
        {
            continue;
        }
        // In a layout, Delete removes the selected element (and never the map's hidden features).
        if id == "edit.delete"
            && !targeted_delete
            && crate::layoutview::on_layout(app, pane)
            && let Some(li) = app.session.active_layout
        {
            // A locked element (or a frame with a locked surround) stays, and says why (#536).
            let kept = app
                .layout
                .selected
                .is_some_and(|el| app.session.project.layouts.get(li).is_some_and(|l| l.locked_in_removal(el).is_some()));
            if kept {
                cannot_run(app, tl_raw!("Delete Element"), crate::layoutview::locked_delete());
            } else if let Some(el) = app.layout.selected.take() {
                let _ = app.run("layout.removeElement", json!({"layout": li, "element": el}));
            } else {
                cannot_run(app, tl_raw!("Delete Element"), tl_raw!("no element is selected"));
            }
            continue;
        }
        // Copy and Cut with nothing selected do nothing. Delete says so (below).
        if matches!(id, "ui.copy" | "ui.cut") && app.session.map().selection_count() == 0 {
            continue;
        }
        // Pasting text that isn't features (a stray copy from elsewhere) does nothing.
        if id == "edit.paste" && !pastes_features(&p) {
            continue;
        }
        // Exhausted undo/redo shortcuts are inert, like their disabled toolbar buttons.
        // Do not dispatch them: a failed command is retained by Diagnostics.
        if (id == "edit.undo" && !app.can_undo()) || (id == "edit.redo" && !app.session.can_redo()) {
            continue;
        }
        // A command that can't run now says why, as its greyed ribbon button does (#456).
        // Running out of undo or redo needs no word.
        // A targeted Delete is judged with the rows it names, not by the map's selection.
        let why = if targeted_delete { crate::table::targeted_delete_refusal(app, &p) } else { why_disabled(app, id) };
        if !matches!(id, "edit.undo" | "edit.redo")
            && let Some(why) = why
        {
            let label = app.session.registry.get(id).map_or(id, |s| s.label);
            cannot_run(app, tl_raw!(label), tl_raw!(why));
            continue;
        }
        // Rename with no name given (F2) opens the Rename dialog for the active layer, as Command
        // Search does: the name is typed there. One naming another layer runs the command, which
        // says the name is missing, rather than renaming the active layer instead.
        if id == "layer.rename" && p.get("name").is_none() && p.get("layer").is_none() {
            let _ = app.run("ui.dialog", json!({"name": "renameLayer"}));
            continue;
        }
        let _ = app.run_by_user(id, p);
    }
}

/// Says why a key's command (`label`, translated, as `reason` is) can't run now. Once while the
/// notice shows: a held key repeats, and each repeat comes here.
fn cannot_run(app: &mut RustGisApp, label: &str, reason: &str) {
    let text = crate::i18n::fmt("{command}: {reason}", &[("command", label), ("reason", reason)]);
    if !app.map.toasts.iter().any(|t| t.text == text) {
        app.session.notify(text, true);
    }
}

/// Delete in the layer list: removes what is picked there, as its menu's Remove does (one Undo
/// step, no question asked). That is the tile layer picked, else the layers picked together;
/// with neither, it says so.
fn remove_picked_layers(app: &mut RustGisApp) {
    if let Some(i) = app.session.selected_tile() {
        let _ = app.run("map.removeTiles", json!({"index": i}));
    } else if let Some(why) = why_disabled(app, "layer.remove") {
        cannot_run(app, tl_raw!("Remove"), tl_raw!(why));
    } else {
        let _ = app.run("layer.remove", Value::Null);
    }
}

/// Copy, Cut and Paste in the layer list (`id`: `ui.copy`, `ui.cut`, `edit.paste` with the
/// clipboard's text in `p`); false for one that isn't the list's to take.
///
/// Copy copies the layers picked, as the menu's Copy Layer does, and puts their names on the
/// clipboard as text. Paste adds the copied layers above the active one while the clipboard still
/// holds those names: anything copied since (features, text in another program) is the newer
/// copy, and goes the way a paste goes anywhere else. Cut does nothing and says so: a held key
/// repeats it, and each removal makes the next layer the active one, so it would take the list
/// from there down. It must not cut the map's selected features either.
fn layer_clipboard_key(app: &mut RustGisApp, id: &str, p: &Value) -> bool {
    match id {
        "ui.copy" => {
            let picked = app.session.selected_layers();
            if let Some(why) = why_disabled(app, "layer.remove") {
                cannot_run(app, tl_raw!("Copy Layers"), tl_raw!(why));
            } else {
                crate::panes::copy_layers(app, json!({"layer": picked}));
            }
            true
        }
        "ui.cut" => {
            cannot_run(app, tl_raw!("Cut"), tl_raw!("a layer isn't cut: copy it, then remove it with Delete"));
            true
        }
        "edit.paste" if crate::panes::pastes_copied_layers(app, p.get("text").and_then(Value::as_str).unwrap_or_default()) => {
            let at = app.session.active_layer.map_or(Value::Null, |layer| crate::panes::paste_above(app, layer));
            let _ = app.run("layer.paste", at);
            true
        }
        _ => false,
    }
}

/// Whether a Paste's text is features (what Copy puts on the clipboard for them), not a stray
/// copy from elsewhere.
fn pastes_features(p: &Value) -> bool {
    p.get("text").and_then(Value::as_str).is_some_and(|t| t.trim_start().starts_with('{'))
}

/// The dialog Rename (F2) opens for the map or layout in view, when `pane` is one where the key
/// is about it rather than the active layer: the tabs, or a layout. `None` elsewhere, and with
/// Model Designer in view (a model is named in its own toolbar), except in the layout's window.
fn renames_view(app: &RustGisApp, pane: Pane) -> Option<&'static str> {
    if app.mb.shown() && pane != Pane::Layout {
        return None;
    }
    match (pane, crate::layoutview::on_layout(app, pane)) {
        (Pane::Tabs | Pane::View | Pane::Layout, true) => Some("renameLayout"),
        (Pane::Tabs, false) => Some("renameMap"),
        _ => None,
    }
}

/// Whether Command Search and shortcut settings offer a command on this platform.
pub(crate) fn command_available(id: &str, web: bool) -> bool {
    !web || (!matches!(id, "layer.reloadData" | "map.reloadTiles" | "map.repairTiles")
        && crate::uicmds::ui_command(id).is_none_or(|c| c.web))
}

/// Command Search's interactive entry points. These collect input without changing the engine API.
#[derive(Clone, Copy)]
enum SearchAction {
    Command(&'static str),
    Dialog(&'static str),
    OpenItem(&'static str),
    SaveItem(&'static str),
    Pane(crate::RightPane),
    /// A tab of the Layer Properties pane, by its `ui.pane.layerProperties` name.
    PropertiesTab(&'static str),
    Workflow(&'static str),
}

/// Routes commands requiring user input to their dialogs rather than executing empty params.
fn search_action(id: &str) -> Option<SearchAction> {
    use crate::RightPane;
    use SearchAction::{Command, Dialog, OpenItem, Pane, PropertiesTab, SaveItem, Workflow};
    Some(match id {
        "project.open" => Command("ui.open"),
        "project.save" => Command("ui.save"),
        "edit.previewShapeConversion" => Command("ui.convertShape"),
        "project.saveAs" => Command("ui.saveAs"),
        "project.addFolder" => Command("ui.addFolder"),
        "project.fromTemplate" => OpenItem("template"),
        "project.saveTemplate" | "project.newTemplate" => SaveItem("template"),
        "project.package" => SaveItem("projectPackage"),
        "map.import" => OpenItem("map"),
        "map.save" => SaveItem("map"),
        "map.package" => SaveItem("mapPackage"),
        "project.coordinateSystem" => Dialog("projectProperties"),
        "map.rename" => Dialog("renameMap"),
        "map.goToXY" => Dialog("goToXY"),
        "edit.addPoint" => Dialog("createPointXY"),
        "map.exportOrbit" => Dialog("exportOrbit"),
        "map.findPlace" => Dialog("findPlace"),
        "map.camera" | "map.setScale" => Dialog("camera"),
        "map.basemap" => Dialog("basemap"),
        "map.body" => Dialog("body"),
        "map.addTiles" => Dialog("addTiles"),
        "map.extractTiles" => Dialog("extractTiles"),
        "map.repairTiles" => Dialog("repairTiles"),
        "bookmark.add" => Dialog("bookmark"),
        "bookmark.import" => OpenItem("bookmarks"),
        "bookmark.save" => SaveItem("bookmarks"),
        "layer.addData" | "layer.addPhotos" => Command("ui.addData"),
        "layer.addUrl" => Command("ui.addUrl"),
        "service.add" | "service.import" => Command("ui.addService"),
        "connection.new" => Command("ui.connection"),
        "connection.resolveS3" => Command("ui.s3Connections"),
        "layer.addSql" => Pane(RightPane::Sql),
        "layer.addDatabase" => Dialog("addDatabase"),
        // Add From Database with Load for editing ticked.
        "pg.connect" | "pg.addLayer" => Dialog("pgAddLayer"),
        "pg.saveEdits" => Dialog("pgSave"),
        "pg.exportLayer" => Dialog("pgExportLayer"),
        "pg.discardEdits" => Dialog("pgDiscard"),
        "gpkg.addLayer" => Dialog("gpkgAddLayer"),
        "gpkg.saveEdits" => Dialog("gpkgSave"),
        "gpkg.discardEdits" => Dialog("gpkgDiscard"),
        "layer.addZarr" => Command("ui.addZarr"),
        "layer.addLayerFile" => OpenItem("layer"),
        "layer.save" => SaveItem("layer"),
        "layer.addSample" => Dialog("addSample"),
        "layer.template" => Dialog("layerTemplate"),
        "layer.addEncodedPolyline" => Dialog("addPolyline"),
        "layer.geocode" => Dialog("geocode"),
        "layer.rename" => Dialog("renameLayer"),
        "layer.defineProjection" => Dialog("defineProjection"),
        "layer.repairSource" => Dialog("repairSource"),
        "layer.reloadData" => Command("ui.reloadData"),
        "ui.importShapefile" => Dialog("addShapefile"),
        "layer.definitionQuery" => PropertiesTab("query"),
        "layer.symbology" | "raster.symbology" | "layer.color" | "layer.outline" | "layer.lineStrokes" | "layer.fillLayers"
        | "layer.ramp" | "layer.styleRoads" => Pane(RightPane::Symbology),
        "select.byAttributes" => Dialog("selectByAttributes"),
        "select.rows" => Command("table.open"),
        "edit.addField" => Dialog("addField"),
        "edit.calculateField" => Dialog("calculateField"),
        "edit.move" | "edit.rotate" | "edit.scale" | "edit.template" | "edit.elevation" | "edit.groundToGrid" => Pane(RightPane::Editing),
        "data.domain" | "data.subtypes" | "data.attributeRule" | "data.contingentValues" | "data.relate" | "data.archiveRestore" => {
            Pane(RightPane::Design)
        }
        "style.add" => OpenItem("styles"),
        "style.import" => OpenItem("importStyles"),
        "style.importQgis" => OpenItem("qgisStyle"),
        "project.importGeolibre" => OpenItem("geolibreProject"),
        "project.importArcgisPro" => OpenItem("arcgisProject"),
        "project.importQgis" => OpenItem("qgisProject"),
        "style.save" => SaveItem("styles"),
        "style.exportQgis" => SaveItem("qgisStyle"),
        "raster.curve" => Pane(RightPane::Symbology),
        "raster.saveCurve" => SaveItem("toneCurve"),
        "ramp.add" => OpenItem("ramps"),
        "ramp.save" => SaveItem("ramps"),
        "layout.import" => Command("ui.importLayout"),
        "layout.save" => Command("ui.saveLayout"),
        "layout.export" => Command("ui.exportLayout"),
        "layout.rename" => Dialog("renameLayout"),
        // Made and then shown in its pane, as their buttons do.
        "report.new" => Command("ui.newReport"),
        "presentation.new" => Command("ui.newPresentation"),
        "notebook.new" => Command("ui.newNotebook"),
        "report.open" => OpenItem("report"),
        "report.export" => Command("ui.exportReport"),
        "report.save" => SaveItem("report"),
        "report.saveTemplate" => SaveItem("reportTemplate"),
        "report.existingTemplate" => Command("ui.reportLayoutFile"),
        "presentation.import" => OpenItem("presentation"),
        "presentation.export" => Command("ui.exportPresentation"),
        "presentation.save" => SaveItem("presentation"),
        "presentation.imagePage" => Command("ui.presentationPicture"),
        "presentation.videoPage" => Command("ui.presentationVideo"),
        "notebook.open" => OpenItem("notebook"),
        "notebook.save" => SaveItem("notebook"),
        "task.import" => OpenItem("task"),
        "task.save" => SaveItem("task"),
        "share.exportMap" => Command("ui.exportMap"),
        "share.exportLayer" => Command("ui.exportLayer"),
        "share.exportTable" => Command("ui.exportTable"),
        "share.exportRaster" => Command("ui.exportRaster"),
        "gp.run" => Command("ui.gp.open"),
        "gp.package" => SaveItem("gpPackage"),
        "gp.env" => Workflow("environments"),
        "raster.function" => Workflow("rasterFunctions"),
        "raster.functionChain" => Workflow("functionEditor"),
        "raster.georeference" => Workflow("georeference"),
        "raster.change" => Workflow("change"),
        "raster.spectral" => Workflow("spectral"),
        "raster.classify" => Workflow("classify"),
        "raster.classifySupervised" => Workflow("supervised"),
        "raster.index" => Workflow("indices"),
        "raster.process" => Workflow("process"),
        "raster.editPixels" => Workflow("pixels"),
        "raster.measure" => Workflow("mensuration"),
        "raster.mosaic" => Workflow("mosaic"),
        "analysis.suitability" => Workflow("suitability"),
        "analysis.viewshed" => Workflow("visibility"),
        "analysis.lineOfSight" => Workflow("lineOfSight"),
        "analysis.interpolate" => Workflow("interpolate"),
        "analysis.route" => Workflow("network"),
        "analysis.neighborhood" => Workflow("neighborhood"),
        "analysis.simulate" => Workflow("simulation"),
        "data.profile" => Workflow("profile"),
        "data.explore" => Workflow("explore"),
        "data.similar" => Workflow("similar"),
        "data.convert" => Workflow("interop"),
        "dl.classify" => Workflow("deepLearning"),
        "dl.train" => Workflow("deepLearning"),
        "dl.import" => OpenItem("dlPackage"),
        "dl.package" => SaveItem("dlPackage"),
        "imagery.hostedImagery" => Workflow("hosted"),
        "imagery.workspace" | "imagery.mosaic" => Workflow("ortho"),
        "imagery.mesh" => Workflow("reality"),
        "model.run" => Workflow("models"),
        "model.import" => Command("ui.importModel"),
        "osm.download" => Dialog("osm"),
        "overture.add" => Dialog("overture"),
        "boundaries.add" => Dialog("boundaries"),
        "embeddings.add" | "embeddings.addCube" | "embeddings.search" => Dialog("embeddings"),
        "cube.catalog" | "cube.open" => Dialog("dataCubes"),
        "nationalMap.add" => Dialog("nationalMap"),
        "fieldsOfTheWorld.add" => Dialog("fieldsOfTheWorld"),
        "copernicus.login" | "copernicus.logout" | "copernicus.status" => Dialog("copernicus"),
        "portal.add" | "portal.search" => Command("ui.searchOpenData"),
        "stac.addAsset" | "stac.addFootprints" | "stac.search" => Command("ui.stac"),
        _ => return None,
    })
}

/// Desktop-only interactive actions stay visible but disabled in web Command Search.
fn search_platform_disabled(id: &str, web: bool) -> Option<&'static str> {
    if !web {
        return None;
    }
    match id {
        "project.addFolder" => Some("folder connections need the desktop app"),
        "layer.addDatabase" => Some("databases are read through DuckDB, a program the browser can't run"),
        "pg.connect" | "pg.addLayer" | "pg.saveEdits" | "pg.discardEdits" | "pg.exportLayer" => {
            Some("PostGIS tables are edited in the desktop app")
        }
        "gpkg.addLayer" | "gpkg.saveEdits" | "gpkg.discardEdits" => Some("GeoPackage tables are edited in the desktop app"),
        _ => None,
    }
}

/// Availability of the interactive entry point, not the parameterized engine operation.
fn search_disabled(app: &RustGisApp, id: &str) -> Option<&'static str> {
    if id.starts_with("gp:") || id.starts_with("panel:") || id.starts_with("pane:") {
        return None;
    }
    if matches!(search_action(id), Some(SearchAction::Workflow(_))) {
        return None; // The workflow lets the user choose its inputs, including the layer.
    }
    if let Some(reason) = search_platform_disabled(id, cfg!(target_arch = "wasm32")) {
        return Some(reason);
    }
    if id == "share.exportTable" && app.session.project.tables.is_empty() {
        return Some("the project has no standalone tables");
    }
    why_disabled(app, id).or_else(|| {
        (search_action(id).is_none() && app.session.registry.get(id).is_some_and(rustgis_engine::CommandSpec::needs_input))
            .then_some("it needs input: open it from its pane or button, or run it from a script or the assistant")
    })
}

/// Where a command's button is, for its row in Command Search; said when the setup in use hides it.
fn found_at(app: &RustGisApp, location: &str) -> String {
    if crate::setup::hides(app, location) {
        crate::i18n::fmt("{place} (hidden by the setup)", &[("place", &crate::i18n::location_raw(location))])
    } else {
        crate::i18n::location(location)
    }
}

/// Matches registry and UI command rows against the same lowercased query.
fn command_matches(id: &str, label: &str, location: &str, ql: &str) -> bool {
    ql.is_empty()
        || label.to_lowercase().contains(ql)
        || id.to_lowercase().contains(ql)
        || location.to_lowercase().contains(ql)
        || tl_raw!(label).to_lowercase().contains(ql)
        || crate::i18n::location_raw(location).to_lowercase().contains(ql)
}

/// Keeps an Escape press owned by the palette until release, even after it closes.
#[derive(Default)]
struct CommandSearchEscape {
    open: bool,
    held: bool,
    presses: Vec<(usize, egui::Event)>,
}

impl egui::Plugin for CommandSearchEscape {
    fn debug_name(&self) -> &'static str {
        "Command search Escape"
    }

    fn input_hook(&mut self, _ctx: &egui::Context, input: &mut egui::RawInput) {
        // egui stops drags on Escape before the application draws. Give palette
        // presses only to the palette, in order relative to its IME events.
        self.presses.clear();
        let mut position = 0;
        input.events.retain(|event| {
            match event {
                egui::Event::Key { key: Key::Escape, pressed: true, repeat, .. } if self.open || self.held => {
                    if !self.held && !repeat {
                        self.presses.push((position, event.clone()));
                        position += 1;
                    }
                    self.held = true;
                    return false;
                }
                egui::Event::Key { key: Key::Escape, pressed: false, .. } | egui::Event::WindowFocused(false) => {
                    self.held = false;
                }
                _ => {}
            }
            position += 1;
            true
        });
    }
}

/// The row the arrow keys have picked in Command Search, kept between frames while the palette
/// stays open on the same query.
#[derive(Clone, Default)]
struct SearchCursor {
    /// The query the row was picked for: a new query starts again from the first row.
    query: String,
    /// Position among the rows that can run now (greyed-out rows are skipped).
    row: usize,
    /// The pass the palette was last shown in: a palette opened again starts from the first row.
    pass: u64,
}

/// Moves the picked row down or up among `count` rows, stopping at the first and the last.
fn step_row(row: usize, count: usize, down: bool, up: bool) -> usize {
    let last = count.saturating_sub(1);
    match (down, up) {
        (true, false) => (row + 1).min(last),
        (false, true) => row.saturating_sub(1).min(last),
        _ => row.min(last),
    }
}

/// The keys that, with Ctrl (⌘), run the first ten rows of Command Search that can run.
pub(crate) const NUMBER_KEYS: [Key; 10] =
    [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7, Key::Num8, Key::Num9, Key::Num0];

/// The command palette: type to filter every command, Up and Down pick a row, Enter runs it, and
/// Ctrl (⌘) with 1 … 9 and 0 runs one of the first ten.
pub fn command_search(app: &mut RustGisApp, ctx: &egui::Context) {
    let Some(mut q) = app.ui.command_search.take() else {
        app.ui.command_search_composing = false;
        return;
    };
    if ctx.plugin_opt::<CommandSearchEscape>().is_none() {
        ctx.add_plugin(CommandSearchEscape::default());
    }
    let edit_id = egui::Id::unique("command_search_input");
    // Enter and Escape may arrive in the same frame that begins or ends a composition.
    // Leave that frame's keys to the IME as well as keys during an ongoing preedit.
    let focused = ctx.memory(|m| m.has_focus(edit_id));
    app.ui.command_search_composing &= focused;
    let escape_presses = ctx.with_plugin::<CommandSearchEscape, _>(|input| std::mem::take(&mut input.presses)).unwrap_or_default();
    let (mut enter, mut escape, deleting_preedit, after_delete, ime_owns_keys) = ctx.input(|i| {
        // Raw events preserve their positions even if another widget consumed a key.
        let mut events = std::borrow::Cow::Borrowed(i.raw.events.as_slice());
        for (position, event) in escape_presses {
            let events = events.to_mut();
            events.insert(position.min(events.len()), event);
        }
        let mut accept_keys = !app.ui.command_search_composing;
        let mut ime_owns_frame = false;
        let mut enter = false;
        let mut escape = false;
        let mut deleting_preedit = false;
        let mut after_delete = (false, false);
        for event in events.iter() {
            match event {
                egui::Event::Ime(egui::ImeEvent::Preedit { text, .. } | egui::ImeEvent::Commit(text))
                    if focused && deleting_preedit && text.is_empty() =>
                {
                    // The IME can report the deletion itself before the next key arrives.
                    deleting_preedit = false;
                    after_delete = (false, false);
                    ime_owns_frame = false;
                    accept_keys = true;
                    enter = false;
                    escape = false;
                    app.ui.command_search_composing = false;
                }
                egui::Event::Ime(egui::ImeEvent::Preedit { text, .. }) if focused => {
                    deleting_preedit = false;
                    after_delete = (false, false);
                    ime_owns_frame |= app.ui.command_search_composing || !text.is_empty();
                    app.ui.command_search_composing = !text.is_empty();
                }
                egui::Event::Ime(egui::ImeEvent::Commit(_)) if focused => {
                    deleting_preedit = false;
                    after_delete = (false, false);
                    // A standalone commit can carry ordinary text.
                    ime_owns_frame |= app.ui.command_search_composing;
                    app.ui.command_search_composing = false;
                }
                egui::Event::Paste(text) | egui::Event::Text(text)
                    if focused
                        && !text.is_empty()
                        && !matches!(event, egui::Event::Text(text) if !app.ui.command_search_composing || text == "\n" || text == "\r") =>
                {
                    // TextEdit replaces the preedit. Keys after the replacement can act
                    // on the replacement, even if the preedit started in this frame.
                    if ime_owns_frame {
                        enter = false;
                        escape = false;
                    }
                    ime_owns_frame = false;
                    app.ui.command_search_composing = false;
                    accept_keys = true;
                    deleting_preedit = false;
                    after_delete = (false, false);
                }
                egui::Event::Cut if app.ui.command_search_composing => {
                    deleting_preedit = true;
                }
                egui::Event::Key { key: Key::Backspace | Key::Delete, pressed: true, .. } if app.ui.command_search_composing => {
                    deleting_preedit = true;
                }
                egui::Event::Key { key, pressed: true, repeat: false, .. } => {
                    if accept_keys && !ime_owns_frame {
                        enter |= *key == Key::Enter;
                        escape |= *key == Key::Escape;
                    } else if deleting_preedit {
                        after_delete.0 |= *key == Key::Enter;
                        after_delete.1 |= *key == Key::Escape;
                    }
                }
                _ => {}
            }
        }
        (
            enter && !ime_owns_frame,
            escape && !ime_owns_frame,
            deleting_preedit,
            after_delete,
            ime_owns_frame || app.ui.command_search_composing,
        )
    });
    let t = Tokens::get(ctx);
    let mut keep = true;
    let mut chosen: Option<String> = None;
    let cursor_id = egui::Id::unique("command_search_cursor");
    let pass = ctx.cumulative_pass_nr();
    let cursor: Option<SearchCursor> = ctx.data(|d| d.get_temp(cursor_id));
    // The arrows are the list's, taken before the text box sees them (it would move its caret).
    let (down, up) = if ime_owns_keys {
        (false, false)
    } else {
        ctx.input_mut(|i| (i.consume_key(Modifiers::NONE, Key::ArrowDown), i.consume_key(Modifiers::NONE, Key::ArrowUp)))
    };
    // Ctrl (⌘) and a digit run one of the first ten rows that can run: 1 the first, 0 the tenth.
    let jump =
        if ime_owns_keys { None } else { ctx.input_mut(|i| NUMBER_KEYS.iter().position(|&key| i.consume_key(Modifiers::COMMAND, key))) };
    // Fits small screens: never wider or taller than the window allows.
    let screen = ctx.content_rect();
    let width = (screen.width() - 48.0).clamp(220.0, 520.0);
    let list_h = (screen.height() - 190.0).clamp(120.0, 360.0);
    let modal = egui::Modal::new(egui::Id::unique("command_search")).show(ctx, |ui| {
        ui.set_width(width);
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
            icons::paint(ui.painter(), r, "search", t.text_dim, t.accent);
            let edit = egui::TextEdit::singleline(&mut q)
                .id(edit_id)
                .return_key(None)
                .event_filter(egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, escape: true, ..Default::default() })
                .hint_text(tl!("Search commands — e.g. buffer, basemap, labels"))
                .desired_width(width - 56.0)
                .frame(egui::Frame::NONE)
                .show(ui);
            // A deletion may remove the preedit without a corresponding IME event.
            // Cursor movement alone can also collapse the range, so require a text edit.
            if deleting_preedit && edit.response.response.changed() && edit.state.cursor.char_range().is_some_and(|range| range.is_empty())
            {
                enter |= after_delete.0;
                escape |= after_delete.1;
                app.ui.command_search_composing = false;
            }
            let edit = edit.response.response;
            // Clicking or dragging in TextEdit switches its cursor to a regular
            // selection, even when no IME event arrives to clear the preedit.
            if edit.clicked() || edit.dragged() || (edit.hovered() && ui.input(|i| i.pointer.any_pressed())) {
                app.ui.command_search_composing = false;
            }
            // The modal starts with an invisible sizing pass. Request focus only when
            // the edit is interactive and unfocused, since a request can interrupt IME.
            if edit.enabled() && !ctx.memory(|m| m.has_focus(edit_id)) {
                app.ui.command_search_composing = false;
                edit.request_focus();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let (r, resp) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::click());
                if resp.hovered() {
                    ui.painter().rect_filled(r, CornerRadius::same(5), t.hover);
                }
                icons::paint(ui.painter(), r.shrink(5.0), "close", t.text_dim, t.accent);
                if resp.on_hover_text(tl!("Close (Esc)")).clicked() {
                    keep = false;
                }
            });
        });
        ui.separator();
        let ql = q.to_lowercase();
        let mut hits: Vec<(String, String, String)> = Vec::new();
        // Geoprocessing tools first when the query names one (a few dozen at most: the GeoLibre
        // suite has a thousand).
        for tool in rustgis_engine::analysis::tools() {
            if hits.len() >= 40 {
                break;
            }
            if !ql.is_empty()
                && (tool.name.to_lowercase().contains(&ql)
                    || tool.id.to_lowercase().contains(&ql)
                    || tl_raw!(tool.name).to_lowercase().contains(&ql))
            {
                hits.push((
                    format!("gp:{}", tool.id),
                    crate::i18n::fmt("{name} (tool)", &[("name", tl_raw!(tool.name))]),
                    crate::i18n::location(tool.toolbox),
                ));
            }
        }
        // Workflow titles are searchable even when they differ from the engine command's label.
        // A command with the same title that routes to the workflow is listed instead, if it matches.
        if !ql.is_empty() {
            for &(section, label) in crate::analysispane::SECTIONS.iter().filter(|s| crate::analysispane::section_shown(&app.session, s.0))
            {
                if (label.to_lowercase().contains(&ql)
                    || section.to_lowercase().contains(&ql)
                    || tl_raw!(label).to_lowercase().contains(&ql))
                    && !app.session.registry.commands.iter().any(|c| {
                        c.label == label
                            && matches!(search_action(c.id), Some(SearchAction::Workflow(s)) if s == section)
                            && command_matches(c.id, c.label, c.location, &ql)
                    })
                {
                    hits.push((format!("pane:{section}"), tl!(label).to_string(), crate::i18n::location("Workflows")));
                }
            }
        }
        for c in &app.session.registry.commands {
            let label = crate::keymap::run_name(c.id, c.label);
            // A command of an extension that is off isn't offered (#1752).
            if command_available(c.id, cfg!(target_arch = "wasm32"))
                && app.session.extensions().blocks(c.id).is_none()
                && command_matches(c.id, label, c.location, &ql)
            {
                hits.push((c.id.to_string(), tl!(label).to_string(), found_at(app, c.location)));
            }
        }
        let lang = app.lang().code();
        for c in rustgis_engine::plugins::commands() {
            let m = &c.plugin.manifest;
            let label = m.translate(lang, &c.decl.label);
            if ql.is_empty()
                || label.to_lowercase().contains(&ql)
                || c.decl.label.to_lowercase().contains(&ql)
                || m.name.to_lowercase().contains(&ql)
            {
                hits.push((c.id.clone(), label.to_string(), format!("{} › {}", tl!("Plugins"), m.translate(lang, &m.name))));
            }
        }
        // Plugins' panels (`panel:<plugin>`).
        for p in rustgis_engine::plugins::list().into_iter().filter(|p| p.enabled) {
            let m = &p.manifest;
            let Some(d) = &m.panel else { continue };
            let title = m.translate(lang, &d.title);
            if ql.is_empty()
                || title.to_lowercase().contains(&ql)
                || d.title.to_lowercase().contains(&ql)
                || m.name.to_lowercase().contains(&ql)
            {
                let label = crate::i18n::fmt("{name} (panel)", &[("name", title)]);
                hits.push((format!("panel:{}", m.id), label, format!("{} › {}", tl!("Plugins"), m.translate(lang, &m.name))));
            }
        }
        for (id, label, loc) in crate::uicmds::search_entries() {
            // Match the platform availability used by the shortcut editor, including desktop
            // theme files and the loopback relay.
            if !command_available(id, cfg!(target_arch = "wasm32")) {
                continue;
            }
            // A pane of an extension that is off isn't offered (#1752).
            if crate::extensionsui::hidden(app, id) {
                continue;
            }
            // Only a shell with a touch interface (a phone's) has one to go back to.
            if id == "ui.touchInterface" && app.touch.is_none() {
                continue;
            }
            if id == "ui.setup.leave" && app.setup.name().is_none() {
                continue;
            }
            if command_matches(id, label, loc, &ql) {
                hits.push((id.into(), tl!(label).into(), found_at(app, loc)));
            }
        }
        // A command whose label is the query comes first, so Enter runs it rather than one that
        // matched only by its ribbon location ("Annotate" before Original Image Grid). The sort
        // is stable: the rest keep their order.
        if !ql.is_empty() {
            hits.sort_by_key(|h| h.1.to_lowercase() != ql);
        }
        // The ribbon location is dropped when the palette is too narrow to show it.
        let show_loc = width >= 400.0;
        // A solid scroll bar takes its own gutter instead of floating over the locations.
        ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
        // Unavailable commands stay listed, greyed out, with the reason on hover; the arrows,
        // Enter and the number keys pass over them.
        let shown: Vec<_> = hits.iter().take(40).map(|h| (h, search_disabled(app, &h.0))).collect();
        let runnable = shown.iter().filter(|(_, why)| why.is_none()).count();
        // A new query or a palette opened again starts from the first row, scrolled to.
        let reset = !matches!(&cursor, Some(c) if c.query == q && c.pass + 1 >= pass);
        let row = match &cursor {
            Some(c) if !reset => c.row,
            _ => 0,
        };
        let row = step_row(row, runnable, down, up);
        ui.ctx().data_mut(|d| d.insert_temp(cursor_id, SearchCursor { query: q.clone(), row, pass }));
        // Keep the search field and IME candidate anchor stable as results change.
        egui::ScrollArea::vertical().max_height(list_h).min_scrolled_height(list_h).auto_shrink([true, false]).show(ui, |ui| {
            let row_w = ui.available_width();
            // The number keys' column: as wide as the widest, so the hints line up.
            let number_w = NUMBER_KEYS
                .iter()
                .map(|&key| text_w(ui, &ui.ctx().format_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, key)), regular(11.0)))
                .fold(0.0, f32::max);
            // Enter runs the picked row: the first that is available now until an arrow moves it.
            let mut position = 0;
            if shown.is_empty() {
                ui.label(egui::RichText::new(tl!("No command matches")).weak());
            }
            for ((id, label, loc), why) in shown {
                let on = why.is_none();
                let picked = on && position == row;
                // The number key that runs this row, for the first ten that can run.
                let number = NUMBER_KEYS.get(position).filter(|_| on).copied();
                let jumped = on && jump == Some(position);
                position += usize::from(on);
                // A frameless button has no padding of its own: room between the highlight's edges and
                // the text in it.
                let pad = || egui::Atom::paint(vec2(4.0, 0.0), |_, _| {});
                let mut b = egui::Button::new((pad(), egui::RichText::new(label).size(13.0))).frame(false).min_size(vec2(row_w, 26.0));
                // The command's shortcut after its location.
                let keys = if id.contains(':') && !id.starts_with("plugin:") {
                    String::new()
                } else {
                    // A command Command Search runs through a `ui.*` command (Save Project, Export
                    // Features) shows that command's key.
                    let own = crate::keymap::shortcut_text(ui.ctx(), app, id, &Value::Null);
                    match search_action(id) {
                        Some(SearchAction::Command(ui_id)) if own.is_empty() => {
                            crate::keymap::shortcut_text(ui.ctx(), app, ui_id, &Value::Null)
                        }
                        _ => own,
                    }
                };
                let right = match (show_loc, keys.is_empty()) {
                    (true, false) => format!("{loc}   {keys}"),
                    (true, true) => loc.clone(),
                    (false, _) => keys,
                };
                // The number key in a column of its own after the location and shortcut, right
                // aligned, left empty on the rows past the tenth and those that can't run.
                let number = number.map(|key| ui.ctx().format_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, key)));
                let color = t.row_dim(picked);
                let column = egui::Atom::paint(vec2(number_w, 0.0), move |ui, args| {
                    if let Some(n) = &number {
                        ui.painter().text(args.rect.right_center(), Align2::RIGHT_CENTER, n, regular(11.0), color);
                    }
                });
                let gap = egui::Atom::paint(vec2(8.0, 0.0), |_, _| {});
                let right = egui::RichText::new(right).size(11.0);
                let right = if picked { right.color(t.text) } else { right.weak() };
                b = b.right_text((right, gap, column, pad()));
                // The scroll area would clip a fill wider than the row.
                let under = ui.painter().add(egui::Shape::Noop);
                let mut resp = row_button(ui, on, b, 0.0);
                if picked {
                    // Under the pointer's own fill, so a hovered row still shows it is hovered.
                    if !resp.hovered() {
                        ui.painter().set(under, egui::Shape::rect_filled(resp.rect, CornerRadius::same(5), t.selection));
                    }
                    if down || up || reset {
                        resp.scroll_to_me(None);
                    }
                }
                if let Some(why) = why {
                    resp = resp.on_disabled_hover_text(crate::i18n::fmt("Unavailable: {reason}", &[("reason", tl_raw!(why))]));
                }
                let mut customize = false;
                if (!id.contains(':') || id.starts_with("plugin:")) && crate::shortcutui::can_customize(app, id) {
                    resp.context_menu(|ui| {
                        if ui.button(tl!("Keyboard Shortcuts")).clicked() {
                            customize = true;
                            ui.close();
                        }
                    });
                }
                if customize {
                    app.ui.shortcut_editor.open = true;
                    app.ui.shortcut_editor.filter = id.clone();
                    keep = false;
                }
                if resp.clicked() || (picked && enter) || jumped {
                    chosen = Some(id.clone());
                }
            }
        });
        if escape {
            keep = false;
        }
    });
    // A click outside the palette closes it too.
    if modal.backdrop_response.clicked() {
        keep = false;
    }
    if let Some(id) = chosen {
        keep = false;
        if let Some(tool) = id.strip_prefix("gp:") {
            let _ = app.run("ui.gp.open", json!({"tool": tool}));
        } else if let Some(plugin) = id.strip_prefix("panel:") {
            let _ = app.run("ui.pane.plugin", json!({"id": plugin}));
        } else if let Some(section) = id.strip_prefix("pane:") {
            let _ = app.run("ui.pane.workflows", json!({"section": section}));
        } else if let Some(action) = search_action(&id) {
            let _ = match action {
                SearchAction::Command(command) => app.run_by_user(command, Value::Null),
                SearchAction::Dialog(name) => app.run("ui.dialog", json!({"name": name})),
                SearchAction::OpenItem(kind) => app.run("ui.openItem", json!({"kind": kind})),
                SearchAction::SaveItem(kind) => app.run("ui.saveItem", json!({"kind": kind})),
                SearchAction::PropertiesTab(tab) => app.run("ui.pane.layerProperties", json!({"tab": tab})),
                SearchAction::Workflow(section) => app.run("ui.pane.workflows", json!({"section": section})),
                SearchAction::Pane(pane) => {
                    app.ui.open_right(pane);
                    Ok(Value::Null)
                }
            };
        } else {
            let _ = app.run_by_user(&id, Value::Null);
            if id == "ui.pane.script" && app.ui.right == Some(crate::RightPane::Script) {
                app.workflow.script_focus_requested = true;
            }
        }
    }
    ctx.with_plugin::<CommandSearchEscape, _>(|input| input.open = keep);
    if keep {
        app.ui.command_search = Some(q);
    } else {
        ctx.memory_mut(|m| m.surrender_focus(edit_id));
        app.ui.command_search_composing = false;
        // Opened again, even on the next pass, it starts from the first row.
        ctx.data_mut(|d| d.remove::<SearchCursor>(cursor_id));
    }
}

/// The project's website and source code, opened in a new tab in the browser build so the app
/// (and its map) stays open.
pub(crate) fn project_links(ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        ui.add(egui::Hyperlink::from_label_and_url(tl!("Website"), "https://rustgis.app").open_in_new_tab(true));
        ui.label("·");
        ui.add(egui::Hyperlink::from_label_and_url(tl!("GitHub"), "https://github.com/opengeos/RustGIS").open_in_new_tab(true));
    });
}

/// Links to the licence notices of the software and data RustGIS is built with. The web app
/// serves its own copy of `THIRD-PARTY-LICENSES.txt`; the desktop packages ship one next to
/// LICENSE, and link to the current one on GitHub.
pub(crate) fn licence_links(ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        let notices = if cfg!(target_arch = "wasm32") {
            "THIRD-PARTY-LICENSES.txt"
        } else {
            "https://github.com/opengeos/RustGIS/blob/main/THIRD-PARTY-LICENSES.txt"
        };
        ui.add(egui::Hyperlink::from_label_and_url(tl!("Third-party licences"), notices).open_in_new_tab(true));
        ui.label("·");
        let attribution = "https://github.com/opengeos/RustGIS/blob/main/ATTRIBUTION.md";
        ui.add(egui::Hyperlink::from_label_and_url(tl!("Attribution"), attribution).open_in_new_tab(true));
    });
}

pub fn about(app: &mut RustGisApp, ctx: &egui::Context) {
    if app.ui.about {
        let logo_tex = app.logo(ctx);
        let mut open = true;
        egui::Window::new(tl!("About RustGIS")).open(&mut open).collapsible(false).resizable(false).pivot(Align2::CENTER_CENTER).default_pos(ctx.content_rect().center()).show(ctx, |ui| {
            ui.set_width(420.0);
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(56.0, 56.0), Sense::hover());
                logo_tex.inspect(|id| {
                    ui.painter().image(*id, r, egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), egui::Color32::WHITE);
                });
                ui.vertical(|ui| {
                    ui.label(egui::RichText::new(tl!("RustGIS")).font(semibold(20.0)));
                    ui.label(egui::RichText::new(crate::i18n::fmt("Version {version}", &[("version", env!("CARGO_PKG_VERSION"))])).weak());
                });
            });
            ui.add_space(8.0);
            let t = Tokens::get(ctx);
            crate::i18n::paragraph(
                ui,
                "A fast, free and open-source GIS written in pure Rust, for mapping, analyzing and sharing geospatial data on the desktop and in the browser.",
                regular(12.5),
                t.text,
            );
            ui.add_space(4.0);
            project_links(ui);
            ui.add_space(6.0);
            crate::i18n::paragraph(
                ui,
                "Sample data: Natural Earth (public domain). Licensed under Apache-2.0.",
                regular(10.5),
                ui.visuals().weak_text_color(),
            );
            let (fonts_from, _) = (rustgis_engine::render::fonts::ui_fonts().source.clone(), ());
            ui.label(egui::RichText::new(crate::i18n::fmt("Interface font: {font}", &[("font", &fonts_from)])).small().weak());
            licence_links(ui);
        });
        app.ui.about = open;
    }
    if app.ui.shortcuts {
        let mut open = true;
        egui::Window::new(tl!("Keyboard Shortcuts"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .pivot(Align2::CENTER_CENTER)
            .default_pos(ctx.content_rect().center())
            .show(ctx, |ui| {
                // The title bar and frame, kept on screen with × so that the list scrolls in what
                // is left. A screen under twice this is too short for any window.
                const AROUND: f32 = 80.0;
                let most = (ctx.content_rect().height() - AROUND).max(AROUND);
                egui::ScrollArea::vertical().max_height(most).min_scrolled_height(most).show(ui, |ui| {
                    let mac = ctx.os().is_mac();
                    egui::Grid::new("keys").striped(true).spacing(vec2(24.0, 6.0)).show(ui, |ui| {
                        // The keys that run now, from the keymap.
                        let rows: Vec<(String, String)> = app
                            .ui
                            .keymap
                            .grouped()
                            .into_iter()
                            .filter(|(command, ..)| !crate::extensionsui::hidden(app, command))
                            .map(|(command, params, keys)| {
                                let keys: Vec<String> = keys.into_iter().map(|c| c.shown(ctx)).collect();
                                (keys.join(" / "), crate::keymap::label(app, command, params))
                            })
                            .collect();
                        for (k, d) in &rows {
                            ui.label(egui::RichText::new(k).monospace());
                            ui.label(d);
                            ui.end_row();
                        }
                        // Clipboard keys are events, outside the keymap.
                        let clipboard: Vec<String> = crate::keymap::CLIPBOARD
                            .iter()
                            .filter_map(|(keys, _)| crate::keymap::Chord::parse(keys))
                            .map(|c| c.text(mac))
                            .collect();
                        let clipboard = clipboard.join(" / ");
                        for (k, d) in [
                            (clipboard.as_str(), "Copy / Cut / Paste features"),
                            ("Mouse wheel", "Zoom about the pointer"),
                            ("Drag / middle-drag", "Pan (Explore) · any tool"),
                            ("Shift+drag", "Zoom to a box (Explore)"),
                            ("Double-click", "Zoom in · finish a sketch"),
                        ] {
                            ui.label(egui::RichText::new(tl!(k)).monospace());
                            ui.label(tl!(d));
                            ui.end_row();
                        }
                    });
                });
            });
        app.ui.shortcuts = open;
    }
}

/// A notice's whole text in display form, translated where it can be.
fn notice_text(notice: &rustgis_engine::Notice) -> String {
    notice_translated(notice).map_or_else(|| crate::i18n::shaped(&notice.text), |text| crate::i18n::display(&text))
}

/// A deferred message stays in logical order until the complete tooltip is shaped, including
/// its translated action label. Feeding status-bar display text back into fmt would shape twice.
fn notice_hover(notice: &rustgis_engine::Notice) -> String {
    let message = notice_logical(notice);
    crate::i18n::fmt("{message}\n{open}", &[("message", &message), ("open", tl_raw!("Open Messages"))])
}

/// A notice's short form, in logical order: the command that said an error, by name, and its
/// cause in plain words; a coded warning keeps only its plain cause so raw bracketed codes stay
/// in Messages. `None` for a notice that is shown whole (an uncoded non-error, or an error
/// without a leading code and a command). Its whole text stays in History, where the toast and
/// the status bar lead.
fn notice_brief(app: &RustGisApp, notice: &rustgis_engine::Notice) -> Option<(Option<String>, String)> {
    if !notice.error {
        return crate::diagnosticlog::plain_cause(&notice.text).map(|cause| (None, cause));
    }
    // A tool's run is named by its tool, not the command that ran it.
    let title = notice.command().map(|id| crate::diagnosticlog::failed_name(&app.session, id, notice.failed()).to_string());
    match crate::diagnosticlog::plain_cause(&notice.text) {
        Some(cause) => Some((title, cause)),
        None => title.map(|title| (Some(title), notice_logical(notice))),
    }
}

/// A notice's whole text in logical order, translated where it can be.
fn notice_logical(notice: &rustgis_engine::Notice) -> String {
    notice_translated(notice).unwrap_or_else(|| notice.text.clone())
}

fn notice_translated(notice: &rustgis_engine::Notice) -> Option<String> {
    notice.translated(crate::i18n::fmt_raw).or_else(|| crate::i18n::file_size_error(&notice.text, crate::i18n::fmt_raw))
}

/// Makes a toast for each notice the session still holds that was given since the last call.
/// Counted by the session's notice mark, not by its list, which keeps only the last 200 notices
/// and so stops growing (#1755); more than 200 between two frames toast only the 200 kept.
fn toast_new_notices(app: &mut RustGisApp, now: f64) {
    // The phone still uses source error notices until it has its own Needs attention badge.
    let phone = app.chrome.is_some();
    let new: Vec<Toast> = app
        .session
        .notices_since(app.map.notices_seen)
        .iter()
        .filter(|n| phone || !n.is_source_attention())
        .map(|n| {
            let brief = notice_brief(app, n);
            let code = brief.as_ref().and_then(|_| rustgis_engine::data::error::ErrorCode::from_message(&n.text));
            // A command's own failure says what failed, by command and layer, over its cause.
            let failed = n.failed().cloned();
            // The heading leaves the file to the line under it only when that line, as shown, names it.
            let shown = match &brief {
                Some((_, cause)) if !phone || code.is_some() => cause.clone(),
                _ => notice_logical(n),
            };
            let heading = failed.as_ref().zip(n.command()).map(|(failed, command)| {
                crate::i18n::display(&crate::diagnosticlog::failure_heading(&app.session, command, failed, &shown))
            });
            let (title, text, details) = match brief {
                // The phone has no Messages pane to lead to: its toast keeps the original itself.
                Some((title, cause)) if !phone || code.is_some() => (
                    heading.or_else(|| title.filter(|_| !phone).map(|title| crate::i18n::display(&title))),
                    crate::i18n::display(&cause),
                    Some(if code.is_some() { n.text.clone() } else { notice_logical(n) }),
                ),
                _ => (heading, notice_text(n), None),
            };
            Toast {
                text,
                title,
                code,
                details,
                details_open: false,
                record: n.record(),
                failed,
                unzoned: n.unzoned().map(|(layer, field)| (layer, field.to_string())),
                error: n.error,
                at: now,
                id: 0,
            }
        })
        .collect();
    for mut toast in new {
        app.map.toasts_made += 1;
        toast.id = app.map.toasts_made;
        app.map.toasts.push(toast);
    }
    app.map.notices_seen = app.session.notice_mark();
}

/// What was clicked on a toast.
#[derive(Default)]
struct ToastClicks {
    /// **Show in Messages**.
    show: bool,
    /// The failure's fix.
    fix: bool,
}

/// Adds a wrapped toast label keyed on its fitted text so a resize that changes line breaks drops
/// any prior selection instead of shifting its character offsets.
fn toast_label(
    ui: &mut Ui,
    slot: &'static str,
    text: &str,
    font: egui::FontId,
    add: impl FnOnce(&mut Ui, String) -> egui::Response,
) -> egui::Response {
    let fitted = crate::i18n::fit_display_cached(ui, text, &font);
    let id = egui::IdSalt::new((slot, fitted.as_str()));
    ui.push_id(id, |ui| add(ui, fitted)).inner
}

/// Builds the wrapped two-row layout job for [`toast_two_row_label`]. In an Arabic-script
/// interface, right-to-left text (including oversized single words) is capped in logical order
/// before display conversion so the ellipsis sits at the logical end (visual left) without
/// triggering egui's overflow truncation, while egui's two-row cap remains active for LTR-start
/// mixed lines that `rtl::fit_max_rows` leaves unbroken.
fn toast_two_row_job(ui: &Ui, text: &str, size: f32, color: egui::Color32) -> egui::text::LayoutJob {
    let font = egui::FontId::proportional(size);
    let rtl = crate::i18n::current().script() == crate::i18n::Script::Arabic && crate::i18n::has_rtl(text);
    let fitted = if rtl { crate::i18n::fit_display_max_rows(ui, text, &font, 2) } else { text.to_owned() };
    let mut job = egui::text::LayoutJob::single_section(fitted, egui::TextFormat::simple(font, color));
    job.wrap.max_rows = 2;
    job.wrap.overflow_character = Some('…');
    job
}

/// Adds a wrapped toast label capped to two rows with an ellipsis.
fn toast_two_row_label(ui: &mut Ui, slot: &'static str, text: &str, size: f32, color: egui::Color32) -> egui::Response {
    let job = toast_two_row_job(ui, text, size, color);
    let id = egui::IdSalt::new((slot, job.text.as_str()));
    ui.push_id(id, |ui| ui.add(egui::Label::new(job).wrap())).inner
}

/// The desktop's and browser's toast: what failed (the command that said it), the cause in plain
/// words, at most two lines, with the whole notice on hover, then what a failed command left when
/// that is known, and its fix, when it has one, beside **Show in Messages**.
fn toast_brief(ui: &mut Ui, toast: &Toast, fix: Option<&crate::diagnosticlog::Fix>, t: &Tokens) -> ToastClicks {
    ui.horizontal(|ui| {
        toast_mark(ui, toast, t);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            if let Some(title) = &toast.title {
                // A sentence that names the command and its layer: on two lines in a narrow window
                // rather than cut before the layer.
                toast_two_row_label(ui, "toast_title", title, 12.5, t.text);
            }
            let Some(details) = &toast.details else {
                toast_label(ui, "toast_text", &toast.text, egui::FontId::proportional(12.0), |ui, fitted| {
                    ui.add(egui::Label::new(egui::RichText::new(fitted).size(12.0)).wrap().selectable(true))
                });
                // Only the notice that date-times were taken as UTC has a button without details.
                let fix = fix.filter(|_| toast.unzoned.is_some()).is_some_and(|fix| crate::diagnosticlog::fix_button(ui, fix, None));
                return ToastClicks { show: toast.error && show_in_messages(ui, toast), fix };
            };
            let tooltip_font = egui::TextStyle::Body.resolve(ui.style());
            let hover = crate::i18n::fit_display_to(ui, details, ui.spacing().tooltip_width, &tooltip_font);
            toast_two_row_label(ui, "toast_text", &toast.text, 12.0, t.text).on_hover_text(hover);
            if let Some(outcome) = toast.failed.as_ref().and_then(|failed| crate::diagnosticlog::outcome_line(failed.outcome)) {
                ui.label(egui::RichText::new(outcome).size(11.5).color(t.text_dim));
            }
            ui.horizontal_wrapped(|ui| {
                // Each kept whole: one that doesn't fit beside the one before moves to the next line,
                // rather than breaking in two or widening the toast over the pane beside the map.
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                let fix = fix.is_some_and(|fix| crate::diagnosticlog::fix_button(ui, fix, None));
                let show = show_in_messages(ui, toast);
                // History keeps the start of a message this long; the toast still has all of it.
                if details.len() > rustgis_engine::data::diagnostics::MAX_MESSAGE_BYTES
                    && ui
                        .link(egui::RichText::new(tl!("Copy whole message")).size(11.5))
                        .on_hover_text(tl!("Messages keeps only the start of a message this long"))
                        .clicked()
                {
                    ui.ctx().copy_text(details.clone());
                }
                ToastClicks { show, fix }
            })
            .inner
        })
        .inner
    })
    .inner
}

fn show_in_messages(ui: &mut Ui, toast: &Toast) -> bool {
    toast.record.is_some()
        && ui
            .link(egui::RichText::new(tl!("Show in Messages")).size(11.5))
            .on_hover_text(tl!("The whole message, its code and technical details"))
            .clicked()
}

fn toast_mark(ui: &mut Ui, toast: &Toast, t: &Tokens) {
    let (r, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
    ui.painter().circle_filled(r.center(), 6.0, if toast.error { t.red } else { t.green });
}

/// The phone's toast, which has no Messages pane to lead to: what failed, the cause, what a failed
/// command left and its fix (as tall as a finger), with the original under **Technical details**.
/// Returns whether those are open, and whether the fix was clicked.
fn toast_with_details(ui: &mut Ui, toast: &Toast, fix: Option<&crate::diagnosticlog::Fix>, t: &Tokens) -> (bool, bool) {
    if let Some(code) = toast.code {
        let (kind, color) = if toast.error { (tl!("Error"), t.red) } else { (tl!("Warning"), t.amber) };
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new(kind).small().color(color));
            ui.label(egui::RichText::new(format!("[{}]", code.spec().id)).small().monospace().color(color));
        });
    }
    ui.horizontal(|ui| {
        toast_mark(ui, toast, t);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            if let Some(title) = &toast.title {
                toast_two_row_label(ui, "toast_title", title, 12.5, t.text);
            }
            toast_label(ui, "toast_text", &toast.text, egui::FontId::proportional(12.0), |ui, fitted| {
                ui.add(egui::Label::new(egui::RichText::new(fitted).size(12.0)).wrap().selectable(true))
            });
            if let Some(outcome) = toast.failed.as_ref().and_then(|failed| crate::diagnosticlog::outcome_line(failed.outcome)) {
                ui.label(egui::RichText::new(outcome).size(11.5).color(t.text_dim));
            }
        });
    });
    let fixed = fix.is_some_and(|fix| crate::diagnosticlog::fix_button(ui, fix, Some(48.0)));
    let Some(details) = &toast.details else { return (false, fixed) };
    let open = ui
        .scope(|ui| {
            ui.spacing_mut().interact_size.y = 48.0;
            let shown = egui::CollapsingHeader::new(tl!("Technical details")).show(ui, |ui| {
                if ui.button(tl!("Copy diagnostics")).clicked() {
                    ui.ctx().copy_text(details.clone());
                }
                let small = egui::TextStyle::Small.resolve(ui.style());
                crate::i18n::paragraph(ui, "Only the three newest expanded messages stay available.", small, t.text_dim);
                let body = egui::TextStyle::Body.resolve(ui.style());
                toast_label(ui, "toast_details", details, body, |ui, fitted| ui.add(egui::Label::new(fitted).wrap().selectable(true)));
            });
            shown.body_returned.is_some()
        })
        .inner;
    (open, fixed)
}

/// Toasts for recent notices (errors stay longer, and any stays while the pointer is on it, so
/// its text can be selected and copied).
pub fn notices(app: &mut RustGisApp, ctx: &egui::Context) {
    const KEPT_OPEN: usize = 3;
    let t = Tokens::get(ctx);
    let now = ctx.input(|i| i.time);
    toast_new_notices(app, now);
    app.map.toasts.retain(|toast| toast.live(now));
    if app.map.toasts.is_empty() {
        return;
    }
    let screen = ctx.content_rect();
    // A shell with its own interface has its bars below the map, the work strip's Cancel among
    // them: the toasts stand at the map's foot, clear of them, each on the one before by its own
    // height, as many of the last three as the map above has room for (the newest always, at the
    // top when a tall sheet leaves the map none).
    let over_map = app.chrome.and(app.map.view_rect).map(|(map, _)| map.max.y);
    let has_messages = app.chrome.is_none();
    // On the desktop they stand in the map's corner, clear of the panes beside it (Messages, where
    // they lead, among them), when the map was drawn last frame; else in the window's.
    let frame = ctx.cumulative_frame_nr();
    let map = app.map.view_rect.filter(|(_, at)| has_messages && frame.saturating_sub(*at) <= 1).map(|(map, _)| map);
    let right = map.map_or(screen.max.x - 16.0, |map| map.max.x - 12.0);
    // Inside the map, while that leaves room to read it.
    let left = map.map_or(screen.min.x, |map| map.min.x);
    let width = 340.0_f32.min((right - left - 40.0).max(200.0));
    let mut y = over_map.or(map.map(|map| map.max.y + 8.0)).unwrap_or(screen.max.y).max(screen.min.y + 84.0) - 40.0;
    // Over everything, but under a menu while one is open, whose rows they would cover (#5555):
    // then right over the modal dialog the menu is in, or else over the windows.
    let menu_open = egui::Popup::is_any_open(ctx);
    let modal = ctx.memory(|m| m.top_modal_layer()).filter(|_| menu_open);
    let order = if menu_open { modal.map_or(egui::Order::Middle, |modal| modal.order) } else { egui::Order::Tooltip };
    let mut show_record = None;
    let mut fixed = None;
    for (i, toast) in app.map.toasts.iter_mut().rev().take(KEPT_OPEN).enumerate() {
        // Looked for as it is drawn: it shows only while it still applies.
        let fix = toast.failed.as_ref().and_then(|failed| crate::diagnosticlog::fix(&app.session, toast.code, failed));
        let zone = || toast.unzoned.as_ref().and_then(|(layer, field)| crate::diagnosticlog::zone_fix(&app.session, *layer, field));
        let fix = fix.or_else(zone);
        // Keyed by the notice, not the slot, so a selection stays with its text as toasts come and go.
        let id = egui::Id::unique(("toast", toast.id));
        // Its height when last drawn (a one-line toast's before it is measured): an older one that
        // wouldn't fit below the top waits for room, as the window would push it down over the rest.
        let height = egui::AreaState::load(ctx, id).and_then(|a| a.size).map_or(44.0, |s| s.y);
        if i > 0 && y - height < screen.min.y {
            break;
        }
        let mut details_open = false;
        let shown = egui::Area::new(id)
            .pivot(egui::Align2::LEFT_BOTTOM)
            .fixed_pos(pos2(right - width - 24.0, y))
            .constrain_to(egui::Rect::from_min_max(screen.min, pos2(screen.max.x, y)))
            .order(order)
            // egui takes the change of order for a new area: faded in, it would blink with each menu.
            .fade_in(false)
            .show(ctx, |ui| {
                // A bottom-anchored area's previous size must not cap an expanding disclosure.
                ui.set_max_height((y - screen.min.y).max(48.0));
                egui::Frame::NONE
                    .fill(t.menu)
                    .stroke(Stroke::new(1.0, if toast.error { t.red } else { t.border_strong }))
                    .corner_radius(CornerRadius::same(8))
                    .shadow(egui::Shadow { offset: [0, 4], blur: 14, spread: 0, color: t.shadow })
                    .inner_margin(egui::Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        ui.set_width(width);
                        egui::ScrollArea::vertical()
                            .id_salt(("toast_content", toast.id))
                            .max_height((y - screen.min.y - 24.0).max(48.0))
                            .show(ui, |ui| {
                                if has_messages {
                                    let clicked = toast_brief(ui, toast, fix.as_ref(), &t);
                                    if clicked.show {
                                        show_record = toast.record;
                                    }
                                    if clicked.fix {
                                        fixed = fix.clone().map(|fix| (toast.id, fix));
                                    }
                                } else {
                                    // The phone has no attribute table or Layer Properties pane to open.
                                    let fix = fix.as_ref().filter(|fix| !matches!(fix.command, "table.open" | "ui.pane.layerProperties"));
                                    let (open, clicked) = toast_with_details(ui, toast, fix, &t);
                                    details_open = open;
                                    if clicked {
                                        fixed = fix.cloned().map(|fix| (toast.id, fix));
                                    }
                                }
                            });
                    });
            });
        // In each frame, as a dialog clicked meanwhile is raised.
        let layer = shown.response.layer_id;
        match modal {
            Some(modal) => ctx.set_sublayer(modal, layer),
            None if menu_open => ctx.move_to_top(layer),
            None => {}
        }
        // Closing starts a fresh lifetime, independently of hovering and animation.
        if toast.details_open || details_open || shown.response.contains_pointer() {
            toast.at = now;
        }
        toast.details_open = details_open;
        y = shown.response.rect.min.y - 8.0;
    }
    // A fourth expansion releases the oldest owner, including its retained original text.
    // Ordinary transient notices do not withdraw an expanded message.
    if let Some(oldest) = app.map.toasts.iter().rev().filter(|toast| toast.details_open).nth(KEPT_OPEN - 1).map(|toast| toast.id) {
        app.map.toasts.retain(|toast| !toast.details_open || toast.id >= oldest);
    }
    if app.map.toasts.iter().any(|toast| !toast.details_open) {
        ctx.request_repaint_after(std::time::Duration::from_millis(250));
    }
    if let Some(record) = show_record {
        crate::diagnosticlog::show_record(app, record);
    }
    // Done with once its fix runs; a failure of the fix is said as any command's is.
    if let Some((id, fix)) = fixed {
        app.map.toasts.retain(|toast| toast.id != id);
        // The Project page would cover the pane.
        if fix.command == "ui.pane.layerProperties" {
            app.ui.backstage = false;
        }
        let _ = app.run(fix.command, fix.params);
    }
}

#[cfg(test)]
mod tests {
    /// The Keyboard Shortcuts window stays inside a short screen, its title within reach, and its
    /// list scrolls to the last row (#6157). A tall screen shows the whole list at once.
    #[test]
    fn the_shortcuts_window_fits_the_screen_and_scrolls() {
        use egui_kittest::kittest::Queryable;
        for height in [650.0, 1600.0] {
            let mut app = crate::RustGisApp::with_sample();
            app.ui.shortcuts = true;
            let mut h = egui_kittest::Harness::builder()
                .with_size(egui::vec2(1366.0, height))
                .build_ui_state(|ui, app: &mut crate::RustGisApp| super::about(app, &ui.ctx().clone()), app);
            h.run_steps(4);
            let window = h.ctx.memory(|m| m.area_rect(egui::Id::unique(Some("Keyboard Shortcuts")))).unwrap();
            assert!(window.top() >= 0.0 && window.bottom() <= height, "{height}: {window:?}");
            let last = "Zoom in · finish a sketch";
            let shown = h.get_by_label(last).rect().bottom() <= window.bottom();
            assert_eq!(shown, height > 650.0, "{height}: the last row");
            h.hover_at(window.center());
            h.event(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                source: egui::MouseWheelSource::Wheel,
                delta: egui::vec2(0.0, -5000.0),
                phase: egui::TouchPhase::Move,
                modifiers: egui::Modifiers::NONE,
            });
            h.run_steps(30);
            let row = h.get_by_label(last).rect();
            assert!(window.contains_rect(row), "{height}: {row:?} in {window:?}");
        }
    }

    /// Ctrl+A is a standalone table's while its table is the pane in use, a layout open or not;
    /// elsewhere a layout still leaves the key alone, and so does typing.
    #[test]
    fn select_all_reaches_a_standalone_table_while_a_layout_is_open() {
        use crate::inuse::Pane;
        let mut app = crate::RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let added = app.run("layer.addDataText", serde_json::json!({"fileName": "sites.csv", "text": "Name\nEcho\n"})).unwrap();
        app.session.table_standalone = added["id"].as_u64().and_then(|t| u32::try_from(t).ok());
        app.run("layout.new", serde_json::json!({"name": "Sheet"})).unwrap();
        assert!(app.session.active_layout.is_some());
        assert!(!super::select_all_left_alone(&app, Pane::Table, false), "the table's rows");
        assert!(super::select_all_left_alone(&app, Pane::Table, true), "text being typed keeps the key");
        assert!(super::select_all_left_alone(&app, Pane::View, false), "the layout's, elsewhere");
    }

    use super::*;

    /// A command and the Workflows section it opens are one extension's or no extension's, so
    /// Command Search never offers a command whose section is refused, nor hides one whose isn't.
    #[test]
    fn a_command_and_its_workflows_section_are_in_one_extension() {
        let app = RustGisApp::with_sample();
        let mut seen = 0;
        for c in &app.session.registry.commands {
            let Some(SearchAction::Workflow(section)) = search_action(c.id) else { continue };
            let owner = rustgis_engine::extensions::owner(c.id).map(|e| e.id);
            assert_eq!(owner, crate::analysispane::section_extension(section), "{} and {section}", c.id);
            seen += 1;
        }
        assert!(seen > 20, "{seen}");
    }

    #[test]
    fn command_search_matches_localized_labels_and_locations() {
        let app = RustGisApp::with_sample();
        let new_project = app.session.registry.get("project.new").unwrap();
        let zoom_in = app.session.registry.get("map.zoomIn").unwrap();
        let previous = crate::i18n::current();
        crate::i18n::set_current(crate::i18n::lang_from_tag("zh").unwrap());
        let labels = ["新建工程", "new project", "project.new"]
            .map(|query| command_matches(new_project.id, new_project.label, new_project.location, query));
        let location = command_matches(zoom_in.id, zoom_in.label, zoom_in.location, "主页 › 导航");
        crate::i18n::set_current(previous);
        assert_eq!(labels, [true; 3]);
        assert!(location, "the Zoom In command is searchable by its translated ribbon location");
    }

    #[test]
    fn command_search_matches_mixed_direction_labels_in_logical_order() {
        let app = RustGisApp::with_sample();
        let add_postgis = app.session.registry.get("pg.addLayer").unwrap();
        let previous = crate::i18n::current();
        crate::i18n::set_current(crate::i18n::lang_from_tag("fa").unwrap());
        let query = "افزودن لایه postgis";
        let matches = command_matches(add_postgis.id, add_postgis.label, add_postgis.location, query);
        let display_matches = tl!(add_postgis.label).to_lowercase().contains(query);
        crate::i18n::set_current(previous);
        assert!(!display_matches, "the display label reverses the Latin run");
        assert!(matches, "the typed label matches in logical order");
    }

    #[test]
    fn command_search_matches_ui_command_id_and_location() {
        use egui_kittest::kittest::Queryable;

        let lang = crate::i18n::lang_from_tag("zh").unwrap();
        // This test checks accessibility labels and works on runners without Chinese fonts.
        let mut h = egui_kittest::Harness::builder().allow_missing_glyphs().with_size(vec2(800.0, 600.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                let previous = crate::i18n::current();
                crate::i18n::set_current(lang);
                command_search(app, ui.ctx());
                crate::i18n::set_current(previous);
            },
            RustGisApp::with_sample(),
        );
        // The label contains neither the stable ID nor the full ribbon location.
        for query in ["UI.DatumGrids", "Settings › Datum Grids", "设置 › 基准转换格网"] {
            h.state_mut().ui.command_search = Some(query.into());
            h.run_steps(3);
            h.get_by_label_contains("开关基准转换格网下载");
        }
    }

    /// #6159: a query nothing matches says so instead of leaving the box blank.
    #[test]
    fn command_search_says_when_nothing_matches() {
        use egui_kittest::kittest::Queryable;

        let mut h = egui_kittest::Harness::builder()
            .with_size(vec2(800.0, 600.0))
            .build_ui_state(|ui, app: &mut RustGisApp| command_search(app, ui.ctx()), RustGisApp::with_sample());
        for (query, says) in [("chatbot", true), ("zoom in", false), ("", false)] {
            h.state_mut().ui.command_search = Some(query.into());
            h.run_steps(3);
            assert_eq!(h.query_by_label("No command matches").is_some(), says, "{query:?}");
        }
    }

    #[test]
    fn step_row_stops_at_the_ends() {
        assert_eq!(step_row(0, 3, true, false), 1);
        assert_eq!(step_row(2, 3, true, false), 2, "Down stops at the last row");
        assert_eq!(step_row(0, 3, false, true), 0, "Up stops at the first row");
        assert_eq!(step_row(5, 3, false, false), 2, "a shorter list keeps the row in it");
        assert_eq!(step_row(0, 0, true, false), 0, "no rows");
        assert_eq!(step_row(1, 3, true, true), 1, "both arrows at once cancel out");
    }

    /// Up and Down pick a row in Command Search and Enter runs the picked row, not always the first.
    #[test]
    fn command_search_arrows_pick_the_row_enter_runs() {
        use crate::RightPane;
        // The query matches two UI commands by id, in this order: Labeling, then Layer Properties.
        let cases: [(&[Key], RightPane); 4] = [
            (&[], RightPane::Labeling),
            (&[Key::ArrowDown], RightPane::LayerProperties),
            (&[Key::ArrowDown, Key::ArrowDown, Key::ArrowDown], RightPane::LayerProperties),
            (&[Key::ArrowDown, Key::ArrowUp], RightPane::Labeling),
        ];
        for (keys, pane) in cases {
            let mut app = RustGisApp::with_sample();
            app.session.run("layer.select", &json!({"layer": "Cities"})).unwrap();
            app.ui.command_search = Some("ui.pane.la".into());
            let mut h = egui_kittest::Harness::builder()
                .with_size(vec2(800.0, 600.0))
                .build_ui_state(|ui, app: &mut RustGisApp| command_search(app, ui.ctx()), app);
            h.run();
            for &key in keys {
                h.key_press(key);
                h.run();
                assert!(h.state().ui.command_search.is_some(), "{keys:?}: an arrow keeps the palette open");
            }
            h.key_press(Key::Enter);
            h.run();
            assert!(h.state().ui.command_search.is_none(), "{keys:?}: Enter closes the palette");
            assert_eq!(h.state().ui.right, Some(pane), "{keys:?}");
        }
    }

    /// #5529: the grey location, shortcut and number key on the highlighted row are hard to read
    /// on the selection's bar.
    #[test]
    fn command_searchs_highlighted_row_is_in_the_normal_colour() {
        use egui_kittest::kittest::Queryable;
        for dark in [false, true] {
            let mut app = RustGisApp::with_sample();
            app.session.run("layer.select", &json!({"layer": "Cities"})).unwrap();
            app.run("ui.theme", json!({"dark": dark})).unwrap();
            app.ui.command_search = Some("ui.pane.la".into());
            let mut h = egui_kittest::Harness::builder().with_size(vec2(800.0, 600.0)).build_ui_state(
                |ui, app: &mut RustGisApp| {
                    let ctx = ui.ctx().clone();
                    app.logic(&ctx);
                    command_search(app, &ctx);
                },
                app,
            );
            h.run();
            let t = Tokens::get(&h.ctx);
            let visuals = h.ctx.global_style().visuals.clone();
            assert_eq!((t.dark, visuals.dark_mode), (dark, dark));
            // The location and number key of the row the `n`th number key runs.
            let inks = |n: usize| {
                let number = h.ctx.format_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, NUMBER_KEYS[n]));
                let all = crate::widgets::text_inks(h.output(), egui::Rect::EVERYTHING);
                assert!(all.iter().any(|(s, _)| *s == number), "{all:?}");
                let row = h.get_by_label_contains(["Labeling", "Layer Properties"][n]).rect();
                let row = crate::widgets::text_inks(h.output(), row);
                // After the label: the location (with its shortcut), then the number key.
                assert_eq!(row.len(), 3, "{row:?}");
                assert_eq!(row[2].0, number);
                [row[1].1, row[2].1]
            };
            assert_eq!(inks(1), [visuals.weak_text_color(), t.text_dim], "not highlighted, dark: {dark}");
            assert_eq!(inks(0), [t.text, t.text], "highlighted, dark: {dark}");
        }
    }

    #[test]
    fn command_search_opens_and_focuses_the_script_pane() {
        use crate::RightPane;

        let mut app = RustGisApp::with_sample();
        app.ui.command_search = Some("Script".into());
        let mut h = egui_kittest::Harness::builder().with_size(vec2(800.0, 600.0)).build_ui_state(
            |ui, app: &mut RustGisApp| {
                if app.ui.right == Some(RightPane::Script) {
                    crate::analysispane::script_pane(app, ui, &Tokens::light());
                }
                command_search(app, ui.ctx());
            },
            app,
        );
        h.run();
        h.key_press(Key::Enter);
        h.run_steps(2);
        assert_eq!(h.state().ui.right, Some(RightPane::Script));
        assert!(h.ctx.memory(|m| m.has_focus(egui::Id::unique("script_text"))));
    }

    /// New Report, New Presentation and New Notebook from Command Search open what they make in
    /// its pane, as their buttons do (#6192).
    #[test]
    fn command_search_opens_the_pane_of_the_item_it_makes() {
        use crate::RightPane;

        for (typed, pane) in
            [("report.new", RightPane::Report), ("presentation.new", RightPane::Presentation), ("notebook.new", RightPane::Notebook)]
        {
            let mut app = RustGisApp::with_sample();
            app.ui.command_search = Some(typed.into());
            let mut h = egui_kittest::Harness::builder()
                .with_size(vec2(800.0, 600.0))
                .build_ui_state(|ui, app: &mut RustGisApp| command_search(app, ui.ctx()), app);
            h.run();
            h.key_press(Key::Enter);
            h.run_steps(2);
            let project = &h.state().session.project;
            assert_eq!(project.reports.len() + project.presentations.len() + project.notebooks.len(), 1, "{typed}: made once");
            assert_eq!(h.state().ui.right, Some(pane), "{typed}");
        }
    }

    /// Command Search closed with a row picked and opened again on the next pass starts from the
    /// first row: Enter runs it, not the row picked before.
    #[test]
    fn command_search_opened_again_starts_from_the_first_row() {
        use crate::RightPane;
        let mut app = RustGisApp::with_sample();
        app.session.run("layer.select", &json!({"layer": "Cities"})).unwrap();
        app.ui.command_search = Some("ui.pane.la".into());
        let mut h = egui_kittest::Harness::builder()
            .with_size(vec2(800.0, 600.0))
            .build_ui_state(|ui, app: &mut RustGisApp| command_search(app, ui.ctx()), app);
        h.run();
        h.key_press(Key::ArrowDown);
        h.run();
        h.key_press(Key::Escape);
        h.step();
        assert!(h.state().ui.command_search.is_none(), "Escape closes the palette");
        // The picked row is forgotten as it closes: a palette opened again in the very next pass
        // (a harness step runs two) would otherwise take it back.
        let kept: Option<SearchCursor> = h.ctx.data(|d| d.get_temp(egui::Id::unique("command_search_cursor")));
        assert!(kept.is_none(), "the picked row is kept after closing: {:?}", kept.map(|c| c.row));
        h.state_mut().ui.command_search = Some("ui.pane.la".into());
        h.key_press(Key::Enter);
        h.step();
        h.run();
        assert_eq!(h.state().ui.right, Some(RightPane::Labeling), "the first row runs");
    }

    /// An arrow held in the attribute table, then the table closed: the key's repeats are no
    /// pane's, so Command Search, opened while it is still held, keeps its row (#4048).
    #[test]
    fn an_arrow_held_in_a_closed_table_leaves_command_searchs_row() {
        let mut app = RustGisApp::with_sample();
        app.ui.right_open.clear();
        app.ui.right = None;
        app.session.table_layer = app.session.map().layer_by_name("Cities").map(|l| l.id);
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).with_max_steps(64).with_step_dt(0.25).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(6);
        crate::inuse::use_for_tests(h.state_mut(), crate::inuse::Pane::Table);
        h.key_down(Key::ArrowDown);
        h.run_steps(2);
        h.state_mut().session.table_layer = None;
        h.run_steps(2);
        h.state_mut().ui.command_search = Some(String::new());
        h.run_steps(3);
        let row = |h: &egui_kittest::Harness<'static, RustGisApp>| {
            h.ctx.data(|d| d.get_temp::<SearchCursor>(egui::Id::unique("command_search_cursor"))).map(|c| c.row)
        };
        let before = row(&h);
        // Still held: a repeat.
        h.key_down(Key::ArrowDown);
        h.run_steps(2);
        assert_eq!(row(&h), before, "the repeat of a key held in the closed table");
        h.key_up(Key::ArrowDown);
        h.run_steps(2);
        h.key_press(Key::ArrowDown);
        h.run_steps(2);
        assert_ne!(row(&h), before, "pressed again, it moves");
    }

    /// Backspace held in the attribute table, then the table closed: Command Search's text field,
    /// focused since, isn't given its repeats; pressed again, the key is the field's.
    #[test]
    fn backspace_held_in_a_closed_table_leaves_command_searchs_text() {
        let mut app = RustGisApp::with_sample();
        app.ui.right_open.clear();
        app.ui.right = None;
        app.session.table_layer = app.session.map().layer_by_name("Cities").map(|l| l.id);
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).with_max_steps(64).with_step_dt(0.25).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(6);
        crate::inuse::use_for_tests(h.state_mut(), crate::inuse::Pane::Table);
        h.key_down(Key::Backspace);
        h.run_steps(2);
        h.state_mut().session.table_layer = None;
        h.run_steps(2);
        h.state_mut().ui.command_search = Some("buffer".into());
        h.run_steps(3);
        // Still held: a repeat.
        h.key_down(Key::Backspace);
        h.run_steps(2);
        assert_eq!(h.state().ui.command_search.as_deref(), Some("buffer"), "the repeat of a key held in the closed table");
        h.key_up(Key::Backspace);
        h.run_steps(2);
        h.key_press(Key::Backspace);
        h.run_steps(2);
        assert_eq!(h.state().ui.command_search.as_deref(), Some("buffe"), "pressed again, it is the field's");
    }

    /// Ctrl (⌘) with a digit runs that row of Command Search; one past the list does nothing.
    #[test]
    fn command_search_number_keys_run_their_row() {
        use crate::RightPane;
        // The query matches two UI commands by id, in this order: Labeling, then Layer Properties.
        for (key, pane) in [(Key::Num1, Some(RightPane::Labeling)), (Key::Num2, Some(RightPane::LayerProperties)), (Key::Num3, None)] {
            let mut app = RustGisApp::with_sample();
            app.session.run("layer.select", &json!({"layer": "Cities"})).unwrap();
            app.ui.command_search = Some("ui.pane.la".into());
            let mut h = egui_kittest::Harness::builder()
                .with_size(vec2(800.0, 600.0))
                .build_ui_state(|ui, app: &mut RustGisApp| command_search(app, ui.ctx()), app);
            h.run();
            h.key_press_modifiers(Modifiers::COMMAND, key);
            h.run();
            assert_eq!(h.state().ui.command_search.is_none(), pane.is_some(), "{key:?}: a row run closes the palette");
            if pane.is_some() {
                assert_eq!(h.state().ui.right, pane, "{key:?}");
            }
        }
    }

    /// In a browser, Command Search keeps ⌘1 … ⌘0 from switching tabs, only while it is open.
    #[test]
    fn the_browser_number_keys_are_command_searchs_while_it_is_open() {
        let mut app = RustGisApp::with_sample();
        let closed = app.shortcuts_fingerprint();
        let takes_one = |app: &RustGisApp| RustGisApp::takes_browser_key(&app.command_keys(), "1", "Digit1", true, false, false);
        assert!(!takes_one(&app), "closed: ⌘1 is the browser's");
        app.ui.command_search = Some(String::new());
        assert!(takes_one(&app), "open: ⌘1 runs the first row");
        assert_ne!(app.shortcuts_fingerprint(), closed, "the web app rebuilds its keys when the palette opens");
    }

    /// A command's own failure says what failed and what it left, and offers the fix its code has,
    /// bound to the layer it was run on; a failure with nothing known says neither.
    #[test]
    fn a_failed_command_says_what_it_left_and_offers_its_fix() {
        use rustgis_engine::data::cmd_error::Outcome;
        let mut app = RustGisApp::with_sample();
        let cities = app.session.map().layer_by_name("Cities").map(|layer| layer.id);
        app.run("select.byAttributes", json!({"layer": "Cities", "where": "nofield > 3"})).unwrap_err();
        app.run("bookmark.go", json!({"name": "Nowhere"})).unwrap_err();
        toast_new_notices(&mut app, 0.0);
        let [field, uncoded] = &app.map.toasts[..] else { panic!("two toasts") };
        assert_eq!(field.title.as_deref(), Some("Couldn't run Select By Attributes on Cities."));
        assert_eq!(field.failed.as_ref().map(|failed| failed.outcome), Some(Outcome::Unchanged));
        let fix = field.failed.as_ref().and_then(|failed| crate::diagnosticlog::fix(&app.session, field.code, failed));
        assert_eq!(fix.map(|fix| (fix.command, fix.params)), Some(("table.open", json!({"layer": cities}))));
        assert_eq!(uncoded.title.as_deref(), Some("Couldn't run Go To Bookmark."));
        let failed = uncoded.failed.as_ref().unwrap();
        assert_eq!((uncoded.code, crate::diagnosticlog::outcome_line(failed.outcome)), (None, None));
        assert_eq!(crate::diagnosticlog::fix(&app.session, uncoded.code, failed), None);
    }

    /// #6289: Undo and a refusal name `map.projection` for what it changes, whichever projection
    /// was picked, while command search and shortcuts keep the Globe button's name for running it.
    #[test]
    fn a_projection_change_is_not_named_globe() {
        use egui_kittest::kittest::Queryable;

        let mut app = RustGisApp::with_sample();
        app.run("map.projection", json!({"type": "robinson"})).unwrap();
        assert_eq!(app.session.undo_label(), Some("Projection"));
        app.run("map.projection", json!({"type": "nowhere"})).unwrap_err();
        toast_new_notices(&mut app, 0.0);
        let titles: Vec<_> = app.map.toasts.iter().filter_map(|toast| toast.title.as_deref()).collect();
        assert!(titles.contains(&"Couldn't run Projection."), "{titles:?}");
        assert_eq!(crate::keymap::label(&app, "map.projection", &json!({})), "Globe");
        assert_eq!(crate::keymap::label(&app, "map.projection", &json!({"type": "robinson"})), "Projection");

        let mut h = egui_kittest::Harness::builder()
            .with_size(vec2(800.0, 600.0))
            .build_ui_state(|ui, app: &mut RustGisApp| command_search(app, ui.ctx()), app);
        for query in ["globe", "map.projection"] {
            h.state_mut().ui.command_search = Some(query.into());
            h.run_steps(3);
            assert!(h.query_by_label_contains("Globe").is_some(), "{query:?}");
        }
    }

    /// A tool's failure is named by its tool, in the toast's heading and in the status bar's line;
    /// a few common commands say a verb of their own, and Add Data names the file it was given,
    /// unless the cause under the heading already does.
    #[test]
    fn a_failure_heading_names_the_tool_or_says_its_own_verb() {
        let mut app = RustGisApp::with_sample();
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("parcels.geojson");
        let unreadable = dir.path().join("roads.geojson");
        std::fs::write(&unreadable, "not geojson").unwrap();
        app.run("gp.run", json!({"tool": "buffer", "params": {"input": "Cities", "distance": "x"}})).unwrap_err();
        app.run("layer.addData", json!({"path": missing})).unwrap_err();
        app.run("layer.addData", json!({"path": unreadable})).unwrap_err();
        app.run("project.open", json!({"path": dir.path().join("site.rgis")})).unwrap_err();
        toast_new_notices(&mut app, 0.0);
        let errors: Vec<_> = app.map.toasts.iter().filter(|toast| toast.error).collect();
        let titles: Vec<_> = errors.iter().map(|toast| toast.title.as_deref()).collect();
        // Each cause here names its file ("Couldn't find parcels.geojson."), so the heading doesn't.
        assert_eq!(
            titles,
            [
                Some("Couldn't run Buffer on Cities."),
                Some("Couldn't add data."),
                Some("Couldn't add data."),
                Some("Couldn't open the project.")
            ]
        );
        // A cause that doesn't name the file leaves it to the heading.
        let roads = errors.get(2).and_then(|toast| toast.failed.as_ref()).unwrap();
        assert_eq!(roads.file.as_deref(), Some("roads.geojson"));
        let heading = crate::diagnosticlog::failure_heading(&app.session, "layer.addData", roads, "expected ident at line 1");
        assert_eq!(heading, "Couldn't add roads.geojson.");
        // Another file whose name holds this one's doesn't name it.
        let heading = crate::diagnosticlog::failure_heading(&app.session, "layer.addData", roads, "Couldn't find old_roads.geojson.");
        assert_eq!(heading, "Couldn't add roads.geojson.");
        let heading = crate::diagnosticlog::failure_heading(&app.session, "layer.addData", roads, "Couldn't find roads.geojson.bak");
        assert_eq!(heading, "Couldn't add roads.geojson.");
        let tool = app.session.notices.iter().find(|notice| notice.command() == Some("gp.run")).unwrap();
        assert_eq!(notice_brief(&app, tool).and_then(|(title, _)| title).as_deref(), Some("Buffer"));
    }

    /// A tool run on its thread that fails as it lands says its tool and the layer it was run on,
    /// not "Finish Tool Run", and that nothing was changed.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_background_tool_failure_names_its_tool() {
        use rustgis_engine::data::cmd_error::Outcome;
        let mut app = RustGisApp::with_sample();
        let run = rustgis_engine::cmd::gp::tool_start(&mut app.session, "buffer", &json!({"input": "Cities", "distance": 10})).unwrap();
        let id = run.id;
        // Stopped on its thread, so its result is an error that lands as gp.finish.
        let control = rustgis_engine::analysis::control::Control::stoppable();
        control.cancel();
        let done = run.run(&control);
        rustgis_engine::cmd::gp::tool_complete(&mut app.session, id, done).unwrap();
        app.finish_gp(id, None).unwrap_err();
        toast_new_notices(&mut app, 0.0);
        let toast = app.map.toasts.iter().find(|toast| toast.error).unwrap();
        assert_eq!(toast.title.as_deref(), Some("Couldn't run Buffer on Cities."));
        assert_eq!(toast.failed.as_ref().map(|failed| failed.outcome), Some(Outcome::Unchanged));
        // Messages › History heads its run with the tool and its input too, not "Finish Tool Run".
        let record = app.session.diagnostics.records().into_iter().find(|record| Some(record.id) == toast.record).unwrap();
        let run = record.run.unwrap();
        assert_eq!((run.command.as_str(), run.tool.as_deref(), run.target.as_deref()), ("gp.finish", Some("Buffer"), Some("Cities")));
    }

    /// The phone's toast says what failed, what it left and its fix, as the desktop's does.
    #[test]
    fn the_phones_failure_toast_says_what_failed_and_offers_its_fix() {
        fn noop(_: &mut RustGisApp, _: &mut egui::Ui) {}
        let mut app = RustGisApp::with_sample();
        app.chrome = Some(noop);
        app.run("edit.enable", json!({"on": false})).unwrap();
        app.run("edit.addPoint", json!({"layer": "Cities", "x": 0, "y": 0})).unwrap_err();
        toast_new_notices(&mut app, 0.0);
        let toast = app.map.toasts.iter().find(|toast| toast.error).unwrap();
        assert_eq!(toast.title.as_deref(), Some("Couldn't run Create Point by Coordinates on Cities."));
        let failed = toast.failed.as_ref().unwrap();
        assert_eq!(crate::diagnosticlog::outcome_line(failed.outcome), Some("Nothing was changed."));
        let fix = crate::diagnosticlog::fix(&app.session, toast.code, failed);
        assert_eq!(fix.map(|fix| fix.command), Some("edit.enable"));
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn background_failure(
        app: RustGisApp,
        mark: u64,
        command: &str,
        title: &str,
        outcome: rustgis_engine::data::cmd_error::Outcome,
        fix: Option<(&str, Value)>,
    ) -> RustGisApp {
        let mut window = egui_kittest::Harness::builder().with_size(vec2(1200.0, 760.0)).build_ui_state(
            |ui, app: &mut RustGisApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
        let end = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while window.state().export_job.is_some() {
            assert!(std::time::Instant::now() < end, "background export for {command} never landed");
            window.step();
            std::thread::yield_now();
        }
        if !window.state().map.toasts.iter().any(|toast| toast.error) {
            window.step();
        }
        let app = window.state();
        let toast = app.map.toasts.iter().find(|toast| toast.error).unwrap_or_else(|| panic!("no failure toast for {command}"));
        assert_eq!(toast.title.as_deref(), Some(title), "{}", toast.text);
        let errors: Vec<_> = app.session.notices_since(mark).iter().filter(|notice| notice.error).collect();
        let [notice] = errors.as_slice() else { panic!("expected one failure from {command}, got {errors:?}") };
        assert_eq!(notice.command(), Some(command));
        let failed = toast.failed.as_ref().unwrap();
        assert_eq!(failed.outcome, outcome, "{}", toast.text);
        let actual_fix = crate::diagnosticlog::fix(&app.session, toast.code, failed);
        assert_eq!(actual_fix.as_ref().map(|f| (f.command, f.params.clone())), fix);
        let record = app.session.diagnostics.records().into_iter().find(|record| Some(record.id) == notice.record()).unwrap();
        assert_eq!((record.failed.as_ref(), record.source.as_str()), (Some(failed), command));
        window.into_state()
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn background_save_refusal_keeps_the_outcome_and_the_fix() {
        use rustgis_engine::data::cmd_error::Outcome;
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        let mark = app.session.notice_mark();
        app.run("project.save", json!({})).unwrap_err();
        background_failure(app, mark, "project.save", "Couldn't save the project.", Outcome::Unchanged, Some(("ui.saveAs", Value::Null)));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn background_export_failure_keeps_its_original_subject_and_leaves_the_project_alone() {
        use rustgis_engine::data::cmd_error::Outcome;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("no-folder").join("out.geojson");
        let standing = |app: &RustGisApp| (app.session.revision, app.session.undo_depth(), app.session.map().instance_id());
        for (remove, title) in [(false, "Couldn't export Cities."), (true, "Couldn't run Export Features.")] {
            let mut app = RustGisApp::with_sample();
            app.reads_off_frame = true;
            let mark = app.session.notice_mark();
            let started = crate::exportjob::start(&mut app, "share.exportLayer", json!({"layer": "Cities", "path": path})).unwrap();
            assert_eq!(started["started"], "Export Features");
            if remove {
                app.run("layer.remove", json!({"layer": "Cities"})).unwrap();
            }
            let before = standing(&app);
            let app = background_failure(app, mark, "share.exportLayer", title, Outcome::ProjectUnchanged, None);
            assert_eq!(standing(&app), before, "landing the failed worker must leave the project alone");
            let failed = app.map.toasts.iter().find_map(|toast| toast.failed.as_ref()).unwrap();
            assert_eq!(crate::diagnosticlog::outcome_line(failed.outcome), Some("The project wasn't changed."));
        }
    }

    /// The notice that date-times were saved as UTC has Set Time Zone…, which opens the layer's
    /// Time tab; it goes once the field has a zone, the layer is gone, and on the phone.
    #[test]
    fn a_notice_of_date_times_taken_as_utc_sets_a_time_zone() {
        use egui_kittest::kittest::Queryable;
        use rustgis_engine::data::{Dataset, Field, FieldType, GeometryType, Zone};
        let mut app = RustGisApp::with_sample();
        let layer =
            app.session.map_mut().add_dataset(Dataset::new("Log", GeometryType::Point, vec![Field::new("seen", FieldType::DateTime)]));
        let instance = app.session.map().layer(layer).unwrap().instance_id();
        let mut h = egui_kittest::Harness::builder()
            .with_size(vec2(1000.0, 700.0))
            .build_ui_state(|ui, app: &mut RustGisApp| super::notices(app, ui.ctx()), app);
        h.run();
        let say = |h: &mut egui_kittest::Harness<'static, RustGisApp>| {
            h.state_mut().map.toasts.clear();
            h.state_mut().session.notify("date-times taken as UTC", false);
            h.run_steps(1);
            h.state_mut().map.toasts.last_mut().unwrap().unzoned = Some((instance, "seen".into()));
            h.run_steps(2);
        };
        say(&mut h);
        h.state_mut().ui.backstage = true;
        h.get_by_label("Set Time Zone…").click();
        h.run_steps(2);
        assert!(!h.state().ui.backstage, "the Project page doesn't cover it");
        assert_eq!(h.state().ui.right, Some(crate::RightPane::LayerProperties));
        assert_eq!(h.state().session.active_layer, Some(layer));

        h.state_mut().chrome = Some(|_, _| {});
        say(&mut h);
        h.get_by_label("date-times taken as UTC");
        assert!(h.query_by_label("Set Time Zone…").is_none(), "the phone has no such pane");
        h.state_mut().chrome = None;
        h.state_mut().session.map_mut().layer_mut(layer).unwrap().dataset.fields[0].zone = Zone::find("Asia/Tokyo");
        say(&mut h);
        assert!(h.query_by_label("Set Time Zone…").is_none(), "one is set");
        h.state_mut().session.map_mut().layer_mut(layer).unwrap().dataset.fields[0].zone = None;
        say(&mut h);
        h.get_by_label("Set Time Zone…");
        h.state_mut().run("layer.remove", json!({"layer": layer})).unwrap();
        say(&mut h);
        assert!(h.query_by_label("Set Time Zone…").is_none(), "the layer is gone");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn busy_export_picker_keeps_its_refusal_in_the_dialog() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = RustGisApp::with_sample();
        crate::exportjob::start(&mut app, "share.exportLayer", json!({"layer": "Cities", "path": dir.path().join("first.geojson")}))
            .unwrap();
        app.run("ui.dialog", json!({"name": "exportLayer"})).unwrap();
        let mark = app.session.notice_mark();
        crate::dialogs::PICKED.with(|picked| *picked.borrow_mut() = Some(dir.path().join("second.geojson").display().to_string()));
        app.run("ui.exportLayer", json!({"format": "geojson"})).unwrap();

        assert_eq!(app.dialogs.open, Some("exportLayer"));
        assert!(app.dialogs.error.as_deref().is_some_and(|error| error.contains("Export Features is still running")));
        assert!(app.session.notices_since(mark).iter().all(|notice| !notice.error));
        toast_new_notices(&mut app, 0.0);
        assert!(app.map.toasts.iter().all(|toast| !toast.error));
        crate::exportjob::stop(&mut app, std::time::Duration::from_secs(5));
    }

    /// Fixes stay bound to the map, layer incarnation and project state that failed: switching maps
    /// suppresses Turn On Editing, layer-specific NothingSelected opens Select By Attributes on that
    /// layer, Undo + slot reuse suppresses the old layer's fix, and saving or switching projects
    /// suppresses Save As….
    #[test]
    fn failure_fixes_stay_bound_to_the_failed_map_and_layer_incarnation() {
        use rustgis_engine::data::error::ErrorCode;
        let mut app = RustGisApp::with_sample();

        // 1. EditingDisabled is bound to the map where it failed.
        let first_map = app.session.map().name.clone();
        app.run("edit.enable", json!({"on": false})).unwrap();
        app.run("edit.addPoint", json!({"x": 0.0, "y": 0.0})).unwrap_err();
        let editing_failed = app.session.notices.iter().rev().find(|n| n.error).and_then(|n| n.failed()).cloned().unwrap();
        assert_eq!(
            crate::diagnosticlog::fix(&app.session, Some(ErrorCode::EditingDisabled), &editing_failed).map(|f| f.command),
            Some("edit.enable")
        );
        app.run("map.new", json!({"name": "Other"})).unwrap();
        app.run("edit.enable", json!({"on": false})).unwrap();
        assert_eq!(crate::diagnosticlog::fix(&app.session, Some(ErrorCode::EditingDisabled), &editing_failed), None);
        app.run("map.activate", json!({"name": first_map})).unwrap();

        // 2. Layer-specific NothingSelected binds Select By Attributes to the failed layer.
        let cities = app.session.map().layer_by_name("Cities").unwrap().id;
        app.run("select.all", json!({"layer": "Rivers"})).unwrap();
        app.run("layer.select", json!({"layer": "Rivers"})).unwrap();
        app.run("select.layerFromSelection", json!({"layer": "Cities"})).unwrap_err();
        let nothing_failed = app.session.notices.iter().rev().find(|n| n.error).and_then(|n| n.failed()).cloned().unwrap();
        let sba = crate::diagnosticlog::fix(&app.session, Some(ErrorCode::NothingSelected), &nothing_failed).unwrap();
        assert_eq!((sba.command, &sba.params), ("ui.dialog", &json!({"name": "selectByAttributes", "layer": cities})));
        app.run(sba.command, sba.params).unwrap();
        assert_eq!(app.dialogs.open, Some("selectByAttributes"));
        assert_eq!(app.dialogs.layer, "Cities");
        // Withheld once the failed layer has a selection, or when another layer shares its name.
        app.run("select.all", json!({"layer": "Cities"})).unwrap();
        assert_eq!(crate::diagnosticlog::fix(&app.session, Some(ErrorCode::NothingSelected), &nothing_failed), None);
        app.run("select.clear", json!({"layer": "Cities"})).unwrap();
        assert!(crate::diagnosticlog::fix(&app.session, Some(ErrorCode::NothingSelected), &nothing_failed).is_some());
        let dup_geojson = r#"{"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[0,0]},"properties":{}}]}"#;
        app.run("layer.addDataText", json!({"fileName": "dup.geojson", "text": dup_geojson})).unwrap();
        app.run("layer.rename", json!({"layer": "dup", "name": "cities"})).unwrap();
        assert_eq!(crate::diagnosticlog::fix(&app.session, Some(ErrorCode::NothingSelected), &nothing_failed), None);
        app.run("edit.undo", json!({})).unwrap();
        app.run("edit.undo", json!({})).unwrap();

        // 3. Reusing a layer id slot after Undo does not match the replacement incarnation.
        let geojson = r#"{"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[0,0]},"properties":{"a":1}}]}"#;
        app.run("layer.addDataText", json!({"fileName": "first.geojson", "text": geojson})).unwrap();
        let slot_id = app.session.map().layer_by_name("first").unwrap().id;
        app.run("select.byAttributes", json!({"layer": slot_id, "where": "missing > 1"})).unwrap_err();
        let field_failed = app.session.notices.iter().rev().find(|n| n.error).and_then(|n| n.failed()).cloned().unwrap();
        assert!(crate::diagnosticlog::fix(&app.session, Some(ErrorCode::FieldNotFound), &field_failed).is_some());
        assert!(crate::diagnosticlog::fix(&app.session, Some(ErrorCode::RowNotFound), &field_failed).is_some());
        app.run("edit.undo", json!({})).unwrap();
        app.run("layer.addDataText", json!({"fileName": "second.geojson", "text": geojson})).unwrap();
        let replacement = app.session.map().layer_by_name("second").unwrap();
        assert_eq!(replacement.id, slot_id, "Undo restored the slot id");
        assert_eq!(crate::diagnosticlog::fix(&app.session, Some(ErrorCode::FieldNotFound), &field_failed), None);

        // 4. Save As… stays while the same project has no path, and disappears once saved or replaced.
        app.run("project.save", json!({})).unwrap_err();
        let save_failed = app.session.notices.iter().rev().find(|n| n.error).and_then(|n| n.failed()).cloned().unwrap();
        assert_eq!(
            crate::diagnosticlog::fix(&app.session, Some(ErrorCode::ProjectPathRequired), &save_failed).map(|f| f.command),
            Some("ui.saveAs")
        );
        app.session.path = Some(std::path::PathBuf::from("/tmp/saved.rgisx"));
        assert_eq!(crate::diagnosticlog::fix(&app.session, Some(ErrorCode::ProjectPathRequired), &save_failed), None);
        app.session.path = None;
        app.run("project.new", json!({})).unwrap();
        assert_eq!(crate::diagnosticlog::fix(&app.session, Some(ErrorCode::ProjectPathRequired), &save_failed), None);
    }

    /// Command Search's Definition Query opens the Layer Properties pane on its Query tab (#1803),
    /// the dialog it opened being gone.
    #[test]
    fn definition_query_is_found_on_the_query_tab() {
        assert!(matches!(search_action("layer.definitionQuery"), Some(SearchAction::PropertiesTab("query"))));
        let mut app = RustGisApp::with_sample();
        app.session.run("layer.select", &json!({"layer": "Cities"})).unwrap();
        assert!(super::search_disabled(&app, "layer.definitionQuery").is_none(), "offered for a feature layer");
    }

    fn task_harness(app: RustGisApp) -> egui_kittest::Harness<'static, RustGisApp> {
        egui_kittest::Harness::builder().with_size(vec2(1400.0, 900.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        )
    }

    /// A new task, report, presentation or notebook asked for by the user, from Command Search or
    /// with a key of their own, opens its pane on what was made (#6402); a script's opens none.
    #[test]
    fn a_new_item_opens_its_pane() {
        use crate::RightPane;
        for (id, pane) in [
            ("task.new", RightPane::Tasks),
            ("report.new", RightPane::Report),
            ("presentation.new", RightPane::Presentation),
            ("notebook.new", RightPane::Notebook),
        ] {
            let mut app = RustGisApp::with_sample();
            app.session.run("task.new", &json!({"name": "Before", "steps": []})).unwrap();
            app.run(id, Value::Null).unwrap();
            assert_ne!(app.ui.right, Some(pane), "{id} run by a script");
            app.ui.keymap.assign(crate::keymap::Chord::parse("Alt+Shift+K").unwrap(), id, Value::Null);
            let mut h = task_harness(app);
            h.run();
            h.key_press_modifiers(Modifiers::ALT | Modifiers::SHIFT, Key::K);
            h.run();
            let app = h.state();
            assert_eq!(app.ui.right, Some(pane), "{id} run with a key");
            let last = app.session.project.tasks.last().map(|t| t.name.clone());
            assert!(id != "task.new" || Some(&app.ws.task) == last.as_ref(), "the new task is the one shown");
        }
    }

    /// A new task takes the pane from a step that is running, and leaves it to one being edited (#6402).
    #[test]
    fn a_new_task_keeps_the_step_being_edited() {
        let mut app = RustGisApp::with_sample();
        app.run_by_user("task.new", json!({"name": "First", "steps": []})).unwrap();
        #[cfg(not(target_arch = "wasm32"))]
        {
            app.ws.task_run_pending = true;
            app.ws.message = Some(("Running…".into(), false));
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            crate::workspacepanes::show_task(&mut app, "First");
            assert!(app.ws.task_run_pending);
        }
        let steps = json!([{"title": "Title", "command": "map.zoomFull", "params": {}}]);
        app.run_by_user("task.new", json!({"name": "Second", "steps": steps})).unwrap();
        assert_eq!((app.ws.task.as_str(), &app.ws.message), ("Second", &None));
        #[cfg(not(target_arch = "wasm32"))]
        assert!(!app.ws.task_run_pending);

        use egui::accesskit::Role;
        use egui_kittest::kittest::{NodeT, Queryable};
        app.ui.keymap.assign(crate::keymap::Chord::parse("Ctrl+Shift+K").unwrap(), "task.new", json!({"name": "Third", "steps": []}));
        let mut h = task_harness(app);
        h.run();
        let ribbon_edit = h.get_by_role_and_label(Role::Button, "Edit").accesskit_node().id();
        h.get_by_role_and_label(Role::CheckBox, "Edit Steps").click();
        h.run();
        h.query_all_by_role_and_label(Role::Button, "Edit").find(|n| n.accesskit_node().id() != ribbon_edit).unwrap().click();
        h.run();
        h.get_by_role(Role::MultilineTextInput).click();
        h.run();
        h.get_by_role(Role::MultilineTextInput).type_text("Typed");
        h.run();
        assert_eq!(h.get_by_role(Role::MultilineTextInput).value().as_deref(), Some("Typed"));
        h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::K);
        h.run();
        h.step();
        assert_eq!(h.get_by_role(Role::MultilineTextInput).value().as_deref(), Some("Typed"));
        let app = h.state();
        assert_eq!(app.ws.task, "Second");
        assert!(app.session.notices.last().unwrap().text.contains("Created Third"));
        assert_eq!(app.ui.right, Some(crate::RightPane::Tasks));

        let app = h.state_mut();
        app.run("task.remove", json!({"task": "Second"})).unwrap();
        assert!(app.ws.task_edit.is_none());
        assert!(app.session.notices.last().unwrap().text.contains("discarded"));
        app.run_by_user("task.new", json!({"name": "Second", "steps": []})).unwrap();
        assert_eq!(app.ws.task, "Second");
        assert_eq!(app.ws.task_step, 0);
        assert!(app.ws.task_edit.is_none());
    }

    /// Command Search's Mosaic Rasters opens its Workflows section (#2907) rather than being greyed
    /// for the inputs it needs.
    #[test]
    fn mosaic_rasters_opens_its_section() {
        assert!(matches!(search_action("raster.mosaic"), Some(SearchAction::Workflow("mosaic"))));
        assert!(super::search_disabled(&RustGisApp::with_sample(), "raster.mosaic").is_none());
    }

    /// A Persian notice is kept in logical order and shown in display form, as before.
    #[test]
    fn a_right_to_left_notice_is_painted_in_display_form() {
        crate::i18n::set_current(crate::i18n::Lang::from_code("fa").unwrap());
        let args = &[("names", "GeoPackage 42")];
        let (shown, text) = (crate::i18n::fmt("Added: {names}", args), crate::i18n::fmt_raw("Added: {names}", args));
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        app.session.notify(shown.clone(), false);
        let notice = app.session.notices.last().unwrap();
        let (stored, painted) = (notice.text.clone(), notice_text(notice));
        crate::i18n::set_current(crate::i18n::Lang::EN);
        assert_eq!(stored, text);
        assert_eq!(painted, shown);
    }

    #[test]
    fn expanded_toasts_poll_only_when_expiry_is_needed() {
        use egui_kittest::kittest::Queryable;
        use std::time::Duration;
        let mut app = RustGisApp::with_sample();
        // The phone's toasts have the details.
        app.chrome = Some(|_, _| {});
        app.session.notify("[error.invalid-expression] Missing a closing parenthesis.\n\nOriginal expression: (1", true);
        // A collapse frame longer than the disclosure animation still starts a fresh lifetime.
        let mut h = egui_kittest::Harness::builder()
            .with_step_dt(0.25)
            .with_size(vec2(1000.0, 700.0))
            .build_ui_state(|ui, app: &mut RustGisApp| super::notices(app, ui.ctx()), app);
        h.run();
        h.get_by_label("Technical details").click();
        h.run();
        h.remove_cursor();
        h.run_steps(5);
        let delay = |h: &egui_kittest::Harness<'_, RustGisApp>| h.output().viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        assert_eq!(delay(&h), Duration::MAX, "expanded details need no expiry polling");
        h.state_mut().session.notify("A timed notice", false);
        h.run_steps(5);
        assert!(delay(&h) <= Duration::from_millis(250), "ordinary toast still expires");
        h.input_mut().time = Some(h.ctx.input(|i| i.time) + 10.0);
        h.run_steps(5);
        assert_eq!(delay(&h), Duration::MAX, "only the expanded toast remains");
        h.get_by_label("Technical details").focus();
        h.run();
        h.remove_cursor();
        h.run_steps(5);
        assert!(h.ctx.input(|i| i.pointer.hover_pos()).is_none());
        let idle = h.ctx.input(|i| i.time) + 10.0;
        h.input_mut().time = Some(idle);
        h.key_press(egui::Key::Space);
        h.run();
        assert_eq!(h.state().map.toasts.len(), 1, "keyboard collapse retains the toast");
        let toast = &h.state().map.toasts[0];
        assert!(!toast.details_open, "Space really collapsed the focused disclosure");
        assert!(toast.at >= idle, "leaving the expanded state starts a fresh timed lifetime");
        assert!(h.ctx.input(|i| i.pointer.hover_pos()).is_none());
        assert!(delay(&h) <= Duration::from_millis(250), "collapse restarts expiry polling");
        h.input_mut().time = Some(h.ctx.input(|i| i.time) + 1.0);
        h.run_steps(5);
        assert_eq!(h.state().map.toasts.len(), 1, "keyboard-collapsed error survives well past 250 ms");
        h.remove_cursor();
        h.input_mut().time = Some(h.ctx.input(|i| i.time) + 10.0);
        h.run_steps(5);
        assert!(h.state().map.toasts.is_empty(), "collapsed details expire normally");
    }

    /// A notice is under an open menu, so every row can be read and clicked, whether it came before
    /// the menu, in the same frame or after it; with the menu closed it is on top again (#5555).
    #[test]
    fn a_notice_is_under_an_open_menu() {
        use egui_kittest::kittest::Queryable;
        for when in ["before", "with", "after"] {
            let mut app = RustGisApp::with_sample();
            app.session.table_layer = app.session.map().layer_by_name("Cities").map(|l| l.id);
            let mut h = egui_kittest::Harness::builder().with_step_dt(0.25).with_size(vec2(1250.0, 878.0)).build_ui_state(
                |ui, app: &mut RustGisApp| {
                    app.logic(&ui.ctx().clone());
                    app.ui(ui);
                },
                app,
            );
            h.run_steps(6);
            let notify = |h: &mut egui_kittest::Harness<'_, RustGisApp>| h.state_mut().session.notify("The value is refused", true);
            if when == "before" {
                notify(&mut h);
                h.run_steps(3);
            }
            let pos = h.get_by_label("worldcity").rect().center();
            if when == "with" {
                notify(&mut h);
            }
            // In one frame, as a tap comes, so that the notice and the menu can first show together.
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Secondary,
                pressed,
                modifiers: Default::default(),
            };
            h.input_mut().events.extend([egui::Event::PointerMoved(pos), button(true), button(false)]);
            h.step();
            if when == "after" {
                notify(&mut h);
            }
            h.run_steps(3);
            let row = h.get_by_label("Show All Columns").rect();
            let notice = egui::Id::unique(("toast", h.state().map.toasts.last().unwrap().id));
            let both = row.intersect(h.ctx.memory(|m| m.area_rect(notice)).unwrap());
            assert!(both.is_positive(), "{when}: the notice and the menu's row are in one place");
            let on_top = |h: &egui_kittest::Harness<'_, RustGisApp>| h.ctx.layer_id_at(both.center()).unwrap().id;
            assert_ne!(on_top(&h), notice, "{when}: the menu's row is on top");
            h.key_press(egui::Key::Escape);
            h.run_steps(2);
            assert!(h.query_by_label("Show All Columns").is_none(), "{when}: the menu closed");
            assert_eq!(on_top(&h), notice, "{when}: the notice is on top again");
        }
    }

    /// A notice stays over a dialog while a menu of the dialog is open, also when the dialog is
    /// clicked, which raises it.
    #[test]
    fn a_notice_is_over_a_dialog_whose_menu_is_open() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.run("ui.dialog", serde_json::json!({"name": "selectByAttributes"})).unwrap();
        let mut h = egui_kittest::Harness::builder().with_step_dt(0.25).with_size(vec2(1000.0, 700.0)).build_ui_state(
            |ui, app: &mut RustGisApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
        h.run_steps(4);
        h.get_by_role_and_label(Role::ComboBox, "Selection Type").click();
        h.run_steps(2);
        h.state_mut().session.notify("The value is refused", true);
        h.run_steps(3);
        let pos = h.get_by_label("Input Rows").rect().center();
        let dialog = h.ctx.layer_id_at(pos).unwrap();
        let notice = egui::Id::unique(("toast", h.state().map.toasts.last().unwrap().id));
        let notice = egui::LayerId::new(dialog.order, notice);
        let layers = |h: &egui_kittest::Harness<'_, RustGisApp>| -> Vec<_> {
            h.ctx.memory(|m| m.layer_ids().filter(|l| [dialog, notice].contains(l)).collect())
        };
        assert_eq!(layers(&h), [dialog, notice], "back to front, the menu open");
        // Pressed and held: the menu closes only when the button is let go.
        let modifiers = Default::default();
        let press = egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: true, modifiers };
        h.input_mut().events.extend([egui::Event::PointerMoved(pos), press]);
        h.run_steps(2);
        assert!(egui::Popup::is_any_open(&h.ctx), "the menu is still open");
        assert_eq!(layers(&h), [dialog, notice], "back to front, the dialog clicked");
    }

    /// While a menu is open in a modal dialog, a notice is over the dialog and under the menu.
    #[test]
    fn a_notice_is_between_a_modal_dialog_and_its_menu() {
        use egui_kittest::kittest::Queryable;
        for before in [true, false] {
            let mut app = RustGisApp::with_sample();
            app.ui.command_search = Some("ui.theme".into());
            let mut h = egui_kittest::Harness::builder().with_step_dt(0.25).with_size(vec2(1000.0, 700.0)).build_ui_state(
                |ui, app: &mut RustGisApp| {
                    app.logic(&ui.ctx().clone());
                    app.ui(ui);
                },
                app,
            );
            h.run_steps(3);
            if before {
                h.state_mut().session.notify("The value is refused", true);
                h.run_steps(2);
            }
            let dialog = h.ctx.memory(|m| m.area_rect(m.top_modal_layer().unwrap().id)).unwrap();
            h.get_all_by_label_contains("Theme").find(|n| dialog.contains_rect(n.rect())).unwrap().click_secondary();
            h.run_steps(2);
            if !before {
                h.state_mut().session.notify("The value is refused", true);
                h.run_steps(3);
            }
            assert!(egui::Popup::is_any_open(&h.ctx), "the menu is open");
            let row = h.get_all_by_label("Keyboard Shortcuts").last().unwrap().rect().center();
            let menu = h.ctx.layer_id_at(row).unwrap();
            let modal = h.ctx.memory(|m| m.top_modal_layer()).unwrap();
            let notice = egui::Id::unique(("toast", h.state().map.toasts.last().unwrap().id));
            let notice = egui::LayerId::new(modal.order, notice);
            let layers: Vec<_> = h.ctx.memory(|m| m.layer_ids().filter(|l| [modal, notice, menu].contains(l)).collect());
            assert_eq!(layers, [modal, notice, menu], "back to front, the notice before the menu: {before}");
        }
    }

    #[test]
    fn coded_error_toasts_show_the_primary_and_open_full_messages() {
        use egui_kittest::kittest::Queryable;
        use rustgis_engine::data::error::ErrorCode;
        let primary = "The output grid is too large. Use a larger cell size or a smaller extent.";
        let original =
            ErrorCode::MemoryBudgetExceeded.message(format!("{primary}\n\nline 2: gp.run: original input and workspace details"));
        let mut app = RustGisApp::with_sample();
        app.session.notify(original.clone(), true);
        let mut h = egui_kittest::Harness::builder()
            .with_size(vec2(1000.0, 700.0))
            .build_ui_state(|ui, app: &mut RustGisApp| super::notices(app, ui.ctx()), app);
        h.run();
        h.get_by_label(primary);
        assert!(h.query_by_label("[error.memory-budget-exceeded]").is_none(), "the code is in Messages");
        assert!(h.query_by_label_contains("original input and workspace details").is_none());
        let brief = notice_brief(h.state(), h.state().session.notices.last().unwrap());
        assert_eq!(brief, Some((None, primary.to_string())), "status text shares the primary");
        assert!(h.state().session.diagnostics.records().iter().any(|r| r.message == original));
        h.get_by_label("Show in Messages").click();
        h.run();
        assert_eq!(h.state().ui.right, Some(crate::RightPane::DiagnosticLog));
        assert!(h.state().session.diagnostics.records().iter().any(|r| r.message == original));
        assert!(h.state().ui.history_focus.is_some(), "its entry opens in History");
        // The phone has no Messages pane: its toast says the code and keeps the original.
        h.state_mut().chrome = Some(|_, _| {});
        h.state_mut().map.toasts.clear();
        h.state_mut().session.notify(original.clone(), true);
        h.run();
        assert!(h.query_by_label("Show in Messages").is_none());
        h.get_by_label("[error.memory-budget-exceeded]");
        h.get_by_label("Technical details");
        h.get_by_label(primary);
    }

    #[test]
    fn coded_warning_toasts_hide_the_raw_code_and_keep_it_in_messages() {
        use egui_kittest::kittest::Queryable;
        use rustgis_engine::data::error::ErrorCode;
        let primary = "The database's table names for completion couldn't be read: Permission denied";
        let original = ErrorCode::PermissionDenied.message(primary);
        let mut app = RustGisApp::with_sample();
        app.session.warn(original.clone());
        let mut h = egui_kittest::Harness::builder()
            .with_size(vec2(1000.0, 700.0))
            .build_ui_state(|ui, app: &mut RustGisApp| super::notices(app, ui.ctx()), app);
        h.run();
        h.get_by_label(primary);
        assert!(h.query_by_label_contains("[error.permission-denied]").is_none(), "the raw code stays in Messages");
        let brief = notice_brief(h.state(), h.state().session.notices.last().unwrap());
        assert_eq!(brief, Some((None, primary.to_string())));
        assert!(h.state().session.diagnostics.records().iter().any(|r| r.message == original));
        // On the phone, a coded warning is labelled as a warning, not an error.
        h.state_mut().chrome = Some(|_, _| {});
        h.state_mut().map.toasts.clear();
        h.state_mut().session.warn(original);
        h.run();
        h.get_by_label("Warning");
        h.get_by_label("[error.permission-denied]");
        h.get_by_label(primary);
    }

    /// Escape leaves the Project page as its Back arrow does, and the tool in use stays (#5307); the
    /// next Escape is the map's again.
    #[test]
    fn escape_leaves_the_project_page() {
        let mut app = RustGisApp::with_sample();
        app.run("tool.set", json!({"tool": "select"})).unwrap();
        let select = app.session.tool;
        app.ui.backstage = true;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1280.0, 720.0)).with_max_steps(12).build_ui_state(
            |ui, app: &mut RustGisApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
        h.run_steps(2);
        h.key_press(Key::Escape);
        h.run_steps(2);
        assert!(!h.state().ui.backstage, "the Project page is still open");
        assert_eq!(h.state().session.tool, select, "the same Escape changed the tool");
        h.key_press(Key::Escape);
        h.run_steps(2);
        assert_ne!(h.state().session.tool, select, "Escape no longer leaves the tool");

        // A dialog that isn't modal, open over the page: Escape doesn't take the page from behind it.
        for dialog in ["createPointXY", "goToXY"] {
            h.state_mut().ui.backstage = true;
            h.state_mut().dialogs.open = Some(dialog);
            h.run_steps(2);
            h.key_press(Key::Escape);
            h.run_steps(2);
            assert!(h.state().ui.backstage, "Escape closed the page behind {dialog}");
            assert_eq!(h.state().dialogs.open, None, "{dialog}");
            h.state_mut().dialogs.open = None;
        }

        // Escape held down since before the page opened: its repeats leave the page open.
        h.state_mut().ui.backstage = false;
        h.key_down(Key::Escape);
        h.run_steps(2);
        h.state_mut().ui.backstage = true;
        h.key_down(Key::Escape);
        h.run_steps(2);
        assert!(h.state().ui.backstage, "a held Escape closed the page");
        h.key_up(Key::Escape);
        h.key_press(Key::Escape);
        h.run_steps(2);
        assert!(!h.state().ui.backstage, "a new press leaves the page");
    }

    /// The whole app as its window runs it, without a right pane.
    fn whole_app(mut app: RustGisApp) -> egui_kittest::Harness<'static, RustGisApp> {
        app.ui.right_open.clear();
        app.ui.right = None;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
        h.run_steps(6);
        h
    }

    /// Escape in a Rename dialog cancels it, and goes no further: the tool in use and a sketch on
    /// the map stay (#5376). The next Escape is the map's again.
    #[test]
    fn escape_cancels_a_rename_dialog() {
        use egui_kittest::kittest::Queryable;
        for which in crate::dialogs::RENAMES {
            // With a name typed, as it opened, and from its Cancel button.
            for (typed, on_button) in [(true, false), (false, false), (false, true)] {
                let mut app = RustGisApp::with_sample();
                app.run("layer.select", json!({"layer": "Cities"})).unwrap();
                app.run("tool.set", json!({"tool": "select"})).unwrap();
                let select = app.session.tool;
                let old = crate::dialogs::open_rename_for_tests(&mut app, which);
                let mut h = whole_app(app);
                if typed {
                    h.event(egui::Event::Text("Towns".into()));
                    h.run_steps(2);
                }
                if on_button {
                    h.get_by_role_and_label(egui::accesskit::Role::Button, "Cancel").focus();
                    h.run_steps(2);
                    assert!(h.get_by_role_and_label(egui::accesskit::Role::Button, "Cancel").is_focused());
                }
                h.key_press(Key::Escape);
                h.run_steps(2);
                assert_eq!(h.state().dialogs.open, None, "{which}, typed {typed}, on the button {on_button}: Escape cancels");
                assert_eq!(crate::dialogs::renamed_for_tests(h.state(), which), old, "{which}, typed {typed}");
                assert_eq!(h.state().session.tool, select, "{which}, typed {typed}: the same Escape changed the tool");
                h.key_press(Key::Escape);
                h.run_steps(2);
                assert_eq!(h.state().session.tool.code(), "explore", "{which}, typed {typed}: the next Escape is the map's");
            }
        }

        // Beside a measurement being drawn. Out of the box, Escape is the map's.
        for in_box in [true, false] {
            let mut app = RustGisApp::with_sample();
            app.run("layer.select", json!({"layer": "Cities"})).unwrap();
            app.run("tool.set", json!({"tool": "measure"})).unwrap();
            let mut h = whole_app(app);
            for x in 0..2 {
                h.state_mut().map.add_sketch_point_for_tests(rustgis_engine::geom::Coord::new(f64::from(x), 0.0));
            }
            h.state_mut().run("ui.dialog", json!({"name": "renameLayer"})).unwrap();
            h.run_steps(4);
            if !in_box {
                h.ctx.memory_mut(|m| {
                    if let Some(id) = m.focused() {
                        m.surrender_focus(id);
                    }
                });
                h.run_steps(2);
            }
            h.key_press(Key::Escape);
            h.run_steps(2);
            let left = (h.state().dialogs.open, h.state().map.sketch_len());
            assert_eq!(left, if in_box { (None, 2) } else { (Some("renameLayer"), 0) }, "in the box {in_box}");
        }
    }

    /// With nothing focused, as a dialog opens or once the map is clicked, Escape still cancels it,
    /// and the tool stays (#5376). Just out of the Layers pane's search box, it is still the box's.
    #[test]
    fn escape_cancels_a_dialog_with_nothing_focused() {
        use egui_kittest::kittest::Queryable;
        let drop_focus = |h: &egui_kittest::Harness<'static, RustGisApp>| {
            h.ctx.memory_mut(|m| {
                if let Some(id) = m.focused() {
                    m.surrender_focus(id);
                }
            });
        };
        for which in ["goToXY", "selectByAttributes", "exportLayer", "addUrl", "renameLayer"] {
            let mut app = RustGisApp::with_sample();
            app.run("layer.select", json!({"layer": "Cities"})).unwrap();
            app.run("tool.set", json!({"tool": "select"})).unwrap();
            let select = app.session.tool;
            let mut h = whole_app(app);
            h.state_mut().run("ui.dialog", json!({"name": which})).unwrap();
            h.run_steps(4);
            drop_focus(&h);
            h.run_steps(2);
            assert_eq!(h.state().dialogs.open, Some(which));
            h.key_press(Key::Escape);
            h.run_steps(2);
            assert_eq!(h.state().dialogs.open, None, "{which}: Escape cancels");
            assert_eq!(h.state().session.tool, select, "{which}: the same Escape changed the tool");
        }

        let mut h = whole_app(RustGisApp::with_sample());
        h.state_mut().run("ui.dialog", json!({"name": "goToXY"})).unwrap();
        h.run_steps(4);
        h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search the map").focus();
        h.run_steps(2);
        drop_focus(&h);
        h.key_press(Key::Escape);
        h.run_steps(2);
        assert_eq!(h.state().dialogs.open, Some("goToXY"), "the search box's Escape");
    }

    /// The dialogs with windows of their own cancel on Escape too, from a control of theirs or with
    /// nothing focused.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn escape_cancels_calculate_geometry_and_repair_data_source() {
        use egui_kittest::kittest::Queryable;
        for which in ["calculateGeometry", "repairSource"] {
            for on_button in [false, true] {
                let dir = tempfile::tempdir().unwrap();
                let path = dir.path().join("p.geojson");
                std::fs::write(&path, r#"{"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[1,2]},"properties":{}}]}"#).unwrap();
                let mut app = RustGisApp::with_sample();
                let layer = app.run("layer.addData", json!({"path": path, "stream": true})).unwrap()["layer"].clone();
                app.run("layer.select", json!({"layer": "Cities"})).unwrap();
                app.run("tool.set", json!({"tool": "select"})).unwrap();
                let select = app.session.tool;
                let mut h = whole_app(app);
                h.state_mut().run("ui.dialog", json!({"name": which, "layer": layer})).unwrap();
                h.run_steps(4);
                h.ctx.memory_mut(|m| {
                    if let Some(id) = m.focused() {
                        m.surrender_focus(id);
                    }
                });
                h.run_steps(2);
                if on_button {
                    h.get_by_role_and_label(egui::accesskit::Role::Button, "Cancel").focus();
                    h.run_steps(2);
                }
                assert_eq!(h.state().dialogs.open, Some(which));
                h.key_press(Key::Escape);
                h.run_steps(2);
                assert_eq!(h.state().dialogs.open, None, "{which}, on the button {on_button}: Escape cancels");
                let kept = (h.state().dialogs.geometry.is_some(), h.state().dialogs.repair.is_some());
                assert_eq!(kept, (false, false), "{which}, on the button {on_button}: the form is dropped");
                assert_eq!(h.state().session.tool, select, "{which}, on the button {on_button}: the same Escape changed the tool");
            }
        }
    }

    /// An expression box's suggestions and signature, and a frame being drawn on a layout, take
    /// Escape before the dialog does (#5376).
    #[test]
    fn escape_is_taken_before_the_dialog_by_what_is_open_or_drawn() {
        for typed in ["roun", "round("] {
            let mut app = RustGisApp::with_sample();
            app.run("layer.select", json!({"layer": "Cities"})).unwrap();
            app.run("ui.dialog", json!({"name": "calculateField"})).unwrap();
            let mut h = whole_app(app);
            h.ctx.memory_mut(|m| m.request_focus(egui::Id::unique("cf_expression")));
            h.run_steps(2);
            h.event(egui::Event::Text(typed.into()));
            h.run_steps(3);
            h.key_press(Key::Escape);
            h.run_steps(3);
            assert_eq!(h.state().dialogs.open, Some("calculateField"), "{typed}: the list's or signature's Escape");
            h.key_press(Key::Escape);
            h.run_steps(3);
            assert_eq!(h.state().dialogs.open, None, "{typed}: the next one cancels");
        }

        let mut app = RustGisApp::with_sample();
        app.run("layout.new", json!({"name": "Sheet"})).unwrap();
        let mut h = whole_app(app);
        h.state_mut().run("ui.dialog", json!({"name": "goToXY"})).unwrap();
        h.run_steps(4);
        // Out of the dialog's box, which takes the Escape while it has the focus.
        h.ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });
        h.run_steps(2);
        h.state_mut().layout.tool = Some("polygon");
        h.key_press(Key::Escape);
        h.run_steps(3);
        assert_eq!((h.state().dialogs.open, h.state().layout.tool), (Some("goToXY"), None), "the frame's Escape");
        h.key_press(Key::Escape);
        h.run_steps(3);
        assert_eq!(h.state().dialogs.open, None);
    }

    /// Enter in the same frame as the Escape that cancels a dialog doesn't submit it (#5376).
    #[test]
    fn an_enter_beside_the_escape_that_cancels_a_dialog_does_not_submit_it() {
        let mut app = RustGisApp::with_sample();
        app.run("layer.select", json!({"layer": "Cities"})).unwrap();
        let old = crate::dialogs::open_rename_for_tests(&mut app, "renameLayer");
        let mut h = whole_app(app);
        h.event(egui::Event::Text("Towns".into()));
        h.run_steps(2);
        let key = |key| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
        h.input_mut().events.extend([key(Key::Enter), key(Key::Escape)]);
        h.run_steps(3);
        assert_eq!(h.state().dialogs.open, None);
        assert_eq!(crate::dialogs::renamed_for_tests(h.state(), "renameLayer"), old);

        // A cancel asked of one dialog leaves another that has taken its place.
        h.state_mut().run("ui.dialog", json!({"name": "goToXY"})).unwrap();
        h.state_mut().dialogs.cancel = Some("renameLayer");
        h.run_steps(3);
        assert_eq!(h.state().dialogs.open, Some("goToXY"));
    }

    /// Escape with a Rename dialog open is still a table cell's while one is being edited, held down
    /// too, and still cancels a graphic being dragged on the map.
    #[test]
    fn escape_beside_a_rename_dialog_is_the_cells_or_the_drags() {
        use egui_kittest::kittest::Queryable;
        use rustgis_engine::data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
        use rustgis_engine::geom::Coord;
        type App = egui_kittest::Harness<'static, RustGisApp>;
        let button =
            |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        let mut app = RustGisApp::with_sample();
        let mut ds = Dataset::new("Places", GeometryType::Point, vec![Field::new("Name", FieldType::Text)]);
        ds.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![V::Text("Alpha".into())]);
        let id = app.session.map_mut().add_dataset(ds);
        app.run("layer.select", json!({"layer": id})).unwrap();
        app.session.table_layer = Some(id);
        app.run("edit.enable", json!({"on": true})).unwrap();
        let mut h = whole_app(app);
        for held in [false, true] {
            h.state_mut().run("ui.dialog", json!({"name": "renameLayer"})).unwrap();
            h.run_steps(4);
            let pos = h.get_by_label("Alpha").rect().center();
            h.event(egui::Event::PointerMoved(pos));
            h.step();
            h.input_mut().events.extend([true, false, true, false].map(|pressed| button(pos, pressed)));
            h.run_steps(3);
            assert!(h.query_by_label("Alpha").is_none(), "the cell is being edited");
            h.event(egui::Event::Text("Omega".into()));
            h.run_steps(2);
            h.key_down(Key::Escape);
            h.run_steps(3);
            if held {
                h.key_down(Key::Escape);
                h.run_steps(3);
            }
            h.key_up(Key::Escape);
            h.run_steps(2);
            assert!(h.query_by_label("Alpha").is_some(), "held {held}: the cell is left as it was");
            assert_eq!(h.state().session.map().layer(id).unwrap().dataset.value(0, 0).to_string(), "Alpha", "held {held}");
            assert_eq!(h.state().dialogs.open, Some("renameLayer"), "held {held}: the dialog stays open");
        }

        // A rectangle, dragged with the Select tool beside the dialog.
        h.state_mut().session.table_layer = None;
        h.state_mut().run("tool.set", json!({"tool": "select"})).unwrap();
        h.run_steps(3);
        let view = h.state().map.view_rect.unwrap().0;
        let at = view.right_center() - vec2(120.0, 0.0);
        let corners = [vec2(-20.0, -20.0), vec2(20.0, 20.0)].map(|d| {
            let c = crate::mapview::screen_to_lonlat(h.state(), view, at + d).unwrap();
            [c.x, c.y]
        });
        let added = h.state_mut().run("graphics.add", json!({"shape": "rectangle", "points": corners})).unwrap();
        let (layer, row) = (added["layer"].as_u64().unwrap() as u32, added["row"].as_u64().unwrap() as usize);
        let place = |h: &App| h.state().session.map().layer(layer).unwrap().dataset.features.geometry(row).unwrap().extent().min_x;
        // The dialog opened before the drag, or during it (its box then has the focus). Escape in a
        // frame of its own, in the frame the button is let go, and not pressed.
        for (during, escape, with_release) in [(false, true, false), (true, true, false), (true, true, true), (true, false, false)] {
            for l in &mut h.state_mut().session.map_mut().layers {
                l.selection = if l.id == layer { vec![row] } else { Vec::new() };
            }
            h.state_mut().dialogs.open = None;
            if !during {
                h.state_mut().run("ui.dialog", json!({"name": "renameLayer"})).unwrap();
            }
            h.run_steps(4);
            let before = place(&h);
            h.event(egui::Event::PointerMoved(at));
            h.event(button(at, true));
            for dx in [10.0, 30.0] {
                h.event(egui::Event::PointerMoved(at - vec2(dx, 0.0)));
            }
            h.run_steps(2);
            if during {
                h.state_mut().run("ui.dialog", json!({"name": "renameLayer"})).unwrap();
                h.run_steps(4);
                assert!(h.ctx.memory(|m| m.focused()).is_some(), "the box has the focus");
            }
            let release = button(at - vec2(30.0, 0.0), false);
            if with_release {
                let key =
                    egui::Event::Key { key: Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
                h.input_mut().events.extend([key, release]);
                h.step();
                h.key_up(Key::Escape);
            } else {
                if escape {
                    h.key_press(Key::Escape);
                    h.run_steps(2);
                }
                h.event(release);
            }
            h.run_steps(3);
            assert_eq!(h.state().dialogs.open, Some("renameLayer"), "Escape was the drag's");
            if escape {
                assert_eq!(place(&h), before, "Escape leaves the rectangle where it was");
                h.state_mut().run("tool.set", json!({"tool": "select"})).unwrap();
            } else {
                assert!(place(&h) < before, "without Escape it moves");
            }
        }
    }

    #[test]
    fn a_toast_opens_visible_messages_from_backstage() {
        use egui_kittest::kittest::Queryable;
        let original = "[error.memory-budget-exceeded] The output grid is too large.\n\noriginal workspace details";
        let mut app = RustGisApp::with_sample();
        app.ui.backstage = true;
        app.session.notify(original, true);
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1280.0, 720.0)).with_max_steps(12).build_ui_state(
            |ui, app: &mut RustGisApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
        h.run();
        h.get_by_label("Show in Messages").click();
        h.run();
        assert!(!h.state().ui.backstage);
        assert!(h.query_by_label_contains("original workspace details").is_some(), "the entry is expanded");
        assert!(h.state().session.diagnostics.records().iter().any(|r| r.message == original));
    }

    /// Past the 200 notices the session keeps, each new notice it holds still makes one toast (#1755).
    #[test]
    fn each_kept_notice_makes_one_toast_past_the_200th() {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        toast_new_notices(&mut app, 0.0);
        app.map.toasts.clear();
        for i in 0..205 {
            app.session.notify(format!("notice {i}"), false);
            toast_new_notices(&mut app, 0.0);
            toast_new_notices(&mut app, 0.0);
            let texts: Vec<&str> = app.map.toasts.iter().map(|t| t.text.as_str()).collect();
            assert_eq!(texts, [format!("notice {i}")], "notice {i} is toasted once");
            app.map.toasts.clear();
        }
        // Several notices between two frames each make their toast, in order.
        for i in 0..3 {
            app.session.notify(format!("batch {i}"), true);
        }
        toast_new_notices(&mut app, 0.0);
        let texts: Vec<&str> = app.map.toasts.iter().map(|t| t.text.as_str()).collect();
        assert_eq!(texts, ["batch 0", "batch 1", "batch 2"]);
        assert!(app.map.toasts.iter().all(|t| t.error));
    }

    #[test]
    fn rtl_toasts_wrap_in_reading_order_and_english_ui_leaves_persian_names_alone() {
        use egui_kittest::kittest::{NodeT, Queryable};
        struct ResetLang;
        impl Drop for ResetLang {
            fn drop(&mut self) {
                crate::i18n::set_current(crate::i18n::Lang::EN);
            }
        }
        let _reset = ResetLang;

        // In English UI, a notice starting with a Persian layer name stays untouched (not reversed
        // or marked), matching `i18n::shaped`.
        crate::i18n::set_current(crate::i18n::Lang::EN);
        let mixed = "تهران (1) could not be exported";
        let mut app = RustGisApp::with_sample();
        app.session.notify(mixed, true);
        let mut h = egui_kittest::Harness::builder().with_size(vec2(520.0, 400.0)).build_ui_state(
            |ui, app: &mut RustGisApp| {
                ui.ctx().set_missing_glyph_policy(egui::MissingGlyphPolicy::Tofu);
                super::notices(app, ui.ctx());
            },
            app,
        );
        h.run();
        h.get_by_label(mixed);

        // In Persian UI, a wrapped toast breaks in logical reading order on both desktop and phone
        // (`toast_brief` and `toast_with_details`), and changing width clears any prior selection.
        let fa = crate::i18n::Lang::from_code("fa").unwrap();
        crate::i18n::set_current(fa);
        let logical = "لایه انتخاب شده هیچ ویژگی ندارد و خروجی خالی است و باید بررسی شود";
        let mut fa_app = RustGisApp::with_sample();
        fa_app.session.notify(logical, false);
        let mut fh = egui_kittest::Harness::builder().with_size(vec2(300.0, 400.0)).build_ui_state(
            |ui, app: &mut RustGisApp| {
                ui.ctx().set_missing_glyph_policy(egui::MissingGlyphPolicy::Tofu);
                super::notices(app, ui.ctx());
            },
            fa_app,
        );
        fh.run();
        let node = fh.get_by_label_contains("لایه انتخاب");
        let label = node.accesskit_node().value().or_else(|| node.accesskit_node().label()).unwrap_or_default().to_string();
        let rows: Vec<&str> = label.split('\n').collect();
        assert!(rows.len() >= 2, "expected wrapped rows, got: {label:?}");
        assert!(rows[0].starts_with("لایه انتخاب"), "row 1 should start with first words: {rows:?}");
        assert_eq!(rows.join(" "), logical);

        // Selecting text in the toast works while the width stays put, and resizing to a width
        // with different wraps drops the stale selection so Copy does not slice shifted offsets.
        let rect = node.rect();
        let start = pos2(rect.left() + 4.0, rect.top() + 6.0);
        let end = pos2(rect.right() - 4.0, rect.top() + 6.0);
        fh.input_mut().events.push(egui::Event::PointerMoved(start));
        fh.input_mut().events.push(egui::Event::PointerButton {
            pos: start,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        fh.step();
        fh.input_mut().events.push(egui::Event::PointerMoved(end));
        fh.step();
        fh.input_mut().events.push(egui::Event::PointerButton {
            pos: end,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        fh.step();
        fh.input_mut().events.push(egui::Event::Copy);
        fh.step();
        let copied_before: Vec<String> = fh
            .output()
            .platform_output
            .commands
            .iter()
            .filter_map(|c| match c {
                egui::OutputCommand::CopyText(s) => Some(s.clone()),
                _ => None,
            })
            .collect();
        assert!(!copied_before.is_empty(), "expected text selection to copy before resize");

        fh.set_size(vec2(520.0, 400.0));
        fh.step();
        fh.input_mut().events.push(egui::Event::Copy);
        fh.step();
        let copied_after: Vec<String> = fh
            .output()
            .platform_output
            .commands
            .iter()
            .filter_map(|c| match c {
                egui::OutputCommand::CopyText(s) => Some(s.clone()),
                _ => None,
            })
            .collect();
        assert!(copied_after.is_empty(), "resize that changes wrapping should clear stale selection: {copied_after:?}");

        // Phone toast (`toast_with_details`) wraps in reading order too (`has_messages` reads
        // `chrome.is_none()`, so installing a shell callback switches to the phone path).
        fh.state_mut().chrome = Some(|_, _| {});
        fh.state_mut().map.toasts.clear();
        fh.state_mut().session.notify(logical, false);
        fh.set_size(vec2(300.0, 400.0));
        fh.run();
        let phone_node = fh.get_by_label_contains("لایه انتخاب");
        let phone_label =
            phone_node.accesskit_node().value().or_else(|| phone_node.accesskit_node().label()).unwrap_or_default().to_string();
        let phone_rows: Vec<&str> = phone_label.split('\n').collect();
        assert!(phone_rows.len() >= 2, "expected phone wrapped rows, got: {phone_label:?}");
        assert!(phone_rows[0].starts_with("لایه انتخاب"), "phone row 1 should start with first words: {phone_rows:?}");
        assert_eq!(phone_rows.join(" "), logical);

        // `toast_two_row_label` keeps the two-row cap in Persian UI for LTR-start mixed lines
        // while pre-fitted multi-row RTL toasts and oversized single RTL words keep their logical
        // prefix and logical-end ellipsis (painted at the visual left) without triggering egui's
        // overflow truncation.
        #[derive(Default)]
        struct TwoRowCheck {
            heights: Vec<f32>,
            galleys: Vec<(bool, usize, Vec<String>, Option<char>)>,
        }
        let rtl_long = "لایه انتخاب شده هیچ ویژگی ندارد و خروجی خالی است و این پیام طولانی باید در دو سطر کوتاه شود";
        let ltr_mixed_text =
            "Export failed for layer تهران because the destination directory is read-only and has many extra words to wrap past two rows";
        let long_word_text = "تهران".repeat(30);
        let long_word_then_words = format!("{long_word_text} بعدی پایان");
        let mut h2 = egui_kittest::Harness::builder().with_size(vec2(220.0, 240.0)).build_ui_state(
            |ui, check: &mut TwoRowCheck| {
                ui.ctx().set_missing_glyph_policy(egui::MissingGlyphPolicy::Tofu);
                check.heights.clear();
                check.galleys.clear();
                let single = super::toast_two_row_label(ui, "single", "کوتاه", 12.0, egui::Color32::WHITE);
                check.heights.push(single.rect.height());
                for (slot, sample) in [
                    ("rtl_long", rtl_long),
                    ("ltr_mixed", ltr_mixed_text),
                    ("long_word", long_word_text.as_str()),
                    ("long_word_then_words", long_word_then_words.as_str()),
                ] {
                    let mut job = super::toast_two_row_job(ui, sample, 12.0, egui::Color32::WHITE);
                    job.wrap.max_width = ui.available_width();
                    let galley = ui.painter().layout_job(job);
                    let logical_rows: Vec<String> =
                        galley.text().replace(rustgis_engine::data::display_marks::MARKS, "").split('\n').map(str::to_owned).collect();
                    let row2_visual_left = galley
                        .rows
                        .get(1)
                        .and_then(|r| r.row.glyphs.iter().map(|g| g.chr).find(|c| !rustgis_engine::data::display_marks::MARKS.contains(c)));
                    check.galleys.push((galley.elided, galley.rows.len(), logical_rows, row2_visual_left));
                    let resp = super::toast_two_row_label(ui, slot, sample, 12.0, egui::Color32::WHITE);
                    check.heights.push(resp.rect.height());
                }
            },
            TwoRowCheck::default(),
        );
        h2.run();
        let check = h2.state();
        let row_h = check.heights[0];
        assert!(row_h > 0.0, "{:?}", check.heights);
        for (idx, name) in [(1, "rtl_long"), (2, "ltr_mixed"), (3, "long_word"), (4, "long_word_then_words")] {
            assert!(check.heights[idx] <= row_h * 2.5, "{name} toast exceeded two rows: {:?}", check.heights);
        }
        // Pre-fitted RTL cases must not trigger egui elision, and must keep logical prefix + logical-end ellipsis.
        for (idx, name, expected_prefix) in [(0, "rtl_long", "لایه انتخاب"), (2, "long_word", "تهران"), (3, "long_word_then_words", "تهران")]
        {
            let (elided, row_count, logical_rows, row2_visual_left) = &check.galleys[idx];
            assert!(!elided, "{name} should fit without egui elision: {logical_rows:?}");
            assert_eq!(*row_count, 2, "{name} should render two rows: {logical_rows:?}");
            assert_eq!(logical_rows.len(), 2, "{name} should carry two fitted rows: {logical_rows:?}");
            assert!(logical_rows[0].starts_with(expected_prefix), "{name} row 1 lost logical start: {logical_rows:?}");
            assert!(
                logical_rows[1].ends_with('…') && !logical_rows[1].starts_with('…'),
                "{name} row 2 should end with logical ellipsis: {logical_rows:?}"
            );
            assert_eq!(*row2_visual_left, Some('…'), "{name} row 2 ellipsis should paint at visual left: {logical_rows:?}");
        }
        // LTR-start mixed line relies on egui's two-row cap and elision.
        let (ltr_elided, ltr_row_count, ltr_rows, _) = &check.galleys[1];
        assert!(*ltr_elided, "ltr_mixed should be elided by egui two-row cap: {ltr_rows:?}");
        assert_eq!(*ltr_row_count, 2, "ltr_mixed should render two rows: {ltr_rows:?}");
    }

    #[test]
    fn needs_attention_badge_opens_the_bound_layer_without_a_toast() {
        use egui_kittest::kittest::Queryable;

        let mut app = RustGisApp::with_sample();
        let layer = app.session.map_mut().layers.iter_mut().find(|layer| layer.name == "Cities").unwrap();
        let id = layer.id;
        let mut source = rustgis_engine::map::source::SourceLayer::default();
        source.path = Some("missing-attention-test.geojson".into());
        source.error = Some(rustgis_engine::data::error::ErrorCode::FileNotFound.message("Missing test file"));
        layer.source = Some(source);
        app.run("layer.select", json!({"layer": "Countries"})).unwrap();
        app.session.notice_landed_rasters();
        let map = app.session.map().instance_id();
        app.run("map.new", json!({"name": "Second map"})).unwrap();
        // Select layer clears a filter that hides the layer, or the selection wouldn't last.
        app.ui.layer_filter = "Countries".into();
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1280.0, 720.0)).build_ui_state(
            |ui, app: &mut RustGisApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
        h.run();
        assert!(!h.state().map.toasts.iter().any(|toast| toast.text.contains("missing-attention-test.geojson")));
        assert!(h.state().session.diagnostics.records().iter().any(|record| record.message.contains("missing-attention-test.geojson")));
        assert_eq!(h.state().ui.right, None);

        // First opened, the pane shows the rows there are.
        h.state_mut().run("ui.pane.diagnosticLog", json!({})).unwrap();
        h.run();
        assert!(h.state().ui.messages_tab == Some(crate::diagnosticlog::Tab::NeedsAttention));
        h.state_mut().run("ui.pane.diagnosticLog", json!({"close": true})).unwrap();
        h.run();
        h.get_by_label("1 needs attention").click();
        h.run();
        assert_eq!(h.state().ui.right, Some(crate::RightPane::DiagnosticLog));
        assert!(h.query_by_label("Couldn't find missing-attention-test.geojson.").is_some());
        assert!(h.query_by_label("Error code: error.file-not-found").is_none());
        assert!(h.query_by_label("Needs attention (1)").is_some());
        // What to do shows by the buttons, from the cause's code, which says more than the kind.
        let not_found = rustgis_engine::data::error::ErrorCode::FileNotFound;
        assert!(h.query_by_label(not_found.spec().action).is_some());
        h.get_by_label("Details").click();
        h.run();
        assert!(h.query_by_label("Error code: error.file-not-found").is_some());
        h.get_by_label("Learn more").click();
        let mut opened = Vec::new();
        for _ in 0..2 {
            h.step();
            opened.extend(h.output().platform_output.commands.clone());
        }
        assert!(opened.iter().any(|c| matches!(c, egui::OutputCommand::OpenUrl(u) if u.url == not_found.doc_url())), "{opened:?}");
        assert!(h.query_by_label("Source: missing-attention-test.geojson").is_some());
        // The code and path say it: neither the system's words nor the attention kind are shown.
        assert!(h.query_by_label("Missing test file").is_none());
        assert!(h.query_by_label_contains("source-unreadable").is_none());
        h.get_by_label("Select layer").click();
        h.run();
        assert_eq!(h.state().session.map().instance_id(), map);
        assert_eq!(h.state().session.active_layer, Some(id));
        h.get_by_label("Repair Data Source…").click();
        h.run();
        assert_eq!(h.state().dialogs.open, Some("repairSource"));
    }

    /// A project file can hold two maps of one name, and `map.activate` takes the first: a row of
    /// the second says so, and leaves the map in view.
    #[test]
    fn a_needs_attention_row_of_a_second_map_with_the_same_name_says_why_it_cant_open() {
        use egui_kittest::kittest::Queryable;

        let mut app = RustGisApp::with_sample();
        let name = app.session.map().name.clone();
        app.run("map.duplicate", json!({})).unwrap();
        let layer = app.session.map_mut().layers.iter_mut().find(|layer| layer.name == "Cities").unwrap();
        let mut source = rustgis_engine::map::source::SourceLayer::default();
        source.path = Some("missing-attention-test.geojson".into());
        source.error = Some(rustgis_engine::data::error::ErrorCode::FileNotFound.message("Missing test file"));
        layer.source = Some(source);
        app.session.map_mut().name = name.clone();
        app.session.project.active_map = 0;
        app.run("map.new", json!({"name": "In view"})).unwrap();
        let in_view = app.session.map().instance_id();
        app.ui.open_right(crate::RightPane::DiagnosticLog);
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1280.0, 720.0)).build_ui_state(
            |ui, app: &mut RustGisApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
        h.run();
        h.get_by_label("Select layer").click();
        h.run();
        assert_eq!(h.state().session.map().instance_id(), in_view);
        let said = format!("Two maps are named {name}.");
        assert!(h.state().session.notices.iter().any(|n| n.error && n.text.starts_with(&said)), "{:?}", h.state().session.notices);
    }

    /// A layer Check Geometry flagged: one row with its count in the badge, actions bound to that
    /// layer, its features a page at a time, Needs rechecking after an edit, gone with its layer.
    #[test]
    fn a_geometry_row_counts_lists_and_binds_to_its_layer() {
        use egui_kittest::kittest::Queryable;

        let mut app = RustGisApp::with_sample();
        let instance = crate::diagnosticlog::flag_invalid_parcels(&mut app, 25);
        // Tall enough to show a whole page of features without scrolling the pane.
        let id = app.session.map().layers.iter().find(|l| l.instance_id() == instance).unwrap().id;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1280.0, 2000.0)).build_ui_state(
            |ui, app: &mut RustGisApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
        h.run();
        // No toast: the badge changing is the only signal (decision 24).
        assert!(!h.state().map.toasts.iter().any(|toast| toast.text.contains("invalid geometry")));
        h.get_by_label("1 needs attention").click();
        h.run();
        assert!(h.query_by_label("Invalid geometry in Parcels.").is_some());
        assert!(h.query_by_label("25 features have invalid geometry.").is_some());
        assert!(h.query_by_label("Needs rechecking").is_none());
        h.get_by_label("Show features (25)").click();
        h.run();
        assert!(h.query_by_label("1–20 of 25").is_some());
        h.get_by_label("Next page").click();
        h.run();
        assert!(h.query_by_label("21–25 of 25").is_some());
        h.get_by_label("Select flagged").click();
        h.run();
        assert_eq!(h.state().session.map().layer(id).unwrap().selection.len(), 25);
        assert_eq!(h.state().session.active_layer, Some(id));
        // An edit to a flagged shape: the row stays, marked.
        h.state_mut().run("edit.enable", json!({"on": true})).unwrap();
        let square = json!({"type": "Polygon", "coordinates": [[[-90.0, 35.0], [-89.995, 35.0], [-89.995, 35.005], [-90.0, 35.0]]]});
        h.state_mut().run("edit.setGeometry", json!({"layer": id, "row": 0, "geometry": square})).unwrap();
        h.run();
        assert!(h.query_by_label("Needs rechecking").is_some());
        assert!(h.query_by_label("1 needs attention").is_some(), "a row needing a recheck still counts");
        h.state_mut().run("layer.remove", json!({"layer": id})).unwrap();
        h.run();
        assert!(h.query_by_label("Invalid geometry in Parcels.").is_none());
        assert!(h.query_by_label_contains("need attention").is_none());
    }

    /// Exclude asks for the reason inline, then the row leaves Needs attention and the badge;
    /// Show excluded lists it with Include, which brings it back.
    #[test]
    fn exclude_asks_why_inline_and_include_brings_the_row_back() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::{NodeT, Queryable};

        let mut app = RustGisApp::with_sample();
        crate::diagnosticlog::flag_invalid_parcels(&mut app, 3);
        app.ui.open_right(crate::RightPane::DiagnosticLog);
        app.ui.messages_tab = Some(crate::diagnosticlog::Tab::NeedsAttention);
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1280.0, 1400.0)).build_ui_state(
            |ui, app: &mut RustGisApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
        h.run();
        h.get_by_label("Exclude…").click();
        h.run();
        // Another Exclude… takes the form's place: a reason typed in it is said not kept, once, and
        // nothing is said without one.
        let why = "Why do these need no attention? The reason is saved with the project.";
        let layer = h.state().session.map().layer_by_name("Parcels").unwrap().instance_id();
        let another = || crate::diagnosticlog::Excluding::new(layer, crate::diagnosticlog::ExcludeTarget::Row);
        let lost = |h: &egui_kittest::Harness<RustGisApp>, mark| {
            h.state().session.notices_since(mark).iter().filter(|n| n.text.starts_with("The reason typed wasn't kept")).count()
        };
        let mark = h.state().session.notice_mark();
        h.state_mut().ui.resolved_attention.replace_form(Some(another()));
        h.run();
        assert_eq!(lost(&h, mark), 0);
        h.get_by_role_and_label(Role::TextInput, why).type_text("Lost");
        h.run();
        h.state_mut().ui.resolved_attention.replace_form(Some(another()));
        h.run();
        assert_eq!(lost(&h, mark), 1);
        // Nothing to exclude with until a reason is given.
        assert!(h.get_by_label("Exclude these 3").accesskit_node().is_disabled());
        h.get_by_role_and_label(Role::TextInput, why).type_text("Checked on site");
        h.run();
        h.get_by_label("Exclude these 3").click();
        h.run();
        h.run();
        assert!(h.query_by_label("Invalid geometry in Parcels.").is_none());
        assert!(h.query_by_label_contains("need attention").is_none(), "excluded rows aren't counted");
        h.get_by_label("Show excluded (3)").click();
        h.run();
        assert!(h.query_by_label("Checked on site").is_some());
        h.get_by_label("Include").click();
        h.run();
        h.run();
        assert!(h.query_by_label("Invalid geometry in Parcels.").is_some());
        assert!(h.query_by_label("1 needs attention").is_some());
        // A layer holding only an entry this version can't use has nothing to list, so no heading.
        let newer = json!([{"kind": "geometry-invalid", "scope": "region", "reason": "fine"}]);
        let layer = h.state_mut().session.map_mut().layers.iter_mut().find(|layer| layer.name == "Parcels").unwrap();
        layer.exclusions = serde_json::from_value(newer).unwrap();
        assert_eq!(layer.exclusions.unused().len(), 1);
        h.run();
        assert!(h.query_by_label("Show excluded").is_none());
    }

    /// Command Search runs Export Table through its dialog, once there is a table to export.
    #[test]
    fn command_search_offers_export_table_for_a_standalone_table() {
        use rustgis_engine::data::{Dataset, GeometryType};
        let mut app = crate::RustGisApp::with_sample();
        assert!(matches!(search_action("share.exportTable"), Some(SearchAction::Command("ui.exportTable"))));
        assert_eq!(super::search_disabled(&app, "share.exportTable"), Some("the project has no standalone tables"));
        app.session.project.add_table(Dataset::new("totals", GeometryType::None, vec![]));
        assert_eq!(super::search_disabled(&app, "share.exportTable"), None);
    }

    #[test]
    fn desktop_only_search_actions_are_disabled_only_on_the_web() {
        for id in [
            "project.addFolder",
            "layer.addDatabase",
            "pg.addLayer",
            "pg.saveEdits",
            "pg.exportLayer",
            "gpkg.addLayer",
            "gpkg.saveEdits",
            "gpkg.discardEdits",
        ] {
            assert!(search_platform_disabled(id, true).is_some(), "{id} must explain its web restriction");
            assert_eq!(search_platform_disabled(id, false), None, "{id} stays available on desktop");
        }
        assert_eq!(search_platform_disabled("ui.addData", true), None, "browser file uploads remain available");
    }

    #[test]
    fn typed_scales_read_as_people_write_them() {
        for (text, want) in [
            ("1:12,345", 12_345.0),
            ("1:12345", 12_345.0),
            ("1 : 25 000", 25_000.0),
            ("1/50000", 50_000.0),
            ("12345", 12_345.0),
            ("12'345", 12_345.0),
            ("12.345", 12_345.0),
            ("1.234.567", 1_234_567.0),
            // A dot before exactly three digits groups thousands; otherwise it's a decimal point.
            ("1.234", 1_234.0),
            ("1.5", 1.5),
            ("12.5", 12.5),
            ("25k", 25_000.0),
            ("2.5M", 2_500_000.0),
            ("1:1", 1.0),
            ("  7500  ", 7_500.0),
            // Larger than life (#902).
            ("2:1", 0.5),
            ("2.5:1", 0.4),
            ("10 : 1", 0.1),
            ("4/1", 0.25),
            // A dot is a decimal point there, as the status bar shows it (#923).
            ("1.234:1", 1.0 / 1.234),
            ("1.5:1", 1.0 / 1.5),
            ("2,000:1", 1.0 / 2000.0),
        ] {
            assert_eq!(parse_scale(text), Some(want), "{text}");
        }
        for text in [
            "", "1:", "abc", "0", "1:0", "-5000", "1:-5000", "inf", "NaN", "12.34.5", "k", "1e5", "1:5e300", "0.5", "1:2,5m", "1:12,34",
            ",345", "12,3456", "0:1", "1:2:1", ":1", "25k:1", "1.2.3:1", ".:1",
        ] {
            assert_eq!(parse_scale(text), None, "{text}");
        }
    }

    /// From the bottom status bar, the long scale list opens upward into the available window
    /// height, keeps its solid scroll bar beside the labels, and a click below the handle scrolls
    /// the list without closing it (#5353, #5357).
    #[test]
    fn the_status_scale_list_scroll_bar_scrolls_and_keeps_open() {
        use egui_kittest::kittest::Queryable;

        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        app.ui.scale_list = Some((1..=40).map(|n| f64::from(n * 1_000)).collect());
        let mut h = egui_kittest::Harness::builder()
            .with_size(vec2(700.0, 400.0))
            .with_context_setup(|ctx| crate::theme::install_fonts(ctx, &[], None))
            .build_ui_state(
                |ui, app: &mut RustGisApp| {
                    egui::Panel::bottom("test_status").exact_size(26.0).show(ui, |ui| {
                        let tokens = Tokens::get(ui.ctx());
                        ui.horizontal(|ui| readouts(app, ui, &tokens));
                    });
                },
                app,
            );
        h.run_steps(2);
        let opener = h.get_by_role_and_label(egui::accesskit::Role::Button, "▾").rect();
        h.event(egui::Event::PointerMoved(opener.center()));
        h.run();
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton {
                pos: opener.center(),
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
            h.run();
        }
        // Laid out once to measure the complete menu, then scrolled by `show_menu`.
        h.run_steps(4);

        let first = h.get_by_label("1:1,000").rect();
        let last = h.get_by_label("1:40,000").rect();
        assert!(last.bottom() > h.ctx.content_rect().bottom(), "the long scale list needs its scroll bar");
        let visible_height = opener.top() - first.top();
        assert!(visible_height > 250.0, "the upward-opening menu uses the room above the bottom status bar: {visible_height}");

        // The solid bar has its own gutter: this point is beside the label row, inside the popup,
        // and low enough to be below the handle while the list is at the top.
        let bar = pos2(first.right() + 7.0, opener.top() - 12.0);
        assert!(bar.x > first.right() && h.ctx.content_rect().contains(bar), "the scroll bar is beside the scale label: {bar:?}");
        h.event(egui::Event::PointerMoved(bar));
        h.run();
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton {
                pos: bar,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
            h.run();
        }
        h.run_steps(2);
        let moved = h.get_by_label("1:1,000").rect();
        assert!(moved.top() < first.top(), "clicking below the scroll handle scrolls the scale list: {first:?} -> {moved:?}");
        assert!(h.query_by_label("1:40,000").is_some(), "clicking the scroll bar keeps the scale list open");
    }

    #[test]
    fn scrolling_status_readouts_keep_the_map_height() {
        let mut h = egui_kittest::Harness::builder().with_size(vec2(975.0, 550.0)).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                // A taller font reproduces the system-font metrics on Windows.
                ui.style_mut().text_styles.insert(egui::TextStyle::Body, crate::theme::regular(18.0));
                app.ui(ui);
            },
            RustGisApp::with_sample(),
        );
        for _ in 0..10 {
            h.step();
        }
        let before = h.state().map.view_rect.expect("map").0;
        h.input_mut().events.push(egui::Event::PointerMoved(before.center()));
        for _ in 0..10 {
            h.step();
            assert_eq!(h.state().map.view_rect.expect("map").0, before, "a readout must not resize the map");
        }
        assert!(h.state().map.pointer_lonlat.is_some(), "the pointer reached the map");
    }

    /// Runs the real toolbar and advances queued history steps on the following frames.
    fn history_toolbar(app: RustGisApp, width: f32) -> egui_kittest::Harness<'static, RustGisApp> {
        egui_kittest::Harness::builder()
            .with_size(vec2(width, 700.0))
            .with_context_setup(|ctx| crate::theme::install_fonts(ctx, &[], None))
            .build_ui_state(
                |ui, app| {
                    header(app, ui);
                    status_bar(app, ui);
                    advance_history_jump(app, ui.ctx());
                },
                app,
            )
    }

    /// The toolbar can jump over several states in either direction, including to the saved state.
    #[test]
    fn undo_history_jumps_back_and_forward() {
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        let saved = app.session.state();
        app.run("layer.rename", json!({"layer": "Cities", "name": "Places"})).unwrap();
        app.run("labels.style", json!({"layer": "Places", "size": 20})).unwrap();
        let latest = app.session.state();
        let mut h = history_toolbar(app, 800.0);
        h.run();

        h.get_by_role_and_label(egui::accesskit::Role::Button, "Undo History").click();
        h.run();
        h.get_by_label("Current: Text Symbol");
        h.get_by_label("Earliest available state").click();
        h.run();
        assert_eq!(h.state().session.state(), saved);
        assert!(!h.state().session.dirty());

        h.get_by_role_and_label(egui::accesskit::Role::Button, "Undo History").click();
        h.run();
        h.get_by_label("Current: Earliest available state");
        h.get_by_label("Text Symbol").click();
        h.run();
        assert_eq!(h.state().session.state(), latest);
        assert!(!h.state().session.can_redo());
    }

    /// A new redo row can appear between press and release even at the same current state.
    #[test]
    fn undo_history_ignores_a_click_when_the_redo_branch_changes() {
        use egui_kittest::kittest::{NodeT, Queryable};
        let mut app = RustGisApp::with_sample();
        app.run("labels.style", json!({"layer": "Cities", "size": 20})).unwrap();
        app.run("layer.rename", json!({"layer": "Cities", "name": "Places"})).unwrap();
        let current = app.session.state();
        let mut h = history_toolbar(app, 800.0);
        h.run();
        h.get_by_role_and_label(egui::accesskit::Role::Button, "Undo History").click();
        h.run();
        let row = h.get_by_label("Earliest available state");
        let pressed_id = row.accesskit_node().locate();
        let pos = row.rect().center();
        h.event(egui::Event::PointerMoved(pos));
        let pointer =
            |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        h.event(pointer(true));
        h.run();
        h.state_mut().run("layer.rename", json!({"layer": "Places", "name": "Towns"})).unwrap();
        h.state_mut().run("edit.undo", Value::Null).unwrap();
        h.run();
        assert!(h.state().session.can_redo());
        let replacement = h.get_by_label("Text Symbol");
        assert!(replacement.rect().contains(pos));
        assert_ne!(pressed_id, replacement.accesskit_node().locate(), "the row at the pressed position needs a new identity");
        h.event(pointer(false));
        h.run();
        assert_eq!(h.state().session.state(), current);
        assert!(h.state().session.can_redo());
    }

    /// Narrow windows reserve room for search and keep the hidden history reachable.
    #[test]
    fn undo_history_is_reachable_in_quick_access_overflow() {
        use egui_kittest::kittest::Queryable;
        for width in [315.0, 150.0, 100.0] {
            let mut app = RustGisApp::with_sample();
            app.ui.quick_access.push("map.zoomFull".into());
            let mut h = history_toolbar(app, width);
            h.run();
            let overflow = h.get_by_label("More Quick Access commands");
            assert!(overflow.rect().max.x < width - HEADER_PAD - COMPACT_SEARCH_WIDTH);
            overflow.click();
            h.run();
            h.get_by_label_contains("Full Extent");
            h.get_by_label("Undo History").click();
            h.run();
            h.get_by_label("No project changes to undo or redo.");
        }
    }

    /// When the canvas fits just one button, its menu includes Search and Undo History.
    #[test]
    fn undo_history_and_search_share_the_last_toolbar_slot() {
        use egui_kittest::kittest::Queryable;
        let mut h = history_toolbar(RustGisApp::with_sample(), 70.0);
        h.run();
        h.get_by_label("More Quick Access commands").click();
        h.run();
        h.get_by_label("Undo History");
        h.get_by_label("Command Search").click_accesskit();
        h.run();
        assert!(h.state().ui.command_search.is_some());
    }

    /// Test fixture with a single pending step, as if a longer jump yielded.
    fn with_pending_history_step() -> RustGisApp {
        let mut app = RustGisApp::with_sample();
        app.run("layer.rename", json!({"layer": "Cities", "name": "Places"})).unwrap();
        app.ui.history_jump =
            Some(HistoryJump { command: "edit.undo", position: app.session.history_position(), total: 2, done: 1, cancel_pressed: false });
        app
    }

    /// Cancel gets the last step while the project still sits at the state previously shown.
    #[test]
    fn undo_history_cancel_precedes_the_last_step() {
        use egui_kittest::kittest::Queryable;
        let mut app = with_pending_history_step();
        app.ui.backstage = true;
        let current = app.session.state();
        let mut h = history_toolbar(app, 1000.0);
        h.run();
        let cancel = h.get_by_label("Cancel");
        let pos = cancel.rect().center();
        cancel.hover();
        h.run();
        h.state_mut().ui.backstage = false;
        let pointer =
            |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        h.event(pointer(true));
        h.step();
        assert!(h.state().ui.history_jump.is_some());
        h.event(pointer(false));
        h.run();
        assert!(h.state().ui.history_jump.is_none());
        assert_eq!(h.state().session.state(), current);
    }

    /// A save prompt owns Escape and keeps the project stable until it is answered.
    #[test]
    fn undo_history_pauses_for_the_save_prompt() {
        let mut app = with_pending_history_step();
        let current = app.session.state();
        crate::saveprompt::ask(&mut app, crate::saveprompt::Discard::Quit);
        let mut h = history_toolbar(app, 1000.0);
        h.run();
        h.key_press(Key::Escape);
        h.run();
        assert!(h.state().ui.history_jump.is_some());
        assert_eq!(h.state().session.state(), current);
    }

    /// A successful web Save As rename stops a jump that would restore the old project name.
    #[test]
    fn undo_history_stops_after_browser_save_as_renames_the_project() {
        let mut app =
            with_pending_history_step().with_services(crate::Services { download: Some(Box::new(|_, _| Ok(()))), ..Default::default() });
        app.save_download("new-name.rgis").unwrap();
        assert!(app.ui.history_jump.is_none());
        assert_eq!(app.session.project.name, "new-name");
    }

    /// With a text field focused, Ctrl/⌘+Z undoes its typing, not the project; with none, the
    /// project (#685).
    #[test]
    fn undo_in_a_text_field_undoes_its_text() {
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.run("labels.style", serde_json::json!({"layer": "Cities", "size": 20})).unwrap();
        let mut h = egui_kittest::Harness::builder().with_size(vec2(500.0, 700.0)).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                shortcuts(app, &ctx);
                crate::analysispane::script_pane(app, ui, &Tokens::light());
            },
            app,
        );
        h.run();
        h.get_by_role(egui::accesskit::Role::MultilineTextInput).focus();
        h.run();
        h.event(egui::Event::Text("map.zoomFull".into()));
        h.run();
        let depth = h.state().session.undo_depth();
        let undo = egui::Event::Key { key: Key::Z, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::COMMAND };
        h.event(undo.clone());
        h.run();
        assert_eq!(h.state().session.undo_depth(), depth, "the project untouched");
        assert_eq!(h.state().workflow.script, "", "the typing undone");
        h.ctx.memory_mut(|m| m.surrender_focus(egui::Id::unique("script_text")));
        h.run();
        h.event(undo);
        h.run();
        assert_eq!(h.state().session.undo_depth(), depth - 1, "no field focused: the project");
    }

    #[test]
    fn first_person_preserves_default_controls_and_pauses_custom_single_keys() {
        let mut app = RustGisApp::with_sample();
        app.session.map_mut().view.first_person = true;
        app.run("tool.set", json!({"tool": "select"})).unwrap();
        app.ui.keymap.assign(crate::keymap::Chord::parse("T").unwrap(), "ui.theme", Value::Null);
        let before = app.ui.dark;
        let mut h = egui_kittest::Harness::builder().build_ui_state(
            |ui, app: &mut RustGisApp| {
                shortcuts(app, ui.ctx());
            },
            app,
        );
        h.key_press(Key::T);
        h.run();
        assert_eq!(h.state().ui.dark, before);
        h.key_press(Key::Escape);
        h.run();
        assert_eq!(h.state().session.tool.code(), "explore");
        // Home and Delete must also reach the keymap while navigating.
        for key in ["Home", "Delete"] {
            h.state_mut().ui.keymap.assign(crate::keymap::Chord::parse(key).unwrap(), "ui.theme", Value::Null);
            let before = h.state().ui.dark;
            h.key_press(Key::from_name(key).unwrap());
            h.run();
            assert_ne!(h.state().ui.dark, before);
        }
    }

    /// While a line is being drawn (here a measurement), Backspace and Undo take its last vertex off, not the
    /// project's last change; with no vertex left, Undo undoes as ever (#3738).
    #[test]
    fn backspace_and_undo_take_off_the_last_sketch_vertex() {
        let (mut h, before) = sketch_harness(3);
        h.key_press(Key::Backspace);
        h.run();
        assert_eq!(h.state().map.sketch_len(), 2);
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.run();
        assert_eq!(h.state().map.sketch_len(), 1);
        assert_eq!(h.state().session.map().layers[0].name, "Renamed", "Undo took a vertex, not the rename");
        h.key_press(Key::Backspace);
        h.run();
        assert_eq!(h.state().map.sketch_len(), 0);
        // Nothing drawn: Backspace does nothing, and Undo undoes the rename.
        h.key_press(Key::Backspace);
        h.run();
        assert_eq!(h.state().session.map().layers[0].name, "Renamed");
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.run();
        assert_eq!(h.state().session.map().layers[0].name, before);
    }

    /// A sampled app measuring a line of `points` vertices after renaming its first layer, with a
    /// harness running the shortcuts; and the layer's name before the rename.
    fn sketch_harness(points: u32) -> (egui_kittest::Harness<'static, RustGisApp>, String) {
        let mut app = RustGisApp::with_sample();
        let (id, before) = app.session.map().layers.first().map(|l| (l.id, l.name.clone())).unwrap();
        app.run("layer.rename", json!({"layer": id, "name": "Renamed"})).unwrap();
        app.run("tool.set", json!({"tool": "measure"})).unwrap();
        for x in 0..points {
            app.map.add_sketch_point_for_tests(rustgis_engine::geom::Coord::new(f64::from(x), 0.0));
        }
        let mut h = egui_kittest::Harness::builder().build_ui_state(|ui, app: &mut RustGisApp| shortcuts(app, ui.ctx()), app);
        h.run();
        (h, before)
    }

    /// A key press with its modifiers, as an event, so several arrive in one frame in order.
    fn key_event(modifiers: Modifiers, key: Key) -> egui::Event {
        egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }
    }

    /// Backspace and Undo in one frame act in the order they came: Undo then Backspace takes the
    /// one vertex off and leaves the project; Backspace then Undo takes it off and undoes.
    #[test]
    fn sketch_keys_in_one_frame_keep_their_order() {
        let (mut h, _) = sketch_harness(1);
        h.event(key_event(Modifiers::COMMAND, Key::Z));
        h.event(key_event(Modifiers::NONE, Key::Backspace));
        h.run();
        assert_eq!(h.state().map.sketch_len(), 0);
        assert_eq!(h.state().session.map().layers[0].name, "Renamed");
        let (mut h, before) = sketch_harness(1);
        h.event(key_event(Modifiers::NONE, Key::Backspace));
        h.event(key_event(Modifiers::COMMAND, Key::Z));
        h.run();
        assert_eq!(h.state().map.sketch_len(), 0);
        assert_eq!(h.state().session.map().layers[0].name, before);
    }

    /// A finished measurement has no vertex to take off: Backspace leaves it, and Undo undoes the
    /// project.
    #[test]
    fn a_finished_measurement_keeps_its_vertices() {
        let (mut h, before) = sketch_harness(3);
        h.state_mut().map.finish_sketch_for_tests();
        h.key_press(Key::Backspace);
        h.run();
        assert_eq!(h.state().map.sketch_len(), 3);
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.run();
        assert_eq!(h.state().map.sketch_len(), 3);
        assert_eq!(h.state().session.map().layers[0].name, before);
    }

    /// Ctrl+E (⌘E) opens Export Features, and Command Search shows the key on the command (#3738).
    #[test]
    fn mod_e_opens_export_features() {
        let app = RustGisApp::with_sample();
        let ctx = egui::Context::default();
        ctx.set_os(egui::os::OperatingSystem::Windows);
        assert_eq!(crate::keymap::shortcut_text(&ctx, &app, "ui.exportLayer", &Value::Null), "Ctrl+E");
        let mut h = egui_kittest::Harness::builder().build_ui_state(|ui, app: &mut RustGisApp| shortcuts(app, ui.ctx()), app);
        h.run();
        h.key_press_modifiers(Modifiers::COMMAND, Key::E);
        h.run();
        assert_eq!(h.state().dialogs.open, Some("exportLayer"));
    }

    #[test]
    fn typing_keeps_shift_and_alt_shortcuts_in_the_text_field() {
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        for key in ["Shift+T", "Alt+T"] {
            app.ui.keymap.assign(crate::keymap::Chord::parse(key).unwrap(), "ui.theme", Value::Null);
        }
        let before = app.ui.dark;
        let mut h = egui_kittest::Harness::builder().build_ui_state(
            |ui, app: &mut RustGisApp| {
                shortcuts(app, ui.ctx());
                let label = ui.label("Script");
                ui.text_edit_singleline(&mut app.workflow.script).labelled_by(label.id);
            },
            app,
        );
        h.run();
        h.get_by_role(egui::accesskit::Role::TextInput).focus();
        h.run();
        for modifiers in [Modifiers::SHIFT, Modifiers::ALT] {
            h.key_press_modifiers(modifiers, Key::T);
            h.run();
            assert_eq!(h.state().ui.dark, before);
        }
    }

    #[test]
    fn header_without_a_unified_title_bar_keeps_its_usual_size() {
        let l = header_layout(None);
        assert_eq!((l.height, l.left_pad), (34.0, 10.0));
    }

    #[test]
    fn header_with_a_unified_title_bar_clears_the_window_buttons() {
        let l = header_layout(Some(TitlebarMetrics { left_inset: 78.0, height: 28.0, ..TitlebarMetrics::FALLBACK }));
        assert_eq!(l.left_pad, 78.0);
        assert_eq!(l.height, 34.0, "never shorter than the usual header");
    }

    #[test]
    fn content_is_centred_on_the_window_buttons_even_in_a_short_title_bar() {
        // Buttons sit at 14 in a 28 high bar; the 34 high header's content must centre there too.
        let l = header_layout(Some(TitlebarMetrics { left_inset: 78.0, height: 28.0, ..TitlebarMetrics::FALLBACK }));
        assert_eq!(l.height / 2.0 - l.bottom_pad / 2.0, 14.0);
        let tall = header_layout(Some(TitlebarMetrics { left_inset: 90.0, height: 40.0, ..TitlebarMetrics::FALLBACK }));
        assert_eq!(tall.bottom_pad, 0.0);
        assert_eq!(header_layout(None).bottom_pad, 0.0);
    }

    #[test]
    fn double_clicking_the_header_does_what_the_system_setting_says() {
        use egui::ViewportCommand::{Maximized, Minimized};
        assert!(matches!(double_click_command(DoubleClick::Zoom, false), Some(Maximized(true))));
        assert!(matches!(double_click_command(DoubleClick::Zoom, true), Some(Maximized(false))));
        assert!(matches!(double_click_command(DoubleClick::Minimize, false), Some(Minimized(true))));
        assert!(double_click_command(DoubleClick::Nothing, false).is_none());
    }

    #[test]
    fn a_taller_native_title_bar_makes_the_header_as_tall() {
        let l = header_layout(Some(TitlebarMetrics { left_inset: 90.0, height: 40.0, ..TitlebarMetrics::FALLBACK }));
        assert_eq!(l.height, 40.0);
    }

    #[test]
    fn hostile_metrics_fall_back_to_sane_values() {
        for (inset, height) in [(f32::NAN, f32::NAN), (-5.0, -5.0), (f32::INFINITY, f32::INFINITY), (1.0e9, 1.0e9)] {
            let l = header_layout(Some(TitlebarMetrics { left_inset: inset, height, ..TitlebarMetrics::FALLBACK }));
            assert!(l.left_pad.is_finite() && (10.0..=120.0).contains(&l.left_pad), "{l:?}");
            assert!(l.height.is_finite() && (34.0..=80.0).contains(&l.height), "{l:?}");
        }
    }

    #[test]
    fn every_new_connection_entry_opens_its_form() {
        for (kind, _) in crate::connectionui::KINDS {
            // The menu leaves database kinds out on the web, where `open_new` refuses them.
            if cfg!(target_arch = "wasm32") && rustgis_engine::connections::DATABASE_KINDS.contains(&kind) {
                continue;
            }
            let mut app = RustGisApp::with_sample();
            app.run("ui.connection", serde_json::json!({"kind": kind})).unwrap();
            assert_eq!(app.dialogs.open, Some("newConnection"), "{kind}");
            assert_eq!(app.ui.connection.kind, kind);
        }
    }

    #[test]
    fn history_jump_escape_respects_popups_and_typing() {
        let popup_id = egui::Id::unique("test_history_jump_popup");
        // Without typing, Escape closes the popup first and leaves the running history jump alone.
        let mut h = egui_kittest::Harness::builder().with_size(vec2(500.0, 200.0)).build_ui_state(
            |ui, app: &mut RustGisApp| {
                shortcuts(app, ui.ctx());
                let btn = ui.button("Menu");
                egui::Popup::menu(&btn).id(popup_id).show(|ui| {
                    ui.label("Item");
                });
            },
            with_pending_history_step(),
        );
        h.run();
        egui::Popup::open_id(&h.ctx, popup_id);
        h.run();
        assert!(egui::Popup::is_any_open(&h.ctx));
        h.key_press(Key::Escape);
        h.run();
        assert!(!egui::Popup::is_any_open(&h.ctx), "Escape closes the open popup");
        assert!(h.state().ui.history_jump.is_some(), "closing the popup must not cancel the history jump");

        // When typing is active with a popup open, the popup branch leaves Escape alone so a
        // running history jump can still be cancelled as before.
        let mut h = egui_kittest::Harness::builder().with_size(vec2(500.0, 200.0)).build_ui_state(
            |ui, app: &mut RustGisApp| {
                shortcuts(app, ui.ctx());
                let btn = ui.button("Menu");
                egui::Popup::menu(&btn).id(popup_id).show(|ui| {
                    ui.label("Item");
                });
                if !egui::Popup::is_any_open(ui.ctx()) {
                    app.ui.search.focus_pass = Some(ui.ctx().cumulative_pass_nr());
                }
            },
            with_pending_history_step(),
        );
        egui::Popup::open_id(&h.ctx, popup_id);
        h.key_press(Key::Escape);
        h.step();
        assert!(h.state().ui.history_jump.is_none(), "Escape still cancels a running history jump while typing");
        assert!(egui::Popup::is_any_open(&h.ctx), "popup branch left Escape alone while typing");
    }

    #[test]
    fn command_escape_shortcut_still_runs_while_popup_is_open() {
        let mut app = RustGisApp::with_sample();
        let before = app.ui.dark;
        app.ui.keymap.assign(crate::keymap::Chord::parse("Mod+Escape").unwrap(), "ui.theme", Value::Null);
        let popup_id = egui::Id::unique("test_mod_escape_popup");
        let mut h = egui_kittest::Harness::builder().with_size(vec2(500.0, 200.0)).build_ui_state(
            |ui, app: &mut RustGisApp| {
                crate::inuse::follow(app, ui.ctx());
                shortcuts(app, ui.ctx());
                let btn = ui.button("Menu");
                egui::Popup::menu(&btn).id(popup_id).show(|ui| {
                    ui.label("Item");
                });
            },
            app,
        );
        h.run();
        egui::Popup::open_id(&h.ctx, popup_id);
        h.run();
        assert!(egui::Popup::is_any_open(&h.ctx));
        h.event(egui::Event::Key { key: Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::COMMAND });
        h.run();
        assert_ne!(h.state().ui.dark, before, "Mod+Escape binding still runs while a popup is open");
        assert!(egui::Popup::is_any_open(&h.ctx), "Mod+Escape does not close the popup");
    }
}
