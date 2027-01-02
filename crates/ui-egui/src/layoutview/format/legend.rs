//! A legend's Format rows.

use super::checklist::{Details, Mark, Pick, Row, Spec, checklist};
use super::legend_breaks::{break_change, break_mark, one_row_change};
use super::*;
use crate::RustGisApp;
use crate::points::Unit;
use crate::widgets::Dragged;
use egui::{Ui, vec2};
use rustgis_engine::map::layout::{
    Element, ElementKind, INK, LEGEND_LEVEL_SIZE, LEGEND_PATCH_HEIGHT_RANGE, LEGEND_PATCH_WIDTH_RANGE, LEGEND_POINT_SCALE, LEGEND_ROW_GAP,
    LEGEND_WRAP_RANGE, LayerPatches, Layout, LegendFit, LegendLevel, LegendLinePatch, LegendPatch, LegendPatchShape, LegendSizes,
    MAX_LEGEND_COLUMNS,
};
use rustgis_engine::map::{Drawn, Rgba};
use rustgis_engine::render::layout::{
    class_row_labels, class_row_symbols, layer_row_symbol, legend_lists, legend_place, legend_wrap_room_mm,
};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::Arc;

/// A legend's rows in the grid.
pub(super) fn legend_property_rows(app: &mut RustGisApp, ui: &mut Ui, li: usize, e: &Element, update: &dyn Fn(&mut RustGisApp, Value)) {
    let ElementKind::Legend {
        title,
        subtitle,
        all_classes,
        hide_other,
        show_no_data,
        columns,
        column_breaks,
        one_row,
        text_size,
        styles,
        fit,
        show_layer_names,
        show_counts,
        sizes,
        patch_width,
        patch_height,
        patch_shape,
        line_patch,
        scaling,
        wrap_width,
        font,
        font_name,
        color,
        halo,
        headings,
        ..
    } = &e.kind
    else {
        return;
    };
    let id = e.id;
    let drag_key = |field: &str| number_key(li, id, field);
    let input_label = ui.label(tl!("Title"));
    if let Some(tt) = text_field(app, ui, (li, id, "title"), title, false, input_label.id) {
        update(app, json!({"title": tt}));
    }
    ui.end_row();
    let input_label = ui.label(tl!("Subtitle"));
    if let Some(text) = text_field(app, ui, (li, id, "subtitle"), subtitle, false, input_label.id) {
        update(app, json!({"subtitle": text}));
    }
    ui.end_row();
    // Its headings (#5196), each with what it names on hover; given by the commands, taken off here.
    for (k, h) in headings.list.iter().enumerate() {
        ui.label(if k == 0 { tl!("Headings") } else { Default::default() });
        ui.horizontal(|ui| {
            let shown = ui.label(egui::RichText::new(&h.text).strong());
            if h.names() > 0 {
                // Built only while hovered, not every frame.
                shown.on_hover_ui(|ui| {
                    let classes = h.classes.iter().map(|(layer, classes)| format!("{layer}: {}", classes.join(", ")));
                    let named: Vec<String> = h.layers.iter().cloned().chain(classes).collect();
                    ui.label(named.join("; "));
                });
            }
            let remove = ui.button(tl!("Remove"));
            if remove.on_hover_text(tl!("Take this heading off: what it names goes back before the first heading")).clicked() {
                let rest: Vec<_> = headings.list.iter().enumerate().filter(|&(i, _)| i != k).map(|(_, h)| h).collect();
                update(app, json!({"headings": rest}));
            }
        });
        ui.end_row();
    }
    // Off, the legend lists only what the frame draws (#207).
    let input_label = ui.label(tl!("All classes"));
    let mut all = *all_classes;
    if ui.checkbox(&mut all, "").labelled_by(input_label.id).changed() {
        update(app, json!({"allClasses": all}));
    }
    ui.end_row();
    let input_label = ui.label(tl!("Hide other values"));
    let mut hide = *hide_other;
    if ui.checkbox(&mut hide, "").labelled_by(input_label.id).changed() {
        update(app, json!({"hideOther": hide}));
    }
    ui.end_row();
    let input_label = ui.label(tl!("Show no data"));
    let mut show = *show_no_data;
    if ui.checkbox(&mut show, "").labelled_by(input_label.id).changed() {
        update(app, json!({"showNoData": show}));
    }
    ui.end_row();
    let input_label = ui.label(tl!("Columns"));
    let mut n = *columns as u64;
    let drag = Dragged::lend(ui, drag_key("columns"), &mut n);
    // Column breaks (#3445) and one row (#3487) set the columns, so the command refuses these beside
    // them.
    let broken = !column_breaks.is_empty();
    let set = broken || *one_row;
    let set_by = if *one_row { tl!("Set by One row") } else { tl!("Set by the legend's column breaks") };
    let r = ui
        .add_enabled(!set, egui::DragValue::new(&mut n).update_while_editing(false).range(1..=MAX_LEGEND_COLUMNS as u64))
        .labelled_by(input_label.id)
        .on_hover_text(tl!("The columns its rows are laid in; a fit that adds columns starts from these"))
        .on_disabled_hover_text(set_by);
    if drag.settled(ui, &r, &mut n) && n as usize != *columns {
        update(app, json!({"columns": n}));
    }
    ui.end_row();
    let input_label = ui.label(tl!("One row"));
    let mut one = *one_row;
    // Headings (#5196) lay the legend's blocks in its columns, so the command refuses one row beside them.
    if ui
        .add_enabled(headings.is_empty(), egui::Checkbox::new(&mut one, ""))
        .labelled_by(input_label.id)
        .on_hover_text(tl!("Every entry side by side in one row, the layers' names over their classes"))
        .on_disabled_hover_text(tl!("Take the legend's headings off first: they lay out its columns"))
        .changed()
    {
        update(app, one_row_change((*columns, *fit), broken, one));
    }
    ui.end_row();
    // Every break at once: one on a layer the legend no longer lists has no check of its own.
    if broken {
        ui.label("");
        let remove = ui.button(tl!("Remove Column Breaks"));
        if remove.on_hover_text(tl!("Let the legend share its rows out among its columns again")).clicked() {
            update(app, json!({"columnBreaks": []}));
        }
        ui.end_row();
    }
    let input_label = ui.label(tl!("Fit"));
    let current = fit.kept();
    egui::ComboBox::from_id_salt(("legend_fit", id))
        .selected_text(tl!(current.label()))
        // Cut short at the pane's edge: the value chosen can be longer than the column (#3757).
        .width(crate::widgets::fit(ui, ui.spacing().combo_width))
        .truncate()
        .show_ui(ui, |ui| {
            for v in LegendFit::ALL {
                let adds = matches!(v, LegendFit::AdjustColumns | LegendFit::AdjustColumnsAndSize);
                let row = egui::Button::selectable(current == v, tl!(v.label()));
                if ui.add_enabled(!(set && adds), row).on_disabled_hover_text(set_by).clicked() && current != v {
                    update(app, json!({"fit": v.code()}));
                }
            }
        })
        .response
        .labelled_by(input_label.id)
        .on_hover_text(tl!(
            "What gives way when the rows don't fit the box: the text's size, the columns, or nothing, leaving the last rows out"
        ));
    ui.end_row();
    let input_label = ui.label(tl!("Layer names"));
    let mut names = show_layer_names.shown();
    if ui
        .checkbox(&mut names, "")
        .labelled_by(input_label.id)
        .on_hover_text(tl!("The name over each layer's classes; a layer drawn in one symbol keeps its name"))
        .changed()
    {
        update(app, json!({"showLayerNames": names}));
    }
    ui.end_row();
    let input_label = ui.label(tl!("Feature counts"));
    let mut counts = show_counts.shown();
    if ui
        .checkbox(&mut counts, "")
        .labelled_by(input_label.id)
        .on_hover_text(tl!("The number of features after each class, and after the name of a layer drawn in one symbol"))
        .changed()
    {
        update(app, json!({"showCounts": counts}));
    }
    ui.end_row();
    let input_label = ui.label(tl!("Sizes"));
    let current = sizes.kept();
    egui::ComboBox::from_id_salt(("legend_sizes", id))
        .selected_text(tl!(current.label()))
        .width(crate::widgets::fit(ui, ui.spacing().combo_width))
        .truncate()
        .show_ui(ui, |ui| {
            for v in LegendSizes::ALL {
                if ui.selectable_label(current == v, tl!(v.label())).clicked() && current != v {
                    update(app, json!({"sizes": v.code()}));
                }
            }
        })
        .response
        .labelled_by(input_label.id)
        .on_hover_text(tl!("How a point layer's marker sizes are drawn: a row each, or one inside another on a common base"));
    ui.end_row();
    // The line and polygon patches, in points at the default text size; they follow the text size.
    let patch_boxes = [
        (
            tl!("Patch width"),
            "patchWidth",
            *patch_width,
            LEGEND_PATCH_WIDTH_RANGE,
            tl!("How wide the line and polygon patches are, in points at the default text size"),
        ),
        (
            tl!("Patch height"),
            "patchHeight",
            *patch_height,
            LEGEND_PATCH_HEIGHT_RANGE,
            tl!("How tall the line and polygon patches are, in points at the default text size"),
        ),
    ];
    for (label, field, current, range, hover) in patch_boxes {
        if let Some(pt) = points_row(ui, label, drag_key(field), current, range, Unit::SymbolPt, Some(hover)) {
            update(app, json!({field: pt}));
        }
    }
    let input_label = ui.label(tl!("Area patch"));
    let current = patch_shape.kept();
    egui::ComboBox::from_id_salt(("legend_patch_shape", id))
        .selected_text(tl!(current.label()))
        .width(crate::widgets::fit(ui, ui.spacing().combo_width))
        .truncate()
        .show_ui(ui, |ui| {
            for v in LegendPatchShape::ALL {
                if ui.selectable_label(current == v, tl!(v.label())).clicked() && current != v {
                    update(app, json!({"patchShape": v.code()}));
                }
            }
        })
        .response
        .labelled_by(input_label.id)
        .on_hover_text(tl!("The shape of the patches of polygons, raster classes and layers without geometry"));
    ui.end_row();
    let input_label = ui.label(tl!("Line patch"));
    let current = line_patch.kept();
    egui::ComboBox::from_id_salt(("legend_line_patch", id))
        .selected_text(tl!(current.label()))
        .width(crate::widgets::fit(ui, ui.spacing().combo_width))
        .truncate()
        .show_ui(ui, |ui| {
            for v in LegendLinePatch::ALL {
                if ui.selectable_label(current == v, tl!(v.label())).clicked() && current != v {
                    update(app, json!({"linePatch": v.code()}));
                }
            }
        })
        .response
        .labelled_by(input_label.id)
        .on_hover_text(tl!("How the patches of lines are drawn: a zigzag, or one straight line across the patch"));
    ui.end_row();
    // Its point symbols' size and the space between its rows (#3736).
    let scaling = scaling.kept();
    let input_label = ui.label(tl!("Point symbols"));
    let sizes = [(false, tl!("Map's size")), (true, tl!("With the text"))];
    let shown = if scaling.points_with_text { sizes[1].1 } else { sizes[0].1 };
    egui::ComboBox::from_id_salt(("legend_point_symbols", id))
        .selected_text(shown)
        .width(crate::widgets::fit(ui, ui.spacing().combo_width))
        .truncate()
        .show_ui(ui, |ui| {
            for (with_text, name) in sizes {
                if ui.selectable_label(scaling.points_with_text == with_text, name).clicked() && scaling.points_with_text != with_text {
                    update(app, json!({"pointSymbols": if with_text { "text" } else { "map" }}));
                }
            }
        })
        .response
        .labelled_by(input_label.id)
        .on_hover_text(tl!("Whether point symbols keep the size the map draws them at, or grow and shrink with the legend's text"));
    ui.end_row();
    let percents = [
        (
            tl!("Point scale"),
            "pointScale",
            scaling.point_scale,
            LEGEND_POINT_SCALE,
            tl!("How large point symbols are drawn, in percent of that size"),
        ),
        (tl!("Row spacing"), "rowGap", scaling.row_gap, LEGEND_ROW_GAP, tl!("How far apart the rows are, in percent of the usual")),
    ];
    for (label, field, times, range, hover) in percents {
        let input_label = ui.label(label);
        let current = times * 100.0;
        let mut percent = current;
        let drag = Dragged::lend(ui, drag_key(field), &mut percent);
        let range = range.start() * 100.0..=range.end() * 100.0;
        let r = ui
            .add(egui::DragValue::new(&mut percent).update_while_editing(false).range(range).max_decimals(1).suffix(" %"))
            .labelled_by(input_label.id)
            .on_hover_text(hover);
        if drag.settled(ui, &r, &mut percent) && (percent - current).abs() > 1e-6 {
            // To the decimal the box shows.
            update(app, json!({field: (percent * 10.0).round() / 1000.0}));
        }
        ui.end_row();
    }
    // Long names and labels broken into lines (#3854); on, it starts at the room a class label has in
    // its column, so what runs past the box breaks at once.
    let input_label = ui.label(tl!("Wrap names"));
    let mut wrap = wrap_width.is_some();
    if ui
        .checkbox(&mut wrap, "")
        .labelled_by(input_label.id)
        .on_hover_text(tl!("Break a layer name or class label wider than the wrap width into lines"))
        .changed()
    {
        let room = legend_wrap_room_mm(e.w, drawn_columns(app, li, e), *text_size, *patch_width);
        let width = if wrap { room.clamp(*LEGEND_WRAP_RANGE.start(), *LEGEND_WRAP_RANGE.end()) } else { 0.0 };
        update(app, json!({"wrapWidth": width}));
    }
    ui.end_row();
    if let Some(current) = *wrap_width {
        let input_label = ui.label(tl!("Wrap width"));
        let mut mm = current;
        let drag = Dragged::lend(ui, drag_key("wrapWidth"), &mut mm);
        let r = ui
            .add(
                egui::DragValue::new(&mut mm).update_while_editing(false).range(LEGEND_WRAP_RANGE).speed(0.5).max_decimals(1).suffix(" mm"),
            )
            .labelled_by(input_label.id)
            .on_hover_text(tl!("How wide a name or label may be before it is broken into lines"));
        if drag.settled(ui, &r, &mut mm) && (mm - current).abs() > 1e-6 {
            update(app, json!({"wrapWidth": mm}));
        }
        ui.end_row();
    }
    // Its layer names' points; the labels, title, rows and swatches follow (#2581, #4210).
    let hint = tl!("The size of the layer names. Class labels and the subtitle are drawn at 17/18 of it");
    if let Some(pt) = points_row(ui, tl!("Text size"), drag_key("textSize"), *text_size, LAYOUT_TEXT_SIZE, Unit::TextPt, Some(hint)) {
        update(app, json!({"textSize": pt}));
    }
    // Each level of its texts over that size (#3676).
    let ink = e.kind.ink().unwrap_or(INK);
    let levels = [
        LevelRow {
            level: styles.title,
            caption: tl!("Title style"),
            keys: ["titleSizeFactor", "titleBold", "titleColor"],
            names: [tl!("Title size"), tl!("Title weight"), tl!("Title in the legend's ink"), tl!("Title color")],
            usual: tl!("Usual: bold"),
        },
        LevelRow {
            level: styles.layer,
            caption: tl!("Layer name style"),
            keys: ["layerNameSizeFactor", "layerNameBold", "layerNameColor"],
            names: [tl!("Layer name size"), tl!("Layer name weight"), tl!("Layer name in the legend's ink"), tl!("Layer name color")],
            usual: tl!("Usual: bold over classes, regular for a layer drawn in one symbol"),
        },
        LevelRow {
            level: styles.label,
            caption: tl!("Label style"),
            keys: ["labelSizeFactor", "labelBold", "labelColor"],
            names: [tl!("Label size"), tl!("Label weight"), tl!("Label in the legend's ink"), tl!("Label color")],
            usual: tl!("Usual: regular"),
        },
    ];
    for row in levels {
        level_row(app, ui, id, drag_key(row.keys[0]), ink, row, update);
    }
    // The font of all its texts, chosen as a text's is.
    let (mut family, mut named) = (*font, font_name.clone());
    if crate::textform::font_rows(ui, egui::Id::unique(("legend_font", id)), &mut family, &mut named, true) {
        // A named family with its fallback, else the generic one.
        let change = match &named {
            Some(n) => json!({"font": n, "fallback": family.code()}),
            None => json!({"font": family.code()}),
        };
        update(app, change);
    }
    crate::textform::halo_rows(app, ui, egui::Id::unique(("legend_halo", id)), halo, color.unwrap_or(INK), update);
}

