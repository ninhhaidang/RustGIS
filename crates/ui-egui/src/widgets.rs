//! Ribbon widgets: large and small buttons, menu buttons, groups and columns. Each control runs a
//! command by id and greys out when the command is disabled.

use egui::{Align2, CornerRadius, Rect, Response, Sense, Stroke, Ui, pos2, vec2};
use serde_json::Value;

use crate::theme::{Tokens, regular, semibold};
use crate::{RustGisApp, icons};

/// Height of the ribbon's control area (without group labels).
pub const CONTENT_H: f32 = 72.0;
pub const LABEL_H: f32 = 18.0;

/// The least width of a ribbon button's menu.
pub const MENU_MIN_W: f32 = 200.0;

/// The least width of a submenu, so one of short rows (a page size's styles) doesn't open as a
/// strip; narrower than a menu, whose rows have room for an icon and a shortcut (#2398).
pub const SUBMENU_MIN_W: f32 = 100.0;

/// A number its caller lends saved each frame and saves only once it is settled, kept across a
/// drag (#597, #607). egui's `DragValue` keeps the value dragged so far in its own memory and
/// forgets it when the pointer is released, a frame on which `dragged()` is false: lent the saved
/// value again, the drag would end back where it started, nothing saved. `lend` before the
/// `DragValue` and `settled` after it. The value dragged so far is kept with the saved one it was
/// dragged from, so it goes stale when that changes (another element shown).
pub(crate) struct Dragged<T> {
    key: egui::Id,
    saved: T,
}

impl<T: Copy + Default + PartialEq + Send + Sync + 'static> Dragged<T> {
    /// Lends the value dragged so far in place of the saved one, mid-drag (so it doesn't flicker
    /// back to the saved one when the pointer pauses). `key` names this number, steadily.
    pub(crate) fn lend(ui: &Ui, key: egui::Id, value: &mut T) -> Self {
        let saved = *value;
        if let Some((_, dragged)) = ui.data(|d| d.get_temp::<(T, T)>(key)).filter(|(from, _)| *from == saved) {
            *value = dragged;
        }
        Dragged { key, saved }
    }

    /// Whether the number is settled: let go after a drag (`value` is then the dragged one), typed
    /// in, or set by assistive technology. The caller still compares it with the saved one.
    pub(crate) fn settled(self, ui: &Ui, r: &Response, value: &mut T) -> bool {
        if escaped(r) {
            *value = self.saved;
            return false;
        }
        if r.dragged() {
            ui.data_mut(|d| d.insert_temp(self.key, (self.saved, *value)));
            return false;
        }
        if let Some((from, dragged)) = ui.data_mut(|d| d.remove_temp::<(T, T)>(self.key))
            && from == self.saved
        {
            *value = dragged;
        }
        r.drag_stopped() || r.lost_focus() || r.changed()
    }
}

/// A box's width: `want`, or less where the row has less room, so it doesn't push past the pane.
pub(crate) fn fit(ui: &Ui, want: f32) -> f32 {
    ui.available_width().clamp(40.0, want)
}

/// Lays `add` out in a row that scrolls sideways where it is wider than the space: a toolbar of a
/// fixed height, which can't wrap. Its scroll bar is a thin one under the row, not over the
/// buttons, and a control reached with Tab is scrolled into view.
pub(crate) fn scrolling_row<R>(ui: &mut Ui, id: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    scrolling_row_inner(ui, id, false, add)
}

/// A row inside a fixed-height strip: its scroll bar floats over the bottom instead of taking
/// height from its controls as it appears.
pub(crate) fn floating_scrolling_row<R>(ui: &mut Ui, id: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    scrolling_row_inner(ui, id, true, add)
}

fn scrolling_row_inner<R>(ui: &mut Ui, id: &str, floating_bar: bool, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.scope(|ui| {
        ui.spacing_mut().scroll = egui::style::ScrollStyle {
            floating: floating_bar,
            bar_width: 3.0,
            bar_inner_margin: 1.0,
            bar_outer_margin: 0.0,
            ..egui::style::ScrollStyle::solid()
        };
        egui::ScrollArea::horizontal()
            .id_salt(id)
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
            .show(ui, |ui| {
                let out = ui.horizontal_centered(add).inner;
                if let Some(focused) = ui.memory(|m| m.focused()).and_then(|id| ui.ctx().read_response(id))
                    && focused.gained_focus()
                    && ui.max_rect().intersects(focused.rect)
                {
                    focused.scroll_to_me(None);
                }
                out
            })
            .inner
    })
    .inner
}

/// What a row that can be dragged to another place (`reorder`) senses (#2958): clicks, and drags
/// unless a finger is on the screen. While a finger is down the list's drag-to-scroll must win a
/// swipe, so the row senses clicks only and `reorder_drag` arms its drag by a long press. The
/// mouse of a touch-screen laptop keeps dragging rows.
pub(crate) fn reorder_sense(ui: &Ui, reorder: bool) -> Sense {
    if reorder && !ui.input(|i| i.any_touches()) { Sense::click_and_drag() } else { Sense::click() }
}

fn touched_row() -> egui::Id {
    egui::Id::NULL.with("reorder_touched_row")
}

/// After the scroll area `area` of a list of reorderable rows: gives it the drag of a finger that
/// came down on one of them, so a swipe scrolls the list (#2958). Every such row must sit inside
/// a list that calls this, or the next list that does takes its drag.
pub(crate) fn yield_touch_drag(ctx: &egui::Context, area: egui::Id) {
    if ctx.data(|d| d.get_temp::<bool>(touched_row())) == Some(true) {
        ctx.data_mut(|d| d.remove::<bool>(touched_row()));
        // The id egui 0.37 gives the drag of a scroll area's content (`scroll_area.rs`); the
        // swipe tests in `panes.rs` fail if it changes.
        ctx.set_dragged_id(area.with("area"));
    }
}

/// Whether the drag of the row `resp` starts this frame (#2958): with the mouse, when it starts a
/// drag; with a finger, when it moves after a long press (egui reads the long press as a click of
/// the context menu and lets go of the row's drag, so the long press arms the row for that press
/// only, and the menu closes as the item is taken). Without `reorder` it never does.
pub(crate) fn reorder_drag(ui: &Ui, resp: &Response, reorder: bool) -> bool {
    if !reorder {
        return false;
    }
    if resp.drag_started_by(egui::PointerButton::Primary) {
        return true;
    }
    // A first contact is read with the senses of the frame before, when no finger was down, so
    // the row owns its drag: noted for the list to take it (`yield_touch_drag`).
    if resp.is_pointer_button_down_on() && ui.input(|i| i.any_touches() && i.pointer.any_pressed()) {
        ui.ctx().data_mut(|d| d.insert_temp(touched_row(), true));
    }
    let armed = egui::Id::NULL.with("reorder_long_press");
    let ctx = ui.ctx();
    // The row and when its press began: a later press never matches, so an arm left behind by a
    // row that was not drawn when the finger lifted is dead.
    let press = (resp.id, ui.input(|i| i.pointer.press_start_time()));
    if resp.long_touched() {
        ctx.data_mut(|d| d.insert_temp(armed, press));
        return false;
    }
    if ctx.data(|d| d.get_temp::<(egui::Id, Option<f64>)>(armed)) != Some(press) {
        return false;
    }
    let moved = ui.input(|i| i.pointer.press_origin().zip(i.pointer.latest_pos()).is_some_and(|(a, b)| (b - a).length() > 8.0));
    if moved {
        ctx.data_mut(|d| d.remove::<(egui::Id, Option<f64>)>(armed));
        egui::Popup::close_all(ctx);
    }
    moved
}

/// Makes the command the caller runs next, for a change of `r`, part of the undo step of the
/// pointer press making it: a number dragged, or a colour picked in its picker, is one step to
/// undo however many changes it makes (#1194). A number typed into `r` is a step of its own, even
/// while a button is held elsewhere; a key pressed during a drag elsewhere doesn't split the drag.
/// Called just before the command runs, so the merge can't reach another command.
pub(crate) fn one_step_per_press(app: &mut RustGisApp, r: &Response) {
    let typed = r.has_focus() || r.lost_focus();
    let press = r.ctx.input(|i| i.pointer.press_start_time()).filter(|_| !typed);
    if let Some(t) = press {
        app.session.merge_undo(format!("press {:?} {t}", r.id));
    }
}

/// Whether a drag begun in window `viewport` is still held: the pointer down in that window and
/// the window focused (a release outside a window that lost focus may never arrive). Read with that
/// window's own input, so the main window's pass doesn't end a drag held in a pane's system window
/// (#4084). A drag in a pane's window that went back (closed mid-drag) counts as let go, so the
/// main window still ends it.
pub(crate) fn drag_held(app: &RustGisApp, ctx: &egui::Context, viewport: egui::ViewportId) -> bool {
    if viewport != egui::ViewportId::ROOT && !crate::panewindow::drawn(app, viewport) {
        return false;
    }
    ctx.input_for(viewport, |i| i.pointer.primary_down() && i.focused)
}

/// Makes a field being typed into let go of its focus, and so set what was typed, when the pointer
/// is pressed on a panel outside it, not when it is let go: the Layers pane is drawn before the
/// panes, so a click there would pick another layer before the field set a number typed for the
/// one it was typed for (#1194). A press on a popup, a menu or a list over the map (the search
/// box's) is left to egui, which lets go on the release, after the list took the click. Called
/// each frame before the panes are drawn.
pub(crate) fn let_go_on_panel_press(ctx: &egui::Context) {
    let Some(at) = ctx.input(|i| i.pointer.any_pressed().then(|| i.pointer.interact_pos()).flatten()) else { return };
    let Some(id) = ctx.memory(|m| m.focused()) else { return };
    // A field that keeps its focus on a press elsewhere (`fieldmenu`) keeps it.
    let kept = ctx.options(|o| o.input_options.surrender_focus_on == egui::SurrenderFocusOn::Never);
    let on_field = ctx.read_response(id).is_some_and(|r| r.rect.contains(at));
    let on_panel = ctx.layer_id_at(at).is_some_and(|l| l.order == egui::Order::Background);
    if ctx.text_edit_focused() && !kept && !on_field && on_panel {
        ctx.memory_mut(|m| m.surrender_focus(id));
    }
}

/// What [`note_escape`] keeps: the widget that had the focus, and the field Escape took it from
/// with the pass it did.
type EscapeNote = (Option<egui::Id>, Option<(egui::Id, u64)>);

/// Where [`note_escape`] keeps its [`EscapeNote`].
fn escape_key(ctx: &egui::Context) -> egui::Id {
    egui::Id::unique("escaped_field").with(ctx.viewport_id())
}

/// Notes the field Escape takes the focus from, for [`escaped`]. Called each frame before the
/// panes are drawn.
pub(crate) fn note_escape(ctx: &egui::Context) {
    let key = escape_key(ctx);
    let now = ctx.memory(|m| m.focused());
    let pass = ctx.cumulative_pass_nr();
    let escape = ctx.input(|i| i.key_pressed(egui::Key::Escape));
    ctx.data_mut(|d| {
        let (before, escaped) = d.get_temp::<EscapeNote>(key).unwrap_or_default();
        let escaped = match before {
            Some(id) if escape && now != Some(id) => Some((id, pass)),
            // The field taken back: what it sets from here on is not what Escape dropped.
            _ => escaped.filter(|(id, _)| now != Some(*id)),
        };
        d.insert_temp(key, (now, escaped));
    });
}

/// The widget that had the focus when the pass began, as [`note_escape`] noted it: egui may have
/// taken the focus from a field drawn earlier in the pass, which sets its number only in the next.
pub(crate) fn focused_at_pass_start(ctx: &egui::Context) -> Option<egui::Id> {
    let key = escape_key(ctx);
    ctx.data(|d| d.get_temp::<EscapeNote>(key)).and_then(|(now, _)| now)
}

/// The widget this pass's Escape took the focus from, as [`note_escape`] noted it.
pub(crate) fn escaped_this_pass(ctx: &egui::Context) -> Option<egui::Id> {
    let key = escape_key(ctx);
    let (_, escaped) = ctx.data(|d| d.get_temp::<EscapeNote>(key))?;
    escaped.filter(|(_, pass)| *pass == ctx.cumulative_pass_nr()).map(|(id, _)| id)
}

/// Whether this pass's Escape is a text box's: one has the focus, or this Escape just took it
/// from one.
pub(crate) fn text_box_has_escape(ctx: &egui::Context) -> bool {
    ctx.text_edit_focused() || escaped_this_pass(ctx).is_some_and(|id| egui::widgets::text_edit::TextEditState::load(ctx, id).is_some())
}

/// Whether a change of `r` is egui setting the text typed into it before Escape. egui sets it on a
/// lost focus unless it sees the Escape: a shortcut drawn before the field can take the key on the
/// Escape's own frame, and egui 0.37 tells a field it lost the focus for two frames, the second
/// without the Escape. The caller drops the change, so Escape brings back the value from before
/// (#1194).
pub(crate) fn escaped(r: &Response) -> bool {
    let key = escape_key(&r.ctx);
    let escaped = r.ctx.data(|d| d.get_temp::<EscapeNote>(key)).and_then(|(_, e)| e);
    // The Escape's pass or one of the two after it.
    escaped.is_some_and(|(id, pass)| id == r.id && (pass..=pass + 2).contains(&r.ctx.cumulative_pass_nr()))
}

/// Whether `r` changed to a value to keep: not one Escape dropped ([`escaped`]).
pub(crate) fn changed(r: &Response) -> bool {
    r.changed() && !escaped(r)
}

/// The cursor (and selection) of the text box `id`, in characters; `None` before it has one.
pub(crate) fn cursor_range(ctx: &egui::Context, id: egui::Id) -> Option<egui::text::CCursorRange> {
    egui::widgets::text_edit::TextEditState::load(ctx, id)?.cursor.char_range()
}

/// Puts the cursor (and selection) of the text box `id` at `range`, keeping what else its state
/// holds (the undo history).
pub(crate) fn set_cursor_range(ctx: &egui::Context, id: egui::Id, range: egui::text::CCursorRange) {
    let mut state = egui::widgets::text_edit::TextEditState::load(ctx, id).unwrap_or_default();
    state.cursor.set_char_range(Some(range));
    state.store(ctx, id);
}

