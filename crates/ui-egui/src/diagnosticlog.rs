//! What needs attention in the project now, and the session's troubleshooting history.

use std::collections::HashMap;

use egui::{RichText, Ui};
use rustgis_engine::Session;
use rustgis_engine::attention::{self, SourceAction};
use rustgis_engine::data::diagnostics::{Filter, NetworkKind, Record, Severity};
use rustgis_engine::data::error::ErrorCode;
use rustgis_engine::data::loss::LossKind;
use serde_json::json;

use crate::{RustGisApp, theme::Tokens};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tab {
    NeedsAttention,
    History,
}

enum SourceState {
    Open { file: Option<String>, table: Option<String> },
    LocationUpdated,
    ReadableAgain,
}

/// Remembers what changed for the attention rows the UI has seen. Identity follows the layer through
/// selection and map changes, and distinguishes a removed layer from another reusing its id.
#[derive(Default)]
pub(crate) struct Resolved {
    project: u64,
    by_layer: HashMap<u64, SourceState>,
}

impl Resolved {
    /// Called by the status bar even with the pane closed. The count comes from current state,
    /// and a layer removed from the project never appears as repaired. A pending reader
    /// may clear an error before delivering data, so resolution also checks that it opened.
    pub(crate) fn observe(&mut self, session: &Session) -> usize {
        if self.project != session.opened {
            self.project = session.opened;
            self.by_layer.clear();
        }
        let mut open = 0;
        for layer in session.project.maps.iter().flat_map(|map| &map.layers) {
            let instance = layer.instance_id();
            if attention::has_source_error(layer) {
                open += 1;
                let state = self.by_layer.entry(instance).or_insert(SourceState::ReadableAgain);
                if !matches!(state, SourceState::Open { file, table }
                    if file.as_deref() == layer.linked_file() && table.as_deref() == layer.linked_table())
                {
                    *state =
                        SourceState::Open { file: layer.linked_file().map(String::from), table: layer.linked_table().map(String::from) };
                }
            } else if layer.source.as_ref().is_none_or(|source| source.is_open())
                && layer.raster.as_ref().is_none_or(|raster| raster.data.is_some())
                && let Some(state) = self.by_layer.get_mut(&instance)
                && let SourceState::Open { file, table } = state
            {
                *state = if file.as_deref() != layer.linked_file() || table.as_deref() != layer.linked_table() {
                    SourceState::LocationUpdated
                } else {
                    SourceState::ReadableAgain
                };
            }
        }
        open
    }
}

fn tab_label(count: usize) -> String {
    crate::i18n::fmt("Needs attention ({count})", &[("count", &count.to_string())])
}

/// The status-bar badge's words for `count` rows.
pub(crate) fn badge_label(count: usize) -> String {
    if count == 1 {
        tl!("1 needs attention").to_string()
    } else {
        crate::i18n::fmt("{count} need attention", &[("count", &count.to_string())])
    }
}

pub(crate) fn show(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    let count = attention::sources(&app.session.project).count();
    // First opened with nothing to attend to, the pane shows what it has: History.
    let tab = app.ui.messages_tab.get_or_insert(if count > 0 { Tab::NeedsAttention } else { Tab::History });
    egui::Frame::NONE.inner_margin(egui::Margin::symmetric(12, 4)).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(tab, Tab::NeedsAttention, tab_label(count));
            ui.selectable_value(tab, Tab::History, tl!("History"));
        });
    });
    let tab = *tab;
    ui.separator();
    match tab {
        Tab::NeedsAttention => needs_attention(app, ui, t, count),
        Tab::History => history(app, ui, t),
    }
}

