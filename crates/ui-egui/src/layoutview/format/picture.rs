//! A picture's Format rows: the file its image was read from, Choose File… to read one, and the
//! shape it is cut to.

use super::number_key;
use crate::RustGisApp;
use crate::widgets::Dragged;
use egui::Ui;
use rustgis_engine::map::layout::{Element, ElementKind, PictureClip, picture_file_name};
use serde_json::{Value, json};

/// A picture's rows in the grid: File, the name of the file it remembers or "No file", its
/// folders never in the label's text, only on hover and as its description for screen readers;
/// and, on the desktop, Choose File…, which reads the file picked into the picture through
/// `update`. Nothing is sent until a file is picked. Then Shape, the shape its image is cut to
/// (#5200), and with a rounded rectangle its Corner radius.
pub(super) fn picture_rows(app: &mut RustGisApp, ui: &mut Ui, li: usize, e: &Element, update: &dyn Fn(&mut RustGisApp, Value)) {
    let ElementKind::Picture { clip, radius, .. } = e.kind else {
        return;
    };
    let source = e.kind.picture_source();
    ui.label(tl!("File"));
    match source.and_then(|s| Some((s, picture_file_name(s)?))) {
        Some((path, name)) => ui.add(egui::Label::new(name).truncate().show_tooltip_when_elided(false)).on_hover_text(path),
        None => ui.label(tl!("No file")),
    };
    ui.end_row();
    #[cfg(not(target_arch = "wasm32"))]
    {
        ui.label("");
        let hint = tl!("Read the picture from a PNG or JPEG file, and remember the file");
        if ui.button(tl!("Choose File…")).on_hover_text(hint).clicked()
            && let Some(path) = crate::dialogs::pick_open(&["png", "jpg", "jpeg"], tl!("Pictures"))
        {
            update(app, json!({"path": path}));
        }
        ui.end_row();
    }
    let input_label = ui.label(tl!("Shape"));
    egui::ComboBox::from_id_salt(("picture_clip", e.id))
        .selected_text(tl!(clip.label()))
        .show_ui(ui, |ui| {
            for c in PictureClip::ALL {
                if ui.selectable_label(c == clip, tl!(c.label())).clicked() && c != clip {
                    update(app, json!({"clip": c.name()}));
                }
            }
        })
        .response
        .labelled_by(input_label.id)
        .on_hover_text(tl!("A shape other than Rectangle is covered by the picture, centred and cut"));
    ui.end_row();
    if clip == PictureClip::Rounded {
        let input_label = ui.label(tl!("Corner radius"));
        let mut v = radius;
        let drag = Dragged::lend(ui, number_key(li, e.id, "picture_radius"), &mut v);
        let r = ui
            .add(egui::DragValue::new(&mut v).update_while_editing(false).range(0.0..=50.0).speed(0.1).max_decimals(1).suffix(" mm"))
            .labelled_by(input_label.id);
        if drag.settled(ui, &r, &mut v) && (v - radius).abs() > 1e-6 {
            update(app, json!({"radius": v}));
        }
        ui.end_row();
    }
}
