//! One draft for the selected source. Only Apply and Clear change the map.

use super::{Id, Ui, Value, rustgis_tiles};
use rustgis_tiles::style::source_filter::{Condition, OPERATORS};

#[derive(Clone)]
struct Draft {
    source: Id,
    field: String,
    op: &'static str,
    text: String,
}

impl Draft {
    fn new(source: Id, current: Option<&Condition>) -> Self {
        match current {
            Some(c) => Self { source, field: c.field.clone(), op: c.operator, text: c.value.to_string() },
            None => Self { source, field: String::new(), op: "==", text: String::new() },
        }
    }

    fn condition(&self) -> Option<Condition> {
        // An archive's attribute names are matched exactly, outer spaces included.
        let field = self.field.as_str();
        let text = self.text.trim();
        if field.trim().is_empty() || matches!(field, "$id" | "$type") || text.is_empty() {
            return None;
        }
        let value = match serde_json::from_str::<Value>(text) {
            Ok(v @ (Value::Number(_) | Value::String(_))) => v,
            Ok(v @ Value::Bool(_)) if matches!(self.op, "==" | "!=") => v,
            Err(_) if !text.starts_with('"') => Value::String(text.into()),
            _ => return None,
        };
        Some(Condition { field: field.into(), operator: self.op, value })
    }
}

pub(super) enum Edit {
    Apply(Condition),
    Clear,
}

pub(super) fn show(ui: &mut Ui, source: Id, current: Option<&Condition>) -> Option<Edit> {
    let mut edit = None;
    let heading = if current.is_some() { tl!("Attribute filter applied") } else { tl!("Attribute filter") };
    egui::CollapsingHeader::new(heading).id_salt(source).show(ui, |ui| {
        let cache = Id::unique("source_filter_draft");
        let key = source.with(current.map(|c| (&c.field, c.operator, &c.value)));
        let mut d = ui.data(|data| data.get_temp::<Draft>(cache)).filter(|d| d.source == key).unwrap_or_else(|| Draft::new(key, current));
        let field = ui.label(tl!("Attribute name"));
        ui.add(egui::TextEdit::singleline(&mut d.field).id(key.with("field")).char_limit(200).desired_width(ui.available_width()))
            .labelled_by(field.id);
        let value = ui.label(tl!("Compare with"));
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt(key.with("op"))
                .width(54.0)
                .selected_text(d.op)
                .show_ui(ui, |ui| {
                    for op in OPERATORS {
                        ui.selectable_value(&mut d.op, op, op);
                    }
                })
                .response
                .labelled_by(value.id);
            ui.add(egui::TextEdit::singleline(&mut d.text).id(key.with("value")).char_limit(512).desired_width(ui.available_width()))
                .labelled_by(value.id);
        });
        ui.weak(tl!("Use text, a number, true or false. Quote text like \"007\". Missing attributes never match."));
        let condition = d.condition();
        if condition.is_none() && !d.field.is_empty() && !d.text.is_empty() {
            ui.label(tl!("Use a field other than $id or $type and a single value. For true or false use == or !=."));
        }
        if condition.is_some() && d.field.trim() != d.field {
            ui.label(tl!("The attribute name starts or ends with a space, which must match too."));
        }
        ui.horizontal_wrapped(|ui| {
            if ui.add_enabled(condition.is_some() && condition.as_ref() != current, egui::Button::new(tl!("Apply filter"))).clicked() {
                edit = condition.map(Edit::Apply);
            }
            if ui.add_enabled(current.is_some(), egui::Button::new(tl!("Clear filter"))).clicked() {
                edit = Some(Edit::Clear);
            }
        });
        ui.data_mut(|data| data.insert_temp(cache, d));
    });
    edit
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn text_codes_can_be_distinguished_from_numbers_and_booleans() {
        let mut draft = Draft::new(Id::unique("test"), None);
        draft.field = "code".into();
        for (text, value) in
            [("7", json!(7)), ("\"7\"", json!("7")), ("false", json!(false)), ("\"false\"", json!("false")), ("Park", json!("Park"))]
        {
            draft.text = text.into();
            assert_eq!(draft.condition().unwrap().value, value);
        }
        draft.text = "[\"get\",\"other\"]".into();
        assert!(draft.condition().is_none());
    }

    #[test]
    fn attribute_names_are_kept_exactly() {
        let mut draft = Draft::new(Id::unique("test"), None);
        draft.text = "Park".into();
        for name in ["name ", " name", "it's \"odd\" é", "$id "] {
            draft.field = name.into();
            let condition = draft.condition().unwrap();
            assert_eq!(condition.field, name);
            // Opening a saved condition again leaves it as it was.
            assert_eq!(Draft::new(Id::unique("test"), Some(&condition)).condition(), Some(condition));
        }
        for name in ["", "  ", "$id", "$type"] {
            draft.field = name.into();
            assert!(draft.condition().is_none(), "{name:?}");
        }
    }
}
