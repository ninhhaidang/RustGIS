//! What needs attention in the project now, and the session's troubleshooting history.

use std::collections::HashMap;

use egui::{RichText, Ui};
use rustgis_engine::Session;
use rustgis_engine::analysis::findings::Scope;
use rustgis_engine::attention::geometry::{FeatureAction, GeometryAction, GeometryAttention, Now, Status};
use rustgis_engine::attention::{self, SourceAction};
use rustgis_engine::data::cmd_error::{Failed, Outcome};
use rustgis_engine::data::diagnostics::{Filter, NetworkKind, Record, Severity};
use rustgis_engine::data::error::{ErrorCode, Fail};
use rustgis_engine::data::loss::LossKind;
use rustgis_engine::data::subject::{Fingerprint, Subject};
use rustgis_engine::map::graphics::count as thousands;
use rustgis_engine::render::rustgis_tiles::cache::LARGE_FILE_HINT;
use serde_json::{Value, json};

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
    /// The geometry rows whose features are listed, by their layer's live identity.
    pub(crate) geometry_open: std::collections::HashSet<u64>,
    /// The page of flagged features each geometry row shows, by its layer's live identity.
    geometry_offset: HashMap<u64, usize>,
    /// The page last listed, kept while its row and layer are as they were: listing remakes each
    /// feature's detail by checking its geometry again, too much to do every frame.
    geometry_pages: HashMap<u64, ListedPage>,
    /// The Exclude asking for its reason, if one is.
    pub(crate) excluding: Option<Excluding>,
    /// Show excluded is open.
    pub(crate) excluded_open: bool,
    /// How many times the system's text field was opened for a reason: each opening's id is its
    /// own ([`reason_entry_id`]).
    entries: usize,
    /// The last form closed by the user after its reason was typed in the system's text field.
    done: Option<DoneForm>,
    /// The openings whose text was said not kept, so each is said once.
    late_said: Vec<String>,
    /// A form with a reason typed in it was dropped, which is still to be said ([`say_dropped`]).
    dropped: bool,
    /// The reason is typed in the system's own text field (a phone's), opened from a box showing
    /// it: set as the list is drawn.
    native: bool,
}

/// A form whose reason was typed in the system's text field, closed by the user.
struct DoneForm {
    /// Its openings of that field ([`Excluding::entries`]).
    entries: Vec<String>,
    /// The reason its Exclude saved; `None` for Cancel, which what the field still sends goes with.
    saved: Option<String>,
}

/// An Exclude asking for its reason inline, under what it excludes: the command never asks.
pub(crate) struct Excluding {
    /// The row's layer, by its live identity.
    pub(crate) layer: u64,
    pub(crate) target: ExcludeTarget,
    pub(crate) reason: String,
    /// The check generation and exclusions table the draft was opened against, so a new check
    /// or exclusion change invalidates a stale draft instead of applying its reason to new findings.
    generation: Option<u64>,
    exclusions: Option<rustgis_engine::map::exclusions::TableKey>,
    /// The form has shown: as it first shows, it is brought into view and its field takes the
    /// keyboard.
    focused: bool,
    /// The openings of the system's text field for the reason ([`TextEntry::id`]), on a phone,
    /// oldest first: a field replaced by a later opening can still send its last text.
    ///
    /// [`TextEntry::id`]: rustgis_engine::platform::TextEntry::id
    entries: Vec<String>,
    /// Which of them the reason was last taken from: one before it no longer replaces the reason.
    typed_in: usize,
    /// The latest of them is open.
    entry_open: bool,
    /// The reason was cut to its length, which is said once.
    cut: bool,
}

/// What an Exclude takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExcludeTarget {
    /// The row: its features listed (not excluded), or the whole layer.
    Row,
    /// One listed feature, by its fingerprint (and every flagged feature of its shape with it).
    Feature(Fingerprint),
}

impl Excluding {
    // Used by the pub open_exclude_form hook, so not dead code on any system.
    #[cfg(any(test, feature = "testing"))]
    pub(crate) fn new(layer: u64, target: ExcludeTarget) -> Self {
        Self {
            layer,
            target,
            reason: String::new(),
            generation: None,
            exclusions: None,
            focused: false,
            entries: Vec::new(),
            typed_in: 0,
            entry_open: false,
            cut: false,
        }
    }

    fn for_row(row: &GeometryAttention, target: ExcludeTarget) -> Self {
        Self {
            layer: row.layer.instance_id(),
            target,
            reason: String::new(),
            generation: Some(row.generation()),
            exclusions: Some(row.layer.exclusions.table_key()),
            focused: false,
            entries: Vec::new(),
            typed_in: 0,
            entry_open: false,
            cut: false,
        }
    }

    fn matches(&self, row: &GeometryAttention) -> bool {
        self.generation.is_none_or(|g| g == row.generation()) && self.exclusions.as_ref().is_none_or(|k| k.matches(&row.layer.exclusions))
    }
}

/// A page of a geometry row's features, as listed for a check of a layer's geometry.
struct ListedPage {
    generation: u64,
    offset: usize,
    replacement: u64,
    /// The layer's rows as listed: any change to a row, its id or its geometry gives them another
    /// identity (saving to a database gives new features their ids without touching geometry).
    rows: std::sync::Weak<rustgis_engine::data::Table>,
    /// Non-owning identity of the layer's exclusions as listed, so collapsed pages never retain
    /// obsolete exclusion tables after Undo evicts them.
    exclusions: rustgis_engine::map::exclusions::TableKey,
    page: attention::geometry::FeaturePage,
}

/// The flagged features a geometry row lists at a time.
const GEOMETRY_PAGE: usize = 20;

impl Resolved {
    /// Puts `next` in the place of the form asking for a reason, noting a reason typed in it.
    /// What its text field sends later is the same loss, said once with it.
    pub(crate) fn replace_form(&mut self, next: Option<Excluding>) {
        if let Some(old) = std::mem::replace(&mut self.excluding, next)
            && !old.reason.trim().is_empty()
        {
            self.late_said.extend(old.entries);
            self.dropped = true;
        }
    }

    /// Called by the status bar even with the pane closed. The count comes from current state,
    /// and a layer removed from the project never appears as repaired. A pending reader
    /// may clear an error before delivering data, so resolution also checks that it opened.
    pub(crate) fn observe(&mut self, session: &Session) -> usize {
        if self.project != session.opened {
            self.project = session.opened;
            self.by_layer.clear();
            self.geometry_open.clear();
            self.geometry_offset.clear();
            self.geometry_pages.clear();
            self.replace_form(None);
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
        // Geometry rows count whether open or needing a recheck (decision 18).
        open + attention::geometry::rows(&session.project, &session.geometry_checks, session.opened).count()
    }
}

fn tab_label(count: usize) -> String {
    crate::i18n::fmt("Needs attention ({count})", &[("count", &count.to_string())])
}

/// The status-bar badge's words for `count` rows, and the phone's.
pub(crate) fn badge_label(count: usize) -> String {
    if count == 1 {
        tl!("1 needs attention").to_string()
    } else {
        crate::i18n::fmt("{count} need attention", &[("count", &count.to_string())])
    }
}

pub(crate) fn show(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    let count = attention::count(&app.session);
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
        Tab::NeedsAttention => needs_attention(app, ui, t, count, None),
        Tab::History => history(app, ui, t),
    }
}

/// The Needs attention list for a shell's own sheet (the phone's), every control at least
/// `finger` points on a side: the same rows and actions as the pane's, less what opens a pane
/// the shell doesn't have (Repair Geometry's form is in the Tools pane).
pub(crate) fn sheet(app: &mut RustGisApp, ui: &mut Ui, finger: f32) {
    let t = Tokens::get(ui.ctx());
    let count = observe(app);
    needs_attention(app, ui, &t, count, Some(finger));
}

/// A row's button at the pane's size (`small`, as a listed feature's are), or at least `finger`
/// on a side in a shell for fingers, where nothing is small.
fn row_button(label: &'static str, small: bool, finger: Option<f32>) -> egui::Button<'static> {
    match finger {
        Some(finger) => egui::Button::new(label).min_size(egui::vec2(finger, finger)),
        None if small => egui::Button::new(label).small(),
        None => egui::Button::new(label),
    }
}

/// What to do, leading into the row's buttons, with Learn more opening `guide` beside it in the
/// pane. For a finger the words stand alone, and Learn more goes with the row's buttons.
fn advice(ui: &mut Ui, t: &Tokens, action: &str, guide: &str, finger: Option<f32>, open_url: &mut Option<String>) {
    let words = RichText::new(crate::i18n::t(action)).color(t.text_dim);
    if finger.is_some() {
        ui.label(words);
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.label(words);
        // Kept whole: it moves to the next line rather than breaking in two.
        ui.scope(|ui| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            if learn_more(ui, guide, None) {
                *open_url = Some(guide.to_string());
            }
        });
    });
}

/// Learn more: a link in the pane, a button for a finger.
fn learn_more(ui: &mut Ui, guide: &str, finger: Option<f32>) -> bool {
    let response = match finger {
        Some(_) => ui.add(row_button(tl!("Learn more"), false, finger)),
        None => ui.link(tl!("Learn more")),
    };
    response.on_hover_text(guide).clicked()
}