/// Where a text box's laid-out text is drawn from: add its galley's own coordinates to this to get
/// screen ones (the Script box's marks and highlights are painted over its rows with it).
pub(crate) fn text_origin(out: &egui::text_edit::TextEditOutput) -> egui::Vec2 {
    (out.galley_pos - egui::vec2(out.galley.rect.left(), 0.0)).to_vec2()
}

/// A flat icon button for a code editor's own bars (find, and what comes next): [`FLAT_BUTTON`] square, no
/// border, its icon drawn in code and a hover fill. `label` is what a screen
/// reader says; `hover` the tooltip. Off, it takes no click.
pub(crate) fn flat_icon_button(ui: &mut Ui, icon: &str, label: &str, hover: &str, enabled: bool) -> Response {
    let t = Tokens::get(ui.ctx());
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (r, resp) = ui.allocate_exact_size(vec2(FLAT_BUTTON, FLAT_BUTTON), sense);
    if enabled && resp.hovered() {
        ui.painter().rect_filled(r, CornerRadius::same(4), t.hover);
    }
    let ink = if enabled { t.text } else { t.text_dim.gamma_multiply(0.6) };
    icons::paint(ui.painter(), r.shrink(2.0), icon, ink, t.accent);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    resp.on_hover_text(hover)
}

/// The side of a [`flat_icon_button`].
pub(crate) const FLAT_BUTTON: f32 = 22.0;

pub fn text_w(ui: &Ui, s: &str, font: egui::FontId) -> f32 {
    ui.ctx().fonts_mut(|f| f.layout_no_wrap(s.to_string(), font, egui::Color32::WHITE).size().x)
}

/// One tab in [`tabs`]: its label and hover text as interface keys ([`tl!`](crate::tl) translates
/// them), its icon's name (empty for none), and the value choosing it sets.
pub(crate) struct Tab<T> {
    pub(crate) label: &'static str,
    pub(crate) icon: &'static str,
    pub(crate) hover: Option<&'static str>,
    pub(crate) value: T,
}

/// A row of tabs drawn as the ribbon's: the chosen one open onto the pane below with its accent
/// bar, a base line and a hover fill; as the pane narrows, each tab drops its icon, then its name
/// (the icon alone, its hover text — or its name — on hover). `current` becomes the chosen tab's
/// value.
pub(crate) fn tabs<T: Copy + PartialEq>(ui: &mut Ui, t: &Tokens, id: egui::Id, current: &mut T, tabs: &[Tab<T>]) {
    let font = |on: bool| if on { semibold(12.5) } else { regular(12.5) };
    let (pad, icon, gap, h) = (8.0, 16.0, 5.0, 30.0);
    // Measured in the chosen tab's font, so the tabs don't move as another is chosen.
    let text: Vec<f32> = tabs.iter().map(|tab| text_w(ui, tl!(tab.label), semibold(12.5))).collect();
    let room = ui.available_width() - 2.0 * (tabs.len() as f32 - 1.0);
    // A tab's room besides its name, with or without its icon.
    let extra = |icons: bool| 2.0 * pad + if icons { icon + gap } else { 0.0 };
    let fits = |icons: bool| text.iter().map(|w| w + extra(icons)).sum::<f32>() <= room;
    let (icons, names) = if fits(true) {
        (true, true)
    } else if fits(false) {
        (false, true)
    } else {
        (true, false)
    };
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
    let base = row.max.y - 0.5;
    ui.painter().hline(row.x_range(), base, Stroke::new(1.0, t.border));
    let mut x = row.min.x;
    for (tab, w) in tabs.iter().zip(text) {
        let shown = tl!(tab.label);
        let on = tab.value == *current;
        let w = if names { extra(icons) + w } else { 36.0 };
        let r = Rect::from_min_size(pos2(x, row.min.y), vec2(w, h));
        x = r.max.x + 2.0;
        let mut resp = ui.interact(r, id.with(tab.label), Sense::click());
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, shown));
        let p = ui.painter();
        let body = Rect::from_min_max(pos2(r.min.x, r.min.y + 3.0), r.max);
        let round = CornerRadius { nw: 6, ne: 6, sw: 0, se: 0 };
        if on {
            p.rect_filled(body, round, t.pane);
            p.rect_stroke(body, round, Stroke::new(1.0, t.border), egui::StrokeKind::Inside);
            // Open onto the pane: the line under the tabs stops at the chosen one.
            p.rect_filled(Rect::from_min_max(pos2(r.min.x + 1.0, base - 1.0), pos2(r.max.x - 1.0, row.max.y + 1.0)), 0.0, t.pane);
            p.rect_filled(
                Rect::from_min_max(pos2(r.min.x + 8.0, r.max.y - 3.0), pos2(r.max.x - 8.0, r.max.y - 1.0)),
                CornerRadius::same(1),
                t.accent,
            );
        } else if resp.hovered() {
            p.rect_filled(body.shrink2(vec2(1.0, 2.0)), CornerRadius::same(5), t.hover);
        }
        let cy = body.center().y - 1.0;
        if !names {
            icons::paint(p, Rect::from_center_size(pos2(r.center().x, cy), vec2(icon, icon)), tab.icon, t.icon, t.accent);
            resp = resp.on_hover_text(tab.hover.map_or(shown, |h| tl!(h)));
        } else {
            let mut tx = r.min.x + pad;
            if icons {
                icons::paint(p, Rect::from_min_size(pos2(tx, cy - icon / 2.0), vec2(icon, icon)), tab.icon, t.icon, t.accent);
                tx += icon + gap;
            }
            let ink = if on { t.text } else { t.text_dim };
            p.text(pos2(tx, cy), Align2::LEFT_CENTER, shown, font(on), ink);
            if let Some(hover) = tab.hover {
                resp = resp.on_hover_text(tl!(hover));
            }
        }
        if resp.clicked() {
            *current = tab.value;
        }
    }
}

/// The shortcut of a command run without parameters (`⌘S` on a Mac, as egui reads the keys,
/// `Ctrl+S` elsewhere), or empty for none.
pub fn shortcut_text(ctx: &egui::Context, app: &RustGisApp, id: &str) -> String {
    crate::keymap::shortcut_text(ctx, app, id, &Value::Null)
}

/// Whether a command exists and is enabled now.
pub fn enabled(app: &RustGisApp, id: &str) -> bool {
    if id == "edit.undo" && app.can_undo() {
        return true;
    }
    if matches!(id, "ui.reloadData" | "layer.reloadData") {
        return why_disabled(app, id).is_none();
    }
    match app.session.registry.get(id) {
        Some(s) => (s.enabled)(&app.session).is_none(),
        None => id.starts_with("ui.") || rustgis_engine::plugins::command(id).is_some(),
    }
}

pub fn why_disabled(app: &RustGisApp, id: &str) -> Option<&'static str> {
    if id == "edit.undo" && app.can_undo() {
        return None;
    }
    if matches!(id, "ui.reloadData" | "layer.reloadData") {
        #[cfg(not(target_arch = "wasm32"))]
        return app
            .session
            .active_layer
            .and_then(|layer| app.session.map().layer(layer))
            .is_none_or(|layer| !crate::reloaddata::supported(layer))
            .then_some(tl_raw!("Select a layer linked to a local file or folder, or an editable GeoPackage layer."));
        #[cfg(target_arch = "wasm32")]
        return Some(tl_raw!("Reload Data from local files requires the desktop app."));
    }
    app.session.registry.get(id).and_then(|s| (s.enabled)(&app.session))
}

/// A rich tooltip: title (with the shortcut of `id` with `params`), description and why it's
/// disabled.
pub fn tooltip(app: &RustGisApp, resp: Response, title: &str, desc: &str, id: &str, params: &Value) -> Response {
    tooltip_for(app, resp, title, desc, id, params, why_disabled(app, id))
}

/// [`tooltip`], saying `why` the command is unavailable (as [`small_for`] judged it).
fn tooltip_for(app: &RustGisApp, resp: Response, title: &str, desc: &str, id: &str, params: &Value, why: Option<&str>) -> Response {
    let sc = crate::keymap::shortcut_text(&resp.ctx, app, id, params);
    let contents = |ui: &mut Ui| {
        ui.set_max_width(280.0);
        // Callers pass text that is already translated.
        let head = if sc.is_empty() { title.to_string() } else { format!("{title}  ({sc})") };
        ui.label(egui::RichText::new(head).font(semibold(12.5)));
        if !desc.is_empty() {
            ui.label(egui::RichText::new(desc).size(11.5).weak());
        }
        if let Some(w) = why {
            ui.label(egui::RichText::new(crate::i18n::fmt("Unavailable: {reason}", &[("reason", tl_raw!(w))])).size(11.0).italics().weak());
        }
    };
    if resp.enabled() { resp.on_hover_ui(contents) } else { resp.on_disabled_hover_ui(contents) }
}

fn bg(ui: &Ui, r: Rect, resp: &Response, checked: bool, t: &Tokens) {
    let Some(fill) = bg_fill(resp, checked, t) else { return };
    ui.painter().rect_filled(r, CornerRadius::same(6), fill);
    if checked {
        ui.painter().rect_stroke(r, CornerRadius::same(6), Stroke::new(1.0, t.accent.gamma_multiply(0.55)), egui::StrokeKind::Inside);
    }
}

/// The fill a ribbon button paints behind its icon in `resp`'s state, if any (none at rest).
pub fn bg_fill(resp: &Response, checked: bool, t: &Tokens) -> Option<egui::Color32> {
    if resp.is_pointer_button_down_on() {
        Some(t.pressed)
    } else if checked {
        Some(t.checked)
    } else if resp.hovered() {
        Some(t.hover)
    } else {
        None
    }
}

/// A small downward caret marking a menu.
pub fn caret(p: &egui::Painter, c: egui::Pos2, col: egui::Color32) {
    p.add(egui::Shape::convex_polygon(vec![c + vec2(-3.5, -1.8), c + vec2(3.5, -1.8), c + vec2(0.0, 2.2)], col, Stroke::NONE));
}

/// A large button: 32 px icon over a one- or two-line label. Returns the response.
pub fn big(
    ui: &mut Ui,
    app: &mut RustGisApp,
    icon: &str,
    label: &str,
    desc: &str,
    id: &str,
    params: Value,
    checked: bool,
    menu: bool,
) -> Response {
    let (label, desc) = (tl!(label), tl!(desc));
    let t = Tokens::get(ui.ctx());
    let lw = label.split('\n').map(|l| text_w(ui, l, regular(11.5)) + if menu { 9.0 } else { 0.0 }).fold(0.0, f32::max);
    let w = (lw + 14.0).max(50.0);
    let (r, resp) = ui.allocate_exact_size(vec2(w, CONTENT_H - 2.0), Sense::click());
    let on = enabled(app, id) || menu;
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, on, label.replace('\n', " ")));
    bg(ui, r, &resp, checked, &t);
    paint_big(ui, r, icon, label, on, menu, &t);
    let resp = tooltip(app, resp, &label.replace('\n', " "), desc, id, &params);
    crate::showme::ring(ui, app, r, id, &params);
    if resp.clicked() && on && !menu {
        let _ = app.run_by_user(id, params);
    }
    resp
}

/// The shared icon and label layout of large ribbon controls. A split button gives this only
/// its primary region, keeping even a long translated label clear of the adjacent arrow.
fn paint_big(ui: &Ui, r: Rect, icon: &str, label: &str, on: bool, menu: bool, t: &Tokens) {
    let (c, a) = if on { (t.icon, t.accent) } else { (t.text_disabled, t.text_disabled) };
    icons::paint(ui.painter(), big_icon_rect(r), icon, c, a);
    let mut lines = label.split('\n').peekable();
    let mut y = r.min.y + 42.0;
    while let Some(l) = lines.next() {
        let col = if on { t.text } else { t.text_disabled };
        if menu && lines.peek().is_none() {
            let tw = text_w(ui, l, regular(11.5));
            let x0 = r.center().x - (tw + 9.0) / 2.0;
            ui.painter().text(pos2(x0, y), Align2::LEFT_TOP, l, regular(11.5), col);
            caret(ui.painter(), pos2(x0 + tw + 5.0, y + 7.5), col);
        } else {
            ui.painter().text(pos2(r.center().x, y), Align2::CENTER_TOP, l, regular(11.5), col);
        }
        y += 13.5;
    }
}

/// A large ribbon button with a fixed primary command and an independent alternatives menu.
///
/// Labels and descriptions are translated here, as for [`big`]. `menu_label` names the arrow
/// for assistive technology; give it a distinct name such as "Select options". `menu_enabled`
/// is independent of the primary command's availability. Both regions respect a disabled UI.
/// Menu rows should use [`menu_item`] internally, or run their action and call `ui.close()`.
/// Alternatives never change `id` or `params`. Escape/outside clicks use egui's menu dismissal.
///
/// Returns the primary and arrow responses, in that order. Both are keyboard focusable when
/// enabled and activate with Enter/Space. Enclose repeated controls in `ui.push_id` when their
/// positions in a dynamic list can change.
pub fn big_split_menu(
    ui: &mut Ui,
    app: &mut RustGisApp,
    icon: &str,
    label: &str,
    desc: &str,
    id: &str,
    params: Value,
    checked: bool,
    menu_label: &str,
    menu_desc: &str,
    menu_enabled: bool,
    menu: impl FnOnce(&mut Ui, &mut RustGisApp),
) -> (Response, Response) {
    let close = egui::PopupCloseBehavior::CloseOnClick;
    big_split_menu_with(ui, app, icon, label, desc, id, params, checked, menu_label, menu_desc, menu_enabled, close, menu)
}

/// A [`big_split_menu`] whose menu holds editable controls (a text box): clicks inside keep it
/// open, as in [`big_form_menu`]; its action buttons close it themselves (`ui.close()`).
pub fn big_split_form_menu(
    ui: &mut Ui,
    app: &mut RustGisApp,
    icon: &str,
    label: &str,
    desc: &str,
    id: &str,
    params: Value,
    checked: bool,
    menu_label: &str,
    menu_desc: &str,
    menu_enabled: bool,
    menu: impl FnOnce(&mut Ui, &mut RustGisApp),
) -> (Response, Response) {
    let close = egui::PopupCloseBehavior::CloseOnClickOutside;
    big_split_menu_with(ui, app, icon, label, desc, id, params, checked, menu_label, menu_desc, menu_enabled, close, menu)
}

