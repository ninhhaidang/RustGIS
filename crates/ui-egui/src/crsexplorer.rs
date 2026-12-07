//! The coordinate systems explorer: one window, opened from the globe beside a coordinate system
//! box, to search and filter the systems RustGIS can use and read a system's card. A system taken
//! there goes back to the box that asked, as if it had been typed.
//!
//! The window's state lives in the interface (like the list of a box), not in a command: it holds
//! which box asked, a notion that means nothing without a screen.

use crate::crspicker::{Offer, map_usable};
use crate::theme::Tokens;
use egui::{Id, Ui, vec2};
use rustgis_engine::data::raster::crs_search::{self, Found, Kind};
use std::sync::Arc;

/// What the list was last made for, so it is made again only when that changes.
#[derive(Clone, PartialEq)]
struct Key {
    query: String,
    projected_only: bool,
}

#[derive(Clone, Default)]
struct Explorer {
    open: bool,
    /// The box that asked for a system (its salt) and what it may take.
    target: Option<(String, Offer)>,
    query: String,
    selected: Option<String>,
    /// A system taken for a box: its salt and the code, until the box collects it.
    picked: Option<(String, String)>,
    /// The pass the system was taken in: a box that no longer draws never collects it, so it expires.
    picked_at: u64,
    found: Option<(Key, Arc<Vec<&'static Found>>)>,
    focus_search: bool,
    /// Which opening of a dialog the box belongs to ([`crate::dialogs::Dialogs::opened`]), known
    /// once the window is first drawn; a different one is another dialog.
    dialog: Option<u64>,
}

fn state_id() -> Id {
    Id::unique("crs_explorer_state")
}

fn load(ctx: &egui::Context) -> Explorer {
    ctx.data(|d| d.get_temp::<Explorer>(state_id())).unwrap_or_default()
}

fn store(ctx: &egui::Context, state: Explorer) {
    ctx.data_mut(|d| d.insert_temp(state_id(), state));
}

/// Opens the explorer for the coordinate system box `salt`, which holds `current` and accepts
/// what `offer` says.
pub(crate) fn open_for(ctx: &egui::Context, salt: &str, offer: Offer, current: &str) {
    let mut state = load(ctx);
    state.open = true;
    state.focus_search = true;
    state.target = Some((salt.to_string(), offer));
    state.query.clear();
    state.picked = None;
    state.dialog = None;
    let pass = ctx.cumulative_pass_nr();
    state.picked_at = pass;
    ctx.data_mut(|d| d.insert_temp(seen_id(salt), pass));
    state.selected = crs_search::lookup(current.trim()).map(|f| f.code.clone());
    store(ctx, state);
}

/// Where a box says it is drawn this pass, so the window knows when the box it serves is gone.
fn seen_id(salt: &str) -> Id {
    Id::unique("crs_explorer_seen").with(salt)
}

/// The system the explorer took for box `salt`, once. Called in every pass the box is drawn, which
/// also tells the window the box is still there.
pub(crate) fn take_pick(ctx: &egui::Context, salt: &str) -> Option<String> {
    let pass = ctx.cumulative_pass_nr();
    ctx.data_mut(|d| d.insert_temp(seen_id(salt), pass));
    let mut state = load(ctx);
    let code = match &state.picked {
        Some((to, code)) if to == salt => Some(code.clone()),
        _ => None,
    };
    if code.is_some() {
        state.picked = None;
        store(ctx, state);
    }
    code
}

#[cfg(test)]
pub(crate) fn is_open(ctx: &egui::Context) -> bool {
    load(ctx).open
}

/// How many passes a system taken waits for its box; past them the box is gone (its dialog closed).
const PICK_PASSES: u64 = 3;

fn pick_is_stale(picked_at: u64, pass: u64) -> bool {
    pass > picked_at + PICK_PASSES
}

/// The passes a box may go undrawn before the window serving it closes: the window is drawn ahead of
/// its dialog, so one is how long a closed dialog is still seen.
const SEEN_PASSES: u64 = 1;

/// Whether the box `salt` is drawn in a dialog, so another dialog opening ends its window: the
/// analysis environment's box is in a pane, and the grid's and the start-up system's in menus of
/// the ribbon, which another dialog opening leaves be.
fn box_is_in_a_dialog(salt: &str) -> bool {
    !matches!(salt, "environment" | "graticule" | "startProjection")
}

/// Whether the box the window serves stopped being drawn (its dialog closed or changed): nothing
/// would collect a system taken, so the window closes instead of offering a **Use** that does nothing.
fn target_is_gone(ctx: &egui::Context, target: Option<&(String, Offer)>) -> bool {
    let Some((salt, _)) = target else { return false };
    let seen = ctx.data(|d| d.get_temp::<u64>(seen_id(salt))).unwrap_or(0);
    box_is_gone(seen, ctx.cumulative_pass_nr())
}

/// Whether a box last drawn in pass `seen` is gone by `pass`.
fn box_is_gone(seen: u64, pass: u64) -> bool {
    pass > seen + SEEN_PASSES
}

/// The systems that match `query`, as a box searches them; blank lists every one. `projected_only`:
/// degrees are left out.
fn matching(query: &str, projected_only: bool) -> Vec<&'static Found> {
    let query = query.trim();
    let base: Vec<&'static Found> = if query.is_empty() {
        crs_search::catalog().collect()
    } else {
        crs_search::search(query, false, 20_000).iter().filter_map(|f| crs_search::lookup(&f.code)).collect()
    };
    base.into_iter().filter(|f| !projected_only || f.kind == Kind::Projected).collect()
}

