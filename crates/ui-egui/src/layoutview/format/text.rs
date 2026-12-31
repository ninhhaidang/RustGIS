//! A layout text's Format rows.

use super::*;
use crate::RustGisApp;
use crate::points::Unit;
use egui::Ui;
use rustgis_engine::map::layout::{
    Element, ElementKind, Layout, TEXT_HATCH_SPACING, TEXT_HATCH_WIDTH, TEXT_OUTLINE_WIDTH, TextFill, TextOutline,
};
use serde_json::{Value, json};

/// A text's own rows in the grid: its halo, its outline and its fill.
pub(super) fn text_rows(app: &mut RustGisApp, ui: &mut Ui, e: &Element, update: &dyn Fn(&mut RustGisApp, Value)) {
    let ElementKind::Text { halo, color, outline, fill, size, .. } = &e.kind else { return };
    // Its text, size, colour and boldness are the shared form, below the grid.
    crate::textform::halo_rows(app, ui, egui::Id::unique(("text_halo", e.id)), halo, *color, update);
    let id = egui::Id::unique(("text_outline", e.id));
    outline_rows(app, ui, id, *outline, *fill, update);
    fill_rows(app, ui, id, (outline.is_some(), *fill, *size), update);
}

/// A text's Outline row (#3459), and once it has one, its colour and its width.
fn outline_rows(
    app: &mut RustGisApp,
    ui: &mut Ui,
    id: egui::Id,
    outline: Option<TextOutline>,
    fill: TextFill,
    update: &dyn Fn(&mut RustGisApp, Value),
) {
    let input_label = ui.label(tl!("Outline"));
    let mut on = outline.is_some();
    if ui.checkbox(&mut on, "").labelled_by(input_label.id).on_hover_text(tl!("A line along the edge of each letter")).changed() {
        // Taken away, letters without a fill are filled again.
        let off = if fill.kept() == TextFill::None { json!({"outline": null, "fill": null}) } else { json!({"outline": null}) };
        update(app, if on { json!({"outline": {}}) } else { off });
    }
    ui.end_row();
    let Some(o) = outline else { return };
    ui.label(tl!("Outline color"));
    let (r, picked) = crate::widgets::rgba_button(ui, o.color);
    if let Some(c) = picked {
        crate::widgets::one_step_per_press(app, &r);
        update(app, json!({"outline": {"color": c.hex()}}));
    }
    ui.end_row();
    let input_label = ui.label(tl!("Outline width"));
    let mut width = o.width;
    let drag = crate::widgets::Dragged::lend(ui, id.with("width"), &mut width);
    let r = ui
        .add(
            egui::DragValue::new(&mut width)
                .update_while_editing(false)
                .range(TEXT_OUTLINE_WIDTH)
                .speed(0.05)
                .suffix(Unit::TextPt.suffix()),
        )
        .labelled_by(input_label.id);
    if drag.settled(ui, &r, &mut width) && (width - o.width).abs() > 1e-6 {
        update(app, json!({"outline": {"width": width}}));
    }
    ui.end_row();
}

/// A text's Fill row (#3459): its letters filled in its colour, hatched with lines in it, or,
/// with an outline, left empty (letters with neither wouldn't show); hatched, the lines' angle,
/// spacing and width, as drawn at the text's `size`.
fn fill_rows(
    app: &mut RustGisApp,
    ui: &mut Ui,
    id: egui::Id,
    (outlined, fill, size): (bool, TextFill, f64),
    update: &dyn Fn(&mut RustGisApp, Value),
) {
    let input_label = ui.label(tl!("Fill"));
    let now = fill.kept();
    let mut chosen = None;
    egui::ComboBox::from_id_salt(id.with("fill"))
        .selected_text(tl!(now.label()))
        .show_ui(ui, |ui| {
            for v in TextFill::ALL.into_iter().filter(|v| outlined || *v != TextFill::None) {
                if ui.selectable_label(now.code() == v.code(), tl!(v.label())).clicked() && now.code() != v.code() {
                    chosen = Some(v);
                }
            }
        })
        .response
        .labelled_by(input_label.id)
        .on_hover_text(tl!(
            "Solid fills the letters in the text's color; Hatch fills them with lines in it; None, with an outline, leaves only the outline"
        ));
    if let Some(v) = chosen {
        update(app, json!({"fill": v.code()}));
    }
    ui.end_row();
    let TextFill::Hatch(h) = now else { return };
    let (spacing, width) = h.drawn(size);
    hatch_row(app, ui, (id.with("hatch angle"), tl!("Hatch angle")), (h.angle, 0.0..=179.9, 1.0, "°"), "angle", update);
    let spacings = spacing_floor(width)..=*TEXT_HATCH_SPACING.end();
    hatch_row(
        app,
        ui,
        (id.with("hatch spacing"), tl!("Hatch spacing")),
        (spacing, spacings, 0.05, Unit::TextPt.suffix()),
        "spacing",
        update,
    );
    let widths = *TEXT_HATCH_WIDTH.start()..=spacing.min(*TEXT_HATCH_WIDTH.end());
    hatch_row(app, ui, (id.with("hatch width"), tl!("Hatch width")), (width, widths, 0.01, Unit::TextPt.suffix()), "width", update);
}

/// The least spacing a hatch of lines `width` wide may have: its lines' own width, and never
/// under the least spacing at all.
fn spacing_floor(width: f64) -> f64 {
    width.max(*TEXT_HATCH_SPACING.start())
}