/// The rows, with `finger` the size of a finger's target when a shell for fingers draws them.
fn needs_attention(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens, count: usize, finger: Option<f32>) {
    use crate::i18n::fmt;
    if let Some(finger) = finger {
        // Collapsing headers (Details, Show features) take a finger's height from this, and
        // targets stand apart.
        ui.spacing_mut().interact_size.y = finger;
        ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
    }

    // A phone types the reason in the system's own text field, opened from a box that shows it.
    app.ui.resolved_attention.native = finger.is_some() && app.services.enter_text.is_some();
    drop_stale_form(app);
    let project = &app.session.project;
    let mut selected = None;
    let mut geometry_clicked = None;
    let mut open_url = None;
    let unchecked: Vec<_> = attention::geometry::unchecked(project, &app.session.geometry_checks, app.session.opened).collect();
    egui::ScrollArea::vertical().id_salt("attention_rows").auto_shrink([false, false]).show(ui, |ui| {
        egui::Frame::NONE.inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
            // Not with a Not checked row under it: those aren't counted, but aren't known to be
            // fine either.
            if count == 0 && unchecked.is_empty() {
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
                    advice(ui, t, diagnostic.action, &diagnostic.guide, finger, &mut open_url);
                    ui.horizontal_wrapped(|ui| {
                        for action in row.actions() {
                            let response = match action {
                                SourceAction::Locate(_) => ui
                                    .add_enabled(!cfg!(target_arch = "wasm32"), row_button(tl!("Repair Data Source…"), false, finger))
                                    .on_disabled_hover_text(tl!("Add the file again with Add Data in the browser.")),
                                SourceAction::Select(_) => ui.add(row_button(tl!("Select layer"), false, finger)),
                            };
                            if response.clicked() {
                                selected = Some((row.map.instance_id(), row.map.name.clone(), action));
                            }
                        }
                        if finger.is_some() && learn_more(ui, &diagnostic.guide, finger) {
                            open_url = Some(diagnostic.guide.clone());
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
            for row in attention::geometry::rows(project, &app.session.geometry_checks, app.session.opened) {
                ui.push_id(("geometry", row.map.instance_id(), row.layer.instance_id()), |ui| {
                    if let Some(clicked) = geometry_row(ui, t, project, &row, &mut app.ui.resolved_attention, &mut open_url, finger) {
                        geometry_clicked = Some((row.map.instance_id(), row.map.name.clone(), row.layer.instance_id(), clicked));
                    }
                });
                ui.separator();
            }
            for row in &unchecked {
                ui.push_id(("unchecked", row.map.instance_id(), row.layer.instance_id()), |ui| {
                    if let Some(clicked) = unchecked_row(ui, t, project, row, finger) {
                        geometry_clicked = Some((row.map.instance_id(), row.map.name.clone(), row.layer.instance_id(), clicked));
                    }
                });
                ui.separator();
            }
            // Only how many every frame (kept per check result and exclusions table); the groups,
            // only while they are shown.
            let (mut excluded, mut any) = (ExcludedCounts::default(), false);
            // Not a layer holding only entries this version can't use: there is no group to show.
            for layer in project.maps.iter().flat_map(|map| &map.layers).filter(|layer| layer.exclusions.sizes() != (0, 0)) {
                any = true;
                match attention::geometry::excluded_features(&app.session.geometry_checks, layer, app.session.opened) {
                    attention::geometry::ExcludedFeatures::Features(n) => excluded.features += n,
                    attention::geometry::ExcludedFeatures::Shapes(n) => excluded.shapes += n,
                }
                excluded.layers += layer.exclusions.sizes().1;
            }
            if any {
                let label = excluded_label(excluded);
                let state = &mut app.ui.resolved_attention;
                let open = state.excluded_open;
                let shown = egui::CollapsingHeader::new(label).id_salt("excluded_attention").open(Some(open)).show(ui, |ui| {
                    if let Some(clicked) = excluded_groups(ui, t, &app.session, finger) {
                        geometry_clicked = Some(clicked);
                    }
                });
                if shown.header_response.clicked() {
                    state.excluded_open = !open;
                }
            }
            let checks = &app.session.geometry_checks;
            let resolved: Vec<_> = project
                .maps
                .iter()
                .flat_map(|map| &map.layers)
                .filter_map(|layer| {
                    if checks.fixed(layer, app.session.opened) {
                        return Some((&layer.name, tl!("Check Geometry found no invalid geometry this time.")));
                    }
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
    if let Some((_, _, _, GeometryClick::EnterReason)) = geometry_clicked {
        enter_reason(app);
        return;
    }
    if let Some((map, name, layer, clicked)) = geometry_clicked {
        if activate_map(app, map, &name) {
            run_geometry_action(app, ui.ctx(), layer, clicked);
        }
        return;
    }
    if let Some((map, name, action)) = selected {
        if !activate_map(app, map, &name) {
            return;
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

/// Brings the map with live identity `map` (named `name`) into view for a row's action. False when
/// it can't: `map.activate` takes the first map of a name, and a project file can hold two, so that
/// is said rather than the other one brought into view.
fn activate_map(app: &mut RustGisApp, map: u64, name: &str) -> bool {
    if app.session.map().instance_id() == map {
        return true;
    }
    let first = app.session.project.maps.iter().find(|m| m.name.eq_ignore_ascii_case(name)).map(|m| m.instance_id());
    if first != Some(map) {
        let text = crate::i18n::fmt("Two maps are named {map}. Rename one of them, then try again.", &[("map", name)]);
        app.session.notify(text, true);
        return false;
    }
    app.run("map.activate", json!({"name": name})).is_ok()
}

/// What was clicked on a geometry row: one of the row's actions or one of a listed feature's, or
/// an Exclude or Include, as its command's parameters without the layer, which is bound when it
/// runs ([`run_geometry_action`]).
#[derive(Clone, Debug, PartialEq)]
enum GeometryClick {
    Row(GeometryAction),
    Feature(FeatureAction),
    Exclude(Value),
    Include(Value),
    /// Open the system's text field for the reason of the Exclude asking for one.
    EnterReason,
}

/// The id of the `n`th opening of the system's text field for an Exclude's reason.
fn reason_entry_id(n: usize) -> String {
    format!("attention:reason:{n}")
}

/// Opens the system's text field for the reason of the Exclude asking for one, holding what is
/// typed so far; what it sends back goes in the reason ([`take_typed`]).
fn enter_reason(app: &mut RustGisApp) {
    let Some(enter) = &app.services.enter_text else { return };
    let state = &mut app.ui.resolved_attention;
    let Some(excluding) = state.excluding.as_mut() else { return };
    let id = reason_entry_id(state.entries);
    state.entries += 1;
    let entry = rustgis_engine::platform::TextEntry {
        id: id.clone(),
        value: excluding.reason.clone(),
        label: tl!("Why do these need no attention? The reason is saved with the project.").to_string(),
        kind: rustgis_engine::platform::TextKind::Plain,
        done: tl!("Done").to_string(),
    };
    match enter(&entry) {
        Ok(()) => {
            excluding.entries.push(id);
            excluding.entry_open = true;
        }
        Err(e) => app.session.notify(e, true),
    }
}

/// Takes what the system's text field sent back for an Exclude's reason, and gives back the rest.
/// Text for the form asking goes in its reason as it changes, whichever opening of the field sends
/// it, unless a later opening has sent some; it is cut to the reason's length, which is said once.
/// Text not kept is said, once an opening: its form went away (the features it was for changed, or
/// another Exclude was opened), or the Exclude had saved another reason. What a form closed with
/// Cancel still sends goes with it.
pub(crate) fn take_typed(app: &mut RustGisApp, typed: Vec<rustgis_engine::platform::Typed>) -> Vec<rustgis_engine::platform::Typed> {
    use crate::i18n::fmt;
    use rustgis_engine::map::exclusions::MAX_REASON;
    use rustgis_engine::platform::Typed;
    let mut rest = Vec::new();
    for typed in typed {
        let id = match &typed {
            Typed::Text { id, .. } | Typed::Closed { id, .. } => id,
        };
        if !id.starts_with("attention:reason:") {
            rest.push(typed);
            continue;
        }
        let state = &mut app.ui.resolved_attention;
        let opening = state.excluding.as_ref().and_then(|e| e.entries.iter().position(|entry| entry == id));
        let (id, text) = match typed {
            Typed::Text { id, text } => (id, text),
            Typed::Closed { .. } => {
                if let (Some(excluding), Some(n)) = (state.excluding.as_mut(), opening)
                    && n + 1 == excluding.entries.len()
                {
                    excluding.entry_open = false;
                }
                continue;
            }
        };
        let lost = if let (Some(excluding), Some(n)) = (state.excluding.as_mut(), opening) {
            if n >= excluding.typed_in {
                excluding.typed_in = n;
                excluding.reason = text.chars().take(MAX_REASON).collect();
                if excluding.reason.len() < text.len() && !std::mem::replace(&mut excluding.cut, true) {
                    let limit = thousands(MAX_REASON);
                    app.session.notify(fmt("The reason was cut to its first {count} characters.", &[("count", &limit)]), true);
                }
                continue;
            }
            // The field opened after it has sent newer text; the same text isn't lost.
            (text != excluding.reason).then(|| tl!("What an earlier text field sent for the reason wasn't kept: newer text was typed."))
        } else {
            match state.done.as_ref().filter(|done| done.entries.contains(&id)) {
                Some(done) => done
                    .saved
                    .as_ref()
                    .filter(|saved| saved.as_str() != text.trim())
                    .map(|_| tl!("The reason's last change wasn't kept: the features were already excluded. Undo, or use Include, to exclude them again.")),
                None => Some(tl!("The reason typed wasn't kept: its Exclude… closed before it was saved.")),
            }
        };
        if let Some(lost) = lost
            && !text.is_empty()
            && !state.late_said.contains(&id)
        {
            state.late_said.push(id);
            app.session.notify(lost, true);
        }
    }
    rest
}

/// Closes the form asking for a reason when what it is for changed (checked again, repaired, or
/// excluded some other way).
fn drop_stale_form(app: &mut RustGisApp) {
    let Some(excluding) = &app.ui.resolved_attention.excluding else { return };
    let session = &app.session;
    if attention::geometry::rows(&session.project, &session.geometry_checks, session.opened)
        .any(|row| row.layer.instance_id() == excluding.layer && row.count() > 0 && excluding.matches(&row))
    {
        return;
    }
    app.ui.resolved_attention.replace_form(None);
    say_dropped(app);
}

/// Says that a reason typed was dropped with its form: what it was for changed, another Exclude…
/// or another project was opened.
fn say_dropped(app: &mut RustGisApp) {
    if std::mem::take(&mut app.ui.resolved_attention.dropped) {
        app.session.notify(tl!("The reason typed wasn't kept: its Exclude… closed before it was saved."), true);
    }
}

/// [`Resolved::observe`], with what it dropped said.
pub(crate) fn observe(app: &mut RustGisApp) -> usize {
    let count = app.ui.resolved_attention.observe(&app.session);
    say_dropped(app);
    count
}

/// Closes the form asking for a reason, by Cancel or, with the reason it `saved`, its Exclude.
fn close_form(state: &mut Resolved, saved: Option<String>) {
    if let Some(excluding) = state.excluding.take()
        && !excluding.entries.is_empty()
    {
        state.done = Some(DoneForm { entries: excluding.entries, saved });
    }
}

/// What Show excluded's heading counts: the features excluded by themselves that the latest check
/// flagged, the shapes excluded in layers not checked whole since the project opened (which features
/// have them isn't known), and the layers excluded whole.
#[derive(Clone, Copy, Debug, Default)]
struct ExcludedCounts {
    features: usize,
    shapes: usize,
    layers: usize,
}

/// The heading of what is excluded: the features the rows say are excluded, as a plain number
/// when that is all; shapes and whole layers named apart.
fn excluded_label(n: ExcludedCounts) -> String {
    use crate::i18n::{fmt, fmt_raw};
    if n.shapes == 0 && n.layers == 0 {
        return if n.features == 0 {
            // Every exclusion is of shapes the latest check didn't flag.
            tl!("Show excluded").to_string()
        } else {
            fmt("Show excluded ({count})", &[("count", &thousands(n.features))])
        };
    }
    let mut parts = Vec::new();
    match n.features {
        0 => {}
        1 => parts.push(tl_raw!("1 feature").to_string()),
        count => parts.push(fmt_raw("{count} features", &[("count", &thousands(count))])),
    }
    match n.shapes {
        0 => {}
        1 => parts.push(tl_raw!("1 shape").to_string()),
        count => parts.push(fmt_raw("{count} shapes", &[("count", &thousands(count))])),
    }
    match n.layers {
        0 => {}
        1 => parts.push(tl_raw!("1 whole layer").to_string()),
        count => parts.push(fmt_raw("{count} whole layers", &[("count", &thousands(count))])),
    }
    fmt("Show excluded ({counts})", &[("counts", &parts.join(", "))])
}

/// A chip beside a row's heading, on one line, in `color`.
fn chip(ui: &mut Ui, t: &Tokens, heading: String, chip: Option<(&str, egui::Color32)>) {
    ui.horizontal_top(|ui| {
        let chip_width = chip.map_or(0.0, |(chip, _)| {
            let font = egui::TextStyle::Small.resolve(ui.style());
            ui.painter().layout_no_wrap(chip.to_string(), font, t.text).size().x + 10.0 + ui.spacing().item_spacing.x
        });
        let width = (ui.available_width() - chip_width).max(80.0);
        ui.allocate_ui_with_layout(egui::vec2(width, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
            ui.add(egui::Label::new(RichText::new(heading).strong()).wrap());
        });
        if let Some((chip, color)) = chip {
            egui::Frame::NONE
                .fill(color.gamma_multiply(0.15))
                .stroke(egui::Stroke::new(1.0, color))
                .corner_radius(3.0)
                .inner_margin(egui::Margin::symmetric(4, 0))
                .show(ui, |ui| ui.add(egui::Label::new(RichText::new(chip).small().strong()).extend()));
        }
    });
}

/// A layer with excluded features and no check since the project opened: marked Not checked, in
/// the dim colour where Needs rechecking is amber, as it isn't counted (decision 18).
fn unchecked_row(
    ui: &mut Ui,
    t: &Tokens,
    project: &rustgis_engine::Project,
    row: &attention::geometry::Unchecked,
    finger: Option<f32>,
) -> Option<GeometryClick> {
    use crate::i18n::fmt;
    let name = &row.layer.name;
    let heading = if project.maps.len() > 1 {
        fmt("Invalid geometry in {layer} in {map}.", &[("layer", name), ("map", &row.map.name)])
    } else {
        fmt("Invalid geometry in {layer}.", &[("layer", name)])
    };
    chip(ui, t, heading, Some((tl!("Not checked"), t.text_dim)));
    // The same words as the engine's cause (`Unchecked::cause`), for scripts.
    let cause = if row.excluded == 1 {
        tl!("Not checked since the project opened: 1 shape is excluded. Check again to see whether any feature needs attention.")
            .to_string()
    } else {
        fmt(
            "Not checked since the project opened: {count} shapes are excluded. Check again to see whether any feature needs attention.",
            &[("count", &thousands(row.excluded))],
        )
    };
    ui.add(egui::Label::new(cause).wrap());
    let mut clicked = None;
    ui.horizontal_wrapped(|ui| {
        for action in row.actions() {
            if ui.add(row_button(tl!("Check again"), false, finger)).clicked() {
                clicked = Some(GeometryClick::Row(action));
            }
        }
    });
    clicked
}

/// The project's exclusions, a group a line: the layer, its reason, how many features and what the
/// latest check flagged of them, with Include. What was clicked, with its row's map and layer.
fn excluded_groups(ui: &mut Ui, t: &Tokens, session: &Session, finger: Option<f32>) -> Option<(u64, String, u64, GeometryClick)> {
    use crate::i18n::fmt;
    let mut clicked = None;
    let maps = session.project.maps.len();
    for (i, group) in attention::exclusions::groups(session).into_iter().enumerate() {
        ui.push_id(("excluded", i), |ui| {
            let name = if maps > 1 {
                fmt("{layer} in {map}", &[("layer", &group.layer.name), ("map", &group.map.name)])
            } else {
                crate::i18n::shaped(&group.layer.name)
            };
            // Features where the latest check says which; shapes until the whole layer is checked
            // since the project opened, as features with the same shape share one exclusion.
            let line = match (group.scope, group.flagged) {
                (rustgis_engine::map::exclusions::Scope::Layer, flagged) => {
                    let flagged = match flagged {
                        None => tl_raw!("not checked since the project opened").to_string(),
                        Some(1) => tl_raw!("1 flagged in the latest check").to_string(),
                        Some(n) => crate::i18n::fmt_raw("{count} flagged in the latest check", &[("count", &thousands(n))]),
                    };
                    fmt("{what} · {flagged}", &[("what", tl_raw!("The whole layer")), ("flagged", &flagged)])
                }
                (_, Some(0)) => tl!("No feature flagged in the latest check").to_string(),
                (_, Some(1)) => tl!("1 feature flagged in the latest check").to_string(),
                (_, Some(n)) => fmt("{count} features flagged in the latest check", &[("count", &thousands(n))]),
                (_, None) => {
                    let shapes = match group.count {
                        1 => tl_raw!("1 shape").to_string(),
                        n => crate::i18n::fmt_raw("{count} shapes", &[("count", &thousands(n))]),
                    };
                    let checked = if group.partly_checked {
                        tl_raw!("only some features checked since the project opened")
                    } else {
                        tl_raw!("not checked since the project opened")
                    };
                    fmt("{what} · {flagged}", &[("what", &shapes), ("flagged", checked)])
                }
            };
            let text = |ui: &mut Ui| {
                ui.add(egui::Label::new(RichText::new(name.as_str()).strong()).wrap());
                ui.add(egui::Label::new(crate::i18n::shaped(group.reason)).wrap());
                ui.add(egui::Label::new(RichText::new(line.as_str()).color(t.text_dim)).wrap());
            };
            let mut include = |ui: &mut Ui| {
                if let Some((_, mut params)) = group.include()
                    && ui.add(row_button(tl!("Include"), true, finger)).on_hover_text(tl!("Show these in Needs attention again")).clicked()
                {
                    if let Some(params) = params.as_object_mut() {
                        params.remove("layer");
                    }
                    clicked =
                        Some((group.map.instance_id(), group.map.name.clone(), group.layer.instance_id(), GeometryClick::Include(params)));
                }
            };
            if finger.is_some() {
                // A finger's button goes under the text.
                text(ui);
                include(ui);
                return;
            }
            ui.horizontal_top(|ui| {
                let font = egui::TextStyle::Button.resolve(ui.style());
                let button_width = ui.painter().layout_no_wrap(tl!("Include").to_string(), font, t.text).size().x
                    + 2.0 * ui.spacing().button_padding.x
                    + ui.spacing().item_spacing.x;
                let width = (ui.available_width() - button_width - 1.0).max(80.0);
                ui.allocate_ui_with_layout(egui::vec2(width, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                    ui.set_min_width(width);
                    text(ui);
                });
                include(ui);
            });
        });
    }
    clicked
}

/// What the reason form of an Exclude was asked for.
enum ReasonForm {
    /// One of its buttons, with the reason given.
    Chosen(ExcludeScope, String),
    /// Its box, on a phone: the system's text field is to open for the reason.
    Enter,
}

/// The reason field of an Exclude, under what it excludes, with its buttons: `go` labels the
/// ones that exclude and says what each excludes (the row's features listed, or the layer).
/// Cancel closes it. With `finger`, every control is at least that on a side; on a phone
/// ([`Resolved::native`]) the reason is typed in the system's own text field, opened from a box
/// that shows it.
fn reason_form(ui: &mut Ui, t: &Tokens, state: &mut Resolved, go: &[(String, ExcludeScope)], finger: Option<f32>) -> Option<ReasonForm> {
    let native = state.native;
    let excluding = state.excluding.as_mut()?;
    // Brought into view as it first shows: under a long row, it can open below what the list shows.
    let first = !excluding.focused;
    excluding.focused = true;
    let mut chosen = None;
    let mut cancel = false;
    let button = |label: &str| match finger {
        Some(finger) => egui::Button::new(label.to_string()).min_size(egui::vec2(finger, finger)),
        None => egui::Button::new(label.to_string()).small(),
    };
    let form = egui::Frame::NONE.inner_margin(egui::Margin { left: 8, right: 0, top: 2, bottom: 4 }).show(ui, |ui| {
        let question = ui.label(tl!("Why do these need no attention? The reason is saved with the project."));
        let hint = tl!("Reason, such as: checked on site, drawn this way on purpose");
        let mut entered = false;
        if native {
            let size = egui::vec2(ui.available_width() - 4.0, finger.unwrap_or(0.0));
            let field = reason_box(ui, t, size, &excluding.reason, hint, excluding.entry_open).labelled_by(question.id);
            if field.clicked() {
                chosen = Some(ReasonForm::Enter);
            }
        } else {
            let mut edit = egui::TextEdit::singleline(&mut excluding.reason)
                .hint_text(hint)
                .char_limit(rustgis_engine::map::exclusions::MAX_REASON)
                .desired_width(ui.available_width() - 4.0);
            if let Some(finger) = finger {
                edit = edit.min_size(egui::vec2(0.0, finger)).align(egui::Align2::LEFT_CENTER);
            }
            let field = ui.add(edit).labelled_by(question.id);
            if first {
                field.request_focus();
            }
            entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        }
        let given = !excluding.reason.trim().is_empty();
        ui.horizontal_wrapped(|ui| {
            for (i, (label, scope)) in go.iter().enumerate() {
                let clicked = ui.add_enabled(given, button(label)).clicked();
                if given && (clicked || (entered && i == 0)) {
                    chosen = Some(ReasonForm::Chosen(*scope, excluding.reason.trim().to_string()));
                }
            }
            if ui.add(button(tl!("Cancel"))).clicked() {
                cancel = true;
            }
        });
    });
    if first {
        form.response.scroll_to_me(None);
    }
    if cancel {
        close_form(state, None);
        return None;
    }
    chosen
}

/// The box an Exclude's reason shows in on a phone, which opens the system's text field when
/// tapped: the reason, or `hint` while there is none, on one line; outlined in the accent while
/// the system's field is `open`.
fn reason_box(ui: &mut Ui, t: &Tokens, size: egui::Vec2, value: &str, hint: &str, open: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    response.widget_info(|| egui::WidgetInfo::text_edit(ui.is_enabled(), value, value, hint));
    if ui.is_rect_visible(rect) {
        let stroke = if open { egui::Stroke::new(2.0, t.accent) } else { egui::Stroke::new(1.0, t.input_border) };
        ui.painter().rect(rect, egui::CornerRadius::same(4), t.input, stroke, egui::StrokeKind::Inside);
        let (text, color) = if value.is_empty() { (hint, t.text_dim) } else { (value, t.text) };
        let font = egui::TextStyle::Body.resolve(ui.style());
        let mut layout = egui::text::LayoutJob::simple_singleline(crate::i18n::shaped(text), font, color);
        layout.wrap = egui::text::TextWrapping::truncate_at_width((rect.width() - 16.0).max(0.0));
        let galley = ui.painter().layout_job(layout);
        let at = egui::pos2(rect.left() + 8.0, rect.center().y - galley.size().y / 2.0);
        ui.painter().galley(at, galley, color);
    }
    response
}

/// What an Exclude's button takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExcludeScope {
    /// The row's features not excluded yet, or the one feature asked about.
    Features,
    /// The whole layer.
    Layer,
}

/// A geometry row of Needs attention: the layer, how many of its features Check Geometry
/// flagged and of what kinds, whether it needs rechecking, its actions, and its features a page
/// at a time. What was clicked, if anything.
fn geometry_row(
    ui: &mut Ui,
    t: &Tokens,
    project: &rustgis_engine::Project,
    row: &GeometryAttention,
    state: &mut Resolved,
    open_url: &mut Option<String>,
    finger: Option<f32>,
) -> Option<GeometryClick> {
    use crate::i18n::fmt;
    let mut clicked = None;
    let name = &row.layer.name;
    let heading = if project.maps.len() > 1 {
        fmt("Invalid geometry in {layer} in {map}.", &[("layer", name), ("map", &row.map.name)])
    } else {
        fmt("Invalid geometry in {layer}.", &[("layer", name)])
    };
    // The chip keeps to one line beside the heading, which wraps in what is left.
    chip(ui, t, heading, (row.status == Status::NeedsRechecking).then(|| (tl!("Needs rechecking"), t.amber)));
    let count = thousands(row.count());
    let cause = match row.partial() {
        // Changed since a check whose flagged features are all excluded: the same words as the
        // engine's cause (`GeometryAttention::cause`).
        _ if row.count() == 0 && row.excluded() == 1 => {
            tl!("The 1 feature the check flagged is excluded, but the layer changed since. Check again to see whether any feature needs attention.").to_string()
        }
        _ if row.count() == 0 => fmt(
            "The {count} features the check flagged are excluded, but the layer changed since. Check again to see whether any feature needs attention.",
            &[("count", &thousands(row.excluded()))],
        ),
        None if row.count() == 1 => tl!("1 feature has invalid geometry.").to_string(),
        None => fmt("{count} features have invalid geometry.", &[("count", &count)]),
        Some((checked, of)) => {
            let (checked, of) = (thousands(checked), thousands(of));
            let args = [("count", count.as_str()), ("checked", checked.as_str()), ("of", of.as_str())];
            // The same words as the engine's cause (`GeometryAttention::cause`), for scripts.
            let one = row.count() == 1;
            match (row.scope(), one) {
                (Scope::Selection, false) => fmt(
                    "Checked only the {checked} selected of its {of} features: {count} have invalid geometry. The rest weren't checked.",
                    &args,
                ),
                (Scope::Selection, true) => fmt(
                    "Checked only the {checked} selected of its {of} features: 1 has invalid geometry. The rest weren't checked.",
                    &args,
                ),
                (Scope::Query, false) => fmt(
                    "Checked only the {checked} of its {of} features its definition query keeps: {count} have invalid geometry. The rest weren't checked.",
                    &args,
                ),
                (Scope::Query, true) => fmt(
                    "Checked only the {checked} of its {of} features its definition query keeps: 1 has invalid geometry. The rest weren't checked.",
                    &args,
                ),
                (Scope::Several, false) => {
                    fmt("Checked only {checked} of its {of} features: {count} have invalid geometry. The rest weren't checked.", &args)
                }
                (Scope::Several, true) => {
                    fmt("Checked only {checked} of its {of} features: 1 has invalid geometry. The rest weren't checked.", &args)
                }
            }
        }
    };
    ui.label(cause);
    let problems: Vec<String> = row
        .problems()
        .into_iter()
        .map(|(_, words, n)| fmt("{problem}: {count}", &[("problem", crate::i18n::t(words)), ("count", &thousands(n))]))
        .collect();
    ui.label(RichText::new(problems.join(" · ")).color(t.text_dim));
    if row.excluded() > 0 && row.count() > 0 {
        let excluded = if row.excluded() == 1 {
            tl!("1 more is excluded: see Show excluded.").to_string()
        } else {
            fmt("{count} more are excluded: see Show excluded.", &[("count", &thousands(row.excluded()))])
        };
        ui.label(RichText::new(excluded).color(t.text_dim));
    }
    if row.status == Status::NeedsRechecking {
        ui.label(fmt("{layer} changed after the check. Run Check Geometry again to update this.", &[("layer", name)]));
    }
    let guide = row.kind().doc_url();
    advice(ui, t, row.kind().spec().action, &guide, finger, open_url);
    let instance = row.layer.instance_id();
    let asking = state.excluding.as_ref().filter(|e| e.layer == instance).map(|e| e.target);
    ui.horizontal_wrapped(|ui| {
        for action in row.actions() {
            let label = match action {
                GeometryAction::Select { .. } => tl!("Select flagged"),
                // Its form is in the Tools pane, which a shell for fingers doesn't have.
                GeometryAction::Repair { .. } if finger.is_some() => continue,
                GeometryAction::Repair { .. } => tl!("Repair Geometry…"),
                GeometryAction::CheckAgain { .. } => tl!("Check again"),
            };
            if ui.add(row_button(label, false, finger)).clicked() {
                clicked = Some(GeometryClick::Row(action));
            }
        }
        if finger.is_some() && learn_more(ui, &guide, finger) {
            *open_url = Some(guide.clone());
        }
        // Says these features, or the layer, need no attention, asking why first.
        if row.acts()
            && row.count() > 0
            && ui
                .add_enabled(asking != Some(ExcludeTarget::Row), row_button(tl!("Exclude…"), false, finger))
                .on_hover_text(tl!("Say these need no attention, with why"))
                .clicked()
        {
            state.replace_form(Some(Excluding::for_row(row, ExcludeTarget::Row)));
        }
    });
    if row.count() > 0 && asking == Some(ExcludeTarget::Row) {
        let limit = attention::exclusions::MAX_FINGERPRINTS;
        let these = if row.count() == 1 {
            tl!("Exclude this one").to_string()
        } else if row.count() > limit {
            fmt("Exclude up to {limit}", &[("limit", &thousands(limit))])
        } else {
            fmt("Exclude these {count}", &[("count", &count)])
        };
        let go = [(these, ExcludeScope::Features), (tl!("Exclude the whole layer").to_string(), ExcludeScope::Layer)];
        match reason_form(ui, t, state, &go, finger) {
            Some(ReasonForm::Chosen(scope, reason)) => {
                let params = match scope {
                    ExcludeScope::Features => {
                        let mut fingerprints = row.open_fingerprints();
                        fingerprints.truncate(limit);
                        json!({"kind": row.kind().spec().id, "scope": "feature", "fingerprints": fingerprints, "reason": reason})
                    }
                    ExcludeScope::Layer => json!({"kind": row.kind().spec().id, "scope": "layer", "reason": reason}),
                };
                clicked = Some(GeometryClick::Exclude(params));
            }
            Some(ReasonForm::Enter) => clicked = Some(GeometryClick::EnterReason),
            None => {}
        }
    }
    // Nothing listed while every flagged feature is excluded: Show excluded has them.
    if row.count() == 0 {
        return clicked;
    }
    let header = fmt("Show features ({count})", &[("count", &count)]);
    let open = state.geometry_open.contains(&instance);
    let shown = egui::CollapsingHeader::new(header).id_salt("features").open(Some(open)).show(ui, |ui| {
        let offset = state.geometry_offset.get(&instance).copied().unwrap_or(0).min(row.count().saturating_sub(1));
        let (replacement, rows) = (row.layer.replacement_revision(), row.layer.dataset.features.allocation_key());
        let fresh = state.geometry_pages.get(&instance).is_some_and(|listed| {
            listed.generation == row.generation()
                && listed.offset == offset
                && listed.replacement == replacement
                && listed.rows.ptr_eq(&rows)
                && listed.exclusions.matches(&row.layer.exclusions)
        });
        if !fresh {
            let page = row.features(offset, GEOMETRY_PAGE, false);
            let exclusions = row.layer.exclusions.table_key();
            state.geometry_pages.insert(instance, ListedPage { generation: row.generation(), offset, replacement, rows, exclusions, page });
        }
        // Taken out while it is drawn, as its buttons change the state it is kept in.
        let Some(listed) = state.geometry_pages.remove(&instance) else { return };
        let page = &listed.page;
        // A problem's name is said by its row only when the features have more than one kind.
        let kinds = row.problems().len();
        // The buttons go on the feature's row while they leave its text room for a few words.
        let buttons_width: f32 = [tl!("Zoom to"), tl!("Select"), tl!("Exclude…")]
            .iter()
            .map(|label| {
                let font = egui::TextStyle::Button.resolve(ui.style());
                ui.painter().layout_no_wrap(label.to_string(), font, t.text).size().x
                    + 2.0 * ui.spacing().button_padding.x
                    + ui.spacing().item_spacing.x
            })
            .sum();
        // A finger's buttons go under the text.
        let narrow = finger.is_some() || ui.available_width() - buttons_width < 140.0;
        for (i, feature) in page.features.iter().enumerate() {
            // By its place in the list: feature ids needn't be unique.
            ui.push_id(page.offset + i, |ui| {
                let text = feature_text(ui, t, feature, kinds > 1);
                let fingerprint = feature.flagged.fingerprint;
                let target = ExcludeTarget::Feature(fingerprint);
                let mut buttons = |ui: &mut Ui| {
                    for action in row.feature_actions(feature) {
                        let label = match action {
                            FeatureAction::ZoomTo { .. } => tl!("Zoom to"),
                            FeatureAction::Select { .. } => tl!("Select"),
                        };
                        if ui.add(row_button(label, true, finger)).clicked() {
                            clicked = Some(GeometryClick::Feature(action));
                        }
                    }
                    // By its fingerprint, so even a feature not compared since an edit. Only
                    // while the row's map can be told from the others, as its other actions.
                    if row.acts()
                        && ui
                            .add_enabled(asking != Some(target), row_button(tl!("Exclude…"), true, finger))
                            .on_hover_text(tl!("Say this feature needs no attention, with why"))
                            .clicked()
                    {
                        state.replace_form(Some(Excluding::for_row(row, target)));
                    }
                };
                if narrow {
                    ui.add(egui::Label::new(text).wrap());
                    ui.horizontal_wrapped(|ui| buttons(ui));
                } else {
                    // One row: the feature and what is wrong on the left, wrapping in the room the
                    // buttons on the right leave it.
                    ui.horizontal_top(|ui| {
                        let width = (ui.available_width() - buttons_width - 1.0).max(0.0);
                        ui.allocate_ui_with_layout(egui::vec2(width, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                            ui.set_min_width(width);
                            ui.add(egui::Label::new(text).wrap());
                        });
                        buttons(ui);
                    });
                }
                if asking == Some(target) {
                    let go = [(tl!("Exclude").to_string(), ExcludeScope::Features)];
                    match reason_form(ui, t, state, &go, finger) {
                        Some(ReasonForm::Chosen(_, reason)) => {
                            let params =
                                json!({"kind": row.kind().spec().id, "scope": "feature", "fingerprints": [fingerprint], "reason": reason});
                            clicked = Some(GeometryClick::Exclude(params));
                        }
                        Some(ReasonForm::Enter) => clicked = Some(GeometryClick::EnterReason),
                        None => {}
                    }
                }
            });
        }
        let shown = page.features.len();
        if row.count() > shown {
            ui.horizontal_wrapped(|ui| {
                let (from, to) = (thousands(offset + 1), thousands(offset + shown));
                ui.label(fmt("{from}–{to} of {count}", &[("from", &from), ("to", &to), ("count", &count)]));
                if ui.add_enabled(offset > 0, row_button(tl!("Previous page"), true, finger)).clicked() {
                    state.geometry_offset.insert(instance, offset.saturating_sub(GEOMETRY_PAGE));
                }
                if ui.add_enabled(offset + shown < row.count(), row_button(tl!("Next page"), true, finger)).clicked() {
                    state.geometry_offset.insert(instance, offset + GEOMETRY_PAGE);
                }
            });
        }
        state.geometry_pages.insert(instance, listed);
    });
    if shown.header_response.clicked() {
        if open {
            state.geometry_open.remove(&instance);
        } else {
            state.geometry_open.insert(instance);
        }
    }
    clicked
}

/// A listed feature's line: "Feature 11 · exterior ring of part 1 crosses itself", what is wrong
/// with it as the check found it, and, after an edit, that it wasn't compared since. Without that
/// description, the names of its problems: for a feature too large to describe here or not
/// compared, and for one not at its row as checked when `kinds` (the row's
/// features have more than one kind, so the row's summary doesn't say which this one has).
fn feature_text(ui: &Ui, t: &Tokens, feature: &rustgis_engine::attention::geometry::FeatureRow, kinds: bool) -> egui::text::LayoutJob {
    use crate::i18n::fmt;
    let mut job = egui::text::LayoutJob::default();
    let mut add = |text: RichText| text.append_to(&mut job, ui.style(), egui::FontSelection::Default, egui::Align::Min);
    add(RichText::new(fmt("Feature {id}", &[("id", &feature.flagged.id.to_string())])).strong());
    let words: Vec<&str> = feature.flagged.problems.words().map(crate::i18n::t).collect();
    match &feature.detail {
        Some(detail) => add(RichText::new(format!(" · {}", crate::i18n::shaped(detail)))),
        // As checked but not described (too large to check again here, or past the page's
        // budget): its problems' names.
        None if kinds || feature.now != Now::NotFound => add(RichText::new(format!(" · {}", words.join("; ")))),
        None => {}
    }
    let now = match feature.now {
        Now::AsChecked => None,
        Now::NotCompared => Some(tl!("not compared since the edit")),
        Now::NotFound => Some(tl!("isn't at its row as checked: moved, deleted, or its id changed")),
    };
    if let Some(now) = now {
        add(RichText::new(format!(" · {now}")).italics().color(t.text_dim));
    }
    job
}

/// Adds a layer "Parcels" of `n` polygons whose rings cross themselves and one valid square, and
/// runs Check Geometry on it, for tests of geometry rows. Its live identity.
#[cfg(test)]
pub(crate) fn flag_invalid_parcels(app: &mut RustGisApp, n: usize) -> u64 {
    use rustgis_engine::data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
    use rustgis_engine::geom::Coord;
    let ring = |points: &[(f64, f64)]| Geometry::Polygon(vec![vec![points.iter().map(|&(x, y)| Coord::new(x, y)).collect()]]);
    let mut ds = Dataset::new("Parcels", GeometryType::Polygon, vec![Field::new("n", FieldType::Integer)]);
    for i in 0..n {
        let (x, y) = (-90.0 + (i % 10) as f64 * 0.01, 35.0 + (i / 10) as f64 * 0.01);
        let bowtie = ring(&[(x, y), (x + 0.005, y + 0.005), (x + 0.005, y), (x, y + 0.005), (x, y)]);
        ds.push(Some(bowtie), vec![V::Int(i as i64)]);
    }
    ds.push(Some(ring(&[(-90.2, 35.0), (-90.19, 35.0), (-90.19, 35.01), (-90.2, 35.01), (-90.2, 35.0)])), vec![V::Int(-1)]);
    let id = rustgis_engine::cmd::layer::add_dataset(&mut app.session, ds);
    let _ = app.run("gp.run", json!({"tool": "checkGeometry", "params": {"input": "Parcels"}}));
    app.session.map().layer(id).map_or(0, |layer| layer.instance_id())
}

/// Excludes the first `n` features listed in the geometry row of the layer with live identity
/// `layer`, as its Exclude would, and adds a layer "Surveyed" with an excluded feature and no
/// check, which shows Not checked. For tests of exclusions in the pane.
#[cfg(all(test, target_os = "linux"))]
pub(crate) fn exclude_some(app: &mut RustGisApp, layer: u64, n: usize) {
    use rustgis_engine::data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
    use rustgis_engine::geom::Coord;
    let Some(id) = app.session.map().layers.iter().find(|l| l.instance_id() == layer).map(|l| l.id) else { return };
    let page = app.run("attention.features", json!({"layer": id, "kind": "geometry-invalid", "limit": n.max(1)}));
    let fingerprints: Vec<Value> = page
        .ok()
        .and_then(|p| p["features"].as_array().cloned())
        .unwrap_or_default()
        .iter()
        .map(|f| f["subject"]["fingerprint"].clone())
        .collect();
    let _ = app.run(
        "attention.exclude",
        json!({"layer": id, "kind": "geometry-invalid", "scope": "feature", "fingerprints": fingerprints, "reason": "Checked on site: drawn this way on purpose"}),
    );
    let ring = [(0.0, 0.0), (1.0, 1.0), (1.0, 0.0), (0.0, 1.0), (0.0, 0.0)].into_iter().map(|(x, y)| Coord::new(x, y)).collect();
    let bowtie = Geometry::Polygon(vec![vec![ring]]);
    let mut ds = Dataset::new("Surveyed", GeometryType::Polygon, vec![Field::new("n", FieldType::Integer)]);
    let fingerprint = rustgis_engine::data::subject::Fingerprint::of_geometry(Some(&bowtie));
    ds.push(Some(bowtie), vec![V::Int(1)]);
    let surveyed = rustgis_engine::cmd::layer::add_dataset(&mut app.session, ds);
    if let Some(layer) = app.session.map_mut().layer_mut(surveyed) {
        let _ = layer.exclusions.exclude_features(
            rustgis_engine::map::exclusions::Kind::GeometryInvalid,
            &[fingerprint],
            "A sketch, kept as drawn",
        );
    }
}

/// Runs what was clicked on a geometry row, while its layer is still the one the row was of, in
/// the map now in view: a click lands a frame after the row was drawn.
fn run_geometry_action(app: &mut RustGisApp, ctx: &egui::Context, layer: u64, clicked: GeometryClick) {
    let Some(id) = app.session.map().layers.iter().find(|l| l.instance_id() == layer).map(|l| l.id) else { return };
    match clicked {
        GeometryClick::Row(action) => match &action {
            GeometryAction::Select { layer } if *layer == id => {
                crate::panes::reveal_in_filter(app, id);
                let _ = app.run(action.command(), action.params());
            }
            // Its form, to choose the rule and the output before it runs.
            GeometryAction::Repair { name } => {
                let _ = app.run("ui.gp.open", json!({"tool": "repairGeometry", "values": {"input": name}}));
            }
            GeometryAction::CheckAgain { name } => {
                // The whole layer, as the row's action says ([`GeometryAction::params`]).
                crate::panes::run_tool_now(app, "checkGeometry", json!({"input": name, "selectedOnly": false}), ctx);
            }
            GeometryAction::Select { .. } => {}
        },
        GeometryClick::Feature(action) => {
            let (FeatureAction::ZoomTo { layer, .. } | FeatureAction::Select { layer, .. }) = action;
            if layer != id {
                return;
            }
            if matches!(action, FeatureAction::Select { .. }) {
                crate::panes::reveal_in_filter(app, id);
            }
            let _ = app.run(action.command(), action.params());
        }
        GeometryClick::Exclude(mut params) => {
            params["layer"] = json!(id);
            let reason = params.get("reason").and_then(Value::as_str).map(str::to_string);
            // Kept open with its reason when refused, to correct it.
            if app.run("attention.exclude", params).is_ok() {
                close_form(&mut app.ui.resolved_attention, reason);
            }
        }
        GeometryClick::Include(mut params) => {
            params["layer"] = json!(id);
            let _ = app.run("attention.include", params);
        }
        // Opened before a map is brought into view ([`needs_attention`]).
        GeometryClick::EnterReason => {}
    }
    app.map.invalidate();
}

/// The one command that fixes a failed command in one click, as its error code says to, bound to
/// what failed (a layer, by its id in its map): run through the ordinary dispatch, undone as that
/// command is. A `ui.*` command opens the dialog it needs.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Fix {
    pub(crate) label: &'static str,
    pub(crate) command: &'static str,
    pub(crate) params: Value,
    /// Why it can't run here (the browser has no file to repair from), shown on the disabled button.
    pub(crate) unavailable: Option<&'static str>,
}

/// The layer `failed` names, only while that same layer incarnation is still in `map`.
fn failed_layer<'a>(map: &'a rustgis_engine::map::Map, failed: &Failed) -> Option<&'a rustgis_engine::map::Layer> {
    let (Some(Subject::Layer { id }), Some(at)) = (&failed.subject, failed.map) else { return None };
    if at != map.instance_id() {
        return None;
    }
    map.layer(*id).filter(|layer| failed.layer_instance.is_none_or(|instance| layer.instance_id() == instance))
}

/// The fix for a failure with `code`, while it still applies: its layer is still in the map in view,
/// in the state the fix is for. Only fixes that are obviously right; most codes have none (their fix
/// is where the command was asked, or outside RustGIS).
pub(crate) fn fix(session: &Session, code: Option<ErrorCode>, failed: &Failed) -> Option<Fix> {
    let map = session.map();
    let same_map = failed.map == Some(map.instance_id());
    let layer = failed_layer(map, failed);
    let runs = |label, command, params| Some(Fix { label, command, params, unavailable: None });
    match code? {
        ErrorCode::FileNotFound => {
            let layer = layer.filter(|layer| attention::has_source_error(layer))?;
            Some(Fix {
                label: tl!("Repair Data Source…"),
                command: "ui.dialog",
                params: json!({"name": "repairSource", "layer": layer.id}),
                unavailable: cfg!(target_arch = "wasm32").then(|| tl!("Add the file again with Add Data in the browser.")),
            })
        }
        ErrorCode::LayerReadInPlace => {
            let layer = layer.filter(|layer| layer.is_streamed())?;
            runs(tl!("Load All Features"), "layer.loadAll", json!({"layer": layer.id}))
        }
        ErrorCode::FieldNotFound | ErrorCode::RowNotFound => runs(tl!("Open Attribute Table"), "table.open", json!({"layer": layer?.id})),
        ErrorCode::NothingSelected => match &failed.subject {
            Some(_) => {
                // Select By Attributes identifies its input layer by name (case-insensitively), so
                // withhold the layer-bound fix if the layer already has a selection or shares its name.
                let layer = layer.filter(|layer| {
                    layer.selection.is_empty()
                        && map.layers.iter().filter(|other| other.name.eq_ignore_ascii_case(&layer.name)).count() == 1
                })?;
                runs(tl!("Select By Attributes…"), "ui.dialog", json!({"name": "selectByAttributes", "layer": layer.id}))
            }
            None if same_map && !map.layers.is_empty() && map.layers.iter().all(|layer| layer.selection.is_empty()) => {
                runs(tl!("Select By Attributes…"), "ui.dialog", json!({"name": "selectByAttributes"}))
            }
            None => None,
        },
        ErrorCode::EditingDisabled if !map.editing.settings.enabled && same_map => {
            runs(tl!("Turn On Editing"), "edit.enable", json!({"on": true}))
        }
        ErrorCode::ProjectPathRequired
            if session.path.is_none() && failed.map.is_none_or(|at| session.project.maps.iter().any(|m| m.instance_id() == at)) =>
        {
            runs(tl!("Save As…"), "ui.saveAs", Value::Null)
        }
        _ => None,
    }
}

/// The action on a notice that date-times were taken as UTC: Layer Properties, where their field's
/// time zone is set with this computer's own offered, while the layer is in view and has none set.
pub(crate) fn zone_fix(session: &Session, instance: u64, field: &str) -> Option<Fix> {
    let layer = session.map().layers.iter().find(|layer| layer.instance_id() == instance)?;
    layer.dataset.fields.iter().find(|f| f.name == field && f.zone.is_none())?;
    Some(Fix {
        label: tl!("Set Time Zone…"),
        command: "ui.pane.layerProperties",
        params: json!({"layer": layer.id, "tab": "time"}),
        unavailable: None,
    })
}

/// What a failed command left, said only when it is known (Q29's third line).
pub(crate) fn outcome_line(outcome: Outcome) -> Option<&'static str> {
    match outcome {
        Outcome::Unchanged => Some(tl!("Nothing was changed.")),
        Outcome::ProjectUnchanged => Some(tl!("The project wasn't changed.")),
        Outcome::NotAdded => Some(tl!("Nothing was added.")),
        _ => None,
    }
}

/// What failed, by name, in logical order: the tool a run ran ("Buffer", not "Run Tool"), else
/// the command by its label (a window command's without the ellipsis that says it opens
/// something). A plugin's command is named as a tool is, by the label its plugin gives it.
pub(crate) fn failed_name<'a>(session: &'a Session, command: &'a str, failed: Option<&'a Failed>) -> &'a str {
    if let Some(tool) = failed.and_then(|failed| failed.tool.as_deref()) {
        return crate::i18n::t_raw(tool);
    }
    if let Some(spec) = session.registry.get(command) {
        return crate::i18n::t_raw(spec.label);
    }
    crate::keymap::ui_label(command).map_or(command, |label| crate::i18n::t_raw(label).trim_end_matches('…'))
}

/// Whether `cause` names `file` as a whole name, not as part of a longer one (`a.csv` is not named
/// by "Couldn't find data_a.csv.").
fn names_file(cause: &str, file: &str) -> bool {
    let part = |c: char| c.is_alphanumeric() || matches!(c, '.' | '_' | '-');
    cause.match_indices(file).any(|(at, _)| {
        let before = cause.get(..at).and_then(|text| text.chars().next_back());
        let rest = cause.get(at + file.len()..).unwrap_or_default();
        // A full stop that ends the sentence ("Couldn't find parcels.geojson.") ends the name too.
        let ends_sentence = rest.strip_prefix('.').is_some_and(|after| after.is_empty() || after.starts_with(char::is_whitespace));
        !before.is_some_and(part) && (ends_sentence || !rest.chars().next().is_some_and(part))
    })
}

/// The first line of a failed command's message, in logical order (decision 29: "Couldn't
/// {operation} {object}."). A few common commands have a verb of their own where "run" reads
/// badly: "Couldn't open {file}.", "Couldn't save the project.", "Couldn't export {layer}.",
/// "Couldn't add {file}."; the rest say "Couldn't run {command} on {layer}.", with a tool's name
/// for the command, and the layer only while it is in the map in view. The file is left to the
/// `cause` when that already names it ("Couldn't add data." over "Couldn't find parcels.geojson.").
pub(crate) fn failure_heading(session: &Session, command: &str, failed: &Failed, cause: &str) -> String {
    let layer = failed_layer(session.map(), failed).map(|layer| layer.name.as_str());
    let given = failed.file.as_deref();
    let file = given.filter(|file| !names_file(cause, file));
    match (command, layer, file) {
        ("project.open" | "project.openText", _, Some(file)) => return crate::i18n::fmt_raw("Couldn't open {file}.", &[("file", file)]),
        ("project.open" | "project.openText", _, None) if given.is_some() => return tl_raw!("Couldn't open the project.").to_string(),
        ("project.save" | "project.saveAs", ..) => return tl_raw!("Couldn't save the project.").to_string(),
        ("share.exportLayer" | "share.exportRaster", Some(layer), _) => {
            return crate::i18n::fmt_raw("Couldn't export {layer}.", &[("layer", layer)]);
        }
        // Data being added has no layer until it succeeds: the file it was given is what failed.
        (command, None, Some(file)) if ADDS.contains(&command) => return crate::i18n::fmt_raw("Couldn't add {file}.", &[("file", file)]),
        (command, None, None) if ADDS.contains(&command) && given.is_some() => return tl_raw!("Couldn't add data.").to_string(),
        _ => {}
    }
    let name = failed_name(session, command, Some(failed));
    match layer {
        Some(layer) => crate::i18n::fmt_raw("Couldn't run {command} on {layer}.", &[("command", name), ("layer", layer)]),
        None => crate::i18n::fmt_raw("Couldn't run {command}.", &[("command", name)]),
    }
}

/// The commands that add a file to the map, whose failure names that file while no layer does.
const ADDS: [&str; 8] = [
    "layer.addData",
    "layer.addDataBytes",
    "layer.addDataText",
    "layer.addDatabase",
    "layer.addDownload",
    "layer.addLayerFile",
    "layer.addPhotos",
    "layer.addUrl",
];

/// What a background read or download that failed before landing left behind: an add command added
/// nothing, while another command may have already changed the project before asking.
pub(crate) fn pre_land_outcome(command: &str) -> rustgis_engine::data::cmd_error::Outcome {
    use rustgis_engine::data::cmd_error::Outcome;
    if ADDS.contains(&command) { Outcome::NotAdded } else { Outcome::NotStated }
}

/// The file `command` was asked to add ([`Failed::file_of`]), for work the window lands later: a
/// read on its thread, a download. None for a command that adds none, or parameters that name none,
/// such as a connection to a database server.
pub(crate) fn added_file(command: &str, params: &Value) -> Option<String> {
    if !ADDS.contains(&command) {
        return None;
    }
    let text = |key: &str| params.get(key).and_then(Value::as_str).filter(|text| !text.trim().is_empty());
    // The browser opens no database.
    #[cfg(target_arch = "wasm32")]
    let database = || None;
    #[cfg(not(target_arch = "wasm32"))]
    let database = || {
        use rustgis_engine::data::source::duckdb::Database;
        text("database").filter(|given| matches!(Database::parse_secret(given).0, Database::File(_)))
    };
    rustgis_engine::given_file(params).or_else(|| database().or_else(|| text("folder")).or_else(|| text("url")).and_then(Failed::file_of))
}

/// The fix's button, small as the pane's other buttons are, or at least `finger` points on a side
/// in a shell for fingers (the phone's toast). True when it was clicked.
pub(crate) fn fix_button(ui: &mut Ui, fix: &Fix, finger: Option<f32>) -> bool {
    let button = ui.add_enabled(fix.unavailable.is_none(), row_button(fix.label, true, finger));
    match fix.unavailable {
        Some(why) => button.on_disabled_hover_text(why).clicked(),
        None => button.clicked(),
    }
}

/// Opens Messages › History at the record `id`, as a toast's **Show in Messages** does: its entry
/// is expanded and scrolled into view, under a filter that shows it.
pub(crate) fn show_record(app: &mut RustGisApp, id: u64) {
    app.ui.backstage = false;
    app.ui.messages_tab = Some(Tab::History);
    app.ui.history_focus = Some(id);
    app.ui.open_right(crate::RightPane::DiagnosticLog);
}

/// The History tab: the filter and a menu with Copy diagnostics, Report a Problem and Clear on one
/// row, then the entries, newest first, one line each.
fn history(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    // Background requests may finish without another UI action (including HEAD probes).
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
    let generation = app.session.diagnostics.generation();
    let mut records = match app.ui.diagnostic_snapshot.take() {
        Some((at, records)) if at == generation => records,
        _ => app.session.diagnostics.records(),
    };
    // An entry a toast leads to is shown, whatever the filter hid.
    if let Some(focus) = app.ui.history_focus {
        match records.iter().find(|r| r.id == focus) {
            Some(record) if !app.ui.diagnostic_filter.matches(record) => app.ui.diagnostic_filter = Filter::All,
            Some(_) => {}
            // Cleared, or past the entries kept.
            None => app.ui.history_focus = None,
        }
    }
    egui::Frame::NONE.inner_margin(egui::Margin::symmetric(12, 6)).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            // Literal labels, so each is found and translated with the interface's other strings.
            let filters = [
                (Filter::All, tl_raw!("All")),
                (Filter::Errors, tl_raw!("Errors")),
                (Filter::Warnings, tl_raw!("Warnings")),
                (Filter::Info, tl_raw!("Info")),
                (Filter::Network, tl_raw!("Network failures")),
                (Filter::Losses, tl_raw!("Data losses")),
            ];
            let label = |filter: Filter, name: &str| {
                let count = records.iter().filter(|r| filter.matches(r)).count();
                crate::i18n::fmt("{label} ({count})", &[("label", name), ("count", &count.to_string())])
            };
            let current = filters.iter().find(|(f, _)| *f == app.ui.diagnostic_filter).map_or_else(String::new, |(f, n)| label(*f, n));
            let show = ui.label(tl!("Show"));
            egui::ComboBox::from_id_salt("history_filter")
                .selected_text(current)
                .show_ui(ui, |ui| {
                    for (filter, name) in filters {
                        ui.selectable_value(&mut app.ui.diagnostic_filter, filter, label(filter, name));
                    }
                })
                .response
                .labelled_by(show.id)
                .on_hover_text(tl!("Show only some of the messages"));
            let any = records.iter().any(|r| app.ui.diagnostic_filter.matches(r));
            ui.menu_button(tl!("More"), |ui| {
                if ui
                    .add_enabled(any, egui::Button::new(tl!("Copy diagnostics")))
                    .on_hover_text(tl!("Copy the filtered history, including technical details"))
                    .clicked()
                {
                    ui.ctx().copy_text(app.session.diagnostics.report(app.ui.diagnostic_filter));
                    ui.close();
                }
                if ui
                    .button(tl!("Report a Problem…"))
                    .on_hover_text(tl!("See the diagnostics a bug report needs, then copy them or open a bug report on GitHub"))
                    .clicked()
                {
                    app.open_problem_report();
                    ui.close();
                }
                if ui
                    .add_enabled(!records.is_empty(), egui::Button::new(tl!("Clear history")))
                    .on_hover_text(tl!("Clear all diagnostic history for this session"))
                    .clicked()
                {
                    app.session.diagnostics.clear();
                    app.ui.diagnostic_filter = Filter::All;
                    records.clear();
                    ui.close();
                }
            });
        });
    });
    ui.separator();
    let mut chosen = None;
    egui::ScrollArea::vertical().id_salt("diagnostic_log_entries").auto_shrink([false, false]).show(ui, |ui| {
        egui::Frame::NONE.inner_margin(egui::Margin::symmetric(12, 6)).show(ui, |ui| {
            let filter = app.ui.diagnostic_filter;
            let shown: Vec<&Record> = records.iter().rev().filter(|r| filter.matches(r)).collect();
            // The messages of one command run, newest first, under that run's heading, wherever a
            // message no run said (a network failure) falls among them.
            let mut groups: Vec<Vec<&Record>> = Vec::new();
            let mut at: HashMap<u64, usize> = HashMap::new();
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
                        let asked = group.iter().find_map(|record| record.failed.as_ref().and_then(|failed| failed.asked));
                        run_heading(ui, app, first, asked, t);
                    }
                    for record in group {
                        let fix =
                            record.failed.as_ref().and_then(|failed| fix(&app.session, ErrorCode::from_message(&record.message), failed));
                        let standalone = first.run.is_none();
                        let ran = ui.push_id(record.id, |ui| {
                            entry(ui, record, t, standalone, fix.as_ref(), &mut app.ui.open_url, &mut app.ui.history_focus)
                        });
                        if ran.inner {
                            chosen = fix;
                        }
                    }
                });
                ui.add_space(4.0);
            }
            if shown.is_empty() {
                ui.label(RichText::new(tl!("No diagnostic entries match this filter.")).color(t.text_dim));
            }
        });
    });
    app.ui.diagnostic_snapshot = Some((generation, records));
    if let Some(fix) = chosen {
        // A failure of its own is said as any command's is.
        let _ = app.run(fix.command, fix.params);
    }
}