/// Whether a box that offers `offer` takes `found`.
fn can_take(offer: Offer, found: &Found) -> bool {
    let usable = offer != Offer::Map || map_usable(&found.code);
    usable && (offer == Offer::All || found.kind == Kind::Projected)
}

/// Whether only projected systems can be taken: a box that offers projected systems (a measured
/// grid, an analysis's cells) or what a map can be drawn in.
fn projected_only(target: Option<&(String, Offer)>) -> bool {
    matches!(target, Some((_, Offer::Projected | Offer::Map)))
}

/// What the window chooses the system of, for its title: a name that tells the user which setting
/// a pick will change.
fn window_title(target: Option<&(String, Offer)>) -> String {
    let what = match target.map(|(salt, _)| salt.as_str()) {
        Some("addShapefile") => tl_raw!("the Shapefile being added").to_string(),
        Some("defineProjection") => tl_raw!("the layer being defined").to_string(),
        Some("projectProperties") => tl_raw!("the project").to_string(),
        Some("dxf") => tl_raw!("the DXF being imported").to_string(),
        Some("csv") => tl_raw!("the CSV being imported").to_string(),
        Some("environment") => tl_raw!("the geoprocessing environment").to_string(),
        Some("graticule") => tl_raw!("the measured grid").to_string(),
        Some("startProjection") => tl_raw!("the start-up projection").to_string(),
        Some("map") => tl_raw!("the map").to_string(),
        _ => return tl!("Coordinate Systems").to_string(),
    };
    crate::i18n::fmt("Coordinate system of {what}", &[("what", &what)])
}