fn big_split_menu_with(
    ui: &mut Ui,
    app: &mut RustGisApp,
    icon: &str,
    label: &str,
    desc: &str,
    id: &str,
    params: Value,
    checked: bool,
    menu_label: &str,
    menu_desc: &str,
    menu_enabled: bool,
    close: egui::PopupCloseBehavior,
    menu: impl FnOnce(&mut Ui, &mut RustGisApp),
) -> (Response, Response) {
    let (label, desc, menu_label, menu_desc) = (tl!(label), tl!(desc), tl!(menu_label), tl!(menu_desc));
    let t = Tokens::get(ui.ctx());
    let w = (label.split('\n').map(|l| text_w(ui, l, regular(11.5))).fold(0.0, f32::max) + 14.0).max(50.0);
    let on = enabled(app, id);
    let (primary, arrow) = ui
        .allocate_ui_with_layout(vec2(w + 20.0, CONTENT_H - 2.0), egui::Layout::left_to_right(egui::Align::Min), |ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            let primary = ui.add_enabled_ui(on, |ui| ui.allocate_exact_size(vec2(w, CONTENT_H - 2.0), Sense::click()).1).inner;
            let arrow = ui.add_enabled_ui(menu_enabled, |ui| ui.allocate_exact_size(vec2(20.0, CONTENT_H - 2.0), Sense::click()).1).inner;
            (primary, arrow)
        })
        .inner;
    primary.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, primary.enabled(), label.replace('\n', " ")));
    arrow.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, arrow.enabled(), menu_label));
    let popup_id = egui::Popup::default_response_id(&arrow);
    if !arrow.enabled() {
        egui::Popup::close_id(ui.ctx(), popup_id);
    }
    if primary.enabled() {
        bg(ui, primary.rect, &primary, checked, &t);
    }
    if arrow.enabled() {
        bg(ui, arrow.rect, &arrow, egui::Popup::is_id_open(ui.ctx(), popup_id), &t);
    }
    paint_big(ui, primary.rect, icon, label, primary.enabled(), false, &t);
    let x = arrow.rect.min.x;
    ui.painter().line_segment([pos2(x, arrow.rect.min.y + 6.0), pos2(x, arrow.rect.max.y - 6.0)], Stroke::new(1.0, t.border));
    caret(ui.painter(), arrow.rect.center(), if arrow.enabled() { t.text } else { t.text_disabled });
    for resp in [&primary, &arrow] {
        if resp.has_focus() {
            ui.painter().rect_stroke(resp.rect, CornerRadius::same(6), Stroke::new(1.0, t.accent), egui::StrokeKind::Inside);
        }
    }
    let primary = tooltip(app, primary, &label.replace('\n', " "), desc, id, &params);
    let arrow = tooltip(app, arrow, menu_label, menu_desc, "ui.menu", &Value::Null);
    crate::showme::ring(ui, app, primary.rect, id, &params);
    if primary.clicked() {
        let _ = app.run_by_user(id, params);
    }
    show_menu(&arrow, close, |ui| menu(ui, app));
    (primary, arrow)
}

pub(crate) const SMALL_ICON_BUTTON_WIDTH: f32 = 26.0;

/// A small button: 18 px icon with an optional label.
pub fn small(ui: &mut Ui, app: &mut RustGisApp, icon: &str, label: &str, desc: &str, id: &str, params: Value, checked: bool) -> Response {
    let on = enabled(app, id);
    let why = if on { None } else { why_disabled(app, id) };
    small_button(ui, app, icon, label, desc, id, params, checked, on, why)
}

/// [`small`] for a command whose parameters name what it acts on (a standalone table), unavailable
/// for the reason `why`, as [`rustgis_engine::Session::why_blocked`] judged it with them.
pub fn small_for(
    ui: &mut Ui,
    app: &mut RustGisApp,
    icon: &str,
    label: &str,
    desc: &str,
    id: &str,
    params: Value,
    why: Option<&'static str>,
) -> Response {
    small_button(ui, app, icon, label, desc, id, params, false, why.is_none(), why)
}

/// [`small_for`], drawn the same, that runs nothing: whether it was clicked while available, for
/// the caller to build parameters too costly to build each frame (a large selection's rows).
/// `params` are those `why` was judged with, which the tooltip's shortcut is looked up by.
pub fn small_for_clicked(
    ui: &mut Ui,
    app: &mut RustGisApp,
    icon: &str,
    label: &str,
    desc: &str,
    id: &str,
    params: &Value,
    why: Option<&'static str>,
) -> bool {
    small_drawn(ui, app, icon, label, desc, id, params, false, why.is_none(), why).clicked() && why.is_none()
}

/// A small icon button for what the interface keeps itself (a standalone table's selection), with
/// no command behind it: whether it was clicked while `on`.
pub fn small_local(ui: &mut Ui, app: &mut RustGisApp, icon: &str, desc: &str, on: bool, why: Option<&'static str>) -> bool {
    small_drawn(ui, app, icon, "", desc, "", &Value::Null, false, on, why).clicked() && on
}

/// The small button [`small`] and [`small_for`] draw: `on` says whether it runs `id` when
/// clicked, `why` why it doesn't, in its tooltip.
fn small_button(
    ui: &mut Ui,
    app: &mut RustGisApp,
    icon: &str,
    label: &str,
    desc: &str,
    id: &str,
    params: Value,
    checked: bool,
    on: bool,
    why: Option<&str>,
) -> Response {
    let resp = small_drawn(ui, app, icon, label, desc, id, &params, checked, on, why);
    if resp.clicked() && on {
        let _ = app.run_by_user(id, params);
    }
    resp
}

/// Draws [`small_button`] without running anything.
fn small_drawn(
    ui: &mut Ui,
    app: &mut RustGisApp,
    icon: &str,
    label: &str,
    desc: &str,
    id: &str,
    params: &Value,
    checked: bool,
    on: bool,
    why: Option<&str>,
) -> Response {
    let (label, desc) = (tl!(label), tl!(desc));
    let t = Tokens::get(ui.ctx());
    let tw = if label.is_empty() { 0.0 } else { text_w(ui, label, regular(11.5)) + 8.0 };
    let (r, resp) = ui.allocate_exact_size(vec2(SMALL_ICON_BUTTON_WIDTH + tw, 22.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, on, if label.is_empty() { desc } else { label }));
    bg(ui, r, &resp, checked, &t);
    let ic = small_icon_rect(r);
    let (c, a) = if on { (t.icon, t.accent) } else { (t.text_disabled, t.text_disabled) };
    icons::paint(ui.painter(), ic, icon, c, a);
    if !label.is_empty() {
        ui.painter().text(
            pos2(r.min.x + 26.0, r.center().y),
            Align2::LEFT_CENTER,
            label,
            regular(11.5),
            if on { t.text } else { t.text_disabled },
        );
    }
    let title = if label.is_empty() { desc } else { label };
    let resp = tooltip_for(app, resp, title, if label.is_empty() { "" } else { desc }, id, params, why);
    crate::showme::ring(ui, app, r, id, params);
    resp
}

/// A small ribbon button with a fixed primary command and an alternatives menu behind an arrow
/// beside it, as [`big_split_menu`] is for a large one: the label and descriptions are translated
/// here, `menu_label` names the arrow for assistive technology, and both parts are keyboard
/// focusable. Returns the primary and arrow responses, in that order.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn small_split_menu(
    ui: &mut Ui,
    app: &mut RustGisApp,
    icon: &str,
    label: &str,
    desc: &str,
    id: &str,
    params: Value,
    menu_label: &str,
    menu_desc: &str,
    menu: impl FnOnce(&mut Ui, &mut RustGisApp),
) -> (Response, Response) {
    let (menu_label, menu_desc) = (tl!(menu_label), tl!(menu_desc));
    let t = Tokens::get(ui.ctx());
    let on = enabled(app, id);
    let why = if on { None } else { why_disabled(app, id) };
    let (primary, arrow) = ui
        .horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            let primary = small_drawn(ui, app, icon, label, desc, id, &params, false, on, why);
            let arrow = ui.allocate_exact_size(vec2(16.0, 22.0), Sense::click()).1;
            (primary, arrow)
        })
        .inner;
    arrow.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), menu_label));
    let popup_id = egui::Popup::default_response_id(&arrow);
    bg(ui, arrow.rect, &arrow, egui::Popup::is_id_open(ui.ctx(), popup_id), &t);
    let x = arrow.rect.min.x;
    ui.painter().line_segment([pos2(x, arrow.rect.min.y + 4.0), pos2(x, arrow.rect.max.y - 4.0)], Stroke::new(1.0, t.border));
    caret(ui.painter(), arrow.rect.center(), if ui.is_enabled() { t.text } else { t.text_disabled });
    for resp in [&primary, &arrow] {
        if resp.has_focus() {
            ui.painter().rect_stroke(resp.rect, CornerRadius::same(6), Stroke::new(1.0, t.accent), egui::StrokeKind::Inside);
        }
    }
    let arrow = tooltip(app, arrow, menu_label, menu_desc, "ui.menu", &Value::Null);
    if primary.clicked() && on {
        let _ = app.run_by_user(id, params);
    }
    show_menu(&arrow, egui::PopupCloseBehavior::CloseOnClick, |ui| menu(ui, app));
    (primary, arrow)
}

/// A large button that opens a menu.
pub fn big_menu(ui: &mut Ui, app: &mut RustGisApp, icon: &str, label: &str, desc: &str, menu: impl FnOnce(&mut Ui, &mut RustGisApp)) {
    let resp = big(ui, app, icon, label, desc, "ui.menu", Value::Null, false, true);
    show_menu(&resp, egui::PopupCloseBehavior::CloseOnClick, |ui| menu(ui, app));
}

/// A large button that opens a menu with editable controls (text boxes, checkboxes, sliders).
/// Clicks inside keep it open; action buttons close it themselves (`ui.close()`).
pub fn big_form_menu(ui: &mut Ui, app: &mut RustGisApp, icon: &str, label: &str, desc: &str, menu: impl FnOnce(&mut Ui, &mut RustGisApp)) {
    big_lit_form_menu(ui, app, icon, label, desc, false, menu);
}

/// [`big_form_menu`] whose button is lit while `active`, as a tool's own button is: for a menu that
/// holds map tools, while one of them is the tool in use.
pub fn big_lit_form_menu(
    ui: &mut Ui,
    app: &mut RustGisApp,
    icon: &str,
    label: &str,
    desc: &str,
    active: bool,
    menu: impl FnOnce(&mut Ui, &mut RustGisApp),
) {
    let resp = big(ui, app, icon, label, desc, "ui.menu", Value::Null, active, true);
    show_menu(&resp, egui::PopupCloseBehavior::CloseOnClickOutside, |ui| menu(ui, app));
}

/// The `UiStack` tag of a menu that holds several settings.
const HOLDS_SETTINGS: &str = "rustgis_menu_holds_settings";

/// `menu`, marked as holding several settings, so that [`picked`] leaves it open. For a menu
/// that clicks inside keep open ([`big_form_menu`], [`big_split_form_menu`]). The mark doesn't
/// reach a submenu, which starts a `UiStack` of its own, so [`picked`] in one still closes.
pub(crate) fn holds_settings(menu: impl FnOnce(&mut Ui, &mut RustGisApp)) -> impl FnOnce(&mut Ui, &mut RustGisApp) {
    move |ui: &mut Ui, app: &mut RustGisApp| {
        let info = egui::UiStackInfo::default().with_tag(HOLDS_SETTINGS);
        ui.scope_builder(egui::UiBuilder::new().ui_stack_info(info), |ui| menu(ui, app));
    }
}

/// Closes the menu around `ui` once `response`, a choice in it, is clicked: a pick closes a menu
/// that sets one thing, and leaves one that [`holds_settings`] open.
pub(crate) fn picked(ui: &Ui, response: &Response) {
    if response.clicked() && !ui.stack().iter().any(|s| s.info.tags.contains(HOLDS_SETTINGS)) {
        ui.close();
    }
}

/// A small button that opens a menu.
pub fn small_menu(ui: &mut Ui, app: &mut RustGisApp, icon: &str, label: &str, desc: &str, menu: impl FnOnce(&mut Ui, &mut RustGisApp)) {
    small_menu_with(ui, app, icon, label, desc, egui::PopupCloseBehavior::CloseOnClick, menu);
}

/// A small button that opens a menu with editable controls, kept open by clicks inside it (see
/// [`big_form_menu`]).
pub fn small_form_menu(
    ui: &mut Ui,
    app: &mut RustGisApp,
    icon: &str,
    label: &str,
    desc: &str,
    menu: impl FnOnce(&mut Ui, &mut RustGisApp),
) {
    small_menu_with(ui, app, icon, label, desc, egui::PopupCloseBehavior::CloseOnClickOutside, menu);
}

fn small_menu_with(
    ui: &mut Ui,
    app: &mut RustGisApp,
    icon: &str,
    label: &str,
    desc: &str,
    close: egui::PopupCloseBehavior,
    menu: impl FnOnce(&mut Ui, &mut RustGisApp),
) {
    let (label, desc) = (tl!(label), tl!(desc));
    let t = Tokens::get(ui.ctx());
    let tw = text_w(ui, label, regular(11.5)) + 20.0;
    let (r, resp) = ui.allocate_exact_size(vec2(26.0 + tw, 22.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), if label.is_empty() { desc } else { label }));
    bg(ui, r, &resp, false, &t);
    icons::paint(ui.painter(), Rect::from_center_size(pos2(r.min.x + 13.0, r.center().y), vec2(18.0, 18.0)), icon, t.icon, t.accent);
    ui.painter().text(pos2(r.min.x + 26.0, r.center().y), Align2::LEFT_CENTER, label, regular(11.5), t.text);
    caret(ui.painter(), pos2(r.max.x - 9.0, r.center().y), t.text);
    let resp = tooltip(app, resp, label, desc, "ui.menu", &Value::Null);
    // A click on the suggestion list of a box in the menu (Display Filters) isn't one outside it,
    // even past the menu's edge.
    let on_list = crate::completion::pressed_over_menu(ui.ctx());
    let close =
        if on_list && close == egui::PopupCloseBehavior::CloseOnClickOutside { egui::PopupCloseBehavior::IgnoreClicks } else { close };
    show_menu(&resp, close, |ui| menu(ui, app));
}