/// A command run's heading over the messages it said, on one line: when, the command by name and
/// what it worked on, with Undo to before it while the history still reaches that state.
fn run_heading(ui: &mut Ui, app: &mut RustGisApp, record: &Record, asked: Option<&'static str>, t: &Tokens) {
    let Some(run) = &record.run else { return };
    let name = run_name(&app.session, run, asked);
    // Only a run that changed the project, whose change is still a step of its own in the history.
    let steps = run.after.filter(|after| *after != run.before).and_then(|after| app.session.undo_steps_back_past(run.before, after));
    ui.horizontal_wrapped(|ui| {
        clock_label(ui, record.timestamp_ms, t);
        ui.label(RichText::new(name).strong());
        if let Some(target) = &run.target {
            ui.label(RichText::new(crate::i18n::fmt("on {target}", &[("target", target.as_str())])).color(t.text_dim));
        }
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

/// A run by name: the command that started it, whichever step said the message; a tool's run by
/// its tool, as its toast says it; and one that landed work started in the background by the
/// command `asked` for ([`Failed::asked`]), as the toast of its failure does.
pub(crate) fn run_name<'a>(session: &'a Session, run: &'a rustgis_engine::data::diagnostics::Run, asked: Option<&'static str>) -> &'a str {
    if let Some(tool) = &run.tool {
        return crate::i18n::t(tool);
    }
    let command = asked.unwrap_or(run.command.as_str());
    session.registry.get(command).map_or(command, |spec| crate::i18n::t(spec.label))
}

/// The time of day in the entry's line, with its UTC date and time on hover.
fn clock_label(ui: &mut Ui, timestamp_ms: u64, t: &Tokens) {
    ui.label(RichText::new(clock(timestamp_ms)).small().monospace().color(t.text_dim)).on_hover_text(time(timestamp_ms));
}

/// The severity as a shape as well as a colour (a red disc, an amber triangle, a blue ring), named
/// on hover and to screen readers.
fn severity_mark(ui: &mut Ui, severity: Severity, t: &Tokens) {
    // Literal labels, so each is found and translated with the interface's other strings.
    let (name, color) = match severity {
        Severity::Error => (tl!("Error"), t.red),
        Severity::Warning => (tl!("Warning"), t.amber),
        Severity::Info => (tl!("Info"), t.accent_text),
    };
    let height = ui.text_style_height(&egui::TextStyle::Body);
    let (rect, response) = ui.allocate_exact_size(egui::vec2(12.0, height), egui::Sense::hover());
    let c = rect.center();
    let painter = ui.painter();
    match severity {
        Severity::Error => painter.circle_filled(c, 4.5, color),
        Severity::Warning => painter.add(egui::Shape::convex_polygon(
            vec![c + egui::vec2(0.0, -5.0), c + egui::vec2(5.0, 4.0), c + egui::vec2(-5.0, 4.0)],
            color,
            egui::Stroke::NONE,
        )),
        Severity::Info => painter.circle_stroke(c, 4.0, egui::Stroke::new(1.5, color)),
    };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, name));
    response.on_hover_text(name);
}