fn needs_attention(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens, count: usize) {
    use crate::i18n::fmt;

    let project = &app.session.project;
    let mut selected = None;
    let mut open_url = None;
    egui::ScrollArea::vertical().id_salt("attention_rows").auto_shrink([false, false]).show(ui, |ui| {
        egui::Frame::NONE.inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
            if count == 0 {
                ui.label(tl!("Nothing needs attention in this project."));
            }
            for row in attention::sources(project) {
                ui.push_id((row.map.instance_id(), row.layer.instance_id()), |ui| {
                    let heading = if project.maps.len() > 1 {
                        fmt("Couldn't read {layer} in {map}.", &[("layer", &row.layer.name), ("map", &row.map.name)])
                    } else {
                        fmt("Couldn't read {layer}.", &[("layer", &row.layer.name)])
                    };
                    ui.label(RichText::new(heading).strong());
                    let diagnostic = row.diagnostic();
                    let cause = ui.label(diagnostic.translated_cause(fmt));
                    if let Some(path) = &diagnostic.path {
                        cause.on_hover_text(crate::i18n::shaped(path));
                    }
                    // What to do leads into the buttons: the cause's code says it more specifically
                    // than the kind does. Learn more opens the guide entry for that advice.
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(crate::i18n::t(diagnostic.action)).color(t.text_dim));
                        // Kept whole: it moves to the next line rather than breaking in two.
                        ui.scope(|ui| {
                            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                            if ui.link(tl!("Learn more")).on_hover_text(&diagnostic.guide).clicked() {
                                open_url = Some(diagnostic.guide.clone());
                            }
                        });
                    });
                    ui.horizontal_wrapped(|ui| {
                        for action in row.actions() {
                            let response = match action {
                                SourceAction::Locate(_) => ui
                                    .add_enabled(!cfg!(target_arch = "wasm32"), egui::Button::new(tl!("Repair Data Source…")))
                                    .on_disabled_hover_text(tl!("Add the file again with Add Data in the browser.")),
                                SourceAction::Select(_) => ui.button(tl!("Select layer")),
                            };
                            if response.clicked() {
                                selected = Some((row.map.instance_id(), row.map.name.clone(), action));
                            }
                        }
                    });
                    // Details holds only exact text: the code, the full path and the system's words.
                    egui::CollapsingHeader::new(tl!("Details")).show(ui, |ui| {
                        if let Some(code) = diagnostic.error_code {
                            ui.label(fmt("Error code: {code}", &[("code", code.spec().id)]));
                        }
                        if let Some(path) = &diagnostic.path {
                            ui.label(fmt("Source: {path}", &[("path", path)]));
                        }
                        if let Some(error) = &diagnostic.error {
                            ui.label(crate::i18n::shaped(error));
                        }
                    });
                });
                ui.separator();
            }
            let resolved: Vec<_> = project
                .maps
                .iter()
                .flat_map(|map| &map.layers)
                .filter_map(|layer| {
                    let cause = match app.ui.resolved_attention.by_layer.get(&layer.instance_id())? {
                        SourceState::LocationUpdated => tl!("Fixed by updating the source location."),
                        SourceState::ReadableAgain => tl!("A later read succeeded."),
                        SourceState::Open { .. } => return None,
                    };
                    (!attention::has_source_error(layer)).then_some((&layer.name, cause))
                })
                .collect();
            if !resolved.is_empty() {
                let label = crate::i18n::fmt("Resolved ({count})", &[("count", &resolved.len().to_string())]);
                egui::CollapsingHeader::new(label).id_salt("resolved_attention").show(ui, |ui| {
                    for (name, cause) in resolved {
                        ui.label(RichText::new(crate::i18n::shaped(name)).strong());
                        ui.label(RichText::new(cause).color(t.text_dim));
                    }
                });
            }
        });
    });
    if open_url.is_some() {
        app.ui.open_url = open_url;
    }
    if let Some((map, name, action)) = selected {
        if app.session.map().instance_id() != map {
            // `map.activate` takes the first map of a name, and a project file can hold two: say so
            // rather than bring the other one into view.
            let first = app.session.project.maps.iter().find(|m| m.name.eq_ignore_ascii_case(&name)).map(|m| m.instance_id());
            if first != Some(map) {
                let text = crate::i18n::fmt("Two maps are named {map}. Rename one of them, then try again.", &[("map", &name)]);
                app.session.notify(text, true);
                return;
            }
            if app.run("map.activate", json!({"name": name})).is_err() {
                return;
            }
        }
        let mut params = action.params();
        match action {
            SourceAction::Locate(_) => {
                params["name"] = json!("repairSource");
                let _ = app.run("ui.dialog", params);
            }
            SourceAction::Select(id) => {
                // A layer the Layers filter hides stops being the active one on the next frame.
                crate::panes::reveal_in_filter(app, id);
                let _ = app.run(action.command(), params);
            }
        }
    }
}