/// One level of a legend's texts as its Format row shows it.
struct LevelRow {
    level: LegendLevel,
    caption: &'static str,
    /// The command's keys for its size, weight and colour.
    keys: [&'static str; 3],
    /// What its size, weight, ink check and colour button are called.
    names: [&'static str; 4],
    /// What its weight is while left usual.
    usual: &'static str,
}

/// A level's row: its size in percent of its usual one, its weight, and the legend's ink (`ink`)
/// or a colour of its own.
fn level_row(
    app: &mut RustGisApp,
    ui: &mut Ui,
    id: u32,
    drag_key: egui::Id,
    ink: Rgba,
    row: LevelRow,
    update: &dyn Fn(&mut RustGisApp, Value),
) {
    let LevelRow { level, caption, keys: [size_key, bold_key, color_key], names: [size_name, bold_name, ink_name, color_name], usual } =
        row;
    ui.label(caption);
    // The size and weight, then a line each for the check and the colour button: all beside each
    // other don't fit the pane's width. The weight goes under the size where those two don't either
    // (#3757); the block around the wrapped row gives its grid row the height of both lines.
    ui.vertical(|ui| {
        ui.horizontal_wrapped(|ui| {
            let current = level.size.unwrap_or(1.0) * 100.0;
            let mut percent = current;
            let drag = Dragged::lend(ui, drag_key, &mut percent);
            let range = LEGEND_LEVEL_SIZE.start() * 100.0..=LEGEND_LEVEL_SIZE.end() * 100.0;
            let r = ui.add(egui::DragValue::new(&mut percent).update_while_editing(false).range(range).max_decimals(1).suffix(" %"));
            r.widget_info(|| egui::WidgetInfo { label: Some(size_name.into()), ..egui::WidgetInfo::drag_value(ui.is_enabled(), percent) });
            let r = r.on_hover_text(tl!("How large the level is drawn, in percent of its usual size"));
            if drag.settled(ui, &r, &mut percent) && (percent - current).abs() > 1e-6 {
                // To the decimal the box shows: 53.3 / 100 would be saved as 0.5329999999999999.
                update(app, json!({size_key: (percent * 10.0).round() / 1000.0}));
            }
            // Unset, a layer's name is bold over classes and regular for one symbol: neither check state.
            let weights = [(None, tl!("Usual")), (Some(true), tl!("Bold")), (Some(false), tl!("Regular"))];
            let shown = weights.iter().find(|(bold, _)| *bold == level.bold).map_or("", |(_, name)| name);
            let r = egui::ComboBox::from_id_salt(("legend_weight", id, bold_key))
                .selected_text(shown)
                .width(64.0)
                // Whole on the line it lands on, not broken inside the box.
                .wrap_mode(egui::TextWrapMode::Extend)
                .show_ui(ui, |ui| {
                    for (bold, name) in weights {
                        if ui.selectable_label(level.bold == bold, name).clicked() && level.bold != bold {
                            update(app, json!({bold_key: bold}));
                        }
                    }
                })
                .response;
            r.widget_info(|| egui::WidgetInfo {
                current_text_value: Some(shown.into()),
                ..egui::WidgetInfo::labeled(egui::Role::ComboBox, ui.is_enabled(), bold_name)
            });
            r.on_hover_text(usual);
        });
        ui.horizontal(|ui| {
            let mut follows = level.color.is_none();
            let r = ui.checkbox(&mut follows, tl!("Legend ink"));
            r.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, ui.is_enabled(), follows, ink_name));
            let r = r.on_hover_text(tl!(
                "Unticked, the level keeps a colour of its own, starting at the legend's ink: a later change of that ink doesn't change it"
            ));
            if r.changed() {
                // Unticked, it starts at the legend's ink, so the page only changes once one is picked.
                update(app, json!({color_key: (!follows).then(|| ink.hex())}));
            }
        });
        if let Some(color) = level.color {
            let (r, picked) = crate::widgets::rgba_button(ui, color);
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), color_name));
            if let Some(c) = picked {
                crate::widgets::one_step_per_press(app, &r);
                update(app, json!({color_key: c.hex()}));
            }
        }
    });
    ui.end_row();
}