/// One history entry, on one line: its severity and the message's cause in plain words. The line
/// opens to what a failed command left, what its code means and what to do, the button that fixes
/// it (`fix`), the codes, and the message exactly as it was said with its technical details. A
/// message no command said shows its own time (`standalone`). True when the fix was clicked.
fn entry(
    ui: &mut Ui,
    record: &Record,
    t: &Tokens,
    standalone: bool,
    fix: Option<&Fix>,
    open_url: &mut Option<String>,
    focus: &mut Option<u64>,
) -> bool {
    let error_code = ErrorCode::from_message(&record.message);
    let summary = plain_cause(&record.message).map_or_else(
        || crate::i18n::shaped(record.message.split_once("\n\n").map_or(record.message.as_str(), |(first, _)| first).trim()),
        |cause| crate::i18n::display(&cause),
    );
    let id = ui.make_persistent_id(("history_entry", record.id));
    let focused = *focus == Some(record.id);
    let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, false);
    if focused {
        state.set_open(true);
    }
    let mut clicked = false;
    let mut line = None;
    let mut header = state.show_header(ui, |ui| {
        if standalone {
            clock_label(ui, record.timestamp_ms, t);
        }
        severity_mark(ui, record.severity, t);
        let said = ui.add(egui::Label::new(summary.as_str()).truncate().sense(egui::Sense::click())).on_hover_text(summary.as_str());
        clicked = said.clicked();
        line = Some(said);
    });
    if clicked {
        header.toggle();
    }
    let mut ran = false;
    header.body(|ui| {
        if let Some(outcome) = record.failed.as_ref().and_then(|failed| outcome_line(failed.outcome)) {
            ui.label(RichText::new(outcome).small().color(t.text_dim));
        }
        let explanation = record
            .loss
            .map(|code| {
                let spec = code.spec();
                (spec.meaning, spec.action, code.doc_url())
            })
            .or_else(|| {
                (record.severity == Severity::Error).then_some(error_code).flatten().map(|code| {
                    let spec = code.spec();
                    (spec.meaning, spec.action, code.doc_url())
                })
            });
        if let Some((meaning, action, url)) = explanation {
            // A catalog meaning that is the line itself isn't said twice.
            let said = error_code.is_some_and(shows_catalog_summary) && record.loss.is_none();
            for (show, heading, text) in
                [(!said, tl!("What happened"), crate::i18n::t(meaning)), (true, tl!("What to do"), crate::i18n::t(action))]
            {
                if show {
                    ui.label(RichText::new(heading).small().strong().color(t.text_dim));
                    ui.add(egui::Label::new(RichText::new(text).small()).wrap());
                }
            }
            if ui.link(RichText::new(tl!("Learn more")).small()).on_hover_text(&url).clicked() {
                *open_url = Some(url);
            }
            ui.add_space(4.0);
        }
        if let Some(fix) = fix {
            ran = fix_button(ui, fix, None);
            ui.add_space(4.0);
        }
        // A loss code and what it did to the data, and where the message came from. The codes are
        // identifiers, never translated: scripts and the guide match on them. An error's code leads
        // the exact message below.
        if record.loss.is_some() || standalone {
            ui.horizontal_wrapped(|ui| {
                let color = match record.severity {
                    Severity::Error => t.red,
                    Severity::Warning => t.amber,
                    Severity::Info => t.accent_text,
                };
                if let Some(code) = record.loss {
                    ui.label(RichText::new(code.spec().id).small().monospace().color(color));
                    let kind = match code.spec().kind {
                        LossKind::Dropped => tl!("data left out"),
                        LossKind::Changed => tl!("data changed"),
                        LossKind::Approximated => tl!("data approximated"),
                        LossKind::Assumed => tl!("something assumed"),
                    };
                    ui.label(RichText::new(kind).small().color(t.text_dim));
                }
                if standalone {
                    // A source is a command id (kept as written) or one of the history's own words.
                    // Work that failed before a command ran has the command it was asked for by.
                    let asked = record.failed.as_ref().and_then(|failed| failed.asked);
                    let source = match record.source.as_str() {
                        "Application" => asked.unwrap_or(tl!("Application")),
                        "Network" => tl!("Network"),
                        "Plugin" => tl!("Plugin"),
                        command => command,
                    };
                    ui.label(RichText::new(source).small().color(t.text_dim));
                }
            });
        }
        // The message exactly as it was said, paths and the system's words included.
        ui.add(egui::Label::new(RichText::new(crate::i18n::shaped(&record.message)).small().monospace()).wrap().selectable(true));
        if let Some(network) = &record.network {
            let kind = match network.kind {
                NetworkKind::Http => tl!("HTTP failure"),
                NetworkKind::Connection => tl!("Connection failure"),
                NetworkKind::Timeout => tl!("Timeout"),
                NetworkKind::Other => tl!("Request failure"),
            };
            ui.label(RichText::new(kind).small());
            ui.add(
                egui::Label::new(RichText::new(format!("{} {}", network.method, network.url)).monospace().small()).wrap().selectable(true),
            );
            if let Some(status) = network.status {
                ui.label(RichText::new(crate::i18n::fmt("HTTP status: {status}", &[("status", &status.to_string())])).small());
            }
            if let Some(duration) = network.duration_ms {
                ui.label(RichText::new(crate::i18n::fmt("Duration: {duration} ms", &[("duration", &duration.to_string())])).small());
            }
        }
        if !record.details.is_empty() {
            ui.add(egui::Label::new(RichText::new(&record.details).monospace().small()).wrap().selectable(true));
        }
        ui.add_space(4.0);
    });
    if focused && let Some(line) = line {
        // With the run's heading above it in view.
        ui.scroll_to_rect(line.rect.expand2(egui::vec2(0.0, 28.0)), Some(egui::Align::TOP));
        *focus = None;
    }
    ran
}