/// The History tab: its filters, Copy diagnostics and Clear, then the entries, newest first.
fn history(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    // Background requests may finish without another UI action (including HEAD probes).
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
    let generation = app.session.diagnostics.generation();
    let mut records = match app.ui.diagnostic_snapshot.take() {
        Some((at, records)) if at == generation => records,
        _ => app.session.diagnostics.records(),
    };
    egui::Frame::NONE.inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
        ui.label(
            RichText::new(tl!("Messages and failed requests from this session. Oldest entries are discarded when the history is full."))
                .small()
                .color(t.text_dim),
        );
        ui.horizontal_wrapped(|ui| {
            // Literal labels, so each is found and translated with the interface's other strings.
            for (filter, label) in [
                (Filter::All, tl_raw!("All")),
                (Filter::Errors, tl_raw!("Errors")),
                (Filter::Warnings, tl_raw!("Warnings")),
                (Filter::Info, tl_raw!("Info")),
                (Filter::Network, tl_raw!("Network failures")),
                (Filter::Losses, tl_raw!("Data losses")),
            ] {
                let count = records.iter().filter(|r| filter.matches(r)).count();
                let text = crate::i18n::fmt("{label} ({count})", &[("label", label), ("count", &count.to_string())]);
                ui.selectable_value(&mut app.ui.diagnostic_filter, filter, text);
            }
        });
        ui.horizontal_wrapped(|ui| {
            let any = records.iter().any(|r| app.ui.diagnostic_filter.matches(r));
            if ui
                .add_enabled(any, egui::Button::new(tl!("Copy diagnostics")))
                .on_hover_text(tl!("Copy the filtered history, including technical details"))
                .clicked()
            {
                ui.ctx().copy_text(app.session.diagnostics.report(app.ui.diagnostic_filter));
            }
            if ui
                .button(tl!("Report a Problem"))
                .on_hover_text(tl!("See the diagnostics a bug report needs, then copy them or open a bug report on GitHub"))
                .clicked()
            {
                app.open_problem_report();
            }
            if ui
                .add_enabled(!records.is_empty(), egui::Button::new(tl!("Clear")))
                .on_hover_text(tl!("Clear all diagnostic history for this session"))
                .clicked()
            {
                app.session.diagnostics.clear();
                app.ui.diagnostic_filter = Filter::All;
                records.clear();
            }
        });
    });
    ui.separator();
    egui::ScrollArea::vertical().id_salt("diagnostic_log_entries").auto_shrink([false, false]).show(ui, |ui| {
        egui::Frame::NONE.inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
            let filter = app.ui.diagnostic_filter;
            let shown: Vec<&Record> = records.iter().rev().filter(|r| filter.matches(r)).collect();
            // The messages of one command run, newest first, under that run's heading, wherever a
            // message no run said (a network failure) falls among them.
            let mut groups: Vec<Vec<&Record>> = Vec::new();
            let mut at: std::collections::HashMap<u64, usize> = std::collections::HashMap::new();
            for &record in &shown {
                match record.run.as_ref().and_then(|run| at.get(&run.id).copied()) {
                    Some(i) => {
                        if let Some(group) = groups.get_mut(i) {
                            group.push(record);
                        }
                    }
                    None => {
                        if let Some(run) = &record.run {
                            at.insert(run.id, groups.len());
                        }
                        groups.push(vec![record]);
                    }
                }
            }
            for group in &groups {
                let Some(first) = group.first() else { continue };
                ui.push_id(first.id, |ui| {
                    if first.run.is_some() {
                        run_heading(ui, app, first, t);
                    }
                    for record in group {
                        ui.push_id(record.id, |ui| entry(ui, record, t, first.run.is_none(), &mut app.ui.open_url));
                    }
                });
                ui.separator();
            }
            let shown = !shown.is_empty();
            if !shown {
                ui.label(tl!("No diagnostic entries match this filter."));
            }
        });
    });
    app.ui.diagnostic_snapshot = Some((generation, records));
}

