//! A text graphic in the Format pane (#516): the one text selected on the map, edited with the
//! form a layout's text has, each change one `graphics.edit` (one undo step). A text is placed as
//! a layout's is: the Text tool puts one down, selected, and the pane opens on it with the text
//! ready to type over. The pane shows a layout's element instead while a layout is on screen.

use serde_json::json;

use rustgis_engine::map::graphics;

use crate::RustGisApp;
use crate::theme::Tokens;

/// A text graphic, by map (`Map::instance_id`, whatever its place among the project's maps), layer
/// id and row: layer ids and rows are a map's own.
type Key = (u64, u32, usize);

/// A refused edit stays in its box while the same graphic still holds the text it was typed over.
struct RefusedText {
    graphic: Key,
    opened: u64,
    original: String,
    text: String,
}

#[derive(Default)]
pub struct GraphicFormat {
    /// The text the pane last opened for: a new one opens it again, so closing the pane keeps the
    /// selection without the pane coming back by itself.
    formatted: Option<Key>,
    /// Picking a tile layer does not clear a graphic's row selection. When both
    /// exist, remember which was picked last, without changing either selection.
    tile_over_text: bool,
    /// The tile layer picked as last seen (its map and address), to notice one a script picked.
    tile: Option<(u64, String)>,
    /// The text being typed: its graphic, the project it is for (`Session::opened`), and the text.
    draft: Option<(Key, u64, String)>,
    refused: Option<RefusedText>,
    /// The graphic the pane drew the form of this frame: a draft for any other is saved at the
    /// end of the frame (`save_draft`).
    drawn: Option<Key>,
    /// A text just placed: its field is focused and selected whole, so typing replaces it.
    select: Option<Key>,
}

/// The text graphic the Format pane edits: the one selected on the map, when it is the only
/// thing selected there and a text.
pub(crate) fn selected(app: &RustGisApp) -> Option<(u32, usize)> {
    let mut rows = app.session.map().layers.iter().flat_map(|l| l.selection.iter().map(move |r| (l, *r)));
    let (l, row) = rows.next()?;
    if rows.next().is_some() || !l.graphics || graphics::kind(&l.dataset, row) != "text" {
        return None;
    }
    Some((l.id, row))
}

fn key(app: &RustGisApp, (layer, row): (u32, usize)) -> Key {
    (app.session.map().instance_id(), layer, row)
}

pub(crate) fn picked_tile(app: &mut RustGisApp) {
    app.graphic_format.formatted = selected(app).map(|s| key(app, s));
    app.graphic_format.tile_over_text = true;
    note_tile(app);
}

/// Notes the picked tile layer: whether it is another than the last one noted.
fn note_tile(app: &mut RustGisApp) -> bool {
    let map = app.session.map();
    let now = app.session.selected_tile().and_then(|i| map.tiles.get(i)).map(|t| (map.instance_id(), t.url.as_str()));
    if now == app.graphic_format.tile.as_ref().map(|(map, url)| (*map, url.as_str())) {
        return false;
    }
    app.graphic_format.tile = now.map(|(map, url)| (map, url.to_string()));
    app.graphic_format.tile.is_some()
}

pub(crate) fn open_text(app: &mut RustGisApp) {
    app.graphic_format.tile_over_text = false;
    app.ui.open_right(crate::RightPane::Format);
}

/// Opens the Format pane when another text is selected on the map (run each frame the map shows).
pub(crate) fn follow(app: &mut RustGisApp, ctx: &egui::Context) {
    let now = selected(app).map(|s| key(app, s));
    // Picked by a step of a script, which `RustGisApp::run` doesn't see as a pick.
    if note_tile(app) {
        app.graphic_format.tile_over_text = true;
    }
    if now != app.graphic_format.formatted {
        app.graphic_format.formatted = now;
        if now.is_some() {
            open_text(app);
            ctx.request_repaint();
        }
    }
}

/// Places a text at `lon`/`lat` with the Text tool: `text` (a dynamic text picked from the ribbon),
/// else "Text", selected and open in the Format pane to be typed over. The tool goes back to
/// Explore unless Keep Tool is on.
pub(crate) fn place(app: &mut RustGisApp, lon: f64, lat: f64, text: Option<&str>) -> Result<(), String> {
    let text = text.unwrap_or("Text");
    let added = app.run("graphics.add", json!({"shape": "text", "points": [[lon, lat]], "text": text}))?;
    let layer = added["layer"].as_u64().and_then(|v| u32::try_from(v).ok()).ok_or("no layer")?;
    let row = added["row"].as_u64().and_then(|v| usize::try_from(v).ok()).ok_or("no row")?;
    edit(app, layer, row)?;
    app.graphic_format.select = Some(key(app, (layer, row)));
    if !app.session.keep_tool {
        app.session.tool = rustgis_engine::Tool::Explore;
    }
    Ok(())
}

/// Selects a placed text and opens the Format pane on it (a double-click, Edit Text…, or
/// `ui.dialog` for a text by its layer and row), even closed over the same text.
pub(crate) fn edit(app: &mut RustGisApp, layer: u32, row: usize) -> Result<(), String> {
    let found = app.session.map().layer(layer).filter(|l| l.graphics).is_some_and(|l| graphics::kind(&l.dataset, row) == "text");
    if !found {
        return Err(tl!("no text graphic there").to_string());
    }
    app.run("select.rows", json!({"layer": layer, "rows": [row]}))?;
    app.graphic_format.formatted = Some(key(app, (layer, row)));
    open_text(app);
    Ok(())
}