/// Shows the menu `opener` opens, closed as `close` says. Where the menu was taller than the
/// window has room for on the roomier side of `opener`, its body scrolls, with a scroll bar beside
/// its rows, so it opens there with its last rows in reach in a short window or a long language; a
/// menu that fits is laid out as it always was.
pub(crate) fn show_menu<R>(opener: &Response, close: egui::PopupCloseBehavior, add: impl FnOnce(&mut Ui) -> R) -> Option<R> {
    let ctx = opener.ctx.clone();
    // Less the menu's frame and a gap from the window's edge. egui opens the popup on whichever
    // side fits, so a button in a bottom bar must lend it the room above rather than the sliver
    // below the button.
    let window = ctx.content_rect();
    let above = opener.rect.top() - window.top();
    let below = window.bottom() - opener.rect.bottom();
    let room = (above.max(below) - 24.0).max(120.0);
    // The menu's height last frame.
    let tall = opener.id.with("menu_body_height");
    // Whether the press under way began on the scroll bar: egui forgets where a press was by the
    // time it reports the click.
    let on_bar = opener.id.with("menu_press_on_bar");
    let bar_area = tall.with("bar_area");
    let prev_room = tall.with("scroll_room");
    // A press and release on the scroll bar in one frame would otherwise be closed by egui's
    // `CloseOnClick` before the body runs; keep the menu open for that frame only.
    let effective_close = if close == egui::PopupCloseBehavior::CloseOnClick && same_frame_bar_tap(&ctx, bar_area) {
        egui::PopupCloseBehavior::CloseOnClickOutside
    } else {
        close
    };
    let shown = egui::Popup::menu(opener).close_behavior(effective_close).show(|ui| {
        ui.set_min_width(MENU_MIN_W);
        scroll_menu_body(ui, opener, tall, on_bar, room, add)
    });
    if shown.is_none() {
        ctx.data_mut(|d| {
            d.remove::<bool>(on_bar);
            d.remove::<(Rect, Rect)>(bar_area);
            d.remove::<f32>(prev_room);
        });
    }
    shown.map(|r| r.inner)
}

/// A plain button whose menu uses [`show_menu`], so a long list scrolls within the window.
pub(crate) fn menu_button<R>(
    ui: &mut Ui,
    label: impl Into<egui::WidgetText>,
    close: egui::PopupCloseBehavior,
    add: impl FnOnce(&mut Ui) -> R,
) -> Response {
    let opener = ui.button(label);
    show_menu(&opener, close, add);
    opener
}

/// Whether this frame holds a press-and-release tap on the scroll bar area stored in `bar_area`,
/// with no release from a press elsewhere.
fn same_frame_bar_tap(ctx: &egui::Context, bar_area: egui::Id) -> bool {
    let Some((menu, rows)) = ctx.data(|d| d.get_temp::<(Rect, Rect)>(bar_area)) else {
        return false;
    };
    ctx.input(|i| {
        let mut on_bar = false;
        let mut tapped_bar = false;
        let mut other_release = false;
        for e in &i.events {
            if let egui::Event::PointerButton { pos, pressed, .. } = e {
                if *pressed {
                    on_bar = menu.contains(*pos) && !rows.contains(*pos);
                } else {
                    if on_bar {
                        tapped_bar = true;
                    } else {
                        other_release = true;
                    }
                    on_bar = false;
                }
            }
        }
        tapped_bar && !other_release
    })
}

/// Scrolls a focused row inside `ui`'s scroll area into view when focus just arrived or when the
/// viewport started scrolling or shrank (`reveal_retained`). Avoids forcing the scroll offset on
/// ordinary frames so wheel and scroll bar input keep working.
fn reveal_focused_row(ui: &mut Ui, reveal_retained: bool) {
    if let Some(focused) = ui.ctx().memory(|m| m.focused())
        && let Some(r) = ui.ctx().read_response(focused)
        && (r.gained_focus() || reveal_retained)
        && ui.min_rect().contains_rect(r.rect)
        && !ui.clip_rect().contains_rect(r.rect)
    {
        ui.scroll_to_rect(r.rect, None);
    }
}

/// Draws `add` as the body of `opener`'s popup: plain while it fits in `room`, scrolled within
/// `room` once it was taller last frame.
fn scroll_menu_body<R>(ui: &mut Ui, opener: &Response, tall: egui::Id, on_bar: egui::Id, room: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    let ctx = ui.ctx().clone();
    let rows_id = opener.id.with("menu_body_rows");
    let bar_area = tall.with("bar_area");
    let prev_room = tall.with("scroll_room");
    let scrolls = ctx.data(|d| d.get_temp::<f32>(tall)).is_some_and(|h| h > room);
    if !scrolls {
        ctx.data_mut(|d| {
            d.remove::<bool>(on_bar);
            d.remove::<(Rect, Rect)>(bar_area);
            d.remove::<f32>(prev_room);
        });
        let top = ui.cursor().min.y;
        let inner = ui.scope_builder(egui::UiBuilder::new().scope_id(rows_id), add).inner;
        let height = ui.min_rect().max.y - top;
        ctx.data_mut(|d| d.insert_temp(tall, height));
        // Grown past the room: scrolls from the next frame, not the next input.
        if height > room {
            ctx.request_repaint();
        }
        return inner;
    }
    let reveal_retained = ctx.data(|d| d.get_temp::<f32>(prev_room)).is_none_or(|prev| room < prev);
    // Beside the rows, not floating over them, so a press on it is told from one on a row.
    ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
    // At least `room` too: egui measures a popup it opens again offering only its default height,
    // and the area would fit itself to that (#5943). Fewer rows than `room` still shrink it.
    let area = egui::ScrollArea::vertical().max_height(room).min_scrolled_height(room);
    let scroll = area.show(ui, |ui| {
        let inner = ui.scope_builder(egui::UiBuilder::new().scope_id(rows_id), add).inner;
        reveal_focused_row(ui, reveal_retained);
        inner
    });
    ctx.data_mut(|d| {
        d.insert_temp(tall, scroll.content_size.y);
        d.insert_temp(prev_room, room);
    });
    // Shrunk to fit: drawn without the scroll area next frame, not at the next input.
    if scroll.content_size.y <= room {
        ctx.request_repaint();
    }
    // egui closes a menu on a click pressed while it was open, one on its scroll bar
    // included; it reads that the press was so after drawing the menu. A press on the bar is
    // forgotten as it is let go, so it only scrolls. Any other click closes the menu, and its
    // submenus, as egui does. Events are walked in order so a same-frame press and release settle
    // cleanly without leaving `on_bar` armed.
    let (rows, menu) = (scroll.inner_rect, ui.min_rect());
    ctx.data_mut(|d| d.insert_temp(bar_area, (menu, rows)));
    let mut started_on_bar = ctx.data(|d| d.get_temp::<bool>(on_bar)).unwrap_or(false);
    let mut clear_press = false;
    ui.input(|i| {
        for e in &i.events {
            if let egui::Event::PointerButton { pos, pressed, .. } = e {
                if *pressed {
                    started_on_bar = menu.contains(*pos) && !rows.contains(*pos);
                } else {
                    if started_on_bar {
                        clear_press = true;
                    }
                    started_on_bar = false;
                }
            }
        }
    });
    if clear_press {
        let pressed_while_open = egui::Popup::default_response_id(opener).with("press_started_while_open");
        ctx.data_mut(|d| d.remove::<bool>(pressed_while_open));
    }
    ctx.data_mut(|d| d.insert_temp(on_bar, started_on_bar));
    scroll.inner
}

/// Shows `opener`'s context menu with [`show_menu`]'s scrolling: a long menu scrolls within the
/// window, and a press on its scroll bar doesn't close it. The menu closes on a click outside it;
/// rows that pick a command close it with `ui.close()`.
pub(crate) fn show_context_menu<R>(opener: &Response, add: impl FnOnce(&mut Ui) -> R) -> Option<R> {
    let ctx = opener.ctx.clone();
    // Less the menu's frame, above and below, and a gap from the window's edge.
    let room = (ctx.content_rect().height() - 2.0 * 24.0).max(120.0);
    let tall = opener.id.with("context_menu_body_height");
    let on_bar = opener.id.with("context_menu_press_on_bar");
    let bar_area = tall.with("bar_area");
    let prev_room = tall.with("scroll_room");
    // Close outside only: a same-frame tap on the scroll bar cannot be told from a click by
    // egui's press marker. Menu rows close the menu themselves.
    let shown = egui::Popup::context_menu(opener).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
        ui.set_min_width(MENU_MIN_W);
        scroll_menu_body(ui, opener, tall, on_bar, room, add)
    });
    if shown.is_none() {
        ctx.data_mut(|d| {
            d.remove::<bool>(on_bar);
            d.remove::<(Rect, Rect)>(bar_area);
            d.remove::<f32>(prev_room);
        });
    }
    shown.map(|r| r.inner)
}

/// A frameless button as a row of a menu or list. Such a button paints nothing behind its text,
/// so the row's hover (or pressed) fill goes under it, `expand` wider than the row on each side.
pub fn row_button(ui: &mut Ui, on: bool, button: egui::Button<'_>, expand: f32) -> Response {
    let under = ui.painter().add(egui::Shape::Noop);
    let resp = ui.add_enabled(on, button);
    if let Some(fill) = row_fill(on, &resp, &Tokens::get(ui.ctx())) {
        ui.painter().set(under, egui::Shape::rect_filled(resp.rect.expand2(vec2(expand, 0.0)), CornerRadius::same(5), fill));
    }
    resp
}

/// The highlight a menu row paints under itself in `resp`'s state, if any (none at rest or disabled).
pub fn row_fill(on: bool, resp: &Response, t: &Tokens) -> Option<egui::Color32> {
    if !on {
        None
    } else if resp.is_pointer_button_down_on() {
        Some(t.pressed)
    } else if resp.hovered() {
        Some(t.hover)
    } else {
        None
    }
}

/// Room for a menu row's icon before its label.
const MENU_ICON_W: f32 = 22.0;

/// A menu row that runs a command (disabled when the command is).
pub fn menu_item(ui: &mut Ui, app: &mut RustGisApp, icon: &str, label: &str, id: &str, params: Value) {
    menu_item_response(ui, app, icon, label, id, params);
}

/// [`menu_item`], returning the row's response.
pub fn menu_item_response(ui: &mut Ui, app: &mut RustGisApp, icon: &str, label: &str, id: &str, params: Value) -> Response {
    let on = enabled(app, id);
    let shortcut = crate::keymap::shortcut_text(ui.ctx(), app, id, &params);
    let resp = menu_row(ui, icon, tl!(label), &shortcut, on);
    if resp.clicked() {
        let _ = app.run_by_user(id, params);
        ui.close();
    }
    resp
}

/// Where a menu row draws its icon.
pub fn menu_icon_rect(ui: &Ui, resp: &Response) -> Rect {
    Rect::from_center_size(resp.rect.left_center() + vec2(ui.spacing().button_padding.x + MENU_ICON_W / 2.0 - 2.0, 0.0), vec2(16.0, 16.0))
}

/// Where a large button draws its icon.
pub fn big_icon_rect(r: Rect) -> Rect {
    Rect::from_center_size(pos2(r.center().x, r.min.y + 21.0), vec2(32.0, 32.0))
}

/// Where a small button draws its icon.
pub fn small_icon_rect(r: Rect) -> Rect {
    Rect::from_center_size(pos2(r.min.x + 13.0, r.center().y), vec2(18.0, 18.0))
}

/// A menu row with an icon (empty for none) before an already translated label, and a shortcut
/// (empty for none) after it. The caller acts on a click and closes the menu.
pub fn menu_row(ui: &mut Ui, icon: &str, label: &str, shortcut: &str, on: bool) -> Response {
    let mut button = egui::Button::new(menu_text(ui, icon, label)).frame(false).min_size(vec2(0.0, 24.0));
    // Only with a shortcut: an empty right text would end the button's accessible label in a space.
    if !shortcut.is_empty() {
        button = button.right_text(shortcut);
    }
    let resp = row_button(ui, on, button, 4.0);
    menu_icon(ui, &resp, icon);
    resp
}

/// A menu row with an icon and a highlight when it represents the current choice.
pub(crate) fn selectable_menu_row(ui: &mut Ui, icon: &str, label: &str, selected: bool) -> Response {
    let button = egui::Button::selectable(selected, menu_text(ui, icon, label)).min_size(vec2(ui.available_width(), 0.0));
    let response = ui.add(button);
    menu_icon(ui, &response, icon);
    response
}

/// A row of a menu that closes on a pick: a dot before the current choice, and no fill of its own
/// (a filled row is the one under the pointer or the keyboard). A menu that stays open has radio
/// buttons instead.
pub(crate) fn choice_row(ui: &mut Ui, selected: bool, label: impl Into<egui::WidgetText>) -> Response {
    let label = label.into();
    let text = label.text().to_string();
    let response = ui.add(choice_button(ui, selected, label));
    choice_info(ui, &response, selected, &text);
    response
}

/// The button of [`choice_row`], for a row with more than a label. Give its response to
/// [`choice_info`].
pub(crate) fn choice_button<'a>(ui: &Ui, selected: bool, atoms: impl egui::IntoAtoms<'a>) -> egui::Button<'a> {
    // As wide with no dot, so that the labels line up.
    let dot = egui::Atom::paint(vec2(ui.spacing().icon_width, 0.0), move |ui, args| {
        if selected {
            ui.painter().circle_filled(args.rect.center(), CHOICE_DOT_R, args.fallback_text_color);
        }
    });
    let mut atoms = atoms.into_atoms();
    atoms.push_left(dot);
    // Not `selected`, which fills the row.
    egui::Button::new(atoms).frame(true).frame_when_inactive(false)
}