/// A command run's heading over the messages it said: the command by name, what it worked on and
/// when, with Undo to before it while the history still reaches that state.
fn run_heading(ui: &mut Ui, app: &mut RustGisApp, record: &Record, t: &Tokens) {
    let Some(run) = &record.run else { return };
    // The command that started the run, whichever step said the message.
    let name = app.session.registry.get(run.command.as_str()).map_or(run.command.as_str(), |spec| crate::i18n::t(spec.label));
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(name).strong());
        if let Some(target) = &run.target {
            ui.label(RichText::new(crate::i18n::fmt("on {target}", &[("target", target.as_str())])).color(t.text_dim));
        }
    });
    // Only a run that changed the project, whose change is still a step of its own in the history.
    let steps = run.after.filter(|after| *after != run.before).and_then(|after| app.session.undo_steps_back_past(run.before, after));
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(time(record.timestamp_ms)).small().monospace().color(t.text_dim));
        if let Some(steps) = steps {
            let hover = match steps {
                1 => tl!("Takes back this command's changes").to_string(),
                2 => tl!("Takes back this command's changes and those of the command after it").to_string(),
                _ => crate::i18n::fmt(
                    "Takes back this command's changes and those of the {n} commands after it",
                    &[("n", &(steps - 1).to_string())],
                ),
            };
            // One history jump at a time: Undo History's own, or another message's.
            let free = app.ui.history_jump.is_none();
            if ui.add_enabled(free, egui::Button::new(tl!("Undo to before this")).small()).on_hover_text(hover).clicked() {
                app.ui.history_jump = Some(crate::chrome::HistoryJump::undo(app.session.history_position(), steps));
                ui.ctx().request_repaint();
            }
        }
    });
}

/// One history entry: severity and code, a readable message and recovery, with the original
/// diagnostic available in Technical details. A message no command said
/// shows its time and source itself (`standalone`).
fn entry(ui: &mut Ui, record: &Record, t: &Tokens, standalone: bool, open_url: &mut Option<String>) {
    // Literal labels, so each is found and translated with the interface's other strings.
    let (severity, color) = match record.severity {
        Severity::Error => (tl!("Error"), t.red),
        Severity::Warning => (tl!("Warning"), t.amber),
        Severity::Info => (tl!("Info"), t.accent_text),
    };
    let DisplayMessage { code: error_code, primary: message, context } =
        display_message(record.severity, record.loss.is_some(), &record.message);
    ui.horizontal_wrapped(|ui| {
        if standalone {
            ui.label(RichText::new(time(record.timestamp_ms)).small().monospace().color(t.text_dim));
        }
        ui.label(RichText::new(severity).small().strong().color(color));
        if let Some(code) = record.loss {
            // The code is an identifier, never translated: scripts and the guide match on it.
            ui.label(RichText::new(format!("[{}]", code.spec().id)).small().monospace().color(color));
            let kind = match code.spec().kind {
                LossKind::Dropped => tl!("data left out"),
                LossKind::Changed => tl!("data changed"),
                LossKind::Approximated => tl!("data approximated"),
                LossKind::Assumed => tl!("something assumed"),
            };
            ui.label(RichText::new(kind).small().color(t.text_dim));
        }
        if let Some(code) = error_code {
            ui.label(RichText::new(format!("[{}]", code.spec().id)).small().monospace().color(color));
        }
        if standalone {
            // A source is a command id (kept as written) or one of the history's own words.
            let source = match record.source.as_str() {
                "Application" => tl!("Application"),
                "Network" => tl!("Network"),
                "Plugin" => tl!("Plugin"),
                command => command,
            };
            ui.label(RichText::new(source).small().color(t.text_dim));
        }
    });
    let summary_is_message = error_code.is_some_and(shows_catalog_summary);
    let message = if summary_is_message { crate::i18n::t(message) } else { message };
    ui.add(egui::Label::new(crate::i18n::shaped(message)).wrap().selectable(true));
    let explanation = record
        .loss
        .map(|code| {
            let spec = code.spec();
            (spec.meaning, spec.action, code.doc_url())
        })
        .or_else(|| {
            (record.severity == Severity::Error)
                .then(|| rustgis_engine::data::error::ErrorCode::from_message(&record.message))
                .flatten()
                .map(|code| {
                    let spec = code.spec();
                    (spec.meaning, spec.action, code.doc_url())
                })
        });
    if let Some((meaning, action, url)) = explanation {
        // What the code means and what to do, in a quiet inset under the message.
        egui::Frame::NONE
            .fill(t.pane_header)
            .stroke(egui::Stroke::new(1.0, t.border))
            .corner_radius(egui::CornerRadius::same(4))
            .inner_margin(egui::Margin::symmetric(8, 6))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                for (show, heading, text) in [
                    (!summary_is_message, tl!("What happened"), crate::i18n::t(meaning)),
                    (true, tl!("What to do"), crate::i18n::t(action)),
                ] {
                    if !show {
                        continue;
                    }
                    ui.label(RichText::new(heading).small().strong().color(t.text_dim));
                    ui.add(egui::Label::new(RichText::new(text).small()).wrap());
                    ui.add_space(4.0);
                }
                if ui.link(RichText::new(tl!("More in the guide")).small()).on_hover_text(&url).clicked() {
                    *open_url = Some(url);
                }
            });
    }
    if context.is_some() || !record.details.is_empty() || record.network.is_some() {
        egui::CollapsingHeader::new(tl!("Technical details")).show(ui, |ui| {
            if let Some(context) = context {
                ui.add(egui::Label::new(crate::i18n::shaped(context)).wrap().selectable(true));
            }
            if let Some(network) = &record.network {
                let kind = match network.kind {
                    NetworkKind::Http => tl!("HTTP failure"),
                    NetworkKind::Connection => tl!("Connection failure"),
                    NetworkKind::Timeout => tl!("Timeout"),
                    NetworkKind::Other => tl!("Request failure"),
                };
                ui.label(kind);
                ui.add(
                    egui::Label::new(RichText::new(format!("{} {}", network.method, network.url)).monospace().small())
                        .wrap()
                        .selectable(true),
                );
                if let Some(status) = network.status {
                    ui.label(crate::i18n::fmt("HTTP status: {status}", &[("status", &status.to_string())]));
                }
                if let Some(duration) = network.duration_ms {
                    ui.label(crate::i18n::fmt("Duration: {duration} ms", &[("duration", &duration.to_string())]));
                }
            }
            if !record.details.is_empty() {
                ui.add(egui::Label::new(RichText::new(&record.details).monospace().small()).wrap().selectable(true));
            }
        });
    }
}