/// The window: search and the list on the left, the system's card on the right. Draws
/// nothing while closed.
pub(crate) fn show(ctx: &egui::Context, dialogs_opened: u64) {
    let mut st = load(ctx);
    if st.picked.is_some() && pick_is_stale(st.picked_at, ctx.cumulative_pass_nr()) {
        st.picked = None;
    }
    // Another dialog opened since the window did: its box is not the one that asked, though it may
    // share the name and keep drawing without a pass between.
    let in_a_dialog = st.target.as_ref().is_some_and(|(salt, _)| box_is_in_a_dialog(salt));
    if st.open && in_a_dialog && *st.dialog.get_or_insert(dialogs_opened) != dialogs_opened {
        st.open = false;
    }
    if st.open && target_is_gone(ctx, st.target.as_ref()) {
        st.open = false;
    }
    if !st.open {
        store(ctx, st);
        return;
    }
    // Nothing else draws a frame when the dialog behind closes, so look again shortly.
    ctx.request_repaint_after(std::time::Duration::from_millis(200));
    let t = Tokens::get(ctx);
    let only_projected = projected_only(st.target.as_ref());
    let key = Key { query: st.query.clone(), projected_only: only_projected };
    if st.found.as_ref().is_none_or(|(k, _)| *k != key) {
        let rows = matching(&key.query, key.projected_only);
        st.found = Some((key, Arc::new(rows)));
    }
    let list = st.found.as_ref().map(|f| f.1.clone()).unwrap_or_default();
    let mut open = true;
    let mut taken: Option<String> = None;
    let title = window_title(st.target.as_ref());
    // Within the screen, so its buttons are never past the edge of a short one.
    let room = ctx.content_rect().size() - vec2(24.0, 64.0);
    egui::Window::new(title)
        .id(Id::unique("crs_explorer_window"))
        .open(&mut open)
        .default_pos(ctx.content_rect().center() - vec2(470.0, 320.0))
        .default_size([940.0_f32.min(room.x), 600.0_f32.min(room.y)])
        .min_size([760.0_f32.min(room.x), 380.0_f32.min(room.y)])
        .max_size(room)
        .resizable(true)
        .show(ctx, |ui| {
            let height = ui.available_height().max(240.0);
            // Both halves shrink with a narrow screen, so the card and Use are never past its edge.
            let left_width = (ui.available_width() * 0.42).clamp(150.0, 350.0);
            let right_width = (ui.available_width() - left_width - 24.0).max(120.0);
            ui.horizontal_top(|ui| {
                let down = egui::Layout::top_down(egui::Align::Min);
                ui.allocate_ui_with_layout(vec2(left_width, height), down, |ui| {
                    ui.set_width(left_width);
                    left(ui, &mut st, &list, &t);
                });
                ui.separator();
                ui.allocate_ui_with_layout(vec2(right_width, height), down, |ui| {
                    ui.set_width(right_width);
                    // Scrolls when the window is short, so Use stays reachable.
                    egui::ScrollArea::vertical().id_salt("crs_right").auto_shrink([false, false]).show(ui, |ui| {
                        right(ui, &st, &t, &mut taken);
                    });
                });
            });
        });
    if let Some(code) = taken {
        if let Some((salt, _)) = st.target.clone() {
            st.picked = Some((salt, code));
            st.picked_at = ctx.cumulative_pass_nr();
        }
        open = false;
    }
    st.open = open;
    store(ctx, st);
}

/// The longest list drawn whole: past it only the rows in view are, so a long list stays fast.
const WHOLE_LIST: usize = 400;

fn left(ui: &mut Ui, st: &mut Explorer, list: &Arc<Vec<&'static Found>>, t: &Tokens) {
    ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
    let name = ui.label(egui::RichText::new(tl!("Search")).size(11.0).color(t.text_dim));
    let search = ui
        .add(egui::TextEdit::singleline(&mut st.query).hint_text(tl!("Search by name, code, method or place")).desired_width(f32::INFINITY))
        .labelled_by(name.id);
    if std::mem::take(&mut st.focus_search) {
        search.request_focus();
    }
    // The list was made before this edit: draw again at once so it follows the text.
    if search.changed() {
        ui.ctx().request_repaint();
    }
    let count = list.len().to_string();
    let counted = if list.len() == 1 { tl!("1 system").to_string() } else { crate::i18n::fmt("{count} systems", &[("count", &count)]) };
    ui.label(egui::RichText::new(counted).size(11.0).color(t.text_dim));
    // A short list is drawn whole, so every row is a control that stays; a long one only the rows in view.
    if list.len() <= WHOLE_LIST {
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            for found in list.iter() {
                draw_row(ui, st, t, found);
            }
        });
    } else {
        egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, 24.0, list.len(), |ui, range| {
            for found in &list[range] {
                draw_row(ui, st, t, found);
            }
        });
    }
}

