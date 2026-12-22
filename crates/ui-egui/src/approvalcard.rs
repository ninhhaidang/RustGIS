//! Shared presentation of frozen engine reviews; display data never grants approval.

use egui::{RichText, Ui};
use rustgis_engine::{Registry, policy::Review};

/// The SQL a request runs, with the command that runs it, from the sanitized steps it asks about.
fn sql(review: &Review) -> Vec<(String, String)> {
    let query = |step: &String| {
        let (id, params) = step.split_once(' ').filter(|(id, _)| matches!(*id, "sql.query" | "layer.addSql"))?;
        let params: serde_json::Value = serde_json::from_str(params).ok()?;
        Some((id.to_string(), params.get("sql")?.as_str()?.to_string()))
    };
    review.steps.iter().filter_map(query).collect()
}

/// Registry labels name operations without interpreting the request's script or parameters.
fn operation(registry: &Registry, id: &str) -> String {
    registry.get(id).map_or_else(|| id.to_string(), |spec| tl_raw!(spec.label).to_string())
}

/// Shows consequences first and keeps the complete sanitized vehicle under Details.
/// Callers bound the scroll area and keep their existing approval controls outside it.
pub(crate) fn show(ui: &mut Ui, registry: &Registry, review: &Review) {
    ui.push_id((&review.what, &review.steps, &review.defaults, &review.lines), |ui| {
        let queries = sql(review);
        let mut operations = Vec::new();
        let asked = review.details.iter().map(|d| &d.operation).chain(review.lines.iter().map(|(_, id)| id)).cloned();
        for id in asked.chain(queries.iter().map(|(id, _)| id.clone())) {
            if !id.is_empty() && !operations.contains(&id) {
                operations.push(id);
            }
        }
        let actions = if operations.is_empty() {
            tl_raw!("Review this request").to_string()
        } else {
            operations.iter().map(|id| operation(registry, id)).collect::<Vec<_>>().join(", ")
        };
        let title = match review.edits {
            0 => crate::i18n::fmt("{actions}", &[("actions", &actions)]),
            1 => crate::i18n::fmt("{actions} · 1 project edit", &[("actions", &actions)]),
            count => crate::i18n::fmt("{actions} · {count} project edits", &[("actions", &actions), ("count", &count.to_string())]),
        };
        ui.add(egui::Label::new(RichText::new(title).strong()).wrap());
        // What a query does is its text, so it isn't left under Details.
        for (_, query) in &queries {
            ui.add(egui::Label::new(RichText::new(query).monospace().small()).wrap().selectable(true));
        }
        // Secrets are left out of what is shown (a CREATE SECRET's options, a key): said, so the
        // text isn't taken for the whole query.
        if review.secrets_hidden {
            ui.label(RichText::new(tl!("Secret values are hidden here, but the request runs with them.")).small().italics());
        }
        // These are starting defaults, not an exhaustive target list for a composite request.
        if let Some((active, selected)) = &review.defaults {
            ui.add(
                egui::Label::new(crate::i18n::fmt(
                    "Starting active layer: {active}; selected layers: [{selected}]",
                    &[("active", &active.clone().unwrap_or_else(|| tl_raw!("(none)").to_string())), ("selected", &selected.join(", "))],
                ))
                .wrap(),
            );
        }
        ui.add(egui::Label::new(RichText::new(reason(review)).small()).wrap());
        for word in &review.words {
            ui.add(egui::Label::new(RichText::new(explained(word)).small()).wrap());
        }
        for detail in &review.details {
            let name = operation(registry, &detail.operation);
            if !detail.targets.is_empty() {
                ui.add(
                    egui::Label::new(crate::i18n::fmt(
                        "Target details ({operation}): {targets}",
                        &[("operation", &name), ("targets", &detail.targets.join(", "))],
                    ))
                    .wrap(),
                );
            }
            if !detail.places.is_empty() {
                ui.add(
                    egui::Label::new(crate::i18n::fmt(
                        "Destinations ({operation}): {places}",
                        &[("operation", &name), ("places", &detail.places.join(", "))],
                    ))
                    .wrap(),
                );
            }
        }
        egui::CollapsingHeader::new(tl!("Details")).default_open(false).show(ui, |ui| {
            ui.label(tl!("Exact request"));
            ui.add(egui::Label::new(RichText::new(&review.what).monospace().small()).wrap().selectable(true));
            // Direct commands repeat their vehicle as an asking step; show it only once.
            let steps = review.steps.iter().filter(|step| *step != &review.what).collect::<Vec<_>>();
            if !steps.is_empty() {
                ui.label(tl!("Steps needing access"));
                for step in steps {
                    ui.add(egui::Label::new(RichText::new(step).monospace().small()).wrap().selectable(true));
                }
            }
        });
    });
}

/// One of the engine's explanations, translated.
fn explained((template, fields): &rustgis_engine::policy::Explanation) -> String {
    let fields = fields.iter().map(|(k, v)| (*k, v.as_str())).collect::<Vec<_>>();
    crate::i18n::fmt(template, &fields)
}

/// Translates the engine's reason and script locations without parsing the displayed vehicle.
fn reason(review: &Review) -> String {
    let reason = explained(&review.explanation);
    if review.lines.is_empty() {
        return reason;
    }
    let steps = review
        .lines
        .iter()
        .map(|(line, command)| crate::i18n::fmt("line {line} ({command})", &[("line", &line.to_string()), ("command", command)]))
        .collect::<Vec<_>>()
        .join("; ");
    crate::i18n::fmt("{steps}: {reason}", &[("steps", &steps), ("reason", &reason)])
}

/// A bounded approval card shared by agent windows, the connected relay and the file bridge.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn agent_request(ui: &mut Ui, registry: &Registry, reviews: &[Review], waiting: usize) -> Option<bool> {
    ui.label(RichText::new(tl!("Allow this agent's RustGIS action?")).strong());
    if waiting > 1 {
        ui.label(crate::i18n::fmt("{count} requests waiting", &[("count", &waiting.to_string())]));
    }
    egui::ScrollArea::vertical().max_height(160.0).show(ui, |ui| {
        for (index, review) in reviews.iter().enumerate() {
            ui.push_id(index, |ui| {
                // Several reviews on one card are told apart by their number.
                if reviews.len() > 1 {
                    ui.separator();
                    let (current, count) = ((index + 1).to_string(), reviews.len().to_string());
                    ui.label(crate::i18n::fmt("Request {current} of {count}", &[("current", &current), ("count", &count)]));
                }
                show(ui, registry, review);
            });
        }
    });
    ui.horizontal_wrapped(|ui| {
        let allow = ui.button(tl!("Allow")).clicked();
        let decline = ui.button(tl!("Decline")).clicked();
        if allow { Some(true) } else { decline.then_some(false) }
    })
    .inner
}