/// The share of a label box's row its caption takes.
const CAPTION_WIDTH: f32 = 0.4;

/// A box holding the legend's own text for a layer or one of its classes, `hint` (the text shown
/// without one) while it's empty. What it sends is saved as any Format box's is (#3348).
fn label_box(app: &mut RustGisApp, ui: &mut Ui, key: &DraftKey, current: &str, hint: &str, name: &str) -> Option<String> {
    let mut buf = draft(app, key, current);
    let hint = crate::i18n::shaped(hint);
    // No limit of its own: a text too long is refused and stays here, never cut.
    let edit = egui::TextEdit::singleline(&mut buf).id_salt("label").hint_text(&hint).desired_width(f32::INFINITY);
    let r = ui.add(edit);
    // Named for its layer and class, so the boxes tell apart to a screen reader.
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, name));
    // The hint is gone once the box holds a text.
    let r = r.on_hover_text(&hint);
    if r.lost_focus() {
        return send(app, key, current, buf);
    }
    if r.has_focus() {
        app.layout.typing.insert(key.clone(), buf);
    }
    None
}

/// How many columns a legend's rows are drawn in, as far as its settings say: one for each class in
/// one row (#3487, which has no limit), one more than its column breaks (#3445) else, its `columns`
/// otherwise. Counted over every class a layer can list, so with some left out it is more than are
/// drawn and the room per column less. A fit that adds columns (adjust columns, or columns and
/// size) picks its own count when it is drawn, which this doesn't know: the start is then wider
/// than the room its columns have.
fn drawn_columns(app: &RustGisApp, li: usize, e: &Element) -> usize {
    let ElementKind::Legend { frame, exclude, one_row, column_breaks, columns, .. } = &e.kind else { return 1 };
    if *one_row {
        let map = app.session.project.layouts.get(li).and_then(|l| l.element(*frame)).and_then(|f| match &f.kind {
            ElementKind::MapFrame { map, .. } => app.session.project.maps.iter().find(|m| m.name.eq_ignore_ascii_case(map)),
            _ => None,
        });
        let Some(map) = map else { return *columns };
        let left_out = |name: &str| exclude.iter().any(|x| x.eq_ignore_ascii_case(name));
        let layers = map.layers.iter().filter(|l| legend_lists(l) && !left_out(&l.name)).map(|l| class_row_labels(l).len().max(1));
        let tiles = map.tiles.iter().filter(|t| !t.legends.is_empty() && !left_out(&t.name)).map(|_| 1);
        return layers.chain(tiles).sum::<usize>().max(1);
    }
    if column_breaks.is_empty() { *columns } else { (column_breaks.len() + 1).min(MAX_LEGEND_COLUMNS) }
}