/// One system of the list: its code and its name.
fn draw_row(ui: &mut Ui, st: &mut Explorer, t: &Tokens, found: &'static Found) {
    // Named by what the row is, so it is the same control wherever the list is scrolled.
    ui.push_id(&found.code, |ui| {
        let mut job = egui::text::LayoutJob::default();
        job.append(&found.code, 0.0, egui::TextFormat { font_id: egui::FontId::monospace(11.5), color: t.text_dim, ..Default::default() });
        job.append(
            &found.name,
            8.0,
            egui::TextFormat { font_id: egui::FontId::proportional(13.0), color: ui.visuals().text_color(), ..Default::default() },
        );
        let chosen = st.selected.as_deref() == Some(found.code.as_str());
        if ui.add(egui::Button::selectable(chosen, job).truncate()).clicked() {
            st.selected = Some(found.code.clone());
        }
    });
}

fn right(ui: &mut Ui, st: &Explorer, t: &Tokens, taken: &mut Option<String>) {
    ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
    let Some(found) = st.selected.as_deref().and_then(crs_search::lookup) else {
        ui.add_space(40.0);
        ui.label(egui::RichText::new(tl!("Pick a system to see its card.")).color(t.text_dim));
        return;
    };
    card(ui, found, t);
    if let Some((_, offer)) = &st.target {
        let allowed = can_take(*offer, found);
        let button = ui.add_enabled(allowed, egui::Button::new(crate::i18n::fmt("Use {code}", &[("code", &found.code)])));
        if !allowed {
            button.on_disabled_hover_text(tl!("This box can't take this system."));
        } else if button.clicked() {
            *taken = Some(found.code.clone());
        }
    }
}