/// A message's cause in plain words, as a toast, the status bar and a History line say it: the
/// first paragraph without its leading error code. Where that paragraph is the operating system's
/// (`path: i/o: … (os error N)`) and the code already says it ([`ErrorCode::says_system_message`]),
/// the code's own words and the file's name, or a context that names no file (a layer, a step)
/// as it was said. A network code does the same with the transport's words (`io: …`,
/// `timeout: …`, `host not found`, …), keeping the address before them. `None` for a message
/// without a leading code or with nothing after it, which is shown as it is. History, its Copy
/// diagnostics and Report a Problem keep the whole message.
/// In logical order: the caller puts it, or the message around it, in display form once.
pub(crate) fn plain_cause(message: &str) -> Option<String> {
    let failure = Fail::from_legacy(message);
    let code = failure.code()?;
    let body = failure.body();
    if shows_catalog_summary(code) {
        return Some(crate::i18n::t_raw(code.spec().meaning).to_string());
    }
    let paragraph = body.split_once("\n\n").map_or(body, |(first, _)| first).trim();
    if paragraph.is_empty() {
        return None;
    }
    let network = matches!(code, ErrorCode::NetworkTimeout | ErrorCode::NetworkUnreachable);
    // Where a large file goes instead isn't the transport's words: it stays, after the meaning.
    let (said, hint) = match paragraph.strip_suffix(LARGE_FILE_HINT).and_then(|said| said.strip_suffix(' ')) {
        Some(said) if network => (said, Some(LARGE_FILE_HINT)),
        _ => (paragraph, None),
    };
    let system = if code.says_system_message() {
        system_words(code, said)
    } else if network {
        transport_words(said)
    } else {
        None
    };
    let Some(at) = system else {
        return Some(paragraph.to_string());
    };
    // What the system's words are about: the last path before them, by its file name.
    let context = said.get(..at).map(str::trim).filter(|context| !context.is_empty());
    let file = context.and_then(file_name);
    let meaning = crate::i18n::t_raw(code.spec().meaning);
    let cause = match (code.file_cause().zip(file), context) {
        (Some((template, file)), _) => crate::i18n::fmt_raw(template, &[("file", file)]),
        (None, Some(context)) => format!("{context}: {meaning}"),
        (None, None) => meaning.to_string(),
    };
    Some(match hint {
        Some(hint) => format!("{cause} {hint}"),
        None => cause,
    })
}

