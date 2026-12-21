//! The Shadow section of the Format pane (#3458): the soft shadow an element casts on what is
//! under it, for every element that casts one.

use super::number_key;
use crate::RustGisApp;
use crate::widgets::Dragged;
use egui::{Ui, vec2};
use rustgis_engine::map::layout::{Element, ElementKind, SHADOW_BLUR_MM, SHADOW_OFFSET_MM};
use serde_json::{Value, json};

/// The Shadow section of element `e` in layout `li`: a Shadow box (on gives the default shadow,
/// off takes it away) and, while it is on, its offset across and down, its softness, colour and
/// opacity, each sent through `update` with only its own key, a drag or a pick one undo step. A
/// text casts the shadow of its background: without one the box is greyed, saying so. Nothing for
/// an element that casts no shadow.
pub(super) fn shadow_section(app: &mut RustGisApp, ui: &mut Ui, li: usize, e: &Element, update: &dyn Fn(&mut RustGisApp, Value)) {
    let text = matches!(e.kind, ElementKind::Text { .. });
    if !(e.casts_shadow() || text) {
        return;
    }
    crate::textform::section(ui, "Shadow", |ui| {
        let mut on = e.shadow.is_some();
        let casts = e.casts_shadow();
        let hint = if casts {
            tl!("A soft shadow under the element, along its shape, which moves with it.")
        } else {
            tl!("A text casts the shadow of its background: turn its Background on first.")
        };
        let r = ui.add_enabled(casts, egui::Checkbox::new(&mut on, tl!("Shadow")));
        let r = if casts { r.on_hover_text(hint) } else { r.on_disabled_hover_text(hint) };
        if r.changed() {
            // Turned on, it starts with the defaults; the options below change it.
            update(app, json!({"shadow": if on { json!({}) } else { Value::Null }}));
        }
        let Some(s) = e.shadow.filter(|_| casts) else { return };
        egui::Grid::new(("layout_shadow", e.id)).num_columns(2).min_col_width(crate::textform::LABEL_W).spacing(vec2(8.0, 6.0)).show(
            ui,
            |ui| {
                // Opacity is shown as a percentage, and sent as 0 to 1.
                for (label, key, current, range, suffix, scale) in [
                    ("Offset across", "dx", s.dx, -SHADOW_OFFSET_MM..=SHADOW_OFFSET_MM, " mm", 1.0),
                    ("Offset down", "dy", s.dy, -SHADOW_OFFSET_MM..=SHADOW_OFFSET_MM, " mm", 1.0),
                    ("Softness", "blur", s.blur, 0.0..=SHADOW_BLUR_MM, " mm", 1.0),
                    ("Opacity", "opacity", s.opacity, 0.0..=100.0, " %", 100.0),
                ] {
                    let input_label = ui.label(tl!(label));
                    let shown = current * scale;
                    let mut v = shown;
                    let drag = Dragged::lend(ui, number_key(li, e.id, &format!("shadow_{key}")), &mut v);
                    let speed = if scale == 1.0 { 0.1 } else { 1.0 };
                    let r = ui
                        .add(
                            egui::DragValue::new(&mut v)
                                .update_while_editing(false)
                                .range(range)
                                .speed(speed)
                                .max_decimals(1)
                                .suffix(suffix),
                        )
                        .labelled_by(input_label.id);
                    if drag.settled(ui, &r, &mut v) && (v - shown).abs() > 1e-6 {
                        update(app, json!({"shadow": {key: v / scale}}));
                    }
                    ui.end_row();
                }
                // Its colour, independent of its opacity, above: the opaque picker edits the raw RGB
                // so a colour at alpha 0 keeps its hue, and a pick keeps the shadow's stored alpha.
                let input_label = ui.label(tl!("Color"));
                let mut c = egui::Color32::from_rgb(s.color.r(), s.color.g(), s.color.b());
                let resp = crate::widgets::opaque_color_button(ui, &mut c).labelled_by(input_label.id);
                if resp.changed() {
                    crate::widgets::one_step_per_press(app, &resp);
                    let color = rustgis_engine::map::Rgba::new(c.r(), c.g(), c.b(), s.color.a());
                    update(app, json!({"shadow": {"color": color.hex()}}));
                }
                ui.end_row();
            },
        );
    });
}