/// The Format pane: a layout's element while a layout is in the view (Model Designer isn't), else
/// a selected vector archive or text on the map. A detached layout has its pane beside its sheet.
pub fn show(app: &mut RustGisApp, ui: &mut egui::Ui, t: &Tokens) {
    if app.session.active_layout.is_some() && !app.mb.shown() && !crate::layoutview::detached(app) {
        crate::layoutview::format(app, ui, t);
        return;
    }
    let text = selected(app);
    if (text.is_none() || app.graphic_format.tile_over_text) && crate::tileformat::show(app, ui) {
        return;
    }
    let Some((layer, row)) = text else {
        let hint = if app.session.active_layout.is_some() && crate::layoutview::detached(app) {
            tl!("Select one text on the map to format it. The layout's elements are formatted in its window.")
        } else {
            tl!("Select one text on the map, or a layout element, to format it.")
        };
        ui.label(egui::RichText::new(hint).color(t.text_dim));
        return;
    };
    let Some(l) = app.session.map().layer(layer) else { return };
    let ds = &l.dataset;
    let current = graphics::label(ds, row).unwrap_or_default().to_string();
    let (mut size, mut color, mut bold) = (f64::from(graphics::font_size(ds, row)), graphics::text_color(ds, row), graphics::bold(ds, row));
    let (mut italic, mut align, mut spacing) =
        (graphics::italic(ds, row), graphics::align(ds, row), f64::from(graphics::letter_spacing(ds, row)));
    let k = key(app, (layer, row));
    let opened = app.session.opened;
    app.graphic_format.drawn = Some(k);
    let refused = match app.graphic_format.refused.take() {
        // Another graphic selected (or another map or project shown): the pane stopped showing
        // the graphic it was typed for, as when it closes (#4569).
        Some(r) if r.graphic != k || r.opened != opened => {
            say_refused_dropped(app);
            None
        }
        // The same graphic's saved text changed elsewhere (Undo, a command): the refused text was
        // typed over text it no longer holds, and the box shows the new text.
        Some(r) if r.original != current => {
            app.session.notify(
                tl!("The refused text for the graphic wasn't kept: the graphic's text changed elsewhere before it was corrected.")
                    .to_string(),
                false,
            );
            None
        }
        r => r,
    };
    // A draft for another text is left for `save_draft`.
    let (mut text, drafted) = match app.graphic_format.draft.take() {
        Some((dk, p, t)) if dk == k && p == opened => (t, true),
        other => {
            app.graphic_format.draft = other;
            (refused.as_ref().map_or(&current, |r| &r.text).clone(), false)
        }
    };
    let heading = crate::i18n::fmt("Map: {kind}", &[("kind", tl_raw!("Text"))]);
    ui.label(egui::RichText::new(heading).font(crate::theme::semibold(14.0)));
    ui.separator();
    let select = app.graphic_format.select.take_if(|s| *s == k).is_some();
    let fields = crate::textform::Fields {
        text: &mut text,
        size: &mut size,
        color: Some(&mut color),
        bold: Some(&mut bold),
        italic: Some(&mut italic),
        align: Some(&mut align),
        polygon: false,
        justify: None,
        wrap: None,
        markup: None,
        literal: None,
        warning: None,
        valign: None,
        line_spacing: None,
        case: None,
        letter_spacing: Some(&mut spacing),
        font: None,
        font_name: None,
        named_fonts: false,
        select,
    };
    // Not changed while another project is read to open: what changed would keep it from landing.
    let frozen = crate::reading_a_project(app);
    let Some(settled) = ui
        .add_enabled_ui(!frozen, |ui| {
            crate::textform::section(ui, "Text", |ui| {
                crate::textform::show(ui, ("graphic_format", k), &[graphics::TOKENS], Vec::new, fields)
            })
        })
        .inner
    else {
        app.graphic_format.refused = refused;
        if drafted {
            app.graphic_format.draft = Some((k, opened, text));
        }
        return;
    };
    // Shown but not changed while a project opens: the text being typed is kept as it was, to be
    // saved as the open lands ([`commit_drafts`]), and nothing is sent.
    if frozen {
        app.graphic_format.refused = refused;
        if drafted {
            app.graphic_format.draft = Some((k, opened, text));
        }
        return;
    }
    let save = |app: &mut RustGisApp, change: serde_json::Value| {
        let mut p = json!({"layer": layer, "row": row});
        if let (Some(p), Some(c)) = (p.as_object_mut(), change.as_object()) {
            p.extend(c.clone());
        }
        let _ = app.run("graphics.edit", p);
    };
    if refused.as_ref().is_some_and(|r| r.text == text) {
        app.graphic_format.refused = refused;
    } else if settled.typing && text != current {
        app.graphic_format.draft = Some((k, opened, text));
    } else if settled.text && text != current && app.run("graphics.edit", json!({"layer": layer, "row": row, "text": text})).is_err() {
        app.graphic_format.refused = Some(RefusedText { graphic: k, opened, original: current, text });
    }
    if settled.size {
        save(app, json!({"fontSize": size}));
    }
    if let Some(resp) = &settled.color {
        crate::widgets::one_step_per_press(app, resp);
        save(app, json!({"fill": color.hex8()}));
    }
    if settled.bold {
        save(app, json!({"bold": bold}));
    }
    if settled.italic {
        save(app, json!({"italic": italic}));
    }
    if settled.align {
        save(app, json!({"align": align.code()}));
    }
    if settled.letter_spacing {
        save(app, json!({"letterSpacing": spacing}));
    }
}

/// Says that a refused text, already reported, was dropped as the pane stopped showing its graphic.
fn say_refused_dropped(app: &mut RustGisApp) {
    app.session.notify(
        tl!("The refused text for the graphic wasn't kept: the Format pane stopped showing it (closed, hidden, or its selection cleared or changed) before it was corrected.")
            .to_string(),
        false,
    );
}

/// Saves the text typed for a graphic the pane didn't draw this frame (the pane was closed or
/// hidden, or the selection changed) before its field could say it lost focus. A draft for
/// another project, or another map than the one shown, is dropped, and so is one whose graphic is
/// gone, and that is said (#2987): the layer ids and rows of another map aren't this one's. Runs once
/// a frame, after the panes and the view.
pub(crate) fn save_draft(app: &mut RustGisApp) {
    let drawn = app.graphic_format.drawn.take();
    if drawn.is_none() {
        // A refused correction is pane-local: closing/hiding drops it without retrying the
        // already-reported failure, and says the refused text is gone. Valid text still being
        // typed follows the save path below.
        if app.graphic_format.refused.take().is_some() {
            say_refused_dropped(app);
        }
    }
    let opened = app.session.opened;
    if app.graphic_format.draft.as_ref().is_some_and(|(k, p, _)| Some(*k) == drawn && *p == opened) {
        return;
    }
    commit_draft(app);
}