/// Where the system's own words start in a failure's paragraph: the last `: i/o: ` or
/// `io_text` plain prefix (so a file path containing those words before the real suffix doesn't
/// split the path), or index 0 when the paragraph starts with them.
fn system_words(code: ErrorCode, paragraph: &str) -> Option<usize> {
    let mut found = paragraph.rfind(": i/o: ").or_else(|| paragraph.starts_with("i/o: ").then_some(0));
    if paragraph.ends_with(')') {
        for plain in code.io_plain_prefixes() {
            let marker = format!(": {plain} (");
            let at =
                paragraph.rfind(&marker).or_else(|| paragraph.strip_prefix(plain).is_some_and(|rest| rest.starts_with(" (")).then_some(0));
            found = match (found, at) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (a, b) => a.or(b),
            };
        }
    }
    found
}

/// Where the network transport's own words start in a failure's paragraph: at the start, or at the
/// `: ` before the last of them, as a context before them (an item named `x: io: y`) may hold the
/// same words. Words inside the transport's own (`io: timed out`) don't start them. `None` when it
/// holds none of them, such as a TLS library's own sentence, which is then shown as it is.
/// `host not found`, `connection failed` and `timed out` (a download's own shared wait run out) are
/// the whole message, so they count only where they end the paragraph, not inside a name such as
/// an item called `connection failed.scene`.
fn transport_words(paragraph: &str) -> Option<usize> {
    const LEADS: [&str; 3] = ["io", "timeout", "rustls"];
    const WORDS: [&str; 6] = ["io: ", "timeout: ", "host not found", "connection failed", "timed out", "rustls: "];
    let found = |words: &str, at: usize| words.ends_with(' ') || at + words.len() == paragraph.len();
    if WORDS.iter().any(|words| paragraph.starts_with(words) && found(words, 0)) {
        return Some(0);
    }
    // Right after a transport's lead (`…: io` before `: timed out`), the words are its own.
    let inside = |at: usize| {
        let before = paragraph.get(..at).unwrap_or_default();
        LEADS.iter().any(|lead| before == *lead || before.strip_suffix(lead).is_some_and(|rest| rest.ends_with(": ")))
    };
    WORDS
        .iter()
        .filter_map(|words| {
            paragraph.rmatch_indices(&format!(": {words}")).map(|(at, _)| at).find(|&at| found(words, at + 2) && !inside(at))
        })
        .max()
}