/// The layers a legend lists, below the grid.
pub(super) fn legend_layers(
    app: &mut RustGisApp,
    ui: &mut Ui,
    layout: &Layout,
    li: usize,
    e: &Element,
    update: &dyn Fn(&mut RustGisApp, Value),
) {
    let id = e.id;
    // The label boxes drawn: text typed into any other is saved.
    let mut drawn = HashSet::new();
    // The layers a legend lists: a checkbox for each vector layer of its frame's map, each raster
    // drawn by classes (#1679) and each WMS or WMTS layer with a legend, ticked when listed. Names
    // gone from the map drop out of the list as it's written back.
    if let ElementKind::Legend { frame, exclude, layer_order, column_breaks, one_row, columns, fit, headings, .. } = &e.kind {
        let frame_map = layout.element(*frame).and_then(|f| match &f.kind {
            ElementKind::MapFrame { map, .. } => Some(map),
            _ => None,
        });
        let map = frame_map.and_then(|name| app.session.project.maps.iter().find(|m| m.name.eq_ignore_ascii_case(name)));
        let names: Vec<String> = map
            .map(|m| {
                // Once each: layers may share a name, and the legend leaves names out.
                let mut names: Vec<String> = Vec::new();
                let listed = m.stack().into_iter().filter_map(|d| match d {
                    Drawn::Layer(i) => m.layers.get(i).filter(|l| legend_lists(l)).map(|l| &l.name),
                    Drawn::Tile(i) => m.tiles.get(i).filter(|t| !t.legends.is_empty()).map(|t| &t.name),
                });
                for name in listed {
                    if !names.iter().any(|n| n.eq_ignore_ascii_case(name)) {
                        names.push(name.clone());
                    }
                }
                // As the legend draws them.
                names.sort_by_cached_key(|n| legend_place(layer_order, n));
                names
            })
            .unwrap_or_default();
        let on_map = |x: &str| {
            map.is_some_and(|m| m.layers.iter().map(|l| &l.name).chain(m.tiles.iter().map(|t| &t.name)).any(|n| n.eq_ignore_ascii_case(x)))
        };
        // The names left out that the map still has, those not listed here (a raster's on a ramp)
        // too.
        let kept: Vec<String> = exclude.iter().filter(|x| on_map(x)).cloned().collect();
        // The same for the names ordered that aren't listed here.
        let unlisted: Vec<&String> = layer_order.iter().filter(|x| on_map(x) && !names.iter().any(|n| n.eq_ignore_ascii_case(x))).collect();
        // What a row or button asks for, sent once the map is no longer read, as a box's text is.
        let mut change = None;
        let mut texts = Vec::new();
        // A patch's colour picked (#3735), with the button it was picked in, for one undo step a press.
        let mut picked: Vec<(Value, egui::Response)> = Vec::new();
        // With none to list, still there to reset the legend's own order or the names left out.
        if !names.is_empty() || !layer_order.is_empty() || !kept.is_empty() {
            let left_out = |n: &str| exclude.iter().any(|x| x.eq_ignore_ascii_case(n));
            // The breaks the map still has, which a change writes back.
            let breaks_kept: Vec<String> = column_breaks.iter().filter(|x| on_map(x)).cloned().collect();
            let first = names.iter().position(|n| !left_out(n));
            let rows = || {
                names
                    .iter()
                    .enumerate()
                    .map(|(i, n)| {
                        // By the legend's own text for it, still naming its layer: to a screen reader,
                        // the keyboard and among equal texts.
                        let own = legend_text(&e.kind, n, None);
                        let named = if own.is_empty() || own == *n { n.clone() } else { format!("{own} ({n})") };
                        let text = crate::i18n::shaped(&named);
                        let on = column_breaks.iter().any(|b| b.eq_ignore_ascii_case(n));
                        let mark = Mark {
                            on,
                            name: crate::i18n::fmt("{name} starts a column", &[("name", n.as_str())]),
                            hover: tl!("Starts a column"),
                            // Headings (#5196) lay out the columns: the command refuses breaks beside them.
                            disabled: if headings.is_empty() || on {
                                break_mark(!left_out(n), first == Some(i), on, breaks_kept.len(), *one_row)
                            } else {
                                Some(tl!("Take the legend's headings off first: they lay out its columns").into())
                            },
                        };
                        Row {
                            name: n.clone(),
                            key: n.to_ascii_lowercase(),
                            text,
                            also: own,
                            ticked: !left_out(n),
                            movable: true,
                            mark: Some(mark),
                        }
                    })
                    .collect()
            };
            let reset = !layer_order.is_empty() || !kept.is_empty();
            let spec = Spec {
                title: tl!("Layers"),
                // By layout too, as element ids repeat: the section's filter, rows, scroll and
                // open classes take their ids from it.
                id: egui::Id::unique(("legend_layers", &layout.name, id)),
                open: !exclude.is_empty() || !layer_order.is_empty(),
                filter: tl!("Filter layers"),
                no_match: tl!("No layers match your search."),
                tick: tl!("List this layer in the legend"),
                select_all: tl!("List every layer shown"),
                select_none: tl!("Leave out every layer shown"),
                // The legend as it started: its texts for layers and classes stay.
                reset: reset.then(|| tl!("List every layer again in the map's order")),
                keep_one: false,
            };
            let mut body = |ui: &mut Ui, i: usize| {
                let Some(n) = names.get(i) else { return };
                let args = [("name", n.as_str())];
                let layer: Arc<str> = n.as_str().into();
                // The classes of the map's layers of this name (a web layer has none), read before
                // a box changes the app.
                let classes: Vec<String> = frame_map
                    .and_then(|name| app.session.project.maps.iter().find(|m| m.name.eq_ignore_ascii_case(name)))
                    .into_iter()
                    .flat_map(|m| &m.layers)
                    .filter(|l| l.name.eq_ignore_ascii_case(n))
                    .flat_map(class_row_labels)
                    .collect();
                // The classes it leaves out (#3735), each a box unticked beside its label.
                let hidden: Vec<&String> = match &e.kind {
                    ElementKind::Legend { hidden_classes, .. } => hidden_classes.of(n).into_iter().flatten().collect(),
                    _ => Vec::new(),
                };
                // Its own patches (#3735), and the first map layer of this name not drawn as a heat
                // map or bins, whose symbols they stand in for.
                let patches = match &e.kind {
                    ElementKind::Legend { patches, .. } => patches.of(n),
                    _ => None,
                };
                let symbols = frame_map
                    .and_then(|name| app.session.project.maps.iter().find(|m| m.name.eq_ignore_ascii_case(name)))
                    // A heat map's or bins' colour bar takes no patch.
                    .and_then(|m| m.layers.iter().find(|l| l.name.eq_ignore_ascii_case(n) && !l.bins_points()))
                    .map(PatchSymbols::of);
                let mut entry = |ui: &mut Ui, class: Option<&str>, hint: &str, name: String| {
                    let field = Field::Label { layer: layer.clone(), class: class.map(Arc::from) };
                    let current = legend_text(&e.kind, n, class);
                    drawn.insert(field.clone());
                    let key = (li, id, field);
                    ui.horizontal(|ui| {
                        // Its caption, in a column of one width: a class's always, as a box
                        // holding any text shows no hint.
                        let column = vec2(ui.available_width() * CAPTION_WIDTH, ui.spacing().interact_size.y);
                        ui.allocate_ui_with_layout(column, egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.set_min_width(column.x);
                            if let Some(class) = class {
                                let mut listed = !hidden.iter().any(|h| *h == class);
                                let tick = ui.checkbox(&mut listed, "").on_hover_text(tl!("List this class in the legend"));
                                let named = crate::i18n::fmt("List {class} of {name}", &[("class", class), ("name", n.as_str())]);
                                tick.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, listed, &named));
                                if tick.changed() {
                                    let mut next: Vec<&str> = hidden.iter().map(|h| h.as_str()).filter(|h| *h != class).collect();
                                    if !listed {
                                        next.push(class);
                                    }
                                    texts.push(json!({"hiddenClasses": {&*layer: next}}));
                                }
                            }
                            // A patch of its own (#3735): a layer drawn in one symbol's, or a class's.
                            if let Some(l) = symbols.as_ref().filter(|_| class.is_some() || classes.is_empty()) {
                                // A class takes its layer's one patch, which its own change spreads.
                                let own = patches.and_then(|p| match (p, class) {
                                    (LayerPatches::Layer(patch), _) => Some(patch),
                                    (LayerPatches::Classes(c), Some(class)) => c.get(class),
                                    _ => None,
                                });
                                if let Some((pick, resp)) = patch_button(ui, l, class, own, n) {
                                    picked.push((json!({"patches": patch_change(&layer, class, own, pick)}), resp));
                                }
                            }
                            ui.add(egui::Label::new(class.unwrap_or(tl!("Label"))).truncate());
                        });
                        if let Some(text) = label_box(app, ui, &key, &current, hint, &name) {
                            texts.push(field_change(&key.2, &current, text, None));
                        }
                    });
                };
                ui.indent("labels", |ui| {
                    entry(ui, None, n, crate::i18n::fmt("Label of {name}", &args));
                    // One box a label: classes that share one share its text.
                    let mut seen = HashSet::new();
                    for class in classes.iter().filter(|c| seen.insert(c.as_str())) {
                        let args = [("class", class.as_str()), ("name", n.as_str())];
                        ui.push_id(class, |ui| {
                            entry(ui, Some(class), class, crate::i18n::fmt("Label of {class} in {name}", &args));
                        });
                    }
                });
            };
            let named = |open: bool, name: &str| {
                let args = [("name", name)];
                if open {
                    crate::i18n::fmt("Hide the labels of {name}", &args)
                } else {
                    crate::i18n::fmt("Show the labels of {name}", &args)
                }
            };
            let details = Details { show: tl!("Show labels"), hide: tl!("Hide labels"), named: &named, body: &mut body };
            // The names left out once `these` are listed or not, the rest as they are.
            let exclude_with = |these: &[&String], listed: bool| {
                let mut next: Vec<&String> = kept.iter().filter(|x| !these.iter().any(|n| x.eq_ignore_ascii_case(n))).collect();
                if !listed {
                    next.extend(these);
                }
                json!({"exclude": next})
            };
            change = checklist(ui, &spec, rows, Some(details)).map(|(pick, _)| match pick {
                Pick::Tick(i, on) => exclude_with(&names.get(i).into_iter().collect::<Vec<_>>(), on),
                Pick::Shown(shown, on) => exclude_with(&shown.iter().filter_map(|&i| names.get(i)).collect::<Vec<_>>(), on),
                Pick::Swap(a, b) => {
                    let mut next: Vec<&String> = names.iter().collect();
                    next.swap(a, b);
                    // Those ordered but not listed stay ordered, after these.
                    next.extend(&unlisted);
                    json!({"layerOrder": next})
                }
                Pick::Mark(i, on) => {
                    let name = names.get(i).map_or("", String::as_str);
                    // Of the breaks, only those the map has are written back.
                    let has = |x: &str| breaks_kept.iter().any(|b| b == x);
                    break_change(&names, column_breaks, has, (*columns, *fit), name, on)
                }
                Pick::Reset => json!({"exclude": [], "layerOrder": []}),
            });
        }
        for (change, resp) in picked {
            crate::widgets::one_step_per_press(app, &resp);
            update(app, change);
        }
        for change in texts.into_iter().chain(change) {
            update(app, change);
        }
    }
    super::super::save_hidden_labels(app, li, id, &drawn);
}

