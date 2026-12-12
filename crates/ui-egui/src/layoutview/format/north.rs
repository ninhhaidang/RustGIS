//! A north arrow's Format rows.

use crate::RustGisApp;
use egui::Ui;
use rustgis_engine::map::layout::{ArrowStyle, Element, ElementKind};
use serde_json::{Value, json};

/// A north arrow's rows in the grid.
pub(super) fn north_arrow_rows(app: &mut RustGisApp, ui: &mut Ui, e: &Element, update: &dyn Fn(&mut RustGisApp, Value)) {
    let ElementKind::NorthArrow { style, fill, outline, font, font_name, halo, svg, .. } = &e.kind else { return };
    let id = e.id;
    // Drawn from its SVG (#4308), the arrow uses no Style, Font or halo. One that can't be drawn
    // leaves the built-in arrow, which uses them all.
    let drawn = svg.as_ref().is_some_and(|t| rustgis_engine::render::north_svg(t, *fill, *outline).is_ok());
    let input_label = ui.add_enabled(!drawn, egui::Label::new(tl!("Style")));
    ui.add_enabled_ui(!drawn, |ui| {
        egui::ComboBox::from_id_salt(("arrow_style", id))
            .selected_text(tl!(style.label()))
            .show_ui(ui, |ui| {
                for v in ArrowStyle::ALL {
                    if ui.selectable_label(*style == v, tl!(v.label())).clicked() && *style != v {
                        update(app, json!({"style": v.code()}));
                    }
                }
            })
            .response
            .labelled_by(input_label.id);
    });
    ui.end_row();
    for (label, key, current) in [("Fill", "fill", *fill), ("Outline", "outline", *outline)] {
        ui.label(tl!(label));
        let mut c = crate::theme::c32(current);
        let resp = crate::widgets::color_button(ui, &mut c);
        if resp.changed() {
            crate::widgets::one_step_per_press(app, &resp);
            update(app, json!({key: crate::theme::rgba(c).hex()}));
        }
        ui.end_row();
    }
    ui.label(tl!("SVG"));
    ui.label(if svg.is_some() { tl!("Custom") } else { tl!("None") });
    ui.end_row();
    // The browser has no file paths to read an SVG from: there the row is only for Remove.
    if cfg!(not(target_arch = "wasm32")) || svg.is_some() {
        ui.label("");
        ui.horizontal(|ui| {
            #[cfg(not(target_arch = "wasm32"))]
            if ui.button(tl!("Choose File…")).clicked()
                && let Some(path) = crate::dialogs::pick_open(&["svg"], tl!("SVG"))
            {
                update(app, json!({"path": path}));
            }
            if svg.is_some() && ui.button(tl!("Remove")).clicked() {
                update(app, json!({"svg": null}));
            }
        });
        ui.end_row();
    }
    // Dims what follows, the N's font and halo: the SVG draws the N itself.
    if drawn {
        ui.disable();
    }
    // The N's font, chosen as a text's is.
    let (mut family, mut named) = (*font, font_name.clone());
    if crate::textform::font_rows(ui, egui::Id::unique(("arrow_font", id)), &mut family, &mut named, true) {
        // A named family with its fallback, else the generic one.
        let change = match &named {
            Some(n) => json!({"font": n, "fallback": family.code()}),
            None => json!({"font": family.code()}),
        };
        update(app, change);
    }
    crate::textform::halo_rows(app, ui, egui::Id::unique(("arrow_halo", id)), halo, *outline, update);
}