/// Tells screen readers that a [`choice_button`] named `text` is one of several choices.
pub(crate) fn choice_info(ui: &Ui, response: &Response, selected: bool, text: &str) {
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, ui.is_enabled(), selected, text));
}

/// The radius of the dot before a menu's current choice.
const CHOICE_DOT_R: f32 = 3.2;

/// A menu row with an icon that opens a submenu of `add`'s rows, at least [`SUBMENU_MIN_W`]
/// wide: in a menu of [`menu_item`] rows, as tall as they are.
pub fn submenu_row(ui: &mut Ui, icon: &str, label: &str, add: impl FnOnce(&mut Ui)) {
    submenu_row_with(ui, icon, label, |ui| scrollable_submenu_body(ui, 0.0, false, add));
}

/// [`submenu_row`] around a whole `body`.
fn submenu_row_with(ui: &mut Ui, icon: &str, label: &str, body: impl FnOnce(&mut Ui)) {
    let button = egui::Button::new(menu_text(ui, icon, label))
        .min_size(vec2(0.0, 24.0))
        .right_text(egui::containers::menu::SubMenuButton::arrow_atom(None));
    let config = submenu_config(ui);
    let (resp, _) = egui::containers::menu::SubMenuButton::from_button(button).config(config).ui(ui, body);
    menu_icon(ui, &resp, icon);
}

/// A row that opens a submenu of `add`'s rows, at least [`SUBMENU_MIN_W`] wide: in a menu of
/// plain buttons, as tall as they are (a menu of [`menu_item`] rows uses [`submenu_row`]).
/// A list taller than [`LONG_SUBMENU_MAX_H`] scrolls within the window.
pub fn submenu(ui: &mut Ui, label: &str, add: impl FnOnce(&mut Ui)) -> Response {
    submenu_with(ui, label, |ui| scrollable_submenu_body(ui, 0.0, false, add))
}

/// [`submenu`] around a whole `body`.
fn submenu_with(ui: &mut Ui, label: &str, body: impl FnOnce(&mut Ui)) -> Response {
    if egui::containers::menu::is_in_menu(ui) {
        let config = submenu_config(ui);
        egui::containers::menu::SubMenuButton::new(label).config(config).ui(ui, body).0
    } else {
        ui.menu_button(label, body).response
    }
}

/// Rows past which a list in [`filter_submenu`] has a filter box (#5255): about where it starts
/// to scroll ([`LONG_SUBMENU_MAX_H`]).
const FILTER_BOX_PAST: usize = 12;

/// The least width of a list with a filter box, so its hint can be read.
const FILTER_BOX_MIN_W: f32 = 160.0;

/// What a list in [`filter_submenu`] lists, for its box's hint and its "nothing matches" line.
#[derive(Clone, Copy)]
pub(crate) enum FilterOf {
    Fields,
    /// A raster's bands, or colour ramps.
    Other,
}

/// What is typed into a list's filter box, for the list to drop its other rows by.
#[derive(Default)]
pub(crate) struct ListFilter {
    /// Lowercased.
    needle: String,
    matched: std::cell::Cell<bool>,
}

impl ListFilter {
    /// Whether the row named `name` stays: it contains the typed text, case ignored, as the
    /// Labels pane matches. `name` is in logical order, not as right-to-left text is painted.
    pub(crate) fn keeps(&self, name: &str) -> bool {
        let kept = self.needle.is_empty() || name.to_lowercase().contains(&self.needle);
        self.matched.set(self.matched.get() || kept);
        kept
    }
}

/// [`submenu`] for a list with `rows` rows that a filter box can narrow: past
/// [`FILTER_BOX_PAST`] of them it starts with one. `add` draws the rows [`ListFilter::keeps`],
/// and any that always stay.
pub(crate) fn filter_submenu(ui: &mut Ui, label: &str, of: FilterOf, rows: usize, add: impl FnOnce(&mut Ui, &ListFilter)) -> Response {
    submenu_with(ui, label, |ui| filtered_body(ui, of, rows, add))
}

/// [`filter_submenu`] as a [`submenu_row`].
pub(crate) fn filter_submenu_row(ui: &mut Ui, icon: &str, label: &str, of: FilterOf, rows: usize, add: impl FnOnce(&mut Ui, &ListFilter)) {
    submenu_row_with(ui, icon, label, |ui| filtered_body(ui, of, rows, add));
}

/// What [`filtered_body`] keeps while its list is shown.
#[derive(Clone, Default)]
struct KeptFilter {
    text: String,
    /// The pass the list was last shown in.
    pass: u64,
    /// The size of the whole list, box included.
    size: egui::Vec2,
}

/// The body of [`filter_submenu`]: a filter box above [`scrollable_submenu_body`], outside its
/// scroll area. The text is forgotten once the list closes, so it opens whole next time.
fn filtered_body(ui: &mut Ui, of: FilterOf, rows: usize, add: impl FnOnce(&mut Ui, &ListFilter)) {
    let id = ui.scope_id().with("list_filter");
    let pass = ui.ctx().cumulative_pass_nr();
    // Not shown last pass: the list was closed since.
    let mut kept = ui.data(|d| d.get_temp::<KeptFilter>(id)).filter(|k| k.pass + 1 >= pass).unwrap_or_default();
    kept.pass = pass;
    // Kept while it has text, so it stays when the rows left would fit without it.
    if rows <= FILTER_BOX_PAST && kept.text.is_empty() {
        let all = ListFilter::default();
        scrollable_submenu_body(ui, 0.0, false, |ui| add(ui, &all));
        return;
    }
    let (hint, nothing) = match of {
        FilterOf::Fields => (tl!("Search fields"), tl!("No fields match")),
        FilterOf::Other => (tl!("Search"), tl!("No matches")),
    };
    // Filtered, the list stays as large as the whole one, so it neither moves nor flips from above
    // its row to below it under the typing.
    if !kept.text.is_empty() {
        ui.set_min_size(kept.size);
    }
    let top = ui.cursor().min.y;
    let width = kept.size.x.max(FILTER_BOX_MIN_W);
    ui.set_min_width(width);
    let size = vec2(width, ui.spacing().interact_size.y);
    let changed = ui.allocate_ui(size, |ui| search_field(ui, &mut kept.text, hint).changed()).inner;
    ui.separator();
    let used = ui.cursor().min.y - top;
    let list = ListFilter { needle: kept.text.to_lowercase(), ..ListFilter::default() };
    scrollable_submenu_body(ui, used, changed, |ui| {
        add(ui, &list);
        if !list.needle.is_empty() && !list.matched.get() {
            ui.weak(nothing);
        }
    });
    if kept.text.is_empty() {
        kept.size = ui.min_rect().size();
    }
    if ui.will_parent_close() {
        ui.data_mut(|d| d.remove::<KeptFilter>(id));
    } else {
        ui.data_mut(|d| d.insert_temp(id, kept));
    }
}

/// The most a submenu's rows take before they scroll: about 12 rows.
pub const LONG_SUBMENU_MAX_H: f32 = 300.0;

/// The rows of [`submenu`], [`submenu_row`], [`long_submenu`] and [`filter_submenu`]: plain while
/// they fit in [`LONG_SUBMENU_MAX_H`] and the window, less the `used` height above them, scrolled
/// within that height once they were taller last frame, with a row given keyboard focus scrolled
/// into view. `to_top` shows a scrolled list from its first row again.
fn scrollable_submenu_body(ui: &mut Ui, used: f32, to_top: bool, add: impl FnOnce(&mut Ui)) {
    ui.set_min_width(SUBMENU_MIN_W);
    // A row never wraps: a long label widens the submenu instead of wrapping into a taller row,
    // as [`long_submenu`] already did for its lists.
    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
    // Fixed, not the room under the row: egui opens a submenu upward when it doesn't fit below,
    // and the room under a low row would squeeze a short submenu. 24: the gap from the window's
    // edge `show_menu` keeps.
    let h = (LONG_SUBMENU_MAX_H.min(ui.ctx().content_rect().height() - 2.0 * 24.0) - used).max(0.0);
    let tall = ui.scope_id().with("submenu_body_height");
    let rows_id = ui.scope_id().with("submenu_rows");
    let prev_room = tall.with("scroll_room");
    let scrolls = ui.ctx().data(|d| d.get_temp::<f32>(tall)).is_some_and(|height| height > h);
    if !scrolls {
        ui.ctx().data_mut(|d| d.remove::<f32>(prev_room));
        let top = ui.cursor().min.y;
        ui.scope_builder(egui::UiBuilder::new().scope_id(rows_id), add);
        let height = ui.min_rect().max.y - top;
        ui.ctx().data_mut(|d| d.insert_temp(tall, height));
        // Grown past the height: scrolls from the next frame, not the next input.
        if height > h {
            ui.ctx().request_repaint();
        }
        return;
    }
    let reveal_retained = ui.ctx().data(|d| d.get_temp::<f32>(prev_room)).is_none_or(|prev| h < prev);
    // Beside the rows, as `show_menu`'s bar is (#3636), not over them.
    ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
    let mut area = egui::ScrollArea::vertical().max_height(h);
    if to_top {
        area = area.vertical_scroll_offset(0.0);
    }
    let scroll = area.show(ui, |ui| {
        // The rows keep the width a plain submenu gives them; the bar sits beside them.
        ui.set_min_width(SUBMENU_MIN_W);
        ui.scope_builder(egui::UiBuilder::new().scope_id(rows_id), add);
        reveal_focused_row(ui, reveal_retained);
    });
    ui.ctx().data_mut(|d| {
        d.insert_temp(tall, scroll.content_size.y);
        d.insert_temp(prev_room, h);
    });
    // Shrunk to fit: drawn without the scroll area next frame, not at the next input.
    if scroll.content_size.y <= h {
        ui.ctx().request_repaint();
    }
}

/// A submenu's config. In a menu that closes on any click, the submenu closes on clicks outside
/// itself: egui has no press memory for submenu scroll bars, so a click on one would otherwise
/// close the whole menu before it could scroll. Rows that pick a value close the menu themselves.
fn submenu_config(ui: &Ui) -> egui::containers::menu::MenuConfig {
    let mut config = egui::containers::menu::MenuConfig::find(ui);
    if config.close_behavior == egui::PopupCloseBehavior::CloseOnClick {
        config.close_behavior = egui::PopupCloseBehavior::CloseOnClickOutside;
    }
    config
}

/// A dropdown whose current choice, `shown`, goes on to the next line where it is too long for the
/// pane, rather than past the pane's edge. A right-to-left choice's rows are broken here, as the
/// dropdown's own wrapping would reverse them.
pub(crate) fn wrapped_combo(ui: &Ui, id: impl egui::AsIdSalt, shown: &str) -> egui::ComboBox<'static> {
    let space = ui.spacing();
    let room = ui.available_width() - 2.0 * space.button_padding.x - space.icon_spacing - space.icon_width;
    let font = egui::TextStyle::Button.resolve(ui.style());
    egui::ComboBox::from_id_salt(id).selected_text(crate::i18n::fit_display_to(ui, shown, room, &font)).wrap()
}

/// [`submenu`] for a list named as one that can be long (a layer's fields, colour ramps); it
/// scrolls the same way.
pub fn long_submenu(ui: &mut Ui, label: &str, add: impl FnOnce(&mut Ui)) -> Response {
    submenu(ui, label, add)
}

/// A menu row's label: with an icon, it starts after it, so the icon is drawn inside the row (and the menu).
fn menu_text(ui: &Ui, icon: &str, label: &str) -> egui::WidgetText {
    if icon.is_empty() {
        return label.into();
    }
    let mut job = egui::text::LayoutJob::default();
    let font = egui::TextStyle::Button.resolve(ui.style());
    job.append(label, MENU_ICON_W, egui::TextFormat::simple(font, egui::Color32::PLACEHOLDER));
    job.into()
}

/// Draws a menu row's icon in the room [`menu_text`] left for it.
fn menu_icon(ui: &Ui, resp: &Response, icon: &str) {
    if icon.is_empty() {
        return;
    }
    let t = Tokens::get(ui.ctx());
    icons::paint(ui.painter(), menu_icon_rect(ui, resp), icon, t.icon, t.accent);
}

/// A ribbon group: controls laid out left to right over a centred label, with a separator. Its
/// English title is its id in Settings › Customize › Ribbon; nothing is drawn while it is hidden.
pub fn group(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui)) {
    group_as(ui, title, title, add);
}

/// [`group`] with an id of its own, for a title that is already translated (a plugin's).
pub fn group_as(ui: &mut Ui, id: &str, title: &str, add: impl FnOnce(&mut Ui)) {
    if !crate::ribbon::groups::skip(ui, id) {
        framed_group(ui, title, add);
    }
}

/// [`group`], always drawn. Whatever goes through here counts as something the tab shows.
pub(crate) fn framed_group(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui)) {
    crate::ribbon::groups::note_drawn(ui);
    let title = tl!(title);
    let t = Tokens::get(ui.ctx());
    let start = ui.cursor().min;
    let inner = ui.vertical(|ui| {
        ui.spacing_mut().item_spacing = vec2(2.0, 1.0);
        let r = ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
            ui.set_min_height(CONTENT_H);
            ui.spacing_mut().item_spacing = vec2(2.0, 1.0);
            add(ui);
        });
        let lw = text_w(ui, title, regular(11.0));
        let w = r.response.rect.width().max(lw + 12.0);
        ui.allocate_exact_size(vec2(w, LABEL_H), Sense::hover());
        w
    });
    let w = inner.inner;
    ui.painter().text(
        pos2(start.x + w / 2.0, start.y + CONTENT_H + LABEL_H / 2.0 - 1.0),
        Align2::CENTER_CENTER,
        title,
        regular(11.0),
        t.group_label,
    );
    ui.add_space(6.0);
    let x = ui.cursor().min.x;
    ui.painter().line_segment([pos2(x, start.y + 6.0), pos2(x, start.y + CONTENT_H + LABEL_H - 4.0)], Stroke::new(1.0, t.border));
    ui.add_space(7.0);
}