/// What a legend patch's colour button picks (#3735).
enum PatchPick {
    /// This colour for the row's fill, or a line's colour.
    Colour(&'static str, Rgba),
    /// The row's symbol again.
    Reset,
}

/// What a layer's patch colour buttons show without a patch (#3735), read before a button changes
/// the app: whether it draws lines, its one symbol, and its classes' symbols by label.
struct PatchSymbols {
    line: bool,
    one: rustgis_engine::map::Symbol,
    classes: Vec<(String, rustgis_engine::map::Symbol)>,
}

impl PatchSymbols {
    fn of(l: &rustgis_engine::map::Layer) -> PatchSymbols {
        PatchSymbols {
            line: l.geometry_type() == rustgis_engine::data::GeometryType::Polyline,
            one: layer_row_symbol(l),
            classes: class_row_symbols(l),
        }
    }
}

/// A legend row's patch colour button (#3735), for the class `class` of a layer whose symbols are
/// `l` (or the layer drawn in one symbol, without one), showing its `own` patch's colour, else its
/// symbol's: a fill, or a line's colour. With a patch, a button beside it gives the row its symbol
/// again. What was picked, and the button picked in.
fn patch_button(
    ui: &mut Ui,
    l: &PatchSymbols,
    class: Option<&str>,
    own: Option<&LegendPatch>,
    name: &str,
) -> Option<(PatchPick, egui::Response)> {
    // The colour its patch shows: a line's, unless drawn as a box, or a box's fill.
    let line = match own.and_then(|p| p.shape) {
        Some(rustgis_engine::map::layout::PatchForm::Line) => true,
        Some(rustgis_engine::map::layout::PatchForm::Box) => false,
        None => l.line,
    };
    let symbol = match class {
        Some(class) => l.classes.iter().find(|(label, _)| label == class).map(|(_, s)| *s),
        None => Some(l.one),
    };
    // A row the layer's classes don't hold (its "No data" row): its patch can only be reset here.
    let Some(symbol) = symbol else { return own.and_then(|_| reset_button(ui, class, name)) };
    let (key, shown) = if line {
        ("outline", own.and_then(|p| p.outline).unwrap_or(symbol.stroke))
    } else {
        ("fill", own.and_then(|p| p.fill).unwrap_or(symbol.fill))
    };
    let named = match class {
        Some(class) => crate::i18n::fmt("Patch colour of {class} in {name}", &[("class", class), ("name", name)]),
        None => crate::i18n::fmt("Patch colour of {name}", &[("name", name)]),
    };
    let (resp, colour) = crate::widgets::rgba_button(ui, shown);
    let resp = resp.on_hover_text(tl!("The colour of its patch in this legend; the map keeps its symbol"));
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ColorWell, true, &named));
    if let Some(c) = colour {
        return Some((PatchPick::Colour(key, c), resp));
    }
    own.and_then(|_| reset_button(ui, class, name))
}