/// One of a hatch's rows: `value` dragged within `range`, given as its `key` once settled.
fn hatch_row(
    app: &mut RustGisApp,
    ui: &mut Ui,
    (id, label): (egui::Id, &str),
    (value, range, speed, suffix): (f64, std::ops::RangeInclusive<f64>, f64, &str),
    key: &str,
    update: &dyn Fn(&mut RustGisApp, Value),
) {
    let input_label = ui.label(label);
    let mut v = value;
    let drag = crate::widgets::Dragged::lend(ui, id, &mut v);
    // Not clamped as shown: an angle of 179.95 from a command isn't rewritten by opening the pane.
    let value_drag = egui::DragValue::new(&mut v).update_while_editing(false).range(range).clamp_existing_to_range(false);
    let r = ui.add(value_drag.speed(speed).suffix(suffix)).labelled_by(input_label.id);
    if drag.settled(ui, &r, &mut v) && (v - value).abs() > 1e-6 {
        update(app, json!({"fill": {"hatch": {key: v}}}));
    }
    ui.end_row();
}

/// The shared text form below the grid.
pub(super) fn text_section(
    app: &mut RustGisApp,
    ui: &mut Ui,
    layout: &Layout,
    li: usize,
    e: &Element,
    update: &dyn Fn(&mut RustGisApp, Value),
) {
    let id = e.id;
    // A layout's text: the form a text graphic has too (#516, #535), with the page's dynamic text.
    if let ElementKind::Text {
        text,
        size,
        color,
        bold,
        italic,
        align,
        justify,
        letter_spacing,
        font,
        font_name,
        wrap,
        valign,
        line_spacing,
        case,
        markup,
        literal,
        ..
    } = &e.kind
    {
        let key = (li, id, Field::Own("text"));
        let mut buf = draft(app, &key, text);
        let (mut sz, mut c, mut bb) = (*size, *color, *bold);
        let (mut it, mut al, mut ls, mut fam, mut named) = (*italic, *align, *letter_spacing, *font, font_name.clone());
        let (mut wr, mut va, mut line_sp, mut cs) = (*wrap, valign.kept(), *line_spacing, case.kept());
        let (mut just, mut marks, mut typed) = (*justify, *markup, *literal);
        let tokens = [rustgis_engine::map::graphics::TOKENS, rustgis_engine::map::layout::PAGE_TOKENS];
        let layers = || crate::textform::StatLayer::of(layout, &app.session.project.maps);
        let mut warning = app
            .layout
            .text_losses
            .as_ref()
            .filter(|(drawn, _)| *drawn == li)
            .and_then(|(_, losses)| losses.iter().find(|l| l.id == id))
            .and_then(lines_left_out_label);
        let flow = e.kind.flow_polygon().is_some();
        if flow && let Some(note) = warning.take() {
            ui.add(egui::Label::new(egui::RichText::new(note).color(ui.visuals().warn_fg_color).strong()).wrap());
        }
        let original = flow.then(|| buf.clone());
        let fields = crate::textform::Fields {
            text: &mut buf,
            size: &mut sz,
            color: Some(&mut c),
            bold: Some(&mut bb),
            italic: Some(&mut it),
            align: Some(&mut al),
            polygon: flow,
            justify: Some(&mut just),
            wrap: (!flow).then_some(&mut wr),
            markup: Some(&mut marks),
            literal: Some(&mut typed),
            warning,
            valign: e.kind.flow_polygon().is_none().then_some(&mut va),
            line_spacing: Some(&mut line_sp),
            case: Some(&mut cs),
            letter_spacing: Some(&mut ls),
            font: Some(&mut fam),
            font_name: Some(&mut named),
            named_fonts: true,
            select: false,
        };
        let settled =
            crate::textform::section(ui, "Text", |ui| crate::textform::show(ui, ("layout_text", li, id), &tokens, layers, fields))
                .unwrap_or_default();
        if settled.typing {
            if original.is_some_and(|was| was != buf) {
                app.layout.redraw();
            }
            app.layout.typing.insert(key, buf);
        } else if settled.text
            && let Some(new_text) = send(app, &key, text, buf)
        {
            update(app, json!({"text": new_text}));
        }
        if settled.size {
            update(app, json!({"size": sz}));
        }
        if let Some(resp) = &settled.color {
            crate::widgets::one_step_per_press(app, resp);
            update(app, json!({"color": c.hex()}));
        }
        if settled.bold {
            update(app, json!({"bold": bb}));
        }
        if settled.italic {
            update(app, json!({"italic": it}));
        }
        if settled.align {
            update(app, json!({"align": if just { "justify" } else { al.code() }}));
        }
        if settled.wrap {
            update(app, json!({"wrap": wr}));
        }
        if settled.markup {
            update(app, json!({"markup": marks}));
        }
        if settled.literal {
            update(app, json!({"literal": typed}));
        }
        if settled.valign {
            update(app, json!({"valign": va.code()}));
        }
        if settled.line_spacing {
            update(app, json!({"lineSpacing": line_sp}));
        }
        if settled.case {
            update(app, json!({"case": cs.code()}));
        }
        if settled.letter_spacing {
            update(app, json!({"letterSpacing": ls}));
        }
        if settled.font {
            // A named family with its fallback (#762), else the generic one.
            let font = match &named {
                Some(n) => json!({"font": n, "fallback": fam.code()}),
                None => json!({"font": fam.code()}),
            };
            update(app, font);
        }
    }
}