/// The name of the file that ends `context`, the text before a system message, if it surely names
/// one: an absolute path, or a name with an extension that has a letter (`v1.5` is no file). Other
/// text names a layer, a connection or a step, and a `: ` after the last separator may be in the
/// file's name or before it.
fn file_name(context: &str) -> Option<&str> {
    const SEPARATORS: [char; 2] = ['/', '\\'];
    let context = context.trim().trim_end_matches(SEPARATORS);
    let (name, absolute) = match context.rfind(SEPARATORS) {
        Some(at) => {
            let folder = context.get(..at)?.rsplit(": ").next()?;
            let drive = folder.as_bytes().get(1) == Some(&b':');
            (context.get(at + 1..)?, folder.is_empty() || folder.starts_with(SEPARATORS) || drive)
        }
        None => (context, false),
    };
    let extension = name
        .rsplit_once('.')
        .is_some_and(|(_, ext)| ext.chars().all(|c| c.is_ascii_alphanumeric()) && ext.chars().any(|c| c.is_ascii_alphabetic()));
    (!name.is_empty() && !name.contains(": ") && (absolute || extension)).then_some(name)
}

fn shows_catalog_summary(code: ErrorCode) -> bool {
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
    let said = crate::i18n::fmt("Invalid: {error}", &[("error", &expression_cause(original))]);
    ui.label(RichText::new(said).small().color(t.red));
    expression_details(ui, original);
}

/// The cause of an expression's error without its code, in logical order.
pub(crate) fn expression_cause(original: &str) -> String {
    plain_cause(original).unwrap_or_else(|| original.to_string())
}

pub(crate) fn expression_details(ui: &mut Ui, original: &str) {
    if ErrorCode::from_message(original).is_some() {
        message_details(ui, original);
    }
}

/// An error said where it happened (a pane's or a form's error line): its cause in plain words,
/// and, for a coded message, the whole message under Technical details. Uncoded text is shown as
/// it is.
pub(crate) fn error_line(ui: &mut Ui, message: &str, style: impl FnOnce(RichText) -> RichText) {
    error_sentence(ui, message, str::to_string, style);
}

/// [`error_line`] for an error said inside a sentence, such as `Couldn't restore: {error}`: `say`
/// puts the plain cause, or uncoded text as it is, in the sentence.
pub(crate) fn error_sentence(ui: &mut Ui, message: &str, say: impl FnOnce(&str) -> String, style: impl FnOnce(RichText) -> RichText) {
    match plain_cause(message) {
        // Selectable, so the words can be copied; each message's details keep their own state.
        Some(cause) => {
            ui.add(egui::Label::new(style(RichText::new(crate::i18n::shaped(&say(&cause))))).selectable(true));
            ui.push_id(("error_line", message), |ui| message_details(ui, message));
        }
        None => {
            ui.add(egui::Label::new(style(RichText::new(say(message)))).selectable(true));
        }
    }
}

/// A sentence around an error, such as `Run failed: {error}`, that keeps the error's leading code
/// first, for a line kept as text and shown later with [`error_line`]. `say` writes the sentence in
/// logical order (`i18n::fmt_raw`): a coded line stays so, for [`error_line`] to find its cause and
/// put it in display form; an uncoded one is put in display form here, as it is shown as kept.
pub(crate) fn lead_code(message: &str, say: impl FnOnce(&str) -> String) -> String {
    let failure = Fail::from_legacy(message);
    match failure.code() {
        Some(code) => code.message(say(failure.body())),
        None => crate::i18n::shaped(&say(message)),
    }
}

/// Complete diagnostics remain copyable beside a bounded, optionally abbreviated primary.
pub(crate) fn message_details(ui: &mut Ui, original: &str) {
    message_details_inner(ui, original, false);
}

/// [`message_details`] for a diagnostic that passed through secret redaction, saying explicitly
/// when the redactor shortened or omitted the retained text.
pub(crate) fn redacted_message_details(ui: &mut Ui, original: &str, shortened: bool) {
    message_details_inner(ui, original, shortened);
}

fn message_details_inner(ui: &mut Ui, original: &str, shortened: bool) {
    egui::CollapsingHeader::new(tl!("Technical details")).show(ui, |ui| {
        if ui.button(tl!("Copy diagnostics")).clicked() {
            ui.ctx().copy_text(original.to_string());
        }
        let mut chars = original.chars();
        let shown: String = chars.by_ref().take(16_000).collect();
        if shortened {
            ui.label(tl!("Details were shortened to protect secrets; Copy diagnostics copies the shortened text."));
        } else if chars.next().is_some() {
            ui.label(tl!("Details shortened; Copy diagnostics includes the full message."));
        }
        egui::ScrollArea::vertical().max_height((ui.ctx().content_rect().height() * 0.2).min(160.0)).auto_shrink([false, true]).show(
            ui,
            |ui| {
                ui.add(egui::Label::new(crate::i18n::shaped(&shown)).wrap().selectable(true));
            },
        );
    });
}

/// The entry's time of day (UTC) for its line; [`time`] gives the date with it, on hover.
fn clock(timestamp_ms: u64) -> String {
    let seconds = timestamp_ms / 1000;
    let (_, hour_minute) = rustgis_engine::map::graphics::civil(seconds);
    format!("{hour_minute}:{:02}", seconds % 60)
}