fn card(ui: &mut Ui, found: &'static Found, t: &Tokens) {
    ui.label(egui::RichText::new(&found.name).strong().size(16.0));
    ui.label(egui::RichText::new(&found.code).monospace().color(t.text_dim));
    egui::Grid::new("crs_card").num_columns(2).spacing(vec2(12.0, 4.0)).show(ui, |ui| {
        let kind = match found.kind {
            Kind::Geographic => tl!("Geographic, in degrees"),
            Kind::Projected => tl!("Projected, on a map projection"),
        };
        ui.label(egui::RichText::new(tl!("Type")).color(t.text_dim));
        ui.label(kind);
        ui.end_row();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_searches_as_a_box_does_and_blank_lists_the_whole_catalog() {
        let blank = matching("", false);
        assert_eq!(blank.len(), crs_search::catalog().count());
        let lv95 = matching("lv95", false);
        let boxes: Vec<String> = crs_search::search("lv95", false, 20_000).into_iter().map(|f| f.code).collect();
        assert_eq!(lv95.iter().map(|f| f.code.clone()).collect::<Vec<_>>(), boxes, "the box's results, in its order");
        assert_eq!(lv95[0].code, "EPSG:2056");
    }

    #[test]
    fn degrees_are_left_out_where_only_projected_systems_fit() {
        assert!(matching("", true).iter().all(|f| f.kind == Kind::Projected));
        assert!(matching("", false).iter().any(|f| f.kind == Kind::Geographic));
        assert!(matching("wgs 84", true).iter().all(|f| f.code != "EPSG:4326"));
    }

    #[test]
    fn a_box_takes_what_it_offers() {
        let lv95 = crs_search::lookup("EPSG:2056").unwrap();
        let wgs84 = crs_search::lookup("EPSG:4326").unwrap();
        assert!(can_take(Offer::All, lv95) && can_take(Offer::All, wgs84));
        assert!(can_take(Offer::Projected, lv95) && !can_take(Offer::Projected, wgs84));
        assert!(!can_take(Offer::Map, wgs84), "a map can't be drawn in degrees");
        assert!(can_take(Offer::Map, lv95));
    }

    #[test]
    fn use_is_shown_off_for_a_system_a_map_cannot_be_drawn_in() {
        use egui_kittest::kittest::{NodeT, Queryable};
        let mut h = window_on("map", Offer::Map, "EPSG:4326", vec2(1400.0, 900.0));
        h.run_steps(4);
        assert!(h.get_by_label("Use EPSG:4326").accesskit_node().is_disabled(), "degrees can't be taken by the map");
    }

    #[test]
    fn the_window_closes_when_the_box_it_serves_is_no_longer_drawn() {
        use egui_kittest::kittest::Queryable;
        let mut h = window("environment", Offer::Projected, vec2(1400.0, 900.0));
        h.run_steps(4);
        assert!(is_open(&h.ctx), "open while its box is drawn");
        // The box's dialog closes: nobody draws it, so nothing would collect a pick.
        let mut opened = false;
        let mut gone = egui_kittest::Harness::builder().with_size(vec2(1400.0, 900.0)).build_ui_state(
            move |ui, _app: &mut crate::RustGisApp| {
                let ctx = ui.ctx().clone();
                if !opened {
                    opened = true;
                    open_for(&ctx, "environment", Offer::Projected, "");
                    return;
                }
                show(&ctx, 0);
            },
            crate::RustGisApp::with_sample(),
        );
        gone.run_steps(12);
        assert!(!is_open(&gone.ctx), "closed once its box stopped being drawn");
        assert!(gone.query_by_label("Coordinate system of the geoprocessing environment").is_none());
    }

    #[test]
    fn the_window_closes_when_another_dialog_opens_under_the_same_name() {
        // The drawings of a drop, one after the other: the next dialog opens as one closes, its box
        // drawn without a pass between, so the box never looks gone.
        let mut h = window("dxf", Offer::All, vec2(1400.0, 900.0));
        h.run_steps(4);
        assert!(is_open(&h.ctx), "open for the first dialog");
        h.state_mut().dialogs.opened += 1;
        h.run_steps(2);
        assert!(!is_open(&h.ctx), "the next dialog's Use is not for the one that asked");
    }

    #[test]
    fn a_pane_boxs_window_stays_when_a_dialog_opens() {
        let mut h = window("environment", Offer::Projected, vec2(1400.0, 900.0));
        h.run_steps(4);
        h.state_mut().dialogs.opened += 1;
        h.run_steps(3);
        assert!(is_open(&h.ctx), "the box is still drawn: its search and choice are kept");
        assert!(box_is_in_a_dialog("dxf") && box_is_in_a_dialog("projectProperties") && !box_is_in_a_dialog("environment"));
    }

    #[test]
    fn the_window_closes_within_a_pass_or_two_of_its_dialog_closing() {
        // The window is drawn ahead of its dialog: the pass after the last draw is still the dialog's.
        assert!(!box_is_gone(10, 10) && !box_is_gone(10, 11), "drawn this pass or the one before");
        assert!(box_is_gone(10, 12), "a pass with no draw in between: gone");
    }

    #[test]
    fn the_card_and_use_fit_a_narrow_screen() {
        use egui_kittest::kittest::Queryable;
        let mut h = window_on("projectProperties", Offer::All, "EPSG:2056", vec2(400.0, 700.0));
        h.run_steps(4);
        let use_button = h.get_by_label("Use EPSG:2056");
        assert!(h.ctx.content_rect().contains_rect(use_button.rect()), "Use is past the screen's edge");
    }

    /// A harness that draws only the window, opened for the box `salt` as `offer` says.
    fn window(salt: &'static str, offer: Offer, size: egui::Vec2) -> egui_kittest::Harness<'static, crate::RustGisApp> {
        window_on(salt, offer, "", size)
    }

    /// Like [`window`], the box holding `current`; the box is drawn each pass, as its dialog does.
    fn window_on(
        salt: &'static str,
        offer: Offer,
        current: &'static str,
        size: egui::Vec2,
    ) -> egui_kittest::Harness<'static, crate::RustGisApp> {
        let mut opened = false;
        egui_kittest::Harness::builder().with_size(size).with_max_steps(64).build_ui_state(
            move |ui, app: &mut crate::RustGisApp| {
                let ctx = ui.ctx().clone();
                if !opened {
                    crate::theme::install_fonts(&ctx, &[], None);
                    open_for(&ctx, salt, offer, current);
                    opened = true;
                    return;
                }
                let pass = ctx.cumulative_pass_nr();
                ctx.data_mut(|d| d.insert_temp(seen_id(salt), pass));
                show(&ctx, app.dialogs.opened);
            },
            crate::RustGisApp::with_sample(),
        )
    }

    #[test]
    fn a_box_that_takes_only_projected_systems_lists_no_degrees() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        for (salt, offer, listed) in [("environment", Offer::Projected, false), ("projectProperties", Offer::All, true)] {
            let mut h = window(salt, offer, vec2(1400.0, 900.0));
            h.run_steps(4);
            h.get_by_role_and_label(Role::TextInput, "Search").click();
            h.run_steps(2);
            h.get_by_role_and_label(Role::TextInput, "Search").type_text("wgs 84");
            h.run_steps(3);
            assert_eq!(h.query_by_label_contains("EPSG:4326").is_some(), listed, "{salt}");
        }
    }

    #[test]
    fn use_is_off_for_a_system_the_box_cannot_take_and_reachable_in_a_short_window() {
        use egui::accesskit::{Action, ActionRequest, Role};
        use egui_kittest::kittest::{NodeT, Queryable};
        let mut h = window("environment", Offer::Projected, vec2(1000.0, 360.0));
        h.run_steps(4);
        h.get_by_role_and_label(Role::TextInput, "Search").click();
        h.run_steps(2);
        h.get_by_role_and_label(Role::TextInput, "Search").type_text("lv95");
        h.run_steps(3);
        h.get_by_label_contains("CH1903+ / LV95").click();
        h.run_steps(3);
        // Use sits below the card: scrolling brings it into view, whatever the window's height.
        let (node, tree) = h.get_by_label("Use EPSG:2056").accesskit_node().locate();
        h.event(egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::ScrollIntoView,
            target_tree: tree,
            target_node: node,
            data: None,
        }));
        h.run_steps(3);
        let use_button = h.get_by_label("Use EPSG:2056");
        assert!(h.ctx.content_rect().contains_rect(use_button.rect()), "Use is outside the viewport");
        use_button.click();
        h.run_steps(3);
        assert!(!is_open(&h.ctx), "taken and closed");
        assert_eq!(take_pick(&h.ctx, "environment").as_deref(), Some("EPSG:2056"));
        assert_eq!(take_pick(&h.ctx, "environment"), None, "once");
    }

    #[test]
    fn a_system_nobody_collects_expires_and_a_new_window_starts_clean() {
        assert!(!pick_is_stale(10, 10) && !pick_is_stale(10, 13));
        assert!(pick_is_stale(10, 14), "the box's dialog closed: it never collects");
        let ctx = egui::Context::default();
        let mut state = load(&ctx);
        state.picked = Some(("dxf".into(), "EPSG:2056".into()));
        store(&ctx, state);
        open_for(&ctx, "csv", Offer::All, "EPSG:4326");
        assert_eq!(take_pick(&ctx, "dxf"), None, "an earlier pick doesn't reach a later window");
        let state = load(&ctx);
        assert_eq!(state.selected.as_deref(), Some("EPSG:4326"), "it opens on what the box holds");
        assert_eq!(state.target.as_ref().map(|t| t.0.as_str()), Some("csv"));
    }

    #[test]
    fn the_title_says_what_the_window_sets_and_degrees_are_not_offered_where_they_cannot_fit() {
        let projected = Some(("environment".to_string(), Offer::Projected));
        let any = Some(("projectProperties".to_string(), Offer::All));
        assert!(projected_only(projected.as_ref()) && !projected_only(any.as_ref()));
        assert!(!projected_only(None));
        assert_eq!(window_title(any.as_ref()), "Coordinate system of the project");
        assert_eq!(window_title(projected.as_ref()), "Coordinate system of the geoprocessing environment");
        assert_eq!(window_title(None), "Coordinate Systems");
    }
}