/// The primary text and optional retained diagnostic shown for one message.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct DisplayMessage<'a> {
    pub(crate) code: Option<ErrorCode>,
    pub(crate) primary: &'a str,
    pub(crate) context: Option<&'a str>,
}

/// Only a recognized leading ordinary-error code defines the display boundary. Keep the
/// original record intact for Copy diagnostics and callers outside this pane.
pub(crate) fn display_message(severity: Severity, loss: bool, message: &str) -> DisplayMessage<'_> {
    let original = DisplayMessage { code: None, primary: message, context: None };
    if severity != Severity::Error || loss {
        return original;
    }
    let Some(code) = ErrorCode::from_message(message) else {
        return original;
    };
    let Some((_, body)) = message.split_once("] ") else {
        return original;
    };
    if shows_catalog_summary(code) {
        // These state refusals have a complete, specific cause in the catalog. Their script
        // line and command context remain available verbatim, rather than leading the message.
        return DisplayMessage { code: Some(code), primary: code.spec().meaning, context: Some(message) };
    }
    // Other diagnostics keep their specific input, target, dimensions and recovery text.
    // Producers can put secondary context after a blank paragraph without changing the log.
    let (primary, context) = body.split_once("\n\n").map_or((body, None), |(primary, _)| (primary, Some(message)));
    DisplayMessage { code: Some(code), primary, context }
}

pub(crate) fn shows_catalog_summary(code: ErrorCode) -> bool {
    matches!(code, ErrorCode::EditingDisabled | ErrorCode::DatabaseNotConnected | ErrorCode::ProjectPathRequired)
}

/// The entry's UTC date and time: with the date, a session past UTC midnight reads in order.
fn time(timestamp_ms: u64) -> String {
    let seconds = timestamp_ms / 1000;
    let (date, minute) = rustgis_engine::map::graphics::civil(seconds);
    format!("{date} {minute}:{:02} UTC", seconds % 60)
}