/// A column of up to three small controls.
pub fn col(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing = vec2(1.0, 1.0);
        ui.add_space(1.0);
        add(ui);
    });
}

/// A compact labelled combo for ribbons. Returns the chosen value when changed.
pub fn ribbon_combo(ui: &mut Ui, id: &str, label: &str, current: &str, options: &[String], width: f32) -> Option<String> {
    let mut out = None;
    ui.horizontal(|ui| {
        if !label.is_empty() {
            ui.label(egui::RichText::new(tl!(label)).size(11.5));
        }
        egui::ComboBox::from_id_salt(id)
            .selected_text(crate::i18n::shaped(current))
            .width(width)
            .show_ui(ui, |ui| {
                for o in options {
                    if ui.selectable_label(o == current, crate::i18n::shaped(o)).clicked() {
                        out = Some(o.clone());
                    }
                }
            })
            .response
            .on_hover_text(tl!(label));
    });
    out
}

/// A filled action button (Run, Install…). Painted here so the label sits in the middle of the
/// button: egui places button text by the font's line metrics, which leaves some fonts low.
pub fn primary_button(ui: &mut Ui, label: &str, enabled: bool, min_size: egui::Vec2) -> Response {
    let t = Tokens::get(ui.ctx());
    let font = semibold(13.0);
    // A label wider than the room wraps, and the button grows taller, rather than wider than its pane.
    let room = ui.available_width().max(min_size.x);
    let wrapped = ui.painter().layout(label.to_string(), font.clone(), egui::Color32::WHITE, (room - 28.0).max(40.0));
    let lines = wrapped.rows.len();
    let tall = if lines > 1 { wrapped.size().y + 12.0 } else { 0.0 };
    let size = vec2(min_size.x.max((wrapped.size().x + 28.0).min(room)), min_size.y.max(28.0).max(tall));
    let (r, resp) = ui.allocate_exact_size(size, if enabled { Sense::click() } else { Sense::hover() });
    // Screen readers (and UI tests) find it by its label.
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    let fill = if !enabled {
        t.green.gamma_multiply(0.45)
    } else if resp.is_pointer_button_down_on() {
        t.green.gamma_multiply(0.8)
    } else if resp.hovered() {
        t.green.gamma_multiply(0.9)
    } else {
        t.green
    };
    ui.painter().rect_filled(r, CornerRadius::same(6), fill);
    if lines > 1 {
        ui.painter().galley((r.center() - wrapped.size() / 2.0).round(), wrapped, egui::Color32::WHITE);
    } else {
        centred_label(ui, r, label, font, egui::Color32::WHITE);
    }
    if enabled { resp.on_hover_cursor(egui::CursorIcon::PointingHand) } else { resp }
}

/// Maximum content width inside the dialog frame and a small margin at each edge of the viewport.
pub(crate) fn dialog_width(ctx: &egui::Context, preferred: f32, frame: egui::Frame) -> f32 {
    preferred.min((ctx.content_rect().width() - frame.total_margin().sum().x - 16.0).max(0.0))
}

/// A dialog button (OK, Cancel…): `fill` paints it as the default action, otherwise it takes the
/// theme's button look. Painted like [`primary_button`] so the label sits in the middle.
pub fn dialog_button(ui: &mut Ui, label: &str, fill: Option<egui::Color32>, min_size: egui::Vec2) -> Response {
    let font = if fill.is_some() { semibold(12.5) } else { regular(12.5) };
    let size = vec2(min_size.x.max(text_w(ui, label, font.clone()) + 24.0), min_size.y);
    let (r, resp) = ui.allocate_exact_size(size, Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    let v = *ui.style().interact(&resp);
    let (bg, text) = match fill {
        Some(c) if resp.is_pointer_button_down_on() => (c.gamma_multiply(0.8), egui::Color32::WHITE),
        Some(c) if resp.hovered() => (c.gamma_multiply(0.9), egui::Color32::WHITE),
        Some(c) => (c, egui::Color32::WHITE),
        None => (v.weak_bg_fill, v.text_color()),
    };
    ui.painter().rect(r, v.corner_radius, bg, if fill.is_some() { Stroke::NONE } else { v.bg_stroke }, egui::StrokeKind::Inside);
    centred_label(ui, r, label, font, text);
    resp
}

/// Paints `label` centred in `r` on its capital letters (baseline to cap height) rather than on
/// the font's line box, whose ascent and descent are uneven in some faces.
fn centred_label(ui: &Ui, r: Rect, label: &str, font: egui::FontId, color: egui::Color32) {
    let painter = ui.painter();
    let galley = painter.layout_no_wrap(label.to_string(), font.clone(), color);
    let cap = painter.layout_no_wrap("H".to_string(), font, color);
    let mid = cap
        .rows
        .first()
        .and_then(|row| Some((row.pos.y + row.glyphs.first()?.pos.y, row.pos.y + row.visuals.mesh_bounds.min.y)))
        .filter(|(base, top)| base > top)
        .map(|(base, top)| (base + top) / 2.0)
        .unwrap_or(galley.size().y / 2.0);
    painter.galley(pos2(r.center().x - galley.size().x / 2.0, r.center().y - mid).round(), galley, color);
}

/// A small icon button (back, close…), drawn with the app's own icons rather than a glyph the
/// interface font may lack.
pub fn icon_button(ui: &mut Ui, icon: &str, hover: &str) -> Response {
    let t = Tokens::get(ui.ctx());
    let (r, resp) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(r, CornerRadius::same(5), t.hover);
    }
    ui.painter().rect_stroke(r, CornerRadius::same(5), Stroke::new(1.0, t.border), egui::StrokeKind::Inside);
    icons::paint(ui.painter(), r.shrink(5.0), icon, t.text, t.accent);
    resp.on_hover_text(hover)
}

/// A search field, laid out like Command Search's (#337): the search icon, a frameless text box
/// with `hint` and, once it holds text, a ✕ that clears it, across the width it is given (the
/// caller adds margins and any separator). Escape clears the text, and on an empty box lets go
/// of the focus. Returns the text box's response, marked changed when the ✕ or Escape clear it.
///
/// In a menu (#5255), ↑ and ↓ go on to the menu's rows, Enter does nothing, and Escape clears the
/// text, or on an empty box closes the menu, without going further.
pub fn search_field(ui: &mut Ui, text: &mut String, hint: &str) -> Response {
    let t = Tokens::get(ui.ctx());
    let menu = egui::containers::menu::is_in_menu(ui);
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
        icons::paint(ui.painter(), r, "search", t.text_dim, t.accent);
        let clear = !text.is_empty();
        let room = ui.available_width() - if clear { 22.0 + ui.spacing().item_spacing.x } else { 0.0 };
        // The box keeps Escape (egui would drop its focus on it before the global shortcuts ran,
        // which then take the key): Escape clears the text, and on an empty box lets go.
        // In a menu ↑ and ↓ are the menu's, but for an input method's candidates.
        let composing = menu && composing(ui);
        let vertical_arrows = !menu || composing;
        let keys = egui::EventFilter { horizontal_arrows: true, vertical_arrows, escape: true, ..Default::default() };
        let mut edit = egui::TextEdit::singleline(text).hint_text(hint).frame(egui::Frame::NONE);
        if menu {
            // Enter would take the focus from the box.
            edit = edit.return_key(None::<egui::KeyboardShortcut>);
        }
        let mut edit = ui.add(edit.desired_width(room).event_filter(keys));
        if menu {
            // egui gives screen readers the hint as a placeholder only.
            ui.ctx().accesskit_node_builder(edit.id, |node| node.set_label(hint));
            menu_search_keys(ui, &mut edit, text, composing);
        } else if edit.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            if text.is_empty() {
                edit.surrender_focus();
            } else {
                text.clear();
                edit.mark_changed();
            }
        }
        if clear {
            // In a menu the ✕ takes no focus, so ↓ from the box reaches the first row.
            let sense = if menu { Sense::CLICK } else { Sense::click() };
            let (r, resp) = ui.allocate_exact_size(vec2(22.0, 22.0), sense);
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tl!("Clear")));
            if resp.hovered() {
                ui.painter().rect_filled(r, CornerRadius::same(5), t.hover);
            }
            icons::paint(ui.painter(), r.shrink(5.0), "close", t.text_dim, t.accent);
            if resp.on_hover_text(tl!("Clear")).clicked() {
                text.clear();
                edit.mark_changed();
            }
        }
        edit
    })
    .inner
}

/// Whether an input method is composing text in the box drawn in `ui`: its Preedit, kept until
/// the text is committed or dropped, or the box is no longer shown.
fn composing(ui: &Ui) -> bool {
    let id = ui.scope_id().with("composing");
    let pass = ui.ctx().cumulative_pass_nr();
    let latest = ui.input(|i| {
        i.events.iter().rev().find_map(|e| match e {
            egui::Event::Ime(egui::ImeEvent::Preedit { text, .. }) => Some(!text.is_empty()),
            egui::Event::Ime(egui::ImeEvent::Commit(_)) => Some(false),
            _ => None,
        })
    });
    let kept = ui.data(|d| d.get_temp::<(bool, u64)>(id)).filter(|(_, at)| at + 1 >= pass);
    let now = latest.unwrap_or_else(|| kept.is_some_and(|(on, _)| on));
    ui.data_mut(|d| d.insert_temp(id, (now, pass)));
    now
}

/// The pass a menu's search box last held text in.
fn menu_search_text_id() -> egui::Id {
    egui::Id::unique("menu_search_text")
}

/// Set when a menu's search box takes an Escape.
fn menu_search_escape_id() -> egui::Id {
    egui::Id::unique("menu_search_escape")
}

/// Whether a menu's search box holds text, this pass or the last: Escape is its own, to clear it,
/// before it closes the menu (#5255).
pub(crate) fn menu_search_holds_text(ctx: &egui::Context) -> bool {
    let pass = ctx.cumulative_pass_nr();
    ctx.data(|d| d.get_temp::<u64>(menu_search_text_id())).is_some_and(|held| held + 1 >= pass)
}

/// Whether a menu's search box took an Escape since this was last asked.
pub(crate) fn take_menu_search_escape(ctx: &egui::Context) -> bool {
    ctx.data_mut(|d| d.remove_temp::<bool>(menu_search_escape_id())).is_some()
}

/// [`search_field`]'s Enter and Escape in a menu, taken so that neither reaches the menu, a dialog
/// or the map behind. While an input method is composing, or on the frame it ends, they do nothing.
/// Also keeps the focus on the box from an arrow that came as composing began.
fn menu_search_keys(ui: &mut Ui, edit: &mut Response, text: &mut String, composing: bool) {
    let ime = composing || ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Ime(_))));
    if composing && edit.has_focus() {
        // egui read this frame's ↑ or ↓ by the last frame's filter, before composing: drop the
        // move before the menu takes it to a row.
        ui.memory_mut(|m| m.move_focus(egui::FocusDirection::None));
    }
    if edit.has_focus() {
        ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
    }
    // Escape also with the focus on a row, while the box has text.
    if edit.has_focus() || !text.is_empty() {
        // A held key clears once, and doesn't go on to close the menu.
        let pressed = ui
            .input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Key { key: egui::Key::Escape, pressed: true, repeat: false, .. })));
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) && pressed && !ime {
            if text.is_empty() {
                ui.close();
            } else {
                text.clear();
                edit.mark_changed();
                edit.request_focus();
            }
            ui.data_mut(|d| d.insert_temp(menu_search_escape_id(), true));
        }
    }
    if !text.is_empty() {
        let pass = ui.ctx().cumulative_pass_nr();
        ui.data_mut(|d| d.insert_temp(menu_search_text_id(), pass));
    }
}

/// A colour button whose picker has no "Additive" blending (#381). RustGIS symbols blend normally
/// only, and egui's additive colour is a premultiplied one with zero alpha, which unmultiplies to
/// transparent black (`to_srgba_unmultiplied`): picking it made the symbol disappear.
pub fn color_button(ui: &mut Ui, color: &mut egui::Color32) -> Response {
    egui::color_picker::color_edit_button_srgba(ui, color, egui::color_picker::Alpha::OnlyBlend)
}

/// A colour button with no opacity, for a colour that has none, such as a light's: at an opacity
/// of 0, [`color_button`]'s `Color32` loses its red, green and blue, so a blue picked there would
/// come back black.
pub fn opaque_color_button(ui: &mut Ui, color: &mut egui::Color32) -> Response {
    egui::color_picker::color_edit_button_srgba(ui, color, egui::color_picker::Alpha::Opaque)
}

