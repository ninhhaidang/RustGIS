//! A vector archive in the Format pane. Edit only the settled paint properties: other
//! rules (including labels), their order, zoom ranges, filters and expressions survive.

mod filter;
pub(super) mod legend;

use crate::RustGisApp;
use crate::widgets::{Dragged, one_step_per_press, rgba_button};
use egui::{Id, Ui};
use rustgis_engine::map::{Rgba, TileLayer};
use rustgis_engine::render::{rustgis_tiles, tile_source_layers, tile_spec};
use rustgis_tiles::style::source_filter;
use serde_json::{Value, json};
use std::sync::Arc;

/// One bounded style, not the archive or any tiles. Undo, reload and commands can all
/// change the source list or look without going through the pane.
#[derive(Clone)]
struct Rules {
    key: Id,
    layers: Arc<Vec<Value>>,
    /// Names the number boxes: kept over the pane's own edits, so the keyboard focus stays, and
    /// new for a style that came any other way, so a drag begun on the old one isn't saved in it.
    boxes: Id,
}

/// What a tile layer's rules are read from.
fn rules_key(id: Id, names: &[String], tile: &TileLayer) -> Id {
    id.with((names, &tile.layers, &tile.style_layers))
}

/// When the selected layer is a vector archive, show its source layers instead of a
/// graphic. Fall back while the archive header is on its way.
pub(super) fn show(app: &mut RustGisApp, ui: &mut Ui) -> bool {
    let Some(i) = app.session.selected_tile() else { return false };
    let map = app.session.map();
    let Some(tile) = map.tiles.get(i) else { return false };
    let Some(names) = tile_source_layers(tile).filter(|n| !n.is_empty()) else { return false };
    let id = Id::unique(("tile_format", map.instance_id(), i, &tile.url));
    let key = rules_key(id, &names, tile);
    let cache = Id::unique("tile_format_rules");
    let rules = match ui.data(|d| d.get_temp::<Rules>(cache)).filter(|r| r.key == key) {
        Some(r) => r,
        None => {
            let Some(layers) = rustgis_tiles::source::editable_archive_layers(&tile_spec(tile), &names) else {
                ui.label(tl!("The archive's style couldn't be read."));
                return true;
            };
            let rules = Rules { key, layers: Arc::new(layers), boxes: key };
            ui.data_mut(|d| d.insert_temp(cache, rules.clone()));
            rules
        }
    };
    ui.strong(&tile.name);
    let caption = ui.label(tl!("Source layer"));
    let mut selected =
        ui.data(|d| d.get_temp::<String>(id)).filter(|n| names.contains(n)).unwrap_or_else(|| names.first().cloned().unwrap_or_default());
    egui::ComboBox::from_id_salt(id)
        .selected_text(&selected)
        .width(ui.available_width())
        .truncate()
        .show_ui(ui, |ui| {
            for name in &names {
                if ui.selectable_label(name == &selected, name).clicked() {
                    selected.clone_from(name);
                    ui.data_mut(|d| d.insert_temp(id, selected.clone()));
                }
            }
        })
        .response
        .labelled_by(caption.id);
    if tile.hidden_layers.contains(&selected) {
        ui.weak(tl!("Switched off in Layers"));
    }
    let mut edited = None;
    let mut reset = false;
    let mut picked = None;
    ui.add_enabled_ui(!crate::reading_a_project(app), |ui| {
        let source = id.with(("filter", &selected));
        // Check the filters (including depth) once per selected style, not per frame.
        let filter_key = rules.key.with(&selected);
        let filter_cache = Id::unique("tile_attribute_filter");
        type Filter = (Id, bool, Option<Option<source_filter::Condition>>);
        let current = ui.data(|d| d.get_temp::<Arc<Filter>>(filter_cache)).filter(|f| f.0 == filter_key).unwrap_or_else(|| {
            let has_rules = rules.layers.iter().any(|r| r.get("source-layer").and_then(Value::as_str) == Some(&selected));
            let value = Arc::new((filter_key, has_rules, source_filter::current(&rules.layers, &selected)));
            ui.data_mut(|d| d.insert_temp(filter_cache, value.clone()));
            value
        });
        let (_, has_rules, current) = current.as_ref();
        if let Some(condition) = current {
            if let Some(edit) = filter::show(ui, source, condition.as_ref()) {
                let mut layers = rules.layers.as_ref().clone();
                let next = match &edit {
                    filter::Edit::Apply(c) => Some(c),
                    filter::Edit::Clear => None,
                };
                if source_filter::set(&mut layers, &selected, next) {
                    edited = Some(layers);
                }
            }
        } else if *has_rules {
            ui.label(tl!("These rules have incompatible filters or metadata. Edit the style directly."));
        }
        let mut missing = vec![("fill", tl!("Add fill")), ("line", tl!("Add stroke")), ("circle", tl!("Add points"))];
        for (index, rule) in
            rules.layers.iter().enumerate().filter(|(_, l)| l.get("source-layer").and_then(Value::as_str) == Some(&selected))
        {
            let Some(kind) = rule.get("type").and_then(Value::as_str) else { continue };
            let heading = match kind {
                "fill" | "fill-extrusion" => tl!("Polygons"),
                "line" => tl!("Lines and outlines"),
                "circle" => tl!("Points"),
                _ => continue,
            };
            missing.retain(|(k, _)| *k != kind && !(kind == "fill-extrusion" && *k == "fill"));
            ui.separator();
            ui.strong(heading);
            if let Some(name) = rule.get("id").and_then(Value::as_str) {
                ui.weak(name);
            }
            if rule.get("paint").is_some_and(|p| !p.is_object()) {
                ui.label(tl!("This rule's paint is not an object."));
                continue;
            }
            let row = id.with((&selected, index));
            let mut form = Paint { boxes: rules.boxes.with((&selected, index)), rule, changes: Vec::new(), picked: None };
            egui::Grid::new(row).num_columns(2).spacing(egui::vec2(12.0, 6.0)).show(ui, |ui| form.fields(ui, kind));
            // A click can commit a typed number as well as the control it hits,
            // even in another rule. Save them together in the same undo step.
            if !form.changes.is_empty() {
                let layers = edited.get_or_insert_with(|| rules.layers.as_ref().clone());
                if let Some(layer) = layers.get_mut(index).and_then(Value::as_object_mut)
                    && let Some(paint) = layer.entry("paint").or_insert_with(|| json!({})).as_object_mut()
                {
                    for (property, value) in form.changes {
                        paint.insert(property.into(), value);
                    }
                    if form.picked.is_some() {
                        picked = form.picked;
                    }
                }
            }
        }
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            for (kind, label) in missing {
                if ui.add_enabled(!*has_rules || current.is_some(), egui::Button::new(label)).clicked() {
                    let layers = edited.get_or_insert_with(|| rules.layers.as_ref().clone());
                    let ids = layers.iter().filter_map(|l| l.get("id")?.as_str()).collect::<std::collections::HashSet<_>>();
                    let name = (0..=ids.len()).map(|n| format!("shape-{n}")).find(|n| !ids.contains(n.as_str()));
                    let mut rule = json!({"id":name,"source-layer":selected,"type":kind});
                    if let Some(Some(c)) = current.as_ref() {
                        source_filter::set(std::slice::from_mut(&mut rule), &selected, Some(c));
                    }
                    layers.push(rule);
                }
            }
        });
        reset = ui
            .add_enabled(!tile.style_layers.is_empty(), egui::Button::new(tl!("Reset archive style")))
            .on_hover_text(tl!("Remove the custom style for all source layers, keeping their visibility."))
            .clicked();
    });
    if reset || edited.is_some() {
        if let Some(r) = picked {
            one_step_per_press(app, &r);
        }
        let mut params = json!({"index": i});
        params["styleLayers"] = if reset { Value::Null } else { edited.map_or(Value::Null, Value::Array) };
        // A refusal (a style past the size a project keeps) is said by the command.
        let ran = app.run("map.setTiles", params).is_ok();
        if let (true, false, Some(tile)) = (ran, reset, app.session.map().tiles.get(i))
            && let Ok(layers) = serde_json::from_str(&tile.style_layers)
        {
            let rules = Rules { key: rules_key(id, &names, tile), layers: Arc::new(layers), boxes: rules.boxes };
            ui.data_mut(|d| d.insert_temp(cache, rules));
        }
    }
    true
}