/// The button that gives the row of `class` (or the layer `name`) its symbol again (#3735).
fn reset_button(ui: &mut Ui, class: Option<&str>, name: &str) -> Option<(PatchPick, egui::Response)> {
    let reset = ui.small_button(tl!("Reset")).on_hover_text(tl!("Draw its patch with its symbol again"));
    let named = crate::i18n::fmt("Reset the patch of {name}", &[("name", class.unwrap_or(name))]);
    reset.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &named));
    reset.clicked().then_some((PatchPick::Reset, reset))
}

/// The `patches` change for `pick` on the class `class` of `layer` (or the layer's own patch),
/// whose `own` patch the picked colour joins.
fn patch_change(layer: &str, class: Option<&str>, own: Option<&LegendPatch>, pick: PatchPick) -> Value {
    let patch = match pick {
        // A class's `{}`, as a class labelled like a patch's key (`fill`) takes it; a layer's `null`.
        PatchPick::Reset if class.is_some() => json!({}),
        PatchPick::Reset => Value::Null,
        PatchPick::Colour(key, c) => {
            let own = own.copied().unwrap_or_default();
            let mut o = serde_json::Map::new();
            for (k, v) in [("fill", own.fill), ("outline", own.outline)] {
                if let Some(v) = v {
                    o.insert(k.into(), json!(v.hex()));
                }
            }
            if let Some(w) = own.width {
                o.insert("width".into(), json!(w));
            }
            if let Some(f) = own.shape {
                o.insert("shape".into(), json!(f.code()));
            }
            o.insert(key.into(), json!(c.hex()));
            Value::Object(o)
        }
    };
    match class {
        Some(class) => json!({layer: {class: patch}}),
        None => json!({layer: patch}),
    }
}