/// A colour button for a symbol's fill, which may be transparent: its hue survives an opacity of
/// 0, where `Color32` (and [`color_button`]) loses it. The colour picked, if one was.
pub fn rgba_button(ui: &mut Ui, color: rustgis_engine::map::Rgba) -> (Response, Option<rustgis_engine::map::Rgba>) {
    // The picker's own state while it shows this colour, as egui keeps it for its buttons: the hue
    // stays where it was on black or grey, which have none of their own.
    let id = ui.next_auto_id().with("rgba_button");
    let kept = ui.data(|d| d.get_temp::<([u8; 4], egui::ecolor::Hsva)>(id)).filter(|(c, _)| *c == color.0);
    let mut hsva = kept.map_or_else(
        || {
            // Construct hue independently of alpha: Color32 discards hidden RGB at zero.
            let mut hsva = egui::ecolor::Hsva::from_srgb([color.r(), color.g(), color.b()]);
            hsva.a = f32::from(color.a()) / 255.0;
            hsva
        },
        |(_, hsva)| hsva,
    );
    let before = hsva;
    // egui creates the popup from the context, not this Ui's scoped style.
    // Borrow linear numeric editing only while a transparent picker is open. The units chosen
    // when an edit begins hold until it ends (the pointer let go, no number being typed), so they
    // don't change in the middle of a drag or of typing that moves the opacity to or from 0.
    // This button's own popup, as egui names it, not any popup.
    let open = egui::Popup::is_id_open(ui.ctx(), ui.auto_id_with("popup"));
    let linear_id = id.with("linear");
    // An edit is a press held down, or typing into one number: the same one, as focus can pass
    // straight to another; the button itself keeping focus isn't one.
    let button = ui.next_auto_id();
    let typing = ui.ctx().memory(|m| m.focused()).filter(|f| *f != button);
    let pressed = ui.input(|i| i.pointer.any_down());
    let held = ui
        .data(|d| d.get_temp::<(Option<egui::Id>, bool)>(linear_id))
        .filter(|(was, _)| pressed || (typing.is_some() && *was == typing))
        .map(|(_, linear)| linear);
    let linear = open && held.unwrap_or(color.a() == 0);
    if open {
        ui.data_mut(|d| d.insert_temp(linear_id, (typing, linear)));
    } else {
        ui.data_mut(|d| d.remove::<(Option<egui::Id>, bool)>(linear_id));
    }
    let styles = linear.then(|| [egui::Theme::Light, egui::Theme::Dark].map(|theme| (theme, ui.ctx().style_of(theme))));
    if styles.is_some() {
        ui.ctx().global_style_mut(|style| style.visuals.numeric_color_space = egui::style::NumericColorSpace::Linear);
    }
    let response = egui::color_picker::color_edit_button_hsva(ui, &mut hsva, egui::color_picker::Alpha::OnlyBlend);
    if let Some(styles) = styles {
        // The popup's numeric-mode button can change both themes; restore both
        // immediately so no other picker or later frame inherits the override.
        for (theme, style) in styles {
            ui.ctx().set_style_of(theme, style);
        }
    }
    let shown = picked_colour(hsva, before, color);
    // egui's round trip through its own colour model can report a change that isn't one, every
    // frame the popup is open: only a colour that differs is picked.
    let picked = (response.changed() && shown != color).then_some(shown);
    // Kept for the colour the caller holds next frame: the one picked, else this one.
    ui.data_mut(|d| d.insert_temp(id, (picked.unwrap_or(color).0, hsva)));
    (response, picked)
}

/// The colour a picker left at `hsva` for `old`, which it showed as `before`: the picker's colour
/// when its red, green or blue changed, else `old`'s own channels at the picker's opacity, as an
/// opacity-only edit leaves channels the picker may not hold exactly (at opacity 0, its own
/// colour model can't). Both may change in one frame (two accessibility requests).
pub fn picked_colour(hsva: egui::ecolor::Hsva, before: egui::ecolor::Hsva, old: rustgis_engine::map::Rgba) -> rustgis_engine::map::Rgba {
    let rgb = rustgis_engine::map::Rgba(hsva.to_srgba_unmultiplied());
    if hsva.to_srgb() != before.to_srgb() { rgb } else { old.with_alpha(rgb.a()) }
}

#[cfg(test)]
mod tests {
    use egui_kittest::kittest::Queryable;