/// Live validation keeps the specific primary readable and the original available for reporting.
pub(crate) fn invalid_expression(ui: &mut Ui, original: &str, t: &Tokens) {
    let message = display_message(Severity::Error, false, original);
    ui.label(RichText::new(crate::i18n::fmt("Invalid: {error}", &[("error", message.primary)])).small().color(t.red));
    expression_details(ui, original);
}

pub(crate) fn expression_details(ui: &mut Ui, original: &str) {
    if display_message(Severity::Error, false, original).code.is_some() {
        egui::CollapsingHeader::new(tl!("Technical details")).show(ui, |ui| {
            if ui.button(tl!("Copy diagnostics")).clicked() {
                ui.ctx().copy_text(original.to_string());
            }
            egui::ScrollArea::vertical().max_height((ui.ctx().content_rect().height() * 0.2).min(160.0)).auto_shrink([false, true]).show(
                ui,
                |ui| {
                    ui.add(egui::Label::new(crate::i18n::shaped(original)).wrap().selectable(true));
                },
            );
        });
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn ordinary_error_display_keeps_known_prefix_and_specific_message() {
        use super::{DisplayMessage, ErrorCode, Severity, display_message};
        let raw = "[error.invalid-parameter] Cell size must be positive.\n\nOriginal input: -1";
        assert_eq!(
            display_message(Severity::Error, false, raw),
            DisplayMessage { code: Some(ErrorCode::InvalidParameter), primary: "Cell size must be positive.", context: Some(raw) }
        );
        let scripted = ErrorCode::with_context(raw, "line 2: raster.resample");
        assert_eq!(
            display_message(Severity::Error, false, &scripted),
            DisplayMessage {
                code: Some(ErrorCode::InvalidParameter),
                primary: "Cell size must be positive.",
                context: Some(scripted.as_str())
            }
        );
        for (severity, loss, message) in [
            (Severity::Warning, false, raw),
            (Severity::Error, true, raw),
            (Severity::Error, false, "[unknown] failure"),
            (Severity::Error, false, "file: [error.invalid-parameter] failure"),
        ] {
            assert_eq!(display_message(severity, loss, message), DisplayMessage { code: None, primary: message, context: None });
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn scripted_state_failures_show_plain_primary_and_keep_original_details() {
        use egui_kittest::kittest::Queryable;
        use rustgis_engine::{Project, Session};
        for (script, code, command) in [
            (
                r#"edit.enable {"on":false}
edit.addPoint {"x":7.44,"y":46.95}"#,
                super::ErrorCode::EditingDisabled,
                "edit.addPoint",
            ),
            ("pg.tables {}", super::ErrorCode::DatabaseNotConnected, "pg.tables"),
            ("project.save {}", super::ErrorCode::ProjectPathRequired, "project.save"),
        ] {
            let mut session = Session::new(Project::default());
            let error = session.run("script.run", &serde_json::json!({"script": script})).unwrap_err();
            assert_eq!(super::ErrorCode::from_message(&error), Some(code), "{error}");
            let record = session.diagnostics.records().into_iter().find(|r| r.message == error).unwrap();
            let mut h = egui_kittest::Harness::new_ui(move |ui| {
                super::entry(ui, &record, &crate::theme::Tokens::light(), false, &mut None);
            });
            h.run();
            assert!(h.query_by_label(code.spec().meaning).is_some());
            assert!(h.query_by_label_contains("line 1:").is_none());
            assert!(h.query_by_label_contains("line 2:").is_none());
            assert!(h.query_by_label_contains(command).is_none());
            assert!(h.query_by_label("What happened").is_none());
            h.get_by_label("Technical details").click();
            h.run();
            assert!(h.query_by_label_contains(command).is_some());
        }
    }

    #[test]
    fn entry_times_carry_their_utc_date() {
        assert_eq!(super::time(0), "1970-01-01 00:00:00 UTC");
        // A leap day, and the instant a day ends.
        assert_eq!(super::time(951_782_400_000), "2000-02-29 00:00:00 UTC");
        assert_eq!(super::time(951_868_799_999), "2000-02-29 23:59:59 UTC");
        assert_eq!(super::time(4_107_542_400_000), "2100-03-01 00:00:00 UTC");
    }
}
