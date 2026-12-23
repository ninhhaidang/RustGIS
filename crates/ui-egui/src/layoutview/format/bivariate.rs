//! A bivariate key's Format rows (#5197).

use super::*;
use crate::RustGisApp;
use egui::Ui;
use rustgis_engine::map::Map;
use rustgis_engine::map::layout::{BivariateKey, Element, ElementKind, Layout, bivariate_grid};
use serde_json::{Value, json};

/// The map a layout's frame `frame` shows.
fn frame_map<'a>(maps: &'a [Map], layout: &Layout, frame: u32) -> Option<&'a Map> {
    let ElementKind::MapFrame { map, .. } = &layout.element(frame)?.kind else { return None };
    maps.iter().find(|m| m.name.eq_ignore_ascii_case(map))
}

/// The classes along a key's x and y axes, low to high, as its order boxes show them: those it
/// draws, or the ones it was given while its layer can't be shown.
pub(in crate::layoutview) fn class_orders(maps: &[Map], layout: &Layout, key: &BivariateKey) -> [String; 2] {
    let layer = frame_map(maps, layout, key.frame).and_then(|m| m.layer_by_name(&key.layer));
    match layer.and_then(|l| bivariate_grid(l, &key.x_classes, &key.y_classes).ok()) {
        Some(grid) => [grid.x.join(", "), grid.y.join(", ")],
        None => [key.x_classes.join(", "), key.y_classes.join(", ")],
    }
}

/// The classes named in an order box; none, the order they are found in.
pub(super) fn order_named(text: &str) -> Value {
    json!(text.split(',').map(str::trim).filter(|part| !part.is_empty()).collect::<Vec<_>>())
}

/// Whether `text`, typed in the order box `field` of a key whose axis is drawn in the order `drawn`,
/// asks for the usual order or the one drawn already: once it is sent, the box goes back to the
/// order drawn, where a text its command refused stays.
pub(in crate::layoutview) fn order_settles(field: &Field, drawn: &str, text: &str) -> bool {
    let named = order_named(text);
    matches!(field, Field::Own("xClasses" | "yClasses")) && (named == json!([]) || named == order_named(drawn))
}

/// A bivariate key's rows in the grid.
pub(super) fn bivariate_rows(
    app: &mut RustGisApp,
    ui: &mut Ui,
    layout: &Layout,
    li: usize,
    e: &Element,
    update: &dyn Fn(&mut RustGisApp, Value),
) {
    let ElementKind::Bivariate(key) = &e.kind else { return };
    let id = e.id;
    // The layers of the frame's map a key can show.
    let input_label = ui.label(tl!("Layer"));
    let layers: Vec<String> = frame_map(&app.session.project.maps, layout, key.frame)
        .map(|m| m.layers.iter().filter(|l| bivariate_grid(l, &[], &[]).is_ok()).map(|l| l.name.clone()).collect())
        .unwrap_or_default();
    egui::ComboBox::from_id_salt(("bivariate_layer", id))
        .selected_text(crate::i18n::shaped(&key.layer))
        .show_ui(ui, |ui| {
            for n in layers {
                if ui.selectable_label(key.layer == n, crate::i18n::shaped(&n)).clicked() {
                    update(app, json!({"layer": n}));
                }
            }
        })
        .response
        .labelled_by(input_label.id);
    ui.end_row();
    for (label, field, title) in [(tl!("X title"), "xTitle", &key.x_title), (tl!("Y title"), "yTitle", &key.y_title)] {
        let input_label = ui.label(label);
        if let Some(text) = text_field(app, ui, (li, id, field), title, false, input_label.id) {
            update(app, json!({field: text}));
        }
        ui.end_row();
    }
    let [x, y] = class_orders(&app.session.project.maps, layout, key);
    for (label, field, order) in [(tl!("X classes"), "xClasses", x), (tl!("Y classes"), "yClasses", y)] {
        let input_label =
            ui.label(label).on_hover_text(tl!("The axis' classes, low to high, separated by commas; empty for the usual order"));
        if let Some(text) = text_field(app, ui, (li, id, field), &order, false, input_label.id) {
            update(app, json!({field: order_named(&text)}));
            if order_settles(&Field::Own(field), &order, &text) {
                app.layout.sent.remove(&(li, id, Field::Own(field)));
            }
        }
        ui.end_row();
    }
    let input_label = ui.label(tl!("Shares"));
    let mut shares = key.shares;
    let hint = tl!("Write each cell's share of the layer's features, wherever the frame looks");
    if ui.checkbox(&mut shares, "").labelled_by(input_label.id).on_hover_text(hint).changed() {
        update(app, json!({"shares": shares}));
    }
    ui.end_row();
    if let Some(pt) = text_size_row(ui, tl!("Text size"), number_key(li, id, "textSize"), key.text_size) {
        update(app, json!({"textSize": pt}));
    }
}