#[cfg(test)]
mod tests {
    #[test]
    fn data_to_add_is_named_by_its_file_never_by_a_connection() {
        use serde_json::json;
        for (command, params, name) in [
            ("layer.addData", json!({"path": "/data/roads.geojson"}), Some("roads.geojson")),
            ("layer.addDataText", json!({"fileName": "C:\\maps\\roads.geojson"}), Some("roads.geojson")),
            ("layer.addDownload", json!({"url": "https://example.invalid/a/roads.geojson?token=RGSYNTH_key"}), Some("roads.geojson")),
            ("layer.addDatabase", json!({"database": "/data/city.duckdb"}), Some("city.duckdb")),
            ("layer.addDatabase", json!({"database": "postgres:host=db.invalid dbname=gis password=RGSYNTH_pw"}), None),
            ("layer.addDatabase", json!({"database": "mysql://me:RGSYNTH_pw@db.invalid/gis"}), None),
            ("layer.rename", json!({"path": "/data/roads.geojson"}), None),
        ] {
            assert_eq!(super::added_file(command, &params).as_deref(), name, "{command} {params}");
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
                super::entry(ui, &record, &crate::theme::Tokens::light(), false, None, &mut None, &mut None);
            });
            h.run();
            assert!(h.query_by_label(code.spec().meaning).is_some());
            assert!(h.query_by_label_contains("line 1:").is_none());
            assert!(h.query_by_label_contains("line 2:").is_none());
            assert!(h.query_by_label_contains(command).is_none());
            h.get_by_label(code.spec().meaning).click();
            h.run();
            assert!(h.query_by_label("What happened").is_none());
            assert!(h.query_by_label_contains(command).is_some());
        }
    }

    #[test]
    fn a_failure_before_any_run_has_the_command_asked_for_in_history() {
        use egui_kittest::kittest::Queryable;
        use rustgis_engine::data::cmd_error::Outcome;
        let mut session = rustgis_engine::Session::new(rustgis_engine::Project::default());
        let on = session.started_on(session.opened, session.map().instance_id(), None);
        let mark = session.notice_mark();
        session.notify("roads.geojson: HTTP 404", true);
        session.keep_failure_as(mark, "layer.addUrl", "roads.geojson: HTTP 404", on, None, Outcome::NotAdded);
        let record = session.diagnostics.records().pop().unwrap();
        assert!(record.run.is_none());
        let id = record.id;
        let mut h = egui_kittest::Harness::new_ui(move |ui| {
            super::entry(ui, &record, &crate::theme::Tokens::light(), true, None, &mut None, &mut Some(id));
        });
        h.run();
        assert!(h.query_by_label("layer.addUrl").is_some());
        assert!(h.query_by_label("Application").is_none());
    }

    #[test]
    fn plain_causes_name_the_file_and_nothing_else_as_one() {
        use super::{ErrorCode, LARGE_FILE_HINT, plain_cause};
        let system = "i/o: No such file or directory (os error 2)";
        let meaning = ErrorCode::FileNotFound.spec().meaning;
        for (detail, cause) in [
            (format!("/data/a b/roads.geojson: {system}"), "Couldn't find roads.geojson.".to_string()),
            (format!("C:\\\\data\\\\roads.shp: {system}"), "Couldn't find roads.shp.".to_string()),
            (format!("line 2: layer.addData: /data/roads: {system}"), "Couldn't find roads.".to_string()),
            // A context that names a layer or a step isn't the missing file.
            (format!("Roads: {system}"), format!("Roads: {meaning}")),
            (format!("Roads v1.5: {system}"), format!("Roads v1.5: {meaning}")),
            (format!("step 1 (Clip/Erase): {system}"), format!("step 1 (Clip/Erase): {meaning}")),
            // Nor is the end of a name that may hold a colon.
            (format!("/tmp/roads: v2.zip: {system}"), format!("/tmp/roads: v2.zip: {meaning}")),
            (format!("/tmp/i: i/o: terrain.tif: {system}"), format!("/tmp/i: i/o: terrain.tif: {meaning}")),
            (system.to_string(), meaning.to_string()),
            ("No layer file was given.\n\nline 2: script".to_string(), "No layer file was given.".to_string()),
        ] {
            assert_eq!(plain_cause(&ErrorCode::FileNotFound.message(&detail)), Some(cause), "{detail}");
        }
        // Coded I/O errors formatted by `io_text` without an `i/o: ` prefix still show their cause.
        for (kind, expected_file, expected_bare) in [
            (
                std::io::ErrorKind::PermissionDenied,
                "The system refused access to dem.tif.".to_string(),
                ErrorCode::PermissionDenied.spec().meaning,
            ),
            (
                std::io::ErrorKind::StorageFull,
                "There is no room left on the disk for dem.tif.".to_string(),
                ErrorCode::StorageFull.spec().meaning,
            ),
            (
                std::io::ErrorKind::QuotaExceeded,
                "There is no room left on the disk for dem.tif.".to_string(),
                ErrorCode::StorageFull.spec().meaning,
            ),
            (std::io::ErrorKind::ReadOnlyFilesystem, "dem.tif is in a read-only place.".to_string(), ErrorCode::ReadOnly.spec().meaning),
            (std::io::ErrorKind::FileTooLarge, "dem.tif is too large.".to_string(), ErrorCode::FileTooLarge.spec().meaning),
            (
                std::io::ErrorKind::OutOfMemory,
                format!("/data/dem.tif: {}", ErrorCode::OutOfMemory.spec().meaning),
                ErrorCode::OutOfMemory.spec().meaning,
            ),
        ] {
            let err = rustgis_engine::data::DataError::from(std::io::Error::new(kind, "os detail"));
            let with_path = err.with_context("/data/dem.tif");
            assert_eq!(plain_cause(&with_path), Some(expected_file), "{with_path}");
            let bare = err.code().unwrap().message(err.to_string());
            assert_eq!(plain_cause(&bare), Some(expected_bare.to_string()), "{bare}");
        }
        // Bespoke permission-denied text without an `io_text` marker is kept as written.
        assert_eq!(
            plain_cause("[error.permission-denied] /data/dem.tif: Outside the project folder."),
            Some("/data/dem.tif: Outside the project folder.".to_string())
        );
        // A network code says the transport's words in its own, keeping the address before them.
        let unreachable = ErrorCode::NetworkUnreachable.spec().meaning;
        let timeout = ErrorCode::NetworkTimeout.spec().meaning;
        for (message, cause) in [
            (
                "[error.network-unreachable] http://127.0.0.1:9/a.json: io: Connection refused (os error 111)".to_string(),
                format!("http://127.0.0.1:9/a.json: {unreachable}"),
            ),
            ("[error.network-unreachable] host not found".to_string(), unreachable.to_string()),
            (
                "[error.network-unreachable] http://example.invalid/a: host not found".to_string(),
                format!("http://example.invalid/a: {unreachable}"),
            ),
            (
                "[error.network-unreachable] nothing was downloaded: connection failed scene: io: Connection refused (os error 111)"
                    .to_string(),
                format!("nothing was downloaded: connection failed scene: {unreachable}"),
            ),
            (
                "[error.network-unreachable] nothing was downloaded: connection failed.scene: io: Connection refused (os error 111)"
                    .to_string(),
                format!("nothing was downloaded: connection failed.scene: {unreachable}"),
            ),
            (
                "[error.network-unreachable] nothing was downloaded: connection failed: io: Connection refused (os error 111)".to_string(),
                format!("nothing was downloaded: connection failed: {unreachable}"),
            ),
            (
                "[error.network-timeout] Add Data: https://x.test/a.fgb: timeout: global".to_string(),
                format!("Add Data: https://x.test/a.fgb: {timeout}"),
            ),
            // Words the transport didn't write are kept.
            ("[error.network-unreachable] certificate has expired".to_string(), "certificate has expired".to_string()),
            // A context holding the transport's words is kept whole: they start at their last place.
            (
                "[error.network-unreachable] nothing was downloaded: x: io: y: io: Connection refused (os error 111)".to_string(),
                format!("nothing was downloaded: x: io: y: {unreachable}"),
            ),
            ("[error.network-timeout] a: timeout: b: timeout: global".to_string(), format!("a: timeout: b: {timeout}")),
            // Words inside the transport's own don't start them.
            ("[error.network-timeout] https://x.test/a.fgb: io: timed out".to_string(), format!("https://x.test/a.fgb: {timeout}")),
            // A download's shared wait run out is said as the code's meaning.
            ("[error.network-timeout] https://x.test/a.shp: timed out".to_string(), format!("https://x.test/a.shp: {timeout}")),
            // Where a large file goes instead stays after the meaning.
            (
                format!("[error.network-timeout] https://x.test/a.fgb: timeout: global {LARGE_FILE_HINT}"),
                format!("https://x.test/a.fgb: {timeout} {LARGE_FILE_HINT}"),
            ),
            (format!("[error.network-timeout] timed out {LARGE_FILE_HINT}"), format!("{timeout} {LARGE_FILE_HINT}")),
        ] {
            assert_eq!(plain_cause(&message), Some(cause), "{message}");
        }
        // Without a network code, the hint is part of the message as it is.
        let hinted = format!("[error.invalid-parameter] a: timeout: global {LARGE_FILE_HINT}");
        assert_eq!(plain_cause(&hinted), Some(format!("a: timeout: global {LARGE_FILE_HINT}")));
        // Only a code that says the system's words leaves them out.
        assert_eq!(plain_cause("[error.invalid-parameter] a.tif: i/o: odd"), Some("a.tif: i/o: odd".into()));
        assert_eq!(plain_cause("[error.editing-disabled] line 1"), Some(ErrorCode::EditingDisabled.spec().meaning.into()));
        for plain in ["no code", "[unknown] failure", "a: [error.file-not-found] b", "[error.file-not-found]  "] {
            assert_eq!(plain_cause(plain), None, "{plain}");
        }
    }

    /// A kept line that leads with a code, such as the model designer's `Run failed: …`, is kept in
    /// logical order, so a right-to-left language still finds its cause.
    #[test]
    fn a_kept_coded_sentence_finds_its_cause_in_a_right_to_left_language() {
        use super::{ErrorCode, lead_code, plain_cause};
        let previous = crate::i18n::current();
        crate::i18n::set_current(crate::i18n::lang_from_tag("fa").unwrap());
        let coded = "[error.network-unreachable] http://127.0.0.1:9/a.json: io: Connection refused (os error 111)";
        let line = lead_code(coded, |e| crate::i18n::fmt_raw("Run failed: {error}", &[("error", e)]));
        let cause = plain_cause(&line);
        let context = crate::i18n::fmt_raw("Run failed: {error}", &[("error", "http://127.0.0.1:9/a.json")]);
        let meaning = crate::i18n::t_raw(ErrorCode::NetworkUnreachable.spec().meaning).to_string();
        crate::i18n::set_current(previous);
        assert!(line.starts_with("[error.network-unreachable] "), "{line}");
        assert_eq!(cause, Some(format!("{context}: {meaning}")));
    }

    #[test]
    fn entry_times_carry_their_utc_date() {
        assert_eq!(super::time(0), "1970-01-01 00:00:00 UTC");
        // A leap day, and the instant a day ends.
        assert_eq!(super::time(951_782_400_000), "2000-02-29 00:00:00 UTC");
        assert_eq!(super::time(951_868_799_999), "2000-02-29 23:59:59 UTC");
        assert_eq!(super::time(4_107_542_400_000), "2100-03-01 00:00:00 UTC");
        assert_eq!(super::clock(951_868_799_999), "23:59:59");
    }
    #[test]
    fn long_details_shorten_the_display_but_copy_the_complete_message() {
        use egui_kittest::kittest::Queryable;
        let original = "diagnostic detail ".repeat(2_000);
        let full = original.clone();
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(900.0, 560.0)).build_ui(move |ui| {
            super::message_details(ui, &full);
        });
        h.run_steps(2);
        h.get_by_label(crate::i18n::t("Technical details")).click();
        h.run();
        assert!(h.query_by_label(crate::i18n::t("Details shortened; Copy diagnostics includes the full message.")).is_some());
        assert!(h.query_by_label(&original).is_none());
        h.get_by_label(crate::i18n::t("Copy diagnostics")).click();
        assert!((0..8).any(|_| {
            h.step();
            h.output().platform_output.commands.iter().any(|c| matches!(c, egui::OutputCommand::CopyText(s) if s == &original))
        }));
    }

    /// Show excluded counts features where a check says which, as the rows do, and names shapes
    /// (layers not checked since opening) and whole layers apart.
    #[test]
    fn show_excluded_counts_features_and_names_shapes_apart() {
        use super::{ExcludedCounts, excluded_label};
        let label = |features, shapes, layers| excluded_label(ExcludedCounts { features, shapes, layers });
        assert_eq!(label(22_444, 0, 0), "Show excluded (22,444)");
        assert_eq!(label(0, 0, 0), "Show excluded");
        assert_eq!(label(2, 1, 0), "Show excluded (2 features, 1 shape)");
        assert_eq!(label(0, 3, 2), "Show excluded (3 shapes, 2 whole layers)");
        assert_eq!(label(1, 0, 1), "Show excluded (1 feature, 1 whole layer)");
    }
}
