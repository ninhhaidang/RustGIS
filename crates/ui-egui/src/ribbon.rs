//! The ribbon: the tab strip (with the Project button) and every tab's groups. Each control runs a
//! command by id.

use crate::points::Unit;
use egui::{Align2, CornerRadius, Rect, Sense, Stroke, Ui, pos2, vec2};
use rustgis_engine::Tool;
use rustgis_engine::data::GeometryType;
use rustgis_engine::map::effects::ValueMask;
use rustgis_engine::map::planets::EARTH_BASEMAP;
use rustgis_engine::map::view::Weather;
use rustgis_engine::map::{Basemap, RasterRenderer, Renderer, Resampling, Stretch};
use serde_json::{Value, json};

use crate::theme::{Tokens, regular, semibold};
use crate::widgets::{
    CONTENT_H, Dragged, FilterOf, LABEL_H, big, big_form_menu, big_lit_form_menu, big_menu, big_split_form_menu, big_split_menu,
    choice_button, choice_row, col, filter_submenu, filter_submenu_row, framed_group, group, group_as, holds_settings, menu_item, picked,
    small, small_form_menu, small_menu, submenu, submenu_row, text_w,
};
use crate::{RightPane, RustGisApp, icons};

pub(crate) mod groups;

pub const TABS: [&str; 11] = ["Home", "Data", "Style", "Labeling", "Edit", "Analyze", "View", "Publish", "Plugins", "Settings", "Help"];

/// Tabs that always show: Settings holds Customize › Ribbon, the way to show hidden tabs again.
pub const FIXED_TABS: [&str; 2] = ["Settings", "Help"];

/// The tab that holds what an older tab name (in saved pane sets, tasks and scripts) held; Home for
/// a name that is no tab. Plugins' tabs pass through.
pub fn current_tab(name: &str) -> &str {
    let tab = match name {
        "Map" => "Home",
        "Insert" | "Raster Data" => "Data",
        "Feature Layer" | "Raster Layer" => "Style",
        "Analysis" => "Analyze",
        "Share" | "Layout" => "Publish",
        _ => name,
    };
    // The imagery groups were on Analyze, then moved to the Imagery extension's tab (#1752).
    if tab == "Imagery" {
        return "extension:imagery";
    }
    if TABS.contains(&tab) || tab.starts_with("plugin:") || tab.starts_with("extension:") { tab } else { "Home" }
}

/// Saved hidden tabs under the current names: renamed tabs carry over, and names of tabs whose
/// groups were spread over several others are dropped (they could no longer be shown again), and so
/// are the tabs that always show.
pub fn current_hidden_tabs(saved: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for name in saved {
        if let Some(tab) = hideable_tab(&name)
            && !out.iter().any(|t| t == tab)
        {
            out.push(tab.to_string());
        }
    }
    out
}

/// Whether a saved hidden tab is one this version doesn't know: a newer one may have written it.
pub(crate) fn unknown_tab(name: &str) -> bool {
    hideable_tab(name).is_none() && !FIXED_TABS.contains(&name)
}

/// The current name of a saved tab that can be hidden; `None` for a tab that always shows or is
/// gone.
fn hideable_tab(name: &str) -> Option<&str> {
    let tab = match name {
        "Map" => "Home",
        "Analysis" => "Analyze",
        "Share" => "Publish",
        n => n,
    };
    let known = TABS.contains(&tab) || tab.starts_with("plugin:") || tab.starts_with("extension:");
    (known && !FIXED_TABS.contains(&tab)).then_some(tab)
}

/// The tab id of a plugin's own tab.
pub fn plugin_tab_id(plugin: &str) -> String {
    format!("plugin:{plugin}")
}

/// The enabled plugins with a tab of their own: (tab id, caption in the interface language).
fn plugin_tabs(app: &RustGisApp) -> Vec<(String, String)> {
    let lang = app.lang().code();
    rustgis_engine::plugins::list()
        .into_iter()
        .filter(|p| p.enabled)
        .filter_map(|p| p.manifest.tab.as_ref().map(|t| (plugin_tab_id(&p.manifest.id), p.manifest.translate(lang, &t.label).to_string())))
        .collect()
}

/// The extensions that are on with a tab of their own (#1752): (tab id, caption in the interface
/// language).
fn extension_tabs(app: &RustGisApp) -> Vec<(String, String)> {
    rustgis_engine::extensions::ALL
        .iter()
        .filter(|e| app.session.extensions().is_on(e.id))
        .filter_map(|e| e.tab.map(|caption| (rustgis_engine::extensions::tab_id(e.id), tl_raw!(caption).to_string())))
        .collect()
}

/// RustGIS's tabs, then the tabs of extensions that are on (after Help), then plugins' own tabs:
/// (tab id, caption in the interface language).
pub(crate) fn all_tabs(app: &RustGisApp) -> Vec<(String, String)> {
    let mut tabs: Vec<(String, String)> = TABS.iter().map(|t| (t.to_string(), tl!(*t).to_string())).collect();
    tabs.extend(extension_tabs(app));
    tabs.extend(plugin_tabs(app));
    tabs
}

/// Whether tab `tab` (one of RustGIS's, an extension's or a plugin's) is there to show.
pub fn tab_exists(app: &RustGisApp, tab: &str) -> bool {
    if tab.starts_with("plugin:") {
        plugin_tabs(app).iter().any(|(id, _)| id == tab)
    } else if tab.starts_with("extension:") {
        extension_tabs(app).iter().any(|(id, _)| id == tab)
    } else {
        TABS.contains(&tab)
    }
}

pub fn show(app: &mut RustGisApp, ui: &mut Ui) {
    let t = Tokens::get(ui.ctx());
    // A tab whose plugin or extension was turned off or removed.
    if !tab_exists(app, &app.ui.tab) {
        app.ui.tab = "Plugins".into();
    }
    egui::Panel::top("tabs")
        .exact_size(32.0)
        .show_separator_line(false)
        .frame(egui::Frame::NONE.fill(t.tab_strip).inner_margin(egui::Margin { left: 8, right: 8, top: 0, bottom: 0 }))
        .show(ui, |ui| tab_strip(app, ui, &t));
    if app.ui.ribbon_minimized && !app.ui.ribbon_peek {
        return;
    }
    // A peeked ribbon closes on the next click outside the tab strip and the ribbon itself.
    // Popups opened from the ribbon (menus, combos, colour pickers) draw outside it, so a click in
    // one must not close it.
    let peek_started = app.ui.ribbon_peek && ui.input(|i| i.pointer.any_click()) && !egui::Popup::is_any_open(ui.ctx());
    let ribbon = egui::Panel::top("ribbon")
        .exact_size(CONTENT_H + LABEL_H + 12.0)
        .show_separator_line(false)
        .frame(egui::Frame::NONE.fill(t.ribbon).inner_margin(egui::Margin { left: 8, right: 8, top: 5, bottom: 3 }))
        .show(ui, |ui| {
            let r = ui.max_rect();
            let full = Rect::from_min_max(pos2(r.min.x - 8.0, r.max.y + 3.0), pos2(r.max.x + 8.0, r.max.y + 4.0));
            ui.painter().rect_filled(full, 0.0, t.border);
            let tips = [tl!("Scroll the ribbon left"), tl!("Scroll the ribbon right")];
            // Each tab keeps its own place: one scrolled partway doesn't open the others there (#5941).
            let area = egui::ScrollArea::horizontal().id_salt(("ribbon_groups", &app.ui.tab));
            // Named for the tab too: an arrow click's offset still pending is that tab's.
            let name = format!("ribbon_groups {}", app.ui.tab);
            arrow_scroll_area(ui, &t, &name, area, tips, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing = vec2(2.0, 0.0);
                    let tab = app.ui.tab.clone();
                    groups::draw_tab(app, ui, &tab, |app, ui| match tab.as_str() {
                        t if t.starts_with("plugin:") => plugin_tab(app, ui, t.trim_start_matches("plugin:")),
                        t if t.starts_with("extension:") => extension_groups(app, ui, t.trim_start_matches("extension:")),
                        "Data" => data_tab(app, ui),
                        "Style" => style_tab(app, ui),
                        "Labeling" => labeling_tab(app, ui),
                        "Edit" => edit_tab(app, ui),
                        "Analyze" => analyze_tab(app, ui),
                        "View" => view_tab(app, ui),
                        "Publish" => publish_tab(app, ui),
                        "Plugins" => plugins_tab(app, ui),
                        "Settings" => settings_tab(app, ui),
                        "Help" => help_tab(app, ui),
                        _ => home_tab(app, ui),
                    });
                });
            });
        });
    if peek_started {
        let pos = ui.input(|i| i.pointer.interact_pos());
        let inside = pos.is_some_and(|p| ribbon.response.rect.contains(p) || app.ui.tab_strip_rect.is_some_and(|r| r.contains(p)));
        if !inside {
            app.ui.ribbon_peek = false;
        }
    }
}

const SCROLL_BUTTON_W: f32 = 18.0;

/// Whether a tab strip's active tab scrolls into view on this frame: for a few frames (a pass that
/// egui discards drops its scroll request) after `key` changes, the key being what puts the active
/// tab where it is: which tab it is, the strip's room, and the widths that place it. Then the wheel
/// and the arrows move the strip freely.
pub(crate) fn follow_active<K: Clone + Default + PartialEq + Send + Sync + 'static>(ui: &Ui, id: egui::Id, key: K) -> bool {
    let (shown, scrolls): (K, u8) = ui.data(|d| d.get_temp(id)).unwrap_or_default();
    let scrolls = if shown == key { scrolls } else { 0 };
    if scrolls < 3 {
        ui.data_mut(|d| d.insert_temp(id, (key, scrolls + 1)));
    }
    scrolls < 3
}

/// Scrolls the active tab at `r` into view, clear of the arrow buttons.
pub(crate) fn scroll_tab_into_view(ui: &Ui, r: Rect) {
    ui.scroll_to_rect_animation(r.expand2(vec2(SCROLL_BUTTON_W, 0.0)), None, egui::style::ScrollAnimation::none());
}

/// Arrow buttons at the edges of a horizontal scroll area (the ribbon's groups, the tab strip)
/// whose content is wider than the window: the scroll bar is hidden (it would cover the group
/// labels and tabs) and the wheel alone is undiscoverable.
///
/// The offset a click asked for, if one did.
fn scroll_buttons<R>(ui: &mut Ui, t: &Tokens, scroll: &egui::scroll_area::ScrollAreaOutput<R>, tips: [&str; 2]) -> Option<f32> {
    let view = scroll.inner_rect;
    let max = (scroll.content_size.x - view.width()).max(0.0);
    if max < 1.0 {
        return None;
    }
    let offset = scroll.state.clamped_offset().x;
    let step = (view.width() * 0.6).max(120.0);
    let mut moved = None;
    for (left, show) in [(true, offset > 0.5), (false, offset < max - 0.5)] {
        if !show {
            continue;
        }
        let x = if left { view.min.x } else { view.max.x - SCROLL_BUTTON_W };
        let r = Rect::from_min_size(pos2(x, view.min.y), vec2(SCROLL_BUTTON_W, view.height()));
        let resp = ui.interact(r, scroll.id.with(left), Sense::click());
        let fill = if resp.hovered() { t.hover } else { t.ribbon };
        ui.painter().rect_filled(r, CornerRadius::same(4), fill);
        ui.painter().rect_stroke(r, CornerRadius::same(4), Stroke::new(1.0, t.border), egui::StrokeKind::Inside);
        let icon = if left { "chevron_left" } else { "chevron_right" };
        let ir = Rect::from_center_size(r.center(), vec2(16.0, 16.0));
        icons::paint(ui.painter(), ir, icon, t.text_dim, t.accent);
        let tip = if left { tips[0] } else { tips[1] };
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tip));
        if resp.on_hover_text(tip).clicked() {
            moved = Some(if left { (offset - step).max(0.0) } else { (offset + step).min(max) });
        }
    }
    moved
}

/// A horizontal scroll area (`area`, named `name`) without a scroll bar, with [`scroll_buttons`]
/// at its edges.
pub(crate) fn arrow_scroll_area<R>(
    ui: &mut Ui,
    t: &Tokens,
    name: &str,
    area: egui::ScrollArea,
    tips: [&str; 2],
    add: impl FnOnce(&mut Ui) -> R,
) -> egui::Id {
    // egui sets a scroll area's offset only as it is built, so a click moves it on the next frame.
    // It is asked for once, on a frame egui keeps: a discarded one doesn't move the area, and asking
    // on every frame would pin the area there against the wheel.
    let key = ui.make_persistent_id(("arrow_scroll_offset", name));
    // Not animated: an animated scroll-to request (even with no animation) waits as a target until
    // the next pass, so the next request, computed from the tab where it was still drawn, adds its
    // distance again and the strip runs past the active tab ([`follow_active`] asks on a few frames).
    let mut area = area.scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden).animated(false);
    let pending = ui.data(|d| d.get_temp::<f32>(key));
    if let Some(x) = pending {
        area = area.horizontal_scroll_offset(x);
    }
    let scroll = area.show(ui, add);
    if pending.is_some() && !ui.ctx().will_discard() {
        ui.data_mut(|d| d.remove_temp::<f32>(key));
    }
    if let Some(x) = scroll_buttons(ui, t, &scroll, tips) {
        ui.data_mut(|d| d.insert_temp(key, x));
        ui.ctx().request_repaint();
    }
    scroll.id
}

/// The collapse button at the right of the tab strip.
const COLLAPSE_W: f32 = 24.0;

/// The space between two tabs of the tab strip.
const TAB_GAP: f32 = 2.0;

/// The active tool indicator at the right of the tab strip, unless the Explore tool is on: its
/// label, in logical order (its accessible name; painted in display form), and width.
fn tool_indicator(app: &RustGisApp, ui: &Ui) -> Option<(String, f32)> {
    let tool = app.session.tool;
    if tool == Tool::Explore {
        return None;
    }
    let label = crate::i18n::fmt_raw("{tool} tool active · Esc to stop", &[("tool", tl_raw!(tool.label()))]);
    let w = text_w(ui, &crate::i18n::display(&label), regular(11.5)) + 18.0;
    Some((label, w))
}

fn tab_strip(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    ui.horizontal_centered(|ui| {
        ui.spacing_mut().item_spacing = vec2(2.0, 0.0);
        // The Project button opens the backstage.
        let pw = text_w(ui, tl!("Project"), semibold(12.5)) + 26.0;
        let (pr, presp) = ui.allocate_exact_size(vec2(pw, 26.0), Sense::click());
        presp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tl_raw!("Project")));
        let fill = if presp.hovered() { crate::theme::BRAND_DARK } else { crate::theme::BRAND };
        ui.painter().rect_filled(pr, CornerRadius::same(6), fill);
        ui.painter().text(pr.center(), Align2::CENTER_CENTER, tl!("Project"), semibold(12.5), egui::Color32::WHITE);
        if presp.on_hover_text(tl!("Open, save and create projects")).clicked() {
            app.ui.backstage = true;
        }
        ui.add_space(6.0);
        // RustGIS's tabs, extensions' and plugins' own tabs; the user can hide any of them.
        let mut tabs = all_tabs(app);
        tabs.retain(|(id, _)| !app.ui.hidden_tabs.iter().any(|h| h == id));
        // The tabs scroll between the Project button and the right-side controls (the collapse
        // button and the active tool indicator) when the window is too narrow for them.
        let tool = tool_indicator(app, ui);
        let tool_w = tool.as_ref().map_or(0.0, |(_, w)| w + ui.spacing().item_spacing.x);
        // At the narrowest its name gives way, down to its arrow and then nothing: the Project button and the tabs stay clear.
        let setup = setup_name(app, ui, ui.available_width() - COLLAPSE_W - 8.0 - tool_w - 60.0 - ui.spacing().item_spacing.x);
        let setup_w = setup.as_ref().map_or(0.0, |(_, w)| w + ui.spacing().item_spacing.x);
        let room = (ui.available_width() - COLLAPSE_W - 8.0 - tool_w - setup_w).max(60.0);
        // Each caption measured once, in semibold (the active tab's face) whichever tab is active, so
        // the tabs don't move as another is chosen; the tabs take those widths. Tighter tabs when the
        // window is too narrow for the usual padding, with the spacing between tabs left out of the room.
        let widths: Vec<f32> = tabs.iter().map(|(_, c)| text_w(ui, c, semibold(12.5))).collect();
        let text: f32 = widths.iter().sum();
        let gaps = tabs.len().saturating_sub(1) as f32 * TAB_GAP;
        let pad = ((room - gaps - text) / tabs.len().max(1) as f32).clamp(8.0, 22.0);
        let key = (app.ui.tab.clone(), room.round() as i32, text.round() as i32);
        let follow = follow_active(ui, egui::Id::unique("tab_strip_active"), key);
        let area = egui::ScrollArea::horizontal().id_salt("tab_strip").max_width(room);
        let tips = [tl!("Scroll the tabs left"), tl!("Scroll the tabs right")];
        arrow_scroll_area(ui, t, "tab_strip", area, tips, |ui| {
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing = vec2(TAB_GAP, 0.0);
                for ((tab, caption), caption_w) in tabs.iter().zip(&widths) {
                    let tab = tab.as_str();
                    let active = app.ui.tab == tab;
                    let font = if active { semibold(12.5) } else { regular(12.5) };
                    let shown = caption.as_str();
                    let w = caption_w + pad;
                    let (r, resp) = ui.allocate_exact_size(vec2(w, 32.0), Sense::click());
                    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, active, shown));
                    let body = Rect::from_min_max(pos2(r.min.x, r.min.y + 3.0), r.max);
                    if active {
                        ui.painter().rect_filled(body, CornerRadius { nw: 6, ne: 6, sw: 0, se: 0 }, t.ribbon);
                        ui.painter().rect_stroke(
                            body,
                            CornerRadius { nw: 6, ne: 6, sw: 0, se: 0 },
                            Stroke::new(1.0, t.border),
                            egui::StrokeKind::Inside,
                        );
                        ui.painter().rect_filled(
                            Rect::from_min_max(pos2(r.min.x + 1.0, r.max.y - 1.5), pos2(r.max.x - 1.0, r.max.y + 1.0)),
                            0.0,
                            t.ribbon,
                        );
                        let bar = t.accent;
                        ui.painter().rect_filled(
                            Rect::from_min_max(pos2(r.min.x + 8.0, r.max.y - 3.0), pos2(r.max.x - 8.0, r.max.y - 1.0)),
                            CornerRadius::same(1),
                            bar,
                        );
                    } else if resp.hovered() {
                        ui.painter().rect_filled(body.shrink2(vec2(1.0, 2.0)), CornerRadius::same(5), t.hover);
                    }
                    let color = if active { t.text } else { t.text_dim };
                    ui.painter().text(pos2(r.center().x, r.center().y + 1.5), Align2::CENTER_CENTER, shown, font, color);
                    if resp.double_clicked() {
                        let _ = app.run("ui.ribbon", Value::Null);
                    } else if resp.clicked() {
                        if app.ui.ribbon_minimized {
                            app.ui.ribbon_peek = !(app.ui.ribbon_peek && app.ui.tab == tab);
                        }
                        app.ui.tab = tab.to_string();
                    }
                    // A tab that became active (clicked, or opened by a command) scrolls
                    // into view, clear of the arrow buttons.
                    if active && follow {
                        scroll_tab_into_view(ui, r);
                    }
                }
            });
        });
        app.ui.tab_strip_rect = Some(ui.max_rect());
        // Right side: collapse/expand the ribbon, then the quick tool indicator.
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let (cr, cresp) = ui.allocate_exact_size(vec2(COLLAPSE_W, COLLAPSE_W), Sense::click());
            if cresp.hovered() {
                ui.painter().rect_filled(cr, CornerRadius::same(5), t.hover);
            }
            let icon = if app.ui.ribbon_minimized { "chevron_down" } else { "up" };
            icons::paint(ui.painter(), cr.shrink(5.0), icon, t.text_dim, t.accent);
            let title = if app.ui.ribbon_minimized { tl_raw!("Expand the ribbon") } else { tl_raw!("Collapse the ribbon") };
            cresp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, title));
            let shortcut = crate::keymap::shortcut_text(ui.ctx(), app, "ui.ribbon", &Value::Null);
            let tip = if shortcut.is_empty() {
                crate::i18n::fmt("{title}", &[("title", title)])
            } else {
                crate::i18n::fmt("{title} ({shortcut})", &[("title", title), ("shortcut", &shortcut)])
            };
            if cresp.on_hover_text(tip).clicked() {
                let _ = app.run("ui.ribbon", Value::Null);
            }
            if let Some((label, w)) = tool {
                let (r, resp) = ui.allocate_exact_size(vec2(w, 22.0), Sense::click());
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
                ui.painter().rect_filled(r, CornerRadius::same(11), t.checked);
                ui.painter().text(r.center(), Align2::CENTER_CENTER, crate::i18n::display(&label), regular(11.5), t.accent_text);
                if resp.clicked() {
                    app.session.tool = Tool::Explore;
                    app.map.cancel_sketch();
                }
            }
            if let Some((name, w)) = setup {
                let (r, resp) = ui.allocate_exact_size(vec2(w, 22.0), Sense::click());
                let said = crate::i18n::fmt("Setup {name}", &[("name", app.setup.name().unwrap_or_default())]);
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &said));
                let fill = if resp.hovered() { t.hover } else { t.ribbon };
                ui.painter().rect_filled(r, CornerRadius::same(11), fill);
                ui.painter().rect_stroke(r, CornerRadius::same(11), Stroke::new(1.0, t.border), egui::StrokeKind::Inside);
                let arrow = Rect::from_center_size(pos2(r.max.x - 14.0, r.center().y), vec2(12.0, 12.0));
                icons::paint(ui.painter(), arrow, "chevron_down", t.text_dim, t.accent);
                let drawn = crate::i18n::display(&name);
                ui.painter().text(pos2(r.min.x + 10.0, r.center().y), Align2::LEFT_CENTER, drawn, regular(11.5), t.text);
                let resp = resp.on_hover_text(tl!("The setup in use until RustGIS closes. Your own settings aren't changed."));
                crate::widgets::show_menu(&resp, egui::PopupCloseBehavior::CloseOnClickOutside, |ui| crate::setup::menu(app, ui));
            }
        });
    });
}

/// The setup in use at the right of the tab strip: its name, cut to 24 characters and to `room`
/// points, and its width. With no room for a letter it is the menu's arrow alone, and with none for
/// that (the narrowest window, while a tool is active) it isn't drawn.
fn setup_name(app: &RustGisApp, ui: &Ui, room: f32) -> Option<(String, f32)> {
    let name = app.setup.name()?;
    let count = name.chars().count();
    for take in (1..=count.min(24)).rev() {
        let mut shown: String = name.chars().take(take).collect();
        if take < count {
            shown.push('…');
        }
        let w = text_w(ui, &crate::i18n::display(&shown), regular(11.5)) + 34.0;
        if w <= room {
            return Some((shown, w));
        }
    }
    (room >= 28.0).then(|| (String::new(), 28.0))
}

fn tool_btn(ui: &mut Ui, app: &mut RustGisApp, icon: &str, label: &str, desc: &str, tool: Tool) {
    let checked = app.session.tool == tool;
    let r = big(ui, app, icon, label, desc, "tool.set", json!({"tool": tool.code()}), checked, false);
    if r.clicked() {
        app.map.cancel_sketch();
    }
}

/// The Clipboard group of the Edit tab.
fn clipboard_group(app: &mut RustGisApp, ui: &mut Ui) {
    group(ui, "Clipboard", |ui| {
        big_menu(ui, app, "paste", "Paste", "Paste copied features into the selected layer, or as a new layer.", |ui, app| {
            menu_item(ui, app, "paste", "Paste", "edit.paste", Value::Null);
            menu_item(ui, app, "paste", "Paste Special (as a new layer)", "edit.pasteSpecial", Value::Null);
        });
        col(ui, |ui| {
            small(ui, app, "cut", "Cut", "Copy the selected features and delete them.", "ui.cut", Value::Null, false);
            small(ui, app, "copy", "Copy", "Copy the selected features (also as GeoJSON text).", "ui.copy", Value::Null, false);
            small(ui, app, "copy_path", "Copy Path", "Copy the selected layer's data source path.", "ui.copyPath", Value::Null, false);
        });
    });
}

fn home_tab(app: &mut RustGisApp, ui: &mut Ui) {
    // New maps and layouts first: where work starts (#328).
    project_group(app, ui);
    group(ui, "Navigate", |ui| {
        tool_btn(
            ui,
            app,
            "explore",
            "Pan",
            "Pan with the mouse, zoom with the wheel and click features to see their attributes.",
            Tool::Explore,
        );
        big_menu(ui, app, "bookmark", "Bookmarks", "Go to a saved extent or save the current one.", |ui, app| {
            let names: Vec<String> = app.session.map().bookmarks.iter().map(|b| b.name.clone()).collect();
            if names.is_empty() {
                ui.label(egui::RichText::new(tl!("No bookmarks yet")).weak());
            }
            for n in names {
                // The name goes to the bookmark; the button at the right removes it.
                let (go, remove) = egui::Sides::new().show(
                    ui,
                    |ui| ui.add(egui::Button::new(n.as_str()).frame(false).min_size(vec2(0.0, 26.0))).clicked(),
                    |ui| {
                        let tip = crate::i18n::fmt("Remove {name}", &[("name", &n)]);
                        let r = crate::widgets::icon_button(ui, "delete", &tip);
                        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &tip));
                        r.clicked()
                    },
                );
                if go {
                    let _ = app.run("bookmark.go", json!({"name": n}));
                    ui.close();
                }
                if remove {
                    let _ = app.run("bookmark.remove", json!({"name": n}));
                }
            }
            ui.separator();
            menu_item(ui, app, "bookmark_new", "New Bookmark…", "ui.dialog", json!({"name": "bookmark"}));
            // Every map's bookmarks, renamed, described, updated and ordered in place (#351).
            menu_item(ui, app, "pane_right", "Manage Bookmarks", "ui.pane.bookmarks", Value::Null);
            // The files apart from the bookmarks themselves.
            ui.separator();
            menu_item(ui, app, "bookmark_import", "Import Bookmarks…", "ui.openItem", json!({"kind": "bookmarks"}));
            menu_item(ui, app, "bookmark_export", "Export Bookmarks…", "ui.saveItem", json!({"kind": "bookmarks"}));
        });
        col(ui, |ui| {
            small(ui, app, "zoom_full", "Full Extent", "Zoom to the extent of all layers.", "map.zoomFull", Value::Null, false);
            small(ui, app, "zoom_in", "Zoom In", "Zoom in on the centre of the map.", "map.zoomIn", Value::Null, false);
            small(ui, app, "zoom_out", "Zoom Out", "Zoom out from the centre of the map.", "map.zoomOut", Value::Null, false);
        });
        col(ui, |ui| {
            small(ui, app, "prev_extent", "Previous", "Go back to the previous extent.", "map.prevExtent", Value::Null, false);
            small(ui, app, "next_extent", "Next", "Go forward to the next extent.", "map.nextExtent", Value::Null, false);
            small(
                ui,
                app,
                "zoom_box",
                "Zoom Box",
                "Drag a box to zoom into.",
                "tool.set",
                json!({"tool": "zoomIn"}),
                app.session.tool == Tool::ZoomIn,
            );
        });
        col(ui, |ui| {
            let fp = app.session.map().view.first_person;
            small_menu(
                ui,
                app,
                "explore",
                if fp { "First-Person" } else { "Planar" },
                "Navigate with the mouse (planar) or walk with W A S D, Q and E (first-person).",
                move |ui, app| {
                    if choice_row(ui, !fp, tl!("Planar Navigation")).clicked() {
                        let _ = app.run("map.navigation", json!({"mode": "planar"}));
                        ui.close();
                    }
                    if choice_row(ui, fp, tl!("First-Person Navigation")).clicked() {
                        let _ = app.run("map.navigation", json!({"mode": "firstPerson"}));
                        ui.close();
                    }
                },
            );
            let mode = app.session.map().popup_mode;
            small_menu(ui, app, "popup", "Identify", "Choose which layers a click identifies.", |ui, app| {
                for m in rustgis_engine::map::PopupMode::ALL {
                    if choice_row(ui, mode == m, tl!(m.label())).clicked() {
                        let _ = app.run("map.popupMode", json!({"mode": m.code()}));
                        ui.close();
                    }
                }
            });
            small_menu(ui, app, "search", "Locate", "Find a place by coordinates, name, or address.", |ui, app| {
                menu_item(ui, app, "goto_xy", "By Coordinates…", "ui.dialog", json!({"name": "goToXY"}));
                menu_item(ui, app, "search", "By Place or Address…", "ui.dialog", json!({"name": "findPlace"}));
            });
        });
        let on = app.ui.right == Some(crate::RightPane::Directions);
        big(
            ui,
            app,
            "directions",
            "Directions",
            "Plan a route between places and follow it turn by turn (Valhalla, on OpenStreetMap data).",
            "ui.pane.directions",
            Value::Null,
            on,
            false,
        );
    });
    group(ui, "Add", |ui| {
        big_form_menu(ui, app, "basemap", "Basemap", "Change the map's backdrop.", basemap_gallery);
        big_split_menu(
            ui,
            app,
            "add_data",
            "Add\nData",
            "Add a data file to the map.",
            "ui.addData",
            Value::Null,
            false,
            "Add Data options",
            "Add data from another source or use a data-adding option.",
            true,
            |ui, app| {
                menu_item(ui, app, "table", "Delimited Text…", "ui.addDelimited", Value::Null);
                menu_item(ui, app, "drawing", "DXF…", "ui.addDxf", Value::Null);
                menu_item(ui, app, "locate", "Geocode Addresses…", "ui.dialog", json!({"name": "geocode"}));
                menu_item(ui, app, "link", "From URL…", "ui.addUrl", Value::Null);
                menu_item(ui, app, "globe_view", "From Service…", "ui.addService", Value::Null);
                menu_item(ui, app, "cube", "Zarr…", "ui.dialog", json!({"name": "zarr"}));
                // Databases are read through DuckDB, a program the browser can't run. A phone keeps
                // the row: its PostGIS, MySQL and SQL Server connections need no program, and a
                // DuckDB database refused there says why (#1902).
                #[cfg(not(target_arch = "wasm32"))]
                menu_item(ui, app, "database", "Database…", "ui.dialog", json!({"name": "addDatabase"}));
                #[cfg(not(target_arch = "wasm32"))]
                menu_item(ui, app, "table_edit", "Edit GeoPackage Table…", "ui.dialog", json!({"name": "gpkgAddLayer"}));
                menu_item(ui, app, "bucket", "S3…", "ui.dialog", json!({"name": "s3"}));
                submenu_row(ui, "connection", tl!("New Connection"), |ui| {
                    for (kind, label) in crate::connectionui::KINDS {
                        // Database drivers aren't built for the browser.
                        if cfg!(target_arch = "wasm32") && rustgis_engine::connections::DATABASE_KINDS.contains(&kind) {
                            continue;
                        }
                        menu_item(ui, app, crate::connectionui::icon(kind), label, "ui.connection", json!({"kind": kind}));
                        // An Esri enterprise geodatabase is a SQL Server connection, entered as
                        // ArcGIS Pro asks for it or from its .sde file.
                        if kind == "sqlserver" {
                            let form = json!({"kind": "sqlserver", "form": true});
                            menu_item(ui, app, "database", "Enterprise Geodatabase…", "ui.connection", form);
                        }
                    }
                });
                menu_item(ui, app, "graphics_layer", "Graphics Layer", "graphics.newLayer", Value::Null);
                #[cfg(not(target_arch = "wasm32"))]
                menu_item(ui, app, "add_folder", "Add Folder…", "ui.addFolder", Value::Null);
                // A file with several layers (a geodatabase, a GeoPackage) asks which to add.
                #[cfg(not(target_arch = "wasm32"))]
                {
                    let mut ask = app.ui.ask_layers;
                    let resp = ui
                        .checkbox(&mut ask, tl!("Ask Which Layers to Add"))
                        .on_hover_text(tl!("When a file holds several layers, choose the ones to add instead of adding them all."));
                    if resp.clicked() {
                        let _ = app.run("ui.askLayers", json!({"on": ask}));
                    }
                }
                #[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
                {
                    let mut ask = app.ui.ask_packages_folder;
                    let resp = ui.checkbox(&mut ask, tl!("Ask Where to Unpack Packages")).on_hover_text(tl!(
                        "Choose a folder each time you add an ArcGIS package, instead of unpacking it to the packages folder. RUSTGIS_PACKAGES_DIR, when set, is used without asking."
                    ));
                    if resp.clicked() {
                        let _ = app.run("ui.askPackagesFolder", json!({"on": ask}));
                    }
                }
                ui.separator();
                sample_data_gallery(ui, app);
            },
        );
        big(
            ui,
            app,
            "web_map",
            "Data\nSources",
            "Show or hide the Data Sources pane.",
            "ui.pane.sources",
            Value::Null,
            app.ui.left == Some(crate::LeftPane::Sources),
            false,
        );
        big_menu(ui, app, "web_data", "Web\nData", "Add data from public web services and catalogs.", web_data_menu);
    });
    group(ui, "Selection", |ui| {
        let checked = app.session.tool == Tool::Select;
        let (primary, _) = big_split_menu(
            ui,
            app,
            "select",
            "Select",
            "Click or drag a box to select features. Shift adds, Ctrl removes.",
            "tool.set",
            json!({"tool": "select"}),
            checked,
            "Select options",
            "Choose polygon, lasso, or radius selection.",
            true,
            |ui, app| {
                for tool in [Tool::SelectPolygon, Tool::SelectLasso, Tool::SelectRadius] {
                    let row = choice_row(ui, app.session.tool == tool, tl!(tool.label()));
                    let row = if tool == Tool::SelectRadius {
                        row.on_hover_text(tl!(
                            "Approximate local-distance selection. The retained geographic prefilter can exclude features near the outline."
                        ))
                    } else {
                        row
                    };
                    if row.clicked() && app.run("tool.set", json!({"tool": tool.code()})).is_ok() {
                        app.map.cancel_sketch();
                        ui.close();
                    }
                }
            },
        );
        if primary.clicked() {
            app.map.cancel_sketch();
        }
        big(
            ui,
            app,
            "select_attr",
            "Select By\nAttributes",
            "Select features with a SQL expression.",
            "ui.dialog",
            json!({"name": "selectByAttributes"}),
            false,
            false,
        );
        big(
            ui,
            app,
            "select_loc",
            "Select By\nLocation",
            "Select features that intersect another layer.",
            "ui.gp.open",
            json!({"tool": "selectByLocation"}),
            false,
            false,
        );
        col(ui, |ui| {
            small(ui, app, "clear_sel", "Clear", "Clear the selection in every layer.", "select.clear", Value::Null, false);
            small(ui, app, "zoom_sel", "Zoom To", "Zoom to the selected features.", "select.zoomTo", Value::Null, false);
            small(ui, app, "table", "Attributes", "Open the attribute table of the selected layer.", "table.open", Value::Null, false);
        });
    });
    group(ui, "Inspect", |ui| {
        let active = matches!(app.session.tool, Tool::Measure | Tool::MeasureArea);
        // The tool and the units are two settings, so a pick leaves the menu open.
        let menu = holds_settings(|ui, app| {
            for tool in [Tool::Measure, Tool::MeasureArea] {
                let row = ui.radio(app.session.tool == tool, tl!(tool.label()));
                if row.clicked() {
                    let _ = app.run("tool.set", json!({"tool": tool.code()}));
                    app.map.cancel_sketch();
                }
                picked(ui, &row);
            }
            ui.separator();
            ui.label(tl!("Measurement units"));
            for (imperial, units, label) in [(false, "metric", "Metric"), (true, "imperial", "Imperial")] {
                let row = ui.radio(app.ui.measurement_imperial == imperial, tl!(label));
                if row.clicked() {
                    let _ = app.run("ui.measurementUnits", json!({"units": units}));
                }
                picked(ui, &row);
            }
        });
        big_lit_form_menu(ui, app, "measure", "Measure", "Measure geodesic distances and areas on the map.", active, menu);
        small(
            ui,
            app,
            "chart",
            "Infographics",
            "Counts, totals and top categories of what's in view.",
            "ui.pane.infographics",
            Value::Null,
            app.ui.right == Some(RightPane::Infographics),
        );
    });
}

/// The Web Data menu: public web services and catalogs, the ones covering the world in one
/// alphabetical list (a service fits one place, where a list by topic would leave it in several).
/// Services covering one country go in a submenu named after it.
fn web_data_menu(ui: &mut Ui, app: &mut RustGisApp) {
    let svc = |id: &str| json!({"service": id});
    let pane = |name: &str| json!({"name": name});
    menu_item(ui, app, "", "ArcGIS Portal…", "ui.searchOpenData", svc("arcgis-portal"));
    menu_item(ui, app, "", "Boundaries…", "ui.dialog", pane("boundaries"));
    menu_item(ui, app, "", "Copernicus Data Space…", "ui.dialog", pane("copernicus"));
    menu_item(ui, app, "", "Data Cubes…", "ui.dialog", pane("dataCubes"));
    menu_item(ui, app, "", "Dynamical…", "ui.searchOpenData", svc("dynamical"));
    menu_item(ui, app, "", "Earthdata GIS…", "ui.searchOpenData", svc("earthdata-gis"));
    menu_item(ui, app, "", "Fields of the World…", "ui.dialog", pane("fieldsOfTheWorld"));
    menu_item(ui, app, "", "GeoLens…", "ui.searchOpenData", svc("geolens"));
    menu_item(ui, app, "", "Hugging Face…", "ui.searchOpenData", svc("huggingface"));
    menu_item(ui, app, "", "NASA Earthaccess…", "ui.dialog", pane("earthaccess"));
    menu_item(ui, app, "", "NASA Earthdata…", "ui.dialog", pane("nasaEarthdata"));
    menu_item(ui, app, "", "Natural Earth…", "ui.dialog", pane("naturalEarth"));
    menu_item(ui, app, "", "Ocean Data Platform…", "ui.searchOpenData", svc("ocean-data"));
    menu_item(ui, app, "", "OpenAerialMap…", "ui.searchOpenData", svc("openaerialmap"));
    menu_item(ui, app, "", "OpenStreetMap…", "ui.dialog", pane("osm"));
    menu_item(ui, app, "", "Overture Maps…", "ui.dialog", pane("overture"));
    menu_item(ui, app, "", "Planet Open Data…", "ui.stac.planet", Value::Null);
    menu_item(ui, app, "", "Portolan…", "ui.stac.portolan", Value::Null);
    menu_item(ui, app, "", "Satellite Embeddings…", "ui.dialog", pane("embeddings"));
    menu_item(ui, app, "", "Search Open Data…", "ui.searchOpenData", Value::Null);
    menu_item(ui, app, "", "Sentinel-2 Explorer…", "ui.stac.sentinel2", Value::Null);
    menu_item(ui, app, "", "Source Cooperative…", "ui.dialog", pane("sourcecoop"));
    menu_item(ui, app, "", "STAC Search…", "ui.stac", Value::Null);
    menu_item(ui, app, "", "Vantor…", "ui.stac.vantor", Value::Null);
    ui.separator();
    submenu_row(ui, "", tl!("France"), |ui| {
        menu_item(ui, app, "", "IGN LiDAR HD…", "ui.searchOpenData", svc("ign-lidar"));
    });
    submenu_row(ui, "", tl!("United States"), |ui| {
        menu_item(ui, app, "", "EnviroAtlas…", "ui.dialog", pane("enviroAtlas"));
        menu_item(ui, app, "", "FEMA NFHL…", "ui.dialog", pane("femaNfhl"));
        menu_item(ui, app, "", "Tennessee GIS…", "ui.searchOpenData", svc("tennessee"));
        menu_item(ui, app, "", "The National Map…", "ui.dialog", pane("nationalMap"));
        menu_item(ui, app, "", "US Federal GIS…", "ui.searchOpenData", svc("us-federal"));
        menu_item(ui, app, "", "US Local GIS…", "ui.searchOpenData", svc("us-local"));
        menu_item(ui, app, "", "US State GIS…", "ui.searchOpenData", svc("us-state"));
        menu_item(ui, app, "", "USGS 3DEP DEM…", "ui.searchOpenData", svc("usgs-dem"));
        menu_item(ui, app, "", "USGS LiDAR…", "ui.stac.usgsLidar", Value::Null);
        menu_item(ui, app, "", "USGS NLDI…", "ui.dialog", pane("nldi"));
    });
}

/// The icon of sample layer `name`: its geometry's.
pub(crate) fn sample_icon(name: &str) -> &'static str {
    match name {
        "countries" | "lakes" => "polygon_layer",
        "cities" => "point_layer",
        "rivers" => "line_layer",
        _ => "map",
    }
}

/// The sample layers, each with its geometry's icon: in the Add Data menu and the Add Sample dialog.
pub(crate) fn sample_data_gallery(ui: &mut Ui, app: &mut RustGisApp) {
    ui.label(egui::RichText::new(tl!("Sample data (Natural Earth)")).small().weak());
    for (name, label) in
        [("countries", "World Countries"), ("cities", "Populated Places"), ("rivers", "Major Rivers"), ("lakes", "Major Lakes")]
    {
        menu_item(ui, app, sample_icon(name), label, "layer.addSample", json!({"name": name}));
    }
}

/// The page's colour (#2855), under Page Size. The picker is drawn in the menu itself, as the
/// blank basemap's paper is: a colour button's picker is a popup of its own, and opening it would
/// close the menu.
fn page_color(ui: &mut Ui, app: &mut RustGisApp, li: usize, layout: &rustgis_engine::map::layout::Layout) {
    let white = rustgis_engine::map::Rgba::rgb(0xFF, 0xFF, 0xFF);
    ui.separator();
    egui::CollapsingHeader::new(tl!("Page color")).id_salt("page_color").show(ui, |ui| {
        if let Some(c) = opaque_picker(ui, app, layout.paper.unwrap_or(white))
            && let Err(e) = app.run("layout.page", json!({"layout": li, "color": c.hex()}))
        {
            app.session.notify(e, true);
        }
        if ui.add_enabled(layout.paper.is_some(), egui::Button::new(tl!("White"))).clicked()
            && let Err(e) = app.run("layout.page", json!({"layout": li, "color": null}))
        {
            app.session.notify(e, true);
        }
    });
}

/// The blank basemap's paper colour (#2532), while the map is on it with no web basemap over it:
/// the colour a map frame shows on a coloured page. The picker is drawn in the gallery itself: a
/// colour button's picker is a popup of its own, and opening it would close this menu.
fn blank_paper(ui: &mut Ui, app: &mut RustGisApp) {
    let map = app.session.map();
    if map.basemap != Basemap::Blank || !map.tiles.iter().all(|t| t.overlay) {
        return;
    }
    let fixed = map.paper;
    ui.add_space(6.0);
    egui::CollapsingHeader::new(tl!("Paper color")).id_salt("blank_paper").show(ui, |ui| {
        let current = fixed.unwrap_or_else(|| crate::theme::rgba(Tokens::get(ui.ctx()).canvas));
        if let Some(c) = opaque_picker(ui, app, current) {
            let _ = app.run("map.basemap", json!({"name": "blank", "color": c.hex(), "keepTiles": true}));
        }
        if ui.add_enabled(fixed.is_some(), egui::Button::new(tl!("Use theme color"))).clicked() {
            let _ = app.run("map.basemap", json!({"name": "blank", "color": null, "keepTiles": true}));
        }
    });
}

/// An opaque colour picker drawn in place, from `current`: the colour picked, its drag one step
/// to undo. Drawn in the menu or gallery itself, as a colour button's picker is a popup of its own
/// and opening it would close them.
fn opaque_picker(ui: &mut Ui, app: &mut RustGisApp, current: rustgis_engine::map::Rgba) -> Option<rustgis_engine::map::Rgba> {
    let (response, picked) = opaque_choice(ui, current);
    if picked.is_some() {
        crate::widgets::one_step_per_press(app, &response);
    }
    picked
}

/// [`opaque_picker`] for a colour that isn't an edit to undo: the picker, and the colour picked.
fn opaque_choice(ui: &mut Ui, current: rustgis_engine::map::Rgba) -> (egui::Response, Option<rustgis_engine::map::Rgba>) {
    let mut c = crate::theme::c32(current);
    let picked = ui.scope(|ui| egui::color_picker::color_picker_color32(ui, &mut c, egui::color_picker::Alpha::Opaque));
    let [r, g, b, _] = c.to_srgba_unmultiplied();
    let colour = rustgis_engine::map::Rgba::rgb(r, g, b);
    // egui's round trip through its own colour model can report a change that isn't one: only a
    // colour that differs is picked, and only then is an undo step begun.
    let changed = picked.inner && colour != current.with_alpha(255);
    (picked.response, changed.then_some(colour))
}

/// [`opaque_picker`] keeping the colour's transparency: a translucent colour stays so, its red,
/// green and blue kept at no opacity, and only an edit gives a colour, as
/// [`crate::widgets::rgba_button`] picks one.
///
/// The response is the picker's, a `Group` a caller can name with `labelled_by`: a plain scope's
/// node is one screen readers never see.
fn alpha_picker(
    ui: &mut Ui,
    app: &mut RustGisApp,
    current: rustgis_engine::map::Rgba,
) -> (egui::Response, Option<rustgis_engine::map::Rgba>) {
    // The picker's own state while it shows this colour: the hue stays where it was on black or grey.
    let id = ui.next_auto_id().with("alpha_picker");
    let kept = ui.data(|d| d.get_temp::<([u8; 4], egui::ecolor::Hsva)>(id)).filter(|(c, _)| *c == current.0);
    let mut hsva = kept.map_or_else(
        || {
            // From the channels as saved: through a premultiplied colour, none is left at no opacity.
            let mut hsva = egui::ecolor::Hsva::from_srgb([current.r(), current.g(), current.b()]);
            hsva.a = f32::from(current.a()) / 255.0;
            hsva
        },
        |(_, hsva)| hsva,
    );
    let before = hsva;
    let changed = ui.scope_builder(egui::UiBuilder::new().accessibility_role(egui::accesskit::Role::Group), |ui| {
        egui::color_picker::color_picker_hsva_2d(ui, &mut hsva, egui::color_picker::Alpha::OnlyBlend)
    });
    let shown = crate::widgets::picked_colour(hsva, before, current);
    // egui's round trip through its own colour model can report a change that isn't one.
    let picked = (changed.inner && shown != current).then_some(shown);
    ui.data_mut(|d| d.insert_temp(id, (picked.unwrap_or(current).0, hsva)));
    if picked.is_some() {
        crate::widgets::one_step_per_press(app, &changed.response);
    }
    (changed.response, picked)
}

pub(crate) fn basemap_gallery(ui: &mut Ui, app: &mut RustGisApp) {
    let t = Tokens::get(ui.ctx());
    ui.label(egui::RichText::new(tl!("Basemaps")).font(semibold(12.5)));
    ui.add_space(4.0);
    egui::Grid::new("basemaps").spacing(vec2(8.0, 8.0)).show(ui, |ui| {
        for (i, b) in Basemap::ALL.into_iter().enumerate() {
            let (water, land, outline, _) = b.palette();
            let (r, resp) = ui.allocate_exact_size(vec2(92.0, 74.0), Sense::click());
            // Web basemaps cover the built-in one.
            let sel = app.session.map().basemap == b && app.session.map().tiles.iter().all(|t| t.overlay);
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, sel, tl!(b.label())));
            let thumb = Rect::from_min_size(r.min + vec2(4.0, 4.0), vec2(84.0, 48.0));
            ui.painter().rect_filled(thumb, CornerRadius::same(4), crate::theme::c32(water));
            // A little continent.
            let pts = [(0.18, 0.3), (0.42, 0.18), (0.6, 0.35), (0.55, 0.7), (0.3, 0.82), (0.15, 0.6)];
            let poly: Vec<egui::Pos2> =
                pts.iter().map(|(x, y)| pos2(thumb.min.x + x * thumb.width(), thumb.min.y + y * thumb.height())).collect();
            ui.painter().add(egui::Shape::convex_polygon(poly, crate::theme::c32(land), Stroke::new(1.0, crate::theme::c32(outline))));
            let poly2: Vec<egui::Pos2> = [(0.68, 0.22), (0.88, 0.3), (0.84, 0.55), (0.7, 0.5)]
                .iter()
                .map(|(x, y)| pos2(thumb.min.x + x * thumb.width(), thumb.min.y + y * thumb.height()))
                .collect();
            ui.painter().add(egui::Shape::convex_polygon(poly2, crate::theme::c32(land), Stroke::new(1.0, crate::theme::c32(outline))));
            if sel || resp.hovered() {
                ui.painter().rect_stroke(
                    r,
                    CornerRadius::same(6),
                    Stroke::new(if sel { 2.0 } else { 1.0 }, t.accent),
                    egui::StrokeKind::Inside,
                );
            }
            ui.painter().text(pos2(r.center().x, r.max.y - 11.0), Align2::CENTER_CENTER, tl!(b.label()), regular(11.5), t.text);
            if resp.clicked() {
                let _ = app.run("map.basemap", json!({"name": b.code()}));
                ui.close();
            }
            if i % 3 == 2 {
                ui.end_row();
            }
        }
    });
    blank_paper(ui, app);
    web_basemaps(ui, app, &t);
    planet_basemaps(ui, app);
    tile_layers(ui, app, &t);
}

/// The celestial body switcher's menu (the Layers pane's planet button): picking a body moves the
/// map there, with one of its basemaps; the Earth selects USGS Imagery.
pub fn body_menu(ui: &mut Ui, app: &mut RustGisApp) {
    ui.label(egui::RichText::new(tl!("Celestial Body")).font(semibold(12.0)));
    let current = app.session.map().body().id;
    for b in rustgis_engine::geom::BODIES {
        if choice_row(ui, b.id == current, tl!(b.name)).clicked() {
            let _ = app.run("map.body", json!({"name": b.id}));
            ui.close();
        }
    }
}

/// The celestial bodies, and the basemaps of the one the map is on (#223).
fn planet_basemaps(ui: &mut Ui, app: &mut RustGisApp) {
    ui.add_space(6.0);
    ui.separator();
    ui.label(egui::RichText::new(tl!("Celestial Bodies")).font(semibold(12.5)));
    ui.add_space(2.0);
    let body = app.session.map().body();
    ui.horizontal_wrapped(|ui| {
        ui.set_max_width(300.0);
        ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
        for b in rustgis_engine::geom::BODIES {
            let tip = tl!("Measure on this body, with one of its basemaps.");
            if ui.add(egui::Button::selectable(b.id == body.id, tl!(b.name))).on_hover_text(tip).clicked() {
                let _ = app.run("map.body", json!({"name": b.id}));
                ui.close();
            }
        }
    });
    if body.is_earth() {
        return;
    }
    ui.add_space(4.0);
    let shown: Vec<String> = app.session.map().tiles.iter().filter(|l| !l.overlay && l.draws()).map(|l| l.id.clone()).collect();
    egui::Grid::new("planet-basemaps").spacing(vec2(6.0, 4.0)).show(ui, |ui| {
        for (i, m) in rustgis_engine::map::planets::basemaps_of(body.id).enumerate() {
            let sel = shown.first().map(String::as_str) == Some(m.id);
            let resp = ui.add_sized(vec2(140.0, 22.0), egui::Button::selectable(sel, m.name).truncate()).on_hover_text(m.attribution);
            if resp.clicked() {
                let _ = app.run("map.body", json!({"name": body.id, "basemap": m.id}));
                ui.close();
            }
            if i % 2 == 1 {
                ui.end_row();
            }
        }
    });
}

const OPENFREEMAP: &str = "OpenFreeMap © OpenMapTiles Data from OpenStreetMap";

/// Web basemaps that need no API key, offered next to the built-in ones:
/// (id, name, kind, url, attribution, max zoom).
const WEB_BASEMAPS: [(&str, &str, &str, &str, &str, u8); 6] = [
    ("openfreemap-liberty", "OpenFreeMap Liberty", "style", "https://tiles.openfreemap.org/styles/liberty", OPENFREEMAP, 14),
    ("openfreemap-bright", "OpenFreeMap Bright", "style", "https://tiles.openfreemap.org/styles/bright", OPENFREEMAP, 14),
    ("openfreemap-positron", "OpenFreeMap Positron", "style", "https://tiles.openfreemap.org/styles/positron", OPENFREEMAP, 14),
    ("openfreemap-dark", "OpenFreeMap Dark", "style", "https://tiles.openfreemap.org/styles/dark", OPENFREEMAP, 14),
    ("openfreemap-fiord", "OpenFreeMap Fiord", "style", "https://tiles.openfreemap.org/styles/fiord", OPENFREEMAP, 14),
    (EARTH_BASEMAP.id, EARTH_BASEMAP.name, "raster", EARTH_BASEMAP.url, EARTH_BASEMAP.attribution, EARTH_BASEMAP.max_zoom),
];

/// The id of the registry plugin with many more web basemaps.
const BASEMAPS_PLUGIN: &str = "basemaps";

/// Web basemaps (OpenFreeMap, USGS) that replace the other tile basemaps or stack on them, and
/// where to get more.
fn web_basemaps(ui: &mut Ui, app: &mut RustGisApp, t: &Tokens) {
    ui.add_space(6.0);
    ui.separator();
    ui.label(egui::RichText::new(tl!("Web Basemaps")).font(semibold(12.5)));
    ui.add_space(2.0);
    // Stacked: a web basemap goes over the others (to blend with them in the Layers pane)
    // rather than replacing them.
    let stack_id = egui::Id::unique("web-basemaps-stack");
    let mut stack = ui.data_mut(|d| *d.get_persisted_mut_or_default::<bool>(stack_id));
    let resp = ui.checkbox(&mut stack, tl!("Stack on the current basemaps"));
    let tip =
        tl!("Add a web basemap over the others instead of replacing them, to blend it with them. Click one that shows to take it off.");
    if resp.on_hover_text(tip).changed() {
        ui.data_mut(|d| d.insert_persisted(stack_id, stack));
    }
    // The web basemaps showing: the one on top, or every one when stacking.
    let shown: Vec<String> = app.session.map().tiles.iter().filter(|l| !l.overlay && l.draws()).map(|l| l.id.clone()).collect();
    egui::Grid::new("web-basemaps").spacing(vec2(6.0, 4.0)).show(ui, |ui| {
        for (i, (id, name, kind, url, attribution, max_zoom)) in WEB_BASEMAPS.into_iter().enumerate() {
            let sel = if stack { shown.iter().any(|s| s == id) } else { shown.first().map(String::as_str) == Some(id) };
            let resp = ui.add_sized(vec2(140.0, 22.0), egui::Button::selectable(sel, name)).on_hover_text(url);
            if resp.clicked() {
                // Stacking, a shown basemap's button takes it off, keeping the others' blending;
                // adding it again would replace it with a fresh layer on top.
                let _ = if stack && sel {
                    app.run("map.removeTiles", json!({"id": id}))
                } else {
                    let mut p = json!({"url": url, "kind": kind, "name": name, "attribution": attribution, "id": id, "replace": !stack});
                    // A style reads its own zoom range: given one, map.addTiles says it ignored it.
                    if kind == "raster" {
                        p["maxZoom"] = json!(max_zoom);
                    }
                    app.run("map.addTiles", p)
                };
                ui.close();
            }
            if i % 2 == 1 {
                ui.end_row();
            }
        }
    });
    ui.add_space(4.0);
    // The plugin's tab when it shows; else the Plugin Manager, to turn the plugin on or install it.
    let tab = plugin_tab_id(BASEMAPS_PLUGIN);
    let (ask, link, hint, then) = if plugin_tabs(app).iter().any(|(id, _)| *id == tab) {
        (tl!("More basemaps:"), tl!("Open the Basemaps tab"), tl!("The Basemaps plugin's tab of public basemaps."), None)
    } else if rustgis_engine::plugins::get(BASEMAPS_PLUGIN).is_some() {
        (
            tl!("More basemaps:"),
            tl!("Turn on the Basemaps plugin"),
            tl!("It's installed but turned off: turn it on in the Plugin Manager."),
            Some(json!({"open": true, "tab": "installed"})),
        )
    } else {
        (
            tl!("Want more basemaps?"),
            tl!("Install the Basemaps plugin"),
            tl!("OpenStreetMap, Esri, USGS, NASA and more, from the plugin registry."),
            Some(json!({"open": true, "tab": "browse", "filter": BASEMAPS_PLUGIN})),
        )
    };
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        // Each whole, so a narrow menu puts the link on a line of its own rather than wrapping
        // both into each other.
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
        ui.label(egui::RichText::new(ask).weak().small());
        let resp = ui.add(egui::Link::new(egui::RichText::new(link).small().color(t.accent)));
        if resp.on_hover_text(hint).clicked() {
            match then {
                Some(p) => {
                    let _ = app.run("ui.plugins", p);
                }
                None => app.ui.tab = tab.clone(),
            }
            ui.close();
        }
    });
}

/// The map's web tile layers (top first, in the drawing order): shown, opacity, order among
/// them and removal, and adding one.
fn tile_layers(ui: &mut Ui, app: &mut RustGisApp, t: &Tokens) {
    ui.add_space(6.0);
    ui.separator();
    ui.label(egui::RichText::new(tl!("Web Tile Layers")).font(semibold(12.5)));
    let tiles = app.session.map().tiles.clone();
    if tiles.is_empty() {
        ui.label(egui::RichText::new(tl!("None. Add one by address, or from a basemap plugin.")).weak().small());
    }
    // Each tile layer's place in the drawing order of all the map's layers (#808), top first,
    // and the map layer it's drawn over.
    let slots = app.session.map().tile_slots();
    let places: Vec<(usize, usize)> = app
        .session
        .map()
        .stack()
        .into_iter()
        .enumerate()
        .filter_map(|(at, d)| if let rustgis_engine::map::Drawn::Tile(i) = d { Some((i, at)) } else { None })
        .collect();
    let mut action: Option<(&str, Value)> = None;
    for (k, (i, _)) in places.iter().copied().enumerate() {
        let Some(layer) = tiles.get(i) else { continue };
        // Up or down past the tile layer next to it over the same map layer (a basemap among the
        // basemaps): past the map's layers, the Layers pane moves it.
        let same = |o: &&(usize, usize)| slots.get(o.0) == slots.get(i);
        let (above, below) = (k.checked_sub(1).and_then(|k| places.get(k)).filter(same), places.get(k + 1).filter(same));
        ui.horizontal(|ui| {
            let mut vis = layer.visible;
            if ui.checkbox(&mut vis, "").on_hover_text(tl!("Show or hide")).changed() {
                action = Some(("map.setTiles", json!({"index": i, "visible": vis})));
            }
            let name = crate::i18n::shaped(&layer.name);
            let name = if layer.overlay { format!("{name} · {}", tl!("overlay")) } else { name };
            ui.allocate_ui_with_layout(vec2(160.0, 18.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.set_width(160.0);
                ui.add(egui::Label::new(egui::RichText::new(name).color(t.text)).truncate()).on_hover_text(&layer.url);
            });
            let mut o = layer.opacity * 100.0;
            let slider = ui.add(egui::Slider::new(&mut o, 0.0..=100.0).suffix("%").show_value(false)).on_hover_text(tl!("Opacity"));
            if slider.drag_stopped() || (slider.changed() && !slider.dragged()) {
                action = Some(("map.setTiles", json!({"index": i, "opacity": o / 100.0})));
            }
            if ui.add_enabled(above.is_some(), egui::Button::new("▲").small()).on_hover_text(tl!("Move up")).clicked()
                && let Some((_, to)) = above
            {
                action = Some(("map.setTiles", json!({"index": i, "to": to})));
                ui.close();
            }
            // (Without it, the place below the next one is that one's place now.)
            if ui.add_enabled(below.is_some(), egui::Button::new("▼").small()).on_hover_text(tl!("Move down")).clicked()
                && let Some((_, to)) = below
            {
                action = Some(("map.setTiles", json!({"index": i, "to": to})));
                ui.close();
            }
            if crate::widgets::icon_button(ui, "close", tl!("Remove")).clicked() {
                action = Some(("map.removeTiles", json!({"index": i})));
                ui.close();
            }
        });
    }
    if let Some((cmd, p)) = action {
        let _ = app.run(cmd, p);
    }
    auto_refresh_row(app, ui);
    ui.horizontal(|ui| {
        if ui.button(tl!("Add Tile Layer…")).on_hover_text(tl!("Add raster tiles, vector tiles or a map style by address.")).clicked() {
            let _ = app.run("ui.dialog", json!({"name": "addTiles"}));
            ui.close();
        }
        if !tiles.is_empty() && ui.button(tl!("Reload")).on_hover_text(tl!("Fetch the tiles and styles of the web layers again.")).clicked()
        {
            let _ = app.run("map.reloadWebLayers", json!({}));
            ui.close();
        }
        if !tiles.is_empty() && ui.button(tl!("Remove All")).clicked() {
            let _ = app.run("map.removeTiles", json!({}));
            ui.close();
        }
    });
}

/// The Basemap menu's Auto-refresh row, for a map with web overlays (or while it is on).
fn auto_refresh_row(app: &mut RustGisApp, ui: &mut Ui) {
    let on = crate::autorefresh::minutes(app);
    if on.is_none() && !crate::autorefresh::offered(app) {
        return;
    }
    let mut picked = None;
    submenu_row(ui, "", tl!("Auto-refresh overlays"), |ui| {
        let off = choice_row(ui, on.is_none(), tl!("Off"));
        crate::widgets::picked(ui, &off);
        if off.clicked() {
            picked = Some(0);
        }
        // An interval set by the command that isn't one of the menu's is listed, so it shows.
        let mut choices = crate::autorefresh::CHOICES.to_vec();
        choices.extend(on.filter(|m| !crate::autorefresh::CHOICES.contains(m)));
        choices.sort_unstable();
        for m in choices {
            let minutes = m.to_string();
            let label = if m == 1 {
                tl!("Every minute").to_string()
            } else {
                crate::i18n::fmt("Every {minutes} minutes", &[("minutes", &minutes)])
            };
            let row = choice_row(ui, on == Some(m), label);
            crate::widgets::picked(ui, &row);
            if row.clicked() {
                picked = Some(m);
            }
        }
    });
    if let Some(minutes) = picked {
        let _ = app.run("ui.map.autoRefresh", json!({"minutes": minutes}));
    }
}

fn offline_group(app: &mut RustGisApp, ui: &mut Ui) {
    group(ui, "Offline", |ui| {
        let areas: Vec<String> = app.session.project.offline_areas.iter().map(|a| a.name.clone()).collect();
        big(
            ui,
            app,
            "export",
            "Download\nMap",
            "Take the data in view offline, to edit and sync back later.",
            "offline.download",
            Value::Null,
            false,
            false,
        );
        // The same, as a file for a phone (#1902): the data in view and the map's tile archives.
        big(
            ui,
            app,
            "package",
            "Package for\nthe Field",
            "Save the data in view, with the map's MBTiles and PMTiles basemaps, as a field package to open on a phone.",
            "ui.saveItem",
            json!({"kind": "fieldPackage"}),
            false,
            false,
        );
        col(ui, |ui| {
            // A field package sent back from a phone: its edits and photos, to its offline area.
            crate::widgets::small(
                ui,
                app,
                "open",
                "Bring Back",
                "Bring a field package's edits and photos back to the offline area it was made from.",
                "ui.openItem",
                json!({"kind": "fieldPackage"}),
                false,
            );
        });
        col(ui, |ui| {
            for (icon, label, cmd, desc) in [
                ("redo", "Sync", "offline.sync", "Send offline edits back and refresh."),
                ("map", "Open", "offline.open", "Open an offline area to edit."),
                ("delete", "Remove", "offline.remove", "Remove an offline area."),
            ] {
                let a = areas.clone();
                small_menu(ui, app, icon, label, desc, move |ui, app| {
                    if a.is_empty() {
                        ui.label(egui::RichText::new(tl!("No offline areas")).weak());
                    }
                    for n in &a {
                        if ui.button(n.as_str()).clicked() {
                            let _ = app.run(cmd, json!({"name": n}));
                            app.map.invalidate();
                            ui.close();
                        }
                    }
                });
            }
            // The versions that lost when an area's edits came back, kept until dismissed (#2468).
            let held: Vec<(String, usize)> =
                app.session.project.offline_areas.iter().map(|a| (a.name.clone(), a.conflicts.len())).collect();
            small_menu(
                ui,
                app,
                "merge",
                "Conflicts",
                "Look at the versions that lost when an offline area's edits came back.",
                move |ui, app| {
                    if held.is_empty() {
                        ui.label(egui::RichText::new(tl!("No offline areas")).weak());
                    }
                    for (n, count) in &held {
                        let label = crate::i18n::fmt("{area} ({count})", &[("area", n), ("count", &count.to_string())]);
                        if ui.button(label).clicked() {
                            let _ = app.run("ui.dialog", json!({"name": "offlineConflicts", "area": n}));
                            ui.close();
                        }
                    }
                },
            );
        });
    });
}

fn feature_cache_group(app: &mut RustGisApp, ui: &mut Ui) {
    group(ui, "Feature Cache", |ui| {
        col(ui, |ui| {
            small(ui, app, "add_data", "Fill", "Prepare every layer's geometry for this projection.", "cache.fill", Value::Null, false);
            small(ui, app, "clear_sel", "Empty", "Free the prepared geometry.", "cache.empty", Value::Null, false);
        });
        col(ui, |ui| {
            small(ui, app, "close", "Cancel", "Stop filling the cache.", "cache.cancel", Value::Null, false);
            small(
                ui,
                app,
                "redo",
                "Auto Cache",
                "Fill the cache whenever the projection changes.",
                "cache.auto",
                Value::Null,
                app.session.auto_cache,
            );
        });
    });
}

/// The label settings of the whole map (#897): they work without a layer, so the Labeling tab
/// shows them whatever is selected.
fn map_labeling_group(app: &mut RustGisApp, ui: &mut Ui) {
    group(ui, "Map Labeling", |ui| {
        let d = app.session.map().label_display;
        // A tilted map places its labels afresh, lock or not; the globe holds the lock.
        let locked = d.locked && (app.session.map().projection.is_globe() || app.session.map().camera.pitch == 0.0);
        col(ui, |ui| {
            small(
                ui,
                app,
                "label_lock",
                "Lock",
                "Keep the labelled features fixed as the map moves.",
                "labels.lock",
                Value::Null,
                d.locked,
            );
            small(ui, app, "label_pause", "Pause", "Stop drawing labels, for faster navigation.", "labels.pause", Value::Null, d.paused);
            let (icon, label, desc, id) =
                ("label_unplaced", "View Unplaced", "Show the labels that don't fit, in red.", "labels.viewUnplaced");
            if locked {
                // A locked map draws the labels it locked and no others, the red ones included.
                let why = "Turn off Lock to see the labels that don't fit.";
                crate::widgets::small_for(ui, app, icon, label, desc, id, Value::Null, Some(why));
            } else {
                small(ui, app, icon, label, desc, id, Value::Null, d.show_unplaced);
            }
        });
        big(
            ui,
            app,
            "label_convert",
            "Convert",
            "Convert the selected layer's labels into an annotation layer.",
            "labels.convert",
            Value::Null,
            false,
            false,
        );
    });
}

/// Runs `layout.publication` for `profile` from the New Layout menu, in `style` on a sheet: a sheet
/// is titled with the map's name as `{map}`, so the title follows a rename of the map, a figure's
/// title being its caption's.
fn publication_layout(app: &mut RustGisApp, profile: &rustgis_engine::cmd::layout::PublicationProfile, style: Option<&str>) {
    let mut p = json!({"profile": profile.id});
    if profile.sheet {
        p["title"] = json!("{map}");
    }
    if let Some(style) = style {
        p["style"] = json!(style);
    }
    make_publication(app, p);
}

/// Runs `layout.publication` with `p`, as the menu and the wizard make a publication layout: its
/// warnings said and the Publish tab opened; true when the layout was made.
pub(crate) fn make_publication(app: &mut RustGisApp, p: Value) -> bool {
    // The view's extent may not be known (an empty map): said, and the tab stays.
    match app.run("layout.publication", p) {
        Ok(r) => {
            // What the layout couldn't do as asked (a legend clipped, a layer still reading).
            let said: Vec<&str> = r["warnings"].as_array().into_iter().flatten().filter_map(|w| w.as_str()).collect();
            if !said.is_empty() {
                app.session.notify(said.join("\n"), false);
            }
            app.ui.tab = "Publish".into();
            true
        }
        Err(e) => {
            app.session.notify(e, true);
            false
        }
    }
}

/// A sheet style's name in the menu and what it looks like, `tl!` literals (as
/// [`publication_label`]); `None` for a style added without them.
pub(crate) fn publication_style(id: &str) -> Option<(&'static str, &'static str)> {
    Some(match id {
        "classic" => (tl!("Classic"), tl!("The title over the map, the sources and the reference in boxes under it.")),
        "banner" => (tl!("Banner"), tl!("The title and subtitle in a band of colour across the top.")),
        "panel" => (tl!("Panel"), tl!("The map at the left; the title, locator, legend, sources and reference in a panel at the right.")),
        "editorial" => (tl!("Editorial"), tl!("A large serif title; the note, the locator and the legend in a column at the right.")),
        "modular" => (tl!("Modular"), tl!("Cards on a light page: the map, the locator and the legend each in one.")),
        "poster" => (tl!("Poster"), tl!("The page in colour, the title in light text and the map in a light card.")),
        "edge" => (tl!("Edge"), tl!("The map from side to side of the page; a kicker and title over it, the footer under a thin rule.")),
        "mosaic" => (tl!("Mosaic"), tl!("A key map and up to six detail maps, each numbered on it.")),
        _ => return None,
    })
}

/// A publication figure's name in the menu: a `tl!` literal each, so the catalogs find it (the
/// engine's labels, which it matches in English); `None` for a figure added without one. Sheets
/// are named by their page size, as New Layout names it.
pub(crate) fn publication_label(id: &str) -> Option<&'static str> {
    Some(match id {
        "slide-16x9" => tl!("Slide 16:9"),
        "slide-4x3" => tl!("Slide 4:3"),
        "figure-1col" => tl!("Journal figure, 1 column (90 mm)"),
        "figure-1.5col" => tl!("Journal figure, 1.5 columns (140 mm)"),
        "figure-2col" => tl!("Journal figure, 2 columns (190 mm)"),
        "thesis-full" => tl!("Thesis figure, full page (160 × 225 mm)"),
        "thesis-half" => tl!("Thesis figure, half page (160 × 110 mm)"),
        _ => return None,
    })
}

/// A sheet of `size` (a page size's id) turned `orientation`, as `layout.publication` names it.
fn publication_sheet(size: &str, orientation: &str) -> Option<&'static rustgis_engine::cmd::layout::PublicationProfile> {
    let id = if rustgis_engine::map::layout::is_slide_page(size) {
        if orientation != "landscape" {
            return None;
        }
        size.to_string()
    } else {
        format!("{size}-{orientation}")
    };
    rustgis_engine::cmd::layout::PUBLICATION_PROFILES.iter().find(|p| p.sheet && p.id == id)
}

/// A publication profile's name in the menu: its `tl!` literal, or the engine's label for a figure
/// added without one. The wizard names its sizes with it too.
pub(crate) fn profile_label(profile: &rustgis_engine::cmd::layout::PublicationProfile) -> &'static str {
    publication_label(profile.id).unwrap_or_else(|| tl!(profile.label))
}

/// A page size as the menus name it: `A4 (210 × 297 mm)`, its name translated.
pub(crate) fn page_label(label: &str, w: f64, h: f64) -> String {
    format!("{} ({w:.0} × {h:.0} mm)", tl!(label))
}

/// A sheet's styles as buttons, each making `profile` in it.
fn publication_style_buttons(app: &mut RustGisApp, ui: &mut Ui, profile: &rustgis_engine::cmd::layout::PublicationProfile) {
    for (style, name) in rustgis_engine::cmd::layout::PUBLICATION_STYLES {
        let (name, about) = publication_style(style).unwrap_or_else(|| (tl!(*name), ""));
        if ui.button(name).on_hover_text(about).clicked() {
            publication_layout(app, profile, Some(style));
            ui.close();
        }
    }
}

fn project_group(app: &mut RustGisApp, ui: &mut Ui) {
    group(ui, "Project", |ui| {
        big(ui, app, "new_map", "New\nMap", "Add a new map to the project.", "map.new", Value::Null, false, false);
        big_menu(ui, app, "new_layout", "New\nLayout", "Add a page layout for printing and exporting the map.", |ui, app| {
            // A publication layout asked step by step: its size, style and texts too (#2850).
            if ui.button(tl!("Layout Wizard…")).clicked() {
                let _ = app.run("ui.dialog", json!({"name": "publicationWizard"}));
                ui.close();
            }
            ui.separator();
            for (id, label, w, h) in rustgis_engine::map::layout::PAGES {
                if ui.button(page_label(label, *w, *h)).clicked() {
                    let _ = app.run("layout.new", json!({"page": id}));
                    app.ui.tab = "Publish".into();
                    ui.close();
                }
            }
            // A finished sheet or figure of the map view, its texts to fill in on the page.
            submenu(ui, tl!("Publication Layout"), |ui| {
                // A sheet on each page size, as listed above; its styles under each orientation, so
                // the list stays as short as the sizes (a figure leaves the style to its caption).
                for (id, label, w, h) in rustgis_engine::map::layout::PAGES {
                    submenu(ui, &page_label(label, *w, *h), |ui| {
                        if let Some(portrait) = publication_sheet(id, "portrait") {
                            ui.label(egui::RichText::new(tl!("Portrait")).small().weak());
                            publication_style_buttons(app, ui, portrait);
                        }
                        if let Some(landscape) = publication_sheet(id, "landscape") {
                            ui.separator();
                            ui.label(egui::RichText::new(tl!("Landscape")).small().weak());
                            publication_style_buttons(app, ui, landscape);
                        }
                    });
                }
                ui.separator();
                for profile in rustgis_engine::cmd::layout::PUBLICATION_PROFILES.iter().filter(|p| !p.sheet) {
                    if ui.button(profile_label(profile)).clicked() {
                        publication_layout(app, profile, None);
                        ui.close();
                    }
                }
            });
            ui.separator();
            if ui.button(tl!("Blank Letter page")).clicked() {
                let _ = app.run("layout.new", json!({"template": "blank"}));
                app.ui.tab = "Publish".into();
                ui.close();
            }
            menu_item(ui, app, "open", "Import Layout…", "ui.importLayout", Value::Null);
        });
    });
}

fn report_group(app: &mut RustGisApp, ui: &mut Ui) {
    group(ui, "Report", |ui| {
        big(
            ui,
            app,
            "table",
            "New\nReport",
            "A report listing the selected layer's records, page after page.",
            "ui.newReport",
            Value::Null,
            false,
            false,
        );
        col(ui, |ui| {
            small_menu(
                ui,
                app,
                "new_layout",
                "Report Section",
                "Add pages, layouts, related reports and related records to the report.",
                |ui, app| {
                    menu_item(ui, app, "new_layout", "Supplemental Page", "report.supplementalPage", Value::Null);
                    menu_item(
                        ui,
                        app,
                        "new_layout",
                        "Supplemental Page After",
                        "report.supplementalPage",
                        json!({"title": "Notes", "end": true}),
                    );
                    menu_item(ui, app, "new_layout", "New Template (a layout page)", "report.newTemplate", Value::Null);
                    let layouts: Vec<String> = app.session.project.layouts.iter().map(|l| l.name.clone()).collect();
                    submenu_row(ui, "", tl!("Existing Template"), |ui| {
                        for l in layouts {
                            menu_item(ui, app, "", &l, "report.existingTemplate", json!({"layout": l}));
                        }
                        menu_item(ui, app, "open", "Layout File…", "ui.reportLayoutFile", Value::Null);
                    });
                    let active = rustgis_engine::cmd::report::index(&app.session, &Value::Null).ok();
                    let others: Vec<String> = app
                        .session
                        .project
                        .reports
                        .iter()
                        .enumerate()
                        .filter(|(j, _)| Some(*j) != active)
                        .map(|(_, r)| r.name.clone())
                        .collect();
                    submenu_row(ui, "", tl!("Related Report"), |ui| {
                        if others.is_empty() {
                            ui.label(egui::RichText::new(tl!("No other reports")).weak());
                        }
                        for o in others {
                            menu_item(ui, app, "", &o, "report.relatedReport", json!({"related": o}));
                        }
                    });
                    let rels: Vec<String> =
                        app.session.project.maps.iter().flat_map(|m| m.editing.relationships.iter().map(|r| r.name.clone())).collect();
                    submenu_row(ui, "", tl!("Subreport"), |ui| {
                        if rels.is_empty() {
                            ui.label(egui::RichText::new(tl!("No relationships (Data Design › Relationships)")).weak());
                        }
                        for r in rels {
                            menu_item(ui, app, "", &r, "report.subreport", json!({"relationship": r}));
                        }
                    });
                },
            );
            small_menu(
                ui,
                app,
                "field",
                "Data",
                "Fields, statistics, groups, pictures, attachments and charts in the report.",
                |ui, app| {
                    let fields: Vec<String> = rustgis_engine::cmd::report::index(&app.session, &Value::Null)
                        .ok()
                        .and_then(|i| rustgis_engine::cmd::report::layer_of(&app.session, i).ok())
                        .map(|l| l.dataset.fields.iter().map(|f| f.name.clone()).collect())
                        .unwrap_or_default();
                    let field_menu = |ui: &mut Ui, app: &mut RustGisApp, label: &str, id: &str, key: &str| {
                        filter_submenu_row(ui, "", tl!(label), FilterOf::Fields, fields.len(), |ui, list| {
                            for f in fields.iter().filter(|f| list.keeps(f)) {
                                menu_item(ui, app, "", f, id, json!({key: f}));
                            }
                        });
                    };
                    field_menu(ui, app, "Field", "report.field", "field");
                    menu_item(ui, app, "field", "Autofill Fields", "report.autofill", Value::Null);
                    filter_submenu_row(ui, "", tl!("Statistics"), FilterOf::Fields, fields.len(), |ui, list| {
                        for f in fields.iter().filter(|f| list.keeps(f)) {
                            submenu_row(ui, "", f.as_str(), |ui| {
                                for k in ["count", "sum", "mean", "min", "max"] {
                                    menu_item(ui, app, "", k, "report.statistics", json!({"field": f, "kind": k}));
                                }
                            });
                        }
                    });
                    field_menu(ui, app, "Group", "report.group", "field");
                    field_menu(ui, app, "Attachments", "report.attachments", "field");
                    field_menu(ui, app, "Dynamic Picture", "report.dynamicPicture", "field");
                    field_menu(ui, app, "Chart Frame", "report.chart", "category");
                },
            );
            small(
                ui,
                app,
                "pane",
                "Report Pane",
                "Preview and set up the report.",
                "ui.pane.report",
                Value::Null,
                app.ui.right == Some(RightPane::Report),
            );
        });
        small(
            ui,
            app,
            "open",
            "Import Report",
            "Add a report file, or a report template for the selected layer.",
            "ui.openItem",
            json!({"kind": "report"}),
            false,
        );
    });
}

fn presentation_group(app: &mut RustGisApp, ui: &mut Ui) {
    group(ui, "Presentation", |ui| {
        big(
            ui,
            app,
            "web_map",
            "New\nPresentation",
            "Pages of maps, text, images and videos, shown one after another.",
            "ui.newPresentation",
            Value::Null,
            false,
            false,
        );
        col(ui, |ui| {
            small_menu(ui, app, "new_layout", "Page", "Add a page to the presentation.", |ui, app| {
                menu_item(ui, app, "web_map", "Map (the current view)", "presentation.mapPage", Value::Null);
                menu_item(ui, app, "new_layout", "Blank", "presentation.blankPage", json!({"title": "Title"}));
                menu_item(ui, app, "picture", "Image…", "ui.presentationPicture", Value::Null);
                menu_item(ui, app, "export_map", "Video…", "ui.presentationVideo", Value::Null);
            });
            small(
                ui,
                app,
                "open",
                "Import Presentation",
                "Add a presentation file.",
                "ui.openItem",
                json!({"kind": "presentation"}),
                false,
            );
            small(
                ui,
                app,
                "pane",
                "Presentation Pane",
                "Preview, edit and play the presentation.",
                "ui.pane.presentation",
                Value::Null,
                app.ui.right == Some(RightPane::Presentation),
            );
        });
    });
}

fn notebook_group(app: &mut RustGisApp, ui: &mut Ui) {
    group(ui, "Notebook", |ui| {
        big(ui, app, "python", "New\nNotebook", "A notebook of text and command cells.", "ui.newNotebook", Value::Null, false, false);
        col(ui, |ui| {
            small(
                ui,
                app,
                "open",
                "Add and Open",
                "Open a RustGIS or Jupyter notebook.",
                "ui.openItem",
                json!({"kind": "notebook"}),
                false,
            );
            small(
                ui,
                app,
                "pane",
                "Notebook Pane",
                "Edit and run the notebook.",
                "ui.pane.notebook",
                Value::Null,
                app.ui.right == Some(RightPane::Notebook),
            );
            #[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
            small(
                ui,
                app,
                "python",
                "Open in JupyterLab",
                "Python notebooks that work on this project: starts JupyterLab and lets it control RustGIS while it runs.",
                "ui.jupyterLab",
                Value::Null,
                false,
            );
        });
    });
}

fn layer_templates_group(app: &mut RustGisApp, ui: &mut Ui) {
    group(ui, "Layer Templates", |ui| {
        big_menu(
            ui,
            app,
            "graphics_layer",
            "Layer\nTemplates",
            "Add an empty layer with a ready-made schema, to draw into.",
            layer_templates_gallery,
        );
    });
}

/// The layer templates, each with its geometry's icon: in the Layer Templates menu and its dialog.
pub(crate) fn layer_templates_gallery(ui: &mut Ui, app: &mut RustGisApp) {
    for (id, icon, label) in [
        ("points", "point_layer", "Points"),
        ("lines", "line_layer", "Lines"),
        ("polygons", "polygon_layer", "Polygons"),
        ("places", "point_layer", "Places (name, category, address, rating)"),
        ("routes", "line_layer", "Routes (name, surface, length)"),
        ("areas", "polygon_layer", "Areas (name, land use, area)"),
        ("observations", "observation", "Observations (observer, date, species, count)"),
    ] {
        menu_item(ui, app, icon, label, "layer.template", json!({"template": id}));
    }
}

fn styles_group(app: &mut RustGisApp, ui: &mut Ui) {
    group(ui, "Styles", |ui| {
        big_menu(ui, app, "symbology", "Styles", "Saved symbology: apply it to the selected layer, or save the layer's.", |ui, app| {
            let styles: Vec<(String, String)> =
                app.session.project.styles.iter().map(|t| (t.name.clone(), t.geometry.label().to_string())).collect();
            if styles.is_empty() {
                ui.label(egui::RichText::new(tl!("No styles yet")).weak());
            }
            for (n, g) in styles {
                menu_item(ui, app, "symbology", &format!("{n} ({})", tl!(&g)), "style.apply", json!({"name": n}));
            }
            ui.separator();
            menu_item(ui, app, "symbology", "New Style From Layer", "style.new", Value::Null);
            menu_item(ui, app, "open", "Add Style File…", "ui.openItem", json!({"kind": "styles"}));
            menu_item(ui, app, "open", "Import Styles From…", "ui.openItem", json!({"kind": "importStyles"}));
            menu_item(ui, app, "open", "Add Color Ramp File…", "ui.openItem", json!({"kind": "ramps"}));
        });
    });
}

fn graphics_group(app: &mut RustGisApp, ui: &mut Ui) {
    group(ui, "Graphics", |ui| {
        let tools: [&[(&str, &str, &str, &str)]; 4] = [
            &[
                ("g_point", "Point", "Click to place a point graphic.", "graphicPoint"),
                ("g_line", "Line", "Click the vertices of a line; double-click to finish.", "graphicLine"),
                ("g_curve", "Curve", "Click points a smooth curve passes through; double-click to finish.", "graphicCurve"),
            ],
            &[
                ("g_freehand", "Freehand", "Drag to draw a freehand line.", "graphicFreehand"),
                ("g_polygon", "Polygon", "Click the corners of a polygon; double-click to close it.", "graphicPolygon"),
                ("g_lasso", "Lasso", "Drag to draw a freehand polygon.", "graphicLasso"),
            ],
            &[
                ("g_rect", "Rectangle", "Drag to draw a rectangle.", "graphicRectangle"),
                ("g_circle", "Circle", "Drag from the centre to draw a circle.", "graphicCircle"),
                ("g_ellipse", "Ellipse", "Drag a box to draw an ellipse.", "graphicEllipse"),
            ],
            &[("keep_tool", "Keep Tool", "Keep the last drawing tool active after each graphic.", "")],
        ];
        for column in tools {
            col(ui, |ui| {
                for (icon, label, desc, code) in column {
                    if code.is_empty() {
                        let on = app.session.keep_tool;
                        small(ui, app, icon, label, desc, "graphics.keepTool", Value::Null, on);
                        continue;
                    }
                    let checked = app.session.tool.code() == *code;
                    if small(ui, app, icon, label, desc, "tool.set", json!({"tool": code}), checked).clicked() {
                        app.map.cancel_sketch();
                    }
                }
            });
        }
    });
}

fn graphics_and_text_group(app: &mut RustGisApp, ui: &mut Ui) {
    group(ui, "Graphics and Text", |ui| {
        let text_tool = app.session.tool.code() == "graphicText";
        let dynamic = app.ui.dynamic_text.is_some();
        let text = json!({"tool": "graphicText"});
        if big(ui, app, "g_text", "Text", "Click the map to place text.", "tool.set", text, text_tool && !dynamic, false).clicked() {
            app.map.cancel_sketch();
        }
        // A menu of the values, as in Publish › Text: the one picked starts the text placed.
        let resp = big(
            ui,
            app,
            "dynamic_text",
            "Dynamic\nText",
            "Pick a live value, such as the scale or date, then click the map to place it.",
            "ui.menu",
            Value::Null,
            text_tool && dynamic,
            true,
        );
        crate::widgets::show_menu(&resp, egui::PopupCloseBehavior::CloseOnClick, |ui| {
            for &(token, what) in rustgis_engine::map::graphics::TOKENS {
                if ui.button(format!("{}  {token}", tl!(what))).clicked() {
                    app.map.cancel_sketch();
                    let _ = app.run("ui.dynamicText", json!({"text": token}));
                    ui.close();
                }
            }
        });
        if big(
            ui,
            app,
            "picture",
            "Picture",
            "Drag a rectangle, then pick a PNG or JPEG image to place in it.",
            "tool.set",
            json!({"tool": "graphicPicture"}),
            app.session.tool.code() == "graphicPicture",
            false,
        )
        .clicked()
        {
            app.map.cancel_sketch();
        }
    });
}

fn thumbnail_group(app: &mut RustGisApp, ui: &mut Ui) {
    group(ui, "Thumbnail", |ui| {
        col(ui, |ui| {
            small(
                ui,
                app,
                "export_map",
                "Create Thumbnail",
                "The project's thumbnail, from the map view.",
                "project.thumbnail",
                json!({"create": true}),
                app.session.project.thumbnail.is_some(),
            );
            small(ui, app, "open", "Import Thumbnail", "The project's thumbnail, from an image.", "ui.importThumbnail", Value::Null, false);
        });
        col(ui, |ui| {
            small(
                ui,
                app,
                "map",
                "Map Thumbnail",
                "This map's thumbnail, from the view.",
                "map.thumbnail",
                json!({"create": true}),
                app.session.map().thumbnail.is_some(),
            );
            small(ui, app, "open", "Import", "This map's thumbnail, from an image.", "ui.importThumbnail", json!({"map": true}), false);
        });
    });
}

/// Commands the Quick Access Toolbar can show: (id, label). Their icons are in [`quick_icon`].
pub const QUICK: &[(&str, &str)] = &[
    ("ui.saveAs", "Save As"),
    ("ui.exportMap", "Export Map"),
    ("ui.printMap", "Print Map"),
    ("table.open", "Attribute Table"),
    ("map.zoomFull", "Full Extent"),
    ("select.clear", "Clear Selection"),
    ("ui.pane.geoprocessing", "Tools Pane"),
    ("ui.commandSearch", "Command Search"),
];

/// The icon of a Quick Access command.
pub fn quick_icon(id: &str) -> &'static str {
    match id {
        "ui.saveAs" => "save_as",
        "ui.exportMap" => "export_map",
        "ui.printMap" => "print",
        "table.open" => "table",
        "map.zoomFull" => "zoom_full",
        "select.clear" => "clear_sel",
        "ui.pane.geoprocessing" => "toolbox",
        "ui.modelDesigner" => "modelbuilder",
        _ => "search",
    }
}

/// Analysis gallery entries: (tool id, icon, caption).
const GALLERY: &[(&str, &str, &str)] = &[
    ("buffer", "buffer", "Buffer"),
    ("clip", "clip", "Clip"),
    ("erase", "erase", "Erase"),
    ("intersect", "intersect", "Intersect"),
    ("dissolve", "dissolve", "Dissolve"),
    ("countPoints", "count", "Summarize\nWithin"),
    ("convexHull", "hull", "Bounding\nGeometry"),
    ("featureToPoint", "centroid", "Feature\nTo Point"),
    ("simplify", "simplify", "Simplify"),
    ("calculateGeometry", "calc_geom", "Calculate\nGeometry"),
    ("summaryStatistics", "stats", "Summary\nStatistics"),
    ("exportFeatures", "export_layer", "Export\nFeatures"),
    ("idwInterpolation", "relief", "IDW\nInterpolation"),
];

/// Routes Analyze tab buttons to tools and workflow forms, including the shared raster forms.
fn analysis_groups(app: &mut RustGisApp, ui: &mut Ui) {
    group(ui, "Geoprocessing", |ui| {
        big(
            ui,
            app,
            "history",
            "History",
            "See the tools you've run.",
            "ui.pane.history",
            Value::Null,
            app.ui.right == Some(RightPane::History),
            false,
        );
        big(
            ui,
            app,
            "toolbox",
            "Tools",
            "Find and run geoprocessing tools.",
            "ui.pane.geoprocessing",
            Value::Null,
            app.ui.right == Some(RightPane::Geoprocessing),
            false,
        );
        big(
            ui,
            app,
            "modelbuilder",
            "Model\nDesigner",
            "Draw a model: chain tools from input layers to the results to keep.",
            "ui.modelDesigner",
            Value::Null,
            app.mb.shown(),
            false,
        );
        col(ui, |ui| {
            small(
                ui,
                app,
                "python",
                "Script",
                "Run commands from text, one per line.",
                "ui.pane.script",
                Value::Null,
                app.ui.right == Some(RightPane::Script),
            );
            small(
                ui,
                app,
                "def_query",
                "SQL",
                "Query files, web addresses and databases with DuckDB Spatial; add results to the map.",
                "ui.pane.sql",
                Value::Null,
                app.ui.right == Some(RightPane::Sql),
            );
            small(
                ui,
                app,
                "environments",
                "Environments",
                "Limit where tools work, and the cell size of new rasters.",
                "ui.pane.workflows",
                json!({"section": "environments"}),
                false,
            );
        });
    });
    // Tasks (guided steps, for teaching and repeated work) belong with the analysis tools, not on
    // Home, which keeps what most users need.
    group(ui, "Tasks", |ui| {
        col(ui, |ui| {
            small(ui, app, "run", "Tasks", "Step through a task.", "ui.pane.tasks", Value::Null, app.ui.right == Some(RightPane::Tasks));
            small_menu(ui, app, "run", "Task", "Tasks: guided steps that each run a command.", |ui, app| {
                let record = if app.ws.recording.is_some() { "Stop Recording" } else { "Record Task" };
                menu_item(ui, app, "edit", record, "ui.taskRecord", json!({}));
                menu_item(ui, app, "history", "New Task From History", "task.new", json!({"name": "Workflow", "fromHistory": true}));
                menu_item(ui, app, "open", "Import Task…", "ui.openItem", json!({"kind": "task"}));
                let tasks: Vec<String> = app.session.project.tasks.iter().map(|t| t.name.clone()).collect();
                if !tasks.is_empty() {
                    ui.separator();
                }
                for t in tasks {
                    if ui.button(crate::i18n::fmt("Run {name}", &[("name", &t)])).clicked() {
                        let _ = app.run("task.run", json!({"task": t}));
                        app.map.invalidate();
                        ui.close();
                    }
                }
            });
        });
    });
    // The AI Assistant extension's (#1752).
    if !crate::extensionsui::hidden(app, "ui.pane.assistant") {
        group(ui, "AI", |ui| {
            big(
                ui,
                app,
                "assistant",
                "AI\nAssistant",
                "Ask about your data, or tell the assistant what to do with the map.",
                "ui.pane.assistant",
                Value::Null,
                app.ui.right == Some(RightPane::Assistant),
                false,
            );
        });
    }
    group(ui, "Portal", |ui| {
        for (kind, icon, label, desc) in [
            ("feature", "buffer", "Feature\nAnalysis", "Tools that analyse features."),
            ("raster", "relief", "Raster\nAnalysis", "Tools that analyse rasters."),
        ] {
            big_menu(ui, app, icon, label, desc, |ui, app| {
                if let Ok(Value::Array(tools)) = rustgis_engine::cmd::workflows::gallery_list(kind) {
                    for t in tools {
                        let (id, name, cmd) = (
                            t["id"].as_str().unwrap_or("").to_string(),
                            t["name"].as_str().unwrap_or("").to_string(),
                            t["command"].as_str().unwrap_or(""),
                        );
                        if cmd == "gp.run" {
                            menu_item(ui, app, "tools", &name, "ui.gp.open", json!({"tool": id}));
                        } else {
                            let section = match id.as_str() {
                                "raster.function" => "rasterFunctions",
                                "analysis.suitability" => "suitability",
                                "analysis.viewshed" => "visibility",
                                _ => "interpolate",
                            };
                            menu_item(ui, app, "relief", &name, "ui.pane.workflows", json!({"section": section}));
                        }
                    }
                }
            });
        }
    });
    group(ui, "Workflows", |ui| {
        big_menu(
            ui,
            app,
            "geoprocessing",
            "Workflows",
            "Guided analysis: suitability, visibility, networks, interpolation and more.",
            |ui, app| {
                let shown: Vec<&(&str, &str)> = crate::analysispane::SECTIONS
                    .iter()
                    .filter(|s| {
                        !matches!(s.0, "rasterFunctions" | "functionEditor" | "process" | "environments" | "models")
                            && crate::analysispane::section_shown(&app.session, s.0)
                    })
                    .collect();
                for (id, title) in shown {
                    menu_item(ui, app, "geoprocessing", title, "ui.pane.workflows", json!({"section": id}));
                }
            },
        );
    });
    group(ui, "Raster", |ui| {
        col(ui, |ui| {
            small(
                ui,
                app,
                "relief",
                "Raster Functions",
                "Slope (degrees or percent), aspect, hillshade, NDVI, band math, thresholds.",
                "ui.pane.workflows",
                json!({"section": "rasterFunctions"}),
                false,
            );
            small(
                ui,
                app,
                "bands",
                "Function Editor",
                "Chain raster functions.",
                "ui.pane.workflows",
                json!({"section": "functionEditor"}),
                false,
            );
            small(
                ui,
                app,
                "resample",
                "Process",
                "Clip a raster to polygons or the view, or resample it.",
                "ui.pane.workflows",
                json!({"section": "process"}),
                false,
            );
        });
    });
    group(ui, "Tools", |ui| {
        let t = Tokens::get(ui.ctx());
        // A framed gallery like a desktop GIS analysis gallery.
        let r = ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
            ui.spacing_mut().item_spacing = vec2(1.0, 0.0);
            for (id, icon, label) in GALLERY {
                let tool = rustgis_engine::analysis::tool(id);
                let desc = tool.map(|t| t.summary).unwrap_or("");
                big(ui, app, icon, label, desc, "ui.gp.open", json!({"tool": id}), false, false);
            }
        });
        ui.painter().rect_stroke(r.response.rect.expand(1.0), CornerRadius::same(6), Stroke::new(1.0, t.border), egui::StrokeKind::Outside);
    });
    group(ui, "Selection", |ui| {
        big(
            ui,
            app,
            "select_attr",
            "By\nAttributes",
            "Select features with a SQL expression.",
            "ui.dialog",
            json!({"name": "selectByAttributes"}),
            false,
            false,
        );
        big(
            ui,
            app,
            "select_loc",
            "By\nLocation",
            "Select features by their spatial relationship.",
            "ui.gp.open",
            json!({"tool": "selectByLocation"}),
            false,
            false,
        );
    });
}

/// The view's box in Web Mercator metres for a block cut to it, cut to the world (a window wider than
/// the zoomed-out world shows past it, and the engine refuses a box beyond it). None where the engine
/// would refuse the box anyway: another projection, a view wholly past the world's edge, one
/// under the least side a block has, or a box the engine reads as degrees.
fn block_view_box(m: &rustgis_engine::map::Map, (w, h): (f64, f64)) -> Option<[f64; 4]> {
    if !matches!(m.projection, rustgis_engine::map::Projection::WebMercator) {
        return None;
    }
    let (e, world) = (m.camera.extent(w, h), rustgis_engine::geom::MERCATOR_R * std::f64::consts::PI);
    let [x0, y0, x1, y1] = [e.min_x.max(-world), e.min_y.max(-world), e.max_x.min(world), e.max_y.min(world)];
    let least = rustgis_engine::map::view::BLOCK_MIN_SIDE;
    // The engine also reads a box within ±180 by ±90 of (0, 0) as degrees (`TerrainBlock::check`).
    let degrees = x0 >= -180.0 && x1 <= 180.0 && y0 >= -90.0 && y1 <= 90.0;
    (!degrees && x1 - x0 >= least && y1 - y0 >= least).then_some([x0, y0, x1, y1])
}

/// The command's keys for a new wall colour: as an object, so the walls' layer and top band stay (a
/// plain colour takes them off).
fn wall_color_params(c: rustgis_engine::map::Rgba) -> Value {
    json!({"block": {"walls": {"color": c.with_alpha(255).hex()}}})
}

/// The menu of the Terrain button: the heights' exaggeration and the block diagram's settings. Each
/// control sends only its own key to `map.terrain`, which keeps the others as they are.
fn terrain_menu(ui: &mut Ui, app: &mut RustGisApp) {
    let Some(t) = app.session.map().view.terrain.clone() else { return };
    let run = |app: &mut RustGisApp, p: Value| {
        // The engine notices a refused command itself.
        let _ = app.run("map.terrain", p);
    };
    ui.horizontal(|ui| {
        let name = ui.label(tl!("Exaggeration"));
        let mut x = t.exaggeration;
        let most = rustgis_engine::map::view::MAX_EXAGGERATION;
        // A number typed is set when it is entered, as one step (Escape drops it); an arrow key adds
        // its step past the range, so the value is cut to it before it goes.
        let r =
            ui.add(egui::DragValue::new(&mut x).range(0.0..=most).speed(0.05).suffix("×").update_while_editing(false)).labelled_by(name.id);
        if crate::widgets::changed(&r) {
            crate::widgets::one_step_per_press(app, &r);
            run(app, json!({"exaggeration": x.clamp(0.0, most)}));
        }
    });
    ui.separator();
    // Elevation tiles have no layer's extent to cut to: a block over them starts on the view's box.
    let tiles = matches!(t.source, rustgis_engine::map::view::TerrainSource::Tiles { .. });
    let view_box = |app: &RustGisApp| block_view_box(app.session.map(), app.session.view_size);
    let mut block = t.block.is_some();
    // Over tiles on another projection there is no box to start from: only turning a block off works.
    let can_cut = block || !tiles || view_box(app).is_some();
    let block_box =
        ui.add_enabled(can_cut, egui::Checkbox::new(&mut block, tl!("Block Diagram"))).on_disabled_hover_text(crate::i18n::fmt(
            "Over elevation tiles, a block needs a Web Mercator map and a view of at least {side} m inside the world",
            &[("side", &rustgis_engine::map::view::BLOCK_MIN_SIDE.to_string())],
        ));
    if block_box.changed() {
        let from_view = if block && tiles { view_box(app) } else { None };
        run(app, from_view.map_or(json!({"block": block}), |e| json!({"block": {"extent": e}})));
        // The rows below are drawn from the terrain as it was: a number typed there and set as the
        // click takes the focus would make a new block, or be refused, after this one.
        return;
    }
    let Some(b) = t.block else { return };
    // A block cut to polygons takes their box: the engine refuses an extent beside it.
    let polygons = matches!(b.shape, rustgis_engine::map::view::BlockShape::Polygon { .. });
    ui.horizontal_wrapped(|ui| {
        ui.label(tl!("Block Extent"));
        let dem = egui::RadioButton::new(b.extent.is_none() && !polygons, tl!("DEM extent"));
        if ui
            .add_enabled(!tiles && !polygons, dem)
            .on_disabled_hover_text(tl!("Not for elevation tiles or a block cut to polygons"))
            .clicked()
            && b.extent.is_some()
        {
            run(app, json!({"block": {"extent": null}}));
        }
        // Over a DEM the engine refuses a box off its footprint and puts the terrain back.
        let footprint = match &t.source {
            rustgis_engine::map::view::TerrainSource::Layer(n) => app
                .session
                .map()
                .layer_by_name(n)
                .and_then(|l| l.raster.as_ref())
                .and_then(|r| r.preview_ok("checking the band count for the ribbon"))
                .and_then(|r| rustgis_engine::render::terrain::raster_footprint(r)),
            _ => None,
        };
        let view = view_box(app);
        let off_dem = view.zip(footprint).is_some_and(|(v, f)| rustgis_engine::render::terrain::box_off_footprint(v, f));
        let view = view.filter(|_| !off_dem);
        let here = egui::RadioButton::new(b.extent.is_some(), tl!("Current map view"));
        let why = if off_dem {
            tl!("The map view doesn't overlap the DEM").to_string()
        } else {
            crate::i18n::fmt(
                "Needs a Web Mercator map and a view of at least {side} m inside the world; not for a block cut to polygons",
                &[("side", &rustgis_engine::map::view::BLOCK_MIN_SIDE.to_string())],
            )
        };
        if ui.add_enabled(view.is_some() && !polygons, here).on_disabled_hover_text(why).clicked()
            && let Some(e) = view
        {
            run(app, json!({"block": {"extent": e}}));
        }
    });
    ui.horizontal(|ui| {
        let name = ui.label(tl!("Depth"));
        // Unset, the engine picks one from the box's relief: no number to show or drag from, so a
        // button sets the least one.
        if let Some(mut d) = b.depth {
            let most = rustgis_engine::map::view::BLOCK_MAX_DEPTH;
            let r = ui
                .add(egui::DragValue::new(&mut d).range(0.0..=most).speed(10.0).suffix(" m").update_while_editing(false))
                .labelled_by(name.id);
            if crate::widgets::changed(&r) {
                crate::widgets::one_step_per_press(app, &r);
                run(app, json!({"block": {"depth": d.clamp(0.0, most)}}));
            }
            if ui.button(tl!("Default")).clicked() {
                run(app, json!({"block": {"depth": null}}));
            }
        } else {
            ui.label(tl!("Default"));
            if ui.button(tl!("Set")).clicked() {
                run(app, json!({"block": {"depth": rustgis_engine::map::view::BLOCK_MIN_DEPTH}}));
            }
        }
    });
    // Drawn in the menu: a colour button's picker is a popup of its own, and opening it closes the menu.
    ui.label(tl!("Wall Color"));
    if let Some(c) = opaque_picker(ui, app, b.walls) {
        run(app, wall_color_params(c));
    }
}

/// View › Display › Graticule's menu: the graticule's type (choosing one shows it), whether its
/// lines go over the layers, their color, and the measured grid's coordinate system.
fn graticule_menu(ui: &mut Ui, app: &mut RustGisApp) {
    use rustgis_engine::map::graticule::GraticuleType;
    let (on, kind) = (app.session.map().graticule, app.session.map().graticule_type);
    for t in GraticuleType::ALL {
        let row = ui.radio(on && kind == t, tl!(t.label()));
        if row.clicked()
            && let Err(e) = app.run("map.graticule", json!({"type": t.code()}))
        {
            app.session.notify(e, true);
        }
        picked(ui, &row);
    }
    ui.separator();
    // Under the layers, filled ones hide the lines; over them, the lines show on every layer.
    let mut on_top = app.session.map().graticule_on_top;
    if ui
        .checkbox(&mut on_top, tl!("Draw on top of layers"))
        .on_hover_text(tl!("Draw the grid lines over the map's layers, under the labels; off: under the layers"))
        .changed()
        && let Err(e) = app.run("map.graticule", json!({"onTop": on_top}))
    {
        app.session.notify(e, true);
    }
    let set = app.session.map().graticule_color.is_some();
    let current = app.session.map().graticule_rgba();
    let name = ui
        .horizontal(|ui| {
            let name = ui.label(tl!("Grid color"));
            if ui
                .add_enabled(set, egui::Button::new(tl!("Default")))
                .on_hover_text(tl!("The basemap's grid color"))
                .on_disabled_hover_text(tl!("The grid already has the basemap's color"))
                .clicked()
                && let Err(e) = app.run("map.graticule", json!({"color": null}))
            {
                app.session.notify(e, true);
            }
            name
        })
        .inner;
    // Drawn in the menu: a colour button's picker is a popup of its own, and opening it closed the
    // menu (#4529). Named by its label, for a screen reader. The saved color's RGB is kept at no
    // opacity, so raising only the opacity keeps the color.
    let (resp, chosen) = alpha_picker(ui, app, current);
    resp.on_hover_text(tl!("The grid's color and opacity")).labelled_by(name.id);
    if let Some(chosen) = chosen
        && let Err(e) = app.run("map.graticule", json!({"color": chosen.hex8()}))
    {
        app.session.notify(e, true);
    }
    ui.separator();
    let name = ui.label(tl!("Measured grid's coordinate system"));
    ui.vertical(|ui| {
        let recent = app.ui.recent_crs.clone();
        let favorites = app.ui.favorite_crs.clone();
        let t = crate::theme::Tokens::get(ui.ctx());
        let (edit, taken) = crate::crspicker::crs_box(
            ui,
            "graticule",
            &mut app.ui.graticule_crs_input,
            &recent,
            &favorites,
            crate::crspicker::Offer::Projected,
            150.0,
            tl!("name or code"),
            &t,
        );
        let edit = edit.on_hover_text(tl!(
            "A name or EPSG code, WKT or a PROJ string; empty: the map's own when it is projected, else the UTM zone at the view's centre"
        ));
        // Named by the label above it, for a screen reader (the hint is only a placeholder).
        let edit = edit.labelled_by(name.id);
        let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if ui.button(tl!("Use System")).clicked() || enter || taken {
            let typed = app.ui.graticule_crs_input.clone();
            if use_graticule_system(app, &typed) {
                ui.close();
            }
        }
    });
    let shown = app.session.map().graticule_crs.as_deref().map(rustgis_engine::map::graticule::short_crs);
    ui.label(match shown {
        Some(c) => crate::i18n::fmt("Now: {crs}", &[("crs", &c)]),
        None => tl!("Now: the map's own, else the UTM zone at the centre").to_string(),
    });
}

/// The date and time, to the minute, of an illumination `time` in seconds since 1970, which may be before it.
/// A command or a project may hold a time too far off for whole seconds, which the cast would cap to another date.
fn sun_time_label(time: f64) -> String {
    let secs = time.floor() as i64;
    if secs == i64::MIN || secs == i64::MAX {
        return tl!("Time out of range").to_string();
    }
    let (y, m, d) = rustgis_engine::data::date::civil_from_days(secs.div_euclid(86_400));
    let minutes = secs.rem_euclid(86_400) / 60;
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02} UTC", minutes / 60, minutes % 60)
}

fn view_tab(app: &mut RustGisApp, ui: &mut Ui) {
    // On a phone that left its touch interface for this one: the way back, first so a
    // phone's narrow ribbon shows it, and never hidden.
    if app.touch.is_some() {
        framed_group(ui, "Interface", |ui| {
            big(
                ui,
                app,
                "pane",
                "Touch\nInterface",
                "Go back to the phone's interface: the map with large buttons under it.",
                "ui.touchInterface",
                Value::Null,
                false,
                false,
            );
        });
    }
    group(ui, "Display", |ui| {
        let g = app.session.map().graticule;
        big_split_form_menu(
            ui,
            app,
            "graticule",
            "Graticule",
            "Show or hide the graticule over the basemap, or over the layers when drawn on top: latitudes and longitudes, a measured grid, the UTM zones or the MGRS grid.",
            "map.graticule",
            Value::Null,
            g,
            "Graticule options",
            "What the graticule draws: latitudes and longitudes, a measured grid, the UTM zones or the MGRS grid.",
            true,
            holds_settings(graticule_menu),
        );
        let gpu = app.map.gpu_enabled;
        big(
            ui,
            app,
            "map",
            "GPU\nRendering",
            "Draw the map on the GPU (beta; the globe, view effects and colour-vision simulation stay on the CPU renderer).",
            "ui.map.gpu",
            Value::Null,
            gpu,
            false,
        );
    });
    group(ui, "View", |ui| {
        let on = app.session.map().projection.is_globe();
        big(
            ui,
            app,
            "globe_view",
            "Globe",
            "Show the map as a 3D globe, or as a flat map again.",
            "map.projection",
            Value::Null,
            on,
            false,
        );
        let current = app.session.map().projection.code();
        let local = current.starts_with("local:");
        big_menu(ui, app, "basemap", "Projection", "Choose how the flat map lays out the Earth.", move |ui, app| {
            let mut items: Vec<(String, String)> = vec![("mercator".into(), "Web Mercator".into())];
            items.extend(rustgis_engine::map::projection::PRESETS.iter().map(|(id, label, _)| (id.to_string(), label.to_string())));
            for (id, label) in items {
                if choice_row(ui, is_projection(&current, &id), tl!(label.as_str())).clicked() {
                    if app.run("map.projection", json!({"type": id})).is_ok() {
                        let _ = app.run("map.zoomFull", Value::Null);
                    }
                    ui.close();
                }
            }
            // A local engineering drawing's plane, in metres with no basemap (#1971).
            if choice_row(ui, current == "engineering", tl!("Engineering (local metres)")).clicked() {
                if app.run("map.projection", json!({"type": "engineering"})).is_ok() {
                    let _ = app.run("map.zoomFull", Value::Null);
                }
                ui.close();
            }
            ui.separator();
            if ui.button(tl!("Coordinate System…")).clicked() {
                let _ = app.run("ui.dialog", json!({"name": "coordinateSystem"}));
                ui.close();
            }
        });
        col(ui, |ui| {
            small(ui, app, "globe_view", "Global", "A globe scene.", "map.viewMode", json!({"mode": "global"}), on);
            small(
                ui,
                app,
                "map",
                "Local",
                "A flat scene centred on the view (azimuthal equidistant).",
                "map.viewMode",
                json!({"mode": "local"}),
                local,
            );
        });
    });
    let v = app.session.map().view.clone();
    group(ui, "Effects", |ui| {
        col(ui, |ui| {
            let sun = v.effects.sun_time;
            small_menu(ui, app, "brightness", "Illumination", "Day and night shading for a time.", move |ui, app| {
                if choice_row(ui, sun.is_none(), tl!("Off")).clicked() {
                    let _ = app.run("map.effects", json!({"sunTime": null}));
                    ui.close();
                }
                // Never the current choice: it keeps the moment it is picked, which has a row below.
                if ui.add(choice_button(ui, false, tl!("Now"))).clicked() {
                    let _ = app.run("map.effects", json!({"sunTime": "now"}));
                    ui.close();
                }
                let now = web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
                let day = (now / 86_400.0).floor() * 86_400.0;
                let mut listed = false;
                for (label, h) in [("06:00 UTC", 6.0), ("12:00 UTC", 12.0), ("18:00 UTC", 18.0), ("00:00 UTC", 0.0)] {
                    let time = day + h * 3600.0;
                    let on = sun == Some(time);
                    listed |= on;
                    if choice_row(ui, on, label).clicked() {
                        let _ = app.run("map.effects", json!({"sunTime": time}));
                        ui.close();
                    }
                }
                // Any other moment, such as the one Now kept or a row picked on another day.
                if let Some(time) = sun
                    && !listed
                    && choice_row(ui, true, sun_time_label(time)).clicked()
                {
                    ui.close();
                }
            });
            let wx = v.effects.weather;
            small_menu(ui, app, "graticule", "Weather", "Haze, fog, rain or snow over the map.", move |ui, app| {
                for (label, code, w) in [
                    ("None", "none", Weather::None),
                    ("Haze", "haze", Weather::Haze),
                    ("Fog", "fog", Weather::Fog),
                    ("Rain", "rain", Weather::Rain),
                    ("Snow", "snow", Weather::Snow),
                ] {
                    if choice_row(ui, wx == w, tl!(label)).clicked() {
                        let _ = app.run("map.effects", json!({"weather": code}));
                        ui.close();
                    }
                }
            });
        });
        col(ui, |ui| {
            let (vig, edges, tilt, grain) = (v.effects.vignette, v.effects.edges, v.effects.tilt_shift, v.effects.grain);
            let stars = v.effects.stars;
            small_form_menu(ui, app, "eye", "Visual Effect", "Vignette, edge outlines and the stars around the globe.", move |ui, app| {
                if ui.checkbox(&mut vig.clone(), tl!("Vignette")).clicked() {
                    let _ = app.run("map.effects", json!({"vignette": !vig}));
                }
                if ui.checkbox(&mut edges.clone(), tl!("Edges")).clicked() {
                    let _ = app.run("map.effects", json!({"edges": !edges}));
                }
                if ui.checkbox(&mut stars.clone(), tl!("Stars")).clicked() {
                    let _ = app.run("map.effects", json!({"stars": !stars}));
                }
            });
            small_form_menu(ui, app, "zoom_box", "Camera Effect", "Tilt-shift blur and film grain.", move |ui, app| {
                if ui.checkbox(&mut tilt.clone(), tl!("Tilt-shift")).clicked() {
                    let _ = app.run("map.effects", json!({"tiltShift": !tilt}));
                }
                if ui.checkbox(&mut grain.clone(), tl!("Film grain")).clicked() {
                    let _ = app.run("map.effects", json!({"grain": !grain}));
                }
            });
        });
        col(ui, |ui| {
            let fx = v.effects.clone();
            small_form_menu(
                ui,
                app,
                "contrast",
                "Postprocessing",
                "Brightness, contrast, saturation and sepia for the whole map.",
                move |ui, app| {
                    for (label, key, mut val, lo) in [
                        ("Brightness", "brightness", fx.brightness, -100.0),
                        ("Contrast", "contrast", fx.contrast, -100.0),
                        ("Saturation", "saturation", fx.saturation, -100.0),
                        ("Sepia", "sepia", fx.sepia, 0.0),
                    ] {
                        ui.horizontal(|ui| {
                            let input_label = ui.label(tl!(label));
                            let r = ui.add(egui::Slider::new(&mut val, lo..=100.0).update_while_editing(false)).labelled_by(input_label.id);
                            if r.drag_stopped() || (crate::widgets::changed(&r) && !r.dragged()) {
                                let _ = app.run("map.effects", json!({key: val}));
                            }
                        });
                    }
                    if ui.button(tl!("Reset Effects")).clicked() {
                        let _ = app.run("map.effects", json!({"reset": true}));
                        ui.close();
                    }
                },
            );
            let cv = v.color_vision;
            small_menu(ui, app, "eye", "Color Vision", "See the map as people with colour vision deficiencies do.", move |ui, app| {
                for c in rustgis_engine::map::view::ColorVision::ALL {
                    if choice_row(ui, cv == c, tl!(c.label())).clicked() {
                        let _ = app.run("map.colorVision", json!({"mode": c.code()}));
                        ui.close();
                    }
                }
            });
        });
    });
    group(ui, "Scene", |ui| {
        let on = v.terrain.is_some();
        // The active DEM by name, so a recorded step replays on it, not on whatever is active then.
        let dem =
            app.session.active_layer.and_then(|id| app.session.map().layer(id)).filter(|l| l.raster.is_some()).map(|l| l.name.clone());
        big_split_form_menu(
            ui,
            app,
            "relief",
            "Terrain",
            "Drape the map over the heights of the active raster layer (a DEM, in metres), and tilt the map to see the relief. Click again to flatten it.",
            "map.terrain",
            match (on, dem) {
                (true, _) => json!({"off": true}),
                (false, Some(layer)) => json!({"layer": layer}),
                (false, None) => json!({}),
            },
            on,
            "Terrain options",
            "Stretch the heights, or cut the relief into a block diagram with walls.",
            on,
            terrain_menu,
        );
        col(ui, |ui| {
            small(
                ui,
                app,
                "polygon_tool",
                "Wireframe",
                "Draw polygons as outlines only.",
                "map.drawingMode",
                json!({"mode": if v.wireframe { "standard" } else { "wireframe" }}),
                v.wireframe,
            );
            let pr = app.session.active_layer.and_then(|id| app.session.map().layer(id)).map_or(0, |l| l.priority);
            small(
                ui,
                app,
                "up",
                "Raise Priority",
                "Draw the selected layer above others.",
                "layer.priority",
                json!({"value": pr + 1}),
                pr > 0,
            );
            small(
                ui,
                app,
                "down",
                "Lower Priority",
                "Draw the selected layer below others.",
                "layer.priority",
                json!({"value": pr - 1}),
                pr < 0,
            );
        });
        col(ui, |ui| {
            let clip = v.clip_distance;
            small_menu(ui, app, "scale_range", "View Clipping", "Hide features far from the view's centre.", move |ui, app| {
                if choice_row(ui, clip.is_none(), tl!("None")).clicked() {
                    let _ = app.run("map.clipping", json!({"mode": "none"}));
                    ui.close();
                }
                for km in [100.0, 500.0, 1000.0, 3000.0] {
                    if choice_row(ui, clip == Some(km * 1000.0), crate::measure_units::distance(km * 1000.0, app.ui.measurement_imperial))
                        .clicked()
                    {
                        let _ = app.run("map.clipping", json!({"mode": "distance", "distance": km * 1000.0}));
                        ui.close();
                    }
                }
            });
            small(
                ui,
                app,
                "dra",
                "Speed Display",
                "Faster drawing: no antialiasing.",
                "map.displayType",
                json!({"mode": if v.fast { "quality" } else { "speed" }}),
                v.fast,
            );
            // Drawn and written by the desktop app only: the browser's `ui.dialog` refuses it.
            #[cfg(not(target_arch = "wasm32"))]
            small(
                ui,
                app,
                "maneuver_roundabout",
                "Export Orbit…",
                "Write a turn of the view about its centre as an animated GIF or PNG frames.",
                "ui.dialog",
                json!({"name": "exportOrbit"}),
                false,
            );
        });
    });
    group(ui, "Windows", |ui| {
        col(ui, |ui| {
            small(
                ui,
                app,
                "edit",
                "Annotate",
                "Show or hide the Annotate pane.",
                "ui.pane.annotation",
                Value::Null,
                app.ui.right == Some(RightPane::Annotation),
            );
            #[cfg(not(target_arch = "wasm32"))]
            small(
                ui,
                app,
                "web_map",
                "To GeoLens",
                "Show or hide the To GeoLens pane: publish a layer to a GeoLens server.",
                "ui.pane.geolens",
                Value::Null,
                app.ui.right == Some(RightPane::GeoLens),
            );
        });
        big(
            ui,
            app,
            "contents",
            "Layers",
            "Show or hide the Layers pane.",
            "ui.pane.contents",
            Value::Null,
            app.ui.left == Some(crate::LeftPane::Contents),
            false,
        );
        big(
            ui,
            app,
            "catalog",
            "Browser\nPane",
            "Show or hide the Browser pane.",
            "ui.pane.catalog",
            Value::Null,
            app.ui.left == Some(crate::LeftPane::Catalog),
            false,
        );
        big(
            ui,
            app,
            "web_map",
            "Data\nSources",
            "Show or hide the Data Sources pane: favourites, recent data, saved services, databases and STAC APIs, and a library of public sources.",
            "ui.pane.sources",
            Value::Null,
            app.ui.left == Some(crate::LeftPane::Sources),
            false,
        );
        big(
            ui,
            app,
            "geoprocessing",
            "Tools\nPane",
            "Show or hide the Tools pane.",
            "ui.pane.geoprocessing",
            Value::Null,
            app.ui.right == Some(RightPane::Geoprocessing),
            false,
        );
        col(ui, |ui| {
            small(
                ui,
                app,
                "symbology",
                "Symbology",
                "Show the Symbology pane for the selected layer.",
                "ui.pane.symbology",
                Value::Null,
                app.ui.right == Some(RightPane::Symbology),
            );
            small(
                ui,
                app,
                "history",
                "History",
                "Geoprocessing history.",
                "ui.pane.history",
                Value::Null,
                app.ui.right == Some(RightPane::History),
            );
            small(
                ui,
                app,
                "identify",
                "Details",
                "Details of the selected layer, on the Source tab of its properties.",
                "ui.pane.details",
                Value::Null,
                crate::layerprops::source_in_view(&app.ui),
            );
        });
        col(ui, |ui| {
            if !crate::extensionsui::hidden(app, "ui.pane.assistant") {
                small(
                    ui,
                    app,
                    "assistant",
                    "AI Assistant",
                    "Show or hide the AI Assistant.",
                    "ui.pane.assistant",
                    Value::Null,
                    app.ui.right == Some(RightPane::Assistant),
                );
            }
            small(
                ui,
                app,
                "bookmark",
                "Bookmarks",
                "Show or hide the Bookmarks pane: every map's bookmarks.",
                "ui.pane.bookmarks",
                Value::Null,
                app.ui.right == Some(RightPane::Bookmarks),
            );
            small(
                ui,
                app,
                "label",
                "Labeling",
                "Show the Labeling pane for the selected layer.",
                "ui.pane.labeling",
                Value::Null,
                app.ui.right == Some(RightPane::Labeling),
            );
        });
        col(ui, |ui| {
            small(
                ui,
                app,
                "table",
                "Attribute Table",
                "Open the selected layer's table.",
                "table.open",
                Value::Null,
                app.session.table_layer.is_some(),
            );
            small(
                ui,
                app,
                "message_log",
                "Messages",
                "Review errors, warnings, information and failed network requests from this session.",
                "ui.pane.diagnosticLog",
                Value::Null,
                app.ui.right == Some(RightPane::DiagnosticLog),
            );
            small(
                ui,
                app,
                "settings",
                "Layer Properties",
                "Show the selected layer's settings in one place.",
                "ui.pane.layerProperties",
                Value::Null,
                app.ui.right == Some(RightPane::LayerProperties),
            );
        });
    });
    group(ui, "Navigation", |ui| {
        big(ui, app, "zoom_world", "World", "Zoom to the whole world.", "map.zoomWorld", Value::Null, false, false);
        col(ui, |ui| {
            small(
                ui,
                app,
                "explore",
                "Navigator",
                "On-screen compass, zoom slider and pan pad.",
                "map.navigator",
                Value::Null,
                v.navigator,
            );
            small(
                ui,
                app,
                "goto_xy",
                "Camera",
                "See and set the camera's position and scale.",
                "ui.dialog",
                json!({"name": "camera"}),
                false,
            );
            small(
                ui,
                app,
                "search",
                "Magnifier",
                "A magnifying lens that follows the pointer.",
                "ui.magnifier",
                Value::Null,
                app.map.magnifier,
            );
        });
    });
    group(ui, "Link", |ui| {
        col(ui, |ui| {
            let split = crate::mapview::split_map(app).is_some();
            small(ui, app, "pane_right", "Side by Side", "Show a second map beside this one.", "ui.splitView", Value::Null, split);
            small(ui, app, "zoom_full", "Link Views", "Maps move together.", "view.linkViews", Value::Null, app.session.project.link_views);
            small(
                ui,
                app,
                "goto_xy",
                "Link Cursors",
                "Show the pointer's place on the other map.",
                "ui.linkCursors",
                Value::Null,
                app.ws.link_cursors,
            );
        });
    });
    group(ui, "Workspace", |ui| {
        col(ui, |ui| {
            small(
                ui,
                app,
                "catalog",
                "Browser View",
                "The project's items in place of the map.",
                "ui.catalogView",
                Value::Null,
                app.ws.catalog_view,
            );
            small(ui, app, "run", "Tasks", "Step through a task.", "ui.pane.tasks", Value::Null, app.ui.right == Some(RightPane::Tasks));
            small(
                ui,
                app,
                "history",
                "Workflow Manager",
                "Track jobs and their status.",
                "ui.pane.jobs",
                Value::Null,
                app.ui.right == Some(RightPane::Jobs),
            );
        });
        col(ui, |ui| {
            let sets: Vec<String> = app.ui.pane_sets.iter().map(|x| x.0.clone()).collect();
            small_menu(ui, app, "pane", "Pane Sets", "Save the panes you have open, and switch back to them.", move |ui, app| {
                for n in &sets {
                    if ui.button(crate::i18n::shaped(n)).clicked() {
                        let _ = app.run("ui.paneSet", json!({"load": n}));
                        ui.close();
                    }
                }
                ui.separator();
                for n in ["Mapping", "Editing", "Analysis"] {
                    if ui.button(crate::i18n::fmt("Save as {name}", &[("name", tl_raw!(n))])).clicked() {
                        let _ = app.run("ui.paneSet", json!({"save": tl!(n)}));
                        ui.close();
                    }
                }
            });
            small(
                ui,
                app,
                "identify",
                "Item Pop-ups",
                "Show details when hovering items in the Browser view.",
                "ui.itemPopups",
                Value::Null,
                app.ws.item_popups,
            );
        });
    });
    group(ui, "Animation", |ui| {
        let n = app.session.map().animation.len();
        col(ui, |ui| {
            small(
                ui,
                app,
                "bookmark",
                &crate::i18n::fmt("Add ({n})", &[("n", &n.to_string())]),
                "Add the current view as a keyframe.",
                "animation.add",
                Value::Null,
                false,
            );
            small(ui, app, "delete", "Remove", "Remove the last keyframe.", "animation.remove", Value::Null, false);
        });
        col(ui, |ui| {
            small(ui, app, "run", "Play", "Play the animation.", "ui.animationPlay", Value::Null, app.ws.playing.is_some());
            small(ui, app, "export", "Export", "Export the animation as PNG frames (zip).", "ui.exportAnimation", Value::Null, false);
        });
    });
    group(ui, "Time", |ui| {
        big(
            ui,
            app,
            "time_slider",
            "Time\nSlider",
            "Show layers through time: only the features whose date falls in the slider's window, and dated imagery for its date.",
            "ui.timeSlider",
            Value::Null,
            crate::timebar::open(app),
            false,
        );
    });
    group(ui, "Profile", |ui| {
        big(
            ui,
            app,
            "measure",
            "Profile",
            "Elevation profiles along lines, cross sections and more.",
            "ui.pane.profile",
            Value::Null,
            app.ui.right == Some(RightPane::Profile),
            false,
        );
        // A Zarr series is read by the desktop app (the web app can't read one yet).
        if !cfg!(target_arch = "wasm32") {
            big(
                ui,
                app,
                "measure",
                "Time\nSeries",
                "A Zarr variable's values through time at points clicked on the map.",
                "ui.pane.timeSeries",
                Value::Null,
                app.ui.right == Some(RightPane::TimeSeries),
                false,
            );
        }
    });
}

/// The Data tab: bringing data in, tables, fields, queries, relationships and export.
fn data_tab(app: &mut RustGisApp, ui: &mut Ui) {
    layer_templates_group(app, ui);
    data_source_group(app, ui);
    if active_layer(app).is_some_and(|l| l.is_raster()) {
        raster_data_groups(app, ui);
    } else {
        feature_data_groups(app, ui);
    }
    offline_group(app, ui);
    feature_cache_group(app, ui);
}

fn data_source_group(app: &mut RustGisApp, ui: &mut Ui) {
    group(ui, "Data Source", |ui| {
        big(
            ui,
            app,
            "open",
            "Repair\nSource",
            "Point the selected layer at its file after the file moved or was renamed.",
            "ui.dialog",
            json!({"name": "repairSource"}),
            false,
            false,
        );
        #[cfg(not(target_arch = "wasm32"))]
        if active_layer(app).is_some_and(crate::reloaddata::supported) {
            big(ui, app, "reload", "Reload\nData", crate::reloaddata::HELP, "ui.reloadData", Value::Null, false, false);
        }
    });
}

/// The Style tab: the drawing of the layer selected in Layers (its symbology, labels and
/// effects), or a hint when none is.
fn style_tab(app: &mut RustGisApp, ui: &mut Ui) {
    match active_layer(app) {
        Some(l) if l.is_raster() => raster_style_groups(app, ui),
        Some(l) if l.geometry_type() != GeometryType::None => feature_style_groups(app, ui),
        _ => layer_hint(ui, "Select a layer in Layers to style it."),
    }
    styles_group(app, ui);
}

/// The Labeling tab (#897): how the map is labelled. The selected feature layer's groups, in the
/// order of the Labeling pane's tabs, then the settings of the whole map, which need no layer.
fn labeling_tab(app: &mut RustGisApp, ui: &mut Ui) {
    match active_layer(app) {
        Some(l) if l.is_raster() => layer_hint(ui, "Labels are drawn for feature layers, not rasters."),
        Some(l) if l.geometry_type() != GeometryType::None => label_groups(app, ui),
        _ => layer_hint(ui, "Select a feature layer in Layers to label it."),
    }
    map_labeling_group(app, ui);
}

/// What a layer-dependent tab shows in place of its layer's groups: why there are none.
fn layer_hint(ui: &mut Ui, text: &str) {
    // Not a group of the tab's: hiding Style's Layer group leaves it. It says why the tab is bare.
    hint(ui, "Layer", text);
}

/// A line of text in place of a tab's groups, under `title`.
fn hint(ui: &mut Ui, title: &str, text: &str) {
    framed_group(ui, title, |ui| {
        let t = Tokens::get(ui.ctx());
        ui.add_sized(vec2(220.0, CONTENT_H), egui::Label::new(egui::RichText::new(tl!(text)).color(t.text_dim)).wrap());
    });
}

/// The Analyze tab: geoprocessing, workflows and notebooks. Its imagery groups are on the Imagery extension's tab (#1752).
fn analyze_tab(app: &mut RustGisApp, ui: &mut Ui) {
    group(ui, "Annotate", |ui| {
        big(
            ui,
            app,
            "edit",
            "Annotate",
            "Choose an image and target layer, then draw in the original image grid.",
            "ui.pane.annotation",
            Value::Null,
            app.ui.right == Some(RightPane::Annotation),
            false,
        );
    });
    analysis_groups(app, ui);
    notebook_group(app, ui);
}

/// An extension's groups (#1752), on its own tab or, for one without a tab, on the Plugins tab.
/// Nothing while it is off.
fn extension_groups(app: &mut RustGisApp, ui: &mut Ui, id: &str) {
    if !app.session.extensions().is_on(id) {
        return;
    }
    if id == rustgis_engine::extensions::IMAGERY.id {
        imagery_groups(app, ui);
    }
}

/// The Publish tab: the open layout's groups first, then the Layout Wizard, reports,
/// presentations, export and sharing.
fn publish_tab(app: &mut RustGisApp, ui: &mut Ui) {
    layout_groups(app, ui);
    new_publication_group(app, ui);
    report_group(app, ui);
    presentation_group(app, ui);
    share_groups(app, ui);
    thumbnail_group(app, ui);
}

/// The Layout Wizard, ahead of the reports so it is in reach without scrolling (#3115).
fn new_publication_group(app: &mut RustGisApp, ui: &mut Ui) {
    group(ui, "New", |ui| {
        big(
            ui,
            app,
            "new_layout",
            "Layout\nWizard…",
            "Make a publication sheet or figure of the map view, asked step by step.",
            "ui.dialog",
            json!({"name": "publicationWizard"}),
            false,
            false,
        );
    });
}

/// The layer selected in Layers.
fn active_layer(app: &RustGisApp) -> Option<&rustgis_engine::map::Layer> {
    app.session.active_layer.and_then(|id| app.session.map().layer(id))
}

/// Keeps edit commands and transient vertex modes together, with deeper settings in Editing.
fn edit_tab(app: &mut RustGisApp, ui: &mut Ui) {
    let editing = app.session.map().editing.clone();
    let pane = app.ui.right == Some(RightPane::Editing);
    group(ui, "Manage Edits", |ui| {
        big(ui, app, "edit", "Edit", "Turn editing on or off for the map.", "edit.enable", Value::Null, editing.settings.enabled, false);
        big(ui, app, "save", "Save", "Save the project with your edits.", "ui.save", Value::Null, false, false);
        col(ui, |ui| {
            small(ui, app, "undo", "Undo", "Undo the last change.", "edit.undo", Value::Null, false);
            small(ui, app, "redo", "Redo", "Redo the change you undid.", "edit.redo", Value::Null, false);
            small(ui, app, "history", "Status", "Edits since the project was saved.", "ui.pane.editing", Value::Null, pane);
        });
        // A layer loaded from PostGIS for editing saves its edits to its table, not the project
        // (desktop only: the browser doesn't reach databases).
        #[cfg(not(target_arch = "wasm32"))]
        if app.session.map().layers.iter().any(|l| l.postgis.is_some()) {
            col(ui, |ui| {
                small(
                    ui,
                    app,
                    "save",
                    "Save to PostGIS…",
                    "Save a PostGIS layer's edits to its table, unless rows changed there since.",
                    "ui.dialog",
                    json!({"name": "pgSave"}),
                    false,
                );
                small(
                    ui,
                    app,
                    "update",
                    "Discard PostGIS Edits…",
                    "Load a PostGIS layer's rows again as they are in the database, dropping its edits.",
                    "ui.dialog",
                    json!({"name": "pgDiscard"}),
                    false,
                );
            });
        }
        #[cfg(not(target_arch = "wasm32"))]
        if app.session.map().layers.iter().any(|l| l.gpkg.is_some()) {
            col(ui, |ui| {
                small(
                    ui,
                    app,
                    "save",
                    "Save to GeoPackage…",
                    "Save a GeoPackage layer's edits to its table in the file, unless rows changed there since.",
                    "ui.dialog",
                    json!({"name": "gpkgSave"}),
                    false,
                );
                small(
                    ui,
                    app,
                    "update",
                    "Discard GeoPackage Edits…",
                    "Load a GeoPackage layer's rows again as they are in the file, dropping its edits.",
                    "ui.dialog",
                    json!({"name": "gpkgDiscard"}),
                    false,
                );
            });
        }
        col(ui, |ui| {
            small(ui, app, "settings", "Settings", "Editing settings.", "ui.pane.editing", Value::Null, pane);
            small(
                ui,
                app,
                "point_tool",
                "Templates",
                "Feature templates: default values for new features.",
                "ui.pane.editing",
                Value::Null,
                pane,
            );
            small_menu(ui, app, "polygon_tool", "Topology", "Topology rules and the errors they find.", |ui, app| {
                menu_item(ui, app, "settings", "Topology Options…", "ui.pane.editing", Value::Null);
                if ui.button(tl!("Error Inspector (validate)")).clicked() {
                    let _ = app.run("topology.validate", Value::Null);
                    app.ui.open_right(RightPane::Editing);
                    ui.close();
                }
            });
        });
    });
    group(ui, "Snapping", |ui| {
        big(
            ui,
            app,
            "goto_xy",
            "Snapping",
            "Snap new vertices to nearby vertices, edges, line ends, midpoints, intersections, circle centers and quadrants, and polygon centroids.",
            "edit.snapping",
            Value::Null,
            editing.snapping.enabled,
            false,
        );
    });
    group(ui, "Features", |ui| {
        let gt = app.session.active_layer.and_then(|id| app.session.map().layer(id)).map(|l| l.geometry_type());
        let (tool, icon) = match gt {
            Some(GeometryType::Polyline) => (Tool::CreateLine, "line_tool"),
            Some(GeometryType::Polygon) => (Tool::CreatePolygon, "polygon_tool"),
            _ => (Tool::CreatePoint, "point_tool"),
        };
        let checked = app.session.tool.creates();
        let (r, options) = big_split_menu(
            ui,
            app,
            icon,
            "Create",
            "Draw new features in the selected layer. Double-click to finish lines and polygons.",
            "tool.set",
            json!({"tool": tool.code()}),
            checked,
            "Create options",
            "Create a feature by drawing or by coordinates.",
            true,
            |ui, app| {
                menu_item(ui, app, "goto_xy", "Point by Coordinates…", "ui.dialog", json!({"name":"createPointXY"}));
            },
        );
        crate::showme::ring(ui, app, options.rect, "ui.dialog", &json!({"name":"createPointXY"}));
        if r.clicked() {
            app.map.cancel_sketch();
        }
        let can_box = crate::boxedit::ready(app);
        ui.add_enabled_ui(can_box, |ui| {
            let r = big(
                ui,
                app,
                "g_rect",
                "Rotated\nBox",
                "Draw boxes; drag the paddle to rotate, corners to resize. Space or middle-drag pans.",
                "tool.set",
                json!({"tool":"rotatedBox"}),
                app.session.tool == Tool::RotatedBox,
                false,
            );
            if r.clicked() {
                app.map.cancel_sketch();
                app.ui.open_right(RightPane::Editing);
            }
            r.on_disabled_hover_text(tl!("Turn editing on and select a loaded polygon layer in a flat Earth map."));
        });
        let can_circle = crate::circleedit::ready(app);
        ui.add_enabled_ui(can_circle, |ui| {
            let r = big(
                ui,
                app,
                "g_circle",
                "Circle",
                "Draw circle features from centre to edge; drag the radius handle to resize. Space or middle-drag pans.",
                "tool.set",
                json!({"tool":"circle"}),
                app.session.tool == Tool::Circle,
                false,
            );
            if r.clicked() {
                app.map.cancel_sketch();
                app.ui.open_right(RightPane::Editing);
            }
            r.on_disabled_hover_text(tl!("Turn editing on and select a loaded polygon layer in a flat Earth map."));
        });
        big(ui, app, "delete", "Delete", "Delete the selected features.", "edit.delete", Value::Null, false, false);
        let r = big(
            ui,
            app,
            "vertices",
            "Edit\nVertices",
            "Drag the selected features' vertices to move them, click an edge to add one, Delete to remove one.",
            "tool.set",
            json!({"tool": "editVertices"}),
            app.session.tool == Tool::EditVertices,
            false,
        );
        if r.clicked() {
            app.map.cancel_sketch();
        }
        big(
            ui,
            app,
            "calc_geom",
            "Modify",
            "Move, rotate, scale, merge, explode, split, cut, reshape or flip the selected features.",
            "ui.pane.editing",
            Value::Null,
            pane,
            false,
        );
        col(ui, |ui| {
            small(
                ui,
                app,
                "vertices",
                "Shared Vertices",
                "Move polygon vertices stored at the same coordinate in this layer, including point-only contacts.",
                "ui.moveSharedVertices",
                Value::Null,
                app.map.move_shared_vertices,
            );
            small(
                ui,
                app,
                "line_tool",
                "Trace",
                "While drawing, click two points on a feature's edge to follow the edge between them.",
                "ui.traceEdges",
                Value::Null,
                app.map.trace_edges,
            );
        });
    });
    group(ui, "Tools", |ui| {
        big_menu(ui, app, "tools", "Editor\nTools", "Every editing tool.", |ui, app| {
            for (label, id, p) in [
                ("Merge", "edit.merge", Value::Null),
                ("Explode", "edit.explode", Value::Null),
                ("Flip Line", "edit.flip", Value::Null),
                ("Rotate 90°", "edit.rotate", json!({"angle": 90})),
                ("Scale ×2", "edit.scale", json!({"factor": 2})),
                ("Scale ×½", "edit.scale", json!({"factor": 0.5})),
            ] {
                menu_item(ui, app, "calc_geom", label, id, p);
            }
            if ui.button(tl!("Split (click the line)")).clicked() {
                app.map.split_mode = true;
                ui.close();
            }
            menu_item(ui, app, "split", "Cut Polygon", "tool.set", json!({"tool": "cutPolygon"}));
            menu_item(ui, app, "polygon_tool", "Reshape", "tool.set", json!({"tool": "reshape"}));
            menu_item(ui, app, "vertices", "Edit Vertices", "tool.set", json!({"tool": "editVertices"}));
            menu_item(ui, app, "calc_geom", "Move, Rotate, Scale…", "ui.pane.editing", Value::Null);
        });
    });
    group(ui, "Elevation", |ui| {
        let mode = match &editing.settings.elevation {
            rustgis_engine::map::design::Elevation::None => "None",
            rustgis_engine::map::design::Elevation::Constant(_) => "Constant",
            rustgis_engine::map::design::Elevation::Surface(_) => "Surface",
        };
        small_menu(ui, app, "relief", mode, "Where new features get their elevation (the z field).", |ui, app| {
            let elevation = app.session.map().editing.settings.elevation.clone();
            if choice_row(ui, matches!(elevation, rustgis_engine::map::design::Elevation::None), tl!("None")).clicked() {
                let _ = app.run("edit.elevation", json!({"mode": "none"}));
                ui.close();
            }
            if choice_row(ui, matches!(elevation, rustgis_engine::map::design::Elevation::Constant(_)), tl!("Constant…")).clicked() {
                let _ = app.run_by_user("ui.pane.editing", Value::Null);
                ui.close();
            }
            let rasters: Vec<String> = app.session.map().layers.iter().filter(|l| l.is_raster()).map(|l| l.name.clone()).collect();
            for r in rasters {
                let selected = matches!(&elevation, rustgis_engine::map::design::Elevation::Surface(surface) if surface == &r);
                if choice_row(ui, selected, crate::i18n::fmt("Surface: {layer}", &[("layer", &r)])).clicked() {
                    let _ = app.run("edit.elevation", json!({"mode": "surface", "surface": r}));
                    ui.close();
                }
            }
        });
    });
    group(ui, "Corrections", |ui| {
        let on = editing.settings.ground_to_grid.is_some();
        big(
            ui,
            app,
            "scale_range",
            "Ground\nTo Grid",
            "Scale and rotate entered distances and directions to the grid.",
            "ui.pane.editing",
            Value::Null,
            on,
            false,
        );
    });
    graphics_group(app, ui);
    graphics_and_text_group(app, ui);
    clipboard_group(app, ui);
}

fn share_groups(app: &mut RustGisApp, ui: &mut Ui) {
    group(ui, "Output", |ui| {
        export_map_button(ui, app);
        big(
            ui,
            app,
            "export_layer",
            "Export\nFeatures",
            "Export the selected layer to GeoJSON or CSV.",
            "ui.exportLayer",
            Value::Null,
            false,
            false,
        );
        col(ui, |ui| {
            small(
                ui,
                app,
                "print",
                "Print Map",
                "Print the map view (through the system's PDF viewer).",
                "ui.printMap",
                Value::Null,
                false,
            );
            small(
                ui,
                app,
                "copy",
                "Capture To Clipboard",
                "Copy an image of the map to the clipboard.",
                "ui.captureMap",
                Value::Null,
                false,
            );
            small_menu(ui, app, "print", "Report", "Export the report, or save it as a report file or template.", |ui, app| {
                menu_item(ui, app, "print", "Export Report…", "ui.exportReport", Value::Null);
                menu_item(ui, app, "save_as", "Save As Report File…", "ui.saveItem", json!({"kind": "report"}));
                menu_item(ui, app, "save_as", "Save As Report Template…", "ui.saveItem", json!({"kind": "reportTemplate"}));
            });
        });
        // A column holds three rows: Presentation and Export To 3D get one of their own.
        col(ui, |ui| {
            small_menu(
                ui,
                app,
                "web_map",
                "Presentation",
                "Export the presentation as a slideshow or PDF, or save it as a file.",
                |ui, app| {
                    menu_item(ui, app, "web_map", "Export Presentation…", "ui.exportPresentation", Value::Null);
                    menu_item(ui, app, "save_as", "Save As Presentation File…", "ui.saveItem", json!({"kind": "presentation"}));
                },
            );
            small_menu(
                ui,
                app,
                "export_layer",
                "Export To 3D",
                "Export the selected layer as a 3D model (OBJ or STL), polygons extruded.",
                |ui, app| {
                    menu_item(ui, app, "export_layer", "Wavefront OBJ…", "ui.saveItem", json!({"kind": "obj"}));
                    menu_item(ui, app, "export_layer", "STL 3D Model…", "ui.saveItem", json!({"kind": "stl"}));
                },
            );
        });
    });
    group(ui, "Package", |ui| {
        big(
            ui,
            app,
            "package",
            "Project\nPackage",
            "Bundle the project and its data into one file to share.",
            "ui.saveItem",
            json!({"kind": "projectPackage"}),
            false,
            false,
        );
        col(ui, |ui| {
            small(ui, app, "map", "Map", "Bundle the active map and its data.", "ui.saveItem", json!({"kind": "mapPackage"}), false);
            small(
                ui,
                app,
                "map",
                "Mobile Map",
                "Bundle the visible layers, with simplified geometry for phones and tablets.",
                "ui.saveItem",
                json!({"kind": "mobilePackage"}),
                false,
            );
            small(
                ui,
                app,
                "history",
                "Results",
                "Bundle the geoprocessing history with the layers it made.",
                "ui.saveItem",
                json!({"kind": "gpPackage"}),
                false,
            );
        });
    });
    group(ui, "Share As", |ui| {
        big(
            ui,
            app,
            "web_map",
            "Web\nMap",
            "Share the map as a web page that needs no server.",
            "ui.share",
            json!({"kind": "webMap"}),
            false,
            false,
        );
        col(ui, |ui| {
            // To a file at a click, the everyday case; to a GeoLens server from the arrow, where the
            // desktop app can write the file it uploads.
            #[cfg(not(target_arch = "wasm32"))]
            crate::widgets::small_split_menu(
                ui,
                app,
                "export_layer",
                "Web Layer",
                "Share the selected layer as an OGC API Features collection with its style.",
                "ui.share",
                json!({"kind": "webLayer"}),
                "Web Layer options",
                "Share the layer somewhere other than a file.",
                |ui, app| menu_item(ui, app, "web_map", "To GeoLens…", "ui.pane.geolens", json!({"open": true})),
            );
            #[cfg(target_arch = "wasm32")]
            small(
                ui,
                app,
                "export_layer",
                "Web Layer",
                "Share the selected layer as an OGC API Features collection with its style.",
                "ui.share",
                json!({"kind": "webLayer"}),
                false,
            );
            small(
                ui,
                app,
                "symbology",
                "Web Style",
                "Share the selected layer's symbology as a MapLibre style.",
                "ui.share",
                json!({"kind": "webStyle"}),
                false,
            );
            small(
                ui,
                app,
                "search",
                "Locator",
                "Share the selected layer's names as a place-search locator.",
                "ui.share",
                json!({"kind": "locator"}),
                false,
            );
        });
        col(ui, |ui| {
            small(
                ui,
                app,
                "package",
                "Geodata Service",
                "Share every layer and table as OGC API Features collections.",
                "ui.share",
                json!({"kind": "geodataService"}),
                false,
            );
            small(
                ui,
                app,
                "modelbuilder",
                "Web Tool",
                "Share the last model as a tool file.",
                "ui.share",
                json!({"kind": "webTool"}),
                false,
            );
            small(
                ui,
                app,
                "globe_view",
                "Web Scene",
                "Share the map in 3D (glTF), polygons extruded.",
                "ui.share",
                json!({"kind": "webScene"}),
                false,
            );
        });
        col(ui, |ui| {
            small(
                ui,
                app,
                "graphics_layer",
                "Web Link Chart",
                "Share the map's relationships as a link chart page.",
                "ui.share",
                json!({"kind": "linkChart"}),
                false,
            );
            small(
                ui,
                app,
                "history",
                "Jobs",
                "Shares made, with Manage tools to update them.",
                "ui.pane.shares",
                Value::Null,
                app.ui.right == Some(RightPane::Shares),
            );
            // Deep learning packages are the Imagery extension's (#1752).
            if app.session.extensions().is_on(rustgis_engine::extensions::IMAGERY.id) {
                small(
                    ui,
                    app,
                    "modelbuilder",
                    "Deep Learning",
                    "Package a trained deep learning model.",
                    "ui.saveItem",
                    json!({"kind": "dlPackage"}),
                    false,
                );
            }
        });
    });
    group(ui, "Layout", |ui| {
        export_layout_button(ui, app, "Export\nLayout", "Export the open layout as PDF, PNG or SVG.");
        big(
            ui,
            app,
            "print",
            "Print\nLayout",
            "Print the open layout (through the system's PDF viewer).",
            "ui.printLayout",
            Value::Null,
            false,
            false,
        );
    });
    group(ui, "Save As", |ui| {
        big(ui, app, "save_as", "Project", "Save the project under a new name.", "ui.saveAs", Value::Null, false, false);
        big(ui, app, "new_layout", "Layout\nFile", "Save the open layout as a layout file.", "ui.saveLayout", Value::Null, false, false);
        col(ui, |ui| {
            small(
                ui,
                app,
                "map",
                "Map File",
                "Save the active map (with its data) as a map file.",
                "ui.saveItem",
                json!({"kind": "map"}),
                false,
            );
            small(
                ui,
                app,
                "add_data",
                "Layer File",
                "Save the selected layer with its symbology as a layer file.",
                "ui.saveItem",
                json!({"kind": "layer"}),
                false,
            );
            small(
                ui,
                app,
                "symbology",
                "Style Items",
                "Save the project's styles to a style file.",
                "ui.saveItem",
                json!({"kind": "styles"}),
                false,
            );
        });
        col(ui, |ui| {
            small(
                ui,
                app,
                "save_as",
                "Project Template",
                "Save the project's setup, without its features, as a template.",
                "ui.saveItem",
                json!({"kind": "template"}),
                false,
            );
            small(ui, app, "run", "Task Item", "Save the last task as a task file.", "ui.saveItem", json!({"kind": "task"}), false);
            small(
                ui,
                app,
                "symbology",
                "Color Ramps",
                "Save the project's custom color ramps to a color ramp file.",
                "ui.saveItem",
                json!({"kind": "ramps"}),
                false,
            );
        });
    });
}

/// The selected layout element if it's a map frame, else the layout's first frame.
fn layout_frame(app: &RustGisApp) -> Option<u32> {
    let l = app.session.active_layout.and_then(|i| app.session.project.layouts.get(i))?;
    app.layout
        .selected
        .filter(|id| matches!(l.element(*id).map(|e| &e.kind), Some(rustgis_engine::map::layout::ElementKind::MapFrame { .. })))
        .or_else(|| l.first_frame())
}

fn layout_groups(app: &mut RustGisApp, ui: &mut Ui) {
    use rustgis_engine::map::layout::ElementKind;
    let Some(li) = app.session.active_layout else { return };
    let Some(layout) = app.session.project.layouts.get(li).cloned() else { return };
    let frame = layout_frame(app);
    let add = |app: &mut RustGisApp, mut p: Value| {
        p["layout"] = json!(li);
        // Only to a kind that reads it: the others refuse a frame.
        let kind = p["kind"].as_str().unwrap_or_default();
        if let Some(f) = frame.filter(|_| rustgis_engine::cmd::layout::add_element_reads_frame(kind)) {
            p["frame"] = json!(f);
        }
        match app.run("layout.addElement", p) {
            Ok(v) => app.layout.selected = v["element"].as_u64().map(|v| v as u32),
            // A locked frame takes no grid or extent indicator: say so rather than nothing (#536).
            Err(e) => app.session.notify(e, true),
        }
    };
    group(ui, "Page", |ui| {
        big_form_menu(
            ui,
            app,
            "new_layout",
            "Page\nSize",
            "Change the page size and orientation.",
            holds_settings(|ui, app| {
                for (id, label, w, h) in rustgis_engine::map::layout::PAGES {
                    let landscape = layout.width > layout.height || rustgis_engine::map::layout::is_slide_page(id);
                    let (pw, ph) = if landscape { (h.max(*w), h.min(*w)) } else { (*w, *h) };
                    let on = (layout.width - pw).abs() < 0.5 && (layout.height - ph).abs() < 0.5;
                    let row = ui.radio(on, page_label(label, *w, *h));
                    if row.clicked() {
                        let _ = app.run(
                            "layout.page",
                            json!({"layout": li, "page": id, "orientation": if landscape { "landscape" } else { "portrait" }}),
                        );
                    }
                    picked(ui, &row);
                }
                ui.separator();
                for o in ["Portrait", "Landscape"] {
                    let row = ui.button(tl!(o));
                    if row.clicked() {
                        let _ = app.run("layout.page", json!({"layout": li, "orientation": o.to_lowercase()}));
                    }
                    picked(ui, &row);
                }
                page_color(ui, app, li, &layout);
            }),
        );
        col(ui, |ui| {
            let snap = !app.layout.no_snap;
            let desc = "Snap elements to guides, the page and each other as you move or resize them. Hold Alt to place one freely.";
            if small(ui, app, "keep_tool", "Snap", desc, "ui.menu", Value::Null, snap).clicked() {
                app.layout.no_snap = snap;
            }
            let shown = !app.layout.no_rulers;
            let desc = "Show rulers. Drag from a ruler to add a guide; drag a guide back onto it to remove it.";
            if small(ui, app, "measure", "Rulers", desc, "ui.menu", Value::Null, shown).clicked() {
                app.layout.no_rulers = shown;
            }
            if !layout.guides.is_empty() {
                small(
                    ui,
                    app,
                    "delete",
                    "Clear Guides",
                    "Remove every guide from this layout.",
                    "layout.guides",
                    json!({"layout": li, "clear": true}),
                    false,
                );
            }
        });
    });
    group(ui, "Map Frames", |ui| {
        big_menu(ui, app, "map", "Map\nFrame", "Add a map frame showing a map of the project.", |ui, app| {
            for (shape, label) in [("rectangle", "Rectangle"), ("circle", "Circle"), ("ellipse", "Ellipse")] {
                if ui.button(tl!(label)).clicked() {
                    if let Ok(v) = app.run("layout.addFrame", json!({"layout": li, "shape": shape})) {
                        app.layout.selected = v["element"].as_u64().map(|v| v as u32);
                    }
                    ui.close();
                }
            }
            for (shape, label) in [("polygon", "Polygon (draw)"), ("lasso", "Lasso (draw)")] {
                if ui.button(tl!(label)).clicked() {
                    let _ = app.run("ui.layoutTool", json!({"shape": shape}));
                    ui.close();
                }
            }
        });
        let navigate = app.layout.navigate;
        let desc = "Drag inside map frames to pan their maps and turn the wheel to zoom them, instead of moving them. Esc stops.";
        if big(ui, app, "explore", "Pan/Zoom\nMap", desc, "ui.menu", Value::Null, navigate, false).clicked() {
            app.layout.navigate = !navigate;
        }
        col(ui, |ui| {
            let has_grid = frame.and_then(|f| layout.element(f)).is_some_and(|e| e.kind.grid_list().next().is_some());
            if small(
                ui,
                app,
                "graticule",
                "Grid",
                "Draw a labelled latitude/longitude grid over the map frame.",
                "ui.menu",
                Value::Null,
                has_grid,
            )
            .clicked()
            {
                match frame {
                    // Off is every grid of the frame (#4019).
                    Some(f) if has_grid => {
                        let _ = app.run("layout.update", json!({"layout": li, "element": f, "grid": false}));
                    }
                    _ => add(app, json!({"kind": "grid"})),
                }
            }
            let others: Vec<(u32, String)> = layout
                .elements
                .iter()
                .filter(|e| Some(e.id) != frame && matches!(e.kind, ElementKind::MapFrame { .. }))
                .map(|e| (e.id, e.name.clone()))
                .collect();
            small_menu(ui, app, "g_rect", "Extent Indicator", "Outline another frame's extent in this map frame.", |ui, app| {
                if others.is_empty() {
                    ui.label(egui::RichText::new(tl!("Add a second map frame first")).weak());
                }
                let outlined = frame.and_then(|f| layout.element(f)).map(|e| e.kind.extent_indicators()).unwrap_or_default();
                for (id, name) in &others {
                    let label = format!("{name} ({id})");
                    if outlined.iter().any(|i| i.of == *id) {
                        // Ticked, and changed or removed in the Format pane.
                        ui.add_enabled(false, egui::Checkbox::new(&mut true, label));
                    } else if ui
                        .add_enabled(outlined.len() < rustgis_engine::map::layout::MAX_EXTENT_INDICATORS, egui::Button::new(label))
                        .on_disabled_hover_text(crate::i18n::fmt(
                            "A map frame outlines at most {max} other frames",
                            &[("max", &rustgis_engine::map::layout::MAX_EXTENT_INDICATORS.to_string())],
                        ))
                        .clicked()
                    {
                        add(app, json!({"kind": "extentIndicator", "of": id}));
                        ui.close();
                    }
                }
            });
            let names: Vec<String> = frame
                .and_then(|f| match layout.element(f).map(|e| &e.kind) {
                    Some(ElementKind::MapFrame { map, .. }) => app.session.project.maps.iter().find(|m| m.name.eq_ignore_ascii_case(map)),
                    _ => None,
                })
                .map(|m| m.layers.iter().filter(|l| !l.is_raster() && !l.graphics).map(|l| l.name.clone()).collect())
                .unwrap_or_default();
            small_menu(ui, app, "bookmark", "Map Series", "One page per feature of an index layer.", |ui, app| {
                for n in &names {
                    if choice_row(ui, layout.series.as_ref().is_some_and(|s| s.layer == *n), crate::i18n::shaped(n)).clicked() {
                        let _ = app.run("layout.series", json!({"layout": li, "layer": n, "frame": frame}));
                        ui.close();
                    }
                }
                if layout.series.is_some() && ui.button(tl!("Turn Off")).clicked() {
                    let _ = app.run("layout.series", json!({"layout": li, "off": true}));
                    ui.close();
                }
            });
        });
        if layout.series.is_some() {
            col(ui, |ui| {
                small(
                    ui,
                    app,
                    "prev_extent",
                    "Previous Page",
                    "Show the previous map series page.",
                    "layout.seriesPage",
                    json!({"layout": li, "page": "previous"}),
                    false,
                );
                small(
                    ui,
                    app,
                    "next_extent",
                    "Next Page",
                    "Show the next map series page.",
                    "layout.seriesPage",
                    json!({"layout": li, "page": "next"}),
                    false,
                );
                small(
                    ui,
                    app,
                    "redo",
                    "Refresh",
                    "Refresh the map series from its index layer.",
                    "layout.seriesRefresh",
                    json!({"layout": li}),
                    false,
                );
            });
        }
    });
    group(ui, "Map Surrounds", |ui| {
        for (icon, label, kind, desc) in [
            ("north_arrow", "North\nArrow", "northArrow", "Add a north arrow for the map frame."),
            ("scale_bar", "Scale\nBar", "scaleBar", "Add a scale bar for the map frame."),
            ("legend", "Legend", "legend", "Add a legend of the map frame's layers."),
            ("colorbar", "Colorbar", "colorbar", "Add a colorbar of a raster layer's colour scale in the map frame."),
        ] {
            if big(ui, app, icon, label, desc, "ui.menu", Value::Null, false, false).clicked() {
                add(app, json!({"kind": kind}));
            }
        }
        col(ui, |ui| {
            if small(ui, app, "table", "Table Frame", "Add the attribute table of a layer in the map frame.", "ui.menu", Value::Null, false)
                .clicked()
            {
                add(app, json!({"kind": "table"}));
            }
            if small(ui, app, "chart", "Chart Frame", "Add a bar chart of a layer's numeric field.", "ui.menu", Value::Null, false)
                .clicked()
            {
                add(app, json!({"kind": "chart"}));
            }
            small_menu(ui, app, "add_data", "More", "Additional surrounds.", |ui, app| {
                if ui.button(tl!("Neatline")).clicked() {
                    add(app, json!({"kind": "rectangle"}));
                    ui.close();
                }
                if ui.button(tl!("Backdrop")).clicked() {
                    add(app, json!({"kind": "rectangle", "fill": "#F1F4F8", "width": 0}));
                    ui.close();
                }
            });
        });
        col(ui, |ui| {
            let desc = "Add a raster's profile beside the map frame, along one of its section lines.";
            if small(ui, app, "layout_profile", "Profile", desc, "ui.menu", Value::Null, false).clicked() {
                add(app, json!({"kind": "profile"}));
            }
            let desc = "Add the key of a layer coloured by two variables: a grid of its class colours.";
            if small(ui, app, "bivariate_key", "Bivariate Key", desc, "ui.menu", Value::Null, false).clicked() {
                add(app, json!({"kind": "bivariate"}));
            }
        });
    });
    group(ui, "Shapes", |ui| {
        // In the middle of the page, ready to be moved and sized.
        let (pw, ph) = (layout.width, layout.height);
        let (w, h) = (pw * 0.25, ph * 0.2);
        let desc = "Add a rectangle, to frame or highlight part of the page.";
        if big(ui, app, "g_rect", "Rectangle", desc, "ui.menu", Value::Null, false, false).clicked() {
            add(app, json!({"kind": "rectangle", "x": (pw - w) / 2.0, "y": (ph - h) / 2.0, "w": w, "h": h}));
        }
        col(ui, |ui| {
            if small(ui, app, "g_circle", "Circle", "Add a circle.", "ui.menu", Value::Null, false).clicked() {
                add(app, json!({"kind": "circle"}));
            }
            if small(ui, app, "g_ellipse", "Ellipse", "Add an ellipse.", "ui.menu", Value::Null, false).clicked() {
                add(app, json!({"kind": "ellipse"}));
            }
        });
        col(ui, |ui| {
            small_menu(ui, app, "g_line", "Line", "Add a straight line.", |ui, app| {
                for d in rustgis_engine::map::layout::LineDir::ALL {
                    if ui.button(tl!(d.label())).clicked() {
                        add(app, json!({"kind": "line", "dir": d.code()}));
                        ui.close();
                    }
                }
            });
            // Pointing right; the round handle above it turns it any way.
            let desc = "Add an arrow. Turn it with the round handle above it, or set its angle in its properties.";
            if small(ui, app, "g_arrow", "Arrow", desc, "ui.menu", Value::Null, false).clicked() {
                add(app, json!({"kind": "arrow", "angle": 0}));
            }
        });
    });
    group(ui, "Text", |ui| {
        if big(ui, app, "g_text", "Text", "Add a text element.", "ui.menu", Value::Null, false, false).clicked() {
            add(app, json!({"kind": "text"}));
        }
        big(
            ui,
            app,
            "polygon_text",
            "Polygon\nText",
            "Draw the boundary of a paragraph on the layout.",
            "ui.layoutPolygonText",
            Value::Null,
            app.layout.drawing_text(),
            false,
        );
        big_menu(ui, app, "dynamic_text", "Dynamic\nText", "Add text that updates: page, date, scale, map and more.", |ui, app| {
            for (token, what) in [
                ("{date}", "Current date"),
                ("{time}", "Current time"),
                ("{scale}", "Map scale"),
                ("{map}", "Map name"),
                ("{crs}", "Coordinate system"),
                ("{page} / {pages}", "Page number"),
                ("{pageName}", "Map series page name"),
                ("{layout}", "Layout name"),
            ] {
                if ui.button(format!("{}  {token}", tl!(what))).clicked() {
                    add(app, json!({"kind": "dynamicText", "text": token}));
                    ui.close();
                }
            }
            let layers = crate::textform::StatLayer::of(&layout, &app.session.project.maps);
            crate::textform::stat_menu(ui, &layers, |token| add(app, json!({"kind": "dynamicText", "text": token})));
        });
        if big(ui, app, "picture", "Picture", "Add a PNG or JPEG picture to the page.", "ui.layoutPicture", Value::Null, false, false)
            .clicked()
        {}
    });
    group(ui, "Export", |ui| {
        export_layout_button(ui, app, "Export", "Export the layout as PDF, PNG or SVG.");
        big(ui, app, "print", "Print", "Print the layout.", "ui.printLayout", Value::Null, false, false);
        col(ui, |ui| {
            small(
                ui,
                app,
                "copy",
                "Capture To Clipboard",
                "Copy an image of the layout to the clipboard.",
                "ui.captureLayout",
                Value::Null,
                false,
            );
            small(ui, app, "save_as", "Save Layout File", "Save the layout as a layout file.", "ui.saveLayout", Value::Null, false);
            small(ui, app, "map", "Show Map", "Close the layout and show the map.", "layout.close", Value::Null, false);
        });
        col(ui, |ui| {
            // A PDF's map frames carry their coordinates (a GeoPDF) unless this is turned off: a
            // toggle, as Snap and Rulers are.
            let on = app.ui.pdf_georeference;
            let desc =
                "Export and print the layout's map frames to PDF with their coordinates, so PDF readers can locate and measure in them.";
            if small(ui, app, "globe_view", "Georeference PDF", desc, "ui.menu", Value::Null, on).clicked() {
                app.ui.pdf_georeference = !on;
            }
            // The layout in a window of its own, for a second monitor, and back: a toggle.
            let out = app.layout.window.out;
            let desc = "Show the layout in a window of its own, for a second monitor, and the map in the main window.";
            small(ui, app, "popup", "Layout Window", desc, "ui.layout.window", Value::Null, out);
        });
    });
}

/// Choose the format before opening the desktop save dialog or downloading the file.
fn export_layout_button(ui: &mut Ui, app: &mut RustGisApp, label: &str, desc: &str) {
    big_form_menu(ui, app, "export", label, desc, |ui, app| {
        let downloads = app.services.download.is_some();
        let (default, resolutions): (u32, &[u32]) = if downloads { (150, &[96, 150, 300]) } else { (200, &[96, 150, 200, 300]) };
        let mut dpi = app.ui.layout_export_dpi.unwrap_or(default);
        ui.label(tl!("Resolution"));
        ui.horizontal(|ui| {
            for &choice in resolutions {
                let text = crate::i18n::fmt("{dpi} dpi", &[("dpi", &choice.to_string())]);
                if ui.radio_value(&mut dpi, choice, text).changed() {
                    app.ui.layout_export_dpi = Some(dpi);
                }
            }
        });
        ui.separator();
        for (format, download, save) in [("pdf", "PDF", "PDF…"), ("png", "PNG", "PNG…"), ("svg", "SVG", "SVG…")] {
            let params = json!({"format": format, "dpi": dpi});
            menu_item(ui, app, "", if downloads { download } else { save }, "ui.exportLayout", params);
        }
    });
}

/// The least and most pixels a side Export Map draws at `dpi`: an export holds 16 to 8000 points a
/// side (96 to the inch) and at most 8192 pixels, past which it would lower the resolution.
fn map_export_pixels(dpi: u32) -> std::ops::RangeInclusive<u32> {
    (16 * dpi).div_ceil(96)..=(8000 * dpi / 96).min(8192)
}

/// Choose the resolution, the image size and the format before the save dialog or the download.
fn export_map_button(ui: &mut Ui, app: &mut RustGisApp) {
    let desc = "Export the map view as a PNG image (with labels and a scale bar), a GeoTIFF or a PDF.";
    big_form_menu(ui, app, "export_map", "Export\nMap", desc, |ui, app| {
        ui.label(tl!("Resolution"));
        ui.horizontal(|ui| {
            for choice in [96, 150, 192, 300] {
                let text = crate::i18n::fmt("{dpi} dpi", &[("dpi", &choice.to_string())]);
                ui.radio_value(&mut app.ui.map_export_dpi, choice, text);
            }
        });
        let dpi = app.ui.map_export_dpi;
        let pixels = map_export_pixels(dpi);
        ui.label(tl!("Size"));
        ui.horizontal(|ui| {
            if ui.radio(app.ui.map_export_size.is_none(), tl!("Current view")).clicked() {
                app.ui.map_export_size = None;
            }
            if ui.radio(app.ui.map_export_size.is_some(), tl!("Custom")).clicked() && app.ui.map_export_size.is_none() {
                // Starts at the size the view would be drawn at.
                let (w, h) = app.session.view_size;
                app.ui.map_export_size = Some([w, h].map(|points| (points * f64::from(dpi) / 96.0).round() as u32));
            }
        });
        let mut params = json!({"dpi": dpi});
        if let Some(size) = &mut app.ui.map_export_size {
            egui::Grid::new("exportMapSize").num_columns(2).show(ui, |ui| {
                for (key, label, side) in [("width", tl!("Width"), 0), ("height", tl!("Height"), 1)] {
                    let label = ui.label(label);
                    // A resolution picked since can hold fewer pixels.
                    size[side] = size[side].clamp(*pixels.start(), *pixels.end());
                    ui.add(egui::DragValue::new(&mut size[side]).range(pixels.clone()).suffix(" px")).labelled_by(label.id);
                    ui.end_row();
                    // The command measures in points, 96 to the inch.
                    params[key] = json!(f64::from(size[side]) * 96.0 / f64::from(dpi));
                }
            });
            ui.weak(tl!("The whole view is fitted in the image: another shape shows more ground."));
        }
        ui.separator();
        let downloads = app.services.download.is_some();
        for (format, download, save) in [("png", "PNG", "PNG…"), ("tif", "GeoTIFF", "GeoTIFF…"), ("pdf", "PDF", "PDF…")] {
            params["format"] = json!(format);
            menu_item(ui, app, "", if downloads { download } else { save }, "ui.exportMap", params.clone());
        }
    });
}

/// The enabled plugins with a group on the Plugins tab: those with commands or tools and no tab of
/// their own.
fn plugins_on_shared_tab() -> impl Iterator<Item = std::sync::Arc<rustgis_engine::plugins::Plugin>> {
    rustgis_engine::plugins::list()
        .into_iter()
        .filter(|p| p.enabled && p.manifest.tab.is_none() && !(p.manifest.commands.is_empty() && p.manifest.tools.is_empty()))
}

fn plugins_tab(app: &mut RustGisApp, ui: &mut Ui) {
    group(ui, "Plugins", |ui| {
        big(
            ui,
            app,
            "plugin",
            "Plugin\nManager",
            "Browse, install, update and remove plugins.",
            "ui.plugins",
            json!({"open": true}),
            false,
            false,
        );
        col(ui, |ui| {
            small(
                ui,
                app,
                "plugin_add",
                "Install From File",
                "Install a plugin from a .rgplugin file.",
                "ui.installPlugin",
                Value::Null,
                false,
            );
            small(
                ui,
                app,
                "search",
                "Browse Plugins",
                "Find plugins in the RustGIS plugin registry.",
                "ui.plugins",
                json!({"open": true, "tab": "browse"}),
                false,
            );
        });
    });
    group(ui, "Extensions", |ui| {
        big(
            ui,
            app,
            "extension",
            "Extensions",
            "Turn on or off the optional parts of RustGIS, such as Imagery.",
            "ui.extensions",
            Value::Null,
            app.extensions.open,
            false,
        );
    });
    // The groups of the extensions that are on and have no tab of their own.
    for e in rustgis_engine::extensions::ALL.iter().filter(|e| e.tab.is_none()) {
        extension_groups(app, ui, e.id);
    }
    // A group per enabled plugin with commands, in the interface language when it has one
    // (plugins with a tab of their own are on that tab instead).
    let lang = app.lang().code();
    // Its tools too: each opens in the Tools pane.
    for p in plugins_on_shared_tab() {
        let m = &p.manifest;
        group_as(ui, &plugin_tab_id(&m.id), m.translate(lang, &m.name), |ui| {
            // Its panel first, when it has one.
            if let Some(d) = &m.panel {
                let (icon, label, help) = panel_button(m, d, lang);
                let open = panel_open(app, &m.id);
                big(ui, app, icon, &label, &help, "ui.pane.plugin", json!({"id": m.id}), open, false);
            }
            for c in &m.commands {
                let icon = if crate::icons::ALL.contains(&c.icon.as_str()) { c.icon.as_str() } else { "plugin" };
                let id = rustgis_engine::plugins::command_id(&m.id, &c.id);
                let (help, kept) = login_help(ui.ctx(), c.login, m.translate(lang, &c.help));
                let resp = big(ui, app, icon, m.translate(lang, &c.label), &help, &id, Value::Null, false, false);
                if let Some(kept) = kept {
                    let t = Tokens::get(ui.ctx());
                    let behind = crate::widgets::bg_fill(&resp, false, &t).unwrap_or(t.ribbon);
                    login_key(ui, crate::widgets::big_icon_rect(resp.rect), kept, behind);
                }
            }
            for t in &m.tools {
                let id = rustgis_engine::plugins::command_id(&m.id, &t.id);
                let label = m.translate(lang, &t.name).replacen(' ', "\n", 1);
                big(ui, app, "toolbox", &label, m.translate(lang, &t.summary), "ui.gp.open", json!({"tool": id}), false, false);
            }
        });
    }
}

/// The button that opens a plugin's panel: its icon, label (the panel's title, on two lines when
/// long) and help, in language `lang`.
fn panel_button(
    m: &rustgis_engine::plugins::Manifest,
    d: &rustgis_engine::plugins::PanelDecl,
    lang: &str,
) -> (&'static str, String, String) {
    let icon = crate::icons::ALL.iter().copied().find(|i| *i == d.icon).unwrap_or("plugin");
    let title = m.translate(lang, &d.title);
    let label = if title.chars().count() > 12 { title.replacen(' ', "\n", 1) } else { title.to_string() };
    let help = if d.help.is_empty() { tl!("Open the plugin's panel.").to_string() } else { m.translate(lang, &d.help).to_string() };
    (icon, label, help)
}

/// Whether plugin `id`'s panel is in view.
fn panel_open(app: &RustGisApp, id: &str) -> bool {
    app.ui.right == Some(crate::RightPane::Plugin) && app.ui.plugin_panel.plugin.as_deref() == Some(id)
}

/// A plugin entry, shared by ribbon buttons and menu rows (`layout == None`).
fn plugin_entry(
    app: &mut RustGisApp,
    ui: &mut Ui,
    m: &rustgis_engine::plugins::Manifest,
    lang: &str,
    entry: &str,
    layout: Option<rustgis_engine::plugins::Layout>,
) {
    use rustgis_engine::plugins::{Entry, Layout, command_id};
    let open = panel_open(app, &m.id);
    // For the sign-in state: `show` borrows `ui` until its last use.
    let ctx = ui.ctx().clone();
    // Draws the entry; returns the rectangle of its icon and the colour behind it. A menu row shows
    // `help` only with `tip` (a command's sign-in line), as other menu rows show none.
    let mut show = |icon: &str, label: &str, help: &str, id: &str, params: Value, tip: bool| -> (Rect, egui::Color32) {
        let label = if layout != Some(Layout::Large) && label.contains('\n') {
            std::borrow::Cow::Owned(label.replace('\n', " "))
        } else {
            std::borrow::Cow::Borrowed(label)
        };
        let checked = open && id == "ui.pane.plugin";
        let t = Tokens::get(ui.ctx());
        match layout {
            Some(Layout::Large) => {
                let resp = big(ui, app, icon, &label, help, id, params, checked, false);
                (crate::widgets::big_icon_rect(resp.rect), crate::widgets::bg_fill(&resp, checked, &t).unwrap_or(t.ribbon))
            }
            Some(Layout::Small) => {
                let resp = small(ui, app, icon, &label, help, id, params, checked);
                (crate::widgets::small_icon_rect(resp.rect), crate::widgets::bg_fill(&resp, checked, &t).unwrap_or(t.ribbon))
            }
            None => {
                let resp = crate::widgets::menu_item_response(ui, app, icon, &label, id, params);
                let resp = if tip { resp.on_hover_text(help) } else { resp };
                let behind = crate::widgets::row_fill(resp.enabled(), &resp, &t).unwrap_or(ui.visuals().window_fill());
                (crate::widgets::menu_icon_rect(ui, &resp), behind)
            }
        }
    };
    match m.entry(entry) {
        Some(Entry::Command(c)) => {
            let icon = if crate::icons::ALL.contains(&c.icon.as_str()) { c.icon.as_str() } else { "plugin" };
            let (help, kept) = login_help(&ctx, c.login, m.translate(lang, &c.help));
            let (ic, behind) = show(icon, m.translate(lang, &c.label), &help, &command_id(&m.id, &c.id), Value::Null, kept.is_some());
            if let Some(kept) = kept {
                login_key(ui, ic, kept, behind);
            }
        }
        Some(Entry::Tool(t)) => {
            let name = m.translate(lang, &t.name);
            let label = if layout == Some(Layout::Large) {
                std::borrow::Cow::Owned(name.replacen(' ', "\n", 1))
            } else {
                std::borrow::Cow::Borrowed(name)
            };
            show("toolbox", &label, m.translate(lang, &t.summary), "ui.gp.open", json!({"tool": command_id(&m.id, &t.id)}), false);
        }
        Some(Entry::Panel(d)) => {
            let (icon, label, help) = panel_button(m, d, lang);
            show(icon, &label, &help, "ui.pane.plugin", json!({"id": m.id}), false);
        }
        None => {}
    }
}

/// A plugin command's `help` with, when it needs the sign-in `login`, a line saying which and
/// whether it is kept; and whether it is, for its key.
fn login_help<'a>(
    ctx: &egui::Context,
    login: Option<rustgis_engine::plugins::Login>,
    help: &'a str,
) -> (std::borrow::Cow<'a, str>, Option<bool>) {
    let Some(login) = login else { return (std::borrow::Cow::Borrowed(help), None) };
    let kept = login_kept(ctx, login);
    let gap = if help.is_empty() { "" } else { "\n\n" };
    (std::borrow::Cow::Owned(format!("{help}{gap}{}", login_text(login, kept))), Some(kept))
}

/// Whether the sign-in `login` is kept: an Earthdata token that hasn't expired (one remembered on
/// this computer is read at launch); a Copernicus Data Space sign-in, or one remembered that a request can still use; an ArcGIS
/// session that renews itself or hasn't expired. Read from what the app keeps in memory, never
/// from the system's credential store, and once a frame however many buttons ask.
fn login_kept(ctx: &egui::Context, login: rustgis_engine::plugins::Login) -> bool {
    use rustgis_engine::plugins::Login;
    use rustgis_engine::render::rustgis_tiles::{arcgis_auth, copernicus, earthdata};
    let id = egui::Id::unique("plugin_login_kept");
    let pass = ctx.cumulative_pass_nr();
    let slot = match login {
        Login::Earthdata => 0,
        Login::Copernicus => 1,
        Login::Arcgis => 2,
    };
    let mut known = ctx.data(|d| d.get_temp::<(u64, [Option<bool>; 3])>(id)).filter(|(p, _)| *p == pass).map_or([None; 3], |(_, k)| k);
    if let Some(kept) = known[slot] {
        return kept;
    }
    let kept = match login {
        // A remembered token is read into the session at launch; remembered with none in the
        // session means one that expired or was damaged and couldn't be deleted.
        Login::Earthdata => earthdata::has_token() && !earthdata::token_expired(),
        Login::Copernicus => copernicus::signed_in().is_some() || copernicus::is_usable_remembered_now() == Some(true),
        Login::Arcgis => arcgis_auth::kept(),
    };
    known[slot] = Some(kept);
    ctx.data_mut(|d| d.insert_temp(id, (pass, known)));
    kept
}

/// The tooltip line of a command that needs the sign-in `login`, `kept` or not.
fn login_text(login: rustgis_engine::plugins::Login, kept: bool) -> String {
    use rustgis_engine::plugins::Login;
    let (what, place) = match login {
        Login::Earthdata => (tl_raw!("the Earthdata Login token"), tl_raw!("Home › Add › Web Data › NASA Earthaccess")),
        Login::Copernicus => (tl_raw!("a Copernicus Data Space sign-in"), tl_raw!("Home › Add › Web Data › Copernicus Data Space")),
        Login::Arcgis => (tl_raw!("an ArcGIS sign-in"), tl_raw!("Home › Add › Add Data › From Service")),
    };
    if kept {
        crate::i18n::fmt("Needs {what}: kept.", &[("what", what)])
    } else {
        crate::i18n::fmt("Needs {what}, which isn't given: {place}.", &[("what", what), ("place", place)])
    }
}

/// The key over the lower-right corner of a command's icon `ic`: green when its sign-in is kept,
/// red and struck through when it is missing, on a disc of `behind`, the colour behind the button.
fn login_key(ui: &Ui, ic: Rect, kept: bool, behind: egui::Color32) {
    let fill = if kept { egui::Color32::from_rgb(0x1E, 0x9E, 0x4A) } else { egui::Color32::from_rgb(0xD6, 0x33, 0x33) };
    let side = (ic.width() * 0.5).max(10.0);
    let r = Rect::from_min_size(ic.max - vec2(side * 0.8, side * 0.8), vec2(side, side));
    icons::key_badge(ui.painter(), r, fill, egui::Color32::from_gray(40), behind, !kept);
}

/// Popup entries always use menu rows; nested menus cascade rather than opening another ribbon.
fn plugin_menu_items(
    app: &mut RustGisApp,
    ui: &mut Ui,
    m: &rustgis_engine::plugins::Manifest,
    lang: &str,
    items: &[rustgis_engine::plugins::ItemDecl],
) {
    use rustgis_engine::plugins::ItemDecl;
    for (index, item) in items.iter().enumerate() {
        ui.push_id(index, |ui| match item {
            ItemDecl::Entry(e) => plugin_entry(app, ui, m, lang, e, None),
            ItemDecl::Menu(menu) => {
                let icon = if crate::icons::ALL.contains(&menu.icon.as_str()) { menu.icon.as_str() } else { "plugin" };
                let label = m.translate(lang, &menu.menu);
                let label = if label.contains('\n') {
                    std::borrow::Cow::Owned(label.replace('\n', " "))
                } else {
                    std::borrow::Cow::Borrowed(label)
                };
                submenu_row(ui, icon, &label, |ui| plugin_menu_items(app, ui, m, lang, &menu.items));
            }
        });
    }
}

fn plugin_item_layout(
    item: &rustgis_engine::plugins::ItemDecl,
    inherited: rustgis_engine::plugins::Layout,
) -> rustgis_engine::plugins::Layout {
    match item {
        rustgis_engine::plugins::ItemDecl::Entry(_) => inherited,
        rustgis_engine::plugins::ItemDecl::Menu(menu) => menu.layout.unwrap_or(inherited),
    }
}

fn plugin_ribbon_item(
    app: &mut RustGisApp,
    ui: &mut Ui,
    m: &rustgis_engine::plugins::Manifest,
    lang: &str,
    item: &rustgis_engine::plugins::ItemDecl,
    layout: rustgis_engine::plugins::Layout,
) {
    use rustgis_engine::plugins::{ItemDecl, Layout};
    match item {
        ItemDecl::Entry(e) => plugin_entry(app, ui, m, lang, e, Some(layout)),
        ItemDecl::Menu(menu) => {
            let icon = if crate::icons::ALL.contains(&menu.icon.as_str()) { menu.icon.as_str() } else { "plugin" };
            let label = m.translate(lang, &menu.menu);
            let help = m.translate(lang, &menu.help);
            let contents = |ui: &mut Ui, app: &mut RustGisApp| plugin_menu_items(app, ui, m, lang, &menu.items);
            match layout {
                Layout::Large => big_menu(ui, app, icon, label, help, contents),
                Layout::Small => {
                    let label = if label.contains('\n') {
                        std::borrow::Cow::Owned(label.replace('\n', " "))
                    } else {
                        std::borrow::Cow::Borrowed(label)
                    };
                    small_menu(ui, app, icon, &label, help, contents);
                }
            }
        }
    }
}

/// A plugin's own tab: large controls and runs of three small controls per column.
fn plugin_tab(app: &mut RustGisApp, ui: &mut Ui, plugin: &str) {
    use rustgis_engine::plugins::Layout;
    let Some(p) = rustgis_engine::plugins::get(plugin).filter(|p| p.enabled) else { return };
    let Some(tab) = p.manifest.tab.as_ref() else { return };
    let m = &p.manifest;
    let lang = app.lang().code();
    for (group_index, g) in tab.groups.iter().enumerate() {
        ui.push_id(group_index, |ui| {
            group_as(ui, &g.label, m.translate(lang, &g.label), |ui| {
                let mut remaining = g.items.as_slice();
                let mut offset = 0;
                while let Some(item) = remaining.first() {
                    let layout = plugin_item_layout(item, g.layout);
                    let count = if layout == Layout::Small {
                        remaining.iter().take(3).take_while(|item| plugin_item_layout(item, g.layout) == Layout::Small).count()
                    } else {
                        1
                    };
                    let (column, rest) = remaining.split_at(count);
                    let mut draw = |ui: &mut Ui| {
                        for (index, item) in column.iter().enumerate() {
                            ui.push_id(offset + index, |ui| plugin_ribbon_item(app, ui, m, lang, item, layout));
                        }
                    };
                    if layout == Layout::Small {
                        col(ui, draw);
                    } else {
                        draw(ui);
                    }
                    offset += count;
                    remaining = rest;
                }
            });
        });
    }
}

/// The ribbon's hidden tabs, and its hidden groups as (tab, group).
pub(crate) type HiddenOnRibbon = (Vec<String>, Vec<(String, String)>);

/// The ribbon's tabs as a tree of checkboxes, those `hidden` cleared: each tab's own, and an arrow
/// that opens those of its groups (`groups_of` it), for vector and raster layers alike. Returns what
/// was clicked: a tab, or a group of it.
pub(crate) fn ribbon_tree(
    ui: &mut Ui,
    tabs: &[(String, String)],
    groups_of: impl Fn(&str) -> Vec<(String, String)>,
    hidden: &HiddenOnRibbon,
) -> Option<(String, Option<String>)> {
    let mut clicked = None;
    for (tab, caption) in tabs {
        if let Some(group) = ribbon_tab_row(ui, tab, caption, &groups_of(tab), hidden) {
            clicked = Some((tab.clone(), group));
        }
    }
    clicked
}

/// A tab of [`ribbon_tree`]: `Some(None)` when its own checkbox was clicked, or the group whose was.
fn ribbon_tab_row(ui: &mut Ui, tab: &str, caption: &str, groups: &[(String, String)], hidden: &HiddenOnRibbon) -> Option<Option<String>> {
    let mut clicked = None;
    let mut shown = !hidden.0.iter().any(|h| h == tab);
    use egui::collapsing_header::{CollapsingState, paint_default_icon};
    let mut state = CollapsingState::load_with_default_open(ui.ctx(), ui.make_persistent_id(("ribbon_tab_row", tab)), false);
    let row = ui.horizontal(|ui| {
        let arrow = ui.add_enabled_ui(!groups.is_empty(), |ui| state.show_toggle_button(ui, paint_default_icon)).inner;
        let name = crate::i18n::fmt("Groups of {tab}", &[("tab", caption)]);
        arrow.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, !groups.is_empty(), &name));
        if ui.checkbox(&mut shown, caption).clicked() {
            clicked = Some(None);
        }
    });
    // A closed row leaves no empty space under it. The click that closed it is kept here: egui
    // stores it as the body is drawn.
    if state.openness(ui.ctx()) <= 0.0 {
        state.store(ui.ctx());
        return clicked;
    }
    ui.scope(|ui| {
        // Under the tab's name, past its checkbox. Only here: the arrow's own width is the indent too.
        ui.spacing_mut().indent = 40.0;
        state.show_body_indented(&row.response, ui, |ui| {
            for (group, caption) in groups {
                let mut on = !hidden.1.iter().any(|(t, g)| t == tab && g == group);
                if ui.checkbox(&mut on, caption.as_str()).clicked() {
                    clicked = Some(Some(group.clone()));
                }
            }
        });
    });
    clicked
}

/// The Settings tab: theme, scale, customization, language, start-up, datum grids, map tiles,
/// performance and autosave.
fn settings_tab(app: &mut RustGisApp, ui: &mut Ui) {
    group(ui, "Theme", |ui| {
        theme_menu(app, ui);
        scale_menu(app, ui);
    });
    group(ui, "Customize", |ui| {
        let hidden = (app.ui.hidden_tabs.clone(), app.ui.hidden_groups.clone());
        // RustGIS's tabs, extensions' and plugins' tabs.
        let mut all = all_tabs(app);
        all.retain(|(id, _)| !FIXED_TABS.contains(&id.as_str()));
        big_form_menu(ui, app, "settings", "Ribbon", "Choose which tabs and groups the ribbon shows.", move |ui, app| {
            if let Some((tab, group)) = ribbon_tree(ui, &all, |tab| groups::of_tab(app, tab), &hidden) {
                let _ = app.run("ui.customizeRibbon", json!({"tab": tab, "group": group}));
            }
        });
        big(
            ui,
            app,
            "keyboard",
            "Keyboard\nShortcuts",
            "Customize keyboard shortcuts.",
            "ui.customizeShortcuts",
            Value::Null,
            false,
            false,
        );
        let qa = app.ui.quick_access.clone();
        big_form_menu(ui, app, "quick_access", "Quick\nAccess", "Choose extra buttons for the Quick Access Toolbar.", move |ui, app| {
            for (id, label) in QUICK {
                let mut on = qa.iter().any(|c| c == id);
                if ui.checkbox(&mut on, tl!(*label)).clicked() {
                    let _ = app.run("ui.quickAccess", json!({"command": id}));
                }
            }
        });
    });
    group(ui, "Setup", |ui| {
        let tip = "Use a setup file (.rgissetup), such as a class's, until RustGIS closes. Your own settings aren't changed.";
        big(ui, app, "open", "Open\nSetup…", tip, "ui.setup.open", Value::Null, false, false);
        let tip = "Save how RustGIS looks and starts to a setup file, to share it. You can choose its tabs and groups there.";
        big(ui, app, "save", "Save\nSetup…", tip, "ui.setup.save", Value::Null, false, false);
        let tip = "Use a setup that comes with RustGIS, with only the tabs one kind of work needs.";
        big_form_menu(ui, app, "pane", "Built-in\nSetups", tip, |ui, app| crate::setup::built_in_menu(app, ui));
        let tip = "Choose the settings of yours that no setup changes, such as larger text or your language.";
        big_form_menu(ui, app, "lock", "Always\nMine", tip, |ui, app| crate::setup::mine_menu(app, ui));
        // The menu of the setup's name on the tab row, which stays where the name doesn't fit.
        if app.setup.name().is_some() {
            let tip = "Keep the setup in use as your own settings, show everything, or leave it.";
            big_form_menu(ui, app, "settings", "Setup\nin Use", tip, |ui, app| crate::setup::menu(app, ui));
        }
    });
    group(ui, "Language", |ui| {
        language_menu(app, ui);
        worldview_menu(app, ui);
    });
    let startup_caption = if app.embedded { "This Session Only" } else { "Start-up" };
    group_as(ui, "Start-up", startup_caption, |ui| {
        if !app.embedded {
            start_project_menu(app, ui);
            start_projection_menu(app, ui);
            start_extent_menu(app, ui);
        }
        start_basemap_menu(app, ui);
    });
    group(ui, "Zoom", |ui| {
        point_scale_menu(app, ui);
        scale_list_menu(app, ui);
    });
    group(ui, "Datum Grids", |ui| {
        col(ui, |ui| {
            let mut on = app.ui.download_grids;
            // The browser keeps what it downloads for the session; a computer, in a folder.
            let tip = if cfg!(target_arch = "wasm32") {
                tl!(
                    "When a coordinate system's most accurate datum transformation needs a grid RustGIS doesn't have, download it from PROJ's grid server (cdn.proj.org). Grids already downloaded stay in use for this session when this is off."
                )
            } else {
                tl!(
                    "When a coordinate system's most accurate datum transformation needs a grid RustGIS doesn't have, download it from PROJ's grid server (cdn.proj.org). Grids already downloaded stay in use when this is off: to stop using them, delete the datum-grids folder in RustGIS's app data and start RustGIS again (grids installed for PROJ are still used)."
                )
            };
            // On one line: the column is as narrow as its widest row, so a wrapped label is a letter a line.
            let resp = ui
                .scope(|ui| {
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                    ui.checkbox(&mut on, tl!("Download Datum Grids"))
                })
                .inner
                .on_hover_text(tip);
            if resp.clicked() {
                let _ = app.run("ui.datumGrids", json!({"on": on}));
            }
            let (done, total, bytes, active) = rustgis_engine::grids::progress();
            if active {
                ui.small(crate::i18n::fmt(
                    "{done} of {total} · {size}",
                    &[("done", &done.to_string()), ("total", &total.to_string()), ("size", &rustgis_engine::grids::size_text(bytes))],
                ));
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
            }
        });
    });
    group(ui, "Map Tiles", |ui| {
        let mut on = app.ui.sharp_tiles;
        let tip = tl!(
            "On a high-resolution (HiDPI) display, fetch raster tiles and WMS pictures for the display's own pixels, up to twice the detail: text and lines in them come out sharp and smaller. Off, they are fetched for its logical pixels and stretched: softer, with larger text."
        );
        if ui.checkbox(&mut on, tl!("Sharp Tiles on HiDPI Displays")).on_hover_text(tip).clicked() {
            let _ = app.run("ui.sharpTiles", json!({"on": on}));
        }
    });
    group(ui, "Performance", |ui| {
        if !cfg!(target_arch = "wasm32") {
            threads_menu(app, ui);
        }
        read_budget_menu(app, ui);
    });
    // The interval setting is for desktop recovery. Phones checkpoint completed edits.
    if app.services.recovery.is_some() && !app.autosave.phone {
        group(ui, "Autosave", |ui| autosave_menu(app, ui));
    }
}

/// A thread setting's name: "Automatic (8)", with the threads it gives, or the number.
fn threads_label(setting: Option<usize>) -> String {
    use rustgis_engine::data::threads;
    match setting {
        None => crate::i18n::fmt("Automatic ({n})", &[("n", &threads::default_max().to_string())]),
        Some(n) => n.min(threads::cores()).to_string(),
    }
}

/// Settings › Threads: the most threads one piece of work uses (#1562), the computer's cores up
/// to 16 by default.
fn threads_menu(app: &mut RustGisApp, ui: &mut Ui) {
    use rustgis_engine::data::threads;
    let setting = threads::setting();
    let label = format!("{}\n{}", tl!("Threads"), threads_label(setting));
    let tip = "The most threads a tool, a raster read or a map drawing uses: fewer keep cores free for other work.";
    big_menu(ui, app, "settings", &label, tip, move |ui, app| {
        if choice_row(ui, setting.is_none(), threads_label(None)).clicked() {
            let _ = app.run("ui.threads", json!({"threads": null}));
            ui.close();
        }
        let mut choices = crate::threadsui::choices(threads::cores());
        // A setting made elsewhere (`gp.threads`, a script) is listed too, so it shows as chosen.
        if let Some(s) = setting.map(|s| s.min(threads::cores()))
            && !choices.contains(&s)
        {
            choices.push(s);
            choices.sort_unstable();
        }
        for n in choices {
            let on = setting.is_some_and(|s| s.min(threads::cores()) == n);
            if choice_row(ui, on, n.to_string()).clicked() {
                let _ = app.run("ui.threads", json!({"threads": n}));
                ui.close();
            }
        }
    });
}

/// The scale the map goes to when it goes to one point (#2894).
fn point_scale_menu(app: &mut RustGisApp, ui: &mut Ui) {
    let setting = app.session.point_scale();
    let label = format!("{}\n{}", tl!("Point Scale"), setting.map_or_else(|| tl!("Automatic").to_string(), |s| scale_label(Some(s))));
    let tip = "The scale the map zooms to when it goes to one point: a search result (a feature or a layer that is one point, or a typed coordinate), Zoom To Selection or Zoom To Layer on a single point, Zoom To in a feature's pop-up, or a place with no extent. Automatic shows the point's neighbourhood. Kept for the next start; not saved with a project.";
    big_form_menu(ui, app, "settings", &label, tip, move |ui, app| {
        let draft = ui.scope_id().with("point scale");
        // Sets the scale (`null`: Automatic); an answer that is an error is said, and the menu stays.
        let set = |ui: &mut Ui, app: &mut RustGisApp, scale: Value| match app.run("ui.pointScale", json!({"scale": scale})) {
            Ok(_) => {
                ui.data_mut(|data| data.remove::<String>(draft));
                ui.close();
                true
            }
            Err(e) => {
                app.session.notify(e, true);
                false
            }
        };
        if choice_row(ui, setting.is_none(), tl!("Automatic")).clicked() && set(ui, app, Value::Null) {
            return;
        }
        for s in [500.0, 1_000.0, 2_500.0, 5_000.0, 10_000.0] {
            if choice_row(ui, setting == Some(s), scale_label(Some(s))).clicked() && set(ui, app, json!(s)) {
                return;
            }
        }
        let mut text = ui.data(|data| data.get_temp::<String>(draft)).unwrap_or_default();
        let mut enter = false;
        ui.horizontal(|ui| {
            let label = ui.label(tl!("Custom scale"));
            let edit = ui.add(egui::TextEdit::singleline(&mut text).hint_text("1:1,000").desired_width(90.0)).labelled_by(label.id);
            enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        });
        if ui.button(tl!("Apply")).clicked() || enter {
            match crate::chrome::parse_scale(&text) {
                Some(s) => {
                    if set(ui, app, json!(s)) {
                        return;
                    }
                }
                None => app.session.notify(crate::i18n::fmt("'{text}' isn't a scale: type one such as 1:12,345", &[("text", &text)]), true),
            }
        }
        ui.data_mut(|data| data.insert_temp(draft, text));
    });
}

/// The scales the status bar's scale drop-down offers (#2894).
fn scale_list_menu(app: &mut RustGisApp, ui: &mut Ui) {
    let custom = app.ui.scale_list.as_ref().map(Vec::len);
    let state = match custom {
        None => tl!("Default").to_string(),
        Some(1) => tl!("1 scale").to_string(),
        Some(n) => crate::i18n::fmt("{n} scales", &[("n", &n.to_string())]),
    };
    let label = format!("{}\n{}", tl!("Scale List"), state);
    let tip = "The scales the status bar's scale drop-down offers, such as 1:500, 1:1,000 and 1:2,500 for detailed work. Kept for the next start; not saved with a project.";
    big_form_menu(ui, app, "settings", &label, tip, move |ui, app| {
        let draft = ui.scope_id().with("scale list");
        let mut text =
            ui.data(|data| data.get_temp::<String>(draft)).unwrap_or_else(|| crate::scalelistui::typed(crate::scalelistui::scales(app)));
        // Sets the list (`null`: the default); an answer that is an error is said, and the menu stays.
        let set = |ui: &mut Ui, app: &mut RustGisApp, scales: Value| match app.run("ui.scaleList", json!({"scales": scales})) {
            Ok(_) => {
                ui.data_mut(|data| data.remove::<String>(draft));
                ui.close();
                true
            }
            Err(e) => {
                app.session.notify(e, true);
                false
            }
        };
        let label = ui.label(tl!("One scale a line, such as 1:1,000"));
        egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
            ui.add(egui::TextEdit::multiline(&mut text).desired_width(160.0).desired_rows(6)).labelled_by(label.id);
        });
        let mut done = false;
        ui.horizontal(|ui| {
            if ui.button(tl!("Apply")).clicked() {
                match crate::scalelistui::parse_typed(&text) {
                    Ok(scales) => done = set(ui, app, json!(scales)),
                    Err(piece) => {
                        app.session
                            .notify(crate::i18n::fmt("'{text}' isn't a scale: type one such as 1:12,345", &[("text", &piece)]), true);
                    }
                }
            }
            if !done && ui.add_enabled(custom.is_some(), egui::Button::new(tl!("Use Default"))).clicked() {
                done = set(ui, app, Value::Null);
            }
        });
        if !done {
            ui.data_mut(|data| data.insert_temp(draft, text));
        }
    });
}

/// The cap for future complete chunked feature reads.
fn read_budget_menu(app: &mut RustGisApp, ui: &mut Ui) {
    use rustgis_engine::data::source::{MAX_READ_BYTES, read_budget};
    let setting = read_budget::setting();
    let label = format!(
        "{}\n{}",
        tl!("Whole-Read Memory"),
        setting.map_or_else(|| tl!("Automatic").to_string(), |n| crate::i18n::fmt("{n} MiB", &[("n", &n.to_string())]),)
    );
    let tip = "Memory cap for reading all features from a source that can be read in chunks, given up to three-quarters of the memory less what RustGIS holds.";
    big_form_menu(ui, app, "settings", &label, tip, move |ui, app| {
        let draft = ui.scope_id().with("whole-read cap");
        if choice_row(ui, setting.is_none(), tl!("Automatic")).clicked() {
            ui.data_mut(|data| data.remove::<u32>(draft));
            let _ = app.run("ui.readBudget", json!({"mib": null}));
            ui.close();
            return;
        }
        let mut cap = ui.data(|data| data.get_temp::<u32>(draft)).or(setting).unwrap_or((MAX_READ_BYTES >> 20) as u32);
        ui.horizontal(|ui| {
            let label = ui.label(tl!("Custom cap (MiB)"));
            ui.add(egui::DragValue::new(&mut cap).range(1..=read_budget::MOST_MIB).update_while_editing(false)).labelled_by(label.id);
        });
        if ui.button(tl!("Apply")).clicked() {
            ui.data_mut(|data| data.remove::<u32>(draft));
            let _ = app.run("ui.readBudget", json!({"mib": cap}));
            ui.close();
        } else {
            ui.data_mut(|data| data.insert_temp(draft, cap));
        }
    });
}

/// An interval's name: "Off" or "Every 5 min".
fn autosave_interval(minutes: u32) -> String {
    if minutes == 0 { tl!("Off").to_string() } else { crate::i18n::fmt("Every {n} min", &[("n", &minutes.to_string())]) }
}

/// Settings › Autosave: how often a recovery copy of unsaved work is kept (#873).
fn autosave_menu(app: &mut RustGisApp, ui: &mut Ui) {
    let minutes = app.autosave.minutes;
    let label = format!("{}\n{}", tl!("Autosave"), autosave_interval(minutes));
    let tip = "How often RustGIS keeps a copy of unsaved work, to offer it back after a crash.";
    big_menu(ui, app, "save", &label, tip, move |ui, app| {
        for m in crate::autosave::CHOICES {
            if choice_row(ui, minutes == m, autosave_interval(m)).clicked() {
                let _ = app.run("ui.autosave", json!({"minutes": m}));
                ui.close();
            }
        }
    });
}

/// Shows the actual drawn theme, including built-in fallback, and file-loading diagnostics.
fn theme_menu(app: &mut RustGisApp, ui: &mut Ui) {
    // The browser reports prefers-color-scheme; winit reports nothing on Linux.
    let system = ui.ctx().system_theme().is_some();
    let (follows, current) = app.theme_shown(system);
    let label = format!("{}\n{current}", tl!("Theme"));
    let themes: Vec<String> = app.themes.iter().map(|t| t.name.clone()).collect();
    // The drawn theme is marked: a saved name whose file stopped loading is not drawn.
    let drawn = app.drawn().map(|t| t.name.clone());
    let fallback = drawn.is_none().then(|| app.current_theme().name);
    let errors = app.theme_errors.clone();
    let notes = app.theme_notes.clone();
    // The browser has no settings folder to read theme files from or write one to.
    let folder = crate::theme::Theme::user_dir().is_some();
    big_menu(
        ui,
        app,
        "dark",
        &label,
        "The interface colours, spacing and text sizes: a built-in theme or a file from the themes folder.",
        move |ui, app| {
            let mut follow = ui.add_enabled(system, |ui: &mut Ui| choice_row(ui, follows, tl!("Follow the System")));
            if !system {
                follow = follow.on_disabled_hover_text(tl!("This platform does not report the system theme"));
            }
            if follow.clicked() {
                run_notified(app, "ui.themeFile", Value::Null);
                ui.close();
            }
            if let Some(name) = &fallback {
                let label = crate::i18n::fmt("{name} (built-in fallback)", &[("name", &crate::theme::label(name))]);
                ui.add_enabled(false, |ui: &mut Ui| choice_row(ui, !follows, label));
            }
            for name in &themes {
                let picked = !follows && drawn.as_deref() == Some(name.as_str());
                if choice_row(ui, picked, crate::theme::label(name)).clicked() {
                    run_notified(app, "ui.themeFile", json!({ "name": name }));
                    ui.close();
                }
            }
            if folder {
                ui.separator();
                if ui.add(egui::Button::selectable(false, tl!("Load a Theme from File…"))).clicked() {
                    run_notified(app, "ui.themeLoad", Value::Null);
                    ui.close();
                }
                if ui.add(egui::Button::selectable(false, tl!("Reload Themes"))).clicked() {
                    run_notified(app, "ui.themeReload", Value::Null);
                    ui.close();
                }
            }
            if !errors.is_empty() || !notes.is_empty() {
                ui.separator();
                let tokens = Tokens::get(ui.ctx());
                for error in &errors {
                    ui.label(egui::RichText::new(error).color(tokens.red).small());
                }
                for note in &notes {
                    ui.label(egui::RichText::new(note).color(tokens.text_dim).small());
                }
            }
        },
    );
}

/// Runs a UI command; `run` reports a failure itself.
fn run_notified(app: &mut RustGisApp, id: &str, params: Value) {
    let _ = app.run(id, params);
}

/// Interface scale, as egui's zoom factor.
fn scale_menu(app: &mut RustGisApp, ui: &mut Ui) {
    let current = format!("{}%", (app.ui.interface_scale * 100.0).round() as i32);
    let label = format!("{}\n{current}", tl!("Interface Scale"));
    big_menu(ui, app, "zoom_full", &label, "The size of the menu, the panes and the text drawn in them.", move |ui, app| {
        for percent in [80, 90, 100, 110, 125, 150, 175, 200] {
            let factor = percent as f32 / 100.0;
            let picked = (app.ui.interface_scale - factor).abs() < 0.001;
            if choice_row(ui, picked, format!("{percent}%")).clicked() {
                run_notified(app, "ui.scale", json!({ "factor": factor }));
                ui.close();
            }
        }
    });
}

/// Settings › Start-up › Start With: the World Atlas sample, an empty project, or (in the
/// desktop app) a project picked once or the last one opened or saved (#377).
fn start_project_menu(app: &mut RustGisApp, ui: &mut Ui) {
    use crate::StartWith;
    let with = app.ui.start_with.clone();
    // The button's second line is the file's name, kept short so the ribbon keeps its width.
    let short_name = |p: &str| {
        let name = std::path::Path::new(p).file_name().map_or_else(|| p.to_string(), |n| n.to_string_lossy().into_owned());
        if name.chars().count() > 24 { format!("{}…", name.chars().take(23).collect::<String>()) } else { name }
    };
    let current = match &with {
        StartWith::Sample => tl!("World Atlas").to_string(),
        StartWith::Blank => tl!("Blank Map").to_string(),
        StartWith::Last => tl!("Last Project").to_string(),
        StartWith::File(p) => short_name(p),
    };
    let label = format!("{}\n{current}", tl!("Start With"));
    let files = app.opens_files();
    let tip = if files {
        "What RustGIS opens with: the World Atlas sample, a blank map, a project you choose, or the last project opened or saved."
    } else {
        "What RustGIS opens with: the World Atlas sample or a blank map."
    };
    big_menu(ui, app, "map", &label, tip, move |ui, app| {
        let note = if app.web_preview {
            "Preview settings last until this page closes."
        } else {
            "The saved choice is the default for the next launch."
        };
        ui.label(tl!(note));
        ui.separator();
        for (w, name) in [(StartWith::Sample, tl!("World Atlas")), (StartWith::Blank, tl!("Blank Map"))] {
            if choice_row(ui, with == w, name).clicked() {
                let _ = app.run("ui.startup", json!({"project": w.json()}));
                ui.close();
            }
        }
        if !files {
            return;
        }
        // Last Project: offered once there is one (or while it's the choice).
        let last = app.ui.last_project.clone();
        let item = ui
            .add_enabled(last.is_some() || with == StartWith::Last, |ui: &mut Ui| {
                choice_row(ui, with == StartWith::Last, tl!("Last Project"))
            })
            .on_hover_text(last.clone().unwrap_or_else(|| tl!("No project opened or saved yet").to_string()))
            .on_disabled_hover_text(tl!("No project opened or saved yet"));
        if item.clicked() {
            let _ = app.run("ui.startup", json!({"project": "last"}));
            ui.close();
        }
        let chosen = match &with {
            StartWith::File(p) => p.clone(),
            _ => String::new(),
        };
        let item = choice_row(ui, matches!(with, StartWith::File(_)), tl!("Choose Project…"));
        let item = if chosen.is_empty() { item } else { item.on_hover_text(chosen) };
        if item.clicked() {
            ui.close();
            if let Some(open) = &app.services.open_async {
                open("startupProject");
            } else if let Some(path) = crate::dialogs::pick_open(&["rgis", "rgisx"], tl!("RustGIS project"))
                && let Err(e) = app.run("ui.startup", json!({"project": {"path": path}}))
            {
                app.session.notify(e, true);
            }
        }
    });
}

/// Settings › Start-up › Basemap: what new maps are drawn on, and the blank one's paper colour.
fn start_basemap_menu(app: &mut RustGisApp, ui: &mut Ui) {
    let chosen = app.ui.start_basemap;
    let current = chosen.map_or(tl!("Follow Theme"), |(b, _)| tl!(b.label()));
    let label = format!("{}\n{current}", tl!("Basemap"));
    let tip = "The basemap of new maps, and of the sample at start: the theme's, or one you choose. Open projects keep theirs.";
    big_form_menu(ui, app, "basemap", &label, tip, move |ui, app| {
        // The menu stays open, for the colour of Blank.
        if ui.radio(chosen.is_none(), tl!("Follow Theme")).clicked() {
            let _ = app.run("ui.startup", json!({"basemap": "theme"}));
        }
        for b in Basemap::ALL {
            if ui.radio(chosen.is_some_and(|(c, _)| c == b), tl!(b.label())).clicked() {
                let _ = app.run("ui.startup", json!({"basemap": b.code()}));
            }
        }
        if let Some((Basemap::Blank, paper)) = chosen {
            ui.separator();
            egui::CollapsingHeader::new(tl!("Paper color")).id_salt("start_paper").show(ui, |ui| start_paper(ui, app, paper));
        }
    });
}

/// The paper colour of new blank maps: saved when the pointer lets go, not at each step of a drag.
/// A drag the menu closed on (Escape) is dropped: its colour is of a frame before the last.
fn start_paper(ui: &mut Ui, app: &mut RustGisApp, saved: Option<rustgis_engine::map::Rgba>) {
    let id = ui.scope_id().with("dragged_paper");
    let frame = ui.ctx().cumulative_frame_nr();
    let kept = ui.data(|d| d.get_temp::<(u64, rustgis_engine::map::Rgba)>(id));
    let dragged = kept.filter(|(at, _)| frame.saturating_sub(*at) <= 1).map(|(_, c)| c);
    let current = dragged.or(saved).unwrap_or_else(|| crate::theme::rgba(Tokens::get(ui.ctx()).canvas));
    let picked = opaque_choice(ui, current).1.or(dragged);
    if let Some(c) = picked {
        if ui.input(|i| i.pointer.any_down()) {
            ui.data_mut(|d| d.insert_temp(id, (frame, c)));
        } else {
            ui.data_mut(|d| d.remove::<(u64, rustgis_engine::map::Rgba)>(id));
            let _ = app.run("ui.startup", json!({"color": c.hex()}));
        }
    }
    if ui.add_enabled(saved.is_some(), egui::Button::new(tl!("Use theme color"))).clicked() {
        let _ = app.run("ui.startup", json!({"color": null}));
    }
}

/// Settings › Start-up › Extent: the full extent or a saved view.
fn start_extent_menu(app: &mut RustGisApp, ui: &mut Ui) {
    let saved = app.ui.start_extent;
    let current = if saved.is_some() { tl!("Saved View") } else { tl!("Full Extent") };
    let label = format!("{}\n{current}", tl!("Extent"));
    big_menu(ui, app, "zoom_full", &label, "Where the map opens: the full extent or a view you saved.", move |ui, app| {
        if choice_row(ui, saved.is_none(), tl!("Full Extent")).clicked() {
            let _ = app.run("ui.startup", json!({"extent": null}));
            ui.close();
        }
        if ui.button(tl!("Use Current View")).clicked() {
            if let Err(e) = app.run("ui.startup", json!({"extent": "view"})) {
                app.session.notify(e, true);
            }
            ui.close();
        }
        if let Some(e) = saved {
            ui.separator();
            ui.label(format!("{:.4}, {:.4}, {:.4}, {:.4}", e[0], e[1], e[2], e[3]));
        }
    });
}

/// Whether projection code `current` is menu item `id`: the same code, or that preset with
/// parameters (`robinson +lon_0=150` is Robinson).
fn is_projection(current: &str, id: &str) -> bool {
    current == id || rustgis_engine::map::projection::parse_preset(current).ok().flatten().is_some_and(|(p, _)| p == id)
}

/// Measures the map's grid in `typed` (empty: the map's own), from the grid's menu or the explorer; whether it did.
pub(crate) fn use_graticule_system(app: &mut RustGisApp, typed: &str) -> bool {
    let typed = typed.trim();
    let crs = if typed.is_empty() { String::new() } else { crate::dialogs::typed_crs(typed) };
    match app.run("map.graticule", json!({"type": "measured", "crs": crs})) {
        Ok(_) => {
            app.remember_crs_if_listed(&crs);
            app.ui.graticule_crs_input.clear();
            true
        }
        Err(e) => {
            app.session.notify(e, true);
            false
        }
    }
}

/// Opens the map in the projection `typed`, from the start-up menu or the explorer; whether it did.
pub(crate) fn use_start_projection(app: &mut RustGisApp, typed: &str) -> bool {
    let code = crate::dialogs::typed_crs(typed);
    match app.run("ui.startup", json!({"projection": code})) {
        Ok(_) => {
            app.remember_crs_if_listed(&code);
            app.ui.start_projection_input.clear();
            true
        }
        Err(e) => {
            app.session.notify(e, true);
            false
        }
    }
}

/// Settings › Start-up › Projection: the projection the map opens in.
fn start_projection_menu(app: &mut RustGisApp, ui: &mut Ui) {
    let current = if app.ui.start_projection.is_empty() { "mercator".to_string() } else { app.ui.start_projection.clone() };
    let shown = rustgis_engine::map::Projection::from_code(&current).map(|p| p.label()).unwrap_or_else(|_| current.clone());
    let label = format!("{}\n{}", tl!("Projection"), tl!(shown.as_str()));
    big_form_menu(ui, app, "basemap", &label, "The projection the map opens in.", move |ui, app| {
        let mut items: Vec<(String, String)> = vec![("mercator".into(), "Web Mercator".into()), ("globe".into(), "Globe".into())];
        items.extend(rustgis_engine::map::projection::PRESETS.iter().map(|(id, label, _)| (id.to_string(), label.to_string())));
        // While a search is typed its list offers the matching ones of these, and the menu stays
        // within the window.
        if app.ui.start_projection_input.trim().is_empty() || !crate::crspicker::list_is_shown(ui.ctx()) {
            for (id, label) in items {
                if choice_row(ui, is_projection(&current, &id), tl!(label.as_str())).clicked() {
                    let _ = app.run("ui.startup", json!({"projection": id}));
                    ui.close();
                }
            }
            ui.separator();
        }
        let name = ui.label(tl!("Search by name or code"));
        ui.vertical(|ui| {
            let recent = app.ui.recent_crs.clone();
            let favorites = app.ui.favorite_crs.clone();
            let t = crate::theme::Tokens::get(ui.ctx());
            let (edit, taken) = crate::crspicker::crs_box(
                ui,
                "startProjection",
                &mut app.ui.start_projection_input,
                &recent,
                &favorites,
                crate::crspicker::Offer::Map,
                150.0,
                tl!("3010, lv95"),
                &t,
            );
            let edit = edit.labelled_by(name.id);
            let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if ui.button(tl!("Use")).clicked() || enter || taken {
                let typed = app.ui.start_projection_input.clone();
                if use_start_projection(app, &typed) {
                    ui.close();
                }
            }
        });
        if let Ok(rustgis_engine::map::Projection::Custom(c)) = rustgis_engine::map::Projection::from_code(&current)
            && (c.starts_with("EPSG:") || c.starts_with("ESRI:"))
        {
            choice_row(ui, true, c.as_str());
        }
    });
}

fn help_tab(app: &mut RustGisApp, ui: &mut Ui) {
    group(ui, "Performance", |ui| {
        big(
            ui,
            app,
            "dra",
            "Diagnostic\nMonitor",
            "Frame rate, draw time, data size and memory.",
            "ui.pane.diagnostics",
            Value::Null,
            app.ui.right == Some(RightPane::Diagnostics),
            false,
        );
    });
    group(ui, "Learn", |ui| {
        big(ui, app, "help", "Learning\nResources", "Open the RustGIS user guide.", "ui.learn", Value::Null, false, false);
    });
    group(ui, "Help", |ui| {
        big(ui, app, "help", "About", "About RustGIS.", "ui.about", Value::Null, false, false);
        big(
            ui,
            app,
            "message_log",
            "Report a\nProblem",
            "See the diagnostics a bug report needs, then copy them or open a bug report on GitHub.",
            "ui.reportProblem",
            Value::Null,
            false,
            false,
        );
        if !cfg!(target_arch = "wasm32") {
            big(
                ui,
                app,
                "update",
                "Check for\nUpdates",
                "See whether a newer RustGIS has been released.",
                "ui.checkUpdate",
                Value::Null,
                false,
                false,
            );
        }
        big(ui, app, "search", "Command\nSearch", "Find any command by name (Ctrl+K).", "ui.commandSearch", Value::Null, false, false);
        big(ui, app, "keyboard", "Shortcuts", "Keyboard shortcuts.", "ui.shortcuts", Value::Null, false, false);
    });
}

// ---------------------------------------------------------------------------------------------
// Style and Data groups for the selected layer

pub(crate) const SCALES: [f64; 10] =
    [1_000.0, 10_000.0, 50_000.0, 100_000.0, 500_000.0, 1_000_000.0, 5_000_000.0, 10_000_000.0, 50_000_000.0, 100_000_000.0];

pub(crate) fn scale_label(s: Option<f64>) -> String {
    match s {
        None => tl!("<None>").into(),
        Some(v) => rustgis_engine::map::graphics::scale_ratio(v),
    }
}

pub fn fmt_thousands(v: f64) -> String {
    let s = format!("{:.0}", v.abs());
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if v < 0.0 { format!("-{out}") } else { out }
}

fn feature_style_groups(app: &mut RustGisApp, ui: &mut Ui) {
    let Some(layer) = app.session.active_layer.and_then(|id| app.session.map().layer(id)).cloned() else { return };
    visibility_and_effects(app, ui, &layer);
    drawing_group(app, ui, &layer);
    effects_groups(app, ui, &layer);
    layer_group(app, ui, &layer);
}

/// The names of the polygon layers that could mask `layer`: the ribbon's Masking menu and the
/// Layer Properties pane's Display tab (#1803) offer the same ones.
pub(crate) fn mask_choices(app: &RustGisApp, layer: &rustgis_engine::map::Layer) -> Vec<String> {
    app.session
        .map()
        .layers
        .iter()
        .filter(|l| l.id != layer.id && l.geometry_type() == GeometryType::Polygon)
        .map(|l| l.name.clone())
        .collect()
}

/// The polygon layers that could mask `layer`, and a raster's values (#3147).
fn mask_menu(ui: &mut Ui, app: &mut RustGisApp, layer: &rustgis_engine::map::Layer) {
    let polys = mask_choices(app, layer);
    let cur = layer.mask.clone();
    let unmasked = cur.is_none() && layer.raster_mask.is_none();
    let desc = "Show the layer only inside another layer's polygons, or where a raster's values are in a range.";
    small_form_menu(ui, app, "polygon_layer", "Masking", desc, |ui, app| {
        if choice_row(ui, unmasked, tl!("No mask")).clicked() {
            let _ = app.run("layer.mask", json!({"mask": null}));
            ui.close();
        }
        if !polys.is_empty() {
            let label = cur.as_deref().map_or_else(
                || tl!("Polygon layer").to_string(),
                |name| crate::i18n::fmt("Polygon layer: {name}", &[("name", &crate::i18n::shaped(name))]),
            );
            crate::widgets::long_submenu(ui, &label, |ui| {
                for n in &polys {
                    if choice_row(ui, cur.as_deref() == Some(n.as_str()), crate::i18n::shaped(n)).clicked() {
                        let _ = app.run("layer.mask", json!({"mask": n}));
                        ui.close();
                    }
                }
            });
        }
        ui.separator();
        raster_mask_form(ui, app, layer);
    });
}

/// The raster mask being set in [`raster_mask_form`]: the raster, the ends (blank for an open
/// one) and the feather as typed, and whether the layer shows outside the range.
#[derive(Clone, Default)]
struct RasterMaskForm {
    raster: String,
    min: String,
    max: String,
    feather: String,
    outside: bool,
}

impl RasterMaskForm {
    /// The form for a layer's raster mask `mask`, or for a new one on `raster`.
    fn of(mask: Option<&ValueMask>, raster: &str) -> RasterMaskForm {
        match mask {
            Some(m) => RasterMaskForm {
                raster: m.raster.clone(),
                min: m.min.map(|v| v.to_string()).unwrap_or_default(),
                max: m.max.map(|v| v.to_string()).unwrap_or_default(),
                feather: m.feather.to_string(),
                outside: !m.inside,
            },
            None => RasterMaskForm { raster: raster.to_string(), feather: "0".into(), ..RasterMaskForm::default() },
        }
    }
}

/// Where [`raster_mask_form`] keeps the draft of layer `layer` on map `map` (each by its
/// `instance_id`): a layer's map-local id is reused after a removal, so a layer added later never
/// picks up a removed one's draft, and another map's layer has its own.
fn raster_mask_form_id(map: u64, layer: u64) -> egui::Id {
    egui::Id::unique(("raster_mask_form", map, layer))
}

/// The form [`raster_mask_form`] shows, with the layer's mask it started from: the one `kept`
/// from the last frame while the layer's raster mask `mask` is still that one, else one from
/// `mask` (or a new one on `raster`), so an undo or another command shows in it.
fn raster_mask_draft(
    kept: Option<(RasterMaskForm, Option<ValueMask>)>,
    mask: Option<&ValueMask>,
    raster: &str,
) -> (RasterMaskForm, Option<ValueMask>) {
    match kept {
        Some((form, started)) if started.as_ref() == mask => (form, started),
        _ => (RasterMaskForm::of(mask, raster), mask.cloned()),
    }
}

/// Visual label and logical accessible name for a mask raster not present in the map:
/// `{name} (not in the map)` in display form for painting, and `Raster: {name} (not in the map)`
/// in logical order for assistive technology.
fn missing_raster_label(name: &str) -> (String, String) {
    let logical = crate::i18n::fmt_raw("{name} (not in the map)", &[("name", name)]);
    let shown = crate::i18n::display(&logical);
    let accessible = crate::i18n::fmt_raw("Raster: {name}", &[("name", &logical)]);
    (shown, accessible)
}

/// Masks `layer` by a raster's values (`layer.mask` with a range, #3147): the raster, the range
/// (either end left blank), the feather in the raster's units and whether it shows outside. It
/// starts from the layer's raster mask; the command says what it refuses. When no other raster is
/// in the map, it shows any missing mask raster's name above the hint instead of the form (#5375).
/// The ribbon's Masking menu and the Layer Properties pane show the same form.
pub(crate) fn raster_mask_form(ui: &mut Ui, app: &mut RustGisApp, layer: &rustgis_engine::map::Layer) {
    let rasters: Vec<String> =
        app.session.map().layers.iter().filter(|l| l.id != layer.id && l.is_raster()).map(|l| l.name.clone()).collect();
    if rasters.is_empty() {
        // A project or layer file can name a mask raster not present in the map (#5375).
        if let Some(mask) = &layer.raster_mask {
            let (shown, accessible) = missing_raster_label(&mask.raster);
            ui.label(egui::RichText::new(&shown).small().weak())
                .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &accessible));
        }
        ui.label(egui::RichText::new(tl!("Add a raster to mask by its values.")).small().weak());
        return;
    }
    let id = raster_mask_form_id(app.session.map().instance_id(), layer.instance_id());
    let kept = ui.data(|d| d.get_temp::<(RasterMaskForm, Option<ValueMask>)>(id));
    let (mut f, started) = raster_mask_draft(kept, layer.raster_mask.as_ref(), &rasters[0]);
    ui.label(egui::RichText::new(tl!("Where a raster's values are in a range:")).small().weak());
    egui::Grid::new(("raster_mask_grid", layer.id)).num_columns(2).show(ui, |ui| {
        let label = ui.label(tl!("Raster"));
        let missing = !rasters.contains(&f.raster);
        let (shown, accessible) = if missing {
            missing_raster_label(&f.raster)
        } else {
            (crate::i18n::shaped(&f.raster), crate::i18n::fmt_raw("Raster: {name}", &[("name", &f.raster)]))
        };
        if egui::containers::menu::is_in_menu(ui) {
            // A submenu, not a dropdown: a dropdown's list is a popup of its own, and opening it
            // closed the menu (#4529). The list can be long without pushing the form below it.
            let submenu = crate::widgets::long_submenu(ui, &shown, |ui| {
                // A RadioGroup, not a plain vertical, whose node screen readers never see.
                let column = egui::UiBuilder::new()
                    .layout(egui::Layout::top_down(egui::Align::Min))
                    .accessibility_role(egui::accesskit::Role::RadioGroup);
                ui.scope_builder(column, |ui| {
                    // A mask raster no longer in the map keeps its name in the draft: shown, not offered.
                    if missing {
                        ui.add_enabled(false, egui::RadioButton::new(true, &shown));
                    }
                    for r in &rasters {
                        ui.radio_value(&mut f.raster, r.clone(), crate::i18n::shaped(r));
                    }
                })
                .response
                .labelled_by(label.id);
            });
            submenu.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, submenu.enabled(), &accessible));
        } else {
            crate::widgets::wrapped_combo(ui, ("raster_mask_raster", layer.id), &shown)
                .show_ui(ui, |ui| {
                    for r in &rasters {
                        ui.selectable_value(&mut f.raster, r.clone(), crate::i18n::shaped(r));
                    }
                })
                .response
                .labelled_by(label.id);
        }
        ui.end_row();
        for (name, text, hint) in [("Min", &mut f.min, "open"), ("Max", &mut f.max, "open"), ("Feather", &mut f.feather, "0")] {
            let label = ui.label(tl!(name));
            ui.add(egui::TextEdit::singleline(text).hint_text(tl!(hint)).desired_width(80.0)).labelled_by(label.id);
            ui.end_row();
        }
    });
    ui.checkbox(&mut f.outside, tl!("Show it outside the range"))
        .on_hover_text(tl!("Past an end, the layer fades in or out over the feather, in the raster's units."));
    if ui.button(tl!("Mask by Values")).clicked() {
        let end = |t: &str| if t.trim().is_empty() { Value::Null } else { json!(t.trim()) };
        let range = json!({"raster": f.raster, "min": end(&f.min), "max": end(&f.max), "inside": !f.outside, "feather": end(&f.feather)});
        if app.run("layer.mask", json!({"layer": layer.id, "mask": range})).is_ok() {
            ui.close();
        }
    }
    ui.data_mut(|d| d.insert_temp(id, (f, started)));
}

/// Masking, display filters, aggregation and extrusion for feature layers.
fn effects_groups(app: &mut RustGisApp, ui: &mut Ui, layer: &rustgis_engine::map::Layer) {
    let gt = layer.geometry_type();
    // A heat map's settings get a column of their own: a fourth row would run into the caption.
    let heat = layer.aggregation.as_ref().and_then(|a| a.heat.clone()).filter(|_| gt == GeometryType::Point);
    // Clusters' too (#882 piece 8c).
    let cluster = layer.clusters().cloned();
    // And displacement's.
    let displaced = layer.displacement().cloned();
    group(ui, "Drawing Effects", |ui| {
        col(ui, |ui| {
            mask_menu(ui, app, layer);
            let filters = layer.display_filters.len();
            let label = if filters > 0 {
                crate::i18n::fmt("Display Filters ({n})", &[("n", &filters.to_string())])
            } else {
                tl!("Display Filters").to_string()
            };
            small_form_menu(ui, app, "filter", &label, "Show different features at different scales.", |ui, app| {
                let input_label =
                    ui.label(egui::RichText::new(tl!("Below 1:5,000,000 show everything; beyond it only what matches:")).small().weak());
                // Each layer's own text, with the filter it started from: what was typed for the
                // layer while its filter stays that one, else the filter, so an undo or another
                // command shows in it (#5880).
                let id = egui::Id::unique(("display_filters_where", app.session.map().instance_id(), layer.instance_id()));
                let saved = layer.display_filters.first().map(|f| f.where_.clone());
                let kept = ui.data(|d| d.get_temp::<(String, Option<String>)>(id));
                let mut text = match kept {
                    Some((text, started)) if started == saved => text,
                    _ => saved.clone().unwrap_or_default(),
                };
                crate::exprcomplete::expr_edit(ui, id, &mut text, Some(&layer.dataset), |e| {
                    e.hint_text("pop_max > 1000000").desired_width(220.0)
                })
                .labelled_by(input_label.id);
                ui.data_mut(|d| d.insert_temp(id, (text.clone(), saved)));
                if ui.button(tl!("Set Filter")).clicked() {
                    let w = text.trim().to_string();
                    let _ =
                        app.run("layer.displayFilters", json!({"filters": [{"name": "Small scales", "maxScale": 5_000_000, "where": w}]}));
                    ui.close();
                }
                if ui.button(tl!("Clear Filters")).clicked() {
                    let _ = app.run("layer.displayFilters", json!({"filters": []}));
                    ui.close();
                }
            });
            if gt == GeometryType::Point {
                let cur = layer.aggregation.clone();
                small_menu(
                    ui,
                    app,
                    "count",
                    "Aggregation",
                    "Draw points as bins coloured by how many fall in each, as a heat map, or near points as clusters or displaced apart.",
                    move |ui, app| {
                        for (label, shape) in [
                            ("None", "none"),
                            ("Hexagons", "hexagon"),
                            ("Squares", "square"),
                            ("Heat Map", "heatmap"),
                            ("Clusters", "cluster"),
                            ("Displacement", "displacement"),
                        ] {
                            let bins = |a: &rustgis_engine::map::effects::Aggregation| {
                                a.heat.is_none() && a.cluster.is_none() && a.displacement.is_none()
                            };
                            let on = match (shape, &cur) {
                                ("none", c) => c.is_none(),
                                ("heatmap", Some(a)) => a.heat.is_some(),
                                ("cluster", Some(a)) => a.heat.is_none() && a.cluster.is_some(),
                                ("displacement", Some(a)) => a.heat.is_none() && a.cluster.is_none() && a.displacement.is_some(),
                                ("hexagon", Some(a)) => bins(a) && a.hexagons,
                                ("square", Some(a)) => bins(a) && !a.hexagons,
                                _ => false,
                            };
                            if choice_row(ui, on, tl!(label)).clicked() {
                                let p = match shape {
                                    "heatmap" | "cluster" | "displacement" | "none" => json!({"shape": shape}),
                                    _ => json!({"shape": shape, "size": cur.as_ref().map_or(24.0, |a| a.size)}),
                                };
                                let _ = app.run("layer.aggregation", p);
                                ui.close();
                            }
                        }
                    },
                );
            }
        });
        if let Some(heat) = heat {
            let (id, numeric) = (layer.id, numeric_fields(layer));
            col(ui, |ui| {
                small_form_menu(ui, app, "count", "Heat Map", "The heat map's radius, weight, maximum and colours.", move |ui, app| {
                    heat_map_controls(app, ui, id, &heat, &numeric)
                });
            });
        }
        if let Some(cluster) = cluster {
            let (id, own) = (layer.id, layer.symbol(0).fill);
            col(ui, |ui| {
                small_form_menu(ui, app, "count", "Clusters", "How near points join, and the clusters' symbol.", move |ui, app| {
                    cluster_controls(app, ui, id, &cluster, own)
                });
            });
        }
        if let Some(d) = displaced {
            let id = layer.id;
            col(ui, |ui| {
                small_form_menu(ui, app, "count", "Displacement", "How near points are drawn apart, and how.", move |ui, app| {
                    displacement_controls(app, ui, id, &d)
                });
            });
        }
        let (id, shadow, glow) = (layer.id, layer.shadow, layer.glow);
        col(ui, |ui| {
            blend_menu(ui, app, layer);
            small_form_menu(ui, app, "drop_shadow", "Drop Shadow", "A soft shadow under the layer's features.", move |ui, app| {
                shadow_controls(app, ui, id, shadow)
            });
        });
        col(ui, |ui| {
            small_form_menu(ui, app, "outer_glow", "Outer Glow", "A soft glow round the layer's features.", move |ui, app| {
                glow_controls(app, ui, id, glow)
            });
        });
    });
    if gt == GeometryType::Polygon {
        let x = layer.extrusion.clone();
        let (id, numeric) = (layer.id, numeric_fields(layer));
        group(ui, "Extrusion", |ui| {
            let (cur, fields) = (x.clone(), numeric.clone());
            big_menu(ui, app, "polygon_layer", "Type", "Raise polygons by a height or a field.", move |ui, app| {
                if extrusion_type_choices(ui, app, id, cur.as_ref(), &fields, choice_row) {
                    ui.close();
                }
            });
            if let Some(xx) = &x {
                ui.vertical(|ui| {
                    // What the walls stand on: the ground, a constant (Base (m) below) or a numeric
                    // field (the constant is used where the field holds no number). A small menu
                    // over Factor, so the group stays narrow on a 1366 px window.
                    let on = xx.clone();
                    small_menu(
                        ui,
                        app,
                        "extrusion_base",
                        "Base",
                        "What the walls stand on: the ground, a field or the constant Base (m).",
                        move |ui, app| {
                            if extrusion_base_choices(ui, app, id, &on, &numeric, choice_row) {
                                ui.close();
                            }
                        },
                    );
                    extrusion_factor_row(app, ui, id, xx, "ribbon", 11.5);
                    extrusion_base_row(app, ui, id, xx, "ribbon", 11.5);
                });
            }
        });
        if let Some(xx) = x {
            group(ui, "Faces", |ui| {
                col(ui, |ui| {
                    small(
                        ui,
                        app,
                        "single",
                        "Face Culling",
                        "Hide walls facing away from you.",
                        "layer.faces",
                        json!({"culling": !xx.face_culling}),
                        xx.face_culling,
                    );
                    small(
                        ui,
                        app,
                        "brightness",
                        "Lighting",
                        "Shade walls by the way they face the light.",
                        "layer.faces",
                        json!({"lighting": !xx.lighting}),
                        xx.lighting,
                    );
                });
            });
            group(ui, "Light and Shadow", |ui| {
                col(ui, |ui| {
                    small(
                        ui,
                        app,
                        "brightness",
                        "Enable Lighting",
                        "Light the extruded shapes from the north-west.",
                        "layer.lightShadow",
                        json!({"lighting": !xx.lighting}),
                        xx.lighting,
                    );
                    small(
                        ui,
                        app,
                        "contrast",
                        "Cast Shadow",
                        "Extruded shapes cast shadows on the map.",
                        "layer.lightShadow",
                        json!({"shadows": !xx.shadows}),
                        xx.shadows,
                    );
                });
            });
        }
    }
}

/// How the active layer, a raster or feature layer, blends with what is beneath it (`layer.blend`),
/// and a feature layer's features with each other: two settings, so its menu stays open on a pick.
fn blend_menu(ui: &mut Ui, app: &mut RustGisApp, layer: &rustgis_engine::map::Layer) {
    use rustgis_engine::map::effects::Blend;
    let (icon, label, tip) = ("transparency", "Layer Blend", "How the layer's colours combine with what's beneath.");
    let cur = layer.blend;
    if layer.is_raster() {
        return small_menu(ui, app, icon, label, tip, move |ui, app| {
            for b in Blend::ALL {
                if choice_row(ui, cur == b, tl!(b.label())).clicked() {
                    let _ = app.run("layer.blend", json!({"mode": b.code()}));
                    ui.close();
                }
            }
        });
    }
    let features = layer.feature_blend;
    let menu = holds_settings(move |ui, app| {
        for b in Blend::ALL {
            let row = ui.radio(cur == b, tl!(b.label()));
            if row.clicked() {
                let _ = app.run("layer.blend", json!({"mode": b.code()}));
            }
            picked(ui, &row);
        }
        ui.separator();
        submenu(ui, &crate::i18n::fmt("Feature Blend: {mode}", &[("mode", tl_raw!(features.label()))]), |ui| {
            for b in Blend::ALL {
                if choice_row(ui, features == b, tl!(b.label())).clicked() {
                    let _ = app.run("layer.blend", json!({"features": b.code()}));
                    ui.close();
                }
            }
        })
        .on_hover_text(tl!("How the layer's features combine with each other where they overlap."));
    });
    small_form_menu(ui, app, icon, label, tip, menu);
}

/// A feature layer's drop shadow (#3734): on or off, then its offset, blur, opacity and colour,
/// each change one `layer.shadow` step. A shadow saved out of range (edited by hand) shows as drawn.
fn shadow_controls(app: &mut RustGisApp, ui: &mut Ui, id: u32, current: Option<rustgis_engine::map::effects::DropShadow>) {
    use rustgis_engine::map::effects::{SHADOW_BLUR_POINTS, SHADOW_OFFSET_POINTS};
    let lim = SHADOW_OFFSET_POINTS;
    let rows = current.map(|s| s.drawn()).map(|sh| {
        (
            vec![
                ("dx", tl!("Across"), sh.dx, -lim, lim, 1.0, Unit::SymbolPt),
                ("dy", tl!("Down"), sh.dy, -lim, lim, 1.0, Unit::SymbolPt),
                ("blur", tl!("Blur"), sh.blur, 0.0, SHADOW_BLUR_POINTS, 1.0, Unit::SymbolPt),
                ("opacity", tl!("Opacity"), sh.opacity, 0.0, 1.0, 100.0, Unit::Other(" %")),
            ],
            sh.color,
        )
    });
    beneath_controls(app, ui, id, "layer.shadow", tl!("Drop shadow"), rows);
}

/// A feature layer's outer glow (#3734): on or off, then its spread, blur, opacity and colour,
/// each change one `layer.glow` step. A glow saved out of range (edited by hand) shows as drawn.
fn glow_controls(app: &mut RustGisApp, ui: &mut Ui, id: u32, current: Option<rustgis_engine::map::effects::OuterGlow>) {
    use rustgis_engine::map::effects::{GLOW_SPREAD_POINTS, SHADOW_BLUR_POINTS};
    let rows = current.map(|g| g.drawn()).map(|g| {
        (
            vec![
                ("spread", tl!("Spread"), g.spread, 0.0, GLOW_SPREAD_POINTS, 1.0, Unit::SymbolPt),
                ("blur", tl!("Blur"), g.blur, 0.0, SHADOW_BLUR_POINTS, 1.0, Unit::SymbolPt),
                ("opacity", tl!("Opacity"), g.opacity, 0.0, 1.0, 100.0, Unit::Other(" %")),
            ],
            g.color,
        )
    });
    beneath_controls(app, ui, id, "layer.glow", tl!("Outer glow"), rows);
}

/// A row of [`beneath_controls`]: the key it sets, its label, the value drawn, its range, the
/// factor it is shown at and its unit.
type BeneathRow = (&'static str, &'static str, f64, f64, f64, f64, Unit);

/// The controls of an effect drawn beneath layer `id` (a drop shadow or an outer glow): a box that
/// turns it on or off with `command`, then, when it is on, its `rows` and its colour, each change
/// one step.
fn beneath_controls(
    app: &mut RustGisApp,
    ui: &mut Ui,
    id: u32,
    command: &'static str,
    on_label: &'static str,
    rows: Option<(Vec<BeneathRow>, rustgis_engine::map::Rgba)>,
) {
    let set = |app: &mut RustGisApp, key: &str, value: Value| {
        let mut p = json!({"layer": id});
        p[key] = value;
        let _ = app.run(command, p);
    };
    let mut on = rows.is_some();
    if ui.checkbox(&mut on, on_label).changed() {
        // Alone this frame: a value being typed, left as the box is clicked, isn't sent after it
        // (it would turn the effect back on).
        set(app, "off", json!(!on));
        return;
    }
    let Some((rows, color)) = rows else { return };
    egui::Grid::new((command, id)).num_columns(2).show(ui, |ui| {
        for (key, label, value, lo, hi, shown_as, unit) in rows {
            let input_label = ui.label(label);
            let mut v = value * shown_as;
            let drag = Dragged::lend(ui, egui::Id::unique((command, key, id)), &mut v);
            let resp = ui
                .add(
                    egui::DragValue::new(&mut v)
                        .update_while_editing(false)
                        .range(lo * shown_as..=hi * shown_as)
                        .speed(0.1)
                        .suffix(unit.suffix()),
                )
                .labelled_by(input_label.id);
            let resp = unit.hint(resp);
            if drag.settled(ui, &resp, &mut v) && v != value * shown_as {
                set(app, key, json!(v / shown_as));
            }
            ui.end_row();
        }
    });
    ui.label(tl!("Colour"));
    if let Some(c) = opaque_picker(ui, app, color.with_alpha(255)) {
        set(app, "color", json!(c.hex()));
    }
}

/// A raster or tile layer's tone (#5200): a slider for each setting, then a button that takes it
/// off. Answers the keys to give `layer.tone` once one is changed (a drag when it is let go). `id`
/// names the layer; a tone saved out of range (edited by hand) shows as drawn.
pub(crate) fn tone_rows(ui: &mut Ui, id: (&'static str, u64), current: Option<rustgis_engine::map::effects::Tone>) -> Option<Value> {
    use rustgis_engine::map::effects::TONE_RANGE;
    let tone = current.as_ref().map(|t| t.drawn()).unwrap_or_default();
    let mut set = None;
    egui::Grid::new(("layer_tone", id)).num_columns(2).show(ui, |ui| {
        for (key, label, value) in [
            ("saturation", tl!("Saturation"), tone.saturation),
            ("brightness", tl!("Brightness"), tone.brightness),
            ("contrast", tl!("Contrast"), tone.contrast),
        ] {
            let input_label = ui.label(label);
            let mut v = value;
            let drag = Dragged::lend(ui, egui::Id::unique(("layer_tone", key, id)), &mut v);
            let resp = ui.add(egui::Slider::new(&mut v, -TONE_RANGE..=TONE_RANGE).update_while_editing(false)).labelled_by(input_label.id);
            if drag.settled(ui, &resp, &mut v) && v != value {
                set = Some(json!({key: v}));
            }
            ui.end_row();
        }
    });
    if ui.add_enabled(current.is_some(), egui::Button::new(tl!("Reset"))).clicked() {
        set = Some(json!({"reset": true}));
    }
    set
}

/// A heat map's settings on layer `id` (#882 piece 8b): its radius and unit, the weight field,
/// the maximum (automatic or fixed) and the colour ramp, each sent to `layer.aggregation` as it
/// changes (a drag when it is let go).
fn heat_map_controls(app: &mut RustGisApp, ui: &mut Ui, id: u32, heat: &rustgis_engine::map::effects::HeatMap, fields: &[String]) {
    use rustgis_engine::map::effects::{HEAT_RADIUS_METRES, HEAT_RADIUS_POINTS};
    let set = |app: &mut RustGisApp, mut p: serde_json::Value| {
        p["layer"] = json!(id);
        p["shape"] = json!("heatmap");
        let _ = app.run("layer.aggregation", p);
    };
    ui.horizontal(|ui| {
        let input_label = ui.label(tl!("Radius"));
        // The radius drawn: a stored one out of range (edited by hand) shows as held.
        let shown = heat.drawn_radius();
        let mut r = shown;
        let drag = Dragged::lend(ui, egui::Id::unique(("heat_radius", id)), &mut r);
        let (lo, hi) = if heat.metres { HEAT_RADIUS_METRES } else { HEAT_RADIUS_POINTS };
        let unit = if heat.metres { Unit::Other(" m") } else { Unit::SymbolPt };
        let resp = ui
            .add(egui::DragValue::new(&mut r).update_while_editing(false).range(lo..=hi).speed(shown * 0.02).suffix(unit.suffix()))
            .labelled_by(input_label.id);
        let resp = unit.hint(resp);
        if drag.settled(ui, &resp, &mut r) && r != shown {
            set(app, json!({"radius": r}));
        }
    });
    ui.horizontal(|ui| {
        if ui.radio(!heat.metres, tl!("Points")).on_hover_text(tl!("The same size on the screen at every zoom.")).clicked() && heat.metres {
            set(app, json!({"radiusUnit": "points"}));
        }
        if ui.radio(heat.metres, tl!("Metres")).on_hover_text(tl!("The same ground at every zoom.")).clicked() && !heat.metres {
            set(app, json!({"radiusUnit": "metres"}));
        }
    });
    let none = tl!("None (1 each)").to_string();
    // A quoted field name shows as the name the menu lists.
    let shown = heat.weight.as_deref().map(|w| match w.strip_prefix('"').and_then(|w| w.strip_suffix('"')) {
        Some(name) if !name.contains('"') || name.contains("\"\"") => name.replace("\"\"", "\""),
        _ => w.to_string(),
    });
    // A submenu, not a dropdown: a dropdown's list is a popup of its own, and opening it closed
    // this menu (#4529). A pick leaves the menu and the list open, as the radios above do.
    let label = crate::i18n::fmt("Weight: {field}", &[("field", &shown.unwrap_or_else(|| none.clone()))]);
    filter_submenu(ui, &label, FilterOf::Fields, fields.len(), |ui, list| {
        if ui.radio(heat.weight.is_none(), &none).clicked() {
            set(app, json!({"weight": null}));
        }
        for f in fields.iter().filter(|f| list.keeps(f)) {
            // Quoted, so a name with a space or a sign in it ("Pop total") reads as the field.
            let quoted = format!("\"{}\"", f.replace('"', "\"\""));
            let chosen = heat.weight.as_deref().is_some_and(|w| w == f || w == quoted);
            if ui.radio(chosen, f).clicked() {
                set(app, json!({"weight": quoted}));
            }
        }
    });
    // The maximum drawn: a stored one that isn't above 0 shows as the densest place.
    let drawn_max = heat.drawn_max();
    let mut fixed = drawn_max.is_some();
    if ui
        .checkbox(&mut fixed, tl!("Fixed maximum"))
        .on_hover_text(tl!(
            "Colour up to a density of your own, so maps of several places compare. Off: up to the densest place in the view."
        ))
        .changed()
    {
        set(app, json!({"max": if fixed { json!(1.0) } else { json!(null) }}));
    }
    if let Some(m) = drawn_max {
        ui.horizontal(|ui| {
            let input_label = ui.label(tl!("Maximum"));
            let mut v = m;
            let drag = Dragged::lend(ui, egui::Id::unique(("heat_max", id)), &mut v);
            let resp = ui
                .add(
                    egui::DragValue::new(&mut v)
                        .update_while_editing(false)
                        .range(1e-9..=1e12)
                        // A stored maximum past the drag's range (set by command) shows as it is.
                        .clamp_existing_to_range(false)
                        .speed(m * 0.02),
                )
                .labelled_by(input_label.id)
                .on_hover_text(tl!("A lone point of weight 1 gives 1 at its centre."));
            if drag.settled(ui, &resp, &mut v) && v != m {
                set(app, json!({"max": v}));
            }
        });
    }
    let custom: Vec<rustgis_engine::map::Ramp> =
        app.session.project.ramps.iter().map(|r| rustgis_engine::map::Ramp::Custom(Box::new(r.clone()))).collect();
    let current = if matches!(heat.ramp, rustgis_engine::map::Ramp::Custom(_)) {
        heat.ramp.label().to_string()
    } else {
        tl!(heat.ramp.label()).to_string()
    };
    let label = crate::i18n::fmt("Colours: {ramp}", &[("ramp", &current)]);
    let ramps = rustgis_engine::map::Ramp::ALL.len() + custom.len();
    filter_submenu(ui, &label, FilterOf::Other, ramps, |ui, list| {
        for r in rustgis_engine::map::Ramp::ALL.into_iter().chain(custom) {
            let custom = matches!(r, rustgis_engine::map::Ramp::Custom(_));
            // The name as typed: a translated one before it is put in display order.
            if !list.keeps(if custom { r.label() } else { tl_raw!(r.label()) }) {
                continue;
            }
            let label = if custom { r.label().to_string() } else { tl!(r.label()).to_string() };
            if ui.radio(r == heat.ramp, label).clicked() {
                set(app, json!({"ramp": r.name()}));
            }
        }
    });
}

/// Clusters' settings on layer `id` (#882 piece 8c): how near points join, the symbol's size, its
/// fill (its points' own colour, or one of its own, starting from the layer's `own`) and whether
/// it shows their number, each sent to `layer.aggregation` as it changes (a drag when it is let go).
fn cluster_controls(app: &mut RustGisApp, ui: &mut Ui, id: u32, c: &rustgis_engine::map::effects::Cluster, own: rustgis_engine::map::Rgba) {
    use rustgis_engine::map::effects::{CLUSTER_DISTANCE_POINTS, CLUSTER_SIZE_POINTS};
    let set = |app: &mut RustGisApp, mut p: serde_json::Value| {
        p["layer"] = json!(id);
        p["shape"] = json!("cluster");
        let _ = app.run("layer.aggregation", p);
    };
    // As drawn: a stored value out of range (edited by hand) shows as held.
    let (distance, size) = c.drawn();
    for (label, key, shown, (lo, hi), tip) in [
        ("Distance", "distance", distance, CLUSTER_DISTANCE_POINTS, "How near on the page a point must lie to join a cluster."),
        ("Symbol size", "symbolSize", size, CLUSTER_SIZE_POINTS, "The cluster circle's diameter."),
    ] {
        ui.horizontal(|ui| {
            let input_label = ui.label(tl!(label));
            let mut v = shown;
            let drag = Dragged::lend(ui, egui::Id::unique(("cluster", key, id)), &mut v);
            let resp = ui
                .add(
                    egui::DragValue::new(&mut v)
                        .update_while_editing(false)
                        .range(lo..=hi)
                        .speed(shown * 0.02)
                        .suffix(Unit::SymbolPt.suffix()),
                )
                .labelled_by(input_label.id);
            let resp = Unit::SymbolPt.hint_with(resp, tl!(tip));
            if drag.settled(ui, &resp, &mut v) && v != shown {
                set(app, json!({key: v}));
            }
        });
    }
    let mut count = c.count.is_some();
    if ui.checkbox(&mut count, tl!("Show count")).on_hover_text(tl!("Write the number of points on each cluster.")).changed() {
        set(app, json!({"count": count}));
    }
    let mut points = c.fill.is_none();
    if ui
        .checkbox(&mut points, tl!("Points' colour"))
        .on_hover_text(tl!("Fill each cluster with its points' colour where they share one, else the layer's first symbol's."))
        .changed()
    {
        set(app, json!({"fill": if points { json!(null) } else { json!(own.with_alpha(255).hex()) }}));
    }
    if let Some(fill) = c.fill
        && let Some(picked) = opaque_picker(ui, app, fill)
    {
        set(app, json!({"fill": picked.hex()}));
    }
}

/// Displacement's settings on layer `id` (#882 piece 8c): how near points are drawn apart, their
/// placement, the ring (or a grid's lines) and the centre symbol, each sent to `layer.aggregation`
/// as it changes (a drag when it is let go).
fn displacement_controls(app: &mut RustGisApp, ui: &mut Ui, id: u32, d: &rustgis_engine::map::effects::Displacement) {
    use rustgis_engine::map::effects::{
        CLUSTER_DISTANCE_POINTS, DISPLACEMENT_CENTRE_POINTS, DISPLACEMENT_GAP_POINTS, DISPLACEMENT_RING_WIDTH_POINTS, Placement,
    };
    let set = |app: &mut RustGisApp, mut p: serde_json::Value| {
        p["layer"] = json!(id);
        p["shape"] = json!("displacement");
        let _ = app.run("layer.aggregation", p);
    };
    for (label, placement, tip) in [
        ("Ring", Placement::Ring, "On one ring around their middle."),
        ("Concentric rings", Placement::Rings, "On rings around the center symbol, each holding as many as fit."),
        ("Grid", Placement::Grid, "On a grid around their middle, joined by lines."),
    ] {
        if ui.radio(d.placement == placement, tl!(label)).on_hover_text(tl!(tip)).clicked() && d.placement != placement {
            set(app, json!({"placement": placement.code()}));
        }
    }
    // As drawn: a stored value out of range (edited by hand) shows as held.
    let (distance, ring_width, gap, centre) = d.drawn();
    for (label, key, shown, (lo, hi), tip) in [
        ("Distance", "distance", distance, CLUSTER_DISTANCE_POINTS, "How near on the page a point must lie to be drawn apart."),
        ("Gap", "gap", gap, (0.0, DISPLACEMENT_GAP_POINTS), "More room between the middle and the ring, or between a grid's places."),
        ("Ring width", "ringWidth", ring_width, (0.0, DISPLACEMENT_RING_WIDTH_POINTS), "The ring's, or a grid's lines', width."),
        ("Center size", "centerSize", centre, (0.0, DISPLACEMENT_CENTRE_POINTS), "The center symbol's diameter."),
    ] {
        ui.horizontal(|ui| {
            let input_label = ui.label(tl!(label));
            let mut v = shown;
            let drag = Dragged::lend(ui, egui::Id::unique(("displacement", key, id)), &mut v);
            let resp = ui
                .add(
                    egui::DragValue::new(&mut v)
                        .update_while_editing(false)
                        .range(lo..=hi)
                        .speed(shown.max(1.0) * 0.02)
                        .max_decimals(2)
                        .suffix(Unit::SymbolPt.suffix()),
                )
                .labelled_by(input_label.id);
            let resp = Unit::SymbolPt.hint_with(resp, tl!(tip));
            if drag.settled(ui, &resp, &mut v) && v != shown {
                set(app, json!({key: v}));
            }
        });
    }
    // Whether each shows, and one picker for the colour of the one chosen (two would make the
    // menu too tall; a colour button's popup doesn't open within a menu).
    for (label, key, current, tip) in [
        ("Show ring", "ring", d.ring, "Draw the ring, or a grid's lines, joining the points."),
        ("Show center", "center", d.centre, "Draw a circle at the points' middle."),
        (
            "Center outline",
            "centerOutline",
            d.centre_outline,
            "Outline the center circle. A clear center with none draws nothing but keeps its room.",
        ),
    ] {
        let mut on = current.is_some();
        // The outline only with a centre to draw it round.
        let enabled = key != "centerOutline" || d.centre.is_some();
        if ui.add_enabled(enabled, egui::Checkbox::new(&mut on, tl!(label))).on_hover_text(tl!(tip)).changed() {
            set(app, json!({key: on}));
        }
    }
    let which = egui::Id::unique(("displacement_colour", id));
    let mut chosen = ui.data(|m| m.get_temp::<usize>(which)).unwrap_or(0);
    let shown: Vec<(&str, &str, rustgis_engine::map::Rgba, usize)> = [
        ("Ring color", "ring", d.ring, 0),
        ("Center color", "center", d.centre, 1),
        ("Outline color", "centerOutline", d.centre_outline.filter(|_| d.centre.is_some()), 2),
    ]
    .into_iter()
    .filter_map(|(label, key, c, n)| c.map(|c| (label, key, c, n)))
    .collect();
    // The one chosen if shown, else the first: the one the picker below edits, highlighted.
    if !shown.iter().any(|(.., n)| *n == chosen) {
        chosen = shown.first().map_or(0, |s| s.3);
    }
    if shown.len() > 1 {
        ui.horizontal(|ui| {
            for (label, _, _, n) in &shown {
                if ui.selectable_label(chosen == *n, tl!(*label)).clicked() {
                    chosen = *n;
                }
            }
        });
        ui.data_mut(|m| m.insert_temp(which, chosen));
    }
    let picked = shown.iter().find(|(.., n)| *n == chosen);
    if let Some((_, key, colour, _)) = picked {
        if shown.len() == 1 {
            ui.label(tl!(shown[0].0));
        }
        if let Some(c) = alpha_picker(ui, app, *colour).1 {
            set(app, json!({*key: c.hex()}));
        }
    }
}

/// The names of `layer`'s numeric fields: what an extrusion's height or base can be read from.
pub(crate) fn numeric_fields(layer: &rustgis_engine::map::Layer) -> Vec<String> {
    layer.dataset.fields.iter().filter(|f| f.ty.is_numeric()).map(|f| f.name.clone()).collect()
}

/// How a list of choices draws one: whether it is the current one, and its label.
pub(crate) type ChoiceRow = fn(&mut Ui, bool, String) -> egui::Response;

/// The extrusion types of layer `id`, each drawn by `row`, shared by the ribbon's Type menu and the
/// Layer Properties pane: None, Constant height, and By <field> for each of `fields`. Choosing the
/// type the layer has changes nothing, so a constant height isn't reset to 50 km by choosing it
/// again. Whether one was clicked, so a menu can close.
pub(crate) fn extrusion_type_choices(
    ui: &mut Ui,
    app: &mut RustGisApp,
    id: u32,
    cur: Option<&rustgis_engine::map::effects::Extrusion>,
    fields: &[String],
    row: ChoiceRow,
) -> bool {
    let mut clicked = false;
    let on = cur.is_none();
    if row(ui, on, tl!("None").to_string()).clicked() {
        clicked = true;
        if !on {
            let _ = app.run("layer.extrusion", json!({"layer": id, "type": "none"}));
        }
    }
    let on = cur.is_some_and(|x| x.field.is_none());
    if row(ui, on, tl!("Constant height").to_string()).clicked() {
        clicked = true;
        if !on {
            let _ = app.run("layer.extrusion", json!({"layer": id, "type": "height", "height": 50_000}));
        }
    }
    for f in fields {
        let on = cur.and_then(|x| x.field.as_deref()) == Some(f.as_str());
        if row(ui, on, crate::i18n::fmt("By {field}", &[("field", f)])).clicked() {
            clicked = true;
            if !on {
                let _ = app.run("layer.extrusion", json!({"layer": id, "type": "field", "field": f}));
            }
        }
    }
    clicked
}

/// What layer `id`'s walls stand on, each drawn by `row`, shared by the ribbon's Base menu and the
/// Layer Properties pane: the ground, the constant Base (m) once it is set, or By <field> for each
/// of `fields`. As with the type, choosing the base the layer has changes nothing. Whether one was
/// clicked, so a menu can close.
pub(crate) fn extrusion_base_choices(
    ui: &mut Ui,
    app: &mut RustGisApp,
    id: u32,
    x: &rustgis_engine::map::effects::Extrusion,
    fields: &[String],
    row: ChoiceRow,
) -> bool {
    let mut clicked = false;
    let on = x.base_field.is_none() && (x.base <= 0.0 || x.base.is_nan());
    if row(ui, on, tl!("Ground").to_string()).clicked() {
        clicked = true;
        if !on {
            let _ = app.run("layer.extrusionBase", json!({"layer": id, "field": null, "base": 0}));
        }
    }
    // A constant base is set with Base (m); once set, it can be chosen over a field.
    if x.base > 0.0 {
        let label = crate::i18n::fmt("Constant ({m} m)", &[("m", &x.base.to_string())]);
        let on = x.base_field.is_none();
        if row(ui, on, label).clicked() {
            clicked = true;
            if !on {
                let _ = app.run("layer.extrusionBase", json!({"layer": id, "field": null}));
            }
        }
    }
    for f in fields {
        let on = x.base_field.as_deref() == Some(f.as_str());
        if row(ui, on, crate::i18n::fmt("By {field}", &[("field", f)])).clicked() {
            clicked = true;
            if !on {
                let _ = app.run("layer.extrusionBase", json!({"layer": id, "field": f}));
            }
        }
    }
    clicked
}

/// Layer `id`'s extrusion Factor, shared by the ribbon and the Layer Properties pane (`salt`
/// keeps their drags apart). As Base (m): a saved factor out of range is shown, not written back.
pub(crate) fn extrusion_factor_row(
    app: &mut RustGisApp,
    ui: &mut Ui,
    id: u32,
    x: &rustgis_engine::map::effects::Extrusion,
    salt: &str,
    size: f32,
) {
    let mut k = if x.factor.is_finite() { x.factor } else { 1.0 };
    ui.horizontal(|ui| {
        let input_label = ui.label(egui::RichText::new(tl!("Factor")).size(size));
        // Kept across a drag until it is let go (#607).
        let drag = Dragged::lend(ui, egui::Id::unique(("extrusion_factor", salt, id)), &mut k);
        let r = ui
            .add(
                egui::DragValue::new(&mut k)
                    .update_while_editing(false)
                    .range(0.0..=1e6)
                    .clamp_existing_to_range(false)
                    .speed(x.factor.max(0.0001) * 0.02),
            )
            .labelled_by(input_label.id);
        if drag.settled(ui, &r, &mut k) && k != x.factor {
            // The height is sent with the factor, constant or the field's fallback where it holds
            // no number: left out, `layer.extrusion` would raise one below 1,000 m to 1,000 m.
            let p = match &x.field {
                Some(f) => json!({"layer": id, "type": "field", "field": f, "height": x.height, "factor": k}),
                None => json!({"layer": id, "type": "height", "height": x.height, "factor": k}),
            };
            let _ = app.run("layer.extrusion", p);
        }
    });
}

/// Layer `id`'s constant extrusion base, Base (m), shared by the ribbon and the Layer Properties
/// pane (`salt` keeps their drags apart). A saved base outside the range (below 0, or no number)
/// is shown as it is, never written back just by being shown: only a drag or an edit sends the
/// command.
pub(crate) fn extrusion_base_row(
    app: &mut RustGisApp,
    ui: &mut Ui,
    id: u32,
    x: &rustgis_engine::map::effects::Extrusion,
    salt: &str,
    size: f32,
) {
    let mut b = if x.base.is_finite() { x.base } else { 0.0 };
    ui.horizontal(|ui| {
        let input_label = ui.label(egui::RichText::new(tl!("Base (m)")).size(size));
        // Kept across a drag until it is let go, as the factor is.
        let drag = Dragged::lend(ui, egui::Id::unique(("extrusion_base", salt, id)), &mut b);
        let r = ui
            .add(
                egui::DragValue::new(&mut b)
                    .update_while_editing(false)
                    .range(0.0..=1e7)
                    .clamp_existing_to_range(false)
                    .speed(x.base.max(10.0) * 0.02),
            )
            .labelled_by(input_label.id)
            .on_hover_text(tl!("The constant base: used where no field is chosen, or the field holds no number."));
        if drag.settled(ui, &r, &mut b) && b != x.base {
            let _ = app.run("layer.extrusionBase", json!({"layer": id, "base": b}));
        }
    });
}

fn imagery_groups(app: &mut RustGisApp, ui: &mut Ui) {
    let wf = |section: &str| json!({"section": section});
    group(ui, "Ortho Mapping", |ui| {
        big(
            ui,
            app,
            "raster_layer",
            "New\nWorkspace",
            "Mosaic the visible rasters into an orthomosaic.",
            "ui.pane.workflows",
            wf("ortho"),
            false,
            false,
        );
        small(ui, app, "settings", "Options", "Workspace cell size and blending.", "ui.pane.workflows", wf("ortho"), false);
    });
    group(ui, "Reality Mapping", |ui| {
        big(
            ui,
            app,
            "relief",
            "New\nWorkspace",
            "Merge elevation rasters into a surface model and export a 3D mesh.",
            "ui.pane.workflows",
            wf("reality"),
            false,
            false,
        );
        small(ui, app, "settings", "Options", "Workspace cell size and blending.", "ui.pane.workflows", wf("reality"), false);
    });
    group(ui, "Alignment", |ui| {
        big(
            ui,
            app,
            "goto_xy",
            "Georeference",
            "Place a raster on the map from control points or the view.",
            "ui.pane.workflows",
            wf("georeference"),
            false,
            false,
        );
    });
    group(ui, "Image Analysis", |ui| {
        col(ui, |ui| {
            small(
                ui,
                app,
                "relief",
                "Raster Functions",
                "Slope (degrees or percent), hillshade, NDVI and more.",
                "ui.pane.workflows",
                wf("rasterFunctions"),
                false,
            );
            small(ui, app, "bands", "Function Editor", "Chain raster functions.", "ui.pane.workflows", wf("functionEditor"), false);
        });
        col(ui, |ui| {
            small(
                ui,
                app,
                "contrast",
                "Change Detection",
                "Difference, ratio or percent change between two rasters.",
                "ui.pane.workflows",
                wf("change"),
                false,
            );
            small(
                ui,
                app,
                "graduated",
                "Spectral Analysis",
                "Chart every band at points on the map, and compare them.",
                "ui.pane.workflows",
                wf("spectral"),
                false,
            );
        });
    });
    group(ui, "Image Classification", |ui| {
        big(
            ui,
            app,
            "classify",
            "Classification\nWizard",
            "Unsupervised classes (k-means).",
            "ui.pane.workflows",
            wf("classify"),
            false,
            false,
        );
        big(
            ui,
            app,
            "unique",
            "Classification\nTools",
            "Classes from training polygons.",
            "ui.pane.workflows",
            wf("supervised"),
            false,
            false,
        );
        big(
            ui,
            app,
            "modelbuilder",
            "Deep Learning\nTools",
            "Train a neural network on training polygons and classify every pixel.",
            "ui.pane.workflows",
            wf("deepLearning"),
            false,
            false,
        );
    });
    group(ui, "Imagery Sharing", |ui| {
        big(
            ui,
            app,
            "raster_layer",
            "Create Hosted\nImagery",
            "Cut a raster into web map tiles (XYZ PNG) with a viewer page.",
            "ui.pane.workflows",
            wf("hosted"),
            false,
            false,
        );
    });
    group(ui, "Mensuration", |ui| {
        big(
            ui,
            app,
            "measure",
            "Mensuration",
            "Distances along the surface, heights, areas and volumes.",
            "ui.pane.workflows",
            wf("mensuration"),
            false,
            false,
        );
        small(ui, app, "history", "Results", "Measurements so far.", "ui.pane.workflows", wf("mensuration"), false);
    });
    group(ui, "Imagery Tools", |ui| {
        col(ui, |ui| {
            small(
                ui,
                app,
                "stretch",
                "Indices",
                "NDVI, NDWI, SAVI, NBR, NDBI, EVI, CIgreen, GEMI.",
                "ui.pane.workflows",
                wf("indices"),
                false,
            );
            small(ui, app, "edit", "Pixel Editor", "Set the pixels inside a polygon.", "ui.pane.workflows", wf("pixels"), false);
        });
    });
}

/// The layer's Out Beyond and In Beyond pickers (`layer.scaleRange`), a row each: the ribbon's
/// Visibility Range group and the Layer Properties pane's Display tab (#1803) share them. `salt`
/// keeps the two places' pickers apart; `size` is the labels' text size.
pub(crate) fn scale_range_rows(app: &mut RustGisApp, ui: &mut Ui, layer: &rustgis_engine::map::Layer, salt: &str, size: f32) {
    for (label, cur, key) in [("Out Beyond", layer.min_scale, "min"), ("In Beyond", layer.max_scale, "max")] {
        ui.horizontal(|ui| {
            let input_label = ui.label(egui::RichText::new(tl!(label)).size(size));
            egui::ComboBox::from_id_salt(format!("{salt}_{key}"))
                .selected_text(scale_label(cur))
                .width(118.0)
                .show_ui(ui, |ui| {
                    let mut choices: Vec<Option<f64>> = vec![None];
                    choices.extend(SCALES.iter().map(|s| Some(*s)));
                    for c in choices {
                        if ui.selectable_label(c == cur, scale_label(c)).clicked() {
                            let (mut min, mut max) = (layer.min_scale, layer.max_scale);
                            if key == "min" {
                                min = c;
                            } else {
                                max = c;
                            }
                            let _ = app.run("layer.scaleRange", json!({"min": min, "max": max}));
                        }
                    }
                })
                .response
                .labelled_by(input_label.id);
        });
    }
}

/// The Visibility Range and Effects groups shared by feature and raster layers.
fn visibility_and_effects(app: &mut RustGisApp, ui: &mut Ui, layer: &rustgis_engine::map::Layer) {
    group(ui, "Visibility Range", |ui| {
        ui.vertical(|ui| {
            ui.add_space(6.0);
            scale_range_rows(app, ui, layer, "scale", 11.5);
            // Under them, where it takes no width of the tab.
            let help = "The scales every layer of the map draws between, in one table, with suggested ones.";
            small(ui, app, "scale_range", "Visibility Ranges…", help, "ui.scaleRanges", Value::Null, false);
        });
        big(ui, app, "scale_range", "Clear\nLimits", "Draw the layer at every scale.", "layer.scaleRange", json!({}), false, false);
    });
    group(ui, "Effects", |ui| {
        ui.vertical(|ui| {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let t = Tokens::get(ui.ctx());
                icons::paint(ui.painter(), Rect::from_min_size(ui.cursor().min, vec2(20.0, 20.0)), "transparency", t.icon, t.accent);
                ui.add_space(24.0);
                ui.label(egui::RichText::new(tl!("Transparency")).size(11.5));
            });
            let mut v = layer.transparency;
            ui.spacing_mut().slider_width = 130.0;
            let r = ui
                .add(egui::Slider::new(&mut v, 0.0..=100.0).update_while_editing(false).suffix(" %").integer())
                .on_hover_text(tl!("Transparency"));
            live_drag(
                app,
                ui,
                &r,
                layer.transparency as f64,
                v as f64,
                |app, x| {
                    if let Some(l) = app.session.active_layer.and_then(|id| app.session.map_mut().layer_mut(id)) {
                        l.transparency = x as f32;
                    }
                },
                |app, x| {
                    let _ = app.run("layer.transparency", json!({"value": x}));
                },
            );
        });
    });
}

/// A dragged control with a live preview: `set` writes the value straight into the project while
/// dragging, and on release the pre-drag value is put back before `commit` runs the command, so
/// the command's undo snapshot holds the old value.
pub(crate) fn live_drag(
    app: &mut RustGisApp,
    ui: &Ui,
    resp: &egui::Response,
    before: f64,
    value: f64,
    set: impl Fn(&mut RustGisApp, f64),
    commit: impl FnOnce(&mut RustGisApp, f64),
) {
    let key = resp.id.with("live_drag_original");
    if resp.drag_started() {
        ui.data_mut(|d| d.insert_temp(key, before));
    }
    if resp.drag_stopped() || (crate::widgets::changed(resp) && !resp.dragged()) {
        if let Some(original) = ui.data_mut(|d| d.remove_temp::<f64>(key)) {
            set(app, original);
        }
        commit(app, value);
    } else if resp.dragged() {
        set(app, value);
        app.session.revision = app.session.revision.wrapping_add(1);
    }
}

/// Style ribbon controls for the layer's renderer, fill, outline and marker size.
fn drawing_group(app: &mut RustGisApp, ui: &mut Ui, layer: &rustgis_engine::map::Layer) {
    group(ui, "Drawing", |ui| {
        big(
            ui,
            app,
            "symbology",
            "Symbology",
            "Open the Symbology pane.",
            "ui.pane.symbology",
            Value::Null,
            app.ui.right == Some(RightPane::Symbology),
            false,
        );
        let numeric: Vec<String> = layer.dataset.fields.iter().filter(|f| f.ty.is_numeric()).map(|f| f.name.clone()).collect();
        let text_f: Vec<String> = layer.dataset.fields.iter().map(|f| f.name.clone()).collect();
        let is_point = layer.geometry_type() == GeometryType::Point;
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum RendererKind {
            Single,
            Unique,
            Graduated,
            Proportional,
        }
        let renderer_kind = match &layer.renderer {
            Renderer::Single(_) => RendererKind::Single,
            Renderer::Unique { .. } => RendererKind::Unique,
            Renderer::Graduated { .. } => RendererKind::Graduated,
            Renderer::Proportional { .. } => RendererKind::Proportional,
        };
        let renderer_field = layer.renderer.field().map(str::to_owned);
        let layer_name = layer.name.clone();
        let (graduated_kept, graduated_capped) = crate::panes::graduated_kept(&layer.renderer);
        big_menu(ui, app, renderer_icon(&layer.renderer), "Primary\nSymbology", "Choose how the layer is drawn.", move |ui, app| {
            if choice_row(ui, renderer_kind == RendererKind::Single, tl!("Single Symbol")).clicked() {
                let _ = app.run("layer.symbology", json!({"type": "single"}));
                ui.close();
            }
            filter_submenu(ui, tl!("Unique Values"), FilterOf::Fields, text_f.len(), |ui, list| {
                for f in text_f.iter().filter(|f| list.keeps(f)) {
                    let selected = renderer_kind == RendererKind::Unique && renderer_field.as_deref() == Some(f);
                    if choice_row(ui, selected, f.as_str()).clicked() {
                        let _ = app.run("layer.symbology", json!({"type": "unique", "field": f}));
                        ui.close();
                    }
                }
            });
            filter_submenu(ui, tl!("Graduated Colors"), FilterOf::Fields, numeric.len(), |ui, list| {
                for f in numeric.iter().filter(|f| list.keeps(f)) {
                    let selected = renderer_kind == RendererKind::Graduated && renderer_field.as_deref() == Some(f);
                    if choice_row(ui, selected, f.as_str()).clicked() {
                        let mut p = graduated_kept.clone();
                        p.insert("type".into(), json!("graduated"));
                        p.insert("field".into(), json!(f));
                        if app.run("layer.symbology", Value::Object(p)).is_ok()
                            && let Some((remembered, asked)) = graduated_capped
                        {
                            crate::panes::notify_graduated_class_count_capped(app, &layer_name, remembered, asked);
                        }
                        ui.close();
                    }
                }
            });
            if is_point {
                filter_submenu(ui, tl!("Proportional Symbols"), FilterOf::Fields, numeric.len(), |ui, list| {
                    for f in numeric.iter().filter(|f| list.keeps(f)) {
                        let selected = renderer_kind == RendererKind::Proportional && renderer_field.as_deref() == Some(f);
                        if choice_row(ui, selected, f.as_str()).clicked() {
                            let _ = app.run("layer.symbology", json!({"type": "proportional", "field": f}));
                            ui.close();
                        }
                    }
                });
            }
        });
        col(ui, |ui| {
            // A fill No Fill hides shows the opacity Restore Fill gives back, so a colour picked
            // here is drawn (#2308).
            let fill = layer.renderer.base_symbol().fill;
            let shown = rustgis_engine::cmd::layer::hidden_fill_opacity(layer, None);
            ui.horizontal(|ui| {
                let (resp, picked) = crate::widgets::rgba_button(ui, shown.map_or(fill, |a| fill.with_alpha(a)));
                if let Some(c) = picked {
                    crate::widgets::one_step_per_press(app, &resp);
                    let _ = app.run("layer.color", json!({"color": c.hex8()}));
                }
                // A line has no inside: its colour is the line's (the outline is the "Outline" width below).
                let name = if layer.geometry_type() == GeometryType::Polyline { tl!("Color") } else { tl!("Fill") };
                ui.label(egui::RichText::new(name).size(11.5));
            });
            let mut w = layer.renderer.base_symbol().stroke_width;
            ui.horizontal(|ui| {
                let resp = Unit::SymbolPt.add(ui, egui::DragValue::new(&mut w).update_while_editing(false).range(0.0..=10.0).speed(0.05));
                if crate::widgets::changed(&resp) {
                    crate::widgets::one_step_per_press(app, &resp);
                    let _ = app.run("layer.outline", json!({"width": w}));
                }
                ui.label(egui::RichText::new(tl!("Outline")).size(11.5));
            });
            if layer.geometry_type() == GeometryType::Point {
                let mut s = layer.renderer.base_symbol().size;
                ui.horizontal(|ui| {
                    // The range `layer.marker` takes: a narrower one would pull a larger size
                    // back into it as soon as the tab is shown (#4207).
                    use rustgis_engine::map::symbology::{MAX_MARKER_SIZE, MIN_MARKER_SIZE};
                    let was = s;
                    let resp = Unit::SymbolPt.add(
                        ui,
                        egui::DragValue::new(&mut s).update_while_editing(false).range(MIN_MARKER_SIZE..=MAX_MARKER_SIZE).speed(0.1),
                    );
                    // egui adds an arrow key's step after it clamps to the range: kept in it here.
                    let s = s.clamp(MIN_MARKER_SIZE, MAX_MARKER_SIZE);
                    if crate::widgets::changed(&resp) && s != was {
                        crate::widgets::one_step_per_press(app, &resp);
                        let _ = app.run("layer.marker", json!({"size": s}));
                    }
                    ui.label(egui::RichText::new(tl!("Size")).size(11.5));
                });
            }
            if layer.has_geometry(GeometryType::Polygon) && !layer.graphics {
                let hidden = layer.no_fill.is_some();
                small(
                    ui,
                    app,
                    if hidden { "restore_fill" } else { "no_fill" },
                    if hidden { "Restore Fill" } else { "No Fill" },
                    if hidden {
                        "Restore polygon fills hidden by No Fill, keeping their colors and outlines."
                    } else {
                        "Draw only polygon outlines, keeping their colors and widths."
                    },
                    if hidden { "layer.restoreFill" } else { "layer.noFill" },
                    Value::Null,
                    false,
                );
            }
        });
    });
}

fn layer_group(app: &mut RustGisApp, ui: &mut Ui, layer: &rustgis_engine::map::Layer) {
    group(ui, "Layer", |ui| {
        big(ui, app, "zoom_full", "Zoom To\nLayer", "Zoom to the layer's extent.", "layer.zoomTo", Value::Null, false, false);
        col(ui, |ui| {
            if layer.is_raster() {
                small(
                    ui,
                    app,
                    "symbology",
                    "Symbology",
                    "Open the Symbology pane.",
                    "ui.pane.symbology",
                    Value::Null,
                    app.ui.right == Some(RightPane::Symbology),
                );
            } else {
                small(ui, app, "table", "Attribute Table", "Open the layer's table.", "table.open", Value::Null, false);
            }
            small(ui, app, "eye", "Visible", "Show or hide the layer.", "layer.visibility", Value::Null, layer.visible);
            small(ui, app, "delete", "Remove", "Remove the layer from the map.", "layer.remove", Value::Null, false);
        });
    });
}

fn raster_style_groups(app: &mut RustGisApp, ui: &mut Ui) {
    let Some(layer) = app.session.active_layer.and_then(|id| app.session.map().layer(id)).cloned() else { return };
    let Some(rl) = layer.raster.clone() else { return };
    visibility_and_effects(app, ui, &layer);
    let Some(data) = rl.preview_ok("forming the raster dialog from held metadata").cloned() else {
        group(ui, "Rendering", |ui| {
            let text = if rl.loading() { crate::panes::raster_reading(&rl) } else { tl!("The raster's data couldn't be read.") };
            ui.label(egui::RichText::new(text).size(11.5));
        });
        return;
    };
    let style = rl.style.clone();
    group(ui, "Compare", |ui| {
        let on = app.session.map().swipe.is_some_and(|(id, _)| id == layer.id);
        big(
            ui,
            app,
            "contrast",
            "Swipe",
            "Show the layer only left of a divider, to compare it with what's beneath.",
            "layer.swipe",
            if on { json!({"off": true}) } else { json!({"position": 0.5}) },
            on,
            false,
        );
        if on {
            let mut x = app.session.map().swipe.map_or(0.5, |(_, x)| x);
            ui.vertical(|ui| {
                ui.add_space(14.0);
                let resp = ui.add(egui::Slider::new(&mut x, 0.0..=1.0).show_value(false)).on_hover_text(tl!("Swipe"));
                if resp.changed() {
                    crate::widgets::one_step_per_press(app, &resp);
                    let _ = app.run("layer.swipe", json!({"position": x}));
                }
            });
        }
    });
    group(ui, "Raster Effects", |ui| {
        col(ui, |ui| {
            blend_menu(ui, app, &layer);
            mask_menu(ui, app, &layer);
            let mut a = style.rotation;
            ui.horizontal(|ui| {
                // Kept across a drag until it is let go (#607).
                let drag = Dragged::lend(ui, egui::Id::unique(("raster_rotation", layer.id)), &mut a);
                let r = ui.add(egui::DragValue::new(&mut a).update_while_editing(false).range(0.0..=359.0).speed(1.0).suffix("°"));
                if drag.settled(ui, &r, &mut a) && a != style.rotation {
                    let _ = app.run("raster.rotation", json!({"angle": a}));
                }
                ui.label(egui::RichText::new(tl!("Rotation")).size(11.5));
            });
        });
        col(ui, |ui| {
            let (id, tone) = (layer.id, layer.tone.clone());
            small_form_menu(ui, app, "contrast", "Tone", "Grey, lighten or change the contrast of this layer alone.", move |ui, app| {
                if let Some(mut p) = tone_rows(ui, ("ribbon", u64::from(id)), tone) {
                    p["layer"] = json!(id);
                    let _ = app.run("layer.tone", p);
                }
            });
        });
    });
    group(ui, "Rendering", |ui| {
        let n = data.band_count();
        let has_categories = data.bands.first().is_some_and(|b| b.stats.categories.is_some());
        let palette = matches!(data.color, rustgis_engine::data::raster::ColorHint::Palette(_));
        let kind = style.renderer.code();
        big_menu(ui, app, raster_renderer_icon(&style.renderer), "Symbology", "Choose how the raster is drawn.", move |ui, app| {
            for (code, label) in RasterRenderer::KINDS {
                let ok = match code {
                    "rgb" => n >= 3,
                    "unique" => has_categories,
                    "colormap" => palette,
                    _ => true,
                };
                let checked = kind == code;
                if ui.add_enabled(ok, |ui: &mut Ui| choice_row(ui, checked, tl!(label))).clicked() {
                    let _ = app.run("raster.symbology", json!({"type": code}));
                    ui.close();
                }
            }
            ui.separator();
            if ui.button(tl!("Symbology Pane…")).clicked() {
                app.ui.open_right(RightPane::Symbology);
                ui.close();
            }
        });
        let current = style.stretch;
        big_menu(ui, app, "stretch", "Stretch\nType", "Choose a contrast stretch for the raster layer.", move |ui, app| {
            for (code, label) in Stretch::KINDS {
                if choice_row(ui, current.code() == code, tl!(label)).clicked() {
                    let _ = app.run("raster.stretch", json!({"type": code}));
                    ui.close();
                }
            }
        });
        col(ui, |ui| {
            small(
                ui,
                app,
                "dra",
                "DRA",
                "Dynamic range adjustment: stretch using the pixels in view.",
                "raster.dra",
                Value::Null,
                style.dra,
            );
            let res = style.resampling;
            small_menu(ui, app, "resample", "Resampling", "Choose a resampling type for the raster layer.", move |ui, app| {
                for r in Resampling::ALL {
                    if choice_row(ui, r == res, tl!(r.label())).clicked() {
                        let _ = app.run("raster.resampling", json!({"type": format!("{r:?}")}));
                        ui.close();
                    }
                }
            });
            let bands: Vec<String> = data.bands.iter().map(|b| b.name.clone()).collect();
            let cur = match style.renderer {
                RasterRenderer::Rgb { red, green, blue } => Some([red, green, blue]),
                _ => None,
            };
            small_menu(ui, app, "bands", "Band Combination", "Choose a band combination to display the raster layer.", move |ui, app| {
                if bands.len() < 3 {
                    ui.label(tl!("Needs three or more bands."));
                    return;
                }
                if choice_row(ui, cur == Some([0, 1, 2]), tl!("Natural Color (1, 2, 3)")).clicked() {
                    let _ = app.run("raster.bands", json!({"preset": "natural"}));
                    ui.close();
                }
                if bands.len() >= 4 && choice_row(ui, cur == Some([3, 0, 1]), tl!("Color Infrared (4, 1, 2)")).clicked() {
                    let _ = app.run("raster.bands", json!({"preset": "colorInfrared"}));
                    ui.close();
                }
                ui.separator();
                for (key, label, slot) in [("red", "Red", 0usize), ("green", "Green", 1), ("blue", "Blue", 2)] {
                    filter_submenu(ui, tl!(label), FilterOf::Other, bands.len(), |ui, list| {
                        // Numbered before they are filtered.
                        for (i, b) in bands.iter().enumerate().filter(|(_, b)| list.keeps(&crate::panes::band_name_raw(b))) {
                            if choice_row(ui, cur.and_then(|c| c.get(slot).copied()) == Some(i), crate::panes::band_name(b)).clicked() {
                                let _ = app.run("raster.bands", json!({ key: i + 1 }));
                                ui.close();
                            }
                        }
                    });
                }
            });
        });
    });
    group(ui, "Enhancement", |ui| {
        ui.vertical(|ui| {
            ui.add_space(2.0);
            for (key, label, icon, value, range, speed) in [
                ("brightness", "Brightness", "brightness", style.brightness, -100.0..=100.0, 0.5),
                ("contrast", "Contrast", "contrast", style.contrast, -100.0..=100.0, 0.5),
                ("gamma", "Gamma", "gamma", style.gamma, 0.1..=10.0, 0.01),
            ] {
                ui.horizontal(|ui| {
                    let t = Tokens::get(ui.ctx());
                    let (r, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
                    icons::paint(ui.painter(), r, icon, t.icon, t.accent);
                    let input_label = ui.label(egui::RichText::new(tl!(label)).size(11.5));
                    ui.add_space((70.0 - text_w(ui, tl!(label), regular(11.5))).max(0.0));
                    let mut v = value;
                    let resp = ui
                        .add(egui::DragValue::new(&mut v).update_while_editing(false).range(range).speed(speed).max_decimals(2))
                        .labelled_by(input_label.id);
                    live_drag(
                        app,
                        ui,
                        &resp,
                        value,
                        v,
                        |app, x| {
                            let rl =
                                app.session.active_layer.and_then(|id| app.session.map_mut().layer_mut(id)).and_then(|l| l.raster.as_mut());
                            if let Some(rl) = rl {
                                match key {
                                    "brightness" => rl.style.brightness = x,
                                    "contrast" => rl.style.contrast = x,
                                    _ => rl.style.gamma = x,
                                }
                            }
                        },
                        |app, x| {
                            let _ = app.run("raster.enhance", json!({ key: x }));
                        },
                    );
                });
            }
        });
        big(
            ui,
            app,
            "undo",
            "Reset",
            "Reset brightness, contrast and gamma.",
            "raster.enhance",
            json!({"brightness": 0, "contrast": 0, "gamma": 1}),
            false,
            false,
        );
    });
    layer_group(app, ui, &layer);
}

fn raster_renderer_icon(r: &RasterRenderer) -> &'static str {
    match r {
        RasterRenderer::Stretch { .. } => "stretch",
        RasterRenderer::Rgb { .. } => "rgb",
        RasterRenderer::Classify { .. } => "classify",
        RasterRenderer::UniqueValues { .. } => "unique",
        RasterRenderer::Colormap { .. } => "raster_layer",
        RasterRenderer::ShadedRelief { .. } => "relief",
    }
}

fn raster_data_groups(app: &mut RustGisApp, ui: &mut Ui) {
    group(ui, "Information", |ui| {
        big(
            ui,
            app,
            "identify",
            "Raster\nInformation",
            "Size, bands, statistics and coordinate system, on the Source tab of the raster's properties.",
            "ui.pane.details",
            Value::Null,
            crate::layerprops::source_in_view(&app.ui),
            false,
        );
    });
    group(ui, "Export", |ui| {
        big(ui, app, "export_layer", "Export\nRaster", "Save the raster as a GeoTIFF.", "ui.exportRaster", Value::Null, false, false);
    });
}

fn renderer_icon(r: &Renderer) -> &'static str {
    match r {
        Renderer::Single(_) => "single",
        Renderer::Unique { .. } => "unique",
        Renderer::Graduated { .. } => "graduated",
        Renderer::Proportional { .. } => "proportional",
    }
}

/// A ribbon size preview belongs to the layer and label class where the gesture began, even if
/// selection moves, and to the project and map it began in (`Map::instance_id`), the one it is
/// applied to when let go. It is kept in `RustGisApp::label_size_drag`, so other commands, autosave
/// and a map switch treat it as they do a class colour drag (#4241).
#[derive(Clone, Default)]
pub(crate) struct LabelSizeDrag {
    /// Project open counter (`Session::opened`), so opening another project retires the drag.
    opened: u64,
    map: u64,
    layer: u32,
    /// The class dragged on: `None` for Default.
    class: Option<String>,
    before: f32,
    // Keep the widget's precision for command recording; layer storage is f32.
    size: f64,
    /// The window the drag is in, whose input says when it is let go (#4084).
    viewport: egui::ViewportId,
}

impl LabelSizeDrag {
    /// Sets `to` as the class's size in the originating map of `project`.
    fn set_in(&self, project: &mut rustgis_engine::Project, to: f32) -> bool {
        let Some(k) = project
            .maps
            .iter_mut()
            .find(|m| m.instance_id() == self.map)
            .and_then(|m| m.layer_mut(self.layer))
            .and_then(|l| crate::labelpane::class_mut(&mut l.labels, self.class.as_deref()))
        else {
            return false;
        };
        k.size = to;
        true
    }
}

impl crate::panes::LabelDrag for LabelSizeDrag {
    fn opened(&self) -> u64 {
        self.opened
    }

    fn map(&self) -> u64 {
        self.map
    }

    fn restore(&self, project: &mut rustgis_engine::Project) -> bool {
        self.set_in(project, self.before)
    }

    fn preview(&self, project: &mut rustgis_engine::Project) -> bool {
        self.set_in(project, self.size as f32)
    }

    fn baseline_kept(&self, session: &rustgis_engine::Session) -> bool {
        let class = self.class.as_deref();
        session
            .map()
            .layer(self.layer)
            .and_then(|l| class.map_or(Some(&l.labels.default), |n| l.labels.class(n)))
            .is_some_and(|k| k.size == self.before)
    }
}

/// Retains the starting size, layer and class while applying each frame's preview.
fn label_size_drag(app: &mut RustGisApp, ui: &Ui, layer: &rustgis_engine::map::Layer, c: &crate::labelpane::Class, size: f64) {
    let opened = app.session.opened;
    let map = app.session.map().instance_id();
    let before = match app.label_size_drag.take() {
        Some(drag) if drag.opened == opened && drag.map == map && drag.layer == layer.id && drag.class.as_deref() == c.name => drag.before,
        // One left pending on another map, layer or class is finished first rather than dropped
        // with its preview in place.
        Some(drag) => {
            apply_label_size_drag(app, drag);
            c.it.size
        }
        None => c.it.size,
    };
    let viewport = ui.ctx().viewport_id();
    app.label_size_drag = Some(LabelSizeDrag { opened, map, layer: layer.id, class: c.name.map(String::from), before, size, viewport });
    if let Some(k) = app.session.map_mut().layer_mut(layer.id).and_then(|l| crate::labelpane::class_mut(&mut l.labels, c.name)) {
        k.size = size as f32;
    }
    app.session.revision = app.session.revision.wrapping_add(1);
}

/// Called after the panes even if selection is cleared or the ribbon is hidden mid-gesture.
pub(crate) fn finish_label_size_drag(app: &mut RustGisApp, ui: &Ui) {
    let Some(viewport) = app.label_size_drag.as_ref().map(|d| d.viewport) else { return };
    if crate::widgets::drag_held(app, ui.ctx(), viewport) {
        return;
    }
    if let Some(drag) = app.label_size_drag.take() {
        apply_label_size_drag(app, drag);
    }
}

/// Restores the original size before committing on the owning layer and class, so Undo captures
/// that size. A layer or class removed mid-gesture took its preview with it. If the project or map
/// the gesture began in is no longer the active one, the preview is only retired there.
fn apply_label_size_drag(app: &mut RustGisApp, drag: LabelSizeDrag) {
    let still_active = app.session.opened == drag.opened && app.session.map().instance_id() == drag.map;
    let found = crate::panes::restore_label_drag(&mut app.session, &drag);
    if !still_active {
        app.session.revision = app.session.revision.wrapping_add(1);
        return;
    }
    if found && drag.before != drag.size as f32 {
        let selected = app.session.active_layer.replace(drag.layer);
        let _ = app.run("labels.style", crate::labelpane::named(json!({"size": drag.size}), "class", drag.class.as_deref()));
        app.session.active_layer = selected;
    }
}

/// The heading as drawn and its logical name for assistive technology.
fn labeling_layer_heading(name: &str) -> (String, String) {
    use rustgis_engine::data::display_marks::back_to_front;

    let logical = crate::i18n::fmt_raw("Labels for {layer}", &[("layer", name)]);
    // Egui lays out the whole heading in the direction of its first strong character.
    // Start with the layer when a left-to-right prefix would reverse its letters.
    let shown = if back_to_front(name) && !back_to_front(&logical) {
        crate::i18n::fmt("{layer} · Labels", &[("layer", name)])
    } else {
        crate::i18n::display(&logical)
    };
    (shown, logical)
}

/// The label groups edit the class chosen in the Labeling pane, and choose it too (#858).
fn label_groups(app: &mut RustGisApp, ui: &mut Ui) {
    let Some(layer) = app.session.active_layer.and_then(|id| app.session.map().layer(id)).cloned() else { return };
    let c = crate::labelpane::chosen(ui, app, &layer);
    group(ui, "Labels", |ui| {
        let on = layer.labels.enabled;
        big(ui, app, if on { "label" } else { "label_off" }, "Label", "Turn labels on or off.", "labels.enable", Value::Null, on, false);
        big(
            ui,
            app,
            "label_properties",
            "Properties",
            "Every label setting of this layer, in the Labeling pane.",
            "ui.pane.labeling",
            Value::Null,
            app.ui.right == Some(RightPane::Labeling),
            false,
        );
    });
    group(ui, "Label Class", |ui| {
        ui.vertical(|ui| {
            let (shown, accessible) = labeling_layer_heading(&layer.name);
            ui.add_sized(vec2(172.0, 16.0), egui::Label::new(egui::RichText::new(shown).font(semibold(11.5))).truncate().selectable(false))
                .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &accessible));
            ui.horizontal(|ui| {
                let input_label = ui.label(egui::RichText::new(tl!("Class")).size(11.5));
                crate::labelpane::class_combo(app, ui, &layer, &c, 140.0)
                    .on_hover_text(tl!("The class these label groups and the Labeling pane edit."))
                    .labelled_by(input_label.id);
            });
            let fields: Vec<String> = layer.dataset.fields.iter().map(|f| f.name.clone()).collect();
            if let Some(f) = crate::widgets::ribbon_combo(ui, "label_field", "Field", &c.it.field, &fields, 140.0) {
                let _ = app.run("labels.field", c.params(json!({"field": f})));
            }
        });
    });
    group(ui, "Text Symbol", |ui| {
        col(ui, |ui| {
            // The whole range `labels.style` accepts (#457), so a larger label isn't cut back.
            let mut size = f64::from(c.it.size);
            ui.horizontal(|ui| {
                let input_label = ui.label(egui::RichText::new(tl!("Size")).size(11.5));
                let range = rustgis_engine::map::symbology::LABEL_SIZE;
                // Another layer or class gets a distinct widget, so an in-flight drag cannot move to it.
                ui.push_id(("label_size", layer.id, c.name), |ui| {
                    let r = ui
                        .add(
                            egui::DragValue::new(&mut size)
                                .update_while_editing(false)
                                .range(range)
                                .speed(0.1)
                                .suffix(Unit::TextPt.suffix()),
                        )
                        .labelled_by(input_label.id);
                    if crate::widgets::changed(&r) {
                        label_size_drag(app, ui, &layer, &c, size);
                    }
                });
            });
            let mut color = crate::theme::c32(c.it.color);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(tl!("Color")).size(11.5));
                ui.push_id(("label_color", layer.id, c.name), |ui| {
                    if crate::widgets::color_button(ui, &mut color).changed() {
                        crate::labelpane::color_drag(app, ui, &layer, c.name, crate::theme::rgba(color));
                    }
                });
            });
        });
        col(ui, |ui| {
            small(ui, app, "label", "Bold", "Bold label text.", "labels.style", c.params(json!({"bold": !c.it.bold})), c.it.bold);
            small(
                ui,
                app,
                "single",
                "Halo",
                "Draw a halo around label text.",
                "labels.style",
                c.params(json!({"halo": !c.it.halo})),
                c.it.halo,
            );
        });
    });
    group(ui, "Label Placement", |ui| {
        let cur = c.it.placement;
        big_menu(ui, app, "placement", "Placement", "Where labels sit relative to their features.", |ui, app| {
            for pl in rustgis_engine::map::LabelPlacement::ALL {
                if choice_row(ui, cur == pl, tl!(pl.label())).clicked() {
                    let _ = app.run("labels.placement", c.params(json!({"position": pl.code()})));
                    ui.close();
                }
            }
        });
        // Labels put by hand: the Move Label tool (on and off; Esc leaves it too), and putting the
        // layer's moved labels back.
        col(ui, |ui| {
            let moving = app.session.tool == Tool::MoveLabel;
            let to = if moving { Tool::Explore } else { Tool::MoveLabel };
            let desc = "Drag a label to where it should be; its callout's line follows. Shift-click a moved label to put it back.";
            small(ui, app, "label", "Move Label", desc, "tool.set", json!({"tool": to.code()}), moving);
            small(
                ui,
                app,
                "undo",
                "Reset Moved",
                "Put this layer's moved labels back where their classes place them.",
                "labels.resetMoved",
                json!({"all": true}),
                false,
            );
        });
    });
    group(ui, "Label Range", |ui| {
        ui.vertical(|ui| {
            ui.add_space(6.0);
            for (label, cur, key) in [("Out Beyond", c.it.min_scale, "min"), ("In Beyond", c.it.max_scale, "max")] {
                ui.horizontal(|ui| {
                    let input_label = ui.label(egui::RichText::new(tl!(label)).size(11.5));
                    egui::ComboBox::from_id_salt(format!("label_scale_{key}"))
                        .selected_text(scale_label(cur))
                        .width(118.0)
                        .show_ui(ui, |ui| {
                            let mut choices: Vec<Option<f64>> = vec![None];
                            choices.extend(SCALES.iter().map(|s| Some(*s)));
                            for s in choices {
                                if ui.selectable_label(s == cur, scale_label(s)).clicked() {
                                    let _ = app.run("labels.scaleRange", c.params(json!({key: s})));
                                }
                            }
                        })
                        .response
                        .labelled_by(input_label.id);
                });
            }
        });
        col(ui, |ui| {
            for (label, cur, key, desc) in [
                ("Closest", c.it.closest, "closest", "Hide labels when the viewer is closer than this."),
                ("Farthest", c.it.farthest, "farthest", "Hide labels when the viewer is farther than this."),
            ] {
                small_menu(ui, app, "eye", label, desc, |ui, app| {
                    for d in [None, Some(1_000.0), Some(10_000.0), Some(100_000.0), Some(1_000_000.0), Some(10_000_000.0)] {
                        let text = d
                            .map(|d| crate::measure_units::distance(d, app.ui.measurement_imperial))
                            .unwrap_or_else(|| tl!("<None>").to_string());
                        if choice_row(ui, cur == d, text).clicked() {
                            let _ = app.run("labels.distanceRange", c.params(json!({key: d})));
                            ui.close();
                        }
                    }
                });
            }
            small(
                ui,
                app,
                "scale_label",
                "Clear Limits",
                "Draw labels at every scale and distance.",
                "labels.scaleRange",
                c.params(json!({"clear": true})),
                false,
            );
        });
    });
}

fn feature_data_groups(app: &mut RustGisApp, ui: &mut Ui) {
    group(ui, "Definition Query", |ui| {
        let has = app.session.active_layer.and_then(|id| app.session.map().layer(id)).is_some_and(|l| l.definition_query.is_some());
        big(
            ui,
            app,
            "def_query",
            "Definition\nQuery",
            "Limit which features draw with a SQL expression.",
            "ui.pane.layerProperties",
            json!({"tab": "query"}),
            has,
            false,
        );
    });
    group(ui, "Table", |ui| {
        big(ui, app, "table", "Attribute\nTable", "Open the layer's attribute table.", "table.open", Value::Null, false, false);
    });
    group(ui, "Selection", |ui| {
        col(ui, |ui| {
            small(ui, app, "select", "All", "Select every feature.", "select.all", Value::Null, false);
            small(ui, app, "select_loc", "Switch", "Invert the selection.", "select.switch", Value::Null, false);
            small(ui, app, "clear_sel", "Clear", "Clear the selection.", "select.clear", Value::Null, false);
        });
        big(
            ui,
            app,
            "add_data",
            "Layer From\nSelection",
            "Make a new layer of the selected features.",
            "select.layerFromSelection",
            Value::Null,
            false,
            false,
        );
    });
    group(ui, "Data Design", |ui| {
        big(ui, app, "field", "Fields", "Add a field.", "ui.dialog", json!({"name": "addField"}), false, false);
        big(ui, app, "calculate", "Calculate", "Calculate field values.", "ui.dialog", json!({"name": "calculateField"}), false, false);
        let open = app.ui.right == Some(RightPane::Design);
        col(ui, |ui| {
            small(
                ui,
                app,
                "unique",
                "Subtypes",
                "Group features by an integer code, each with default values.",
                "ui.pane.design",
                Value::Null,
                open,
            );
            small(ui, app, "filter", "Domains", "Limit a field to coded values or a range.", "ui.pane.design", Value::Null, open);
        });
        col(ui, |ui| {
            small(
                ui,
                app,
                "calculate",
                "Attribute Rules",
                "Calculate fields and enforce conditions on every edit.",
                "ui.pane.design",
                Value::Null,
                open,
            );
            small(
                ui,
                app,
                "table",
                "Contingent Values",
                "Allow only certain combinations of values across fields.",
                "ui.pane.design",
                Value::Null,
                open,
            );
        });
    });
    let layer = app.session.active_layer.and_then(|id| app.session.map().layer(id)).cloned();
    group(ui, "Archiving", |ui| {
        let on = layer.as_ref().is_some_and(|l| l.design.archive.is_some());
        big(
            ui,
            app,
            "history",
            "Archive",
            "Keep a history of every edit to the layer, to look back or restore.",
            "data.archive",
            json!({"on": !on}),
            on,
            false,
        );
    });
    group(ui, "Relationship", |ui| {
        big_menu(ui, app, "select_loc", "Related\nData", "Select the rows related to the selection.", |ui, app| {
            let rels: Vec<String> = app.session.map().editing.relationships.iter().map(|r| r.name.clone()).collect();
            if rels.is_empty() {
                ui.label(egui::RichText::new(tl!("No relationships yet")).weak());
            }
            for r in rels {
                menu_item(ui, app, "select_loc", &r, "data.related", json!({"name": r}));
            }
            ui.separator();
            menu_item(ui, app, "add_data", "New Relationship…", "ui.pane.design", Value::Null);
        });
    });
    group(ui, "Export", |ui| {
        small_menu(ui, app, "export_layer", "Export", "Export the layer.", |ui, app| {
            menu_item(ui, app, "", "Export Features…", "ui.exportLayer", Value::Null);
            menu_item(ui, app, "", "Export Features (tool)", "ui.gp.open", json!({"tool": "exportFeatures"}));
        });
    });
}

/// Whether an installed font can draw `text` (CJK names on the web before a CJK font has been
/// downloaded can't be).
fn drawable(ui: &Ui, text: &str) -> bool {
    ui.ctx().fonts_mut(|f| f.has_glyphs(&regular(12.5), text))
}

/// How the language picker names `l`: in English while the interface is English, otherwise in the
/// language itself, or in English when no installed font can draw that.
fn shown_name(ui: &Ui, l: crate::i18n::Lang) -> &'static str {
    if crate::i18n::current() == crate::i18n::Lang::EN || !drawable(ui, l.name()) { l.english() } else { l.name() }
}

/// The languages in the picker's order: alphabetical by the name the list shows.
fn sorted_langs(ui: &Ui) -> Vec<crate::i18n::Lang> {
    let mut langs: Vec<_> = crate::i18n::Lang::all().collect();
    langs.sort_by_cached_key(|&l| shown_name(ui, l).to_lowercase());
    langs
}

/// The picker's tooltip for `l`: whichever of its two names the list doesn't show, if it can be drawn.
fn other_name(ui: &Ui, l: crate::i18n::Lang) -> &'static str {
    let shown = shown_name(ui, l);
    if shown == l.english() && drawable(ui, l.name()) { l.name() } else { l.english() }
}

/// Whose view of disputed borders the built-in countries and world outline show (Settings ›
/// Language): the built-in default or one of Natural Earth's points of view, downloaded when
/// chosen. Until one is chosen, a system in mainland China shows China's.
fn worldview_menu(app: &mut RustGisApp, ui: &mut Ui) {
    use crate::worldviewui::name;
    use rustgis_engine::sample::{self, Detail, View, Worldview};
    let label = match crate::worldviewui::downloading(app) {
        Some(w) => crate::i18n::fmt("{name} (downloading…)", &[("name", name(w))]),
        None => name(sample::worldview()).to_string(),
    };
    let label = format!("{}\n{label}", tl!("Worldview"));
    let desc = "Whose borders the sample countries and the basemap outline show.";
    big_form_menu(
        ui,
        app,
        "globe_view",
        &label,
        desc,
        holds_settings(move |ui, app| {
            // Looked up only while the menu is open: `auto` reads the system's time zone and locale.
            let wanted = crate::worldviewui::wanted(app);
            ui.label(egui::RichText::new(tl!("Detail")).small().weak());
            for (d, text, tip) in [
                (Detail::Simplified, tl!("Simplified"), tl!("Borders at 1:110m, a small download (about 250 KB)")),
                (
                    Detail::Original,
                    tl!("Original"),
                    tl!("Natural Earth's 1:10m borders with every island, a larger download (about 3 MB, 10 MB unpacked)"),
                ),
            ] {
                if ui.radio(wanted.detail == d, text).on_hover_text(tip).clicked() {
                    let _ = app.run("ui.worldview", json!({"detail": d.code()}));
                }
            }
            ui.separator();
            let detail = Detail::from_code(&app.ui.worldview_detail).unwrap_or_default();
            for w in Worldview::all() {
                let text = if sample::text(View::new(w, detail)).is_some() {
                    name(w).to_string()
                } else {
                    crate::i18n::fmt("{name} (download)", &[("name", name(w))])
                };
                let row = ui.radio(w == wanted.worldview, text);
                if row.clicked() {
                    let _ = app.run("ui.worldview", json!({"worldview": w.code()}));
                }
                picked(ui, &row);
                if w.built_in() {
                    ui.separator();
                }
            }
        }),
    );
}

/// The interface language picker (Settings › Language).
fn language_menu(app: &mut RustGisApp, ui: &mut Ui) {
    let current = app.chosen_lang();
    let auto = app.ui.language == crate::i18n::AUTO;
    let label = if auto {
        crate::i18n::fmt("Automatic ({kind})", &[("kind", shown_name(ui, current))])
    } else {
        shown_name(ui, current).to_string()
    };
    big_menu(ui, app, "globe_lang", &label, "Choose the interface language.", move |ui, app| {
        if choice_row(ui, auto, tl!("Automatic (system language)")).clicked() {
            let _ = app.run("ui.language", json!({"code": crate::i18n::AUTO}));
            ui.close();
        }
        ui.separator();
        for l in sorted_langs(ui) {
            let sel = !auto && l == current;
            if choice_row(ui, sel, shown_name(ui, l)).on_hover_text(other_name(ui, l)).clicked() {
                let _ = app.run("ui.language", json!({"code": l.code()}));
                ui.close();
            }
        }
    });
}

#[cfg(test)]
mod tests {
    /// The raster mask form keeps what is typed while the layer's mask stays as it was, and starts
    /// again from the mask when an undo or another command changes it (#3147).
    #[test]
    fn the_raster_mask_form_starts_again_when_the_layers_mask_changes() {
        // Layer ids are a map's own: the same id on two maps keeps two drafts.
        assert_ne!(super::raster_mask_form_id(1, 7), super::raster_mask_form_id(2, 7));
        assert_ne!(super::raster_mask_form_id(1, 7), super::raster_mask_form_id(1, 8));
        let m = |min| ValueMask { raster: "Slope".into(), min: Some(min), max: None, inside: true, feather: 5.0 };
        let (mut typed, started) = raster_mask_draft(None, Some(&m(25.0)), "Slope");
        assert_eq!((typed.min.as_str(), typed.feather.as_str()), ("25", "5"));
        typed.min = "40".into();
        let kept = Some((typed, started));
        assert_eq!(raster_mask_draft(kept.clone(), Some(&m(25.0)), "Slope").0.min, "40");
        assert_eq!(raster_mask_draft(kept.clone(), Some(&m(30.0)), "Slope").0.min, "30");
        assert_eq!(raster_mask_draft(kept, None, "Slope").0.min, "");
    }

    use super::*;
    use egui_kittest::kittest::Queryable;

    #[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
    #[test]
    fn the_desktop_layout_export_menu_opens_a_save_picker_for_png() {
        use base64::Engine;
        use egui_kittest::kittest::NodeT;

        let mut app = cities();
        app.run("layout.new", json!({"name": "Study Area", "template": "blank"})).unwrap();
        let width = app.session.project.layouts[0].width;
        app.services.path_picker = true;
        let inbox: crate::PathInbox = Default::default();
        app.services.path_inbox = Some(inbox.clone());
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let recorded = requests.clone();
        app.services.open_async = Some(Box::new(move |purpose| recorded.lock().unwrap().push(purpose.to_owned())));

        let mut h = tab_harness(app, layout_groups);
        h.get_by_role_and_label(egui::accesskit::Role::Button, "Export").click();
        h.run();
        assert!(requests.lock().unwrap().is_empty());
        assert_eq!(h.get_by_label("200 dpi").accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
        assert!(h.query_by_label("PDF…").is_some(), "PDF must show that it opens a save dialog");
        h.get_by_label("SVG…");
        h.get_by_label("96 dpi").click();
        h.run();
        assert_eq!(h.state().ui.layout_export_dpi, Some(96));
        h.get_by_label("PNG…").click();
        h.run();

        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        let (kind, rest) = requests[0].split_once(':').unwrap();
        assert_eq!(kind, "save");
        let (_, prompt) = rest.split_once(':').unwrap();
        let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(prompt).unwrap();
        let prompt: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(prompt["name"], "Study Area.png");
        assert_eq!(prompt["exts"], json!(["png"]));

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Study Area.png");
        inbox.lock().unwrap().push(crate::PickedPaths::new(requests[0].clone(), vec![path.clone()]));
        drop(requests);
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| h.state_mut().logic(ui.ctx()));
        output.textures_delta.clear();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while crate::exportjob::land(h.state_mut()) {
            assert!(std::time::Instant::now() < deadline, "the layout export did not finish");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: export completion is polled by the app frame
        }
        let pixels = image::open(&path).unwrap().width() as f64;
        assert!((pixels - width / 25.4 * 96.0).abs() <= 1.0, "{pixels} px at 96 dpi");
    }

    /// Export Map's menu writes the pixels typed, whatever the size of the view (#6409).
    #[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
    #[test]
    fn the_export_map_menu_writes_the_size_and_resolution_picked() {
        use egui_kittest::kittest::NodeT;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("map.png");
        let mut h = tab_harness(cities(), share_groups);
        let export = |h: &mut egui_kittest::Harness<'_, RustGisApp>| {
            // An export that fails must not leave the file before it to be read.
            let _ = std::fs::remove_file(&path);
            crate::dialogs::PICKED.with(|c| *c.borrow_mut() = Some(path.display().to_string()));
            h.get_by_label("PNG…").click();
            h.run();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
            while crate::exportjob::land(h.state_mut()) {
                assert!(std::time::Instant::now() < deadline, "the map export did not finish");
                std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: export completion is polled by the app frame
            }
            image::image_dimensions(&path).unwrap()
        };
        let menu = |h: &mut egui_kittest::Harness<'_, RustGisApp>| {
            h.get_by_role_and_label(egui::accesskit::Role::Button, "Export Map").click();
            h.run();
        };

        // Untouched, the menu writes what the button wrote: the view at 192 dpi.
        menu(&mut h);
        assert_eq!(h.get_by_label("192 dpi").accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
        assert_eq!(h.get_by_label("Current view").accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
        assert!(h.query_by_label("Width").is_none());
        h.get_by_label("GeoTIFF…");
        h.get_by_label("PDF…");
        let (w, height) = h.state().session.view_size;
        let view = [w, height].map(|points| (points * 2.0).round() as u32);
        assert_eq!(<[u32; 2]>::from(export(&mut h)), view);

        // Custom starts at the view's own size, and holds the pixels set at any resolution.
        menu(&mut h);
        h.get_by_label("Custom").click();
        h.run();
        assert_eq!(h.state().ui.map_export_size, Some(view));
        for (dpi, size) in [(192, [1921, 1080]), (300, [1921, 1080]), (150, [333, 777])] {
            if h.query_by_label("Custom").is_none() {
                menu(&mut h);
            }
            h.get_by_label(&format!("{dpi} dpi")).click();
            h.state_mut().ui.map_export_size = Some(size);
            h.run();
            assert_eq!(<[u32; 2]>::from(export(&mut h)), size, "{dpi} dpi");
        }

        // A side can't be set past what an export holds, so the file is never smaller than typed.
        menu(&mut h);
        h.get_by_label("96 dpi").click();
        h.run();
        h.state_mut().ui.map_export_size = Some([9000, 1]);
        h.run();
        assert_eq!(h.state().ui.map_export_size, Some([8000, 16]));
        assert_eq!(map_export_pixels(300), 50..=8192);
    }

    /// A plugin command's sign-in line says which sign-in, and where to give it when it's missing
    /// (#2378).
    #[test]
    fn login_tooltip_names_the_sign_in_and_where_to_give_it() {
        use rustgis_engine::plugins::Login;
        assert_eq!(login_text(Login::Earthdata, true), "Needs the Earthdata Login token: kept.");
        assert_eq!(
            login_text(Login::Earthdata, false),
            "Needs the Earthdata Login token, which isn't given: Home › Add › Web Data › NASA Earthaccess."
        );
        assert!(login_text(Login::Copernicus, false).ends_with("Home › Add › Web Data › Copernicus Data Space."));
        assert!(login_text(Login::Arcgis, false).ends_with("Home › Add › Add Data › From Service."));
    }

    /// The sample with Cities selected, recording the steps run from here on.
    fn cities() -> RustGisApp {
        let mut app = RustGisApp::with_sample();
        app.session.run("layer.select", &json!({"layer": "Cities"})).unwrap();
        app.ws.recording = Some(Vec::new());
        app
    }

    fn cities_masked_by_countries() -> RustGisApp {
        let mut app = cities();
        app.run("layer.mask", json!({"mask": "Countries"})).unwrap();
        app
    }

    /// One tab's groups on `app`, as the ribbon draws them.
    fn tab_harness(app: RustGisApp, tab: fn(&mut RustGisApp, &mut Ui)) -> egui_kittest::Harness<'static, RustGisApp> {
        let mut fonts = false;
        // Tall enough for the menus opened from the tab: a shorter window makes them scroll.
        let mut h = egui_kittest::Harness::builder().with_size(vec2(2400.0, 900.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                ui.horizontal(|ui| tab(app, ui));
            },
            app,
        );
        h.run();
        h
    }

    #[test]
    fn start_with_is_hidden_in_an_embedded_view() {
        let mut h = tab_harness(RustGisApp::with_sample(), settings_tab);
        assert!(h.query_by_label_contains("Start With").is_some(), "the normal app offers the startup choice");

        h.state_mut().embedded = true;
        h.run();
        assert!(h.query_by_label_contains("Start With").is_none(), "an embedded app cannot save a startup project");
        assert!(h.query_by_label_contains("Projection").is_none(), "embedded views cannot apply a startup projection");
        assert!(h.query_by_label_contains("Extent").is_none(), "embedded views cannot apply a startup extent");
        assert!(h.query_by_label_contains("Basemap").is_some(), "the basemap still applies to new maps");
    }

    #[test]
    fn start_with_explains_how_long_preferences_last() {
        let mut h = tab_harness(RustGisApp::with_sample(), settings_tab);
        h.get_by_label_contains("Start With").click();
        h.run();
        let saved = "The saved choice is the default for the next launch.";
        assert!(h.query_by_label(saved).is_some());

        h.state_mut().web_preview = true;
        h.run();
        assert!(
            h.query_by_label("Preview settings last until this page closes.").is_some(),
            "the preview explains its preference lifetime"
        );
        assert!(h.query_by_label(saved).is_none());
    }

    /// The Display Filters box is the selected layer's: its own filter, or what was typed for it,
    /// never another layer's (#5880).
    #[test]
    fn the_display_filters_box_is_the_selected_layers_own() {
        use egui::accesskit::Role;
        let select = |h: &mut egui_kittest::Harness<'static, RustGisApp>, layer: &str| {
            h.state_mut().run("layer.select", json!({"layer": layer})).unwrap();
            h.run();
        };
        let text = |h: &egui_kittest::Harness<'static, RustGisApp>| h.get_by_role(Role::TextInput).value().unwrap_or_default();
        let mut h = tab_harness(cities(), feature_style_groups);
        select(&mut h, "Countries");
        h.get_by_label("Display Filters").click();
        h.run();
        h.get_by_role(Role::TextInput).click();
        h.run();
        h.event(egui::Event::Text("pop_est > 50000000".into()));
        h.run();
        assert_eq!(text(&h), "pop_est > 50000000");

        // Another layer, with the menu as it was: nothing typed for it, and it has no filter.
        select(&mut h, "Cities");
        assert_eq!(text(&h), "");
        // Its own filter, set by a command, is shown; an undo takes it out of the box too.
        h.state_mut().run("layer.displayFilters", json!({"filters": [{"name": "Big", "where": "pop_max > 1"}]})).unwrap();
        h.run();
        assert_eq!(text(&h), "pop_max > 1");
        h.state_mut().run("edit.undo", json!({})).unwrap();
        h.run();
        assert_eq!(text(&h), "");
        // What was typed for the first is still there.
        select(&mut h, "Countries");
        assert_eq!(text(&h), "pop_est > 50000000");
        // And still there after the menu is closed and opened again, frames apart.
        h.get_by_label("Display Filters").click();
        h.run_steps(5);
        assert!(h.query_by_role(Role::TextInput).is_none(), "the menu is closed");
        h.get_by_label("Display Filters").click();
        h.run();
        assert_eq!(text(&h), "pop_est > 50000000");
    }

    /// A menu that closes on a pick marks its current choice with a dot before the label, without
    /// filling the row, and names each row as a radio button (#5286).
    #[test]
    fn a_menu_that_closes_on_a_pick_marks_its_choice_with_a_dot() {
        use egui::accesskit::{Role, Toggled};
        use egui_kittest::kittest::NodeT;
        type Case = (fn(&mut RustGisApp, &mut Ui), fn() -> RustGisApp, &'static str, &'static str, &'static str, Option<&'static str>);
        let cases: [Case; 5] = [
            (settings_tab, RustGisApp::with_sample, "Interface Scale", "100%", "110%", None),
            (view_tab, RustGisApp::with_sample, "Projection", "Web Mercator", "Robinson", None),
            (view_tab, RustGisApp::with_sample, "Weather", "None", "Haze", None),
            (feature_style_groups, cities, "Aggregation", "None", "Hexagons", None),
            (feature_style_groups, cities_masked_by_countries, "Masking", "Countries", "Lakes", Some("Polygon layer: Countries")),
        ];
        let mut wrong = Vec::new();
        for (theme, tokens) in [("light", Tokens::light()), ("dark", Tokens::dark())] {
            for (tab, app, menu, current, other, submenu) in &cases {
                let mut h = tab_harness(app(), *tab);
                crate::theme::apply(&h.ctx, &tokens, &crate::theme::Metrics::standard());
                h.run_steps(2);
                h.get_by_label_contains(menu).click();
                h.run_steps(3);
                if let Some(submenu) = submenu {
                    h.get_by_label(submenu).click();
                    h.run_steps(3);
                }
                // The pointer fills the row it is on, so that one shows that the check sees a fill.
                h.hover_at(h.get_by_label(other).rect().center());
                h.run_steps(3);
                let (on, off) = (h.get_by_label(current), h.get_by_label(other));
                let (row, off_row) = (on.rect(), off.rect());
                let shapes = crate::widgets::menu_shapes(h.output(), row.union(off_row));
                let mut check = |ok: bool, what: String| {
                    if !ok {
                        wrong.push(format!("{menu} ({theme}): {what}"));
                    }
                };
                // Any fill counts: `shapes` starts after the menu's own frame.
                let filled = |row| shapes.iter().any(|s| matches!(s, egui::Shape::Rect(r) if r.fill.a() > 0 && r.rect.intersects(row)));
                check(!filled(row), format!("\"{current}\" is filled"));
                check(filled(off_row), format!("\"{other}\", under the pointer, isn't filled"));
                let label_x = shapes.iter().find_map(|s| match s {
                    egui::Shape::Text(t) if t.galley.text() == *current && row.contains(t.pos) => Some(t.pos.x),
                    _ => None,
                });
                let dots = crate::widgets::dots_in(&shapes, row);
                let dotted = matches!((dots.as_slice(), label_x), ([(at, r)], Some(x)) if (r - 3.2).abs() < 0.01 && at.x + r < x);
                check(dotted, format!("\"{current}\" has no dot before its label at {label_x:?}: {dots:?}"));
                let dots = crate::widgets::dots_in(&shapes, off_row);
                check(dots.is_empty(), format!("\"{other}\" has {dots:?}"));
                for (node, state) in [(&on, Toggled::True), (&off, Toggled::False)] {
                    let node = node.accesskit_node();
                    let said = (node.role(), node.toggled());
                    check(said == (Role::RadioButton, Some(state)), format!("{:?} is said as {said:?}", node.label()));
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// The Illumination menu marks the time that is on: one of today's rows only when it is that
    /// very moment, and any other time, such as the one Now kept, in a row of its own with its date.
    #[test]
    fn the_illumination_menu_marks_the_time_that_is_on() {
        use egui::accesskit::{Role, Toggled};
        use egui_kittest::kittest::NodeT;
        let marked = |h: &mut egui_kittest::Harness<'static, RustGisApp>| -> Vec<String> {
            h.get_by_label_contains("Illumination").click();
            h.run_steps(3);
            assert!(h.query_by_label("18:00 UTC").is_some(), "the menu is open");
            let on = h.query_all_by_role(Role::RadioButton).filter(|n| n.accesskit_node().toggled() == Some(Toggled::True));
            on.filter_map(|n| n.accesskit_node().label()).collect()
        };
        let mut h = tab_harness(RustGisApp::with_sample(), view_tab);
        assert_eq!(marked(&mut h), ["Off"]);
        let today = || web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).unwrap().as_secs() / 86_400;
        let picked = loop {
            let day = today();
            h.get_by_label("12:00 UTC").click();
            h.run_steps(3);
            let rows = marked(&mut h);
            // Past midnight UTC the noon picked is yesterday's: pick today's.
            if today() == day {
                break rows;
            }
        };
        assert_eq!(picked, ["12:00 UTC"], "the row just picked");

        for (time, row) in [
            (json!(null), "Off"),
            // Noon on another day is not today's noon: the sun is elsewhere.
            (json!(1_750_507_200), "2025-06-21 12:00 UTC"),
            (json!(-30), "1969-12-31 23:59 UTC"),
        ] {
            let mut app = RustGisApp::with_sample();
            app.session.run("map.effects", &json!({"sunTime": time})).unwrap();
            assert_eq!(marked(&mut tab_harness(app, view_tab)), [row], "sunTime {time}");
        }

        let mut app = RustGisApp::with_sample();
        app.session.run("map.effects", &json!({"sunTime": "now"})).unwrap();
        let (date, time) = rustgis_engine::map::graphics::civil(app.session.map().view.effects.sun_time.unwrap() as u64);
        assert_eq!(marked(&mut tab_harness(app, view_tab)), [format!("{date} {time} UTC")], "the moment Now kept");

        // A time past what a date can count to says so, and shows no other date.
        for time in [1e300, -1e300, 9_223_372_036_854_775_808.0] {
            let mut app = RustGisApp::with_sample();
            app.session.run("map.effects", &json!({"sunTime": time})).unwrap();
            assert_eq!(marked(&mut tab_harness(app, view_tab)), ["Time out of range"], "sunTime {time}");
        }
    }

    /// The role, state and number of dots in one row of Primary Symbology, after opening its
    /// submenu if it has one.
    fn primary_symbology_choice(
        app: RustGisApp,
        submenu: Option<&str>,
        label: &str,
    ) -> (egui::accesskit::Role, Option<egui::accesskit::Toggled>, usize) {
        use egui_kittest::kittest::NodeT;
        let mut h = tab_harness(app, feature_style_groups);
        h.get_by_label_contains("Primary").click();
        h.run();
        if let Some(submenu) = submenu {
            h.get_by_label(submenu).hover();
            h.run_steps(3);
        }
        let row = h.get_by_label(label);
        let node = row.accesskit_node();
        let state = (node.role(), node.toggled());
        let rect = row.rect();
        let shapes = crate::widgets::menu_shapes(h.output(), rect);
        (state.0, state.1, crate::widgets::dots_in(&shapes, rect).len())
    }

    /// Primary Symbology marks Single Symbol as the current renderer (#5345).
    #[test]
    fn primary_symbology_marks_single_symbol() {
        use egui::accesskit::{Role, Toggled};
        let mut app = cities();
        app.run("layer.symbology", json!({"type": "single"})).unwrap();
        assert_eq!(primary_symbology_choice(app, None, "Single Symbol"), (Role::RadioButton, Some(Toggled::True), 1));
    }

    /// Primary Symbology marks the active field only in its own renderer's submenu across
    /// Unique Values, Graduated Colors and Proportional Symbols (#5345).
    #[test]
    fn primary_symbology_marks_only_the_active_renderer_and_field() {
        use egui::accesskit::{Role, Toggled};
        let cases = [("unique", "Unique Values"), ("graduated", "Graduated Colors"), ("proportional", "Proportional Symbols")];
        for (ty, active_submenu) in cases {
            let mut app = cities();
            app.run("layer.symbology", json!({"type": ty, "field": "pop_max"})).unwrap();
            assert_eq!(primary_symbology_choice(app, None, "Single Symbol"), (Role::RadioButton, Some(Toggled::False), 0));
            for (_, submenu) in cases {
                let mut app = cities();
                app.run("layer.symbology", json!({"type": ty, "field": "pop_max"})).unwrap();
                let expected = if submenu == active_submenu {
                    (Role::RadioButton, Some(Toggled::True), 1)
                } else {
                    (Role::RadioButton, Some(Toggled::False), 0)
                };
                assert_eq!(primary_symbology_choice(app, Some(submenu), "pop_max"), expected, "type={ty} submenu={submenu}",);
            }
            if ty == "unique" {
                let mut app = cities();
                app.run("layer.symbology", json!({"type": ty, "field": "pop_max"})).unwrap();
                assert_eq!(primary_symbology_choice(app, Some("Unique Values"), "name"), (Role::RadioButton, Some(Toggled::False), 0),);
            }
        }
    }

    /// Another field under Graduated Colors keeps the method and class count.
    #[test]
    fn primary_symbology_keeps_the_graduated_method_and_classes() {
        let mut app = RustGisApp::with_sample();
        app.run("layer.select", json!({"layer": "Countries"})).unwrap();
        app.run("layer.symbology", json!({"type": "graduated", "field": "pop_est", "method": "quantile", "classes": 7})).unwrap();
        let mut h = tab_harness(app, feature_style_groups);
        let mark = h.state().session.notice_mark();
        h.get_by_label_contains("Primary").click();
        h.run();
        h.get_by_label("Graduated Colors").hover();
        h.run_steps(3);
        h.get_by_label("gdp_md").click();
        h.run_steps(3);
        let renderer = &h.state().session.map().layer_by_name("Countries").unwrap().renderer;
        assert_eq!((renderer.field(), renderer.classes_asked()), (Some("gdp_md"), 7));
        assert!(matches!(renderer, Renderer::Graduated { method: rustgis_engine::map::ClassMethod::Quantile, .. }), "{renderer:?}");
        assert!(h.state().session.notices_since(mark).is_empty());

        let mut app = RustGisApp::with_sample();
        app.run("layer.select", json!({"layer": "Countries"})).unwrap();
        app.run("layer.symbology", json!({"type": "graduated", "field": "pop_est", "method": "quantile", "classes": 12})).unwrap();
        let id = app.session.map().layer_by_name("Countries").unwrap().id;
        let Renderer::Graduated { classes, .. } = &mut app.session.map_mut().layer_mut(id).unwrap().renderer else {
            panic!("graduated renderer expected");
        };
        *classes = 20;
        let mut h = tab_harness(app, feature_style_groups);
        let mark = h.state().session.notice_mark();
        h.get_by_label_contains("Primary").click();
        h.run();
        h.get_by_label("Graduated Colors").hover();
        h.run_steps(3);
        h.get_by_label("gdp_md").click();
        h.run_steps(3);
        let renderer = &h.state().session.map().layer_by_name("Countries").unwrap().renderer;
        assert_eq!((renderer.field(), renderer.classes_asked()), (Some("gdp_md"), 12));
        assert!(matches!(renderer, Renderer::Graduated { method: rustgis_engine::map::ClassMethod::Quantile, .. }), "{renderer:?}");
        let notices = h.state().session.notices_since(mark);
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert_eq!(notices[0].text, "Countries: its style's 20 classes were asked for as 12, the most Graduated Colors takes");
    }

    /// Unique Values by an expression has no current field even though its renderer keeps the
    /// field used before (#5345).
    #[test]
    fn primary_symbology_marks_no_field_for_unique_values_by_expression() {
        use egui::accesskit::{Role, Toggled};
        let mut app = cities();
        app.run("layer.symbology", json!({"type": "unique", "field": "name"})).unwrap();
        app.run("layer.symbology", json!({"type": "unique", "expression": "name || '!'"})).unwrap();
        let renderer = &app.session.map().layer_by_name("Cities").unwrap().renderer;
        assert!(matches!(renderer, Renderer::Unique { field, expression: Some(_), .. } if field == "name"));
        assert_eq!(renderer.field(), None);
        assert_eq!(primary_symbology_choice(app, Some("Unique Values"), "name"), (Role::RadioButton, Some(Toggled::False), 0));
    }

    /// Settings' long Worldview menu uses the ribbon menu's solid scroll bar, and a press on that
    /// bar scrolls without closing the menu (#5274).
    #[test]
    fn the_worldview_menu_stays_open_on_its_scroll_bar() {
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1024.0, 768.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                ui.horizontal(|ui| settings_tab(app, ui));
            },
            RustGisApp::with_sample(),
        );
        h.run_steps(2);
        let opener = h.get_by_label_contains("Worldview").rect();
        h.get_by_label_contains("Worldview").click();
        // Laid out once to measure the complete menu, then scrolled by `show_menu`.
        h.run_steps(4);
        // A kept or process-installed view drops "(download)". These exact matches cannot find
        // the opener, whose full label also includes "Worldview" above the worldview name.
        let vietnam =
            h.query_by_label("Vietnam").or_else(|| h.query_by_label("Vietnam (download)")).expect("the complete Worldview menu is open");
        let china =
            h.query_by_label("China").or_else(|| h.query_by_label("China (download)")).expect("China is a row in the open Worldview menu");

        let room = (h.ctx.content_rect().bottom() - opener.bottom() - 24.0).max(120.0);
        let body_height = vietnam.rect().bottom() - h.get_by_label("Detail").rect().top();
        assert!(body_height > room, "the Worldview menu needs its scroll bar: {body_height} > {room}");

        // `show_menu` uses egui's solid scroll style, whose bar is in its own gutter beside the
        // rows. Seven points right of a full-width row is in that gutter, not on the row.
        let row = china.rect();
        let bar = pos2(row.max.x + 7.0, row.center().y);
        assert!(bar.x > row.right() && h.ctx.content_rect().contains(bar), "the press is beside the row and inside the window: {bar:?}");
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
        assert!(
            h.query_by_label("Vietnam").is_some() || h.query_by_label("Vietnam (download)").is_some(),
            "a press on the Worldview menu's scroll bar keeps it open"
        );
    }

    /// The Style tab's marker Size box takes the 1 to 80 points `layer.marker` takes. Stopping at
    /// 60, it pulled a size of 80 back to 60 as soon as the tab was shown, without a word (#4207).
    #[test]
    fn the_style_tab_keeps_a_marker_size_up_to_80() {
        use rustgis_engine::map::symbology::MAX_MARKER_SIZE;
        let mut app = cities();
        app.run("layer.symbology", json!({"layer": "Cities", "type": "single"})).unwrap();
        app.run("layer.marker", json!({"layer": "Cities", "size": MAX_MARKER_SIZE})).unwrap();
        let mut h = tab_harness(app, style_tab);
        h.run_steps(3);
        let size = h.state().session.map().layer_by_name("Cities").unwrap().renderer.base_symbol().size;
        assert_eq!(size, MAX_MARKER_SIZE);
    }

    /// The tab strip's tool indicator is a button named with its text, which stops the tool; with
    /// the Explore tool there is none.
    #[test]
    fn the_tool_indicator_is_a_named_button_that_stops_the_tool() {
        use egui::accesskit::Role;
        const LABEL: &str = "Measure Distance tool active · Esc to stop";
        let strip: fn(&mut RustGisApp, &mut Ui) = |app, ui| tab_strip(app, ui, &Tokens::light());
        let mut h = tab_harness(RustGisApp::with_sample(), strip);
        assert_eq!(h.state().session.tool, Tool::Explore);
        assert!(h.query_by_label_contains("tool active").is_none());
        h.state_mut().session.tool = Tool::Measure;
        h.state_mut().map.add_sketch_point_for_tests(Default::default());
        // The strip scrolls to the active tab again as its room changes, for a few frames.
        h.run_steps(8);
        h.get_by_role_and_label(Role::Button, LABEL).click();
        h.run_steps(8);
        assert_eq!(h.state().session.tool, Tool::Explore);
        assert_eq!(h.state().map.sketch_len(), 0);
        assert!(h.query_by_label(LABEL).is_none());
    }

    /// In a right-to-left language the indicator is painted in display form, and named in logical
    /// order, so its Latin runs aren't read backwards.
    #[test]
    fn the_tool_indicator_is_named_in_logical_order() {
        let previous = crate::i18n::current();
        crate::i18n::set_current(crate::i18n::lang_from_tag("fa").unwrap());
        let mut app = RustGisApp::with_sample();
        app.session.tool = Tool::Measure;
        // This test checks accessibility labels and works on runners without Persian fonts.
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().allow_missing_glyphs().with_size(vec2(2400.0, 300.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                ui.horizontal(|ui| tab_strip(app, ui, &Tokens::light()));
            },
            app,
        );
        h.run_steps(8);
        let name = crate::i18n::fmt_raw("{tool} tool active · Esc to stop", &[("tool", tl_raw!(Tool::Measure.label()))]);
        let shown = crate::i18n::fmt("{tool} tool active · Esc to stop", &[("tool", tl_raw!(Tool::Measure.label()))]);
        let found = h.query_by_role_and_label(egui::accesskit::Role::Button, &name).is_some();
        crate::i18n::set_current(previous);
        assert!(name.contains("Esc") && name != shown, "the display form reverses the Latin run");
        assert!(found, "no button named {name:?}");
    }

    /// The Project button at the left of the tab strip is named, and opens the backstage.
    #[test]
    fn the_project_button_is_named_and_opens_the_backstage() {
        use egui::accesskit::Role;
        let strip: fn(&mut RustGisApp, &mut Ui) = |app, ui| tab_strip(app, ui, &Tokens::light());
        let mut h = tab_harness(RustGisApp::with_sample(), strip);
        h.run_steps(8);
        assert!(!h.state().ui.backstage);
        h.get_by_role_and_label(Role::Button, "Project").click();
        h.run_steps(8);
        assert!(h.state().ui.backstage);
    }

    /// The button at the right of the tab strip is named for what it does in the ribbon's state,
    /// without the shortcut its tooltip adds.
    #[test]
    fn the_collapse_button_is_named_for_its_state_and_toggles_the_ribbon() {
        use egui::accesskit::Role;
        const COLLAPSE: &str = "Collapse the ribbon";
        const EXPAND: &str = "Expand the ribbon";
        let strip: fn(&mut RustGisApp, &mut Ui) = |app, ui| tab_strip(app, ui, &Tokens::light());
        let mut h = tab_harness(RustGisApp::with_sample(), strip);
        h.run_steps(8);
        assert!(!h.state().ui.ribbon_minimized);
        assert!(h.query_by_label(EXPAND).is_none());
        h.get_by_role_and_label(Role::Button, COLLAPSE).click();
        h.run_steps(8);
        assert!(h.state().ui.ribbon_minimized);
        assert!(h.query_by_label(COLLAPSE).is_none());
        h.get_by_role_and_label(Role::Button, EXPAND).click();
        h.run_steps(8);
        assert!(!h.state().ui.ribbon_minimized);
    }

    /// Insert › Grid turns every grid of the frame off, not only the first (#4019).
    #[test]
    fn the_grid_button_turns_every_grid_off() {
        let mut app = RustGisApp::with_sample();
        app.run("layout.new", json!({"name": "Grids"})).unwrap();
        let li = app.session.active_layout.unwrap();
        let frame = app.session.project.layouts[li].first_frame().unwrap();
        app.run("layout.update", json!({"element": frame, "grid": {"step": 40}})).unwrap();
        app.run("layout.update", json!({"element": frame, "grid": {"index": 1, "step": 20}})).unwrap();
        let mut h = tab_harness(app, layout_groups);
        h.run_steps(3);
        h.get_by_label("Grid").click();
        h.run();
        let left = h.state().session.project.layouts[li].element(frame).unwrap().kind.grid_list().count();
        assert_eq!(left, 0);
    }

    /// Insert › Grid on a locked frame leaves its grids and says why (#536, #4019).
    #[test]
    fn the_grid_button_says_why_a_locked_frame_keeps_its_grids() {
        let mut app = RustGisApp::with_sample();
        app.run("layout.new", json!({"name": "Grids"})).unwrap();
        let li = app.session.active_layout.unwrap();
        let frame = app.session.project.layouts[li].first_frame().unwrap();
        app.run("layout.update", json!({"element": frame, "grid": {"step": 40}})).unwrap();
        app.run("layout.update", json!({"element": frame, "locked": true})).unwrap();
        let mark = app.session.notice_mark();
        let mut h = tab_harness(app, layout_groups);
        h.run_steps(3);
        h.get_by_label("Grid").click();
        h.run();
        let held = h.state().session.project.layouts[li].element(frame).unwrap().kind.grid_list().count();
        assert_eq!(held, 1);
        assert_eq!(h.state().session.notices_since(mark).iter().filter(|n| n.error).count(), 1);
    }

    /// View › Scene › Terrain: its menu sets the exaggeration and the block diagram, each control
    /// sending only its own key, so the others stay as they were.
    #[test]
    fn the_terrain_menu_sets_the_exaggeration_and_the_block() {
        let mut app = RustGisApp::with_sample();
        app.session.view_size = (800.0, 600.0);
        app.run("map.terrain", json!({"tiles": "https://example.com/{z}/{x}/{y}.png", "exaggeration": 2})).unwrap();
        let mut h = tab_harness(app, view_tab);
        let terrain = |h: &egui_kittest::Harness<'static, RustGisApp>| h.state().session.map().view.terrain.clone().unwrap();
        h.get_by_label("Terrain options").click();
        h.run();
        h.get_by_label("Block Diagram").click();
        h.run();
        let (t, v) = (terrain(&h), h.state().session.map().camera.extent(800.0, 600.0));
        assert_eq!(t.exaggeration, 2.0, "the exaggeration is kept");
        let b = t.block.expect("a block, cut to the view over elevation tiles");
        assert_eq!(b.extent, Some([v.min_x, v.min_y, v.max_x, v.max_y]));
        assert_eq!(b.depth, None);
        // Unset, Set gives the least depth; Default puts it back; the extent stays.
        h.get_by_label("Set").click();
        h.run();
        assert_eq!(terrain(&h).block.unwrap().depth, Some(rustgis_engine::map::view::BLOCK_MIN_DEPTH));
        h.get_by_label("Default").click();
        h.run();
        let b = terrain(&h).block.unwrap();
        assert_eq!((b.depth, b.extent.is_some()), (None, true));
        // Off again: the block goes, the exaggeration stays.
        h.get_by_label("Block Diagram").click();
        h.run();
        let t = terrain(&h);
        assert!(t.block.is_none());
        assert_eq!(t.exaggeration, 2.0);
    }

    /// The view's box for a block: none where the engine would refuse it.
    #[test]
    fn the_view_box_of_a_block_is_none_where_the_engine_refuses_it() {
        use rustgis_engine::geom::{Coord, MERCATOR_R};
        let world = MERCATOR_R * std::f64::consts::PI;
        let mut app = RustGisApp::with_sample();
        let mut at = |x: f64, res: f64| {
            app.session.map_mut().camera = rustgis_engine::map::Camera::new(Coord::new(x, 0.0), res);
            block_view_box(app.session.map(), (800.0, 600.0))
        };
        assert!(at(0.0, 100.0).is_some_and(|b| b[0] < b[2]), "an ordinary view");
        assert_eq!(at(1.5 * world, 100.0), None, "wholly past the antimeridian");
        assert_eq!(at(0.0, 1e-4), None, "under the least side");
    }

    /// A track click and typed number in Postprocessing keep the menu open (#5260).
    #[test]
    fn postprocessing_menu_controls_stay_open() {
        use egui::accesskit::Role;

        let mut h = tab_harness(RustGisApp::with_sample(), view_tab);
        h.get_by_label("Postprocessing").click();
        h.run_steps(2);
        let track = h.query_all_by_role(Role::Slider).next().unwrap().rect();
        let at = pos2(track.left() + track.width() * 0.75, track.center().y);
        tap_at(&mut h, at, true, false);
        assert!(h.query_by_label("Reset Effects").is_some(), "clicking the brightness track keeps the menu open");
        assert!(h.state().session.map().view.effects.brightness > 0.0, "the track click changes brightness");

        let at = h.query_all_by_role(Role::SpinButton).next().unwrap().rect().center();
        tap_at(&mut h, at, true, false);
        assert!(h.query_by_label("Reset Effects").is_some(), "clicking the brightness number keeps the menu open");
        let before = h.state().session.map().view.effects.brightness;
        h.event(egui::Event::Text("25".into()));
        h.run();
        assert_eq!(h.state().session.map().view.effects.brightness, before, "typing alone does not commit the value");
        h.key_press(egui::Key::Enter);
        h.run_steps(2);
        assert_eq!(h.state().session.map().view.effects.brightness, 25.0);
        assert!(h.query_by_label("Reset Effects").is_some(), "Enter commits without closing the menu");

        h.get_by_label("Reset Effects").click();
        h.run_steps(2);
        assert_eq!(h.state().session.map().view.effects.brightness, 0.0);
        assert!(h.query_by_label("Reset Effects").is_none(), "the reset command closes the menu");
        h.get_by_label("Postprocessing").click();
        h.run_steps(2);
        h.key_press(egui::Key::Escape);
        h.run_steps(2);
        assert!(h.query_by_label("Reset Effects").is_none(), "Escape closes the menu");
    }

    /// The terrain menu's numbers: a typed number is set on Enter, not on each key, and an arrow key
    /// at the top of the range sends no value past it (the engine would refuse it with a notice).
    #[test]
    fn the_terrain_menus_numbers_are_set_on_enter_and_stay_in_range() {
        let mut app = RustGisApp::with_sample();
        app.run("map.terrain", json!({"tiles": "https://example.com/{z}/{x}/{y}.png", "exaggeration": 2})).unwrap();
        let mut h = tab_harness(app, view_tab);
        h.get_by_label("Terrain options").click();
        h.run();
        let now = |h: &egui_kittest::Harness<'static, RustGisApp>| h.state().session.map().view.terrain.clone().unwrap().exaggeration;
        h.get_by_role_and_label(egui::accesskit::Role::SpinButton, "Exaggeration").focus();
        h.run();
        h.event(egui::Event::Text("10".into()));
        h.run();
        assert_eq!(now(&h), 2.0, "nothing is set while typing");
        h.key_press(egui::Key::Enter);
        h.run();
        assert_eq!(now(&h), 10.0);
        h.state_mut().run("map.terrain", json!({"exaggeration": 20})).unwrap();
        h.run();
        let mark = h.state().session.notice_mark();
        h.get_by_role_and_label(egui::accesskit::Role::SpinButton, "Exaggeration").focus();
        h.run();
        h.key_press(egui::Key::ArrowUp);
        h.run();
        assert_eq!(now(&h), 20.0);
        assert_eq!(h.state().session.notices_since(mark).iter().filter(|n| n.error).count(), 0);
    }

    /// A depth typed but not entered, then Block Diagram turned off: the block stays off (the typed
    /// number, set as the field loses the focus, must not make a new block from the old snapshot).
    #[test]
    fn turning_the_block_off_drops_a_depth_typed_but_not_entered() {
        let mut app = RustGisApp::with_sample();
        app.session.view_size = (800.0, 600.0);
        let block = json!({"extent": [-8412303, 692092, -8403954, 697691], "depth": 100});
        app.run("map.terrain", json!({"tiles": "https://example.com/{z}/{x}/{y}.png", "block": block})).unwrap();
        let mut h = tab_harness(app, view_tab);
        h.get_by_label("Terrain options").click();
        h.run();
        h.get_by_role_and_label(egui::accesskit::Role::SpinButton, "Depth").focus();
        h.run();
        h.event(egui::Event::Text("400".into()));
        h.run();
        let mark = h.state().session.notice_mark();
        h.get_by_label("Block Diagram").click();
        h.run();
        h.run();
        assert!(h.state().session.map().view.terrain.as_ref().unwrap().block.is_none(), "the block stays off");
        assert_eq!(h.state().session.notices_since(mark).iter().filter(|n| n.error).count(), 0);
    }

    /// The Wall Color picker is drawn in the Terrain menu, not as a popup of its own, which would
    /// close the menu it came from (#4636).
    #[test]
    fn the_wall_colour_picker_is_drawn_in_the_terrain_menu() {
        let mut app = RustGisApp::with_sample();
        app.session.view_size = (800.0, 600.0);
        app.run(
            "map.terrain",
            json!({"tiles": "https://example.com/{z}/{x}/{y}.png", "block": {"extent": [-8412303, 692092, -8403954, 697691]}}),
        )
        .unwrap();
        let mut h = tab_harness(app, view_tab);
        h.get_by_label("Terrain options").click();
        h.run();
        assert!(h.query_by_label("Wall Color").is_some());
        // The picker has no label or hex field to find (egui draws only its swatch and sliders), so press down
        // the column under the "Wall Color" row until one press picks a colour: none does if the picker is not
        // drawn there, whatever the rows' spacing.
        let walls =
            |h: &egui_kittest::Harness<'_, RustGisApp>| h.state().session.map().view.terrain.clone().unwrap().block.unwrap().walls.hex();
        let before = walls(&h);
        let row = h.get_by_label("Wall Color").rect();
        let mut picked = false;
        for dy in (4..300).step_by(8) {
            let at = row.left_bottom() + egui::vec2(40.0, dy as f32);
            h.hover_at(at);
            h.run();
            for pressed in [true, false] {
                h.event(egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                });
                h.run();
            }
            h.run();
            if walls(&h) != before {
                picked = true;
                break;
            }
        }
        assert!(picked, "a press in the picker sends the walls' colour");
        assert!(h.query_by_label("Wall Color").is_some(), "and the menu stays open");
    }

    /// A new wall colour keeps the layer that colours the walls (a plain colour would take it off).
    #[test]
    fn a_wall_colour_from_the_terrain_menu_keeps_the_walls_layer() {
        let mut app = RustGisApp::with_sample();
        let lakes = app.session.map().layers.iter().find(|l| l.name.contains("Lakes")).map(|l| l.name.clone()).unwrap();
        let block = json!({"extent": [-8412303, 692092, -8403954, 697691], "walls": {"color": "#112233", "layer": lakes}});
        app.run("map.terrain", json!({"tiles": "https://example.com/{z}/{x}/{y}.png", "block": block})).unwrap();
        app.run("map.terrain", wall_color_params(rustgis_engine::map::Rgba::rgb(0xAA, 0xBB, 0xCC))).unwrap();
        let b = app.session.map().view.terrain.clone().unwrap().block.unwrap();
        assert_eq!((b.walls.hex(), b.walls_layer), ("#AABBCC".to_string(), Some(lakes)));
    }

    /// A window wider than the zoomed-out world: the block cut to the view stays inside the world,
    /// which the engine would refuse a box past.
    #[test]
    fn the_terrain_menu_cuts_the_block_to_a_view_inside_the_world() {
        let mut app = RustGisApp::with_sample();
        app.session.view_size = (4.0e6, 600.0);
        app.session.map_mut().camera = rustgis_engine::map::Camera::new(rustgis_engine::geom::Coord::new(0.0, 0.0), 100.0);
        app.run("map.terrain", json!({"tiles": "https://example.com/{z}/{x}/{y}.png"})).unwrap();
        let mut h = tab_harness(app, view_tab);
        h.get_by_label("Terrain options").click();
        h.run();
        h.get_by_label("Block Diagram").click();
        h.run();
        let world = rustgis_engine::geom::MERCATOR_R * std::f64::consts::PI;
        let t = h.state().session.map().view.terrain.clone().unwrap();
        let [x0, _, x1, _] = t.block.expect("a block, with no refusal").extent.unwrap();
        assert_eq!((x0, x1), (-world, world));
    }

    /// Over a DEM, "Current map view" is offered only where the view overlaps the DEM's footprint: the
    /// engine refuses a box off it and puts the terrain back (#4636).
    #[test]
    fn the_terrain_menu_offers_the_view_only_where_it_overlaps_the_dem() {
        use egui_kittest::kittest::NodeT;
        let grid = "bmNvbHMgMgpucm93cyAyCnhsbGNvcm5lciAwCnlsbGNvcm5lciAwCmNlbGxzaXplIDEKTk9EQVRBX3ZhbHVlIC05OTk5CjEgMgozIDQK";
        let mut enabled = Vec::new();
        for over_the_dem in [true, false] {
            let mut app = RustGisApp::with_sample();
            app.session.view_size = (800.0, 600.0);
            app.session.run("layer.addDataBytes", &json!({"fileName": "grid.asc", "data": grid})).unwrap();
            let dem = app.session.map().layers.iter().find(|l| l.raster.is_some()).map(|l| l.name.clone()).unwrap();
            app.run("map.terrain", json!({"layer": dem, "block": true})).unwrap();
            let raster = app
                .session
                .map()
                .layer_by_name(&dem)
                .and_then(|l| l.raster.as_ref())
                .and_then(|r| r.preview_ok("test fixture").cloned())
                .unwrap();
            let [x0, y0, x1, y1] = rustgis_engine::render::terrain::raster_footprint(&raster).expect("a footprint");
            let at = if over_the_dem {
                rustgis_engine::geom::Coord::new((x0 + x1) / 2.0, (y0 + y1) / 2.0)
            } else {
                rustgis_engine::geom::Coord::new(x1 + 5.0e6, y1 + 5.0e6)
            };
            app.session.map_mut().camera = rustgis_engine::map::Camera::new(at, 1000.0);
            let mut h = tab_harness(app, view_tab);
            h.get_by_label("Terrain options").click();
            h.run();
            enabled.push(!h.get_by_label("Current map view").accesskit_node().is_disabled());
        }
        assert_eq!(enabled, [true, false]);
    }

    /// A pick leaves a menu that holds several settings open: Graticule's, Page Size's, Worldview's
    /// (#5298) and a feature layer's Layer Blend, which holds Feature Blend too (#2521). A click outside still closes it.
    #[test]
    fn menus_that_hold_several_settings_stay_open_on_a_pick() {
        use egui::accesskit::{Role, Toggled};
        use egui_kittest::kittest::NodeT;
        use rustgis_engine::map::graticule::GraticuleType;
        let &(_, name, w, height) = rustgis_engine::map::layout::PAGES.iter().find(|p| p.0 == "a3").unwrap();
        let a3 = page_label(name, w, height);
        let paged = || {
            let mut app = RustGisApp::with_sample();
            app.run("layout.new", json!({"name": "Figures"})).unwrap();
            app
        };
        let detailed = || {
            let mut app = RustGisApp::with_sample();
            // Not the default, so that picking Simplified changes it.
            app.ui.worldview_detail = "original".into();
            app
        };
        type Case<'a> = (fn(&mut RustGisApp, &mut Ui), fn() -> RustGisApp, &'a str, Vec<&'a str>);
        let cases: [Case; 4] = [
            (feature_style_groups, cities, "Layer Blend", vec!["Multiply", "Additive"]),
            (view_tab, RustGisApp::with_sample, "Graticule options", vec!["Measured Grid", "UTM Zones"]),
            (layout_groups, paged, "Page Size", vec![&a3, "Portrait", "Landscape"]),
            // Built-in choices only: any other worldview starts a download.
            (settings_tab, detailed, "Worldview", vec!["Simplified", "Default"]),
        ];
        let mut wrong = Vec::new();
        for (tab, app, menu, picks) in cases {
            let mut h = tab_harness(app(), tab);
            h.get_by_label_contains(menu).click();
            h.run();
            for pick in picks {
                h.get_by_label(pick).click();
                h.run();
                let Some(row) = h.query_by_label(pick) else {
                    wrong.push(format!("{menu}: picking \"{pick}\" closed it"));
                    break;
                };
                // A menu that stays open marks its current choice with a radio button.
                let node = row.accesskit_node();
                let said = (node.role(), node.toggled());
                if !["Portrait", "Landscape"].contains(&pick) && said != (Role::RadioButton, Some(Toggled::True)) {
                    wrong.push(format!("{menu}: \"{pick}\" is said as {said:?}"));
                }
                let (session, ui) = (&h.state().session, &h.state().ui);
                let page = session.active_layout.map(|i| (session.project.layouts[i].width, session.project.layouts[i].height));
                let applied = match pick {
                    "Multiply" | "Additive" => session.map().layers.iter().any(|l| l.blend.label() == pick),
                    "Measured Grid" => session.map().graticule_type == GraticuleType::Measured,
                    "UTM Zones" => session.map().graticule_type == GraticuleType::Utm,
                    "Portrait" => page.is_some_and(|(w, h)| h > w),
                    "Landscape" => page.is_some_and(|(w, h)| w > h),
                    "Simplified" => ui.worldview_detail == "simplified",
                    "Default" => ui.worldview == rustgis_engine::sample::Worldview::default().code(),
                    _ if pick == a3 => page.is_some_and(|(w, h)| (w.min(h) - 297.0).abs() < 0.5 && (w.max(h) - 420.0).abs() < 0.5),
                    _ => false,
                };
                if !applied {
                    wrong.push(format!("{menu}: \"{pick}\" wasn't applied"));
                }
            }
            let outside = h.ctx.content_rect().max - vec2(2.0, 2.0);
            tap_at(&mut h, outside, true, false);
            if egui::Popup::is_any_open(&h.ctx) {
                wrong.push(format!("{menu}: a click outside leaves it open"));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// View › Display › Graticule: the button shows or hides it, its menu picks the type (and shows
    /// it), and the measured grid's coordinate system typed there is used, or refused with a
    /// notice and nothing changed.
    #[test]
    fn the_graticule_menu_picks_its_type_and_the_measured_grids_system() {
        use rustgis_engine::map::graticule::GraticuleType;
        let mut h = tab_harness(RustGisApp::with_sample(), view_tab);
        let on = h.state().session.map().graticule;
        h.get_by_label("Graticule").click();
        h.run();
        assert_eq!(h.state().session.map().graticule, !on);
        h.get_by_label("Graticule options").click();
        h.run();
        h.get_by_label("UTM Zones").click();
        h.run();
        assert!(h.state().session.map().graticule && h.state().session.map().graticule_type == GraticuleType::Utm);
        h.get_by_label("MGRS").click();
        h.run();
        assert!(h.state().session.map().graticule && h.state().session.map().graticule_type == GraticuleType::Mgrs);
        // A system typed as an EPSG code: clicking into the field keeps the menu open.
        h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Measured grid's coordinate system").click();
        h.run();
        h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Measured grid's coordinate system").type_text("2056");
        h.run();
        assert_eq!(h.state().ui.graticule_crs_input, "2056", "typed into the open menu");
        h.get_by_label("Use System").click();
        h.run();
        let m = h.state().session.map();
        assert_eq!((m.graticule_type, m.graticule_crs.as_deref()), (GraticuleType::Measured, Some("EPSG:2056")));
        assert!(h.state().ui.graticule_crs_input.is_empty());
        // A geographic one: refused, said, and nothing changed.
        let said = h.state().session.notices.len();
        h.state_mut().ui.graticule_crs_input = "4326".into();
        h.get_by_label("Graticule options").click();
        h.run();
        h.get_by_label("Use System").click();
        h.run();
        assert_eq!(h.state().session.map().graticule_crs.as_deref(), Some("EPSG:2056"));
        assert!(
            h.state().session.notices[said..].iter().any(|n| n.text.contains("is geographic")),
            "{:?}",
            h.state().session.notices.last()
        );
        // Found by name in the open menu: a click on the row uses it and remembers it.
        // (The menu is still open: a refused system leaves it so.)
        h.state_mut().ui.graticule_crs_input.clear();
        let field = || egui::accesskit::Role::TextInput;
        h.get_by_role_and_label(field(), "Measured grid's coordinate system").click();
        h.run();
        h.get_by_role_and_label(field(), "Measured grid's coordinate system").type_text("utm 33n");
        h.run();
        h.get_by_label_contains("WGS 84 / UTM zone 33N").click();
        h.run();
        assert_eq!(h.state().session.map().graticule_crs.as_deref(), Some("EPSG:32633"));
        assert_eq!(h.state().ui.recent_crs.first().map(String::as_str), Some("EPSG:32633"));
    }

    /// View › Display › Graticule's menu: "Draw on top of layers" puts the lines over the layers
    /// and back, without showing or hiding the grid; "Default" is offered only once a color is set,
    /// and takes the grid back to the basemap's.
    #[test]
    fn the_graticule_menu_draws_it_on_top_and_resets_its_color() {
        use egui_kittest::kittest::NodeT;
        let mut h = tab_harness(RustGisApp::with_sample(), view_tab);
        let on = h.state().session.map().graticule;
        assert!(!h.state().session.map().graticule_on_top);
        h.get_by_label("Graticule options").click();
        h.run();
        assert!(h.get_by_label("Default").accesskit_node().is_disabled(), "no color set yet");
        // The color picker drawn in the menu, named by its label.
        h.get_by_role_and_label(egui::accesskit::Role::Group, "Grid color");
        h.get_by_label("Draw on top of layers").click();
        h.run();
        assert!(h.state().session.map().graticule_on_top);
        assert_eq!(h.state().session.map().graticule, on);
        // Still open: unticked again.
        h.get_by_label("Draw on top of layers").click();
        h.run();
        assert!(!h.state().session.map().graticule_on_top);
        h.state_mut().session.run("map.graticule", &json!({"color": "#FF000080"})).unwrap();
        h.run();
        h.get_by_label("Default").click();
        h.run();
        assert_eq!(h.state().session.map().graticule_color, None);
    }

    /// The graticule menu's color picker takes a green typed at no opacity: `#33669900` with G set
    /// to 255 saves `#33FF9900`, the opacity still 0 (the picker's numbers are bytes, and egui edits
    /// them unmultiplied).
    #[test]
    fn the_graticule_color_takes_a_green_typed_at_no_opacity() {
        let mut app = RustGisApp::with_sample();
        app.session.run("map.graticule", &json!({"color": "#33669900"})).unwrap();
        let mut h = tab_harness(app, view_tab);
        let before = h.query_all_by_role(egui::accesskit::Role::SpinButton).count();
        h.get_by_label("Graticule options").click();
        h.run();
        // The picker's numbers are R, G, B, A: the menu's 2nd.
        h.query_all_by_role(egui::accesskit::Role::SpinButton).nth(before + 1).unwrap().focus();
        h.run();
        h.event(egui::Event::Text("255".into()));
        h.run();
        h.key_press(egui::Key::Enter);
        h.run();
        assert_eq!(h.state().session.map().graticule_rgba().hex8(), "#33FF9900");
    }

    /// The graticule menu's color picker keeps a saved color's RGB at no opacity: raising only the
    /// opacity of `#33669900` saves `#33669980`, not black at that opacity. Types the opacity (a
    /// byte) into the picker's A number, in the menu.
    #[test]
    fn the_graticule_color_keeps_its_rgb_when_only_the_opacity_is_raised() {
        let mut app = RustGisApp::with_sample();
        app.session.run("map.graticule", &json!({"color": "#33669900"})).unwrap();
        assert_eq!(app.session.map().graticule_rgba().hex8(), "#33669900");
        let mut h = tab_harness(app, view_tab);
        let before = h.query_all_by_role(egui::accesskit::Role::SpinButton).count();
        h.get_by_label("Graticule options").click();
        h.run();
        // The picker's numbers are R, G, B, A: the menu's 4th.
        h.query_all_by_role(egui::accesskit::Role::SpinButton).nth(before + 3).unwrap().focus();
        h.run();
        h.event(egui::Event::Text("128".into()));
        h.run();
        h.key_press(egui::Key::Enter);
        h.run();
        assert_eq!(h.state().session.map().graticule_rgba().hex8(), "#33669980");
    }

    /// The language list names every language in English while the interface is English, with the
    /// language's own name as the tooltip; in another language each keeps its own name, or its
    /// English one where no font can draw it.
    #[test]
    fn the_language_list_follows_the_interface_language() {
        use crate::i18n::{self, Lang};
        let names = |lang: Lang, install: bool| {
            let mut fonts = !install;
            let mut h = egui_kittest::Harness::builder().build_ui_state(
                move |ui, out: &mut Vec<(&'static str, &'static str)>| {
                    if !fonts {
                        crate::theme::install_fonts(ui.ctx(), &[], None);
                        fonts = true;
                        return;
                    }
                    i18n::set_current(lang);
                    *out = Lang::all().map(|l| (shown_name(ui, l), other_name(ui, l))).collect();
                    i18n::set_current(Lang::EN);
                },
                Vec::new(),
            );
            h.run();
            h.state().clone()
        };
        let en = names(Lang::EN, true);
        let english: Vec<_> = Lang::all().map(Lang::english).collect();
        assert_eq!(en.iter().map(|n| n.0).collect::<Vec<_>>(), english);
        let fr = Lang::from_code("fr").unwrap();
        let tip = |names: &[(&'static str, &'static str)], l: Lang| -> &'static str {
            names.iter().find(|n| n.0 == l.english() || n.0 == l.name()).unwrap().1
        };
        assert_eq!(tip(&en, fr), "Français", "the tooltip gives the language's own name");
        let order = |lang: Lang| {
            let mut fonts = false;
            let mut h = egui_kittest::Harness::builder().build_ui_state(
                move |ui, out: &mut Vec<&'static str>| {
                    if !fonts {
                        crate::theme::install_fonts(ui.ctx(), &[], None);
                        fonts = true;
                        return;
                    }
                    i18n::set_current(lang);
                    *out = sorted_langs(ui).into_iter().map(|l| shown_name(ui, l)).collect();
                    i18n::set_current(Lang::EN);
                },
                Vec::new(),
            );
            h.run();
            h.state().clone()
        };
        let listed = order(Lang::EN);
        assert_eq!(listed.first(), Some(&"Azerbaijani"), "{listed:?}");
        assert!(listed.windows(2).all(|w| w[0].to_lowercase() <= w[1].to_lowercase()), "alphabetical: {listed:?}");
        let de = Lang::from_code("de").unwrap();
        let names_de = names(de, true);
        assert!(names_de.contains(&("Français", "French")), "in German, French keeps its own name: {names_de:?}");
        // egui's own fonts have no Bengali letters, so without the interface fonts Bengali falls back.
        let bn = Lang::from_code("bn").unwrap();
        let bare = names(de, false);
        assert!(bare.contains(&("Bengali", "Bengali")), "an undrawable name falls back to English: {bare:?}");
        assert!(bare.contains(&("Français", "French")), "a drawable one doesn't: {bare:?}");
        assert!(!bare.iter().any(|n| n.0 == bn.name()));
    }

    /// Data › Definition Query shows the Layer Properties pane on its Query tab (#1803), even when
    /// the pane is already in view on another tab.
    #[test]
    fn definition_query_opens_the_query_tab() {
        let mut app = cities();
        app.run("ui.pane.layerProperties", json!({"tab": "general"})).unwrap();
        let mut h = tab_harness(app, feature_data_groups);
        h.get_by_role_and_label(egui::accesskit::Role::Button, "Definition Query").click();
        h.run();
        assert_eq!(h.state().ui.right, Some(crate::RightPane::LayerProperties));
        assert_eq!(h.state().ui.layer_properties_tab, crate::layerprops::Topic::Query);
    }

    #[test]
    fn the_labeling_heading_draws_a_right_to_left_name_in_order() {
        let (shown, accessible) = labeling_layer_heading("فارسی");
        assert!(rustgis_engine::data::display_marks::back_to_front(&shown), "the painted line must start right to left");
        assert_eq!(crate::i18n::outgoing(&shown), "فارسی · Labels");
        assert_eq!(accessible, "Labels for فارسی");
    }

    #[test]
    fn the_labeling_ribbon_names_the_active_layer() {
        let mut h = tab_harness(cities(), labeling_tab);
        assert!(
            h.query_by_role_and_label(egui::accesskit::Role::Label, "Labels for Cities").is_some(),
            "the ribbon names the selected layer"
        );
        h.state_mut().run("layer.select", json!({"layer": "Countries"})).unwrap();
        h.run();
        assert!(
            h.query_by_role_and_label(egui::accesskit::Role::Label, "Labels for Countries").is_some(),
            "the ribbon follows the new selection"
        );
        assert!(h.query_by_role_and_label(egui::accesskit::Role::Label, "Labels for Cities").is_none(), "the previous target is gone");
    }

    /// The Labeling tab holds every label group (#897): a feature layer's, then the map's, which
    /// show with no layer too; Style and View have none left.
    #[test]
    fn the_labeling_tab_holds_the_label_groups() {
        let has = |h: &egui_kittest::Harness<'static, RustGisApp>, label: &str| {
            h.query_by_role_and_label(egui::accesskit::Role::Button, label).is_some()
        };
        let h = tab_harness(cities(), labeling_tab);
        assert!(has(&h, "Closest") && has(&h, "View Unplaced"), "a feature layer's groups and the map's");
        let mut app = cities();
        app.session.active_layer = None;
        let h = tab_harness(app, labeling_tab);
        assert!(h.query_by_label("Select a feature layer in Layers to label it.").is_some());
        assert!(!has(&h, "Closest") && has(&h, "View Unplaced"), "the map's settings need no layer");
        assert!(!has(&tab_harness(cities(), style_tab), "Closest"), "Style keeps no label groups");
        assert!(!has(&tab_harness(cities(), view_tab), "View Unplaced"), "View keeps no label groups");
    }

    /// Lock hides the unplaced labels, so View Unplaced is unavailable under it (#6169).
    #[test]
    fn view_unplaced_is_unavailable_while_labels_are_locked() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::{NodeT, Queryable};
        let mut app = cities();
        app.run("labels.viewUnplaced", json!({"on": true})).unwrap();
        app.run("labels.lock", json!({"on": true})).unwrap();
        let mut h = tab_harness(app, labeling_tab);
        let button = h.get_by_role_and_label(Role::Button, "View Unplaced");
        assert!(button.accesskit_node().is_disabled());
        button.click();
        h.run();
        assert!(h.state().session.map().label_display.show_unplaced, "the setting is kept");
        // Tilted, a lock doesn't apply and the unplaced labels are drawn.
        h.state_mut().session.map_mut().camera.pitch = 30.0;
        h.run();
        assert!(!h.get_by_role_and_label(Role::Button, "View Unplaced").accesskit_node().is_disabled());
        h.state_mut().session.map_mut().camera.pitch = 0.0;
        h.run();
        assert!(h.get_by_role_and_label(Role::Button, "View Unplaced").accesskit_node().is_disabled());
        h.state_mut().run("labels.lock", json!({"on": false})).unwrap();
        h.run();
        assert!(!h.get_by_role_and_label(Role::Button, "View Unplaced").accesskit_node().is_disabled());
    }

    /// The Drawing group for the selected layer (Cities), as the Style tab draws it.
    fn drawing_harness() -> egui_kittest::Harness<'static, RustGisApp> {
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 800.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                // As the app does each frame: Escape noted, then the shortcuts, which take it.
                crate::widgets::note_escape(ui.ctx());
                crate::chrome::shortcuts(app, &ui.ctx().clone());
                if let Some(layer) = app.session.active_layer.and_then(|id| app.session.map().layer(id)).cloned() {
                    ui.horizontal(|ui| drawing_group(app, ui, &layer));
                }
            },
            cities(),
        );
        h.run();
        h
    }

    #[test]
    fn drawing_restores_polygon_fills_without_reclassifying() {
        let mut h = drawing_harness();
        h.state_mut().run("layer.select", json!({"layer": "Countries"})).unwrap();
        h.run();
        let renderer = h.state().session.map().layer_by_name("Countries").unwrap().renderer.clone();
        h.get_by_label("No Fill").click();
        h.run();
        assert!(h.state().session.map().layer_by_name("Countries").unwrap().no_fill.is_some());
        h.get_by_label("Restore Fill").click();
        h.run();
        let layer = h.state().session.map().layer_by_name("Countries").unwrap();
        assert!(layer.no_fill.is_none());
        assert_eq!(layer.renderer, renderer);
        assert!(h.query_by_label("No Fill").is_some());
    }

    #[test]
    fn drawing_names_the_colour_by_what_it_changes() {
        let mut h = drawing_harness();
        for (layer, fill) in [("Countries", true), ("Cities", true), ("Rivers", false)] {
            h.state_mut().run("layer.select", json!({"layer": layer})).unwrap();
            h.run();
            // The colour well itself is also labelled "Color", so only "Fill" tells the two apart.
            assert_eq!(h.query_by_label("Fill").is_some(), fill, "{layer}");
        }
    }

    /// Drags a number of the harness from `at` by 16, 32 and 48 points, calling `each` between.
    fn drag_by(h: &mut egui_kittest::Harness<'static, RustGisApp>, at: egui::Pos2, mut each: impl FnMut(&RustGisApp)) {
        h.hover_at(at);
        h.drag_at(at);
        h.step();
        for dx in [16.0, 32.0, 48.0] {
            h.hover_at(at + vec2(dx, 0.0));
            h.step();
            each(h.state());
        }
        h.drop_at(at + vec2(48.0, 0.0));
        h.run();
    }

    /// A drag of the point size runs `layer.marker` as it goes (the map follows it), and is one
    /// undo step; the next drag is a step of its own (#1194).
    #[test]
    fn ribbon_marker_size_drag_is_one_undo_step() {
        let mut h = drawing_harness();
        let id = h.state().session.active_layer.unwrap();
        let size = |app: &RustGisApp| app.session.map().layer(id).unwrap().renderer.base_symbol().size;
        let before = size(h.state());
        let undo = h.state().session.undo_depth();
        // Outline, then Size.
        let at = h.query_all_by_role(egui::accesskit::Role::SpinButton).nth(1).unwrap().rect().center();
        let mut seen = Vec::new();
        drag_by(&mut h, at, |app| {
            seen.push(size(app));
            assert_eq!(app.session.undo_depth(), undo + 1, "one step however many frames");
        });
        assert!(seen.windows(2).all(|w| w[1] > w[0]) && seen[0] > before, "the map follows the drag: {seen:?}");
        let first = size(h.state());
        drag_by(&mut h, at, |_| {});
        let second = size(h.state());
        assert!(second > first);
        assert_eq!(h.state().session.undo_depth(), undo + 2, "a second drag is a step of its own");
        h.state_mut().run("edit.undo", json!(null)).unwrap();
        assert_eq!(size(h.state()), first);
        h.state_mut().run("edit.undo", json!(null)).unwrap();
        assert_eq!(size(h.state()), before);
        h.state_mut().run("edit.redo", json!(null)).unwrap();
        assert_eq!(size(h.state()), first);
    }

    /// A key pressed during a drag, in the frames the number changes, leaves the drag one undo
    /// step (#1194).
    #[test]
    fn a_key_pressed_during_a_drag_leaves_it_one_undo_step() {
        let mut h = drawing_harness();
        let id = h.state().session.active_layer.unwrap();
        let size = |app: &RustGisApp| app.session.map().layer(id).unwrap().renderer.base_symbol().size;
        let before = size(h.state());
        let undo = h.state().session.undo_depth();
        // Outline, then Size.
        let at = h.query_all_by_role(egui::accesskit::Role::SpinButton).nth(1).unwrap().rect().center();
        h.hover_at(at);
        h.drag_at(at);
        h.step();
        for dx in [16.0, 32.0, 48.0] {
            h.hover_at(at + vec2(dx, 0.0));
            h.key_press(egui::Key::F20);
            h.step();
        }
        h.drop_at(at + vec2(48.0, 0.0));
        h.run();
        assert!(size(h.state()) > before);
        assert_eq!(h.state().session.undo_depth(), undo + 1);
    }

    /// A drag in the colour picker is one undo step back to the colour from before it (#1194).
    #[test]
    fn ribbon_colour_drag_is_one_undo_step() {
        let mut h = drawing_harness();
        let id = h.state().session.active_layer.unwrap();
        let color = |app: &RustGisApp| app.session.map().layer(id).unwrap().renderer.base_symbol().fill;
        let before = color(h.state());
        let undo = h.state().session.undo_depth();
        h.get_by_role(egui::accesskit::Role::ColorWell).click();
        h.run();
        // Outline and Size precede the picker's R/G/B/A numbers.
        let at = h.query_all_by_role(egui::accesskit::Role::SpinButton).nth(2).unwrap().rect().center();
        drag_by(&mut h, at, |app| {
            assert_ne!(color(app), before, "the map follows the picker");
            assert_eq!(app.session.undo_depth(), undo + 1, "one step however many frames");
        });
        let after = color(h.state());
        h.state_mut().run("edit.undo", json!(null)).unwrap();
        assert_eq!(color(h.state()), before);
        h.state_mut().run("edit.redo", json!(null)).unwrap();
        assert_eq!(color(h.state()), after);
    }

    /// A colour picked in the Fill swatch after No Fill is drawn at the opacity No Fill hid, not
    /// kept at No Fill's 0 (#2308).
    #[test]
    fn a_fill_picked_after_no_fill_is_drawn() {
        let mut h = drawing_harness();
        h.state_mut().run("layer.select", json!({"layer": "Countries"})).unwrap();
        h.run();
        let id = h.state().session.active_layer.unwrap();
        let fill = |app: &RustGisApp| app.session.map().layer(id).unwrap().renderer.base_symbol().fill;
        let before = fill(h.state());
        h.get_by_label("No Fill").click();
        h.run();
        assert_eq!(fill(h.state()).a(), 0);
        h.get_by_role(egui::accesskit::Role::ColorWell).click();
        h.run();
        // The picker's R/G/B/A numbers come first, then Outline: a new red.
        let red = if before.r() == 200 { "100" } else { "200" };
        type_into(&mut h, 0, red);
        h.key_press(egui::Key::Enter);
        h.run();
        let after = fill(h.state());
        assert_eq!(after.r().to_string(), red, "the colour picked");
        assert_eq!(after.a(), before.a(), "drawn at the opacity No Fill hid");
        assert!(h.state().session.map().layer(id).unwrap().no_fill.is_none());
    }

    /// A fill transparent before No Fill shows so in the Fill swatch, as Restore Fill gives it back,
    /// and keeps the colour picked there: its hue isn't lost at 0 opacity (#2308).
    #[test]
    fn a_transparent_fill_picked_after_no_fill_keeps_its_colour() {
        let mut h = drawing_harness();
        h.state_mut().run("layer.select", json!({"layer": "Countries"})).unwrap();
        h.state_mut().run("layer.color", json!({"color": "#33669900"})).unwrap();
        h.run();
        let id = h.state().session.active_layer.unwrap();
        let fill = |app: &RustGisApp| app.session.map().layer(id).unwrap().renderer.base_symbol().fill;
        h.get_by_label("No Fill").click();
        h.run();
        h.get_by_role(egui::accesskit::Role::ColorWell).click();
        h.run();
        // A transparent picker edits linear values: a new red, half way up.
        type_into(&mut h, 0, "0.5");
        h.key_press(egui::Key::Enter);
        h.run();
        let after = fill(h.state());
        assert_eq!((after.r(), after.g(), after.b(), after.a()), (188, 0x66, 0x99, 0), "the new red, the rest kept, still transparent");
        assert!(h.state().session.map().layer(id).unwrap().no_fill.is_none());
    }

    /// Opening the Fill swatch and leaving it open picks nothing, for a colour egui's own colour
    /// model doesn't round-trip exactly too: No Fill stays on, and there is no step to undo.
    #[test]
    fn opening_the_fill_swatch_picks_nothing() {
        let mut h = drawing_harness();
        h.state_mut().run("layer.select", json!({"layer": "Countries"})).unwrap();
        h.state_mut().run("layer.color", json!({"color": "#0000fcff"})).unwrap();
        h.state_mut().run("layer.noFill", json!(null)).unwrap();
        h.run();
        let id = h.state().session.active_layer.unwrap();
        let undo = h.state().session.undo_depth();
        h.get_by_role(egui::accesskit::Role::ColorWell).click();
        for _ in 0..5 {
            h.step();
        }
        assert!(h.state().session.map().layer(id).unwrap().no_fill.is_some(), "No Fill stays on");
        assert_eq!(h.state().session.undo_depth(), undo, "nothing to undo");
    }

    /// Dragging a transparent fill's opacity up in its picker only raises it: the picker's numbers
    /// keep their units while the drag makes the colour opaque.
    #[test]
    fn dragging_a_transparent_fills_opacity_up_raises_it() {
        let mut h = drawing_harness();
        h.state_mut().run("layer.select", json!({"layer": "Countries"})).unwrap();
        h.state_mut().run("layer.color", json!({"color": "#33669900"})).unwrap();
        h.run();
        let id = h.state().session.active_layer.unwrap();
        let alpha = |app: &RustGisApp| app.session.map().layer(id).unwrap().renderer.base_symbol().fill.a();
        h.get_by_role(egui::accesskit::Role::ColorWell).click();
        h.run();
        // R, G, B, then A.
        let at = h.query_all_by_role(egui::accesskit::Role::SpinButton).nth(3).unwrap().rect().center();
        let mut seen = vec![alpha(h.state())];
        drag_by(&mut h, at, |app| seen.push(alpha(app)));
        seen.push(alpha(h.state()));
        assert!(seen.windows(2).all(|w| w[1] >= w[0]) && seen.last() > seen.first(), "{seen:?}");
    }

    /// Typing a transparent fill's opacity, key by key, keeps the picker's units: the number typed
    /// is the one set, though the colour turns opaque half way through.
    #[test]
    fn typing_a_transparent_fills_opacity_keeps_its_units() {
        let mut h = drawing_harness();
        h.state_mut().run("layer.select", json!({"layer": "Countries"})).unwrap();
        h.state_mut().run("layer.color", json!({"color": "#33669900"})).unwrap();
        h.run();
        let id = h.state().session.active_layer.unwrap();
        let alpha = |app: &RustGisApp| app.session.map().layer(id).unwrap().renderer.base_symbol().fill.a();
        h.get_by_role(egui::accesskit::Role::ColorWell).click();
        h.run();
        // R, G, B, then A, in linear units while transparent.
        h.query_all_by_role(egui::accesskit::Role::SpinButton).nth(3).unwrap().focus();
        h.run();
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        for key in ["0", ".", "5", "5"] {
            h.event(egui::Event::Text(key.into()));
            h.run();
        }
        h.key_press(egui::Key::Enter);
        h.run();
        assert_eq!(alpha(h.state()), 140, "0.55 of 255");
        // Now opaque: the next number, focused straight from this one, is in bytes.
        let red = |app: &RustGisApp| app.session.map().layer(id).unwrap().renderer.base_symbol().fill.r();
        h.query_all_by_role(egui::accesskit::Role::SpinButton).next().unwrap().focus();
        h.run();
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        h.event(egui::Event::Text("200".into()));
        h.run();
        h.key_press(egui::Key::Enter);
        h.run();
        assert_eq!((red(h.state()), alpha(h.state())), (200, 140), "a red of 200, in bytes");
    }

    /// Units held for one number don't carry to the next, focused straight from it: an opaque
    /// fill's opacity typed to 0 makes the red typed next a linear one.
    #[test]
    fn the_next_number_takes_the_units_for_the_colour_it_finds() {
        let mut h = drawing_harness();
        h.state_mut().run("layer.select", json!({"layer": "Countries"})).unwrap();
        h.state_mut().run("layer.color", json!({"color": "#336699ff"})).unwrap();
        h.run();
        let id = h.state().session.active_layer.unwrap();
        let fill = |app: &RustGisApp| app.session.map().layer(id).unwrap().renderer.base_symbol().fill;
        h.get_by_role(egui::accesskit::Role::ColorWell).click();
        h.run();
        let typed = |h: &mut egui_kittest::Harness<'static, RustGisApp>, nth: usize, text: &str| {
            h.query_all_by_role(egui::accesskit::Role::SpinButton).nth(nth).unwrap().focus();
            h.run();
            h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
            h.event(egui::Event::Text(text.into()));
            h.run();
        };
        // A, in bytes while opaque, then R straight after, with no Enter between.
        typed(&mut h, 3, "0");
        assert_eq!(fill(h.state()).a(), 0);
        typed(&mut h, 0, "1");
        h.key_press(egui::Key::Enter);
        h.run();
        assert_eq!((fill(h.state()).r(), fill(h.state()).a()), (255, 0), "a full red, in linear units, still transparent");
    }

    /// Focuses the harness's `nth` number to type into it, and types `text` over its value.
    fn type_into(h: &mut egui_kittest::Harness<'static, RustGisApp>, nth: usize, text: &str) {
        h.query_all_by_role(egui::accesskit::Role::SpinButton).nth(nth).unwrap().focus();
        h.run();
        h.event(egui::Event::Text(text.into()));
        h.run();
    }

    /// A number typed is set once, on Enter, as one undo step; Escape brings back the value from
    /// before (#1194).
    #[test]
    fn a_typed_number_is_one_undo_step_and_escape_brings_back_the_value() {
        let mut h = drawing_harness();
        let id = h.state().session.active_layer.unwrap();
        let size = |app: &RustGisApp| app.session.map().layer(id).unwrap().renderer.base_symbol().size;
        let before = size(h.state());
        let undo = h.state().session.undo_depth();
        // Outline, then Size.
        type_into(&mut h, 1, "12.5");
        assert_eq!(size(h.state()), before, "nothing is set while typing");
        assert_eq!(h.state().session.undo_depth(), undo);
        h.key_press(egui::Key::Enter);
        h.run();
        assert_eq!(size(h.state()), 12.5);
        assert_eq!(h.state().session.undo_depth(), undo + 1);
        type_into(&mut h, 1, "30");
        h.key_press(egui::Key::Escape);
        h.run();
        assert_eq!(size(h.state()), 12.5, "Escape brings back the value from before");
        assert_eq!(h.state().session.undo_depth(), undo + 1);
        h.state_mut().run("edit.undo", json!(null)).unwrap();
        assert_eq!(size(h.state()), before);
    }

    /// Two numbers typed while a button is held elsewhere are two undo steps: a change made with
    /// the keyboard is never merged into a press (#1194).
    #[test]
    fn numbers_typed_while_a_button_is_held_are_steps_of_their_own() {
        let mut h = drawing_harness();
        let id = h.state().session.active_layer.unwrap();
        let size = |app: &RustGisApp| app.session.map().layer(id).unwrap().renderer.base_symbol().size;
        let undo = h.state().session.undo_depth();
        let away = egui::pos2(1100.0, 700.0);
        h.hover_at(away);
        h.drag_at(away);
        h.step();
        for text in ["12", "14"] {
            // Focused from the keyboard: a click would need the pointer held down.
            type_into(&mut h, 1, text);
            h.key_press(egui::Key::Enter);
            h.run();
        }
        assert_eq!(size(h.state()), 14.0);
        assert_eq!(h.state().session.undo_depth(), undo + 2);
        h.drop_at(away);
        h.run();
    }

    /// A number typed right after an Escape, the field taken back at once, is kept: the Escape
    /// drops only what it cancelled (#1194).
    #[test]
    fn a_number_typed_straight_after_an_escape_is_kept() {
        let mut h = drawing_harness();
        let id = h.state().session.active_layer.unwrap();
        let size = |app: &RustGisApp| app.session.map().layer(id).unwrap().renderer.base_symbol().size;
        let before = size(h.state());
        type_into(&mut h, 1, "30");
        h.key_press(egui::Key::Escape);
        h.step();
        assert_eq!(size(h.state()), before, "Escape dropped it");
        // The two passes after the Escape's: the field back, then a number and Enter together.
        h.query_all_by_role(egui::accesskit::Role::SpinButton).nth(1).unwrap().focus();
        h.step();
        h.event(egui::Event::Text("12.5".into()));
        h.key_press(egui::Key::Enter);
        h.step();
        h.run();
        assert_eq!(size(h.state()), 12.5);
    }

    /// A number typed for one layer, then a click on another layer drawn before the Style tab (as
    /// the Layers pane is): the number is set on the layer it was typed for, never on the other,
    /// even when the other had the same value (#1194).
    #[test]
    fn a_number_typed_is_set_on_its_own_layer_when_another_is_clicked() {
        let mut app = cities();
        let width = |app: &RustGisApp, name: &str| {
            let l = app.session.map().layers.iter().find(|l| l.name == name).unwrap();
            l.renderer.base_symbol().stroke_width
        };
        for name in ["Countries", "Cities"] {
            app.session.run("layer.select", &json!({"layer": name})).unwrap();
            app.session.run("layer.outline", &json!({"width": 1.0})).unwrap();
        }
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 800.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                if ui.button("Countries").clicked() {
                    let _ = app.run("layer.select", json!({"layer": "Countries"}));
                }
                if let Some(layer) = app.session.active_layer.and_then(|id| app.session.map().layer(id)).cloned() {
                    ui.horizontal(|ui| drawing_group(app, ui, &layer));
                }
            },
            app,
        );
        h.run();
        type_into(&mut h, 0, "3");
        let at = h.get_by_label("Countries").rect().center();
        h.hover_at(at);
        h.drag_at(at);
        h.step();
        h.drop_at(at);
        h.run();
        let countries = h.state().session.map().layers.iter().find(|l| l.name == "Countries").map(|l| l.id);
        assert_eq!(h.state().session.active_layer, countries, "the click picked Countries");
        assert_eq!(width(h.state(), "Cities"), 3.0);
        assert_eq!(width(h.state(), "Countries"), 1.0);
    }

    /// Isolates the label controls; the interrupted-gesture test below checks full-frame wiring.
    fn label_harness() -> egui_kittest::Harness<'static, RustGisApp> {
        label_harness_with(cities(), false)
    }

    /// The label controls on `app`, with the Labeling pane under them when `pane`.
    fn label_harness_with(app: RustGisApp, pane: bool) -> egui_kittest::Harness<'static, RustGisApp> {
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1600.0, 1000.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                if !app.ui.ribbon_minimized {
                    ui.horizontal(|ui| label_groups(app, ui));
                }
                if pane {
                    crate::labelpane::show(app, ui, &crate::theme::Tokens::light());
                }
                finish_label_size_drag(app, ui);
                crate::labelpane::finish_color_drag(app, ui);
            },
            app,
        );
        h.run();
        h
    }

    #[test]
    fn ribbon_label_size_drag_is_one_undo_and_recorded_step() {
        let mut h = label_harness();
        let id = h.state().session.active_layer.unwrap();
        let size = |app: &RustGisApp| app.session.map().layer(id).unwrap().labels.default.size;
        let before = size(h.state());
        let undo = h.state().session.undo_depth();
        let at = h.get_by_role(egui::accesskit::Role::SpinButton).rect().center();
        h.hover_at(at);
        h.drag_at(at);
        h.step();
        for dx in [16.0, 32.0, 48.0] {
            h.hover_at(at + vec2(dx, 0.0));
            h.step();
            assert!(size(h.state()) > before, "the map previews the size while dragging");
            assert_eq!(h.state().session.undo_depth(), undo, "a drag does not run a command each frame");
            assert!(h.state().ws.recording.as_ref().unwrap().is_empty());
        }
        let after = size(h.state());
        h.drop_at(at + vec2(48.0, 0.0));
        h.run();
        assert_eq!(h.state().session.undo_depth(), undo + 1);
        let steps = h.state().ws.recording.as_ref().unwrap();
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].command, "labels.style");
        assert_eq!(steps[0].params["layer"], "Cities");
        assert_eq!(size(h.state()), after);
        h.state_mut().run("edit.undo", json!(null)).unwrap();
        assert_eq!(size(h.state()), before);
        h.state_mut().run("edit.redo", json!(null)).unwrap();
        assert_eq!(size(h.state()), after);
    }

    #[test]
    fn ribbon_label_size_drag_keeps_its_layer_when_selection_changes() {
        for clear_selection in [false, true] {
            let mut h = label_harness();
            let cities = h.state().session.active_layer.unwrap();
            let countries = h.state().session.map().layers.iter().find(|l| l.name == "Countries").unwrap().id;
            let size = |app: &RustGisApp, id| app.session.map().layer(id).unwrap().labels.default.size;
            let before = size(h.state(), cities);
            let countries_before = size(h.state(), countries);
            let undo = h.state().session.undo_depth();
            let at = h.get_by_role(egui::accesskit::Role::SpinButton).rect().center();
            h.hover_at(at);
            h.drag_at(at);
            h.step();
            h.hover_at(at + vec2(32.0, 0.0));
            h.step();
            let after = size(h.state(), cities);
            assert!(after > before);
            // Selection may also change through the Assistant or relay while the pointer is held.
            let selected = if clear_selection { None } else { Some(countries) };
            h.state_mut().session.active_layer = selected;
            h.step();
            h.drop_at(at + vec2(32.0, 0.0));
            h.run();
            assert_eq!(size(h.state(), countries), countries_before);
            assert_eq!(size(h.state(), cities), after);
            assert_eq!(h.state().session.active_layer, selected);
            assert_eq!(h.state().session.undo_depth(), undo + 1);
            let steps = h.state().ws.recording.as_ref().unwrap();
            assert_eq!(steps.len(), 1);
            assert_eq!(steps[0].params["layer"], "Cities");
            h.state_mut().run("edit.undo", json!(null)).unwrap();
            assert_eq!(size(h.state(), cities), before);
            assert_eq!(size(h.state(), countries), countries_before);
            h.state_mut().run("edit.redo", json!(null)).unwrap();
            assert_eq!(size(h.state(), cities), after);
        }
    }

    /// A ribbon label size drag held on `app`'s active layer, ready for a command to run mid-drag: the
    /// harness, the layer's id, its size before and where the pointer is.
    fn held_size_on(app: RustGisApp) -> (egui_kittest::Harness<'static, RustGisApp>, u32, f32, egui::Pos2) {
        let mut h = label_harness_with(app, false);
        let id = h.state().session.active_layer.unwrap();
        let before = h.state().session.map().layer(id).unwrap().labels.default.size;
        let at = h.get_by_role(egui::accesskit::Role::SpinButton).rect().center();
        h.hover_at(at);
        h.drag_at(at);
        h.step();
        h.hover_at(at + vec2(32.0, 0.0));
        h.step();
        assert!(h.state().session.map().layer(id).unwrap().labels.default.size > before, "the size previews");
        (h, id, before, at + vec2(32.0, 0.0))
    }

    fn held_size() -> (egui_kittest::Harness<'static, RustGisApp>, u32, f32, egui::Pos2) {
        held_size_on(cities())
    }

    /// Letting go of a size drag after another map became the active one retires the preview in the
    /// map it began in and leaves the other map's layer of the same id alone, whether the map changed
    /// by a command (which retires the drag at once) or behind the ribbon's back (#4241).
    #[test]
    fn ribbon_label_size_drag_ends_in_the_map_it_began_in() {
        for by_command in [true, false] {
            let mut app = cities();
            let id = app.session.active_layer.unwrap();
            let first = app.session.map().name.clone();
            // The copy of the map has the same layer ids.
            app.run("map.duplicate", json!({})).unwrap();
            let copy = app.session.map().name.clone();
            app.run("map.activate", json!({"name": first})).unwrap();
            let (mut h, _, before, at) = held_size_on(app);
            let size = |app: &RustGisApp, map: usize| app.session.project.maps[map].layer(id).unwrap().labels.default.size;
            let other_before = size(h.state(), 1);
            let undo = h.state().session.undo_depth();
            if by_command {
                h.state_mut().run("map.activate", json!({"name": copy})).unwrap();
                assert!(h.state().label_size_drag.is_none(), "another map in view retires the drag");
            } else {
                h.state_mut().session.project.active_map = 1;
                assert!(h.state().label_size_drag.is_some());
            }
            h.drop_at(at);
            h.run();
            let app = h.state();
            assert!(app.label_size_drag.is_none());
            assert_eq!(size(app, 0), before, "the preview is retired in the map it began in");
            assert_eq!(size(app, 1), other_before, "the other map's layer of the same id is untouched");
            assert_eq!(app.session.undo_depth(), undo, "nothing was committed");
        }
    }

    /// A command run while the pointer is held (a layer renamed from the Assistant, say) doesn't
    /// take the uncommitted size into its undo step (#4241).
    #[test]
    fn a_rename_while_a_ribbon_label_size_drag_is_held_keeps_it_out_of_undo() {
        let (mut h, id, before, at) = held_size();
        let size = |app: &RustGisApp| app.session.map().layer(id).unwrap().labels.default.size;
        let preview = size(h.state());
        let undo = h.state().session.undo_depth();
        h.state_mut().run("layer.rename", json!({"layer": "Countries", "name": "Nations"})).unwrap();
        assert!(h.state().label_size_drag.is_some(), "the drag goes on");
        assert_eq!(size(h.state()), preview, "and still previews");
        h.drop_at(at);
        h.run();
        assert_eq!(size(h.state()), preview);
        assert_eq!(h.state().session.undo_depth(), undo + 2);
        h.state_mut().run("edit.undo", json!(null)).unwrap();
        assert_eq!(size(h.state()), before, "the drag undoes on its own");
        assert!(h.state().session.map().layer_by_name("Nations").is_some());
        h.state_mut().run("edit.undo", json!(null)).unwrap();
        assert!(h.state().session.map().layer_by_name("Countries").is_some(), "the rename undoes");
        assert_eq!(size(h.state()), before, "and its step never held the uncommitted size");
    }

    /// Autosave and crash recovery copies hold the committed size, while the map shows the preview
    /// (#4241). `autosave` writes its copies with `committed_project_snapshot`.
    #[test]
    fn a_ribbon_label_size_drag_is_not_in_the_autosave_copy() {
        let (h, id, before, _) = held_size();
        let app = h.state();
        let copy = crate::panes::committed_project_snapshot(app);
        assert_eq!(copy.maps[copy.active_map].layer(id).unwrap().labels.default.size, before, "the copy has the committed size");
        assert!(app.session.map().layer(id).unwrap().labels.default.size > before, "the map keeps the preview");
        assert!(app.label_size_drag.is_some());
    }

    /// Exercises the app frame so removing the pane finalizer breaks gesture completion.
    #[test]
    fn ribbon_label_size_drag_finishes_when_hidden_or_unfocused() {
        for hide_ribbon in [false, true] {
            let mut app = RustGisApp::with_sample();
            app.session.run("layer.select", &json!({"layer": "Cities"})).unwrap();
            app.ui.tab = "Labeling".into();
            let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 800.0)).with_max_steps(64).build_ui_state(
                |ui, app: &mut RustGisApp| {
                    let ctx = ui.ctx().clone();
                    app.logic(&ctx);
                    app.ui(ui);
                },
                app,
            );
            h.run();
            h.state_mut().ws.recording = Some(Vec::new());
            let id = h.state().session.active_layer.unwrap();
            let size = |app: &RustGisApp| app.session.map().layer(id).unwrap().labels.default.size;
            let before = size(h.state());
            let undo = h.state().session.undo_depth();
            // Text Symbol's size is the Labeling tab's numeric control, drawn after any other.
            let at = h.query_all_by_role(egui::accesskit::Role::SpinButton).last().unwrap().rect().center();
            h.hover_at(at);
            h.drag_at(at);
            h.step();
            h.hover_at(at + vec2(32.0, 0.0));
            h.step();
            let after = size(h.state());
            assert!(after > before);
            if hide_ribbon {
                h.state_mut().ui.ribbon_minimized = true;
                h.step();
                h.drop_at(at + vec2(32.0, 0.0));
            } else {
                h.input_mut().focused = false;
                h.event(egui::Event::WindowFocused(false));
            }
            h.run();
            assert_eq!(size(h.state()), after);
            assert_eq!(h.state().session.undo_depth(), undo + 1);
            assert_eq!(h.state().ws.recording.as_ref().unwrap().len(), 1);
            h.state_mut().run("edit.undo", json!(null)).unwrap();
            assert_eq!(size(h.state()), before);
        }
    }

    #[test]
    fn ribbon_label_colour_drag_is_one_undo_and_recorded_step() {
        let mut h = label_harness();
        let id = h.state().session.active_layer.unwrap();
        let color = |app: &RustGisApp| app.session.map().layer(id).unwrap().labels.default.color;
        let before = color(h.state());
        let undo = h.state().session.undo_depth();
        h.get_by_role(egui::accesskit::Role::ColorWell).click();
        h.run();
        // The ribbon size precedes the colour picker's R/G/B/A numeric controls.
        let at = h.query_all_by_role(egui::accesskit::Role::SpinButton).nth(1).unwrap().rect().center();
        h.hover_at(at);
        h.drag_at(at);
        h.step();
        for dx in [16.0, 32.0, 48.0] {
            h.hover_at(at + vec2(dx, 0.0));
            h.step();
            assert_ne!(color(h.state()), before, "the map previews the colour while dragging");
            assert_eq!(h.state().session.undo_depth(), undo, "the picker does not run a command each frame");
            assert!(h.state().ws.recording.as_ref().unwrap().is_empty());
        }
        let after = color(h.state());
        h.drop_at(at + vec2(48.0, 0.0));
        h.run();
        assert_eq!(h.state().session.undo_depth(), undo + 1);
        let steps = h.state().ws.recording.as_ref().unwrap();
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].command, "labels.style");
        assert_eq!(steps[0].params["layer"], "Cities");
        assert_eq!(color(h.state()), after);
        h.state_mut().run("edit.undo", json!(null)).unwrap();
        assert_eq!(color(h.state()), before);
        h.state_mut().run("edit.redo", json!(null)).unwrap();
        assert_eq!(color(h.state()), after);
    }

    #[test]
    fn ribbon_label_colour_drag_keeps_its_layer_when_selection_changes() {
        let mut h = label_harness();
        let cities = h.state().session.active_layer.unwrap();
        let countries = h.state().session.map().layers.iter().find(|l| l.name == "Countries").unwrap().id;
        let color = |app: &RustGisApp, id| app.session.map().layer(id).unwrap().labels.default.color;
        let before = color(h.state(), cities);
        let countries_before = color(h.state(), countries);
        let undo = h.state().session.undo_depth();
        h.get_by_role(egui::accesskit::Role::ColorWell).click();
        h.run();
        let at = h.query_all_by_role(egui::accesskit::Role::SpinButton).nth(1).unwrap().rect().center();
        h.hover_at(at);
        h.drag_at(at);
        h.step();
        h.hover_at(at + vec2(32.0, 0.0));
        h.step();
        let after = color(h.state(), cities);
        assert_ne!(after, before);
        h.state_mut().session.active_layer = Some(countries);
        h.step();
        h.hover_at(at + vec2(64.0, 0.0));
        h.step();
        h.drop_at(at + vec2(64.0, 0.0));
        h.run();
        assert_eq!(color(h.state(), countries), countries_before);
        assert_eq!(color(h.state(), cities), after);
        assert_eq!(h.state().session.active_layer, Some(countries));
        assert_eq!(h.state().session.undo_depth(), undo + 1);
        let steps = h.state().ws.recording.as_ref().unwrap();
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].params["layer"], "Cities");
        h.state_mut().run("edit.undo", json!(null)).unwrap();
        assert_eq!(color(h.state(), cities), before);
        assert_eq!(color(h.state(), countries), countries_before);
        h.state_mut().run("edit.redo", json!(null)).unwrap();
        assert_eq!(color(h.state(), cities), after);
    }

    #[test]
    fn ribbon_label_size_text_input_preserves_decimal_command_value() {
        let mut h = label_harness();
        let id = h.state().session.active_layer.unwrap();
        let before = h.state().session.map().layer(id).unwrap().labels.default.size;
        let undo = h.state().session.undo_depth();
        h.get_by_role(egui::accesskit::Role::SpinButton).focus();
        h.run();
        // Inserts the complete value in one text event; per-keystroke undo grouping is separate.
        h.get_by_role(egui::accesskit::Role::SpinButton).type_text("14.3");
        h.key_press(egui::Key::Enter);
        h.run();
        assert_eq!(h.state().session.map().layer(id).unwrap().labels.default.size, 14.3_f32);
        assert_eq!(h.state().session.undo_depth(), undo + 1);
        assert_eq!(h.state().ws.recording.as_ref().unwrap().len(), 1);
        assert_eq!(h.state().ws.recording.as_ref().unwrap()[0].params["size"], json!(14.3));
        h.state_mut().run("edit.undo", json!(null)).unwrap();
        assert_eq!(h.state().session.map().layer(id).unwrap().labels.default.size, before);
    }

    /// The sample's Cities with a second label class, Big, added before any step is recorded.
    fn cities_with_big() -> RustGisApp {
        let mut app = cities();
        app.session.run("labels.class.add", &json!({"name": "Big"})).unwrap();
        app
    }

    fn labels(app: &RustGisApp) -> rustgis_engine::map::symbology::Labeling {
        app.session.map().layer(app.session.active_layer.unwrap()).unwrap().labels.clone()
    }

    /// The classes the Class choosers show, the ribbon's first.
    fn classes_shown(h: &egui_kittest::Harness<'static, RustGisApp>) -> Vec<String> {
        h.query_all_by_role_and_label(egui::accesskit::Role::ComboBox, "Class").map(|n| n.value().unwrap_or_default()).collect()
    }

    /// Chooses class `to` in the `nth` Class chooser (the ribbon's first).
    fn pick_class(h: &mut egui_kittest::Harness<'static, RustGisApp>, nth: usize, to: &str) {
        h.query_all_by_role_and_label(egui::accesskit::Role::ComboBox, "Class").nth(nth).unwrap().click();
        h.run();
        h.get_by_label(to).click();
        h.run();
    }

    /// The ribbon and the Labeling pane choose one class: a class chosen in either is chosen in both
    /// (#858).
    #[test]
    fn the_ribbon_and_the_pane_choose_one_class() {
        let mut h = label_harness_with(cities_with_big(), true);
        assert_eq!(classes_shown(&h), ["Default", "Default"]);
        pick_class(&mut h, 0, "Big");
        assert_eq!(classes_shown(&h), ["Big", "Big"], "chosen in the ribbon");
        pick_class(&mut h, 1, "Default");
        assert_eq!(classes_shown(&h), ["Default", "Default"], "chosen in the pane");
    }

    /// The ribbon's label groups edit the chosen class, and only it; its steps name it, and
    /// Default's name none.
    #[test]
    fn the_ribbon_edits_the_chosen_class() {
        let mut h = label_harness_with(cities_with_big(), false);
        let before = labels(h.state()).default;
        pick_class(&mut h, 0, "Big");
        h.get_by_label("Bold").click();
        h.run();
        h.get_by_label("Clear Limits").click();
        h.run();
        let l = labels(h.state());
        assert_eq!(l.class("Big").unwrap().bold, !before.bold);
        assert_eq!(l.default.bold, before.bold, "Default is left as it was");
        pick_class(&mut h, 0, "Default");
        h.get_by_label("Halo").click();
        h.run();
        assert_ne!(labels(h.state()).default.halo, before.halo);
        let steps = h.state().ws.recording.clone().unwrap();
        let classes: Vec<_> = steps.iter().map(|s| (s.command.as_str(), s.params.get("class").cloned())).collect();
        assert_eq!(
            classes,
            [("labels.style", Some(json!("Big"))), ("labels.scaleRange", Some(json!("Big"))), ("labels.style", None)],
            "Default's step names no class"
        );
    }

    /// A size dragged on a class previews on it and lets go as one step on it; Default is left as it
    /// was.
    #[test]
    fn ribbon_label_size_drag_on_a_class_is_one_step_on_it() {
        let mut h = label_harness_with(cities_with_big(), false);
        pick_class(&mut h, 0, "Big");
        let size = |app: &RustGisApp| labels(app).class("Big").unwrap().size;
        let (before, default) = (size(h.state()), labels(h.state()).default.size);
        let undo = h.state().session.undo_depth();
        let at = h.get_by_role(egui::accesskit::Role::SpinButton).rect().center();
        h.hover_at(at);
        h.drag_at(at);
        h.step();
        h.hover_at(at + vec2(32.0, 0.0));
        h.step();
        assert!(size(h.state()) > before, "the map previews the size on the class");
        let after = size(h.state());
        h.drop_at(at + vec2(32.0, 0.0));
        h.run();
        assert_eq!(size(h.state()), after);
        assert_eq!(labels(h.state()).default.size, default);
        assert_eq!(h.state().session.undo_depth(), undo + 1);
        let steps = h.state().ws.recording.as_ref().unwrap();
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].params["class"], "Big");
        h.state_mut().run("edit.undo", json!(null)).unwrap();
        assert_eq!(size(h.state()), before);
    }

    /// Every publication figure has its literal name in the menu, the engine's label word for word
    /// (the test runs in English), so neither can be renamed without the other; every page size
    /// New Layout lists has its sheet in the menu, portrait and landscape, and the menu offers no
    /// other sheet.
    #[test]
    fn every_publication_profile_is_in_the_menu() {
        use rustgis_engine::cmd::layout::PUBLICATION_PROFILES;
        for p in PUBLICATION_PROFILES.iter().filter(|p| !p.sheet || rustgis_engine::map::layout::is_slide_page(p.id)) {
            assert_eq!(publication_label(p.id), Some(p.label), "{}", p.id);
        }
        let pages = rustgis_engine::map::layout::PAGES;
        let mut sheets = 0;
        for (id, ..) in pages {
            let slide = rustgis_engine::map::layout::is_slide_page(id);
            assert_eq!(publication_sheet(id, "portrait").is_some(), !slide, "{id}");
            assert!(publication_sheet(id, "landscape").is_some(), "{id}");
            sheets += if slide { 1 } else { 2 };
        }
        assert_eq!(PUBLICATION_PROFILES.iter().filter(|p| p.sheet).count(), sheets);
    }

    /// Every sheet style has its literal name in the menu, the engine's name word for word, and
    /// says what it looks like.
    #[test]
    fn every_publication_style_is_named_by_a_literal() {
        for (id, name) in rustgis_engine::cmd::layout::PUBLICATION_STYLES.iter().chain([&rustgis_engine::cmd::layout::PUBLICATION_MOSAIC]) {
            let (label, about) = publication_style(id).unwrap_or_else(|| panic!("{id}"));
            assert_eq!(label, *name, "{id}");
            assert!(!about.is_empty(), "{id}");
        }
    }

    /// The Mosaic description names the most panels a mosaic takes in words, as a `tl!` literal
    /// can't take the constant: it fails when the limit changes, saying where to edit.
    #[test]
    fn the_mosaic_description_names_the_panel_limit() {
        use rustgis_engine::cmd::layout::PUBLICATION_MAX_PANELS;
        let word = match PUBLICATION_MAX_PANELS {
            6 => "six",
            n => panic!("a mosaic takes {n} panels now: edit the Mosaic description in `publication_style`, and this test"),
        };
        assert!(publication_style("mosaic").unwrap().1.contains(word));
    }

    /// Publish › Text › Dynamic Text › Layer statistic adds a text holding the token picked, from
    /// the layers of the first frame's map (#3036); a layout with no frame has no such section.
    #[test]
    fn publish_dynamic_text_adds_a_layer_statistic() {
        use rustgis_engine::map::layout::ElementKind;
        let mut app = RustGisApp::with_sample();
        app.run("layout.new", json!({"name": "Figures"})).unwrap();
        let li = app.session.active_layout.unwrap();
        let before = app.session.project.layouts[li].elements.len();
        let mut h = tab_harness(app, layout_groups);
        for step in ["Dynamic Text", "Layer statistic", "Cities", "Count  {count:Cities}"] {
            h.get_by_label(step).click();
            h.run();
        }
        let elements = &h.state().session.project.layouts[li].elements;
        assert_eq!(elements.len(), before + 1);
        assert!(matches!(&elements.last().unwrap().kind, ElementKind::Text { text, .. } if text == "{count:Cities}"));
        assert_eq!(h.state().layout.selected, Some(elements.last().unwrap().id));
        assert!(h.query_by_label("Layer statistic").is_none(), "the menu closes");

        let frame = h.state().session.project.layouts[li].first_frame().unwrap();
        h.state_mut().run("layout.removeElement", json!({"layout": li, "element": frame})).unwrap();
        h.run();
        h.get_by_label("Dynamic Text").click();
        h.run();
        assert!(h.query_by_label_contains("Map scale").is_some(), "the menu is open");
        assert!(h.query_by_label("Layer statistic").is_none(), "no frame, no layers");
    }

    /// Publish › Map Frames › Extent Indicator ticks the frames outlined already, and at the
    /// limit takes no other (#3394).
    #[test]
    fn the_extent_indicator_menu_ticks_outlined_frames_and_stops_at_the_limit() {
        use egui_kittest::kittest::NodeT;
        use rustgis_engine::map::layout::MAX_EXTENT_INDICATORS;
        let mut app = RustGisApp::with_sample();
        app.run("layout.new", json!({"name": "Key"})).unwrap();
        let li = app.session.active_layout.unwrap();
        let overview = app.session.project.layouts[li].first_frame().unwrap();
        let frames: Vec<u64> = (0..=MAX_EXTENT_INDICATORS)
            .map(|_| app.run("layout.addFrame", json!({"x": 20, "y": 20, "w": 40, "h": 30})).unwrap()["element"].as_u64().unwrap())
            .collect();
        for of in &frames[..MAX_EXTENT_INDICATORS - 1] {
            app.run("layout.addElement", json!({"kind": "extentIndicator", "frame": overview, "of": of})).unwrap();
        }
        app.layout.selected = Some(overview);
        let label = |app: &RustGisApp, id: u64| format!("{} ({id})", app.session.project.layouts[li].element(id as u32).unwrap().name);
        let outlined = label(&app, frames[0]);
        let spare = [label(&app, frames[MAX_EXTENT_INDICATORS - 1]), label(&app, frames[MAX_EXTENT_INDICATORS])];
        let mut h = tab_harness(app, layout_groups);
        // Room for the whole menu: a click outside the window doesn't reach its item.
        h.set_size(vec2(2400.0, 1400.0));
        h.run();
        h.get_by_label("Extent Indicator").click();
        h.run();
        assert!(h.get_by_label(&outlined).accesskit_node().is_disabled(), "outlined already");
        assert!(!h.get_by_label(&spare[1]).accesskit_node().is_disabled(), "room for one more");
        h.get_by_label(&spare[0]).click();
        h.run();
        h.get_by_label("Extent Indicator").click();
        h.run();
        let kind = &h.state().session.project.layouts[li].element(overview).unwrap().kind;
        assert_eq!(kind.extent_indicators().len(), MAX_EXTENT_INDICATORS);
        assert!(h.get_by_label(&spare[1]).accesskit_node().is_disabled(), "at the limit");
    }

    /// New Layout › Publication Layout › a sheet › a style makes that sheet in that style, titled
    /// with the map's name; a figure has no styles to pick and is made at once.
    #[test]
    fn a_publication_sheet_is_made_in_the_style_picked() {
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1600.0, 1000.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                ui.horizontal(|ui| project_group(app, ui));
            },
            cities(),
        );
        h.run();
        let open = |h: &mut egui_kittest::Harness<'static, RustGisApp>, path: &[&str]| {
            h.get_by_label("New Layout").click();
            h.run();
            // A size is listed twice, New Layout's page and Publication Layout's sheet: the
            // latter, the menu opened last.
            for row in path {
                h.query_all_by_label(row).last().unwrap_or_else(|| panic!("{row}")).hover();
                h.run();
            }
        };
        let before = h.state().session.project.layouts.len();
        open(&mut h, &["Publication Layout", "A4 (210 × 297 mm)"]);
        // The styles under Portrait first, then under Landscape (#2309).
        assert_eq!(h.query_all_by_label("Panel").count(), 2);
        h.query_all_by_label("Panel").next().unwrap().click();
        h.run();
        let app = h.state();
        assert_eq!(app.session.project.layouts.len(), before + 1);
        let l = app.session.project.layouts.last().unwrap();
        assert!(l.elements.iter().any(|e| e.name == "Panel Box"), "the panel style");
        assert!((l.width, l.height) == (210.0, 297.0), "an A4 portrait sheet: {} × {}", l.width, l.height);
        assert!(
            l.elements.iter().any(|e| matches!(&e.kind, rustgis_engine::map::layout::ElementKind::Text { text, .. } if text == "{map}")),
            "titled with the map's name as {{map}}, so a rename of the map changes it"
        );
        assert_eq!(app.ui.tab, "Publish");
        assert!(h.query_by_label("Banner").is_none(), "the menu closed");
        // A size in inches, turned landscape.
        open(&mut h, &["Publication Layout", "Tabloid (279 × 432 mm)"]);
        h.query_all_by_label("Classic").last().unwrap().click();
        h.run();
        let l = h.state().session.project.layouts.last().unwrap();
        assert!((l.width, l.height) == (431.8, 279.4), "a Tabloid landscape sheet: {} × {}", l.width, l.height);
        // A figure: no styles under it.
        open(&mut h, &["Publication Layout"]);
        h.get_by_label("Journal figure, 1 column (90 mm)").click();
        h.run();
        assert_eq!(h.state().session.project.layouts.len(), before + 3);
        let l = h.state().session.project.layouts.last().unwrap();
        assert!(l.elements.iter().all(|e| e.name != "Panel Box" && e.name != "Title"), "a figure, its title left to the caption");
    }

    /// New Layout › Layout Wizard…, the menu's first row (#3115) and no longer in the
    /// Publication Layout submenu, opens the wizard and closes the menu, with nothing made yet
    /// (#2850).
    #[test]
    fn the_new_layout_menu_opens_the_wizard() {
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1600.0, 1000.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                ui.horizontal(|ui| project_group(app, ui));
            },
            cities(),
        );
        h.run();
        let before = h.state().session.project.layouts.len();
        h.get_by_label("New Layout").click();
        h.run();
        h.get_by_label("Publication Layout").hover();
        h.run();
        // One row, the submenu open or not, above the first page size.
        let wizard = h.get_by_label("Layout Wizard…").rect();
        let (_, first, w, height) = rustgis_engine::map::layout::PAGES[0];
        let page = h.query_all_by_label(&page_label(first, w, height)).next().expect("the page sizes").rect();
        assert!(wizard.max.y <= page.min.y, "the wizard at {wizard:?}, the first page size at {page:?}");
        h.get_by_label("Layout Wizard…").click();
        h.run();
        assert_eq!(h.state().dialogs.open, Some("publicationWizard"));
        assert!(h.state().dialogs.publication.is_some());
        assert_eq!(h.state().session.project.layouts.len(), before, "nothing made yet");
        assert!(h.query_by_label("Layout Wizard…").is_none(), "the menu closed");
    }

    /// Publish › New › Layout Wizard… comes before the reports, so it needs no scrolling with no
    /// layout open, and opens the wizard, with nothing made yet (#3115).
    #[test]
    fn the_publish_tab_opens_the_wizard() {
        let mut h = tab_harness(cities(), publish_tab);
        let before = h.state().session.project.layouts.len();
        let wizard = h.get_by_label("Layout Wizard…").rect();
        let report = h.get_by_label("New Report").rect();
        assert!(wizard.max.x <= report.min.x, "the wizard at {wizard:?}, New Report at {report:?}");
        assert!(wizard.max.x <= 1366.0, "the wizard at {wizard:?}, past a 1366 px window");
        h.get_by_label("Layout Wizard…").click();
        h.run();
        assert_eq!(h.state().dialogs.open, Some("publicationWizard"));
        assert!(h.state().dialogs.publication.is_some());
        assert_eq!(h.state().session.project.layouts.len(), before, "nothing made yet");
    }

    /// A submenu of short rows (a sheet's styles) opens at least SUBMENU_MIN_W wide, not as a
    /// strip, and the row opening it is as tall as the menu's other rows (#2398).
    #[test]
    fn a_submenu_of_short_rows_is_not_a_strip() {
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1600.0, 1000.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                ui.horizontal(|ui| project_group(app, ui));
            },
            cities(),
        );
        h.run();
        h.get_by_label("New Layout").click();
        h.run();
        // A size is listed twice, New Layout's page and Publication Layout's sheet: the latter.
        for row in ["Publication Layout", "Letter (216 × 279 mm)"] {
            h.query_all_by_label(row).last().unwrap_or_else(|| panic!("{row}")).hover();
            h.run();
        }
        // A menu's rows fill its width, so a style's row is as wide as the submenu: at least the
        // 100 pt agreed in #2398 (written here, not read from the constant), less rounding.
        let style = h.query_all_by_label("Panel").next().expect("the sheet's styles").rect();
        assert!(style.width() >= 99.5, "a style's row is {} px wide", style.width());
        // A row opening a submenu is as tall as the plain rows beside it.
        let sheet = h.query_all_by_label("Letter (216 × 279 mm)").last().unwrap().rect();
        let figure = h.get_by_label("Journal figure, 1 column (90 mm)").rect();
        let (sheet, figure) = (sheet.height(), figure.height());
        assert!((sheet - figure).abs() < 0.5, "a sheet's row is {sheet} px tall, a figure's {figure}");
    }

    /// In a menu of `menu_item` rows (Report Section), the row opening a submenu is as tall as
    /// the rows beside it (#2398).
    #[test]
    fn a_submenu_row_is_as_tall_as_the_menu_items_beside_it() {
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1600.0, 1000.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                ui.horizontal(|ui| report_group(app, ui));
            },
            cities(),
        );
        h.run();
        h.get_by_label("Report Section").click();
        h.run();
        let opener = h.get_by_label("Existing Template").rect().height();
        let item = h.get_by_label("New Template (a layout page)").rect().height();
        assert!((opener - item).abs() < 0.5, "Existing Template is {opener} px tall, New Template {item}");
    }

    #[test]
    fn saved_hidden_tabs_never_hide_the_fixed_tabs() {
        let saved = ["Settings", "Help", "Edit", "Share", "Edit"].iter().map(|t| t.to_string()).collect();
        assert_eq!(current_hidden_tabs(saved), vec!["Edit".to_string(), "Publish".to_string()]);
    }

    /// A press and release at `at`, as a mouse does in separate frames (`held`), or in one frame
    /// (a quick tap). `finger`: no hover before the press and `PointerGone` after the release, as a
    /// finger tap in a browser gives.
    fn tap_at(h: &mut egui_kittest::Harness<'_, RustGisApp>, at: egui::Pos2, held: bool, finger: bool) {
        let button =
            |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        if !finger {
            h.event(egui::Event::PointerMoved(at));
            h.step();
        }
        if held {
            h.event(button(true));
            h.step();
            h.step();
            h.event(button(false));
        } else {
            h.input_mut().events.extend([button(true), button(false)]);
        }
        if finger {
            h.step();
            h.event(egui::Event::PointerGone);
        }
        h.run();
    }

    fn cities_heat(h: &egui_kittest::Harness<'_, RustGisApp>) -> rustgis_engine::map::effects::HeatMap {
        h.state().session.map().layer_by_name("Cities").unwrap().aggregation.as_ref().unwrap().heat.clone().unwrap()
    }

    /// Heat Map's Weight and Colours open inside the menu and take a pick, by mouse, by a quick tap
    /// and by a finger tap, and the menu stays until a click outside it (#4529): a dropdown's list is
    /// a popup of its own, and egui keeps one popup open, so it closed the menu instead.
    #[test]
    fn a_heat_map_menu_choice_opens_and_takes_a_pick() {
        for (held, finger) in [(true, false), (false, false), (false, true)] {
            let mut app = cities();
            app.run("layer.aggregation", json!({"layer": "Cities", "shape": "heatmap"})).unwrap();
            let mut h = tab_harness(app, feature_style_groups);
            h.get_by_label("Heat Map").click();
            h.run();
            assert!(h.query_by_label("Radius").is_some(), "the menu opens");
            let at = h.query_all_by_label_contains("Weight").next().unwrap().rect().center();
            tap_at(&mut h, at, held, finger);
            assert!(h.query_by_label("Radius").is_some(), "the menu is still shown (held: {held}, finger: {finger})");
            assert!(h.query_by_label("pop_max").is_some(), "the Weight list is shown (held: {held}, finger: {finger})");
            let at = h.get_by_label("pop_max").rect().center();
            tap_at(&mut h, at, held, finger);
            assert_eq!(cities_heat(&h).weight.as_deref(), Some("\"pop_max\""), "held: {held}, finger: {finger}");
            assert!(h.query_by_label("Radius").is_some(), "the menu stays (held: {held}, finger: {finger})");
            assert!(h.query_by_label("pop_max").is_some(), "the Weight list stays (held: {held}, finger: {finger})");
            let at = h.query_all_by_label_contains("Colours").next().unwrap().rect().center();
            tap_at(&mut h, at, held, finger);
            assert!(h.query_by_label("Lagoon").is_some(), "the Colours list is shown (held: {held}, finger: {finger})");
            let at = h.get_by_label("Lagoon").rect().center();
            tap_at(&mut h, at, held, finger);
            assert_eq!(cities_heat(&h).ramp, rustgis_engine::map::Ramp::Lagoon, "held: {held}, finger: {finger}");
            assert!(h.query_by_label("Radius").is_some(), "the menu stays (held: {held}, finger: {finger})");
            // A click on an empty point well below the menu still closes it.
            tap_at(&mut h, egui::pos2(1200.0, 850.0), held, finger);
            assert!(h.query_by_label("Radius").is_none(), "a click outside closes the menu (held: {held}, finger: {finger})");
        }
    }

    /// The issue's keyboard path: Space or Enter on the focused Weight row opens its list in the
    /// menu. (Tab alone doesn't reach the row: with nothing focused it leaves an open menu.)
    #[test]
    fn a_heat_map_choice_opens_from_the_keyboard() {
        // A fresh app and harness for each: after Space, focus is on the list's first row, where
        // Enter would pick it.
        for key in [egui::Key::Space, egui::Key::Enter] {
            let mut app = cities();
            app.run("layer.aggregation", json!({"layer": "Cities", "shape": "heatmap"})).unwrap();
            let mut h = tab_harness(app, feature_style_groups);
            h.get_by_label("Heat Map").click();
            h.run();
            h.query_all_by_label_contains("Weight").next().unwrap().focus();
            h.run();
            h.key_press(key);
            h.run();
            assert!(h.query_by_label("pop_max").is_some(), "{key:?} opens the list");
            assert!(h.query_by_label("Radius").is_some(), "{key:?} keeps the menu");
        }
    }

    /// Cities, its heat map on, with 60 more numeric fields `n00`..`n59`: a Weight list taller
    /// than the window.
    fn cities_sixty_fields() -> RustGisApp {
        let mut app = cities();
        for i in 0..60 {
            app.run("edit.addField", json!({"layer": "Cities", "name": format!("n{i:02}"), "type": "double"})).unwrap();
        }
        app.run("layer.aggregation", json!({"layer": "Cities", "shape": "heatmap"})).unwrap();
        app
    }

    /// A Weight list longer than the window scrolls, so its last row can be reached and picked by
    /// the pointer, the keyboard, the wheel and a finger, and its rows never wrap.
    #[test]
    fn a_long_submenu_keeps_its_last_row_in_reach() {
        let window = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(2400.0, 900.0));
        let mut h = tab_harness(cities_sixty_fields(), feature_style_groups);
        h.get_by_label("Heat Map").click();
        h.run();
        h.query_all_by_label_contains("Weight").next().unwrap().click();
        h.run();
        let opener = h.query_all_by_label_contains("Weight: ").next().unwrap().rect().height();
        let rows = std::iter::once("None (1 each)".to_string())
            .chain(["pop_max", "worldcity", "megacity"].map(String::from))
            .chain((0..60).map(|i| format!("n{i:02}")));
        for row in rows {
            let height = h.get_by_label(&row).rect().height();
            assert!((height - opener).abs() < 0.5, "{row} is as tall as the menu's rows ({opener}), unwrapped: {height}");
        }
        h.get_by_label("n59").scroll_to_me();
        h.run();
        let r = h.get_by_label("n59").rect();
        assert!(window.contains_rect(r), "the last row is in the window: {r:?}");
        h.get_by_label("n59").click();
        h.run();
        assert_eq!(cities_heat(&h).weight.as_deref(), Some("\"n59\""));

        // The keyboard, on a fresh app and harness (the list above is scrolled to its end).
        let mut h = tab_harness(cities_sixty_fields(), feature_style_groups);
        h.get_by_label("Heat Map").click();
        h.run();
        h.query_all_by_label_contains("Weight").next().unwrap().focus();
        h.run();
        h.key_press(egui::Key::Space);
        h.run();
        let r = h.get_by_label("n59").rect();
        assert!(!window.contains_rect(r), "the last row starts out of the window: {r:?}");
        // Up from the first row wraps to the last.
        h.key_press(egui::Key::ArrowUp);
        h.run();
        let r = h.get_by_label("n59").rect();
        assert!(h.get_by_label("n59").is_focused(), "the last row has focus");
        assert!(window.contains_rect(r), "the focused last row is in the window: {r:?}");
        // The wheel still scrolls the list afterwards.
        h.event(egui::Event::PointerMoved(r.center()));
        h.run();
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, 2000.0),
            modifiers: Default::default(),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
        });
        // The scroll animates over a few frames, past `run`'s 4; a focus step that pulled the list
        // back every frame would leave n00 out of the window.
        h.run_steps(10);
        let top = h.get_by_label("n00").rect();
        assert!(window.contains_rect(top), "the wheel scrolled back up to n00: {top:?}");

        // A finger drag, on a fresh app and harness: scrolls and picks nothing. egui drag-scrolls
        // on touch only, so the touch events go with the pointer's, as a browser sends them.
        let mut h = tab_harness(cities_sixty_fields(), feature_style_groups);
        h.get_by_label("Heat Map").click();
        h.run();
        h.query_all_by_label_contains("Weight").next().unwrap().click();
        h.run();
        let before = h.get_by_label("n00").rect();
        let mut at = h.get_by_label("pop_max").rect().center();
        let touch = |phase, pos| egui::Event::Touch { device_id: egui::TouchDeviceId(1), id: egui::TouchId(1), phase, pos, force: None };
        let button =
            |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        h.event(touch(egui::TouchPhase::Start, at));
        h.event(button(at, true));
        h.step();
        for _ in 0..10 {
            at.y -= 20.0;
            h.event(touch(egui::TouchPhase::Move, at));
            h.event(egui::Event::PointerMoved(at));
            h.step();
        }
        h.event(touch(egui::TouchPhase::End, at));
        h.event(button(at, false));
        h.step();
        h.event(egui::Event::PointerGone);
        h.run();
        let after = h.get_by_label("n00").rect();
        assert!(after.min.y < before.min.y - 100.0, "the drag scrolled the list: {before:?} -> {after:?}");
        assert!(h.query_by_label("Radius").is_some(), "the menu stays after a drag");
        assert_eq!(cities_heat(&h).weight, None, "a drag picks nothing");
    }

    /// The Primary Symbology submenu, in a menu that closes on any click, scrolls a long field list
    /// within the window, stays open on a press on its bar, and reaches its last field (#5182).
    #[test]
    fn a_long_graduated_colors_submenu_reaches_its_last_field() {
        let window = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(2400.0, 900.0));
        let mut h = tab_harness(cities_sixty_fields(), feature_style_groups);
        h.query_all_by_label_contains("Primary").next().unwrap().click();
        h.run();
        h.query_all_by_label_contains("Graduated Colors").next().unwrap().hover();
        h.run_steps(3);
        let r = h.get_by_label("n59").rect();
        assert!(!window.contains_rect(r), "the last field starts out of the window: {r:?}");
        // A press on the submenu's scroll bar keeps the whole menu open.
        let row = h.get_by_label("n03").rect();
        let bar = egui::pos2(row.max.x + 7.0, row.center().y);
        h.event(egui::Event::PointerMoved(bar));
        h.run();
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: bar, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() });
            h.run();
        }
        h.run_steps(2);
        assert!(h.query_by_label("n59").is_some(), "a press on the submenu bar keeps the menu open");
        h.get_by_label("n59").scroll_to_me();
        h.run();
        let r = h.get_by_label("n59").rect();
        assert!(window.contains_rect(r), "the last field is in the window: {r:?}");
        h.get_by_label("n59").click();
        h.run_steps(3);
        assert!(h.query_all_by_label_contains("Graduated Colors").next().is_none(), "the menu closes");
    }

    /// Two rasters, "DEM A" then "DEM B" (each added on top, so "DEM B" is listed first).
    fn add_two_rasters(app: &mut RustGisApp) {
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.5, pixel_height: -0.5 };
        for name in ["DEM A", "DEM B"] {
            let r = Raster::new(name, 2, 2, vec![vec![0.0; 4]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
            app.session.map_mut().add_raster(name, rustgis_engine::map::RasterLayer::from_path(r, "x.tif"));
        }
    }

    /// Edit's Elevation menu marks None, Constant, or the particular raster surface currently in
    /// use, leaving the other raster unmarked (#5346).
    #[test]
    fn the_elevation_menu_marks_where_new_features_get_their_heights() {
        use egui::accesskit::{Role, Toggled};
        use egui_kittest::kittest::NodeT;

        let rows = ["None", "Constant…", "Surface: DEM B", "Surface: DEM A"];
        for (mode, opener, current) in
            [("none", "None", "None"), ("constant", "Constant", "Constant…"), ("surface", "Surface", "Surface: DEM A")]
        {
            let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
            add_two_rasters(&mut app);
            match mode {
                "constant" => app.run("edit.elevation", json!({"mode": "constant", "z": 12.0})).unwrap(),
                "surface" => app.run("edit.elevation", json!({"mode": "surface", "surface": "DEM A"})).unwrap(),
                _ => Value::Null,
            };
            let mut h = tab_harness(app, edit_tab);
            h.get_by_label(opener).click();
            h.run_steps(3);

            for label in rows {
                let row = h.get_by_role_and_label(Role::RadioButton, label);
                let selected = label == current;
                assert_eq!(row.accesskit_node().toggled(), Some(if selected { Toggled::True } else { Toggled::False }), "{mode}: {label}");
                let shapes = crate::widgets::menu_shapes(h.output(), row.rect());
                assert_eq!(crate::widgets::dots_in(&shapes, row.rect()).len(), usize::from(selected), "{mode}: {label}");
            }
        }
    }

    /// Cities with `count` empty polygon layers, named in their insertion order.
    fn add_polygon_layers(app: &mut RustGisApp, count: usize) {
        use rustgis_engine::data::Dataset;
        for i in 0..count {
            app.session.map_mut().add_dataset(Dataset::new(format!("Mask {i:02}"), GeometryType::Polygon, vec![]));
        }
    }

    /// A field list past 12 rows has a filter box, which a click leaves open and typing narrows,
    /// case ignored (#5255).
    #[test]
    fn a_long_field_submenu_has_a_filter_box_that_narrows_its_rows() {
        use egui::accesskit::Role;
        let mut app = cities_sixty_fields();
        // Values to graduate by.
        app.run("edit.calculateField", json!({"layer": "Cities", "field": "n59", "expression": "pop_max"})).unwrap();
        let mut h = tab_harness(app, feature_style_groups);
        let open = |h: &mut egui_kittest::Harness<'static, RustGisApp>| {
            h.query_all_by_label_contains("Primary").next().unwrap().click();
            h.run();
            h.query_all_by_label_contains("Graduated Colors").next().unwrap().hover();
            h.run_steps(3);
        };
        open(&mut h);
        let at = h.get_by_role_and_label(Role::TextInput, "Search fields").rect();
        h.get_by_role_and_label(Role::TextInput, "Search fields").click();
        h.run_steps(3);
        assert!(h.query_by_label("n00").is_some(), "a click in the box keeps the list open");
        h.event(egui::Event::Text("N5".into()));
        h.run_steps(3);
        for row in ["n50", "n59"] {
            assert!(h.query_by_label(row).is_some(), "{row} contains the text");
        }
        for row in ["n00", "pop_max"] {
            assert!(h.query_by_label(row).is_none(), "{row} doesn't contain the text");
        }
        assert_eq!(h.get_by_role_and_label(Role::TextInput, "Search fields").rect().min, at.min, "the box stays where it was");
        h.get_by_label("n59").click();
        h.run_steps(3);
        assert!(h.query_by_role_and_label(Role::TextInput, "Search fields").is_none(), "a pick closes the menu");
        let app = h.state();
        let layer = app.session.active_layer.and_then(|id| app.session.map().layer(id)).unwrap();
        assert_eq!(layer.renderer.field(), Some("n59"));
        open(&mut h);
        assert!(h.query_by_label("n00").is_some(), "the reopened list is whole");
        assert_eq!(h.get_by_role_and_label(Role::TextInput, "Search fields").value().unwrap_or_default(), "", "and the box is empty");
    }

    /// A short field list has no filter box (#5255).
    #[test]
    fn a_short_field_submenu_has_no_filter_box() {
        let mut h = tab_harness(cities(), feature_style_groups);
        h.query_all_by_label_contains("Primary").next().unwrap().click();
        h.run();
        h.query_all_by_label_contains("Graduated Colors").next().unwrap().hover();
        h.run_steps(3);
        assert!(h.query_by_label("pop_max").is_some(), "the list is open");
        assert!(h.query_by_role(egui::accesskit::Role::TextInput).is_none());
    }

    /// From the keyboard the list opens with the cursor in the filter box; Enter picks nothing
    /// there, ↓ goes on to the first row, past the box's ✕, and Enter picks it (#5255).
    #[test]
    fn a_filter_box_passes_the_arrows_on_to_its_rows() {
        use egui::accesskit::Role;
        let mut h = tab_harness(cities_sixty_fields(), feature_style_groups);
        h.get_by_label("Heat Map").click();
        h.run();
        h.query_all_by_label_contains("Weight").next().unwrap().focus();
        h.run();
        h.key_press(egui::Key::Space);
        h.run_steps(3);
        let field = |h: &egui_kittest::Harness<'static, RustGisApp>| {
            h.get_by_role_and_label(Role::TextInput, "Search fields").value().unwrap_or_default()
        };
        assert!(h.get_by_role_and_label(Role::TextInput, "Search fields").is_focused(), "the box has the cursor");
        assert_eq!(field(&h), "", "the Space that opened the list isn't typed");
        h.event(egui::Event::Text("n5".into()));
        h.run_steps(3);
        h.key_press(egui::Key::Enter);
        h.run_steps(3);
        assert_eq!(cities_heat(&h).weight, None, "Enter in the box picks nothing");
        assert!(h.get_by_role_and_label(Role::TextInput, "Search fields").is_focused(), "and keeps the cursor there");
        // None stays, filtered or not, and is the first row.
        h.key_press(egui::Key::ArrowDown);
        h.run_steps(3);
        assert!(h.get_by_label("None (1 each)").is_focused(), "\u{2193} goes to the first row");
        h.key_press(egui::Key::ArrowDown);
        h.run_steps(3);
        assert!(h.get_by_label("n50").is_focused(), "then to the first field that matches");
        h.key_press(egui::Key::Enter);
        h.run_steps(3);
        assert_eq!(cities_heat(&h).weight.as_deref(), Some("\"n50\""));
        assert_eq!(field(&h), "n5", "a settings menu stays open, and so does its filter");
    }

    /// A held Escape clears the filter and no more: its repeats leave the menu open, without the
    /// global shortcuts too (#5255).
    #[test]
    fn a_held_escape_only_clears_the_filter() {
        let mut h = tab_harness(cities_sixty_fields(), feature_style_groups);
        h.query_all_by_label_contains("Primary").next().unwrap().click();
        h.run();
        h.query_all_by_label_contains("Graduated Colors").next().unwrap().hover();
        h.run_steps(3);
        h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search fields").click();
        h.run_steps(3);
        h.event(egui::Event::Text("n5".into()));
        h.run_steps(3);
        assert!(h.query_by_label("n00").is_none(), "the list is filtered");
        for _ in 0..2 {
            h.key_down(egui::Key::Escape);
            h.run_steps(3);
            assert!(h.query_by_label("n00").is_some(), "the text is cleared and the menu stays open");
        }
        h.key_up(egui::Key::Escape);
        h.run_steps(3);
        h.key_press(egui::Key::Escape);
        h.run_steps(3);
        assert!(h.query_by_label("n00").is_none(), "a new press closes the menu");
    }

    /// Text no row contains says so, keeps the rows that always stay, and ✕ brings the list back;
    /// colour ramps are matched by name too (#5255).
    #[test]
    fn a_filter_nothing_matches_says_so() {
        use egui::accesskit::Role;
        for (opener, hint, nothing, fixed) in
            [("Weight", "Search fields", "No fields match", Some("None (1 each)")), ("Colours", "Search", "No matches", None)]
        {
            let mut h = tab_harness(cities_sixty_fields(), feature_style_groups);
            h.get_by_label("Heat Map").click();
            h.run();
            h.query_all_by_label_contains(opener).next().unwrap().click();
            h.run_steps(3);
            let rows = h.query_all_by_role(Role::RadioButton).count();
            h.get_by_role_and_label(Role::TextInput, hint).click();
            h.run_steps(3);
            h.event(egui::Event::Text("no such row".into()));
            h.run_steps(3);
            assert!(h.query_by_label(nothing).is_some(), "{opener}: {nothing}");
            if let Some(fixed) = fixed {
                assert!(h.query_by_label(fixed).is_some(), "{opener}: {fixed} stays");
            }
            h.get_by_label("Clear").click();
            h.run_steps(3);
            assert!(h.query_by_label(nothing).is_none(), "{opener}: ✕ clears the text");
            assert_eq!(h.query_all_by_role(Role::RadioButton).count(), rows, "{opener}: the list is whole again");
        }
    }

    /// A filtered band list sends the number of the band picked, not of its place in the list
    /// (#5255).
    #[test]
    fn a_filtered_band_list_sends_the_bands_own_number() {
        use egui::accesskit::Role;
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.5, pixel_height: -0.5 };
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let r = Raster::new("Scene", 2, 2, vec![vec![0.0; 4]; 13], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        app.session.map_mut().add_raster("Scene", rustgis_engine::map::RasterLayer::from_path(r, "x.tif"));
        app.run("layer.select", json!({"layer": "Scene"})).unwrap();
        let mut h = tab_harness(app, raster_style_groups);
        h.get_by_label_contains("Combination").click();
        h.run();
        h.get_by_label("Red").hover();
        h.run_steps(3);
        h.get_by_role_and_label(Role::TextInput, "Search").click();
        h.run_steps(3);
        h.event(egui::Event::Text("13".into()));
        h.run_steps(3);
        assert!(h.query_by_label("Band 1").is_none(), "only the bands that match stay");
        h.get_by_label("Band 13").click();
        h.run_steps(3);
        let app = h.state();
        let layer = app.session.active_layer.and_then(|id| app.session.map().layer(id)).unwrap();
        let style = &layer.raster.as_ref().unwrap().style;
        assert!(matches!(style.renderer, RasterRenderer::Rgb { red: 12, .. }), "{:?}", style.renderer);
    }

    /// Long polygon choices stay in their scrolling submenu, leaving the raster form in the
    /// window; the submenu shows its current polygon and a pick closes the menu (#5351).
    #[test]
    fn the_masking_menus_polygon_choices_stay_in_a_submenu() {
        let mut app = cities();
        add_polygon_layers(&mut app, 30);
        add_two_rasters(&mut app);
        let mut h = tab_harness(app, feature_style_groups);
        h.get_by_label("Masking").click();
        h.run_steps(3);
        assert!(h.query_by_label("Mask 00").is_none(), "polygon choices start inside a closed submenu");
        let form = h.get_by_label("Mask by Values").rect();
        assert!(h.ctx.content_rect().contains_rect(form), "the raster form stays in the window: {form:?}");

        h.get_by_label("Polygon layer").click();
        h.run_steps(3);
        h.get_by_label("Mask 00").scroll_to_me();
        h.run();
        let last = h.get_by_label("Mask 00").rect();
        assert!(h.ctx.content_rect().contains_rect(last), "the last polygon choice can be reached: {last:?}");
        h.get_by_label("Mask 00").click();
        h.run_steps(3);
        assert!(h.query_by_label("Mask by Values").is_none(), "a polygon pick closes the masking menu");
        assert_eq!(h.state().session.map().layer_by_name("Cities").unwrap().mask.as_deref(), Some("Mask 00"));

        h.get_by_label("Masking").click();
        h.run_steps(3);
        assert!(h.query_by_label("Polygon layer: Mask 00").is_some(), "the submenu names the current polygon");
    }

    /// Empty polygon and raster lists do not leave empty submenus, and a raster mask does not
    /// make the polygon submenu name a polygon (#5351).
    #[test]
    fn the_masking_menu_handles_empty_lists_and_a_raster_mask() {
        let mut app = cities();
        let city = app.session.map().layer_by_name("Cities").unwrap().id;
        let polygons: Vec<u32> = app
            .session
            .map()
            .layers
            .iter()
            .filter(|layer| layer.id != city && layer.geometry_type() == GeometryType::Polygon)
            .map(|layer| layer.id)
            .collect();
        for polygon in polygons {
            app.run("layer.remove", json!({"layer": polygon})).unwrap();
        }
        let mut h = tab_harness(app, feature_style_groups);
        h.get_by_label("Masking").click();
        h.run_steps(3);
        assert!(h.query_by_label_contains("Polygon layer").is_none(), "there is no empty polygon submenu");
        assert!(h.query_by_label("Add a raster to mask by its values.").is_some());

        let mut app = cities();
        add_two_rasters(&mut app);
        let city = app.session.map().layer_by_name("Cities").unwrap().id;
        app.session.map_mut().layer_mut(city).unwrap().raster_mask =
            Some(ValueMask { raster: "DEM A".into(), min: None, max: None, inside: true, feather: 0.0 });
        let mut h = tab_harness(app, feature_style_groups);
        h.get_by_label("Masking").click();
        h.run_steps(3);
        assert!(h.query_by_label("Polygon layer").is_some(), "a raster mask does not name a polygon in the submenu label");
        assert!(h.query_by_label_contains("Polygon layer:").is_none());
    }

    /// Masking's raster is a radio row in the menu, a pick keeps the menu open, and "Mask by
    /// Values" masks by it (#4529); a mask raster no longer in the map still shows.
    #[test]
    fn the_masking_menus_raster_choice_takes_a_pick() {
        for held in [true, false] {
            let mut app = cities();
            add_two_rasters(&mut app);
            let mut h = tab_harness(app, feature_style_groups);
            h.get_by_label("Masking").click();
            h.run();
            assert!(h.query_by_role_and_label(egui::accesskit::Role::RadioGroup, "Raster").is_none(), "the raster list starts closed");
            h.get_by_role_and_label(egui::accesskit::Role::Button, "Raster: DEM B").click();
            h.run();
            h.get_by_role_and_label(egui::accesskit::Role::RadioGroup, "Raster");
            let at = h.get_by_label("DEM A").rect().center();
            tap_at(&mut h, at, held, false);
            assert!(h.query_by_label("Mask by Values").is_some(), "the menu is still shown (held: {held})");
            h.get_by_label("Mask by Values").click();
            h.run();
            let mask = h.state().session.map().layer_by_name("Cities").unwrap().raster_mask.clone();
            assert_eq!(mask.map(|m| m.raster), Some("DEM A".to_string()), "held: {held}");
        }
        let mut app = cities();
        add_two_rasters(&mut app);
        let a = app.session.map().layer_by_name("DEM A").unwrap().id;
        app.run("layer.remove", json!({"layer": a})).unwrap();
        // A project or layer file can name a mask raster not present in the map; the menu still
        // shows it as a disabled row.
        let cities_id = app.session.map().layer_by_name("Cities").unwrap().id;
        app.session.map_mut().layer_mut(cities_id).unwrap().raster_mask =
            Some(rustgis_engine::map::effects::ValueMask { raster: "DEM A".into(), min: None, max: None, inside: true, feather: 0.0 });
        app.run("layer.select", json!({"layer": "Cities"})).unwrap();
        let mut h = tab_harness(app, feature_style_groups);
        h.get_by_label("Masking").click();
        h.run();
        h.get_by_role_and_label(egui::accesskit::Role::Button, "Raster: DEM A (not in the map)").click();
        h.run();
        assert!(h.query_by_label("DEM A (not in the map)").is_some(), "the mask's raster still shows");
    }

    /// One vector layer and no rasters, its mask as given.
    fn one_vector_layer(mask: Option<ValueMask>) -> (RustGisApp, u32) {
        use rustgis_engine::data::Dataset;

        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let id = app.session.map_mut().add_dataset(Dataset::new("Cities", GeometryType::Point, vec![]));
        app.session.map_mut().layer_mut(id).unwrap().raster_mask = mask;
        app.run("layer.select", json!({"layer": id})).unwrap();
        (app, id)
    }

    /// A mask whose raster is not in the map.
    fn missing_mask() -> Option<ValueMask> {
        Some(ValueMask { raster: "DEM A".into(), min: Some(250.0), max: None, inside: true, feather: 0.0 })
    }

    /// The layer's mask in the Masking menu, or in a plain Ui as Layer Properties shows it.
    fn mask_form_harness(app: RustGisApp, id: u32, in_menu: bool) -> egui_kittest::Harness<'static, RustGisApp> {
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(600.0, 400.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                let layer = app.session.map().layer(id).unwrap().clone();
                if in_menu {
                    mask_menu(ui, app, &layer);
                } else {
                    raster_mask_form(ui, app, &layer);
                }
            },
            app,
        );
        h.run();
        h
    }

    /// When no rasters remain in the map, a layer whose `raster_mask` names a missing raster
    /// still shows `{name} (not in the map)` in the Masking menu, without an empty ComboBox, and
    /// "No mask" stays reachable (#5375).
    #[test]
    fn a_missing_raster_mask_still_shows_when_no_rasters_remain() {
        use egui::accesskit::Role;

        let (app, id) = one_vector_layer(missing_mask());
        let mut h = mask_form_harness(app, id, true);
        h.get_by_label("Masking").click();
        h.run_steps(3);
        assert!(
            h.query_by_role_and_label(Role::Label, "Raster: DEM A (not in the map)").is_some(),
            "the missing raster's name still shows in the Masking menu"
        );
        assert!(h.query_by_label("Add a raster to mask by its values.").is_some());
        assert!(h.query_all_by_role(Role::ComboBox).next().is_none(), "no empty ComboBox");
        h.get_by_label("No mask").click();
        h.run_steps(3);
        assert!(h.state().session.map().layer(id).unwrap().raster_mask.is_none(), "No mask clears the missing raster mask");
    }

    /// As in the Masking menu, in a plain Ui (#5375).
    #[test]
    fn a_missing_raster_mask_still_shows_in_a_plain_ui() {
        use egui::accesskit::Role;

        let (app, id) = one_vector_layer(missing_mask());
        let h = mask_form_harness(app, id, false);
        assert!(
            h.query_by_role_and_label(Role::Label, "Raster: DEM A (not in the map)").is_some(),
            "the missing raster's name still shows in a plain Ui"
        );
        assert!(h.query_by_label("Add a raster to mask by its values.").is_some());
        assert!(h.query_all_by_role(Role::ComboBox).next().is_none(), "no empty ComboBox in a plain Ui");
    }

    /// Layer Properties' Display tab keeps "No mask" reachable to clear a missing raster (#5375).
    #[test]
    fn layer_properties_clears_a_missing_raster_mask() {
        use egui::accesskit::Role;

        let (mut app, id) = one_vector_layer(missing_mask());
        app.ui.layer_properties_tab = crate::layerprops::Topic::Display;
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(380.0, 600.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                let t = crate::theme::Tokens::light();
                crate::layerprops::show(app, ui, &t);
            },
            app,
        );
        h.run();
        assert!(
            h.query_by_role_and_label(Role::Label, "Raster: DEM A (not in the map)").is_some(),
            "the missing raster's name shows in Layer Properties"
        );
        assert!(h.query_by_label("Add a raster to mask by its values.").is_some());
        h.get_by_role_and_label(Role::ComboBox, "Masking").click();
        h.run();
        h.get_by_label("No mask").click();
        h.run();
        assert!(
            h.state().session.map().layer(id).unwrap().raster_mask.is_none(),
            "No mask in Layer Properties clears the missing raster mask"
        );
    }

    /// With no mask and no rasters, only the hint shows, in the menu and in a plain Ui (#5375).
    #[test]
    fn no_mask_and_no_rasters_show_only_the_hint() {
        use egui::accesskit::Role;

        for in_menu in [true, false] {
            let (app, id) = one_vector_layer(None);
            let mut h = mask_form_harness(app, id, in_menu);
            if in_menu {
                h.get_by_label("Masking").click();
                h.run_steps(3);
            }
            assert!(h.query_by_label("Add a raster to mask by its values.").is_some(), "in_menu: {in_menu}");
            assert!(h.query_by_label_contains("(not in the map)").is_none(), "in_menu: {in_menu}");
            assert!(h.query_all_by_role(Role::ComboBox).next().is_none(), "in_menu: {in_menu}");
            if !in_menu {
                let labels: Vec<_> = h.query_all_by_role(Role::Label).collect();
                assert_eq!(labels.len(), 1, "only the hint label shows when unmasked");
            }
        }
    }

    /// Layer Properties' raster dropdown, with other rasters in the map, says when the mask's
    /// raster is not in it, within the pane also for a long name (#5613); a present one shows its
    /// bare name.
    #[test]
    fn layer_properties_says_when_a_raster_masks_raster_is_not_in_the_map() {
        use egui::accesskit::Role;

        for (raster, shown) in [
            ("DEM A", "DEM A"),
            ("Old DEM", "Old DEM (not in the map)"),
            ("elevation_model_2023_clipped_10m_resampled_bilinear", "elevation_model_2023_clipped_10m_resampled_bilinear (not in the map)"),
        ] {
            let mut app = cities();
            add_two_rasters(&mut app);
            let cities_id = app.session.map().layer_by_name("Cities").unwrap().id;
            app.session.map_mut().layer_mut(cities_id).unwrap().raster_mask =
                Some(ValueMask { raster: raster.into(), min: None, max: None, inside: true, feather: 0.0 });
            app.run("layer.select", json!({"layer": "Cities"})).unwrap();
            app.ui.layer_properties_tab = crate::layerprops::Topic::Display;
            let mut fonts = false;
            let mut h = egui_kittest::Harness::builder().with_size(vec2(320.0, 900.0)).build_ui_state(
                move |ui, app: &mut RustGisApp| {
                    if !fonts {
                        crate::theme::install_fonts(ui.ctx(), &[], None);
                        fonts = true;
                        return;
                    }
                    let t = crate::theme::Tokens::light();
                    crate::layerprops::show(app, ui, &t);
                },
                app,
            );
            h.run();
            let combo = h.get_by_role_and_label(Role::ComboBox, "Raster");
            assert_eq!(combo.value().as_deref(), Some(shown));
            // The Masking dropdown above shows the name too: past the edge, it would widen the pane's contents.
            for combo in [h.get_by_role_and_label(Role::ComboBox, "Masking"), combo] {
                assert!(combo.rect().right() <= 320.0, "{:?} at {:?} is within the pane", combo.value(), combo.rect());
            }
            combo.click();
            h.run();
            h.get_by_label("DEM B").click();
            h.run();
            let combo = h.get_by_role_and_label(Role::ComboBox, "Raster");
            assert_eq!(combo.value().as_deref(), Some("DEM B"), "a present raster picked over {raster}");
        }
    }

    /// In Persian, a missing mask raster's name too long for one line starts on the raster
    /// dropdown's first row, not its last, as the box's own wrapping would put it, and a screen
    /// reader gets it in logical order, without display marks (#5613).
    #[test]
    fn a_long_missing_raster_mask_keeps_its_rows_in_reading_order() {
        use egui::accesskit::Role;
        use rustgis_engine::render::fonts::{ScriptFont, script_font};

        let Some((bytes, _)) = script_font(ScriptFont::Arabic) else {
            // On CI a missing face fails, so the check is never skipped there unseen.
            assert!(std::env::var_os("CI").is_none(), "no installed face draws Persian");
            eprintln!("skipped: no installed face draws Persian");
            return;
        };
        let extra =
            vec![("script-arabic".to_string(), std::sync::Arc::new(egui::FontData::from_owned(bytes.clone())), Some(ScriptFont::Arabic))];
        let mut app = cities();
        add_two_rasters(&mut app);
        let id = app.session.map().layer_by_name("Cities").unwrap().id;
        app.session.map_mut().layer_mut(id).unwrap().raster_mask =
            Some(ValueMask { raster: "elevation_model_2023_clipped_10m".into(), min: None, max: None, inside: true, feather: 0.0 });
        let previous = crate::i18n::current();
        crate::i18n::set_current(crate::i18n::lang_from_tag("fa").unwrap());
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().allow_missing_glyphs().with_size(vec2(300.0, 400.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &extra, Some(ScriptFont::Arabic));
                    ui.ctx().add_plugin(crate::i18n::LogicalOutput);
                    fonts = true;
                    return;
                }
                let layer = app.session.map().layer(id).unwrap().clone();
                raster_mask_form(ui, app, &layer);
            },
            app,
        );
        h.run();
        let shown = h.get_by_role(Role::ComboBox).value();
        let logical = crate::i18n::fmt_raw("{name} (not in the map)", &[("name", "elevation_model_2023_clipped_10m")]);
        crate::i18n::set_current(previous);
        let shown = shown.unwrap();
        assert!(shown.contains('\n'), "{shown:?}");
        let unspaced = |s: &str| s.split_whitespace().collect::<String>();
        assert_eq!(unspaced(&shown), unspaced(&logical), "the rows, read from the first to the last");
    }

    /// A Persian name with no space, too long for one line, is painted in the rows it was broken into
    /// in both of Layer Properties' dropdowns: a row broken again there would start with its end (#5655).
    #[test]
    fn a_long_right_to_left_raster_masks_name_is_painted_in_reading_order() {
        use rustgis_engine::render::fonts::{ScriptFont, script_font};

        fn galleys(shape: &egui::Shape, out: &mut Vec<std::sync::Arc<egui::Galley>>) {
            match shape {
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| galleys(s, out)),
                egui::Shape::Text(t) if t.galley.text().contains("ارتفاع") => out.push(t.galley.clone()),
                _ => {}
            }
        }
        let Some((bytes, _)) = script_font(ScriptFont::Arabic) else {
            // On CI a missing face fails, so the check is never skipped there unseen.
            assert!(std::env::var_os("CI").is_none(), "no installed face draws Persian");
            eprintln!("skipped: no installed face draws Persian");
            return;
        };
        let extra =
            vec![("script-arabic".to_string(), std::sync::Arc::new(egui::FontData::from_owned(bytes.clone())), Some(ScriptFont::Arabic))];
        let mut app = cities();
        add_two_rasters(&mut app);
        let id = app.session.map().layer_by_name("Cities").unwrap().id;
        app.session.map_mut().layer_mut(id).unwrap().raster_mask =
            Some(ValueMask {
                raster: format!("آغاز_{}پایان", "ارتفاع_".repeat(12)), min: None, max: None, inside: true, feather: 0.0
            });
        app.run("layer.select", json!({"layer": "Cities"})).unwrap();
        app.ui.layer_properties_tab = crate::layerprops::Topic::Display;
        let previous = crate::i18n::current();
        crate::i18n::set_current(crate::i18n::lang_from_tag("fa").unwrap());
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().allow_missing_glyphs().with_size(vec2(320.0, 900.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &extra, Some(ScriptFont::Arabic));
                    fonts = true;
                    return;
                }
                crate::layerprops::show(app, ui, &crate::theme::Tokens::light());
            },
            app,
        );
        h.run();
        crate::i18n::set_current(previous);
        let mut names = Vec::new();
        h.output().shapes.iter().for_each(|s| galleys(&s.shape, &mut names));
        assert_eq!(names.len(), 2, "the Masking and Raster dropdowns");
        for name in names {
            let broken = name.text().split('\n').count();
            assert!(broken > 1, "{:?}", name.text());
            assert_eq!(name.rows.len(), broken, "{:?}", name.text());
        }
    }

    /// In a right-to-left language (Persian), a missing raster mask's accessible name stays in
    /// logical order without display marks, in both the no-rasters branch and the submenu branch.
    #[test]
    fn a_missing_raster_mask_is_named_in_logical_order() {
        use egui::accesskit::Role;
        use rustgis_engine::data::Dataset;

        let previous = crate::i18n::current();
        crate::i18n::set_current(crate::i18n::lang_from_tag("fa").unwrap());
        let (shown_fa, accessible_fa) = missing_raster_label("DEM A");
        let missing_mask = || Some(ValueMask { raster: "DEM A".into(), min: Some(250.0), max: None, inside: true, feather: 0.0 });

        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let id = app.session.map_mut().add_dataset(Dataset::new("Cities", GeometryType::Point, vec![]));
        app.session.map_mut().layer_mut(id).unwrap().raster_mask = missing_mask();
        app.run("layer.select", json!({"layer": id})).unwrap();
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().allow_missing_glyphs().with_size(vec2(600.0, 400.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                let layer = app.session.map().layer(id).unwrap().clone();
                raster_mask_form(ui, app, &layer);
            },
            app,
        );
        h.run();
        let found_no_rasters = h.query_by_role_and_label(Role::Label, &accessible_fa).is_some();

        let mut app = cities();
        add_two_rasters(&mut app);
        let a = app.session.map().layer_by_name("DEM A").unwrap().id;
        app.run("layer.remove", json!({"layer": a})).unwrap();
        let cities_id = app.session.map().layer_by_name("Cities").unwrap().id;
        app.session.map_mut().layer_mut(cities_id).unwrap().raster_mask = missing_mask();
        app.run("layer.select", json!({"layer": "Cities"})).unwrap();
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().allow_missing_glyphs().with_size(vec2(1200.0, 400.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                let layer = app.session.map().layer(cities_id).unwrap().clone();
                mask_menu(ui, app, &layer);
            },
            app,
        );
        h.run();
        let masking_label = tl!("Masking").to_string();
        h.get_by_label(&masking_label).click();
        h.run_steps(3);
        let found_submenu = h.query_by_role_and_label(Role::Button, &accessible_fa).is_some();
        crate::i18n::set_current(previous);

        assert!(accessible_fa.contains("DEM A") && !accessible_fa.contains(&shown_fa));
        assert!(
            !accessible_fa.contains(rustgis_engine::data::display_marks::MARKS),
            "accessible label carries no display marks: {accessible_fa:?}"
        );
        assert!(found_no_rasters, "Persian no-rasters branch uses logical accessible label: {accessible_fa:?}");
        assert!(found_submenu, "Persian submenu branch uses logical accessible label: {accessible_fa:?}");
    }

    /// Graticule options draws Grid color's picker in the menu: a press in it sets the grid's
    /// colour and the menu stays (#4529); the picker is a Group named by its label.
    #[test]
    fn the_graticule_menu_picks_its_grid_color_in_place() {
        for held in [true, false] {
            let mut h = tab_harness(RustGisApp::with_sample(), view_tab);
            h.get_by_label("Graticule options").click();
            h.run();
            let before = h.state().session.map().graticule_rgba();
            // Down the picker's column, from under the row of "Grid color" and its "Default"
            // button. (The label isn't found by label once it names the picker, and the picker's
            // node has no rect.)
            let default = h.get_by_label("Default").rect();
            let left = h.get_by_label("Draw on top of layers").rect().min.x;
            let mut picked = false;
            for dy in (4..300).step_by(8) {
                let at = egui::pos2(left + 40.0, default.max.y + dy as f32);
                h.hover_at(at);
                h.run();
                tap_at(&mut h, at, held, false);
                if h.state().session.map().graticule_rgba() != before {
                    picked = true;
                    break;
                }
            }
            assert!(picked, "a press in the picker sets the grid's colour (held: {held})");
            assert!(h.query_by_label("Draw on top of layers").is_some(), "the menu stays open (held: {held})");
            h.get_by_role_and_label(egui::accesskit::Role::Group, "Grid color");
        }
    }
}