    /// A menu taller than the room under its button scrolls, with a scroll bar, and still closes as a
    /// menu does: not as it scrolls or on its scroll bar, but on a click in a row that doesn't close
    /// it itself, and on a click outside.
    #[test]
    fn a_menu_that_scrolls_closes_as_a_menu_does() {
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(300.0, 300.0)).build_ui(|ui| {
            let opener = ui.button("Open");
            super::show_menu(&opener, egui::PopupCloseBehavior::CloseOnClick, |ui| {
                for i in 0..30 {
                    let _ = ui.button(format!("Row {i}"));
                }
            });
        });
        let open = |h: &mut egui_kittest::Harness<'_>| {
            h.get_by_label("Open").click();
            // Laid out once to measure it, then scrolled.
            h.run_steps(4);
            assert!(h.query_by_label("Row 1").is_some(), "the menu opens");
        };
        open(&mut h);
        let top = h.get_by_label("Row 1").rect().min.y;
        h.hover_at(h.get_by_label("Row 1").rect().center());
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -60.0),
            modifiers: egui::Modifiers::NONE,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
        });
        h.run_steps(3);
        assert!(h.query_by_label("Row 1").is_some_and(|row| row.rect().min.y < top), "it scrolls and stays open");
        // Its scroll bar, beside the rows: a click there keeps it open.
        let row = h.get_by_label("Row 4").rect();
        let bar = egui::pos2(row.max.x + 7.0, row.center().y);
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
        assert!(h.query_by_label("Row 4").is_some(), "a click on its scroll bar keeps it open");
        h.input_mut().events.extend([
            egui::Event::PointerButton { pos: bar, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE },
            egui::Event::PointerButton { pos: bar, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE },
        ]);
        h.run_steps(2);
        assert!(h.query_by_label("Row 4").is_some(), "a same-frame tap on its scroll bar keeps it open");
        h.get_by_label("Row 3").click();
        h.run_steps(3);
        assert!(h.query_by_label("Row 3").is_none(), "a click in a row closes it");
        open(&mut h);
        let outside = egui::pos2(295.0, 295.0);
        h.event(egui::Event::PointerMoved(outside));
        h.run();
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton {
                pos: outside,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
            h.run();
        }
        h.run_steps(2);
        assert!(h.query_by_label("Row 1").is_none(), "a click outside closes it");
    }

    /// [`super::picked`] closes a menu that sets one thing, and leaves one that
    /// [`super::holds_settings`] open (#5298).
    #[test]
    fn picked_closes_only_a_menu_that_sets_one_thing() {
        fn rows(ui: &mut egui::Ui, _: &mut crate::RustGisApp) {
            let row = ui.button("Row");
            super::picked(ui, &row);
        }
        for several in [false, true] {
            let mut fonts = false;
            let mut h = egui_kittest::Harness::builder().build_ui_state(
                move |ui, app: &mut crate::RustGisApp| {
                    if !fonts {
                        crate::theme::install_fonts(ui.ctx(), &[], None);
                        fonts = true;
                    } else if several {
                        super::big_form_menu(ui, app, "settings", "Open", "", super::holds_settings(rows));
                    } else {
                        super::big_form_menu(ui, app, "settings", "Open", "", rows);
                    }
                },
                crate::RustGisApp::with_sample(),
            );
            h.run();
            h.get_by_label("Open").click();
            h.run();
            h.get_by_label("Row").click();
            h.run();
            assert_eq!(h.query_by_label("Row").is_some(), several, "still open, holding several settings: {several}");
        }
    }

    /// The long top-level menus named in #5349 share the same bounded list and retain the close
    /// behavior their callers choose.
    #[test]
    fn a_forty_row_menu_stays_in_a_1280_by_720_window() {
        for close in [egui::PopupCloseBehavior::CloseOnClick, egui::PopupCloseBehavior::CloseOnClickOutside] {
            let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1280.0, 720.0)).build_ui_state(
                move |ui, picked: &mut Option<usize>| {
                    super::menu_button(ui, "Open", close, |ui| {
                        for i in 0..40 {
                            if ui.button(format!("Row {i}")).clicked() {
                                *picked = Some(i);
                            }
                        }
                    });
                },
                None,
            );
            let open = |h: &mut egui_kittest::Harness<'_, Option<usize>>| {
                h.get_by_label("Open").click();
                h.run_steps(4);
                assert!(h.query_by_label("Row 0").is_some(), "the menu opens ({close:?})");
            };

            open(&mut h);
            h.get_by_label("Row 39").scroll_to_me();
            h.run_steps(3);
            let last = h.get_by_label("Row 39").rect();
            let window = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 720.0));
            assert!(window.contains_rect(last), "the last row is reachable within the window ({close:?}): {last:?}");

            let bar = egui::pos2(last.max.x + 7.0, last.center().y);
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
            assert!(h.query_by_label("Row 39").is_some(), "a scroll bar click keeps the menu open ({close:?})");

            let outside = egui::pos2(1275.0, 715.0);
            h.event(egui::Event::PointerMoved(outside));
            h.run();
            for pressed in [true, false] {
                h.event(egui::Event::PointerButton {
                    pos: outside,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                });
                h.run();
            }
            h.run_steps(2);
            assert!(h.query_by_label("Row 39").is_none(), "a click outside closes the menu ({close:?})");

            open(&mut h);
            h.get_by_label("Row 39").scroll_to_me();
            h.run();
            let last = h.get_by_label("Row 39").rect();
            assert!(window.contains_rect(last), "the last row is visible before it is picked ({close:?}): {last:?}");
            h.get_by_label("Row 39").click();
            h.run_steps(2);
            assert_eq!(*h.state(), Some(39), "the last row can be picked ({close:?})");
            assert_eq!(
                h.query_by_label("Row 39").is_some(),
                close == egui::PopupCloseBehavior::CloseOnClickOutside,
                "the caller's close behavior is retained ({close:?})"
            );
        }
    }

    /// A long submenu inside a menu that closes on any click scrolls within the window, a press
    /// on its scroll bar leaves it open, and picking a row closes it (#5182).
    #[test]
    fn a_long_submenu_in_a_click_closing_menu_scrolls_and_keeps_open() {
        for row_kind in [false, true] {
            let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(420.0, 500.0)).build_ui(move |ui| {
                let opener = ui.button("Open");
                super::show_menu(&opener, egui::PopupCloseBehavior::CloseOnClick, |ui| {
                    let rows = |ui: &mut egui::Ui| {
                        for i in 0..40 {
                            if ui.button(format!("Sub row {i}")).clicked() {
                                ui.close();
                            }
                        }
                    };
                    if row_kind {
                        super::submenu_row(ui, "", "Long", rows);
                    } else {
                        super::submenu(ui, "Long", rows);
                    }
                });
            });
            h.run_steps(2);
            h.get_by_label("Open").click();
            h.run_steps(2);
            h.get_by_label("Long").hover();
            h.run_steps(3);
            assert!(h.query_by_label("Sub row 1").is_some(), "the submenu opens (row_kind: {row_kind})");
            let top = h.get_by_label("Sub row 1").rect().min.y;
            h.hover_at(h.get_by_label("Sub row 1").rect().center());
            h.event(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, -80.0),
                modifiers: egui::Modifiers::NONE,
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Wheel,
            });
            h.run_steps(3);
            assert!(h.get_by_label("Sub row 1").rect().min.y < top, "the submenu scrolls within the window (row_kind: {row_kind})");
            let row = h.get_by_label("Sub row 4").rect();
            let bar = egui::pos2(row.max.x + 7.0, row.center().y);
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
            assert!(h.query_by_label("Sub row 4").is_some(), "a press on the submenu bar keeps it open (row_kind: {row_kind})");
            h.input_mut().events.extend([
                egui::Event::PointerButton {
                    pos: bar,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos: bar,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
            h.run_steps(2);
            assert!(h.query_by_label("Sub row 4").is_some(), "a same-frame tap on the submenu bar keeps it open (row_kind: {row_kind})");
            h.get_by_label("Sub row 39").scroll_to_me();
            h.run();
            h.get_by_label("Sub row 39").click();
            h.run_steps(3);
            assert!(h.query_by_label("Long").is_none(), "picking a submenu row closes the menu (row_kind: {row_kind})");
        }
    }

    /// A focused row keeps its id and focus when a submenu body starts scrolling after the
    /// window shrinks past its rows (#5182).
    #[test]
    fn a_focused_submenu_row_keeps_focus_when_the_body_starts_scrolling() {
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(420.0, 800.0)).build_ui(|ui| {
            let opener = ui.button("Open");
            super::show_menu(&opener, egui::PopupCloseBehavior::CloseOnClick, |ui| {
                super::submenu(ui, "Long", |ui| {
                    for i in 0..10 {
                        let _ = ui.button(format!("Sub row {i}"));
                    }
                });
            });
        });
        h.run_steps(2);
        h.get_by_label("Open").click();
        h.run_steps(2);
        h.get_by_label("Long").hover();
        h.run_steps(3);
        h.get_by_label("Sub row 8").focus();
        h.run();
        assert!(h.get_by_label("Sub row 8").is_focused(), "the row takes focus");
        h.set_size(egui::vec2(420.0, 180.0));
        h.run_steps(4);
        assert!(h.get_by_label("Sub row 8").is_focused(), "the focused row keeps its id when the body switches to scrolling");
        let window = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(420.0, 180.0));
        let rect = h.get_by_label("Sub row 8").rect();
        assert!(window.contains_rect(rect), "the focused row scrolls into view when the body starts scrolling: {rect:?}");
        // Wheel input still scrolls after focus is revealed.
        let y_before = rect.min.y;
        h.hover_at(rect.center());
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, 60.0),
            modifiers: egui::Modifiers::NONE,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
        });
        h.run_steps(3);
        assert!(h.get_by_label("Sub row 8").rect().min.y > y_before, "wheel input still scrolls after revealing focus");
    }

    /// The same for a top-level menu body.
    #[test]
    fn a_focused_menu_row_keeps_focus_when_the_menu_starts_scrolling() {
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(420.0, 800.0)).build_ui(|ui| {
            let opener = ui.button("Open");
            super::show_menu(&opener, egui::PopupCloseBehavior::CloseOnClick, |ui| {
                for i in 0..10 {
                    let _ = ui.button(format!("Row {i}"));
                }
            });
        });
        h.run_steps(2);
        h.get_by_label("Open").click();
        h.run_steps(3);
        h.get_by_label("Row 8").focus();
        h.run();
        assert!(h.get_by_label("Row 8").is_focused(), "the row takes focus");
        h.set_size(egui::vec2(420.0, 180.0));
        h.run_steps(4);
        assert!(h.get_by_label("Row 8").is_focused(), "the focused row keeps its id when the menu switches to scrolling");
        let window = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(420.0, 180.0));
        let rect = h.get_by_label("Row 8").rect();
        assert!(window.contains_rect(rect), "the focused row scrolls into view when the menu starts scrolling: {rect:?}");
        // Wheel input still scrolls after focus is revealed.
        let y_before = rect.min.y;
        h.hover_at(rect.center());
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, 60.0),
            modifiers: egui::Modifiers::NONE,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
        });
        h.run_steps(3);
        assert!(h.get_by_label("Row 8").rect().min.y > y_before, "wheel input still scrolls after revealing focus");
    }

    /// A menu too tall for the window is as tall each time it opens: egui measures a popup it opens
    /// again with only its default height (#5943).
    #[test]
    fn a_long_menu_is_as_tall_the_second_time_it_opens() {
        let shown = std::rc::Rc::new(std::cell::Cell::new(0.0_f32));
        let seen = shown.clone();
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(420.0, 800.0)).build_ui(move |ui| {
            let opener = ui.button("Open");
            super::show_menu(&opener, egui::PopupCloseBehavior::CloseOnClick, |ui| {
                for i in 0..60 {
                    let _ = ui.button(format!("Row {i}"));
                }
                // The rows' viewport: the window's room once the menu scrolls.
                seen.set(ui.clip_rect().height());
            });
        });
        h.run_steps(2);
        let open = |h: &mut egui_kittest::Harness<'_>| {
            h.get_by_label("Open").click();
            h.run_steps(5);
            assert!(h.query_by_label("Row 0").is_some(), "the menu is open");
            shown.get()
        };
        let first = open(&mut h);
        h.key_press(egui::Key::Escape);
        h.run_steps(3);
        assert!(h.query_by_label("Row 0").is_none(), "the menu closed");
        let second = open(&mut h);
        assert!(first > 600.0, "it uses the window's room: {first}");
        assert!((first - second).abs() < 1.0, "{first} then {second}");
    }

    /// A long context menu scrolls within the window, a press on its scroll bar leaves it open,
    /// and picking a row closes it (#5182).
    #[test]
    fn a_long_context_menu_scrolls_and_keeps_open() {
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(300.0, 300.0)).build_ui(|ui| {
            let opener = ui.button("Right click");
            super::show_context_menu(&opener, |ui| {
                for i in 0..40 {
                    if ui.button(format!("Ctx row {i}")).clicked() {
                        ui.close();
                    }
                }
            });
        });
        h.run_steps(2);
        let at = h.get_by_label("Right click").rect().center();
        h.event(egui::Event::PointerMoved(at));
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Secondary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
            h.run();
        }
        h.run_steps(3);
        assert!(h.query_by_label("Ctx row 1").is_some(), "the context menu opens");
        let top = h.get_by_label("Ctx row 1").rect().min.y;
        h.hover_at(h.get_by_label("Ctx row 1").rect().center());
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -60.0),
            modifiers: egui::Modifiers::NONE,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
        });
        h.run_steps(3);
        assert!(h.get_by_label("Ctx row 1").rect().min.y < top, "it scrolls within the window");
        let row = h.get_by_label("Ctx row 4").rect();
        let bar = egui::pos2(row.max.x + 7.0, row.center().y);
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
        assert!(h.query_by_label("Ctx row 4").is_some(), "a press on its scroll bar keeps it open");
        h.input_mut().events.extend([
            egui::Event::PointerButton { pos: bar, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE },
            egui::Event::PointerButton { pos: bar, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE },
        ]);
        h.run_steps(2);
        assert!(h.query_by_label("Ctx row 4").is_some(), "a same-frame tap on its scroll bar keeps it open");
        h.get_by_label("Ctx row 39").scroll_to_me();
        h.run();
        h.get_by_label("Ctx row 39").click();
        h.run_steps(3);
        assert!(h.query_by_label("Ctx row 39").is_none(), "picking a row closes the context menu");
    }

    /// The ✕ in a search field clears its text.
    #[test]
    fn search_field_clear_button_clears_the_text() {
        let mut h = egui_kittest::Harness::builder().build_ui_state(
            |ui, text: &mut String| {
                super::search_field(ui, text, "Search");
            },
            "abc".to_string(),
        );
        h.run_steps(2);
        h.get_by_label("Clear").click();
        h.run_steps(2);
        assert_eq!(h.state(), "", "the ✕ clears the text");
    }

    /// A toolbar control reached with Tab past the row's visible part is scrolled into view, so
    /// Enter doesn't press a button out of sight.
    #[test]
    fn a_control_reached_with_tab_scrolls_into_view() {
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(200.0, 60.0)).build_ui(|ui| {
            super::scrolling_row(ui, "test_row", |ui| {
                for label in ["First button", "Second button", "Third button", "Last button"] {
                    let _ = ui.button(label);
                }
            });
        });
        h.run();
        for _ in 0..4 {
            h.key_press(egui::Key::Tab);
            h.run();
        }
        let last = h.get_by_label("Last button");
        assert!(last.is_focused(), "Tab reached the last button");
        let rect = last.rect();
        assert!(rect.max.x <= 200.0 + 0.5 && rect.min.x >= -0.5, "{rect:?} is out of view");
    }

    /// #2958: a long press whose row is gone when the finger lifts arms no later press, even when
    /// the row comes back under a finger already down.
    #[test]
    fn a_long_press_arms_only_its_own_press() {
        use egui::{Event, Modifiers, PointerButton, TouchDeviceId, TouchId, TouchPhase};
        // Whether the row is drawn, and how many drags it started.
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(200.0, 200.0)).build_ui_state(
            |ui, (shown, drags): &mut (bool, usize)| {
                if *shown {
                    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(200.0, 100.0));
                    let resp = ui.interact(rect, egui::Id::unique("row"), super::reorder_sense(ui, true));
                    *drags += usize::from(super::reorder_drag(ui, &resp, true));
                }
            },
            (true, 0),
        );
        let touch = |phase, pos| Event::Touch { device_id: TouchDeviceId(1), id: TouchId(1), phase, pos, force: None };
        let button = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        let at = egui::pos2(50.0, 50.0);
        let press = |h: &mut egui_kittest::Harness<'_, (bool, usize)>| {
            h.event(Event::PointerMoved(at));
            h.event(touch(TouchPhase::Start, at));
            h.event(button(at, true));
            h.step();
        };
        h.step();
        press(&mut h);
        for _ in 0..6 {
            h.step();
        }
        h.state_mut().0 = false;
        h.event(touch(TouchPhase::End, at));
        h.event(button(at, false));
        h.event(Event::PointerGone);
        h.step();
        press(&mut h);
        h.state_mut().0 = true;
        let moved = at + egui::vec2(0.0, 40.0);
        h.event(touch(TouchPhase::Move, moved));
        h.event(Event::PointerMoved(moved));
        h.step();
        assert_eq!(h.state().1, 0);
    }

    /// Opens a colour button's picker and says whether it offers additive blending.
    fn offers_additive(button: fn(&mut egui::Ui, &mut egui::Color32)) -> bool {
        let mut h = egui_kittest::Harness::builder()
            .build_ui_state(|ui, c: &mut egui::Color32| button(ui, c), egui::Color32::from_rgb(224, 105, 59));
        h.get_by_role(egui::accesskit::Role::ColorWell).click();
        h.run();
        h.query_by_label("Additive").is_some()
    }

    #[test]
    fn colour_buttons_offer_no_additive_blending() {
        // egui's own button offers it, so the check can tell; RustGIS's doesn't (#381).
        assert!(offers_additive(|ui, c| {
            ui.color_edit_button_srgba(c);
        }));
        assert!(!offers_additive(|ui, c| {
            super::color_button(ui, c);
        }));
        assert!(!offers_additive(|ui, c| {
            let [r, g, b, a] = c.to_srgba_unmultiplied();
            super::rgba_button(ui, rustgis_engine::map::Rgba([r, g, b, a]));
        }));
    }

    /// Opens a colour button's picker and counts its number fields: red, green and blue, and
    /// opacity when it offers one.
    fn number_fields(button: fn(&mut egui::Ui, &mut egui::Color32)) -> usize {
        let mut h = egui_kittest::Harness::builder()
            .build_ui_state(|ui, c: &mut egui::Color32| button(ui, c), egui::Color32::from_rgb(40, 90, 220));
        h.get_by_role(egui::accesskit::Role::ColorWell).click();
        h.run();
        h.query_all_by_role(egui::accesskit::Role::SpinButton).count()
    }

    /// A light's colour picker offers no opacity, which would turn its colour black at 0.
    #[test]
    fn the_opaque_colour_button_offers_no_opacity() {
        // The ordinary button offers it, so the count can tell.
        assert_eq!(
            number_fields(|ui, c| {
                super::color_button(ui, c);
            }),
            4
        );
        assert_eq!(
            number_fields(|ui, c| {
                super::opaque_color_button(ui, c);
            }),
            3
        );
    }

    /// A field being typed into lets go of its focus on a press on the panel outside it, but keeps
    /// it through a press on a list over it until the release, as the search box's list needs to
    /// take the click (#1194).
    #[test]
    fn a_press_on_a_panel_lets_go_of_a_field_and_one_on_a_list_waits_for_the_release() {
        use egui::accesskit::Role;
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(600.0, 400.0)).build_ui_state(
            |ui, text: &mut String| {
                super::let_go_on_panel_press(ui.ctx());
                let label = ui.label("Name");
                ui.add(egui::TextEdit::singleline(text)).labelled_by(label.id);
                let _ = ui.button("Panel");
                egui::Area::new(egui::Id::unique("list")).order(egui::Order::Foreground).fixed_pos(egui::pos2(300.0, 200.0)).show(
                    ui.ctx(),
                    |ui| {
                        let _ = ui.button("Listed");
                    },
                );
            },
            String::new(),
        );
        h.run();
        let focused = |h: &egui_kittest::Harness<'_, String>| h.query_all_by_role(Role::TextInput).any(|n| n.is_focused());
        for (button, kept) in [("Listed", true), ("Panel", false)] {
            h.get_by_role(Role::TextInput).focus();
            h.run();
            assert!(focused(&h));
            let at = h.get_by_label(button).rect().center();
            h.hover_at(at);
            h.drag_at(at);
            h.step();
            h.step();
            assert_eq!(focused(&h), kept, "{button}: pressed");
            h.drop_at(at);
            h.run();
            assert!(!focused(&h), "{button}: let go");
        }
    }

    /// A number dragged and let go keeps the dragged value (#607), a decimal and a whole one
    /// alike, though its caller lends the saved one each frame and saves only what is settled, as
    /// the panes' callers do (it used to end where it started).
    #[test]
    fn a_dragged_number_is_kept_when_let_go() {
        use egui::accesskit::Role;
        #[derive(Default)]
        struct Saved {
            real: f64,
            whole: u64,
            settled: Vec<&'static str>,
        }
        let mut h = egui_kittest::Harness::builder().build_ui_state(
            |ui, s: &mut Saved| {
                let mut real = s.real;
                let drag = super::Dragged::lend(ui, egui::Id::unique("real"), &mut real);
                let r = ui.add(egui::DragValue::new(&mut real).speed(0.1)).on_hover_text("Real");
                if drag.settled(ui, &r, &mut real) && real != s.real {
                    s.real = real;
                    s.settled.push("real");
                }
                let mut whole = s.whole;
                let drag = super::Dragged::lend(ui, egui::Id::unique("whole"), &mut whole);
                let r = ui.add(egui::DragValue::new(&mut whole).speed(0.1)).on_hover_text("Whole");
                if drag.settled(ui, &r, &mut whole) && whole != s.whole {
                    s.whole = whole;
                    s.settled.push("whole");
                }
            },
            Saved { real: 1.0, whole: 2, ..Saved::default() },
        );
        h.run();
        let spins: Vec<egui::Pos2> = h.query_all_by_role(Role::SpinButton).map(|n| n.rect().center()).collect();
        assert_eq!(spins.len(), 2);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        for at in spins {
            h.event(egui::Event::PointerMoved(at));
            h.step();
            h.event(button(at, true));
            h.step();
            // Dragged right over several frames, then let go without moving.
            for i in 1..=4 {
                h.event(egui::Event::PointerMoved(at + egui::vec2(10.0 * i as f32, 0.0)));
                h.step();
            }
            h.event(button(at + egui::vec2(40.0, 0.0), false));
            h.step();
            h.run();
        }
        let s = h.state();
        assert_eq!(s.settled, ["real", "whole"], "each settled once");
        assert!(s.real > 3.0 && s.whole > 4, "kept: {} and {}", s.real, s.whole);
    }
}

#[cfg(test)]
mod split_tests;

/// The shapes a menu holding `rows` drew over its own frame, in the last frame: not those of what
/// lies under the menu.
#[cfg(test)]
pub(crate) fn menu_shapes(output: &egui::FullOutput, rows: Rect) -> Vec<egui::Shape> {
    fn flatten(shape: &egui::Shape, out: &mut Vec<egui::Shape>) {
        match shape {
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| flatten(s, out)),
            s => out.push(s.clone()),
        }
    }
    let mut shapes = Vec::new();
    output.shapes.iter().for_each(|s| flatten(&s.shape, &mut shapes));
    let frame = shapes.iter().rposition(|s| matches!(s, egui::Shape::Rect(r) if r.fill.a() > 0 && r.rect.contains_rect(rows)));
    shapes.split_off(frame.expect("the menu has a frame") + 1)
}

/// The texts the last frame painted whose centre is in `within`, left to right, each with the
/// colour it is painted in.
#[cfg(test)]
pub(crate) fn text_inks(output: &egui::FullOutput, within: Rect) -> Vec<(String, egui::Color32)> {
    fn walk(shape: &egui::Shape, within: Rect, out: &mut Vec<(f32, String, egui::Color32)>) {
        match shape {
            egui::Shape::Vec(all) => all.iter().for_each(|s| walk(s, within, out)),
            egui::Shape::Text(t) if within.contains(t.visual_bounding_rect().center()) => {
                let Some(section) = t.galley.job.sections.first() else { return };
                let own = t.override_text_color.unwrap_or(section.format.color);
                let ink = if own == egui::Color32::PLACEHOLDER { t.fallback_color } else { own };
                out.push((t.pos.x, t.galley.text().to_string(), ink));
            }
            _ => {}
        }
    }
    let mut found = Vec::new();
    output.shapes.iter().for_each(|s| walk(&s.shape, within, &mut found));
    found.sort_by(|a, b| a.0.total_cmp(&b.0));
    found.into_iter().map(|(_, text, ink)| (text, ink)).collect()
}

/// The centre and radius of each filled circle of `shapes` in `row`.
#[cfg(test)]
pub(crate) fn dots_in(shapes: &[egui::Shape], row: Rect) -> Vec<(egui::Pos2, f32)> {
    let dot = |s: &egui::Shape| match s {
        egui::Shape::Circle(c) if c.fill.a() > 0 && row.contains(c.center) => Some((c.center, c.radius)),
        _ => None,
    };
    shapes.iter().filter_map(dot).collect()
}