/// Saves the text being typed for a map text, the one the pane shows included, as Enter would:
/// a refused text stays in the box the pane shows it in. One for another project or map, or for
/// a graphic that is gone, is dropped, and that is said.
fn commit_draft(app: &mut RustGisApp) {
    // Kept while a project is read to open, as the project can't change meanwhile: saved as the
    // open lands, so the open sees it and is left (or, cancelled, as it ends).
    if crate::reading_a_project(app) {
        return;
    }
    let Some((k, opened, text)) = app.graphic_format.draft.take() else { return };
    let (map, layer, row) = k;
    let here = opened == app.session.opened && map == app.session.map().instance_id();
    // Typing for a map no longer in view can't be saved there: it is dropped, and said.
    if !here {
        app.session.notify(tl!("Text typed for a graphic on another map or project was not saved.").to_string(), false);
        return;
    }
    let Some(current) = app
        .session
        .map()
        .layer(layer)
        .filter(|l| graphics::kind(&l.dataset, row) == "text")
        .map(|l| graphics::label(&l.dataset, row).unwrap_or_default().to_string())
    else {
        // Its layer was removed, or its row is no longer a text (a text whose text is empty still is one).
        app.session.notify(tl!("Text typed for a graphic that is no longer there was not saved.").to_string(), false);
        return;
    };
    // A blank text goes to `graphics.edit` too, which refuses it and says so, as when Enter ends it.
    if current != text && app.run("graphics.edit", json!({"layer": layer, "row": row, "text": text})).is_err() {
        app.graphic_format.refused = Some(RefusedText { graphic: k, opened, original: current, text });
    }
}

/// Saves the text being typed in the Format pane, a map text's and a layout element's, as Enter
/// would (#4062): before a command that saves the project, an item made from it or the layout, so
/// what is saved holds it, and before one that replaces the project where the shell asks first,
/// so it asks about it as about any unsaved change.
pub(crate) fn commit_drafts(app: &mut RustGisApp) {
    commit_draft(app);
    crate::layoutview::commit_drafts(app);
}

