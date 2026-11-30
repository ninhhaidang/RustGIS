//! A table's Format rows and its Columns section.

use super::checklist::{Pick, Row, Spec, checklist};
use super::*;
use crate::RustGisApp;
use crate::widgets::Dragged;
use egui::Ui;
use rustgis_engine::map::layout::{Element, ElementKind, Layout};
use serde_json::{Value, json};
use std::collections::HashSet;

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

/// A table's columns, below the grid: every field of its layer, those it shows ticked and first,
/// in the order drawn (#3409).
pub(super) fn table_columns(app: &mut RustGisApp, ui: &mut Ui, layout: &Layout, e: &Element, update: &dyn Fn(&mut RustGisApp, Value)) {
    let ElementKind::Table { frame, layer, fields, .. } = &e.kind else { return };
    let map = match layout.element(*frame).map(|f| &f.kind) {
        Some(ElementKind::MapFrame { map, .. }) => app.session.project.maps.iter().find(|m| m.name.eq_ignore_ascii_case(map)),
        _ => None,
    };
    let Some(ds) = map.and_then(|m| m.layer_by_name(layer)).map(|l| &l.dataset) else { return };
    let all = || ds.fields.iter().map(|f| f.name.as_str());
    let rows = || {
        let row = |name: &str, ticked: bool| Row {
            name: name.into(),
            key: name.into(),
            text: name.into(),
            also: String::new(),
            ticked,
            movable: ticked,
            mark: None,
        };
        // Without a choice, every field in the layer's order. A chosen one keeps the name the
        // table stores, as it is drawn: one the layer has lost stays listed.
        if fields.is_empty() {
            return all().map(|n| row(n, true)).collect();
        }
        // The names listed, in a set as a layer's fields can be many.
        let mut taken = HashSet::new();
        let mut rows: Vec<Row> = fields.iter().map(String::as_str).filter(|n| taken.insert(*n)).map(|n| row(n, true)).collect();
        rows.extend(all().filter(|n| !taken.contains(n)).map(|n| row(n, false)));
        rows
    };
    let spec = Spec {
        title: tl!("Columns"),
        // By layout too, as element ids repeat.
        id: egui::Id::unique(("table_columns", &layout.name, e.id)),
        open: !fields.is_empty(),
        filter: tl!("Filter fields"),
        no_match: tl!("No fields match your search."),
        tick: tl!("Show this field in the table"),
        select_all: tl!("Show every field listed"),
        select_none: tl!("Leave out every field listed"),
        reset: (!fields.is_empty()).then(|| tl!("Show every field again in the layer's order")),
        // An empty list would show every field.
        keep_one: true,
    };
    let Some((pick, rows)) = checklist(ui, &spec, rows, None) else { return };
    let mut next: Vec<&str> = rows.iter().filter(|r| r.ticked).map(|r| r.name.as_str()).collect();
    // The rows named `these` ticked (added after the others) or unticked.
    let mut tick = |these: &[usize], on: bool| {
        for r in these.iter().filter_map(|&i| rows.get(i)) {
            if !on {
                next.retain(|n| *n != r.name);
            } else if !r.ticked {
                next.push(&r.name);
            }
        }
    };
    match pick {
        Pick::Tick(i, on) => tick(&[i], on),
        Pick::Shown(shown, on) => tick(&shown, on),
        // Ticked rows come first, in their order, so their places are the list's.
        Pick::Swap(a, b) if a < next.len() && b < next.len() => next.swap(a, b),
        Pick::Swap(..) => return,
        Pick::Reset => next.clear(),
        // A table's rows have no second check.
        Pick::Mark(..) => return,
    }
    // Every field in the layer's order is no choice: the table saves none.
    if next.iter().copied().eq(all()) {
        next.clear();
    }
    let change = json!({"fields": next});
    update(app, change);
}
