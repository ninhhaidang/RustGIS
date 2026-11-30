//! A legend's Format rows.

use super::*;
use crate::RustGisApp;
use crate::widgets::Dragged;
use egui::{Ui, vec2};
use rustgis_engine::map::Drawn;
use rustgis_engine::map::layout::{Element, ElementKind, Layout, LegendFit, LegendSizes, MAX_LEGEND_COLUMNS};
use rustgis_engine::render::layout::{class_row_labels, legend_lists, legend_place};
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
        text_size,
        fit,
        show_layer_names,
        show_counts,
        sizes,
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
    let r = ui
        .add(egui::DragValue::new(&mut n).update_while_editing(false).range(1..=MAX_LEGEND_COLUMNS as u64))
        .labelled_by(input_label.id)
        .on_hover_text(tl!("The columns its rows are laid in; a fit that adds columns starts from these"));
    if drag.settled(ui, &r, &mut n) && n as usize != *columns {
        update(app, json!({"columns": n}));
    }
    ui.end_row();
    let input_label = ui.label(tl!("Fit"));
    let current = fit.kept();
    egui::ComboBox::from_id_salt(("legend_fit", id))
        .selected_text(tl!(current.label()))
        .show_ui(ui, |ui| {
            for v in LegendFit::ALL {
                if ui.selectable_label(current == v, tl!(v.label())).clicked() && current != v {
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
    // Its names' and labels' points; the title, rows and swatches follow (#2581).
    if let Some(pt) = text_size_row(ui, tl!("Text size"), drag_key("textSize"), *text_size) {
        update(app, json!({"textSize": pt}));
    }
}

/// Over this many layers, a legend's Layers section has a box that filters them by name.
const FILTER_OVER: usize = 8;

/// The height its rows scroll in, in points.
const LAYERS_HEIGHT: f32 = 320.0;

/// The share of a label box's row its caption takes.
const CAPTION_WIDTH: f32 = 0.4;

/// `text` as the Layers filter compares it: lower case a character at a time, as
/// `str::to_lowercase` turns a capital sigma into one letter or another by its place, and the final
/// sigma as the other.
fn folded(text: &str) -> String {
    text.chars().flat_map(char::to_lowercase).map(|c| if c == 'ς' { 'σ' } else { c }).collect()
}

/// A box holding the legend's own text for a layer or one of its classes, `hint` (the text shown
/// without one) while it's empty. What it sends is saved as any Format box's is (#3348).
fn label_box(app: &mut RustGisApp, ui: &mut Ui, key: &DraftKey, current: &str, hint: &str, name: &str) -> Option<String> {
    let mut buf = draft(app, key, current);
    // No limit of its own: a text too long is refused and stays here, never cut.
    let edit = egui::TextEdit::singleline(&mut buf).id_salt("label").hint_text(hint).desired_width(f32::INFINITY);
    let r = ui.add(edit);
    // Named for its layer and class, so the boxes tell apart to a screen reader.
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, name));
    // The hint is gone once the box holds a text.
    let r = r.on_hover_text(hint);
    if r.lost_focus() {
        return send(app, key, current, buf);
    }
    if r.has_focus() {
        app.layout.typing.insert(key.clone(), buf);
    }
    None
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
    if let ElementKind::Legend { frame, exclude, layer_order, .. } = &e.kind {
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
        // With none to list, still there to reset the legend's own order or the names left out.
        if !names.is_empty() || !layer_order.is_empty() || !kept.is_empty() {
            ui.add_space(4.0);
            let open = !exclude.is_empty() || !layer_order.is_empty();
            // By layout too, as element ids repeat: the section's rows, scroll and open classes
            // take their ids from it.
            egui::CollapsingHeader::new(tl!("Layers")).id_salt(("legend_layers", &layout.name, id)).default_open(open).show(ui, |ui| {
                let left_out = |n: &str| exclude.iter().any(|x| x.eq_ignore_ascii_case(n));
                // The filter is the view's, not the project's: kept by egui, and read only while
                // its box shows, so a list grown short again hides nothing.
                let mut needle = String::new();
                if names.len() > FILTER_OVER {
                    // By layout too: element ids repeat from one to another.
                    let key = egui::Id::unique(("legend_layers_filter", &layout.name, id));
                    let mut text = ui.data(|d| d.get_temp::<String>(key)).unwrap_or_default();
                    let r = ui.add(egui::TextEdit::singleline(&mut text).hint_text(tl!("Filter layers")).desired_width(f32::INFINITY));
                    // Named once typed in too, when its hint is gone.
                    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, tl!("Filter layers")));
                    needle = folded(text.trim());
                    ui.data_mut(|d| d.insert_temp(key, text));
                }
                // The places in `names` of the rows shown.
                let found = |n: &str| folded(n).contains(&needle) || folded(&legend_text(&e.kind, n, None)).contains(&needle);
                let shown: Vec<usize> = names.iter().enumerate().filter(|(_, n)| found(n)).map(|(i, _)| i).collect();
                if !needle.is_empty() && shown.is_empty() {
                    ui.label(tl!("No layers match your search."));
                }
                // Every layer shown at once, the matches alone under a filter.
                let rows: Vec<&String> = shown.iter().filter_map(|&i| names.get(i)).collect();
                if !rows.is_empty() {
                    ui.horizontal(|ui| {
                        let some_out = rows.iter().any(|n| left_out(n));
                        let some_listed = rows.iter().any(|n| !left_out(n));
                        let others = || kept.iter().filter(|x| !rows.iter().any(|n| x.eq_ignore_ascii_case(n)));
                        if ui
                            .add_enabled(some_out, egui::Button::new(tl!("Select All")))
                            .on_hover_text(tl!("List every layer shown"))
                            .clicked()
                        {
                            change = Some(json!({"exclude": others().collect::<Vec<_>>()}));
                        }
                        if ui
                            .add_enabled(some_listed, egui::Button::new(tl!("Select None")))
                            .on_hover_text(tl!("Leave out every layer shown"))
                            .clicked()
                        {
                            change = Some(json!({"exclude": others().chain(rows.iter().copied()).collect::<Vec<_>>()}));
                        }
                    });
                }
                // The places a row swaps with the one shown above or below it.
                let mut swap = None;
                // A bar beside the rows, not floating over their arrows.
                ui.scope(|ui| {
                    ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
                    egui::ScrollArea::vertical()
                        .id_salt(("legend_layers_scroll", id))
                        .max_height(LAYERS_HEIGHT)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            for (k, (i, n)) in shown.iter().filter_map(|&i| names.get(i).map(|n| (i, n))).enumerate() {
                                let above = k.checked_sub(1).and_then(|k| shown.get(k)).copied();
                                let below = shown.get(k + 1).copied();
                                // Ids from the layer, not the row's place (`push_id` would mix it in), so
                                // the keyboard's focus and the row's expansion move with its layer.
                                let row_id = ui.make_persistent_id(n.to_ascii_lowercase());
                                ui.scope_builder(egui::UiBuilder::new().scope_id(row_id), |ui| {
                                    let mut labels = egui::collapsing_header::CollapsingState::load_with_default_open(
                                        ui.ctx(),
                                        row_id.with("labels"),
                                        false,
                                    );
                                    // The arrows on the right, the name in what they leave.
                                    let row = vec2(ui.available_width(), ui.spacing().interact_size.y);
                                    ui.allocate_ui_with_layout(row, egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        // Named for its layer, so each row's arrows tell apart to a screen reader.
                                        let arrow = |ui: &mut Ui, glyph: &str, on: bool, hover: &str, label: String| {
                                            let r = ui.add_enabled(on, egui::Button::new(glyph).small());
                                            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, on, &label));
                                            r.on_hover_text(hover).clicked()
                                        };
                                        let args = [("name", n.as_str())];
                                        if arrow(ui, "▼", below.is_some(), tl!("Move down"), crate::i18n::fmt("Move {name} down", &args))
                                        {
                                            swap = below.map(|j| (i, j));
                                        }
                                        if arrow(ui, "▲", above.is_some(), tl!("Move up"), crate::i18n::fmt("Move {name} up", &args)) {
                                            swap = above.map(|j| (j, i));
                                        }
                                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                                            let open = labels.is_open();
                                            let (glyph, hover, label) = if open {
                                                ("▾", tl!("Hide labels"), crate::i18n::fmt("Hide the labels of {name}", &args))
                                            } else {
                                                ("▸", tl!("Show labels"), crate::i18n::fmt("Show the labels of {name}", &args))
                                            };
                                            let toggle = ui.add(egui::Button::new(glyph).small().frame(false));
                                            toggle.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
                                            if toggle.on_hover_text(hover).clicked() {
                                                labels.toggle(ui);
                                            }
                                            let mut listed = !left_out(n);
                                            // By the legend's own text for it, still naming its layer:
                                            // to a screen reader, the keyboard and among equal texts.
                                            let own = legend_text(&e.kind, n, None);
                                            let text = if own.is_empty() || own == *n { n.clone() } else { format!("{own} ({n})") };
                                            if ui.checkbox(&mut listed, text).on_hover_text(tl!("List this layer in the legend")).changed()
                                            {
                                                let mut next: Vec<&String> = kept.iter().filter(|x| !x.eq_ignore_ascii_case(n)).collect();
                                                if !listed {
                                                    next.push(n);
                                                }
                                                change = Some(json!({"exclude": next}));
                                            }
                                        });
                                    });
                                    if labels.is_open() {
                                        let args = [("name", n.as_str())];
                                        let layer: Arc<str> = n.as_str().into();
                                        // The classes of the map's layers of this name (a web layer
                                        // has none), read before a box changes the app.
                                        let classes: Vec<String> = frame_map
                                            .and_then(|name| app.session.project.maps.iter().find(|m| m.name.eq_ignore_ascii_case(name)))
                                            .into_iter()
                                            .flat_map(|m| &m.layers)
                                            .filter(|l| l.name.eq_ignore_ascii_case(n))
                                            .flat_map(class_row_labels)
                                            .collect();
                                        let mut entry = |ui: &mut Ui, class: Option<&str>, hint: &str, name: String| {
                                            let field = Field::Label { layer: layer.clone(), class: class.map(Arc::from) };
                                            let current = legend_text(&e.kind, n, class);
                                            drawn.insert(field.clone());
                                            let key = (li, id, field);
                                            ui.horizontal(|ui| {
                                                // Its caption, in a column of one width: a class's
                                                // always, as a box holding any text shows no hint.
                                                let column = vec2(ui.available_width() * CAPTION_WIDTH, ui.spacing().interact_size.y);
                                                ui.allocate_ui_with_layout(
                                                    column,
                                                    egui::Layout::left_to_right(egui::Align::Center),
                                                    |ui| {
                                                        ui.set_min_width(column.x);
                                                        ui.add(egui::Label::new(class.unwrap_or(tl!("Label"))).truncate());
                                                    },
                                                );
                                                if let Some(text) = label_box(app, ui, &key, &current, hint, &name) {
                                                    texts.push(field_change(&key.2, text));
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
                                    }
                                    labels.store(ui.ctx());
                                });
                            }
                        });
                });
                if let Some((a, b)) = swap {
                    let mut next: Vec<&String> = names.iter().collect();
                    next.swap(a, b);
                    // Those ordered but not listed stay ordered, after these.
                    next.extend(&unlisted);
                    change = Some(json!({"layerOrder": next}));
                }
                // The legend as it started: its texts for layers and classes stay.
                if (!layer_order.is_empty() || !kept.is_empty())
                    && ui.button(tl!("Reset")).on_hover_text(tl!("List every layer again in the map's order")).clicked()
                {
                    change = Some(json!({"exclude": [], "layerOrder": []}));
                }
            });
        }
        for change in texts.into_iter().chain(change) {
            update(app, change);
        }
    }
    super::super::save_hidden_labels(app, li, id, &drawn);
}