/// Only a settled edit replaces a property. A data-driven value has no single colour
/// or number to display: mark it rather than implying the fallback is its current value.
struct Paint<'a> {
    boxes: Id,
    rule: &'a Value,
    changes: Vec<(&'static str, Value)>,
    picked: Option<egui::Response>,
}

impl Paint<'_> {
    fn fields(&mut self, ui: &mut Ui, kind: &str) {
        match kind {
            "fill" => {
                self.color(ui, tl!("Fill"), "fill-color");
                self.color(ui, tl!("Outline"), "fill-outline-color");
                self.opacity(ui, "fill-opacity");
            }
            "fill-extrusion" => {
                self.color(ui, tl!("Fill"), "fill-extrusion-color");
                self.opacity(ui, "fill-extrusion-opacity");
            }
            "line" => {
                self.color(ui, tl!("Stroke"), "line-color");
                self.number(ui, tl!("Width"), "line-width", 1.0, 512.0, 1.0);
                self.opacity(ui, "line-opacity");
            }
            "circle" => {
                self.color(ui, tl!("Fill"), "circle-color");
                self.number(ui, tl!("Point size"), "circle-radius", 5.0, 512.0, 2.0);
                self.color(ui, tl!("Stroke"), "circle-stroke-color");
                self.number(ui, tl!("Width"), "circle-stroke-width", 0.0, 64.0, 1.0);
                self.opacity(ui, "circle-opacity");
            }
            _ => {}
        }
    }

    fn color(&mut self, ui: &mut Ui, label: &str, key: &'static str) {
        let value = self.rule.get("paint").and_then(|p| p.get(key));
        let color = value.and_then(Value::as_str).and_then(rustgis_tiles::style::parse_color).map(Rgba);
        let caption = ui.label(label);
        ui.horizontal(|ui| {
            let shown = color.unwrap_or(Rgba::rgb(0, 0, 0));
            let (response, picked) = rgba_button(ui, shown);
            let response = response.labelled_by(caption.id);
            if let Some(c) = picked {
                self.changes.push((key, json!(c.hex())));
                self.picked = Some(response);
            }
            if let Some(c) = color {
                ui.weak(c.hex());
            } else if value.is_some() || matches!(key, "fill-outline-color" | "circle-stroke-color") {
                ui.weak(if value.is_some() { tl!("Varies") } else { tl!("None") });
                if use_fixed(ui) {
                    self.changes.push((key, json!(shown.hex())));
                }
            }
        });
        ui.end_row();
    }

    fn opacity(&mut self, ui: &mut Ui, key: &'static str) {
        self.number(ui, tl!("Opacity"), key, 1.0, 100.0, 100.0);
    }

    fn number(&mut self, ui: &mut Ui, label: &str, key: &'static str, default: f64, max: f64, scale: f64) {
        let value = self.rule.get("paint").and_then(|p| p.get(key));
        let mut number = value.and_then(Value::as_f64).unwrap_or(default) * scale;
        let caption = ui.label(label);
        let boxed = self.boxes.with(key);
        ui.push_id(boxed, |ui| {
            ui.horizontal(|ui| {
                let saved = number;
                let drag = Dragged::lend(ui, boxed, &mut number);
                let percent = key.ends_with("-opacity");
                let suffix = if percent { "%" } else { " px" };
                // Keep precise sizes, but don't show round-off from multiplying opacity by 100.
                let shown = |n: f64| if percent { egui::emath::format_with_decimals_in_range(n, 0..=6) } else { n.to_string() };
                let response = ui
                    .add(
                        egui::DragValue::new(&mut number)
                            .update_while_editing(false)
                            .speed(0.25)
                            .range(0.0..=max)
                            .clamp_existing_to_range(false)
                            // Blur parses and clamps even untouched text. Leave the saved
                            // value alone, including widths beyond the editor's range.
                            .custom_formatter(|n, _| shown(n))
                            .custom_parser(|s| {
                                let s = s.trim();
                                if s == shown(saved) { None } else { s.parse::<f64>().ok().filter(|n| n.is_finite()) }
                            })
                            .suffix(suffix),
                    )
                    .labelled_by(caption.id);
                response.widget_info(|| egui::WidgetInfo { label: Some(label.to_string()), ..egui::WidgetInfo::drag_value(true, number) });
                let changed = drag.settled(ui, &response, &mut number) && number != saved;
                let replace = if value.is_some_and(|v| !v.is_number()) {
                    ui.weak(tl!("Varies"));
                    use_fixed(ui)
                } else {
                    false
                };
                if changed || replace {
                    self.changes.push((key, json!(number / scale)));
                }
            });
        });
        ui.end_row();
    }
}

fn use_fixed(ui: &mut Ui) -> bool {
    ui.small_button(tl!("Use value")).on_hover_text(tl!("Set this property to the fixed value shown.")).clicked()
}
