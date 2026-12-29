//! Small samples of the archive's rules, not a feature sampled from a tile.

use super::{TileLayer, Value, rules_key, rustgis_tiles, tile_spec};
use crate::theme::{Tokens, regular};
use egui::{Color32, Id, Rect, Stroke, Ui, pos2, vec2};
use rustgis_tiles::style::{FeatureCtx, LayerKind, StyleLayer};
use std::{collections::HashMap, sync::Arc};

#[derive(Default)]
pub(crate) struct Swatch {
    fill: Option<(Color32, Option<Color32>)>,
    line: Option<Stroke>,
    point: Option<(Color32, Stroke)>,
    label: Option<Color32>,
    varies: bool,
    filtered: bool,
}

type Legend = Arc<HashMap<String, Swatch>>;

/// One entry per expanded tile slot. A change to the URL changes the default palette.
pub(crate) fn samples(ui: &Ui, index: usize, tile: &TileLayer, names: &[String]) -> Legend {
    let cache = Id::unique(("source_swatches", index));
    let key = rules_key(cache.with(&tile.url), names, tile);
    if let Some((old, legend)) = ui.data(|d| d.get_temp::<(Id, Legend)>(cache))
        && old == key
    {
        return legend;
    }
    let mut legend = HashMap::<String, Swatch>::new();
    if let Some(rules) = rustgis_tiles::source::editable_archive_layers(&tile_spec(tile), names) {
        for rule in &rules {
            let Some(name) = rule.get("source-layer").and_then(Value::as_str) else { continue };
            legend.entry(name.to_owned()).or_default().add(rule);
        }
    }
    let legend = Arc::new(legend);
    ui.data_mut(|d| d.insert_temp(cache, (key, legend.clone())));
    legend
}

/// Multiple colours for the same geometry have no single representative sample.
fn include<T: PartialEq>(sample: &mut Option<T>, value: T, varies: &mut bool) {
    if let Some(old) = sample {
        *varies |= *old != value;
    } else {
        *sample = Some(value);
    }
}

impl Swatch {
    fn add(&mut self, rule: &Value) {
        self.filtered |= rule.get("metadata").and_then(|v| v.get(rustgis_tiles::style::source_filter::MARK)).is_some();
        let Some(layer) = StyleLayer::parse(rule).filter(|l| l.visible) else { return };
        if rule.get("paint").and_then(Value::as_object).is_some_and(|p| {
            p.iter().any(|(k, v)| {
                k.ends_with("-pattern")
                    || ((k.ends_with("-color") || k.ends_with("-opacity") || k.ends_with("-width") || k == "circle-radius")
                        && (v.is_array() || v.is_object()))
            })
        }) {
            self.varies = true;
            return;
        }
        let f = FeatureCtx::zoom_only(0.0);
        let color = |rgba: Option<[u8; 4]>, opacity: f32| {
            let [r, g, b, a] = rgba.unwrap_or_default();
            Color32::from_rgba_unmultiplied(r, g, b, (f32::from(a) * opacity).round() as u8)
        };
        match layer.kind {
            LayerKind::Fill | LayerKind::FillExtrusion => {
                let alpha = layer.fill_opacity(&f);
                let outline = layer.fill_outline_color(&f).map(|c| color(Some(c), alpha));
                include(&mut self.fill, (color(layer.fill_color(&f), alpha), outline), &mut self.varies);
            }
            LayerKind::Line if layer.line_width(&f) > 0.0 => {
                let stroke = Stroke::new(layer.line_width(&f).clamp(1.0, 3.0), color(layer.line_color(&f), layer.line_opacity(&f)));
                include(&mut self.line, stroke, &mut self.varies);
            }
            // As the map: a point without a size, or a symbol without text, draws no sample.
            LayerKind::Circle if layer.circle_radius(&f) > 0.0 => {
                let alpha = layer.circle_opacity(&f);
                let stroke = Stroke::new(layer.circle_stroke_width(&f).min(2.0), color(layer.circle_stroke_color(&f), alpha));
                include(&mut self.point, (color(layer.circle_color(&f), alpha), stroke), &mut self.varies);
            }
            LayerKind::Symbol if layer.has_layout("text-field") => {
                include(&mut self.label, color(layer.text_color(&f), 1.0), &mut self.varies)
            }
            _ => {}
        }
    }

    pub(crate) fn show(&self, ui: &Ui, id: Id, rect: Rect, name: &str, t: &Tokens) {
        let p = ui.painter().with_clip_rect(rect);
        let mid = rect.center();
        if self.varies {
            p.text(mid, egui::Align2::CENTER_CENTER, "…", regular(14.0), t.text);
        } else {
            if let Some((fill, outline)) = self.fill {
                let stroke = outline.map_or(Stroke::NONE, |c| Stroke::new(1.0, c));
                p.rect(rect.shrink2(vec2(1.0, 2.0)), 2, fill, stroke, egui::StrokeKind::Inside);
            }
            if let Some(line) = self.line {
                p.line_segment([pos2(rect.left() + 2.0, mid.y + 4.0), pos2(rect.right() - 2.0, mid.y - 4.0)], line);
            }
            if let Some((fill, stroke)) = self.point {
                p.circle(mid, 4.0, fill, stroke);
            } else if let Some(color) = self.label
                && self.fill.is_none()
                && self.line.is_none()
            {
                p.text(mid, egui::Align2::CENTER_CENTER, "Aa", regular(11.5), color);
            }
        }
        if self.filtered {
            p.circle_filled(rect.right_bottom() - vec2(2.5, 2.5), 2.5, t.accent);
        }
        let r = ui.interact(rect, id, egui::Sense::hover());
        let mut label = crate::i18n::fmt("Legend: {name}", &[("name", name)]);
        if self.varies {
            label.push('\n');
            label.push_str(tl!("Varies"));
        }
        if self.filtered {
            label.push('\n');
            label.push_str(tl!("Attribute filter applied"));
        }
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, &label));
        r.on_hover_text(label);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn swatches_use_paint_and_opacity_without_guessing_expression_colours() {
        let mut s = Swatch::default();
        s.add(&json!({"type":"fill","paint":{"fill-color":"#d02010","fill-opacity":0.5}}));
        assert_eq!(s.fill, Some((Color32::from_rgba_unmultiplied(208, 32, 16, 128), None)));
        s.add(&json!({"type":"line","paint":{"line-color":"#00ff00","line-width":2}}));
        assert_eq!(s.line, Some(Stroke::new(2.0, Color32::GREEN)));
        assert!(!s.varies);
        s.add(&json!({"type":"circle","paint":{"circle-color":["get","colour"]}}));
        assert!(s.varies && s.point.is_none());
        let mut s = Swatch::default();
        for color in ["red", "blue"] {
            s.add(&json!({"type":"line","paint":{"line-color":color}}));
        }
        assert!(s.varies);
    }

    #[test]
    fn rules_that_draw_no_point_or_text_give_no_sample() {
        let mut s = Swatch::default();
        s.add(&json!({"type":"circle","paint":{"circle-radius":0,"circle-color":"red"}}));
        s.add(&json!({"type":"symbol","layout":{"icon-image":"dot"},"paint":{"text-color":"red"}}));
        assert!(s.point.is_none() && s.label.is_none() && !s.varies);
        s.add(&json!({"type":"circle","paint":{"circle-color":"red"}}));
        s.add(&json!({"type":"symbol","layout":{"text-field":["get","name"]},"paint":{"text-color":"blue"}}));
        assert_eq!((s.point.map(|p| p.0), s.label), (Some(Color32::RED), Some(Color32::BLUE)));
        assert!(!s.varies);
    }
}
