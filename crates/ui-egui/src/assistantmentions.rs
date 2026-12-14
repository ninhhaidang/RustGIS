//! The layer name picker shared by the desktop and touch composers.

use egui::{Ui, text::CCursorRange};
use rustgis_assistant::mentions;
use rustgis_engine::Session;
use std::collections::HashSet;

/// A row inside the composer, so the choices leave room for the other controls.
/// `cursor` is a byte offset in `text`. The returned cursor position is a character index.
pub fn pick(ui: &mut Ui, session: &Session, text: &mut String, cursor: usize, row_height: f32) -> Option<usize> {
    let (range, prefix) = mentions::at_cursor(text, cursor)?;
    let prefix = prefix.to_lowercase();
    let mut seen = HashSet::new();
    let mut choices = session
        .map()
        .layers
        .iter()
        .filter(|layer| layer.name.to_lowercase().starts_with(&prefix))
        .map(|layer| layer.name.as_str())
        .filter(|name| seen.insert(*name))
        .peekable();
    choices.peek()?;
    let picked = egui::ScrollArea::horizontal()
        .id_salt("layer_mentions")
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let mut picked = None;
                for name in choices {
                    let button = egui::Button::new(crate::i18n::shaped(&name.replace(['\n', '\r'], " ")))
                        .wrap_mode(egui::TextWrapMode::Extend)
                        .min_size(egui::vec2(row_height, row_height));
                    if ui.add(button).clicked() {
                        picked = Some(name);
                    }
                }
                picked
            })
            .inner
        })
        .inner?;
    let mut mention = mentions::format(picked);
    if text.get(range.end..).is_some_and(|tail| tail.is_empty() || tail.chars().next().is_some_and(char::is_alphanumeric)) {
        mention.push(' ');
    }
    let cursor = text.get(..range.start)?.chars().count() + mention.chars().count();
    text.replace_range(range, &mention);
    Some(cursor)
}

/// Uses the text edit's character cursor and puts it back after an inserted mention.
pub fn for_edit(ui: &mut Ui, session: &Session, text: &mut String, edit: &egui::text_edit::TextEditOutput, row_height: f32) {
    let id = edit.response.response.id;
    // A click on a choice can take focus before the edit reports its live cursor.
    let Some(cursor) = edit.state.cursor.char_range().filter(|range| range.is_empty()) else { return };
    let Some(byte) = crate::completion::byte_at(text, cursor.primary.index.0) else { return };
    if let Some(next) = pick(ui, session, text, byte, row_height) {
        crate::widgets::set_cursor_range(ui.ctx(), id, CCursorRange::one(egui::text::CCursor::new(next)));
        ui.memory_mut(|m| m.request_focus(id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;

    #[test]
    fn layer_mentions_can_be_picked_without_covering_send() {
        let mut session = Session::new(rustgis_engine::Project::default());
        session.run("project.sample", &serde_json::Value::Null).unwrap();
        session.map_mut().layers.iter_mut().find(|l| l.name == "Cities").unwrap().name = "Major Cities".into();
        let id = egui::Id::unique("test_message");
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(300.0, 180.0)).build_ui_state(
            |ui, text: &mut String| {
                let was_focused = ui.memory(|m| m.has_focus(id));
                let edit = egui::TextEdit::multiline(text).id(id).hint_text("Message to the Assistant").show(ui);
                if was_focused || edit.response.response.has_focus() {
                    for_edit(ui, &session, text, &edit, 24.0);
                }
                let _ = ui.button("Send");
            },
            String::new(),
        );
        h.run();
        assert!(h.query_by_label("Major Cities").is_none());
        h.get_by_role(Role::MultilineTextInput).click();
        h.run();
        h.event(egui::Event::Text("Show @Ma".into()));
        h.run();
        let choice = h.get_by_label("Major Cities");
        assert!(choice.rect().max.y <= h.get_by_label("Send").rect().min.y);
        choice.click();
        h.run();
        assert_eq!(h.state(), r#"Show @"Major Cities" "#);
        assert!(h.query_by_label("Major Cities").is_none());

        let before = r#"Décris @"Ma"#;
        let suffix = " then label Countries";
        for rest in [suffix.to_string(), format!(r#"jor Cities"{suffix}"#)] {
            *h.state_mut() = format!("{before}{rest}");
            h.run();
            crate::widgets::set_cursor_range(&h.ctx, id, CCursorRange::one(egui::text::CCursor::end_of_str(before)));
            h.run();
            h.get_by_label("Major Cities").click();
            h.run();
            assert_eq!(h.state(), &format!(r#"Décris @"Major Cities"{suffix}"#));
        }
    }
}
