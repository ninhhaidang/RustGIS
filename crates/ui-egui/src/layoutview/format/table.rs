//! A table's Format rows.

use super::*;
use crate::RustGisApp;
use crate::widgets::Dragged;
use egui::Ui;
use rustgis_engine::map::layout::{Element, ElementKind};
use serde_json::{Value, json};

/// A table's rows, text size and header in the grid.
pub(super) fn table_look(app: &mut RustGisApp, ui: &mut Ui, li: usize, e: &Element, update: &dyn Fn(&mut RustGisApp, Value)) {
    let ElementKind::Table { rows, text_size, header, .. } = &e.kind else { return };
    let id = e.id;
    let drag_key = |field: &str| number_key(li, id, field);
    let input_label = ui.label(tl!("Rows"));
    let mut n = *rows as u64;
    let drag = Dragged::lend(ui, drag_key("rows"), &mut n);
    let r = ui.add(egui::DragValue::new(&mut n).update_while_editing(false).range(1..=500)).labelled_by(input_label.id);
    if drag.settled(ui, &r, &mut n) && n as usize != *rows {
        update(app, json!({"rows": n}));
    }
    ui.end_row();
    // The row height and the columns follow (#3409).
    if let Some(pt) = text_size_row(ui, tl!("Text size"), drag_key("textSize"), *text_size) {
        update(app, json!({"textSize": pt}));
    }
    let input_label = ui.label(tl!("Header"));
    let mut headed = *header;
    if ui.checkbox(&mut headed, "").labelled_by(input_label.id).on_hover_text(tl!("The field names over the rows")).changed() {
        update(app, json!({"header": headed}));
    }
    ui.end_row();
}