/// Each frame, before anything draws: while the main window isn't the one in front (another app
/// or the layout's window was clicked), the text being typed in its Format pane is saved, as Enter
/// would (#4061). Its field no longer has the keys (egui says so while the window is behind), and
/// would drop the text. A layout in its own system window saves its pane's text itself
/// (`layoutview::window`); in the browser that window is inside the page, so the page's does.
pub(crate) fn follow_focus(app: &mut RustGisApp, ctx: &egui::Context) {
    if ctx.input(|i| i.focused) {
        return;
    }
    commit_draft(app);
    if !crate::layoutview::detached(app) || ctx.embed_viewports() {
        crate::layoutview::commit_drafts(app);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RightPane::Format;
    use egui::accesskit::{Action, ActionData, ActionRequest, Role};
    use egui_kittest::kittest::{NodeT, Queryable};
    use rustgis_engine::map::layout::TextAlign;

    fn harness(app: RustGisApp) -> egui_kittest::Harness<'static, RustGisApp> {
        let mut fonts = false;
        egui_kittest::Harness::builder().with_size(egui::vec2(1000.0, 800.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                follow(app, &ui.ctx().clone());
                let t = Tokens::get(ui.ctx());
                if app.ui.right == Some(Format) {
                    show(app, ui, &t);
                }
                save_draft(app);
            },
            app,
        )
    }

    /// Selecting one text on the map opens the Format pane on it; its form saves each change as
    /// one undo step, and text being typed when the pane closes is saved.
    #[test]
    fn a_selected_text_is_formatted_in_the_pane() {
        let mut app = RustGisApp::with_sample();
        let added = app.run("graphics.add", json!({"shape": "text", "points": [[10, 50]], "text": "Old"})).unwrap();
        let (layer, row) = (added["layer"].as_u64().unwrap() as u32, added["row"].as_u64().unwrap() as usize);
        let mut h = harness(app);
        h.run_steps(2);
        assert_eq!(h.state().ui.right, None, "nothing selected, nothing opened");
        h.state_mut().run("select.rows", json!({"layer": layer, "rows": [row]})).unwrap();
        h.run_steps(3);
        assert_eq!(h.state().ui.right, Some(Format));
        let ds = |h: &egui_kittest::Harness<'_, RustGisApp>| h.state().session.map().layer(layer).unwrap().dataset.clone();
        // Bold, at once and undoable.
        h.get_by_role_and_label(Role::CheckBox, "Bold").click();
        h.run_steps(2);
        assert!(graphics::bold(&ds(&h), row));
        assert_eq!(h.state().session.undo_label(), Some("Edit Graphic"));
        // Italic, alignment and letter spacing too, as a layout's text has them (#535), each saved.
        h.get_by_role_and_label(Role::CheckBox, "Italic").click();
        h.run_steps(2);
        assert!(graphics::italic(&ds(&h), row));
        h.get_by_role(Role::ComboBox).click();
        h.run_steps(2);
        h.get_by_role_and_label(Role::Button, "Center").click();
        h.run_steps(2);
        assert_eq!(graphics::align(&ds(&h), row), TextAlign::Center);
        // Set as assistive technology sets a number.
        let (node, tree) = h.get_by_role_and_label(Role::SpinButton, "Letter spacing").accesskit_node().locate();
        h.event(egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::SetValue,
            target_tree: tree,
            target_node: node,
            data: Some(ActionData::NumericValue(3.5)),
        }));
        h.run_steps(3);
        assert_eq!(graphics::letter_spacing(&ds(&h), row), 3.5);
        // Typed, then the pane closed: the text is saved, the text still selected.
        h.query_all_by_role(Role::MultilineTextInput).find(|n| n.value().as_deref() == Some("Old")).unwrap().focus();
        h.run_steps(2);
        h.query_all_by_role(Role::MultilineTextInput).find(|n| n.is_focused()).unwrap().type_text("New");
        h.run_steps(2);
        assert_eq!(graphics::label(&ds(&h), row), Some("Old"), "still being typed");
        h.state_mut().run("ui.pane.format", json!({})).unwrap();
        h.run_steps(2);
        assert!(graphics::label(&ds(&h), row).is_some_and(|t| t.contains("New")), "{:?}", graphics::label(&ds(&h), row));
        assert_eq!(selected(h.state()), Some((layer, row)));
        assert_eq!(h.state().ui.right, None, "closed, it stays closed");
        // Editing it again (a double-click, Edit Text…) brings it back.
        edit(h.state_mut(), layer, row).unwrap();
        assert_eq!(h.state().ui.right, Some(Format));
        assert!(edit(h.state_mut(), layer, row + 99).is_err());
    }

    #[test]
    fn a_refused_graphic_text_stays_in_the_box_until_corrected() {
        let mut app = RustGisApp::with_sample();
        place(&mut app, 10.0, 50.0, Some("Old")).unwrap();
        let (layer, row) = selected(&app).unwrap();
        let mut h = harness(app);
        h.run_steps(3);
        let long = "x".repeat(2001);
        let mark = h.state().session.notice_mark();
        h.get_by_role(Role::MultilineTextInput).type_text(&long);
        h.run_steps(2);
        h.get_by_role_and_label(Role::CheckBox, "Bold").focus();
        h.run_steps(3);
        let saved = |app: &RustGisApp| graphics::label(&app.session.map().layer(layer).unwrap().dataset, row).unwrap().to_owned();
        assert_eq!(saved(h.state()), "Old");
        assert_eq!(h.get_by_role(Role::MultilineTextInput).value().as_deref(), Some(long.as_str()));
        assert_eq!(h.state().session.notices_since(mark).iter().filter(|n| n.error).count(), 1);
        let corrected = h.state().session.notice_mark();
        h.get_by_role(Role::MultilineTextInput).focus();
        h.run_steps(2);
        h.key_press(egui::Key::End);
        h.key_press(egui::Key::Backspace);
        h.run_steps(2);
        h.get_by_role_and_label(Role::CheckBox, "Bold").focus();
        h.run_steps(3);
        assert_eq!(saved(h.state()), "x".repeat(2000));
        assert!(h.state().session.notices_since(corrected).iter().all(|n| !n.error));
    }

    #[test]
    fn folding_text_keeps_a_refused_edit_but_not_one_for_changed_saved_text() {
        for changed in [false, true] {
            let mut app = RustGisApp::with_sample();
            place(&mut app, 10.0, 50.0, Some("Old")).unwrap();
            let (layer, row) = selected(&app).unwrap();
            let mut h = harness(app);
            h.run_steps(3);
            let long = "x".repeat(2001);
            h.get_by_role(Role::MultilineTextInput).type_text(&long);
            h.run_steps(2);
            h.get_by_role_and_label(Role::CheckBox, "Bold").focus();
            h.run_steps(3);
            assert!(h.state().graphic_format.refused.is_some());
            let mark = h.state().session.notice_mark();
            let depth = h.state().session.undo_depth();
            h.get_by_role_and_label(Role::DisclosureTriangle, "Text").click();
            h.run_steps(12);
            assert!(h.query_by_role(Role::MultilineTextInput).is_none());
            assert_eq!(graphics::label(&h.state().session.map().layer(layer).unwrap().dataset, row), Some("Old"));
            assert_eq!(h.state().session.undo_depth(), depth);
            if changed {
                h.state_mut().run("graphics.edit", json!({"layer":layer,"row":row,"text":"Changed elsewhere"})).unwrap();
                h.run_steps(3);
            }
            h.get_by_role_and_label(Role::DisclosureTriangle, "Text").click();
            h.run_steps(3);
            let expected = if changed { "Changed elsewhere" } else { long.as_str() };
            assert_eq!(h.get_by_role(Role::MultilineTextInput).value().as_deref(), Some(expected));
            assert_eq!(h.state().graphic_format.refused.is_some(), !changed);
            let notices = h.state().session.notices_since(mark);
            assert!(notices.iter().all(|n| !n.error));
            let dropped = notices.iter().filter(|n| n.text.contains("refused text for the graphic wasn't kept")).count();
            assert_eq!(dropped, usize::from(changed), "{notices:?}");
        }
    }

    #[test]
    fn closing_the_pane_discards_an_already_refused_edit_without_resaving_or_repeating_the_error() {
        let mut app = RustGisApp::with_sample();
        place(&mut app, 10.0, 50.0, Some("Old")).unwrap();
        let (layer, row) = selected(&app).unwrap();
        let mut h = harness(app);
        h.run_steps(3);
        let mark = h.state().session.notice_mark();
        h.get_by_role(Role::MultilineTextInput).type_text(&"x".repeat(2001));
        h.run_steps(2);
        h.get_by_role_and_label(Role::CheckBox, "Bold").focus();
        h.run_steps(3);
        assert!(h.state().graphic_format.refused.is_some());
        assert_eq!(h.state().session.notices_since(mark).iter().filter(|n| n.error).count(), 1);
        let depth = h.state().session.undo_depth();
        h.state_mut().run("ui.pane.format", json!({})).unwrap();
        h.run_steps(3);
        assert_eq!(h.state().ui.right, None);
        assert!(h.state().graphic_format.refused.is_none());
        let dropped = |h: &egui_kittest::Harness<'_, RustGisApp>| {
            h.state()
                .session
                .notices_since(mark)
                .iter()
                .filter(|n| !n.error && n.text.contains("refused text for the graphic wasn't kept"))
                .count()
        };
        assert_eq!(dropped(&h), 1);
        assert_eq!(h.state().session.undo_depth(), depth);
        h.state_mut().run("ui.pane.format", json!({})).unwrap();
        h.run_steps(3);
        assert_eq!(h.get_by_role(Role::MultilineTextInput).value().as_deref(), Some("Old"));
        assert_eq!(graphics::label(&h.state().session.map().layer(layer).unwrap().dataset, row), Some("Old"));
        assert_eq!(h.state().session.undo_depth(), depth);
        assert_eq!(h.state().session.notices_since(mark).iter().filter(|n| n.error).count(), 1);
        assert_eq!(dropped(&h), 1);
    }

    /// Selecting another text drops a refused edit as closing the pane does, and says so once
    /// (#4569); with nothing refused, moving between texts says nothing.
    #[test]
    fn selecting_another_text_says_the_refused_edit_was_dropped() {
        let mut app = RustGisApp::with_sample();
        place(&mut app, 20.0, 50.0, Some("B")).unwrap();
        let b = selected(&app).unwrap();
        // Placed last, A is selected and its text field focused, to be typed over.
        place(&mut app, 10.0, 50.0, Some("A")).unwrap();
        let a = selected(&app).unwrap();
        let mut h = harness(app);
        h.run_steps(3);
        let pick = |h: &mut egui_kittest::Harness<'_, RustGisApp>, (layer, row): (u32, usize)| {
            h.state_mut().run("select.rows", json!({"layer": layer, "rows": [row]})).unwrap();
            h.run_steps(3);
        };
        let mark = h.state().session.notice_mark();
        let dropped = |h: &egui_kittest::Harness<'_, RustGisApp>| {
            let notices = h.state().session.notices_since(mark);
            notices.iter().filter(|n| !n.error && n.text.contains("refused text for the graphic wasn't kept")).count()
        };
        h.get_by_role(Role::MultilineTextInput).type_text(&"x".repeat(2001));
        h.run_steps(2);
        h.get_by_role_and_label(Role::CheckBox, "Bold").focus();
        h.run_steps(3);
        assert!(h.state().graphic_format.refused.is_some());
        pick(&mut h, b);
        assert_eq!(h.get_by_role(Role::MultilineTextInput).value().as_deref(), Some("B"));
        assert!(h.state().graphic_format.refused.is_none());
        assert_eq!(dropped(&h), 1);
        assert_eq!(h.state().session.notices_since(mark).iter().filter(|n| n.error).count(), 1, "the refusal's own error, not repeated");
        let label = |h: &egui_kittest::Harness<'_, RustGisApp>, (layer, row): (u32, usize)| {
            graphics::label(&h.state().session.map().layer(layer).unwrap().dataset, row).map(str::to_string)
        };
        assert_eq!(label(&h, a).as_deref(), Some("A"));
        // With nothing refused, moving between the texts says nothing more.
        pick(&mut h, a);
        assert_eq!(h.get_by_role(Role::MultilineTextInput).value().as_deref(), Some("A"));
        pick(&mut h, b);
        assert_eq!(h.get_by_role(Role::MultilineTextInput).value().as_deref(), Some("B"));
        assert_eq!(dropped(&h), 1, "said once");
    }

    /// The map with the text being typed moves (its tab, Move Up, `map.move`) and stays in view: the
    /// pane keeps the text and saves it when it ends, instead of dropping it for "another map" (#2959).
    #[test]
    fn moving_the_map_keeps_the_text_being_typed() {
        let mut app = RustGisApp::with_sample();
        let added = app.run("graphics.add", json!({"shape": "text", "points": [[10, 50]], "text": "Old"})).unwrap();
        let (layer, row) = (added["layer"].as_u64().unwrap() as u32, added["row"].as_u64().unwrap() as usize);
        let first = app.session.map().name.clone();
        let mut h = harness(app);
        h.run_steps(2);
        h.state_mut().run("select.rows", json!({"layer": layer, "rows": [row]})).unwrap();
        h.run_steps(3);
        h.query_all_by_role(Role::MultilineTextInput).find(|n| n.value().as_deref() == Some("Old")).unwrap().focus();
        h.run_steps(2);
        h.query_all_by_role(Role::MultilineTextInput).find(|n| n.is_focused()).unwrap().type_text("New");
        h.run_steps(2);
        let mark = h.state().session.notice_mark();
        h.state_mut().run("map.new", json!({"name": "Second"})).unwrap();
        h.state_mut().run("map.activate", json!({"name": first})).unwrap();
        h.state_mut().run("map.move", json!({"name": first, "to": 1})).unwrap();
        assert_eq!(h.state().session.project.active_map, 1, "the map in view moved to the end");
        h.state_mut().run("select.rows", json!({"layer": layer, "rows": [row]})).unwrap();
        h.run_steps(3);
        h.state_mut().run("ui.pane.format", json!({})).unwrap();
        h.run_steps(2);
        let label = h.state().session.map().layer(layer).and_then(|l| graphics::label(&l.dataset, row)).map(str::to_string);
        assert!(label.as_deref().is_some_and(|t| t.contains("New")), "{label:?}");
        assert!(h.state().session.notices_since(mark).iter().all(|n| !n.text.contains("was not saved")), "moved, not dropped");
    }

    /// Text being typed as another project starts opening is saved as it is asked for, after the open
    /// noted the project: the open is then left as it lands, as for any change, and the text stays.
    #[test]
    fn text_typed_as_a_project_opens_is_kept_and_leaves_the_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("other.rgis").display().to_string();
        let mut app = RustGisApp::with_sample();
        app.run("project.saveAs", json!({"path": path})).unwrap();
        let added = app.run("graphics.add", json!({"shape": "text", "points": [[10, 50]], "text": "Old"})).unwrap();
        let (layer, row) = (added["layer"].as_u64().unwrap() as u32, added["row"].as_u64().unwrap() as usize);
        let mut h = harness(app);
        h.run_steps(2);
        h.state_mut().run("select.rows", json!({"layer": layer, "rows": [row]})).unwrap();
        h.run_steps(3);
        h.query_all_by_role(Role::MultilineTextInput).find(|n| n.value().as_deref() == Some("Old")).unwrap().focus();
        h.run_steps(2);
        h.query_all_by_role(Role::MultilineTextInput).find(|n| n.is_focused()).unwrap().type_text("New");
        h.run_steps(2);
        h.state_mut().reads_off_frame = true;
        // Nothing read before it: the open is placed at once, sees the change and is refused.
        let asked = h.state_mut().run("project.open", json!({"path": path}));
        h.run_steps(3);
        assert!(h.state().graphic_format.draft.is_none(), "saved as the open is asked for");
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        // This harness draws the pane alone: the read queue lands as the app's frame would land it.
        while crate::readjob::land(h.state_mut()) {
            assert!(std::time::Instant::now() < end, "the open never landed");
            h.run_steps(1);
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: polling for the open's read to land
        }
        h.run_steps(2);
        let label = h.state().session.map().layer(layer).and_then(|l| graphics::label(&l.dataset, row)).map(str::to_string);
        assert!(label.as_deref().is_some_and(|t| t.contains("New")), "{label:?}");
        let changed = "changed after the open was asked for";
        assert!(
            asked.as_ref().err().is_some_and(|e| e.contains(changed)) || h.state().session.notices.iter().any(|n| n.text.contains(changed)),
            "{asked:?} {:?}",
            h.state().session.notices.iter().map(|n| &n.text).collect::<Vec<_>>()
        );
    }

    /// A text typed for a map that is then replaced in view is not saved, and that is said once (#2987);
    /// one moved with its map is kept without a word (`moving_the_map_keeps_the_text_being_typed`).
    #[test]
    fn a_text_typed_for_a_map_no_longer_in_view_says_it_was_not_saved() {
        let mut app = RustGisApp::with_sample();
        let added = app.run("graphics.add", json!({"shape": "text", "points": [[10, 50]], "text": "Old"})).unwrap();
        let (layer, row) = (added["layer"].as_u64().unwrap() as u32, added["row"].as_u64().unwrap() as usize);
        let mut h = harness(app);
        h.run_steps(2);
        h.state_mut().run("select.rows", json!({"layer": layer, "rows": [row]})).unwrap();
        h.run_steps(3);
        h.query_all_by_role(Role::MultilineTextInput).find(|n| n.value().as_deref() == Some("Old")).unwrap().focus();
        h.run_steps(2);
        h.query_all_by_role(Role::MultilineTextInput).find(|n| n.is_focused()).unwrap().type_text("New");
        h.run_steps(2);
        let mark = h.state().session.notice_mark();
        h.state_mut().run("map.new", json!({"name": "Second"})).unwrap();
        h.run_steps(3);
        let said = |h: &egui_kittest::Harness<'_, RustGisApp>| {
            h.state().session.notices_since(mark).iter().filter(|n| n.text.contains("was not saved")).count()
        };
        assert_eq!(said(&h), 1, "{:?}", h.state().session.notices_since(mark).iter().map(|n| &n.text).collect::<Vec<_>>());
        h.run_steps(3);
        assert_eq!(said(&h), 1, "once, not every frame");
        assert!(h.state().graphic_format.draft.is_none());
    }

    /// A text typed for a graphic that is then gone (its layer removed) is not saved, and that is said once.
    #[test]
    fn a_text_typed_for_a_graphic_that_is_gone_says_it_was_not_saved() {
        let mut app = RustGisApp::with_sample();
        let added = app.run("graphics.add", json!({"shape": "text", "points": [[10, 50]], "text": "Old"})).unwrap();
        let (layer, row) = (added["layer"].as_u64().unwrap() as u32, added["row"].as_u64().unwrap() as usize);
        let mut h = harness(app);
        h.run_steps(2);
        h.state_mut().run("select.rows", json!({"layer": layer, "rows": [row]})).unwrap();
        h.run_steps(3);
        h.query_all_by_role(Role::MultilineTextInput).find(|n| n.value().as_deref() == Some("Old")).unwrap().focus();
        h.run_steps(2);
        h.query_all_by_role(Role::MultilineTextInput).find(|n| n.is_focused()).unwrap().type_text("New");
        h.run_steps(2);
        let mark = h.state().session.notice_mark();
        h.state_mut().run("layer.remove", json!({"layer": layer})).unwrap();
        h.run_steps(3);
        let said = h.state().session.notices_since(mark).iter().filter(|n| n.text.contains("was not saved")).count();
        assert_eq!(said, 1, "{:?}", h.state().session.notices_since(mark).iter().map(|n| &n.text).collect::<Vec<_>>());
        assert!(h.state().graphic_format.draft.is_none());
    }

    /// A text graphic whose text is empty (`graphics.style` accepts one) still exists: what is typed for
    /// it is saved when the pane closes, not reported as gone.
    #[test]
    fn a_text_typed_for_a_graphic_with_empty_text_is_saved_not_reported_gone() {
        let mut app = RustGisApp::with_sample();
        let added = app.run("graphics.add", json!({"shape": "text", "points": [[10, 50]], "text": "Old"})).unwrap();
        let (layer, row) = (added["layer"].as_u64().unwrap() as u32, added["row"].as_u64().unwrap() as usize);
        app.run("select.rows", json!({"layer": layer, "rows": [row]})).unwrap();
        app.run("graphics.style", json!({"text": ""})).unwrap();
        let mut h = harness(app);
        h.run_steps(3);
        h.query_all_by_role(Role::MultilineTextInput).find(|n| n.value().as_deref() == Some("")).unwrap().focus();
        h.run_steps(2);
        h.query_all_by_role(Role::MultilineTextInput).find(|n| n.is_focused()).unwrap().type_text("New");
        h.run_steps(2);
        let mark = h.state().session.notice_mark();
        h.state_mut().run("ui.pane.format", json!({})).unwrap();
        h.run_steps(2);
        let label = h.state().session.map().layer(layer).and_then(|l| graphics::label(&l.dataset, row)).map(str::to_string);
        assert!(label.as_deref().is_some_and(|t| t.contains("New")), "{label:?}");
        assert!(h.state().session.notices_since(mark).iter().all(|n| !n.text.contains("no longer there")));
    }

    /// A text too long for a graphic (`graphics.edit` takes at most 2000 characters) is refused when the
    /// pane closes over it, and that is said, not dropped in silence.
    #[test]
    fn a_text_too_long_to_save_says_why_when_the_pane_closes() {
        let mut app = RustGisApp::with_sample();
        let added = app.run("graphics.add", json!({"shape": "text", "points": [[10, 50]], "text": "Old"})).unwrap();
        let (layer, row) = (added["layer"].as_u64().unwrap() as u32, added["row"].as_u64().unwrap() as usize);
        let mut h = harness(app);
        h.run_steps(2);
        h.state_mut().run("select.rows", json!({"layer": layer, "rows": [row]})).unwrap();
        h.run_steps(3);
        h.query_all_by_role(Role::MultilineTextInput).find(|n| n.value().as_deref() == Some("Old")).unwrap().focus();
        h.run_steps(2);
        h.query_all_by_role(Role::MultilineTextInput).find(|n| n.is_focused()).unwrap().type_text(&"x".repeat(2001));
        h.run_steps(2);
        let mark = h.state().session.notice_mark();
        h.state_mut().run("ui.pane.format", json!({})).unwrap();
        h.run_steps(2);
        let said: Vec<String> = h.state().session.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert!(said.iter().any(|t| t.contains("characters: a graphic's text takes at most 2000")), "{said:?}");
    }

    /// A text field focused but not edited has nothing pending: switching map says nothing of it (#2987).
    #[test]
    fn a_focused_text_nobody_edited_leaves_no_notice_when_the_map_changes() {
        let mut app = RustGisApp::with_sample();
        let added = app.run("graphics.add", json!({"shape": "text", "points": [[10, 50]], "text": "Old"})).unwrap();
        let (layer, row) = (added["layer"].as_u64().unwrap() as u32, added["row"].as_u64().unwrap() as usize);
        let mut h = harness(app);
        h.run_steps(2);
        h.state_mut().run("select.rows", json!({"layer": layer, "rows": [row]})).unwrap();
        h.run_steps(3);
        h.query_all_by_role(Role::MultilineTextInput).find(|n| n.value().as_deref() == Some("Old")).unwrap().focus();
        h.run_steps(2);
        let mark = h.state().session.notice_mark();
        h.state_mut().run("map.new", json!({"name": "Second"})).unwrap();
        h.run_steps(3);
        assert!(h.state().session.notices_since(mark).iter().all(|n| !n.text.contains("was not saved")));
    }

    /// A text cleared in the pane is refused, as `graphics.edit` refuses one: when Enter ends it and
    /// when the pane closes over it alike. The text keeps what it said, and stays on the map.
    #[test]
    fn a_cleared_text_is_refused_however_it_ends() {
        for close in [false, true] {
            let mut app = RustGisApp::with_sample();
            let added = app.run("graphics.add", json!({"shape": "text", "points": [[10, 50]], "text": "Old"})).unwrap();
            let (layer, row) = (added["layer"].as_u64().unwrap() as u32, added["row"].as_u64().unwrap() as usize);
            app.run("select.rows", json!({"layer": layer, "rows": [row]})).unwrap();
            let mut h = harness(app);
            h.run_steps(3);
            h.query_all_by_role(Role::MultilineTextInput).find(|n| n.value().as_deref() == Some("Old")).unwrap().focus();
            h.run_steps(2);
            h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
            h.key_press(egui::Key::Backspace);
            h.run_steps(2);
            if close {
                h.state_mut().run("ui.pane.format", json!({})).unwrap();
            } else {
                h.key_press(egui::Key::Enter);
            }
            h.run_steps(2);
            let ds = &h.state().session.map().layer(layer).unwrap().dataset;
            assert_eq!(graphics::label(ds, row), Some("Old"), "closed: {close}");
            assert!(h.state().session.notices.iter().any(|n| n.error && n.text.contains("text is required")), "closed: {close}");
        }
    }

    type App = egui_kittest::Harness<'static, RustGisApp>;

    /// The text a test types into: a text on the map, or a layout's text element in the view.
    #[derive(Clone, Copy, Debug)]
    enum Typed {
        Map,
        Layout,
    }

    /// The whole app drawing its frames, the sample's map drawn empty (it isn't what is tested
    /// here), with `added` typed after "Title" in the Format pane's field for `typed`, the field
    /// still having the keys and the project otherwise saved. What that text holds now.
    fn typing_after(typed: Typed, added: &str) -> (App, impl Fn(&RustGisApp) -> String) {
        let mut app = RustGisApp::with_sample();
        for layer in &mut app.session.map_mut().layers {
            layer.visible = false;
        }
        app.session.map_mut().basemap = Default::default();
        let (map, layout) = match typed {
            Typed::Map => {
                let placed = app.run("graphics.add", json!({"shape": "text", "points": [[10, 50]], "text": "Title"})).unwrap();
                let (layer, row) = (placed["layer"].as_u64().unwrap() as u32, placed["row"].as_u64().unwrap() as usize);
                app.run("select.rows", json!({"layer": layer, "rows": [row]})).unwrap();
                (Some((layer, row)), None)
            }
            Typed::Layout => {
                app.run("layout.new", json!({"name": "Sheet"})).unwrap();
                let li = app.session.active_layout.unwrap();
                let p = json!({"layout": li, "kind": "text", "text": "Title", "x": 20, "y": 20, "w": 40, "h": 8});
                let id = app.run("layout.addElement", p).unwrap()["element"].as_u64().unwrap() as u32;
                app.layout.selected = Some(id);
                app.ui.open_right(Format);
                (None, Some((li, id)))
            }
        };
        app.session.mark_saved();
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1400.0, 860.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(4);
        h.query_all_by_role(Role::MultilineTextInput).find(|n| n.value().as_deref() == Some("Title")).expect("the text's field").focus();
        h.run_steps(2);
        h.query_all_by_role(Role::MultilineTextInput).find(|n| n.is_focused()).expect("the field has the keys").type_text(added);
        h.run_steps(2);
        let text = move |app: &RustGisApp| match (map, layout) {
            (Some((layer, row)), _) => {
                app.session.map().layer(layer).and_then(|l| graphics::label(&l.dataset, row)).unwrap_or_default().to_string()
            }
            (_, Some((li, id))) => match app.session.project.layouts.get(li).and_then(|l| l.element(id)).map(|e| &e.kind) {
                Some(rustgis_engine::map::layout::ElementKind::Text { text, .. }) => text.clone(),
                other => format!("{other:?}"),
            },
            _ => String::new(),
        };
        assert_eq!(text(h.state()), "Title", "{typed:?}: still being typed");
        assert!(!h.state().session.dirty(), "{typed:?}");
        (h, text)
    }

    /// [`typing_after`] with " page" typed.
    fn typing(typed: Typed) -> (App, impl Fn(&RustGisApp) -> String) {
        typing_after(typed, " page")
    }

    /// What is saved holds the text still being typed in the Format pane (#4062): the project by
    /// Save and Save As (Ctrl+S, Ctrl+Shift+S), which leave it clean; an item made from it (the map
    /// file, a project template); and, for a layout's text, the layout (Save Layout).
    #[test]
    fn saving_saves_the_text_being_typed() {
        for typed in [Typed::Map, Typed::Layout] {
            for route in ["save", "save as", "item", "layout"] {
                if route == "layout" && matches!(typed, Typed::Map) {
                    continue;
                }
                let (mut h, text) = typing(typed);
                // The item: the map file for a map text, a template (which keeps no features) for a
                // layout's.
                let (item, ext) = match (route, typed) {
                    ("item", Typed::Map) => ("map", "rgismap"),
                    ("item", Typed::Layout) => ("template", "rgistemplate"),
                    ("layout", _) => ("", "rgislayout"),
                    _ => ("", "rgis"),
                };
                let file = std::env::temp_dir().join(format!("rustgis-typed-{typed:?}-{route}-{}.{ext}", std::process::id()));
                let _ = std::fs::remove_file(&file);
                if route == "save" {
                    h.state_mut().session.path = Some(file.clone());
                } else {
                    crate::dialogs::PICKED.with(|p| *p.borrow_mut() = Some(file.display().to_string()));
                }
                match route {
                    "save" => h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::S),
                    "save as" => h.key_press_modifiers(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::S),
                    "item" => drop(h.state_mut().run("ui.saveItem", json!({"kind": item})).unwrap()),
                    _ => drop(h.state_mut().run("ui.saveLayout", serde_json::Value::Null).unwrap()),
                }
                h.run_steps(3);
                let saved = std::fs::read_to_string(&file).unwrap_or_default();
                let _ = std::fs::remove_file(&file);
                assert!(saved.contains("Title page"), "{typed:?}, {route}: the file holds the typed text");
                assert_eq!(text(h.state()), "Title page", "{typed:?}, {route}");
                if route.starts_with("save") {
                    assert!(!h.state().session.dirty(), "{typed:?}, {route}: clean after the save");
                }
            }
        }
    }

    /// A map text too long for `graphics.edit`, being typed as Ctrl+S is pressed, is refused and
    /// said once, and stays in its box to be corrected, as when Enter ends it; the project is saved
    /// without it (#4062).
    #[test]
    fn saving_keeps_a_refused_text_in_its_box() {
        let long = "x".repeat(2001);
        let (mut h, text) = typing_after(Typed::Map, &long);
        let file = std::env::temp_dir().join(format!("rustgis-typed-refused-{}.rgis", std::process::id()));
        let _ = std::fs::remove_file(&file);
        h.state_mut().session.path = Some(file.clone());
        let mark = h.state().session.notice_mark();
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::S);
        h.run_steps(3);
        let saved = std::fs::read_to_string(&file).unwrap_or_default();
        let _ = std::fs::remove_file(&file);
        assert!(saved.contains("Title") && !saved.contains("xxxx"), "saved, without the refused text");
        assert!(!h.state().session.dirty());
        assert_eq!(text(h.state()), "Title");
        let errors: Vec<_> = h.state().session.notices_since(mark).iter().filter(|n| n.error).map(|n| n.text.clone()).collect();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors.iter().all(|e| e.contains("a graphic's text takes at most 2000")), "{errors:?}");
        let typed = format!("Title{long}");
        assert!(h.query_all_by_role(Role::MultilineTextInput).any(|n| n.value().as_deref() == Some(typed.as_str())), "kept in the box");
    }

    /// New Project, the World Atlas sample, and closing the window, with only text being typed in
    /// the Format pane ask to save it, as an unsaved change (#4062): the text is the element's, not
    /// dropped.
    #[test]
    fn replacing_or_closing_asks_about_the_text_being_typed() {
        for typed in [Typed::Map, Typed::Layout] {
            for how in ["project.new", "project.sample", "close"] {
                let (mut h, text) = typing(typed);
                if how == "close" {
                    h.input_mut().viewports.entry(egui::ViewportId::ROOT).or_default().events.push(egui::ViewportEvent::Close);
                } else {
                    h.state_mut().run_by_user(how, serde_json::Value::Null).unwrap();
                }
                h.run_steps(3);
                assert!(h.query_by_label_contains("Save changes to").is_some(), "{typed:?}, {how}: asks");
                assert_eq!(text(h.state()), "Title page", "{typed:?}, {how}");
                assert!(h.state().session.dirty(), "{typed:?}, {how}");
            }
        }
    }

    /// A shell that doesn't ask before the project is replaced (the browser) leaves the text being
    /// typed as before: a map text's goes with the project replaced, and that is said, once.
    #[test]
    fn where_nothing_asks_a_replacement_says_the_map_text_was_not_saved() {
        let (mut h, _) = typing(Typed::Map);
        h.state_mut().services.open_async = Some(Box::new(|_| {}));
        let mark = h.state().session.notice_mark();
        h.state_mut().run_by_user("project.new", serde_json::Value::Null).unwrap();
        h.run_steps(3);
        assert!(h.query_by_label_contains("Save changes to").is_none());
        let said: Vec<_> = h.state().session.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert_eq!(said.iter().filter(|t| t.contains("was not saved")).count(), 1, "{said:?}");
    }

    /// The main window behind another (another app, or the layout's window): the text being typed
    /// in its Format pane is saved, once, as one undo step; in front, nothing is sent until the
    /// edit ends (#4061).
    #[test]
    fn text_being_typed_is_saved_as_the_window_goes_behind() {
        for typed in [Typed::Map, Typed::Layout] {
            let (mut h, text) = typing(typed);
            let depth = h.state().session.undo_depth();
            h.run_steps(4);
            assert_eq!(text(h.state()), "Title", "{typed:?}: nothing sent in front");
            assert_eq!(h.state().session.undo_depth(), depth, "{typed:?}");
            h.input_mut().focused = false;
            h.run_steps(4);
            assert_eq!(text(h.state()), "Title page", "{typed:?}");
            assert_eq!(h.state().session.undo_depth(), depth + 1, "{typed:?}: one step, over the frames it stays behind");
            // Back in front, the field goes on with the saved text.
            h.input_mut().focused = true;
            h.run_steps(4);
            assert_eq!(text(h.state()), "Title page", "{typed:?}");
            assert_eq!(h.state().session.undo_depth(), depth + 1, "{typed:?}");
        }
    }

    /// Only one text is formatted: two graphics selected, or one that isn't a text, leave the
    /// pane waiting.
    #[test]
    fn only_one_selected_text_is_formatted() {
        let mut app = RustGisApp::with_sample();
        let a = app.run("graphics.add", json!({"shape": "text", "points": [[10, 50]], "text": "A"})).unwrap();
        let layer = a["layer"].as_u64().unwrap();
        let b = app.run("graphics.add", json!({"shape": "text", "points": [[20, 40]], "text": "B", "layer": layer})).unwrap();
        let point = app.run("graphics.add", json!({"shape": "point", "points": [[30, 30]], "layer": layer})).unwrap();
        app.run("select.rows", json!({"layer": layer, "rows": [a["row"], b["row"]]})).unwrap();
        assert_eq!(selected(&app), None, "two texts");
        app.run("select.rows", json!({"layer": layer, "rows": [point["row"]]})).unwrap();
        assert_eq!(selected(&app), None, "a point");
        app.run("select.rows", json!({"layer": layer, "rows": [b["row"]]})).unwrap();
        assert_eq!(selected(&app), Some((layer as u32, b["row"].as_u64().unwrap() as usize)));
    }
}
