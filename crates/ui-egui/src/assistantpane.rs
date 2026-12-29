//! The AI Assistant pane: a chat with a model of the user's choosing, which acts on the map by
//! running commands (see the `rustgis-assistant` crate). This is its desktop layout; the
//! conversation and what can be done with it are in [`crate::assistant`].

use egui::{Align, Layout, RichText, Ui, vec2};
use rustgis_assistant::{AssistantAccess, Config, Entry, PRESETS, chatgpt, provider};

#[cfg(not(target_arch = "wasm32"))]
use crate::assistant::pref;
use crate::assistant::{self, Approval, FIELDS, key_loading, save_pref, send};
use crate::theme::{Tokens, regular, semibold};
use crate::{RustGisApp, icons};

/// The configured model as it appears in the pane header and the responder menu.
pub(crate) fn model_label(app: &RustGisApp) -> String {
    app.assistant.config().map_or_else(
        || tl!("Configure a model").into(),
        |config| format!("{} · {}", tl!(provider::preset(&config.provider).map_or("", |p| p.label)), config.model),
    )
}

/// Example requests offered in an empty conversation.
const SUGGESTIONS: &[&str] = &[
    "Which 5 countries have the largest GDP?",
    "Zoom to Tokyo",
    "Label the cities with their names",
    "Buffer the cities by 200 km",
    "Switch to a dark basemap",
];

/// Draws the Assistant pane, loading its provider on first use.
pub fn show(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    #[cfg(not(target_arch = "wasm32"))]
    if crate::agentthreads::show_pane(app, ui, t) {
        return;
    }
    assistant::open(app, ui.ctx());
    #[cfg(not(target_arch = "wasm32"))]
    crate::assistantstart::drop_held(app, ui);
    let ctx = ui.ctx().clone();
    let busy = app.assistant.busy();
    #[cfg(not(target_arch = "wasm32"))]
    let short = ui.available_height() < SHORT_PANE;
    // The start screen, the settings and the connect view each take the whole pane.
    #[cfg(not(target_arch = "wasm32"))]
    if crate::assistantstart::covers(app) {
        crate::assistantstart::bar(app, ui, t);
        if crate::agentthreads::in_pane(app) {
            // The message box is the built-in conversation's, which isn't the one under the page.
            app.assistant.start.boxed = false;
            crate::agentthreads::pane_approvals(app, ui, t);
            crate::assistantstart::page(app, ui, t);
            return;
        }
        // Work under way and an action waiting for approval are never out of sight.
        app.assistant.start.boxed |=
            busy || app.assistant.sending_when_ready() || assistant::pending(app).is_some() || app.assistant.threads.at_work();
        // Nor is the message box while it is typed in, when a page opens by itself.
        app.assistant.start.boxed |= ctx.memory(|m| m.has_focus(egui::Id::unique("assistant_input")));
        if app.assistant.start.boxed {
            composer_panel(app, ui, t, busy, &ctx);
        }
        crate::assistantstart::page(app, ui, t);
        return;
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        app.assistant.start.boxed = false;
        app.assistant.start.drawn = "";
    }
    // The model and settings, at the top.
    #[cfg(not(target_arch = "wasm32"))]
    let mut choosing = false;
    egui::Frame::NONE.inner_margin(egui::Margin::symmetric(10, 6)).show(ui, |ui| {
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(16.0, 16.0), egui::Sense::hover());
            icons::paint(ui.painter(), r, "assistant", t.text_dim, t.accent);
            // The buttons first: the model's name is cut to the room they leave.
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if crate::widgets::icon_button(ui, "settings", tl!("Assistant settings")).clicked() {
                    #[cfg(not(target_arch = "wasm32"))]
                    crate::assistantstart::gear(app);
                    #[cfg(target_arch = "wasm32")]
                    assistant::toggle_settings(app);
                }
                let has_chat = !app.assistant.messages().is_empty();
                if has_chat && crate::widgets::icon_button(ui, "new", tl!("New conversation")).clicked() {
                    assistant::new_conversation(app);
                }
                if has_chat
                    && !app.assistant.busy()
                    && ui
                        .small_button(tl!("Compact"))
                        .on_hover_text(tl!("Summarise the conversation so far, so a long chat stays within the model's context"))
                        .clicked()
                {
                    assistant::compact(app, &ctx);
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    let model = model_label(app);
                    #[cfg(not(target_arch = "wasm32"))]
                    if app.touch.is_none()
                        && !cfg!(any(target_os = "android", target_os = "ios"))
                        && crate::agentthreads::responder_menu(app, ui, t, &model)
                    {
                        choosing = true;
                        return;
                    }
                    let label = RichText::new(model).small().color(t.text_dim);
                    if ui
                        .add(egui::Label::new(label).truncate().sense(egui::Sense::click()))
                        .on_hover_text(tl!("The model answering; click to change it"))
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        assistant::toggle_settings(app);
                    }
                });
            });
        });
        // How the AI is reached, under it; a short pane keeps the row for the composer unless
        // there is a way to choose.
        #[cfg(not(target_arch = "wasm32"))]
        if choosing {
            crate::agentthreads::route_line(app, ui, t, short, 16.0 + ui.spacing().item_spacing.x);
        }
        // Connection setup starts from the conversation: from the AI menu, or a row of its own
        // where there is none. Settings and a pending approval in a short pane need that row for
        // the composer.
        #[cfg(not(target_arch = "wasm32"))]
        if !choosing && !app.assistant.settings && (!short || assistant::pending(app).is_none()) {
            crate::connectui::entry(app, ui, t);
        }
    });
    // The composer first, so tall settings scroll above it instead of running under it.
    composer_panel(app, ui, t, busy, &ctx);
    if app.assistant.settings {
        // The conversation keeps room for a few lines below, where it scrolls; in a short pane,
        // less, so the settings keep most of it. An action waiting for approval is already
        // below, so then they take the rest.
        let room = ui.available_height();
        let conversation = if assistant::pending(app).is_some() { 0.0 } else { CONVERSATION_ROOM.min(room * 0.3) };
        egui::ScrollArea::vertical()
            .id_salt("assistant_settings_scroll")
            .auto_shrink([false, true])
            .min_scrolled_height(0.0)
            .max_height((room - 8.0 - conversation).max(0.0))
            .show(ui, |ui| {
                egui::Frame::NONE.inner_margin(egui::Margin::symmetric(12, 4)).show(ui, |ui| settings(app, ui, t));
            });
        ui.separator();
    }
    // The conversation in between.
    // An empty conversation reads from its top; one with messages follows its newest.
    let empty = app.assistant.messages().is_empty();
    let area = egui::ScrollArea::vertical().id_salt(("assistant_transcript", empty)).stick_to_bottom(!empty);
    area.auto_shrink([false, false]).min_scrolled_height(0.0).show(ui, |ui| {
        egui::Frame::NONE.inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
            // Text in a row (a list item, a quote, the user's message) wraps too, instead of widening the pane.
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
            transcript(app, ui, t, &ctx);
        });
    });
}

/// A pane under this height is short.
#[cfg(not(target_arch = "wasm32"))]
const SHORT_PANE: f32 = 400.0;

/// Below this height, show the compact approval note while another view is open above it.
const COMPACT_APPROVAL_ROOM: f32 = 312.0;
/// The space reserved for the card's controls and the message box before sizing the details.
const CARD_AND_BOX: f32 = 220.0;
/// The card's frame, title, checkbox and answer buttons, without the scrolling details.
const CARD_CONTROLS_ROOM: f32 = 100.0;
const CARD_DETAILS_LEAST: f32 = 56.0;
const CARD_DETAILS_MOST: f32 = 280.0;
const CARD_DETAILS_KEPT: f32 = 140.0;

/// The height the conversation keeps under open settings, at most: never over 30% of the pane.
const CONVERSATION_ROOM: f32 = 96.0;

fn composer_panel(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens, busy: bool, ctx: &egui::Context) {
    // What the pane has under its heading, before the panel takes its part.
    let room = ui.available_height();
    let frame = egui::Frame::NONE.fill(t.pane).inner_margin(egui::Margin::symmetric(10, 8));
    egui::Panel::bottom("assistant_composer").frame(frame).show(ui, |ui| {
        if let Some(asked) = app.assistant.agent.as_ref().and_then(|agent| agent.asking()) {
            // If even the smallest card and composer can't both fit, start at the card and let
            // the user scroll to the message box. A new approval starts at the top again.
            let height = (room - frame.total_margin().sum().y).max(0.0);
            let salt = ("assistant_composer_scroll", &asked, covered(app));
            if app.assistant.reset_approval_scroll {
                reset_scroll(ui, salt);
            }
            egui::ScrollArea::vertical()
                .id_salt(salt)
                .max_height(height)
                .min_scrolled_height(height)
                .show(ui, |ui| composer(app, ui, t, busy, ctx, room));
        } else {
            composer(app, ui, t, busy, ctx, room);
        }
    });
}

/// Edits provider settings and invalidates pending key reads as soon as a key changes.
fn settings(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    #[cfg(not(target_arch = "wasm32"))]
    assistant::poll_sign_in(app, ui.ctx());
    let Some(mut cfg) = app.assistant.config().cloned() else { return };
    let before = (cfg.clone(), app.assistant.remember_key);
    let open = !app.assistant.provider_closed;
    let section = egui::CollapsingHeader::new(RichText::new(tl!("AI provider")).font(semibold(12.5)))
        .id_salt("assistant_provider_section")
        .open(Some(open))
        .show(ui, |ui| provider_settings(app, ui, t, &mut cfg));
    if section.header_response.clicked() {
        assistant::fold_provider(app, open);
    }
    if !key_loading(app)
        && let Some(why) = cfg.missing()
    {
        ui.label(RichText::new(tl!(why)).small().color(t.amber));
    }
    let mut tokens = assistant::showing_tokens(app);
    if ui
        .checkbox(&mut tokens, tl!("Show the tokens each message uses"))
        .on_hover_text(tl!("As the provider counts them, under the last reply. Some servers don't say."))
        .changed()
    {
        assistant::show_tokens(app, tokens);
    }
    let mut every = assistant::showing_every_step(app);
    if ui
        .checkbox(&mut every, tl!("Show every step"))
        .on_hover_text(tl!("Give each action of the assistant's a line of its own, instead of one line for those it takes in a row."))
        .changed()
    {
        assistant::show_every_step(app, every);
    }
    #[cfg(not(target_arch = "wasm32"))]
    local_agents_setting(app, ui, t);
    #[cfg(not(target_arch = "wasm32"))]
    skills_setting(app, ui, t);
    assistant::apply_settings(app, cfg, before, ui.ctx());
}

/// The settings' AI provider section: the provider, account, model, address and key, with
/// notes on where they're kept and what is sent.
fn provider_settings(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens, cfg: &mut Config) {
    egui::Grid::new("assistant_settings").num_columns(2).spacing(vec2(8.0, 6.0)).show(ui, |ui| {
        let provider_label = ui.label(tl!("Provider"));
        let current = provider::preset(&cfg.provider).map_or("", |p| p.label);
        egui::ComboBox::from_id_salt("assistant_provider")
            .selected_text(tl!(current))
            .width(180.0)
            // Room for every provider and the headings over them.
            .height(420.0)
            .show_ui(ui, |ui| {
                // Grouped by who is paid: a plan, the provider for each request, or nobody (a server
                // of the user's own, though one elsewhere may bill too).
                let kinds: [(&str, fn(&provider::Preset) -> bool); 3] = [
                    (tl!("With a plan you have"), |p| p.login),
                    (tl!("With an API key, billed by use"), |p| !p.login && !p.keyless),
                    (tl!("Your own server, or another address"), |p| !p.login && p.keyless),
                ];
                for (kind, of) in kinds {
                    // Signing in needs the browser and a server on this computer, and ollama.com
                    // refuses web pages: the desktop app.
                    let usable = |p: &&provider::Preset| of(p) && provider::usable_choice(p.id, cfg!(target_arch = "wasm32"));
                    for (i, p) in PRESETS.iter().filter(usable).enumerate() {
                        if i == 0 {
                            ui.label(RichText::new(kind).small().color(t.text_dim));
                        }
                        if ui.selectable_label(cfg.provider == p.id, tl!(p.label)).clicked() && cfg.provider != p.id {
                            assistant::choose_provider(app, cfg, p.id, ui.ctx());
                        }
                    }
                }
            })
            .response
            .labelled_by(provider_label.id);
        ui.end_row();
        if let Some(p) = provider::preset(&cfg.provider) {
            ui.label("");
            let description = if p.login || matches!(p.id, "custom" | "ollama") {
                tl!(p.description).to_owned()
            } else {
                crate::i18n::fmt("At the default address: {description}", &[("description", crate::tl_raw!(p.description))])
            };
            ui.add(egui::Label::new(RichText::new(description).small().color(t.text_dim)).wrap());
            ui.end_row();
        }
        if cfg.login() {
            ui.label(tl!("Account"));
            ui.vertical(|ui| account_row(app, ui, t, cfg));
            ui.end_row();
        }
        let model_label = ui.label(tl!("Model"));
        let signed_out = cfg.login() && cfg.key.is_empty();
        ui.add_enabled_ui(!signed_out, |ui| {
            ui.horizontal(|ui| {
                if signed_out {
                    ui.label(tl!("Sign in to choose a model."));
                    return;
                }
                model_editor(app, ui, cfg, 150.0, model_label.id);
            });
        });
        ui.end_row();
        if cfg.login() && !signed_out && cfg.reasoning != Some(false) && !cfg.efforts.is_empty() {
            let effort_label = ui.label(tl!("Effort"));
            effort_picker(ui, cfg, effort_label.id);
            ui.end_row();
        }
        if !cfg.login() {
            let address_label = ui.label(tl!("Address"));
            ui.add(egui::TextEdit::singleline(&mut cfg.base_url).id(egui::Id::unique(FIELDS[1])).desired_width(200.0))
                .labelled_by(address_label.id);
            ui.end_row();
            let key_label = ui.label(tl!("API key"));
            ui.horizontal_wrapped(|ui| {
                key_editor(app, ui, cfg, 150.0, key_label.id);
            });
        }
        ui.end_row();
    });
    pause_row(ui, cfg);
    let preset = provider::preset(&cfg.provider);
    if cfg.provider == "openrouter" {
        ui.checkbox(&mut cfg.openrouter_private, tl!("Private routing"))
            .on_hover_text(tl!("Ask OpenRouter to exclude endpoints that collect request data. Turning this off permits more endpoints, subject to your OpenRouter account settings."));
    }
    if !cfg.login() {
        ui.checkbox(&mut app.assistant.remember_key, tl!("Remember the key on this computer"));
    }
    for n in notes(app, cfg) {
        ui.label(RichText::new(n).small().color(t.text_dim));
    }
    if let Some(p) = preset.filter(|p| !p.key_url.is_empty() && !p.login) {
        ui.hyperlink_to(RichText::new(if p.keyless { tl!("Get it") } else { tl!("Get a key") }).small(), p.key_url);
    }
    if let Some(e) = &app.assistant.models_error {
        show_error(ui, e, t);
    }
    if cfg.login() && !cfg.key.is_empty() {
        plan_notice(app, ui, t);
    }
    if let Some(e) = &app.assistant.login_error {
        show_error(ui, e, t);
    }
}

/// The model's id, the list to choose it from once read, and the button that reads the list.
pub(crate) fn model_editor(app: &mut RustGisApp, ui: &mut Ui, cfg: &mut Config, width: f32, label: egui::Id) {
    ui.add(egui::TextEdit::singleline(&mut cfg.model).id(egui::Id::unique(FIELDS[0])).desired_width(width).hint_text(tl!("model id")))
        .labelled_by(label);
    if !app.assistant.models.is_empty() {
        egui::ComboBox::from_id_salt("assistant_models")
            .selected_text("")
            .width(24.0)
            .height(320.0)
            .show_ui(ui, |ui| {
                for m in &app.assistant.models {
                    if ui
                        .selectable_label(
                            cfg.model == *m,
                            app.assistant.catalog.iter().find(|c| c.id == *m).map_or(m.as_str(), |c| c.name.as_str()),
                        )
                        .clicked()
                    {
                        cfg.model = m.clone();
                    }
                }
            })
            .response
            .on_hover_text(tl!("Model"));
    }
    let loading = app.assistant.models_slot.is_some();
    if ui
        .add_enabled(!loading, egui::Button::new(if loading { "…" } else { "↻" }))
        .on_hover_text(tl!("List the provider's models"))
        .clicked()
    {
        let ctx = ui.ctx().clone();
        assistant::list_models(app, cfg, &ctx);
    }
}

/// How much the model thinks, from what it lists.
pub(crate) fn effort_picker(ui: &mut Ui, cfg: &mut Config, label: egui::Id) {
    egui::ComboBox::from_id_salt("assistant_effort")
        .selected_text(cfg.effort_sent().to_string())
        .show_ui(ui, |ui| {
            for effort in cfg.efforts.clone() {
                if ui.selectable_label(cfg.effort_sent() == effort, &effort).clicked() {
                    cfg.effort = effort;
                }
            }
        })
        .response
        .labelled_by(label)
        .on_hover_text(tl!("How much the model thinks before it answers. More is slower and uses more of your plan."));
}

/// The width of the key's **Show** or **Hide** button, whichever is wider: the box keeps its size.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn key_button_width(ui: &Ui) -> f32 {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let text = [tl!("Show"), tl!("Hide")]
        .map(|label| ui.painter().layout_no_wrap(label.to_owned(), font.clone(), egui::Color32::PLACEHOLDER).size().x)
        .into_iter()
        .fold(0.0, f32::max);
    (text + 2.0 * ui.spacing().button_padding.x).ceil()
}

/// The API key, hidden unless **Show** is on.
pub(crate) fn key_editor(app: &mut RustGisApp, ui: &mut Ui, cfg: &mut Config, width: f32, label: egui::Id) {
    let hint = if provider::preset(&cfg.provider).is_some_and(|p| p.keyless) { tl!("not needed") } else { tl!("paste your key") };
    let hint = if cfg.provider == "custom" { tl!("API key, if it needs one") } else { hint };
    let width = crate::widgets::fit(ui, width);
    ui.add(
        egui::TextEdit::singleline(&mut cfg.key)
            .id(egui::Id::unique(FIELDS[2]))
            .password(!app.assistant.show_key)
            .desired_width(width)
            .hint_text(hint),
    )
    .labelled_by(label);
    let eye = if app.assistant.show_key { tl!("Hide") } else { tl!("Show") };
    if ui.button(eye).clicked() {
        app.assistant.show_key = !app.assistant.show_key;
    }
}

/// What a request sends.
pub(crate) fn sent_note() -> &'static str {
    tl!("Requests send your message and the map's layer names, fields and the rows the assistant reads to the provider.")
}

/// Where the key or sign-in is kept, and what a request sends.
pub(crate) fn notes(app: &RustGisApp, cfg: &Config) -> Vec<String> {
    let preset = provider::preset(&cfg.provider);
    let mut notes = Vec::new();
    if cfg.login() {
        notes.push(sign_in_storage_note(app.assistant.account.as_ref().filter(|_| !cfg.key.is_empty())));
        notes.push(tl!("Requests go to the OpenAI API and use your ChatGPT plan.").to_string());
    } else {
        if let Some(p) = preset.filter(|p| !p.key_env.is_empty()) {
            notes.push(crate::i18n::fmt("On the desktop, the key can also come from {vars}.", &[("vars", &p.key_env.join(", "))]));
        }
        notes.push(key_storage_note(app, &cfg.provider));
    }
    notes.push(sent_note().to_owned());
    notes
}

/// After how many steps a run pauses, if it does.
pub(crate) fn pause_row(ui: &mut Ui, cfg: &mut Config) {
    ui.horizontal_wrapped(|ui| {
        let after = cfg.pause_after();
        let mut on = after.is_some();
        let hint = tl!(
            "A step is one reply of the model's that uses tools. By default, runs pause only where the provider bills each request, not on a ChatGPT plan or a model on this computer or its network."
        );
        let mut steps = after.unwrap_or(provider::METERED_STEPS);
        let label = ui.checkbox(&mut on, tl!("Pause long runs, after this many steps:")).on_hover_text(hint);
        let number = ui.add_enabled(on, egui::DragValue::new(&mut steps).range(1..=provider::MAX_PAUSE)).labelled_by(label.id);
        // Only an edit changes the choice: drawing it leaves one made explicitly as it is.
        if label.changed() || number.changed() {
            assistant::pause_choice(cfg, on.then_some(steps));
        }
        if cfg.pause != provider::Pause::ByBilling && ui.small_button(tl!("Default")).on_hover_text(hint).clicked() {
            cfg.pause = provider::Pause::ByBilling;
        }
    });
}

/// The way on from a paused run.
fn paused(app: &mut RustGisApp, ui: &mut Ui, ctx: &egui::Context) {
    if !assistant::can_continue(app) {
        return;
    }
    let limited = app.assistant.config().is_some_and(|c| c.pause_after().is_some());
    ui.horizontal_wrapped(|ui| {
        if crate::widgets::primary_button(ui, tl!("Continue"), true, vec2(84.0, 26.0)).clicked() {
            assistant::resume(app, false, ctx);
        }
        if limited
            && ui
                .button(tl!("Continue and don't pause again"))
                .on_hover_text(tl!("Runs with this provider no longer pause by their steps. The settings turn it back on."))
                .clicked()
        {
            assistant::resume(app, true, ctx);
        }
    });
}

/// Where the ChatGPT sign-in is kept, as truthfully as is known.
fn sign_in_storage_note(account: Option<&chatgpt::Account>) -> String {
    match account.map(|a| a.kept) {
        Some(chatgpt::Kept::SettingsFile) => tl!(
            "The sign-in is still kept in the app's settings folder, readable by your user account: the system keychain is unavailable, so it hasn't been moved there yet."
        ),
        Some(chatgpt::Kept::Session) => tl!(
            "The system keychain is unavailable, so this sign-in won't be remembered: it lasts until RustGIS closes."
        ),
        _ => tl!("The sign-in is kept in the system keychain, never in the app's settings or a project file."),
    }
    .to_string()
}

/// How the key or sign-in is kept, when that isn't the system keychain as asked: it is unencrypted
/// or can't be remembered. The browser has no page that says it apart from [`notes`].
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn storage_trouble(app: &RustGisApp, cfg: &Config) -> Option<String> {
    if cfg.login() {
        let account = app.assistant.account.as_ref().filter(|_| !cfg.key.is_empty());
        let kept = account.is_some_and(|a| matches!(a.kept, chatgpt::Kept::SettingsFile | chatgpt::Kept::Session));
        return kept.then(|| sign_in_storage_note(account));
    }
    let trouble = matches!(app.assistant.keys.status(&cfg.provider), Some(crate::assistantkeys::Status::Failed { .. }))
        || pref(app, &format!("assistant_key_{}", cfg.provider)).is_some();
    trouble.then(|| key_storage_note(app, &cfg.provider))
}

/// Describes actual storage, including a legacy key retained after a failed migration.
fn key_storage_note(app: &RustGisApp, provider: &str) -> String {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = provider;
        if app.assistant.remember_key {
            tl!("Saved keys are kept unencrypted in the browser's storage.").to_string()
        } else {
            tl!("The key is kept for this session only.").to_string()
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        use crate::assistantkeys::Status;
        use rustgis_engine::data::secrets::SecretError;
        let mut notes = Vec::new();
        let plaintext = pref(app, &format!("assistant_key_{provider}")).is_some();
        match app.assistant.keys.status(provider) {
            Some(Status::Stored) if app.assistant.remember_key => notes.push(tl!("The key is saved in the system keychain.")),
            Some(Status::Pending { .. }) => notes.push(tl!("Accessing the system keychain…")),
            Some(Status::Failed { error, legacy, deleting, reading }) => {
                notes.push(match error {
                    SecretError::Denied => tl!("The system keychain is locked or access was refused."),
                    SecretError::Unavailable(_) => tl!("The system keychain is unavailable."),
                    _ => tl!("The system keychain could not complete the request."),
                });
                // With no store here (a phone without one), nothing was ever saved to be read
                // or deleted.
                let store = app.services.secrets.is_some();
                if *reading && !store {
                    notes.push(tl!("A key entered now will be kept for this session only."));
                } else if *reading {
                    notes.push(tl!("A saved key could not be read. A key entered now will be kept for this session only."));
                } else if *deleting && store {
                    notes.push(tl!("RustGIS could not confirm that any previously saved key was deleted from the system keychain."));
                } else if !legacy || !plaintext {
                    notes.push(tl!("The key is kept for this session only; it has not been remembered."));
                }
            }
            _ => notes.push(tl!("The key is kept for this session only.")),
        }
        if plaintext {
            notes.push(tl!(
                "A previously saved key is still kept unencrypted in the app's preferences until it can be moved to the system keychain."
            ));
        }
        notes.join("\n")
    }
}

/// The settings' account row of a sign-in provider: who is signed in and Sign out, or
/// Continue with ChatGPT (the browser).
#[cfg(not(target_arch = "wasm32"))]
fn account_row(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens, cfg: &mut Config) {
    if signing_in(app, ui, t) || account_tools(app, ui, cfg) {
        return;
    }
    if !cfg.key.is_empty() {
        signed_in(app, ui, t, cfg);
        return;
    }
    if ui.button(tl!("Continue with ChatGPT")).clicked() {
        assistant::start_login(app, cfg, false);
    }
}

/// While the browser signs in: reopening it, its link, and Cancel. False when nothing waits.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn signing_in(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) -> bool {
    let Some(login) = &app.assistant.login else { return false };
    let (reopen, cancel) = waiting_for_browser(ui, t, &login.url);
    if reopen {
        app.ui.open_url = Some(login.browser_url.clone());
    }
    if cancel {
        app.assistant.login = None;
    }
    true
}

/// The saved accounts: choosing, adding and removing one. True when that changed the sign-in.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn account_tools(app: &mut RustGisApp, ui: &mut Ui, cfg: &mut Config) -> bool {
    let saved = assistant::accounts(app);
    let active = saved.iter().find(|c| c.client_id == cfg.client_id && c.subject == cfg.account);
    let label = active.map(chatgpt::Credentials::label).unwrap_or_else(|| tl!("Choose an account").into());
    let picker = egui::ComboBox::from_id_salt("assistant_account").selected_text(label).width(180.0).truncate().show_ui(ui, |ui| {
        for account in &saved {
            let selected = active.as_ref().is_some_and(|c| c.client_id == account.client_id && c.subject == account.subject);
            // Selecting the current row also recovers a window with an outdated sign-in.
            if ui.selectable_label(selected, account.label()).clicked() {
                assistant::choose_account(app, cfg, account, ui.ctx());
            }
        }
    });
    picker.response.clone().on_hover_text(tl!("Choose an account"));
    // Opening the list reads it again: another window or the command line may have added one.
    if picker.response.clicked() {
        app.assistant.accounts = None;
    }
    let another = ui.small_button(tl!("Use another account")).clicked();
    if another {
        assistant::start_login(app, cfg, true);
        return true;
    }
    let selected = active.map(|c| (c.client_id.clone(), c.subject.clone()));
    if let Some((client_id, subject)) = selected
        && ui
            .small_button(tl!("Remove account"))
            .on_hover_text(tl!("Signs this account out and forgets it on this computer, with its saved sign-in."))
            .clicked()
    {
        assistant::remove_account(app, cfg, &client_id, &subject, ui.ctx());
        return true;
    }
    false
}

/// Who is signed in, and Sign out.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn signed_in(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens, cfg: &mut Config) {
    let who = app.assistant.account.as_ref().map(|a| a.email.clone()).filter(|e| !e.is_empty());
    ui.label(RichText::new(who.unwrap_or_else(|| tl!("signed in").to_string())).small());
    if ui.small_button(tl!("Sign out")).clicked() && !assistant::sign_out(app, cfg, ui.ctx()) {
        return;
    }
    if app.assistant.duplicate {
        ui.label(
            RichText::new(tl!("This ChatGPT account was already saved. Next time, choose it in the list instead of adding it again."))
                .small()
                .color(t.text_dim),
        );
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn waiting_for_browser(ui: &mut Ui, t: &Tokens, url: &str) -> (bool, bool) {
    ui.spinner();
    ui.label(RichText::new(tl!("Waiting for the browser…")).small().color(t.text_dim));
    let reopen = ui.small_button(tl!("Open browser again")).clicked();
    if ui.small_button(tl!("Copy sign-in link")).clicked() {
        ui.ctx().copy_text(url.to_string());
    }
    (reopen, ui.small_button(tl!("Cancel")).clicked())
}

/// Whether the assistant may hand tasks to the agents on this computer (Claude Code, Codex,
/// Gemini CLI…) through ACP. Off unless the user turns it on; each agent's actions then wait for
/// the user's approval, unless they choose otherwise.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn local_agents_setting(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    assistant::notice_agent_access_upgrade(app);
    if let Some(a) = app.assistant.agent.as_mut() {
        a.set_agents_auto(app.assistant.agents_access == AssistantAccess::Full);
    }
    if ui.checkbox(&mut app.assistant.local_agents, tl!("Let the assistant hand tasks to agents on this computer")).changed() {
        app.assistant.agents_found = None;
        let (found, _) = app.assistant.agents_found.get_or_insert_with(rustgis_assistant::acp::installed);
        let found: Vec<_> = found.iter().map(|(spec, _)| *spec).collect();
        save_pref(app, "assistant_local_agents", if app.assistant.local_agents { "on" } else { "off" });
        let agents = if app.assistant.local_agents { found } else { Vec::new() };
        if let Some(a) = app.assistant.agent.as_mut() {
            a.set_harnesses(agents);
        }
    }
    let (found, need_node) = app.assistant.agents_found.get_or_insert_with(rustgis_assistant::acp::installed).clone();
    let note = if found.is_empty() {
        tl!("No agents that speak ACP (Claude Code, Codex, Gemini CLI, GitHub Copilot CLI, Cursor, OpenCode, goose) were found on this computer.").to_string()
    } else {
        let names: Vec<&str> = found.iter().map(|(spec, _)| spec.label).collect();
        let names = names.join(", ");
        let names = [("names", names.as_str())];
        crate::i18n::fmt("Found: {names}. Agent work is kept in Documents › RustGIS › Agent work.", &names)
    };
    ui.label(RichText::new(note).small().color(t.text_dim));
    if found.iter().any(|(spec, command)| {
        spec.adapter.is_some() && command.first().is_some_and(|c| std::path::Path::new(c).file_stem().is_some_and(|s| s == "npx"))
    }) {
        ui.label(
            RichText::new(tl!(
                "Claude Code and Codex connect through an ACP adapter. On first use, npx downloads and runs its pinned version from npm."
            ))
            .small()
            .color(t.text_dim),
        );
    }
    if !need_node.is_empty() {
        let names: Vec<&str> = need_node.iter().map(|spec| spec.label).collect();
        ui.label(
            RichText::new(crate::i18n::fmt("{names}: needs Node.js (npx) for its ACP adapter.", &[("names", &names.join(", "))]))
                .small()
                .color(t.amber),
        );
    }
    if app.assistant.local_agents || !found.is_empty() {
        ui.label(tl!("Agent access"));
        if let Some(level) = crate::assistantstart::access_choice(ui, t, tl!("Agent access"), app.assistant.agents_access) {
            assistant::set_agent_window_access(app, level);
        }
        ui.label(
            RichText::new(tl!("An agent's own shell, files and web access follow that agent's permissions.")).small().color(t.text_dim),
        );
        if app.assistant.agents_access == AssistantAccess::Full {
            ui.label(
                RichText::new(tl!("The agent's requests that offer a one-time approval are allowed automatically.")).small().color(t.red),
            );
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn skill_done(app: &mut RustGisApp, r: Result<String, String>) {
    app.assistant.skills_message = match r {
        Ok(m) if m.is_empty() => None,
        Ok(m) => Some((true, m)),
        Err(e) => Some((false, e)),
    };
    assistant::sync_skills(app, true);
}

/// Adds the picked skill file or folder and says what happened.
#[cfg(not(target_arch = "wasm32"))]
fn add_skill_path(app: &mut RustGisApp, picked: Option<String>) -> Result<serde_json::Value, String> {
    let Some(path) = picked else { return Ok(serde_json::Value::Null) };
    let r = rustgis_assistant::skills::add(&rustgis_assistant::skills::Places::here(), std::path::Path::new(&path))
        .map(|names| crate::i18n::fmt("Added: {names}", &[("names", &names.join(", "))]));
    skill_done(app, r);
    Ok(serde_json::Value::Null)
}

/// The Skills list: every skill and where it comes from, a switch for each, and adding and
/// removing the user's (desktop).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn skills_setting(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    use rustgis_assistant::skills::{self, Places, Source};
    ui.collapsing(tl!("Skills"), |ui| {
        // Read once and kept; each frame copies only what the rows show (not the skills' bodies),
        // and the folders are looked up only when something is done.
        let (listed, problems) = app.assistant.skills_list.get_or_insert_with(|| skills::list(&Places::here()));
        let rows: Vec<(String, String, Source, bool)> =
            listed.iter().map(|l| (l.skill.name.clone(), l.skill.description.clone(), l.skill.source.clone(), l.on)).collect();
        let problems = problems.clone();
        let mut done: Option<Result<String, String>> = None;
        for (name, description, source, on) in &rows {
            ui.push_id((name, format!("{source:?}")), |ui| { ui.horizontal(|ui| {
                let mut on = *on;
                if ui.checkbox(&mut on, name).on_hover_text(description).changed() {
                    done = Some(skills::set_source_enabled(&Places::here(), name, source, on).map(|()| String::new()));
                }
                let from = match source {
                    Source::BuiltIn => tl!("Built in"),
                    Source::Plugin(_) => tl!("Plugin"),
                    Source::User(_) => tl!("Yours"),
                    Source::Shared(_) => tl!("Shared"),
                };
                ui.label(RichText::new(from).small().color(t.text_dim));
                if matches!(source, Source::User(_)) && ui.small_button(tl!("Remove")).clicked() {
                    done = Some(skills::remove(&Places::here(), name).map(|()| String::new()));
                }
            }); });
        }
        for p in &problems {
            ui.label(RichText::new(p).small().color(t.red));
        }
        // Wrapped, so the buttons never widen the settings past the pane.
        ui.horizontal_wrapped(|ui| {
            if ui.button(tl!("Add skill…")).clicked() {
                let _ = app.ask_open_file(
                    Some(tl!("Add skill…")),
                    &["md", "zip"],
                    Some(tl!("Skill (SKILL.md or .zip)")),
                    add_skill_path,
                );
            }
            if ui.button(tl!("Add folder…")).clicked() {
                let _ = app.ask_folder(Some(tl!("Add folder…")), add_skill_path);
            }
            if ui.button(tl!("Open folder")).clicked()
                && let Some(dir) = Places::here().user
            {
                let opened = std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display())).and_then(|()| crate::open_with_system(&dir));
                if let Err(e) = opened {
                    done = Some(Err(e));
                }
            }
            // Skills added to the folder by hand.
            if ui.button(tl!("Refresh")).clicked() {
                done = Some(Ok(String::new()));
            }
        });
        ui.label(
            RichText::new(tl!(
                "Your skills are kept in the skills folder of the app's settings folder. Shared skills (~/.agents/skills) are off until you turn them on."
            ))
            .small()
            .color(t.text_dim),
        );
        if let Some(r) = done {
            skill_done(app, r);
        }
        if let Some((ok, m)) = &app.assistant.skills_message {
            ui.label(RichText::new(m).small().color(if *ok { t.text_dim } else { t.red }));
        }
    });
}

/// Recovery text is translated; server diagnostics retain their original wording.
pub(crate) fn show_error(ui: &mut Ui, error: &rustgis_assistant::Error, t: &Tokens) {
    ui.label(RichText::new(tl!(error.message())).small().color(t.red));
    if error.recovery == rustgis_assistant::Recovery::Usage
        && crate::widgets::primary_button(ui, tl!("Weekly usage"), true, vec2(160.0, 26.0)).clicked()
    {
        ui.ctx().open_url(egui::OpenUrl::new_tab(chatgpt::USAGE_URL));
    }
    if error.status.is_some() || error.recovery != rustgis_assistant::Recovery::Other {
        ui.collapsing(tl!("Diagnostics"), |ui| {
            ui.label(&error.detail);
            if let Some(status) = error.status {
                ui.monospace(format!("HTTP {status}"));
            }
            for diagnostic in [&error.code, &error.param, &error.request_id].into_iter().flatten() {
                ui.monospace(diagnostic);
            }
        });
    }
}

/// While a ChatGPT plan is in use: saying so, with a link to its usage settings, and after the
/// first sign-in, a confirmation to dismiss.
pub(crate) fn plan_notice(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    if app.assistant.welcome {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.label(RichText::new(tl!("You're using your ChatGPT plan")).font(semibold(12.5)));
            ui.label(
                RichText::new(tl!("Eligible requests in RustGIS use your ChatGPT plan. You can manage usage in ChatGPT settings."))
                    .small()
                    .color(t.text_dim),
            );
            if ui.button(tl!("Got it")).clicked() {
                app.assistant.welcome = false;
                save_pref(app, "assistant_chatgpt_welcomed", "on");
            }
        });
    }
    plan_line(ui, t);
}

/// "Using ChatGPT plan · Weekly usage", near the composer and in the settings.
fn plan_line(ui: &mut Ui, t: &Tokens) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(tl!("Using ChatGPT plan")).small().color(t.text_dim));
        ui.hyperlink_to(RichText::new(tl!("Weekly usage")).small(), chatgpt::USAGE_URL);
    });
}

#[cfg(target_arch = "wasm32")]
fn account_row(_app: &mut RustGisApp, ui: &mut Ui, t: &Tokens, _cfg: &mut Config) {
    ui.label(RichText::new(tl!("Signing in with ChatGPT works in the desktop app.")).small().color(t.text_dim));
}

/// What the assistant runs without asking, above the message box, and while it has full access, a
/// warning with the way back.
fn access_row(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    let held = assistant::access(app);
    let mut chosen = held;
    // A pick saves even the level shown: Ask stands in for a saved value this version doesn't know.
    let mut picked = false;
    let mine = tl!("For the assistant in this pane. Connected agents and agent windows keep their own settings.");
    let explain = |level| crate::i18n::fmt("{access}\n{scope}", &[("access", assistant::access_explanation(level)), ("scope", mine)]);
    ui.horizontal(|ui| {
        let label = ui.label(RichText::new(tl!("Access")).small().color(t.text_dim)).on_hover_text(mine);
        let name = assistant::access_choices().into_iter().find(|(a, _)| *a == held).map_or("", |(_, name)| name);
        egui::ComboBox::from_id_salt("assistant_access")
            .selected_text(RichText::new(name).small())
            .width((ui.available_width() - ui.spacing().button_padding.x * 2.0).clamp(0.0, 200.0))
            .truncate()
            .show_ui(ui, |ui| {
                for (level, name) in assistant::access_choices() {
                    picked |= ui.selectable_value(&mut chosen, level, name).on_hover_text(explain(level)).clicked();
                }
            })
            .response
            .labelled_by(label.id)
            .on_hover_text(explain(held));
    });
    if let Some((note, color)) = assistant::access_note(app, t) {
        ui.add(egui::Label::new(RichText::new(note).small().color(color)).wrap());
    }
    if held == AssistantAccess::Full {
        egui::Frame::NONE.fill(t.red.gamma_multiply(0.12)).corner_radius(6).inner_margin(6).stroke(egui::Stroke::new(1.0, t.red)).show(
            ui,
            |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(tl!("Assistant has full access")).small().color(t.red))
                        .on_hover_text(assistant::access_explanation(held));
                    if ui.small_button(tl!("Back to Ask")).clicked() {
                        chosen = AssistantAccess::Ask;
                    }
                });
            },
        );
    }
    if picked || chosen != held {
        assistant::set_access(app, chosen);
    }
}

/// The input box's least height (two lines), and how tall it grows with text before it scrolls.
const INPUT_HEIGHT: f32 = 44.0;
const INPUT_GROWS: f32 = 160.0;

/// Whether something is open over the conversation: the settings, or the connect view.
fn covered(app: &RustGisApp) -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    if app.connect.view || app.assistant.start.shown {
        return true;
    }
    app.assistant.settings
}

/// Start at the top and discard any momentum saved by the old scroll area.
fn reset_scroll(ui: &Ui, salt: impl egui::AsIdSalt) {
    let id = ui.make_persistent_id(egui::IdSalt::new(salt));
    ui.data_mut(|d| d.remove::<egui::scroll_area::State>(id));
}

/// In a pane too short for a whole approval card and what is open over the conversation: that an
/// action waits, a way back to it, and Decline. It is never allowed unseen.
fn waiting_note(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens, asked: &rustgis_assistant::Asking, ctx: &egui::Context) {
    egui::Frame::NONE.fill(t.amber.gamma_multiply(0.15)).corner_radius(6).inner_margin(8).stroke(egui::Stroke::new(1.0, t.amber)).show(
        ui,
        |ui| {
            ui.label(RichText::new(tl!("An action is waiting for your approval.")).font(semibold(12.5)));
            ui.push_id(("assistant_waiting_buttons", asked), |ui| {
                ui.horizontal(|ui| {
                    if crate::widgets::primary_button(ui, tl!("Review it"), true, vec2(70.0, 26.0)).clicked() {
                        #[cfg(not(target_arch = "wasm32"))]
                        {
                            app.connect.view = false;
                            app.assistant.start.shown = false;
                            crate::assistantstart::left_settings(app);
                        }
                        if app.assistant.settings {
                            assistant::toggle_settings(app);
                        }
                        app.assistant.reset_approval_scroll = true;
                    }
                    if ui.button(tl!("Decline")).clicked() {
                        app.assistant.always = false;
                        assistant::decide(app, asked, false, false, ctx);
                    }
                });
            });
        },
    );
}

fn composer(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens, busy: bool, ctx: &egui::Context, room: f32) {
    let waiting = assistant::pending(app);
    let reset_approval_scroll = std::mem::take(&mut app.assistant.reset_approval_scroll);
    let approving = waiting.is_some();
    // A long list of agent threads must leave room for the pending approval.
    #[cfg(not(target_arch = "wasm32"))]
    if approving && app.assistant.threads.count() > 0 {
        egui::ScrollArea::vertical()
            .id_salt("assistant_thread_list")
            .max_height(ui.available_height() * 0.25)
            .min_scrolled_height(0.0)
            .show(ui, |ui| crate::agentthreads::list(app, ui, t));
    } else {
        crate::agentthreads::list(app, ui, t);
    }
    let most = (ui.ctx().content_rect().height() * 0.5).max(INPUT_HEIGHT);
    let covered = covered(app);
    if let Some(approval) = waiting.as_ref().filter(|_| covered && room < COMPACT_APPROVAL_ROOM) {
        waiting_note(app, ui, t, &approval.asked, ctx);
        ui.add_space(6.0);
    } else if let Some(approval) = waiting {
        // An action waiting for approval comes first.
        let Approval { what, why, can_always, asked, .. } = &approval;
        // The tick is this approval's: another's, answered or not, isn't carried over to it.
        if app.assistant.always_for.as_ref() != Some(asked) {
            app.assistant.always = false;
            app.assistant.always_for = Some(asked.clone());
        }
        // Budget the details after the thread rows and the resized message box. In a tight
        // pane, the details may shrink further so the answer buttons still fit.
        let room = ui.available_height();
        let input_extra = app.assistant.input_height.clamp(INPUT_HEIGHT, most) - INPUT_HEIGHT;
        let free = room - CARD_AND_BOX - input_extra;
        let limit = if covered { CARD_DETAILS_KEPT } else { CARD_DETAILS_MOST };
        // A short pane or tall message box needs the checkbox to scroll with the details,
        // leaving room for the answer buttons and composer controls.
        let tight = free < 0.0;
        let controls_room = if tight { CARD_CONTROLS_ROOM - 28.0 } else { CARD_CONTROLS_ROOM };
        let details = free.clamp(CARD_DETAILS_LEAST, limit).min((room - controls_room).max(24.0));
        let remember = |ui: &mut Ui, always: &mut bool| {
            if *can_always {
                ui.checkbox(always, tl!("Don't ask again for exactly this action"));
            }
        };
        // Plugin commands, scripts and replacing the project are asked about every time.
        if !can_always {
            app.assistant.always = false;
        }
        egui::Frame::NONE.fill(t.amber.gamma_multiply(0.15)).corner_radius(6).inner_margin(8).stroke(egui::Stroke::new(1.0, t.amber)).show(
            ui,
            |ui| {
                ui.label(RichText::new(tl!("Allow this action?")).font(semibold(12.5)));
                let salt = ("assistant_approval", what, why);
                if reset_approval_scroll {
                    reset_scroll(ui, salt);
                }
                egui::ScrollArea::vertical().max_height(details).min_scrolled_height(details).id_salt(salt).show(ui, |ui| {
                    approval_details(ui, app, &approval);
                    if tight {
                        remember(ui, &mut app.assistant.always);
                    }
                });
                if !tight {
                    remember(ui, &mut app.assistant.always);
                }
                // The buttons are this approval's own: a click begun on another's isn't one on them.
                ui.push_id(("assistant_approval_buttons", asked), |ui| {
                    ui.horizontal(|ui| {
                        let allow = crate::widgets::primary_button(ui, tl!("Allow"), true, vec2(70.0, 26.0)).clicked();
                        let deny = ui.button(tl!("Decline")).clicked();
                        if allow || deny {
                            // Answered either way, the tick is gone with its approval.
                            let always = std::mem::take(&mut app.assistant.always);
                            assistant::decide(app, asked, allow, always, ctx);
                        }
                    });
                });
            },
        );
        ui.add_space(6.0);
    }
    if app.assistant.config().is_some_and(|c| c.login() && !c.key.is_empty()) {
        plan_line(ui, t);
    }
    access_row(app, ui, t);
    let id = egui::Id::unique("assistant_input");
    // Enter sends; Shift+Enter starts a new line.
    let focused = ui.memory(|m| m.has_focus(id));
    crate::assistantpictures::poll(app, ui, focused);
    let mut submit = false;
    if focused && !busy {
        submit = ui.input_mut(crate::take_send_key);
        // Up and Down step through earlier messages while the box holds one of them (or nothing).
        let shown = app.assistant.history_pos.and_then(|p| app.assistant.history.get(p)).is_some_and(|h| *h == app.assistant.input);
        if app.assistant.input.is_empty() || shown {
            let n = app.assistant.history.len();
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)) && n > 0 {
                let p = app.assistant.history_pos.map_or(n - 1, |p| p.saturating_sub(1));
                app.assistant.history_pos = Some(p);
                app.assistant.input = app.assistant.history.get(p).cloned().unwrap_or_default();
            } else if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown))
                && let Some(p) = app.assistant.history_pos
            {
                app.assistant.history_pos = (p + 1 < n).then_some(p + 1);
                app.assistant.input = app.assistant.history_pos.and_then(|p| app.assistant.history.get(p)).cloned().unwrap_or_default();
            }
        }
    }
    crate::assistantpictures::chips(app, ui, t);
    // A grip above the box: dragging it up makes the box taller, up to half the window.
    let (grip, drag) = ui.allocate_exact_size(vec2(ui.available_width(), 8.0), egui::Sense::drag());
    let drag = drag.on_hover_cursor(egui::CursorIcon::ResizeVertical).on_hover_text(tl!("Drag to resize the message box"));
    if drag.dragged() {
        app.assistant.input_height = (app.assistant.input_height.max(INPUT_HEIGHT) - drag.drag_delta().y).clamp(INPUT_HEIGHT, most);
    }
    let color = if drag.hovered() || drag.dragged() { t.text } else { t.text_dim.gamma_multiply(0.6) };
    ui.painter().line_segment([grip.center() - vec2(14.0, 0.0), grip.center() + vec2(14.0, 0.0)], egui::Stroke::new(2.0, color));
    let height = app.assistant.input_height.clamp(INPUT_HEIGHT, most);
    let mut limit = height.max(INPUT_GROWS).min(most);
    if approving {
        // Keep the composer footer visible and retain the preferred height for after approval.
        const FOOTER_ROOM: f32 = 36.0;
        limit = limit.min((ui.available_height() - FOOTER_ROOM).max(INPUT_HEIGHT));
    }
    // The box grows with what is typed, past the height set, then scrolls.
    let edit = egui::ScrollArea::vertical()
        .id_salt("assistant_input_scroll")
        .min_scrolled_height(INPUT_HEIGHT)
        .max_height(limit)
        .show(ui, |ui| {
            egui::TextEdit::multiline(&mut app.assistant.input)
                .id(id)
                .desired_rows(2)
                .desired_width(f32::INFINITY)
                .min_size(vec2(0.0, height.min(limit)))
                .font(regular(13.0))
                .hint_text(tl!("Ask about the map, or tell it what to do…"))
                .show(ui)
        })
        .inner;
    if !submit
        && !busy
        && !approving
        && (focused || edit.response.response.has_focus())
        && app.assistant.config().is_some_and(|config| config.missing().is_none())
    {
        crate::assistantmentions::for_edit(ui, &app.session, &mut app.assistant.input, &edit, 24.0);
    }
    ui.horizontal(|ui| {
        // Room for the button; the hint gives way in long languages.
        let w = (ui.available_width() - 116.0).max(0.0);
        ui.allocate_ui(vec2(w, 20.0), |ui| {
            ui.add(egui::Label::new(RichText::new(tl!("Enter to send, Shift+Enter for a new line")).small().color(t.text_dim)).truncate());
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if busy {
                if ui.button(tl!("Stop")).clicked() {
                    assistant::stop(app);
                }
            } else {
                // A message is its text, its pictures or both, once its pictures are read.
                let pictures = &app.assistant.pictures;
                let can = (!app.assistant.input.trim().is_empty() || pictures.any()) && !pictures.reading();
                if crate::widgets::primary_button(ui, tl!("Send"), can, vec2(64.0, 26.0)).clicked() {
                    submit = true;
                }
                crate::assistantpictures::button(app, ui);
            }
        });
    });
    // Enter waits for a picture still being read.
    if submit && !busy && !app.assistant.pictures.reading() {
        let text = app.assistant.input.clone();
        send(app, text, ctx);
        ui.memory_mut(|m| m.request_focus(id));
    }
}

/// What an approval is about, as the card asking for it shows it: the engine's structured card,
/// or the action in words with why it is asked about.
pub fn approval_details(ui: &mut Ui, app: &RustGisApp, approval: &Approval) {
    if let Some(review) = &approval.review {
        crate::approvalcard::show(ui, &app.session.registry, review);
    } else {
        // Legacy requests have no structured review: keep all their context visible.
        ui.label(
            RichText::new(crate::i18n::fmt("The assistant wants to run this, and {why}:", &[("why", tl_raw!(&approval.why))])).small(),
        );
        ui.add(egui::Label::new(RichText::new(&approval.what).monospace().small()).wrap());
    }
}

/// The Markdown of a reply, identified by its place in the conversation.
pub fn reply(ui: &mut Ui, text: &str, t: &Tokens, i: usize, touch: bool) {
    markdown(ui, text, t, ui.scope_id().with(("assistant_md", i)), touch);
}

/// A complete reply and its action row. Returns whether its history icon was clicked.
pub fn complete_reply(app: &RustGisApp, ui: &mut Ui, text: &str, t: &Tokens, i: usize, touch: bool) -> bool {
    reply(ui, text, t, i, touch);
    ui.horizontal_wrapped(|ui| {
        let history = assistant::reply_history_icon(app, ui, i, touch);
        copy_icon(ui, tl!("Copy reply"), text, t, touch);
        history
    })
    .inner
}

/// Expanded details of a tool call, shared by the desktop pane and phone sheet.
pub fn tool_details(ui: &mut Ui, t: &Tokens, call: &str, summary: &str, result: &str) {
    ui.label(crate::i18n::display(call));
    ui.label(RichText::new(summary).monospace().small());
    let mut chars = result.char_indices();
    let end = chars.nth(2000).map_or(result.len(), |(end, _)| end);
    ui.label(RichText::new(result.get(..end).unwrap_or(result)).monospace().small().color(t.text_dim));
    if end < result.len() {
        // The iterator has already stepped past the first omitted character.
        let left = chars.count() + 1;
        let more = crate::i18n::fmt("… and {n} more characters.", &[("n", &assistant::count_text(left as u64))]);
        ui.label(RichText::new(more).small().italics().color(t.text_dim));
    }
}

/// An error of the assistant's: what went wrong, a way out where there is one, and its diagnostics.
pub fn error(ui: &mut Ui, e: &rustgis_assistant::Error, t: &Tokens) {
    show_error(ui, e, t);
}

/// One entry of the conversation, `i` its place in it.
fn entry(app: &RustGisApp, ui: &mut Ui, t: &Tokens, i: usize, e: &Entry) {
    match e {
        // A message of pictures alone: its notes say them.
        Entry::User(text) if text.is_empty() => {}
        Entry::User(text) => {
            ui.add_space(6.0);
            ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                egui::Frame::NONE.fill(t.selection).corner_radius(8).inner_margin(egui::Margin::symmetric(10, 6)).show(ui, |ui| {
                    ui.set_max_width(ui.available_width() * 0.85);
                    ui.add(egui::Label::new(RichText::new(text).color(t.text)).halign(Align::LEFT));
                });
            });
            ui.add_space(4.0);
        }
        Entry::Assistant(_) => {}
        Entry::Tool { name, summary, result, error } => {
            let (mark, col) = if *error { ("✗", t.red) } else { ("✓", t.green) };
            let call = assistant::plain_call(app, name, summary);
            let head = format!("{mark} {call}");
            // A call's header never wraps: it is cut to the room there is. Opened, it shows the whole call.
            let head = header(ui, &crate::i18n::display(&head), col, egui::TextWrapMode::Truncate);
            egui::CollapsingHeader::new(head).id_salt(("assistant_tool", i, name, summary.as_str())).show(ui, |ui| {
                tool_details(ui, t, &call, summary, result);
            });
        }
        Entry::Error(e) => show_error(ui, e, t),
        Entry::Note(n) => {
            ui.label(RichText::new(crate::i18n::note(n)).small().italics().color(t.text_dim));
        }
    }
}

/// The line calls share, which opens to a line for each.
fn shared_steps(app: &RustGisApp, ui: &mut Ui, t: &Tokens, steps: &assistant::Steps<'_>) {
    // Wrapped, so the counts are never cut off.
    let head = header(ui, &assistant::steps_line(app, steps), t.text_dim, egui::TextWrapMode::Wrap);
    // By the first call's place, which stays as more join.
    let first = steps.calls.first().map(|(i, _)| *i);
    egui::CollapsingHeader::new(head).id_salt(("assistant_steps", first)).show(ui, |ui| {
        for (i, e) in &steps.calls {
            entry(app, ui, t, *i, e);
        }
    });
}

/// A collapsing header's text, laid out in the room the header has.
fn header(ui: &Ui, text: &str, color: egui::Color32, wrap: egui::TextWrapMode) -> std::sync::Arc<egui::Galley> {
    let room = (ui.available_width() - ui.spacing().indent - ui.spacing().button_padding.x).max(0.0);
    egui::WidgetText::from(RichText::new(text).small().color(color)).into_galley(ui, Some(wrap), room, egui::TextStyle::Button)
}

/// Suggestions while the conversation is empty; else its lines, the tokens line, the way on from a
/// pause and the reply on its way.
fn transcript(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens, ctx: &egui::Context) {
    if app.assistant.config().is_none() {
        return;
    }
    if app.assistant.messages().is_empty() {
        // First, so a short pane shows it.
        #[cfg(not(target_arch = "wasm32"))]
        crate::connectui::offer(app, ui, t);
        ui.label(RichText::new(tl!("Ask a question about your data, or describe what to do with the map. The assistant runs RustGIS commands for you. Changes to the project can be undone; files it writes can't.")).color(t.text_dim));
        ui.add_space(8.0);
        let mut chosen = None;
        for s in SUGGESTIONS {
            // Wrapped: a suggestion is wider than a narrow pane.
            let b = egui::Button::new(RichText::new(tl!(s)).small()).corner_radius(12).wrap();
            if ui.add(b).clicked() {
                chosen = Some(tl!(s).to_string());
            }
        }
        if let Some(text) = chosen {
            send(app, text, ctx);
        }
        return;
    }
    let mut undo = None;
    for line in assistant::lines(app) {
        let index = match line {
            assistant::Line::Entry(i, Entry::Assistant(text)) => {
                let clicked = complete_reply(app, ui, text, t, i, false);
                ui.add_space(4.0);
                if clicked {
                    undo = Some(i);
                }
                None
            }
            assistant::Line::Entry(i, e) => {
                entry(app, ui, t, i, e);
                Some(i)
            }
            assistant::Line::Steps(steps) => {
                shared_steps(app, ui, t, &steps);
                steps.calls.last().map(|(i, _)| *i)
            }
        };
        if let Some(index) = index
            && assistant::reply_history_icon(app, ui, index, false)
        {
            undo = Some(index);
        }
    }
    if let Some(index) = undo {
        assistant::apply_reply_history(app, index, ui.ctx());
    }
    if !app.assistant.busy()
        && let Some(line) = app.assistant.usage_line()
    {
        ui.label(RichText::new(line).small().color(t.text_dim));
    }
    paused(app, ui, ctx);
    if app.assistant.waiting() {
        // The reply so far, as it streams in.
        if let Some(text) = app.assistant.preview() {
            reply(ui, text, t, app.assistant.messages().len(), false);
            ui.spinner();
            return;
        }
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(RichText::new(tl!("Thinking…")).small().color(t.text_dim));
        });
    }
}

// ---------------------------------------------------------------------------------------------
// A small Markdown renderer: headings, lists, quotes, code blocks, rules, tables (in columns),
// **bold**, *italic*, `code`, links (shown as text) and common TeX symbols such as `$\rightarrow$`.
// Model output is text, never markup to run.

/// `id` stays the same while a reply streams in, so its scroll areas keep their positions.
fn markdown(ui: &mut Ui, text: &str, t: &Tokens, id: egui::Id, touch: bool) {
    // A fence's length, language tag and the byte offset of its first line.
    let mut code = None;
    let mut blocks = 0;
    let mut offset = 0;
    // A table's rows are gathered and drawn together, so its columns line up.
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut header = false;
    // Each table's place in the reply, so two keep scroll positions of their own.
    let mut tables = 0;
    for source in text.split_inclusive('\n') {
        let start = offset;
        offset += source.len();
        let line = source.strip_suffix("\r\n").or_else(|| source.strip_suffix('\n')).unwrap_or(source);
        let trimmed = line.trim_start();
        if code.is_none() && trimmed.starts_with('|') {
            // The divider under the first row makes that row the header; a row of dashes later
            // (`| - |`) is data.
            if rows.len() == 1 && !header && is_divider(line.trim()) {
                header = true;
            } else {
                rows.push(table_cells(line.trim()));
            }
            continue;
        }
        if !rows.is_empty() {
            table(ui, &std::mem::take(&mut rows), header, id.with(("table", tables)), t);
            header = false;
            tables += 1;
        }
        let fence = trimmed.bytes().take_while(|&c| c == b'`').count();
        if let Some((length, language, body)) = code {
            if fence >= length && trimmed.get(fence..).is_some_and(|tail| tail.trim().is_empty()) {
                let body = text.get(body..start).unwrap_or("");
                let body = body.strip_suffix("\r\n").or_else(|| body.strip_suffix('\n')).unwrap_or(body);
                code_block(ui, body, language, t, id.with(("code", blocks)), touch);
                code = None;
                blocks += 1;
            }
            continue;
        }
        if fence >= 3
            && let Some(language) = trimmed.get(fence..)
            && !language.contains('`')
        {
            code = Some((fence, language.trim(), offset));
            continue;
        }
        // A few levels at most: a reply indented further would push its text out of the pane.
        let indent = ((line.len() - trimmed.len()) as f32 * 4.0).min(48.0);
        if trimmed.is_empty() {
            ui.add_space(4.0);
        } else if is_rule(trimmed) {
            ui.separator();
        } else if let Some((heading, size)) = heading(trimmed) {
            ui.add_space(2.0);
            inline_label(ui, heading, t, size, true);
        } else if let Some(item) = ["- ", "* ", "+ "].iter().find_map(|p| trimmed.strip_prefix(p)) {
            let (mark, item) = if let Some(item) = item.strip_prefix("[ ] ") {
                ("□", item)
            } else if let Some(item) = item.strip_prefix("[x] ").or_else(|| item.strip_prefix("[X] ")) {
                ("☑", item)
            } else {
                ("•", item)
            };
            bullet(ui, indent, mark, item, t);
        } else if let Some((mark, item)) = numbered(trimmed) {
            bullet(ui, indent, mark, item, t);
        } else if let Some(q) = trimmed.strip_prefix("> ") {
            ui.horizontal(|ui| {
                ui.add_space(4.0);
                ui.label(RichText::new("▎").color(t.border_strong));
                inline_label(ui, q, t, 13.0, false);
            });
        } else {
            inline_label(ui, trimmed, t, 13.0, false);
        }
    }
    if !rows.is_empty() {
        table(ui, &rows, header, id.with(("table", tables)), t);
    }
    if let Some((_, language, body)) = code {
        let body = text.get(body..).unwrap_or("");
        let body = body.strip_suffix("\r\n").or_else(|| body.strip_suffix('\n')).unwrap_or(body);
        code_block(ui, body, language, t, id.with(("code", blocks)), touch);
    }
}

/// `---`, `***` or `___` (three or more, spaces allowed) alone on a line.
fn is_rule(s: &str) -> bool {
    let mut marks = s.chars().filter(|c| *c != ' ');
    let first = marks.next();
    matches!(first, Some('-' | '*' | '_')) && marks.clone().count() >= 2 && marks.all(|c| Some(c) == first)
}

/// A table row's cells. One `|` at each end is the row's edge, so `||x|` is an empty cell and `x`;
/// a `\|` is a `|` in its cell.
fn table_cells(s: &str) -> Vec<String> {
    let s = s.trim();
    let s = s.strip_prefix('|').unwrap_or(s);
    let s = if s.ends_with("\\|") { s } else { s.strip_suffix('|').unwrap_or(s) };
    let mut cells = vec![String::new()];
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '|' {
            cells.push(String::new());
            continue;
        }
        let c = if c == '\\' && chars.peek() == Some(&'|') { chars.next().unwrap_or(c) } else { c };
        if let Some(cell) = cells.last_mut() {
            cell.push(c);
        }
    }
    cells.iter().map(|c| c.trim().to_string()).collect()
}

/// The divider row under a table's header: each cell dashes, a `:` at either end allowed (`|---|:-:|`).
fn is_divider(s: &str) -> bool {
    table_cells(s).iter().all(|cell| {
        let dashes = cell.strip_prefix(':').unwrap_or(cell);
        let dashes = dashes.strip_suffix(':').unwrap_or(dashes);
        !dashes.is_empty() && dashes.chars().all(|c| c == '-')
    })
}

/// A cell's room beside its text, each side.
const CELL_PAD: f32 = 6.0;

/// A table in columns, its lines drawn; a cell's text wraps when the table is wider than the pane.
fn table(ui: &mut Ui, rows: &[Vec<String>], header: bool, id: egui::Id, t: &Tokens) {
    let cols = rows.iter().map(Vec::len).max().unwrap_or(0);
    if cols == 0 {
        return;
    }
    // Each column's width with its text on one line.
    let natural: Vec<f32> = (0..cols)
        .map(|c| {
            let widest =
                rows.iter().enumerate().filter_map(|(r, row)| row.get(c).map(|text| (r, text.as_str()))).fold(0.0, |w: f32, (r, text)| {
                    let (mut job, _) = inline(ui, text, t, 13.0, header && r == 0);
                    job.wrap.max_width = f32::INFINITY;
                    w.max(ui.fonts_mut(|f| f.layout_job(job)).size().x)
                });
            widest + 2.0 * CELL_PAD
        })
        .collect();
    // The frame's line takes a point each side.
    let room = ui.available_width() - 2.0;
    let widths = share_widths(&natural, room);
    // Columns too many to fit even at their narrowest keep their own widths (none wider than the
    // pane) and scroll sideways, rather than wrap a few characters a line or widen the pane.
    if widths.iter().sum::<f32>() > room {
        let widths: Vec<f32> = natural.iter().map(|w| w.min(room)).collect();
        egui::ScrollArea::horizontal().id_salt(id).show(ui, |ui| table_grid(ui, rows, header, &widths, t));
    } else {
        table_grid(ui, rows, header, &widths, t);
    }
}

fn table_grid(ui: &mut Ui, rows: &[Vec<String>], header: bool, widths: &[f32], t: &Tokens) {
    let cols = widths.len();
    let line = egui::Stroke::new(1.0, t.border);
    egui::Frame::NONE.stroke(line).show(ui, |ui| {
        ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
        for (r, row) in rows.iter().enumerate() {
            let head = header && r == 0;
            let rect = ui
                .horizontal_top(|ui| {
                    for (c, w) in widths.iter().enumerate() {
                        let text = row.get(c).map_or("", String::as_str);
                        let fill = if head { t.input } else { egui::Color32::TRANSPARENT };
                        egui::Frame::NONE.fill(fill).inner_margin(egui::Margin::symmetric(CELL_PAD as i8, 3)).show(ui, |ui| {
                            ui.set_width((w - 2.0 * CELL_PAD).max(0.0));
                            inline_label(ui, text, t, 13.0, head);
                        });
                    }
                })
                .response
                .rect;
            let mut x = rect.left();
            for w in widths.iter().take(cols.saturating_sub(1)) {
                x += w;
                ui.painter().vline(x, rect.y_range(), line);
            }
            if r + 1 < rows.len() {
                ui.painter().hline(rect.x_range(), rect.bottom(), line);
            }
        }
    });
}

/// Column widths that fit `room`: a column narrower than an equal share keeps its width, and the
/// others share what is left equally (never narrower than a few characters).
fn share_widths(natural: &[f32], room: f32) -> Vec<f32> {
    let mut widths = natural.to_vec();
    if natural.iter().sum::<f32>() <= room {
        return widths;
    }
    let mut left = room;
    let mut open: Vec<usize> = (0..natural.len()).collect();
    while !open.is_empty() {
        let share = left / open.len() as f32;
        let (fit, wide): (Vec<usize>, Vec<usize>) = open.iter().partition(|&&c| natural[c] <= share);
        if fit.is_empty() {
            for c in wide {
                widths[c] = share.max(2.0 * CELL_PAD + 24.0);
            }
            break;
        }
        left -= fit.iter().map(|&c| natural[c]).sum::<f32>();
        open = wide;
    }
    widths
}

/// A `$…$` span of known TeX symbols at the start of `s`: its characters and the text after it.
/// As in Pandoc: no space just inside either `$`, no digit just after the closing one, so
/// `$5 \times 3 and $10` is money, not TeX.
fn tex_span(s: &str) -> Option<(String, &str)> {
    let end = s.strip_prefix('$')?.find('$')?;
    let tex = s.get(1..1 + end)?;
    let tail = s.get(end + 2..)?;
    if tex.starts_with(char::is_whitespace) || tex.ends_with(char::is_whitespace) || tail.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    Some((tex_symbols(tex)?, tail))
}

/// The TeX between `$…$` with its symbol commands as characters (`\rightarrow 3` → `→ 3`), or
/// None when there is no command or one this doesn't know, so `$5 and $10` stays as written.
fn tex_symbols(s: &str) -> Option<String> {
    let mut out = String::new();
    let mut any = false;
    let mut rest = s;
    while let Some(c) = rest.chars().next() {
        if c == '\\' {
            let name: String = rest.get(1..).unwrap_or("").chars().take_while(char::is_ascii_alphabetic).collect();
            let symbol = match name.as_str() {
                "rightarrow" | "to" => "→",
                "leftarrow" | "gets" => "←",
                "leftrightarrow" => "↔",
                "Rightarrow" | "implies" => "⇒",
                "Leftarrow" => "⇐",
                "Leftrightarrow" | "iff" => "⇔",
                "uparrow" => "↑",
                "downarrow" => "↓",
                "times" => "×",
                "div" => "÷",
                "pm" => "±",
                "cdot" => "·",
                "le" | "leq" => "≤",
                "ge" | "geq" => "≥",
                "neq" | "ne" => "≠",
                "approx" => "≈",
                "infty" => "∞",
                "degree" => "°",
                _ => return None,
            };
            out.push_str(symbol);
            any = true;
            rest = rest.get(1 + name.len()..).unwrap_or("");
        } else {
            out.push(c);
            rest = rest.get(c.len_utf8()..).unwrap_or("");
        }
    }
    any.then(|| out.trim().to_string())
}

fn heading(s: &str) -> Option<(&str, f32)> {
    let level = s.bytes().take_while(|&c| c == b'#').count();
    let size = match level {
        1 => 20.0,
        2 => 17.0,
        3..=6 => 14.0,
        _ => return None,
    };
    Some((s.get(level..)?.strip_prefix(' ')?, size))
}

fn numbered(s: &str) -> Option<(&str, &str)> {
    let digits = s.bytes().take_while(u8::is_ascii_digit).count();
    let tail = s.get(digits..)?;
    if !(1..=3).contains(&digits) || !(tail.starts_with(". ") || tail.starts_with(") ")) {
        return None;
    }
    Some((s.get(..digits + 1)?, tail.get(2..)?))
}

fn bullet(ui: &mut Ui, indent: f32, mark: &str, item: &str, t: &Tokens) {
    ui.horizontal_top(|ui| {
        ui.add_space(4.0 + indent);
        ui.label(RichText::new(mark).color(t.text_dim));
        inline_label(ui, item, t, 13.0, false);
    });
}

fn copy_icon_size(touch: bool) -> f32 {
    if touch { crate::chrome::FINGER } else { crate::widgets::FLAT_BUTTON }
}

fn copy_icon(ui: &mut Ui, label: &str, text: &str, t: &Tokens, touch: bool) {
    let size = copy_icon_size(touch);
    let (rect, response) = ui.allocate_exact_size(vec2(size, size), egui::Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, response.enabled(), label));
    if let Some(fill) = crate::widgets::row_fill(response.enabled(), &response, t).or_else(|| response.has_focus().then_some(t.hover)) {
        ui.painter().rect_filled(rect, 4.0, fill);
    }
    let glyph_size = if touch { 22.0 } else { 16.0 };
    icons::paint(ui.painter(), egui::Rect::from_center_size(rect.center(), vec2(glyph_size, glyph_size)), "copy", t.text_dim, t.accent);
    if response.on_hover_text(label).clicked() {
        ui.ctx().copy_text(text.to_string());
    }
}

fn code_block(ui: &mut Ui, code: &str, language: &str, t: &Tokens, id: egui::Id, touch: bool) {
    egui::Frame::NONE.fill(t.input).stroke(egui::Stroke::new(1.0, t.border)).corner_radius(4).inner_margin(6).show(ui, |ui| {
        ui.set_width(ui.available_width());
        egui::Sides::new().height(copy_icon_size(touch)).shrink_left().wrap().show(
            ui,
            |ui| {
                if !language.is_empty() {
                    ui.label(RichText::new(language).small().color(t.text_dim));
                }
            },
            |ui| copy_icon(ui, tl!("Copy code"), code, t, touch),
        );
        egui::ScrollArea::horizontal().id_salt(id).auto_shrink([false, true]).show(ui, |ui| {
            ui.add(egui::Label::new(RichText::new(code).monospace().small()).extend());
        });
    });
}

fn inline_label(ui: &mut Ui, text: &str, t: &Tokens, size: f32, heading: bool) {
    let (job, addresses) = inline(ui, text, t, size, heading);
    if addresses.is_empty() {
        ui.label(job);
        return;
    }
    let line = job.text.clone();
    let response = ui.add(egui::Label::new(job).sense(egui::Sense::click()));
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, response.enabled(), &line));
    let copy = tl!("Copy link address");
    let keyboard_or_accessibility = response.clicked() && !response.clicked_by(egui::PointerButton::Primary);
    let open = (response.secondary_clicked() || keyboard_or_accessibility).then_some(egui::SetOpenCommand::Bool(true));
    egui::Popup::menu(&response).open_memory(open).show(|ui| {
        for address in &addresses {
            let label = if addresses.len() == 1 { copy } else { address };
            if crate::widgets::menu_row(ui, "copy", label, "", true).on_hover_text(*address).clicked() {
                ui.ctx().copy_text((*address).to_string());
                ui.close();
            }
        }
    });
    response.on_hover_text(tl!("Right-click to copy a link address"));
}

/// A line's layout and the addresses it offers to copy. All model text is displayed literally or
/// styled in egui, including link destinations and HTML tags.
fn inline<'a>(ui: &Ui, text: &'a str, t: &Tokens, size: f32, heading: bool) -> (egui::text::LayoutJob, Vec<&'a str>) {
    use egui::text::{LayoutJob, TextFormat};
    let mut job = LayoutJob::default();
    job.wrap.max_width = ui.available_width();
    let base = |bold: bool, italic: bool, strike: bool, code: bool| {
        let font = if code {
            egui::FontId::monospace(size - 1.0)
        } else if bold || heading {
            semibold(size)
        } else {
            regular(size)
        };
        TextFormat {
            font_id: font,
            color: if code { t.accent_text } else { t.text },
            italics: italic,
            strikethrough: if strike { egui::Stroke::new(1.0, t.text) } else { egui::Stroke::NONE },
            background: if code { t.input } else { egui::Color32::TRANSPARENT },
            ..Default::default()
        }
    };
    let (mut bold, mut italic, mut strike) = (false, false, false);
    let mut addresses = Vec::new();
    let mut buf = String::new();
    // The line's pieces, each with its format; the colour squares go in once all are known.
    let mut runs: Vec<(String, TextFormat)> = Vec::new();
    let flush = |runs: &mut Vec<(String, TextFormat)>, buf: &mut String, bold: bool, italic: bool, strike: bool| {
        if !buf.is_empty() {
            runs.push((std::mem::take(buf), base(bold, italic, strike, false)));
        }
    };
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if let Some((escaped, tail)) = markdown_escape(rest) {
            flush(&mut runs, &mut buf, bold, italic, strike);
            append_with_swatches(&mut job, std::mem::take(&mut runs));
            job.append(escaped, 0.0, base(bold, italic, strike, false));
            rest = tail;
        } else if let Some(r) = rest.strip_prefix("~~")
            && (strike || has_strike_end(r))
        {
            flush(&mut runs, &mut buf, bold, italic, strike);
            strike = !strike;
            rest = r;
        } else if let Some(r) = rest.strip_prefix("**").or_else(|| rest.strip_prefix("__")) {
            flush(&mut runs, &mut buf, bold, italic, strike);
            bold = !bold;
            rest = r;
        } else if c == '`'
            && let Some(end) = rest.get(1..).and_then(|r| r.find('`'))
        {
            flush(&mut runs, &mut buf, bold, italic, strike);
            runs.push((rest.get(1..1 + end).unwrap_or("").to_string(), base(bold, italic, strike, true)));
            rest = rest.get(end + 2..).unwrap_or("");
        } else if c == '$'
            && let Some((symbols, tail)) = tex_span(rest)
        {
            buf.push_str(&symbols);
            rest = tail;
        } else if c == '*'
            && (rest.get(1..).is_some_and(|r| !r.starts_with(' '))
                // An open italic closes at a `*` after text, whatever follows; `5 * 3` keeps its `*`.
                || italic && !text.get(..text.len() - rest.len()).unwrap_or("").ends_with(char::is_whitespace))
        {
            // An opening `*` comes before a word; a closing one may come before a space (`*x* |`).
            flush(&mut runs, &mut buf, bold, italic, strike);
            italic = !italic;
            rest = rest.get(1..).unwrap_or("");
        } else if let Some((image, label, address, tail)) = markdown_address(rest) {
            let label = unescape_label(label);
            if image {
                buf.push_str(&crate::i18n::fmt("Image: {alt}", &[("alt", &label)]));
            } else {
                buf.push_str(&label);
            }
            // An empty address (`[Guide]()`) shows its text alone, with nothing to copy.
            if !address.is_empty() {
                flush(&mut runs, &mut buf, bold, italic, strike);
                append_with_swatches(&mut job, std::mem::take(&mut runs));
                let dim = TextFormat { color: t.text_dim, ..base(bold, italic, strike, false) };
                job.append(&format!(" ({address})"), 0.0, dim);
                addresses.push(address);
            }
            rest = tail;
        } else if c == '<'
            && let Some((tag, tail)) = inline_tag(rest)
        {
            if ["<br>", "<br/>", "<br />"].iter().any(|br| tag.eq_ignore_ascii_case(br)) {
                buf.push('\n');
            } else {
                flush(&mut runs, &mut buf, bold, italic, strike);
                append_with_swatches(&mut job, std::mem::take(&mut runs));
                job.append(tag, 0.0, base(bold, italic, strike, false));
            }
            rest = tail;
        } else {
            buf.push(c);
            rest = rest.get(c.len_utf8()..).unwrap_or("");
        }
    }
    flush(&mut runs, &mut buf, bold, italic, strike);
    append_with_swatches(&mut job, runs);
    (job, addresses)
}

/// One escaped punctuation mark and the text after it. TeX commands start with letters.
fn markdown_escape(s: &str) -> Option<(&str, &str)> {
    let tail = s.strip_prefix('\\')?;
    if !tail.as_bytes().first()?.is_ascii_punctuation() {
        return None;
    }
    Some((tail.get(..1)?, tail.get(1..)?))
}

fn has_strike_end(mut s: &str) -> bool {
    let start_len = s.len();
    // Skips what the line takes whole (escapes, code, links, tags), as `inline` does.
    while let Some(i) = s.find(['~', '\\', '`', '[', '!', '<', '$']) {
        let Some(mark) = s.get(i..) else { break };
        if mark.starts_with("~~") {
            // A `~~` at the very start is an empty strike (`~~~~`), not a close.
            return mark.len() < start_len;
        }
        s = if let Some((_, tail)) = markdown_escape(mark) {
            tail
        } else if let Some((.., tail)) = markdown_address(mark) {
            tail
        } else if let Some((_, tail)) = inline_tag(mark) {
            tail
        } else if let Some((_, tail)) = tex_span(mark) {
            tail
        } else if let Some(code) = mark.strip_prefix('`')
            && let Some((_, tail)) = code.split_once('`')
        {
            tail
        } else {
            mark.get(1..).unwrap_or("")
        };
    }
    false
}

fn unescape_label(mut label: &str) -> std::borrow::Cow<'_, str> {
    if !label.contains('\\') {
        return label.into();
    }
    let mut text = String::with_capacity(label.len());
    while let Some(c) = label.chars().next() {
        if let Some((escaped, tail)) = markdown_escape(label) {
            text.push_str(escaped);
            label = tail;
        } else {
            text.push(c);
            label = label.get(c.len_utf8()..).unwrap_or("");
        }
    }
    text.into()
}

/// Flat links and images: a destination without whitespace, a `<…>` destination, or a quoted title
/// after one. Parentheses within a destination may be balanced, as in a page name with a
/// disambiguator.
fn markdown_address(s: &str) -> Option<(bool, &str, &str, &str)> {
    let (image, s) = match s.strip_prefix('!') {
        Some(tail) => (true, tail),
        None => (false, s),
    };
    let s = s.strip_prefix('[')?;
    let mut tail = s;
    let address = loop {
        let i = tail.find(['[', ']', '\\'])?;
        tail = tail.get(i..)?;
        match tail.as_bytes().first()? {
            b']' => break tail.strip_prefix("](")?,
            b'[' => return None,
            _ => tail = markdown_escape(tail).map_or(tail.get(1..)?, |(_, rest)| rest),
        }
    };
    let label = s.get(..s.len() - tail.len())?;
    // `<address>`: the brackets are not part of it.
    if let Some(inner) = address.strip_prefix('<') {
        let close = inner.find(['<', '>', '\\', '\n'])?;
        let after = inner.get(close..)?.strip_prefix('>')?;
        return Some((image, label, inner.get(..close)?, title_then_close(after)?));
    }
    if let Some(after) = address.strip_prefix(')') {
        return Some((image, label, "", after));
    }
    let mut depth = 0;
    for (end, c) in address.char_indices() {
        match c {
            // An escaped mark in the address: left as written, so no cut address is offered.
            '\\' => return None,
            ')' if depth == 0 => return Some((image, label, address.get(..end)?, address.get(end + 1..)?)),
            '(' => depth += 1,
            ')' => depth -= 1,
            // A bracketed host is valid in a URL. A new '[' elsewhere starts another link.
            '[' if !address.get(..end)?.ends_with("://") => return None,
            // An optional title after the address, in quotes: shown by neither line.
            c if c.is_whitespace() && depth == 0 => {
                return Some((image, label, address.get(..end)?, title_then_close(address.get(end..)?)?));
            }
            c if c.is_whitespace() => return None,
            _ => {}
        }
    }
    None
}

/// After a link's address: an optional quoted title, then `)`; the text after it.
fn title_then_close(rest: &str) -> Option<&str> {
    let rest = rest.trim_start();
    let rest = match rest.chars().next()? {
        quote @ ('"' | '\'') => {
            let title = rest.get(1..)?;
            title.get(title.find(quote)? + 1..)?.trim_start()
        }
        _ => rest,
    };
    rest.strip_prefix(')')
}

/// Take a tag-shaped span literally, including punctuation inside quoted attributes.
fn inline_tag(s: &str) -> Option<(&str, &str)> {
    let tag = s.strip_prefix('<')?;
    let lead = tag.strip_prefix('/').unwrap_or(tag);
    if !lead.starts_with(|c: char| c.is_ascii_alphabetic() || matches!(c, '!' | '?')) {
        return None;
    }
    let mut quote = None;
    for (i, c) in tag.char_indices() {
        match quote {
            Some(q) if q == c => quote = None,
            Some(_) => {}
            None if matches!(c, '\'' | '"') => quote = Some(c),
            None if c == '>' => return Some((s.get(..i + 2)?, s.get(i + 2..)?)),
            None if c == '<' => return None,
            None => {}
        }
    }
    None
}

/// Appends `runs` with a square of each `#RRGGBB` or `#RRGGBBAA` colour in them, before the colour.
/// A `■` already just before it (spaces between, in any run: `■ **#D9CD86**`) takes the colour,
/// rather than a second square being added.
fn append_with_swatches(job: &mut egui::text::LayoutJob, runs: Vec<(String, egui::text::TextFormat)>) {
    let mut out: Vec<(String, egui::text::TextFormat)> = Vec::new();
    for (text, format) in runs {
        let mut rest = text.as_str();
        while let Some((at, color, len)) = find_color(rest) {
            out.push((rest.get(..at).unwrap_or("").to_string(), format.clone()));
            if !recolor_square(&mut out, color) {
                out.push(("■ ".to_string(), swatch(&format, color)));
            }
            out.push((rest.get(at..at + len).unwrap_or("").to_string(), format.clone()));
            rest = rest.get(at + len..).unwrap_or("");
        }
        out.push((rest.to_string(), format));
    }
    for (text, format) in out {
        if !text.is_empty() {
            job.append(&text, 0.0, format);
        }
    }
}

/// Gives `color` to a `■` at the end of `out` (only spaces after it), and says whether there was one.
fn recolor_square(out: &mut Vec<(String, egui::text::TextFormat)>, color: egui::Color32) -> bool {
    for i in (0..out.len()).rev() {
        let (text, format) = &out[i];
        let lead = text.trim_end();
        if lead.is_empty() {
            continue;
        }
        let Some(head) = lead.strip_suffix('■') else {
            return false;
        };
        let pieces = [
            (head.to_string(), format.clone()),
            ("■".to_string(), swatch(format, color)),
            (text.get(lead.len()..).unwrap_or("").to_string(), format.clone()),
        ];
        out.splice(i..=i, pieces);
        return true;
    }
    false
}

/// A colour's square beside text in `format`: the size of the monospace face, in prose as in code.
fn swatch(format: &egui::text::TextFormat, color: egui::Color32) -> egui::text::TextFormat {
    let size = if format.font_id.family == egui::FontFamily::Monospace { format.font_id.size } else { format.font_id.size - 1.0 };
    egui::text::TextFormat { color, font_id: egui::FontId::monospace(size), background: egui::Color32::TRANSPARENT, ..format.clone() }
}

/// The first `#RRGGBB` or `#RRGGBBAA` in `s` that stands alone, with no ASCII letter or digit either
/// side (so `色#D9CD86` counts): where it starts, its colour and its length.
fn find_color(s: &str) -> Option<(usize, egui::Color32, usize)> {
    let mut from = 0;
    while let Some(at) = s.get(from..).and_then(|r| r.find('#')).map(|i| i + from) {
        from = at + 1;
        let hex: String = s.get(at + 1..)?.chars().take_while(char::is_ascii_hexdigit).collect();
        let before = s.get(..at)?.chars().next_back();
        let after = s.get(at + 1 + hex.len()..)?.chars().next();
        if !matches!(hex.len(), 6 | 8)
            || before.is_some_and(|c| c.is_ascii_alphanumeric())
            || after.is_some_and(|c| c.is_ascii_alphanumeric())
        {
            continue;
        }
        let byte = |i: usize| u8::from_str_radix(hex.get(i..i + 2).unwrap_or("00"), 16).unwrap_or(0);
        let alpha = if hex.len() == 8 { byte(6) } else { 255 };
        return Some((at, egui::Color32::from_rgba_unmultiplied(byte(0), byte(2), byte(4), alpha), 1 + hex.len()));
    }
    None
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::Slot;
    use crate::assistant::{
        AssistantState, Chunks, apply_config, dispatch, ensure_loaded, list_models, poll, save_config, take, toggle_settings,
    };
    #[cfg(not(target_arch = "wasm32"))]
    use crate::assistant::{Reply, SignInResult, poll_keys, poll_sign_in, signed_in};
    use rustgis_assistant::{Agent, HttpRequest, HttpResponse, Step};

    #[cfg(not(target_arch = "wasm32"))]
    type KeyPrefs = std::sync::Arc<std::sync::Mutex<std::collections::BTreeMap<String, String>>>;

    /// An Assistant with isolated preferences and a fake keychain, never the OS store.
    #[cfg(not(target_arch = "wasm32"))]
    fn keys_app(
        legacy: Option<&str>,
        store: Option<std::sync::Arc<dyn rustgis_engine::data::secrets::SecretStore>>,
    ) -> (RustGisApp, KeyPrefs) {
        keys_app_remember(legacy, store, true)
    }

    /// Builds either the opt-in or opt-out startup path with isolated preference storage.
    #[cfg(not(target_arch = "wasm32"))]
    fn keys_app_remember(
        legacy: Option<&str>,
        store: Option<std::sync::Arc<dyn rustgis_engine::data::secrets::SecretStore>>,
        remember: bool,
    ) -> (RustGisApp, KeyPrefs) {
        use std::{
            collections::BTreeMap,
            sync::{Arc, Mutex},
        };
        let prefs = Arc::new(Mutex::new(BTreeMap::from([
            (provider::PROVIDER_PREF.into(), "custom".into()),
            (provider::REMEMBER_KEY_PREF.into(), provider::remember_key_value(remember).into()),
        ])));
        if let Some(key) = legacy {
            prefs.lock().unwrap().insert("assistant_key_custom".into(), key.into());
        }
        let mut app = RustGisApp::with_sample();
        let read = prefs.clone();
        app.services.load_pref = Some(Box::new(move |key| read.lock().unwrap().get(key).cloned()));
        let write = prefs.clone();
        app.services.save_pref = Some(Box::new(move |key, value| {
            write.lock().unwrap().insert(key.into(), value.into());
        }));
        app.services.secrets = store;
        ensure_loaded(&mut app, &egui::Context::default());
        (app, prefs)
    }

    /// Waits for the fake keychain and applies its preference cleanup on the UI side.
    #[cfg(not(target_arch = "wasm32"))]
    fn settle_keys(app: &mut RustGisApp) {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            poll_keys(app, &egui::Context::default());
            let provider = app.assistant.agent.as_ref().map_or("custom", |a| a.config.provider.as_str());
            if !matches!(app.assistant.keys.status(provider), Some(crate::assistantkeys::Status::Pending { .. })) {
                return;
            }
            assert!(std::time::Instant::now() < end, "fake keychain timed out");
            std::thread::sleep(std::time::Duration::from_millis(1)); // test-wait: legacy polling for the fake keychain
        }
    }

    /// Only successful migrations clear legacy preferences; failures keep them usable and visible.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn assistant_keys_migrate_without_losing_a_legacy_key() {
        use rustgis_engine::data::secrets::{MemorySecrets, Secret, SecretError, SecretStore};
        let store = std::sync::Arc::new(MemorySecrets::new());
        let (mut app, prefs) = keys_app(Some("synthetic-legacy"), Some(store.clone()));
        settle_keys(&mut app);
        assert_eq!(store.load("assistant/custom").unwrap(), Some(Secret::new("synthetic-legacy")));
        assert_eq!(prefs.lock().unwrap().get("assistant_key_custom").map(String::as_str), Some(""));
        assert_eq!(app.assistant.agent.as_ref().unwrap().config.key, "synthetic-legacy");
        assert!(key_storage_note(&app, "custom").contains("system keychain"));
        let (mut failed, prefs) =
            keys_app(Some("synthetic-legacy"), Some(std::sync::Arc::new(MemorySecrets::failing(SecretError::Denied))));
        settle_keys(&mut failed);
        assert_eq!(prefs.lock().unwrap().get("assistant_key_custom").map(String::as_str), Some("synthetic-legacy"));
        assert_eq!(failed.assistant.agent.as_ref().unwrap().config.key, "synthetic-legacy");
        let note = key_storage_note(&failed, "custom");
        assert!(note.contains("unencrypted") && note.contains("refused"));
        assert!(!note.contains("synthetic-legacy"));
        // The provider's page says so without a fold being opened; a key in the keychain stays in it.
        let trouble = |app: &RustGisApp| storage_trouble(app, app.assistant.config().unwrap());
        assert_eq!(trouble(&failed), Some(note));
        assert_eq!(trouble(&app), None);
    }

    /// Desktop without a store never writes a new plaintext key; opting out also clears legacy plaintext.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn assistant_keys_have_no_new_plaintext_fallback() {
        let (mut app, prefs) = keys_app(None, None);
        let mut cfg = app.assistant.agent.as_ref().unwrap().config.clone();
        cfg.key = "synthetic-new".into();
        app.assistant.keys.edit("custom", &cfg.key);
        apply_config(&mut app, cfg.clone());
        save_config(&mut app, &cfg, &egui::Context::default());
        assert!(!prefs.lock().unwrap().contains_key("assistant_key_custom"));
        let note = key_storage_note(&app, "custom");
        assert!(note.contains("unavailable") && note.contains("session only"));
        assert!(!note.contains("synthetic-new"));
        let (mut legacy, prefs) = keys_app(Some("synthetic-legacy"), None);
        legacy.assistant.remember_key = false;
        let cfg = legacy.assistant.agent.as_ref().unwrap().config.clone();
        legacy.assistant.keys.edit("custom", &cfg.key);
        save_config(&mut legacy, &cfg, &egui::Context::default());
        assert_eq!(prefs.lock().unwrap().get("assistant_key_custom").map(String::as_str), Some(""));
    }

    /// Remember kept on where there is no store at all: no saved key is said to be unreadable.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn remember_with_no_store_says_no_key_was_lost() {
        let (mut app, _) = keys_app(None, None);
        settle_keys(&mut app);
        let note = key_storage_note(&app, "custom");
        assert!(note.contains("unavailable") && note.contains("for this session only"), "{note}");
        assert!(!note.contains("could not be read"), "{note}");
        // Nor is a key cleared there said to be still in a keychain.
        let mut cfg = app.assistant.agent.as_ref().unwrap().config.clone();
        cfg.key.clear();
        app.assistant.keys.edit("custom", &cfg.key);
        apply_config(&mut app, cfg.clone());
        save_config(&mut app, &cfg, &egui::Context::default());
        settle_keys(&mut app);
        let note = key_storage_note(&app, "custom");
        assert!(note.contains("for this session only") && !note.contains("deleted"), "{note}");
    }

    /// A failed new-key write leaves the key in the session and never echoes backend payloads.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn assistant_keys_report_failed_writes_without_leaking_the_key() {
        use rustgis_engine::data::secrets::{MemorySecrets, SecretError};
        for error in [SecretError::Denied, SecretError::Failed("synthetic-new".into())] {
            let (mut app, prefs) = keys_app(None, Some(std::sync::Arc::new(MemorySecrets::failing(error))));
            settle_keys(&mut app);
            assert!(key_storage_note(&app, "custom").contains("could not be read"));
            let mut cfg = app.assistant.agent.as_ref().unwrap().config.clone();
            cfg.key = "synthetic-new".into();
            app.assistant.keys.edit("custom", &cfg.key);
            apply_config(&mut app, cfg.clone());
            save_config(&mut app, &cfg, &egui::Context::default());
            settle_keys(&mut app);
            assert!(!prefs.lock().unwrap().contains_key("assistant_key_custom"));
            assert_eq!(app.assistant.agent.as_ref().unwrap().config.key, "synthetic-new");
            let note = key_storage_note(&app, "custom");
            assert!(note.contains("session only") && !note.contains("synthetic-new"));
        }
    }

    /// A failed replacement is session-only even when a different legacy key still needs migration.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn assistant_keys_distinguish_a_failed_replacement_from_legacy_migration() {
        use rustgis_engine::data::secrets::{MemorySecrets, SecretError, SecretStore};
        let failing: std::sync::Arc<dyn SecretStore> =
            std::sync::Arc::new(MemorySecrets::failing(SecretError::Failed("synthetic-backend-payload".into())));
        for store in [None, Some(failing)] {
            let (mut app, prefs) = keys_app(Some("synthetic-legacy"), store);
            settle_keys(&mut app);
            let mut cfg = app.assistant.agent.as_ref().unwrap().config.clone();
            cfg.key = "synthetic-replacement".into();
            app.assistant.keys.edit("custom", &cfg.key);
            apply_config(&mut app, cfg.clone());
            save_config(&mut app, &cfg, &egui::Context::default());
            settle_keys(&mut app);
            assert_eq!(prefs.lock().unwrap().get("assistant_key_custom").map(String::as_str), Some("synthetic-legacy"));
            assert_eq!(app.assistant.agent.as_ref().unwrap().config.key, "synthetic-replacement");
            let note = key_storage_note(&app, "custom");
            assert!(note.contains("session only; it has not been remembered") && note.contains("unencrypted"));
            for secret in ["synthetic-legacy", "synthetic-replacement", "synthetic-backend-payload"] {
                assert!(!note.contains(secret));
            }
        }
    }

    /// A command's message that is the Assistant's first use waits for the saved key by itself: it
    /// doesn't go into the message being written, and goes alone once the key is read.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_commands_first_message_waits_for_the_saved_key_apart() {
        use rustgis_engine::data::secrets::{MemorySecrets, Secret, SecretStore};
        let store = std::sync::Arc::new(MemorySecrets::new());
        store.save("assistant/custom", &Secret::new("synthetic-stored")).unwrap();
        let (mut app, prefs) = keys_app(None, Some(store));
        // One set up but for its key: a message to one that lacks more waits in the box instead.
        prefs.lock().unwrap().insert("assistant_model_custom".into(), "synthetic".into());
        // As at start-up: nothing loaded until the command asks.
        app.assistant.agent = None;
        app.assistant.loaded = false;
        app.assistant.keys = Default::default();
        app.services.http = Some(Box::new(|_, _| {}));
        app.assistant.input = "a draft".into();
        app.run("ui.pane.assistant", serde_json::json!({"ask": "Zoom to Tokyo"})).unwrap();
        let ctx = egui::Context::default();
        poll(&mut app, &ctx);
        assert!(key_loading(&app), "the saved key is being read");
        assert!(app.assistant.waiting_to_send() && !app.assistant.sending_when_ready());
        assert_eq!(app.assistant.input, "a draft");
        settle_keys(&mut app);
        poll(&mut app, &ctx);
        assert!(!app.assistant.waiting_to_send());
        assert_eq!(app.assistant.input, "a draft");
        let agent = app.assistant.agent.as_ref().unwrap();
        assert!(matches!(agent.transcript.first(), Some(Entry::User(t)) if t == "Zoom to Tokyo"), "{:?}", agent.transcript);
    }

    /// Requests wait for the saved key instead of sending with a temporary empty/environment value.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn assistant_keys_wait_before_contacting_a_provider() {
        use rustgis_engine::data::secrets::{MemorySecrets, Secret, SecretStore};
        let store = std::sync::Arc::new(MemorySecrets::new());
        store.save("assistant/custom", &Secret::new("synthetic-stored")).unwrap();
        let (mut app, _) = keys_app(None, Some(store));
        assert!(key_loading(&app));
        let cfg = app.assistant.agent.as_ref().unwrap().config.clone();
        let ctx = egui::Context::default();
        list_models(&mut app, &cfg, &ctx);
        send(&mut app, "hello".into(), &ctx);
        assert!(app.assistant.catalog_pending && app.assistant.models_slot.is_none());
        assert!(app.assistant.inflight.is_none());
        assert!(app.assistant.sending_when_ready());
        assert_eq!(app.assistant.input, "hello", "the box shows the message waiting");
        settle_keys(&mut app);
        assert!(!key_loading(&app));
        assert_eq!(app.assistant.agent.as_ref().unwrap().config.key, "synthetic-stored");
    }

    /// Startup waits for the saved key before opening settings or restoring a folded provider.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn assistant_settings_follow_the_initial_key_read() {
        use rustgis_engine::data::secrets::{MemorySecrets, Secret, SecretError, SecretStore};
        for saved in [false, true] {
            for collapsed in [false, true] {
                let store = std::sync::Arc::new(MemorySecrets::new());
                if saved {
                    store.save("assistant/openai", &Secret::new("synthetic-stored")).unwrap();
                }
                let (mut app, prefs) = keys_app(None, None);
                prefs.lock().unwrap().insert(provider::PROVIDER_PREF.into(), "openai".into());
                prefs.lock().unwrap().insert("assistant_provider_closed".into(), if collapsed { "on" } else { "" }.into());
                app.assistant = AssistantState::default();
                app.services.secrets = Some(store);
                let ctx = egui::Context::default();
                app.assistant.keys.load("openai", "", None, true, app.services.secrets.clone(), &ctx);
                ensure_loaded(&mut app, &ctx);
                assert!(key_loading(&app));
                assert!(!app.assistant.settings);
                settle_keys(&mut app);
                assert_eq!(app.assistant.settings, !saved);
                assert_eq!(app.assistant.provider_closed, saved && collapsed);
            }
        }
        let (mut failed, _) = keys_app(None, Some(std::sync::Arc::new(MemorySecrets::failing(SecretError::Denied))));
        failed.assistant.agent.as_mut().unwrap().config.model.clear();
        settle_keys(&mut failed);
        assert!(failed.assistant.settings && !failed.assistant.provider_closed);
    }

    /// A user's open or close choice wins even when it returns to the pending default.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn assistant_settings_keep_user_choices_during_the_initial_key_read() {
        use rustgis_engine::data::secrets::MemorySecrets;
        for open in [false, true] {
            let (mut app, _) = keys_app(None, Some(std::sync::Arc::new(MemorySecrets::new())));
            assert!(key_loading(&app));
            app.assistant.agent.as_mut().unwrap().config.model = if open { "synthetic-model" } else { "" }.into();
            toggle_settings(&mut app);
            if !open {
                toggle_settings(&mut app);
            }
            settle_keys(&mut app);
            assert_eq!(app.assistant.settings, open);
        }
    }

    /// Clearing or unticking Remember deletes the key while keeping an unticked key usable this session.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn assistant_keys_are_deleted_when_cleared_or_not_remembered() {
        use rustgis_engine::data::secrets::{MemorySecrets, SecretStore};
        for clear in [false, true] {
            let store = std::sync::Arc::new(MemorySecrets::new());
            let (mut app, _) = keys_app(Some("synthetic-legacy"), Some(store.clone()));
            settle_keys(&mut app);
            let mut cfg = app.assistant.agent.as_ref().unwrap().config.clone();
            if clear {
                cfg.key.clear();
            } else {
                app.assistant.remember_key = false;
            }
            app.assistant.keys.edit("custom", &cfg.key);
            apply_config(&mut app, cfg.clone());
            save_config(&mut app, &cfg, &egui::Context::default());
            settle_keys(&mut app);
            assert_eq!(store.load("assistant/custom").unwrap(), None);
            assert_eq!(app.assistant.agent.as_ref().unwrap().config.key, if clear { "" } else { "synthetic-legacy" });
        }
    }

    /// The shared settings harness installs the real fonts before drawing the form.
    #[cfg(not(target_arch = "wasm32"))]
    fn keys_harness(app: RustGisApp) -> egui_kittest::Harness<'static, RustGisApp> {
        let mut fonts = false;
        egui_kittest::Harness::builder().with_size(vec2(700.0, 900.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    ui.ctx().request_repaint();
                    return;
                }
                let ctx = ui.ctx().clone();
                poll(app, &ctx);
                settings(app, ui, &Tokens::light());
            },
            app,
        )
    }

    /// Render the real local-agent settings without polling threads, preserving the interval
    /// between a checkbox callback and the next poll while the fake ACP agent replies.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn local_agents_harness(mut app: RustGisApp) -> egui_kittest::Harness<'static, RustGisApp> {
        app.assistant.local_agents = true;
        app.assistant.agents_access = AssistantAccess::Full;
        app.assistant.agents_found = Some((Vec::new(), Vec::new()));
        let mut fonts = false;
        egui_kittest::Harness::builder().with_size(vec2(700.0, 350.0)).build_ui_state(
            move |ui, app| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    ui.ctx().request_repaint();
                    return;
                }
                local_agents_setting(app, ui, &Tokens::light());
            },
            app,
        )
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn agent_window_settings_retire_legacy_auto_approval_once() {
        use std::sync::{Arc, Mutex};

        let saved = Arc::new(Mutex::new(std::collections::HashMap::from([("assistant_agents_auto".to_string(), "on".to_string())])));
        let mut app = plan_app();
        let read = saved.clone();
        app.services.load_pref = Some(Box::new(move |key| read.lock().unwrap().get(key).cloned()));
        let write = saved.clone();
        app.services.save_pref = Some(Box::new(move |key, value| {
            write.lock().unwrap().insert(key.to_string(), value.to_string());
        }));
        let level = assistant::outside_access(&app, assistant::AGENT_WINDOWS_ACCESS);
        assert_eq!(level, AssistantAccess::ProjectFolder);
        let mut h = local_agents_harness(app);
        h.state_mut().assistant.agents_access = level;
        h.run();
        let said = |app: &RustGisApp| {
            app.session
                .notices
                .iter()
                .filter(|n| n.text.contains("The old automatic approval setting for agent windows has been retired"))
                .count()
        };
        assert_eq!(said(h.state()), 1);
        assert_eq!(saved.lock().unwrap().get("assistant_agents_auto").map(String::as_str), Some("off"));
        h.run();
        assert_eq!(said(h.state()), 1);

        // The old switch is cleared even when a saved level already supersedes it.
        saved.lock().unwrap().insert("assistant_agents_auto".into(), "on".into());
        assistant::save_outside_access(h.state(), assistant::AGENT_WINDOWS_ACCESS, AssistantAccess::ProjectFolder);
        let saved = saved.lock().unwrap();
        assert_eq!(saved.get("assistant_agents_auto").map(String::as_str), Some("off"));
        assert_eq!(saved.get(assistant::AGENT_WINDOWS_ACCESS).map(String::as_str), Some("project"));
    }

    /// A model chosen that doesn't offer the effort asked for is said, once, and one that does
    /// isn't.
    #[test]
    fn an_effort_the_model_doesnt_offer_is_said() {
        let mut app = plan_app();
        app.assistant.catalog = vec![
            provider::Model { id: "both".into(), name: "Both".into(), reasoning: Some(true), efforts: vec!["low".into(), "high".into()] },
            provider::Model { id: "low".into(), name: "Low".into(), reasoning: Some(true), efforts: vec!["low".into()] },
        ];
        let ctx = egui::Context::default();
        let said = |app: &RustGisApp| app.session.notices.iter().filter(|n| n.text.contains("isn't offered")).count();
        let mut cfg = app.assistant.config().cloned().unwrap();
        cfg.key = "token".into();
        cfg.model = "both".into();
        cfg.effort = "high".into();
        let before = (app.assistant.config().cloned().unwrap(), app.assistant.remember_key());
        assistant::apply_settings(&mut app, cfg.clone(), before, &ctx);
        assert_eq!(said(&app), 0, "high is offered");
        let before = (app.assistant.config().cloned().unwrap(), app.assistant.remember_key());
        assistant::apply_settings(&mut app, Config { model: "low".into(), ..cfg }, before, &ctx);
        assert_eq!(said(&app), 1, "high isn't, on low");
        // Another model leaving it out with the same level in its place says nothing again.
        app.assistant.catalog.push(provider::Model {
            id: "low2".into(),
            name: "Low 2".into(),
            reasoning: Some(true),
            efforts: vec!["low".into()],
        });
        let cfg = app.assistant.config().cloned().unwrap();
        let before = (cfg.clone(), app.assistant.remember_key());
        assistant::apply_settings(&mut app, Config { model: "low2".into(), ..cfg }, before, &ctx);
        assert_eq!(said(&app), 1);
    }

    /// The tokens a message took show under it, until the setting turns them off, which is kept.
    #[test]
    fn the_tokens_line_follows_its_setting() {
        use egui_kittest::kittest::Queryable;
        use std::sync::{Arc, Mutex};
        let mut app = plan_app();
        let saved = Arc::new(Mutex::new(Vec::new()));
        let keep = saved.clone();
        app.services.save_pref = Some(Box::new(move |k, v| keep.lock().unwrap().push((k.to_string(), v.to_string()))));
        let mut agent = Agent::new(Config { model: "m".into(), ..Config::from_env("custom") }, &app.session);
        agent.ask("hi", &app.session);
        let body = serde_json::json!({"choices": [{"message": {"role": "assistant", "content": "Hello."}, "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 1234, "completion_tokens": 5}});
        let body = body.to_string().into_bytes();
        agent.receive(agent.generation(), Ok(HttpResponse { status: 200, body, headers: vec![] }), &mut app.session);
        app.assistant.agent = Some(agent);
        app.assistant.settings = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 860.0)).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(4);
        h.get_by_label("Tokens for this message: 1 234 in, 5 out");
        // Under Advanced in the settings, a page of their own.
        h.get_by_label("Assistant settings").click();
        h.run_steps(4);
        assert!(h.query_by_label("Tokens for this message: 1 234 in, 5 out").is_none());
        h.get_by_label("Advanced").click();
        h.run_steps(12);
        h.get_by_label("Show the tokens each message uses").click();
        h.run_steps(4);
        h.get_by_label("Back to the conversation").click();
        h.run_steps(4);
        h.get_by_label("Hello.");
        assert!(h.query_by_label("Tokens for this message: 1 234 in, 5 out").is_none());
        assert!(saved.lock().unwrap().contains(&("assistant_show_tokens".into(), "off".into())));
    }

    /// Calls made in a row share a line saying how many, how many failed or were declined and,
    /// while the run goes on, the latest. A request for approval and the reply stay outside it, and
    /// the setting, which is kept, gives each call a line of its own.
    #[test]
    fn calls_in_a_row_share_a_line_until_every_step_is_asked_for() {
        use egui_kittest::kittest::Queryable;
        use serde_json::json;
        use std::sync::{Arc, Mutex};
        let mut app = plan_app();
        let saved = Arc::new(Mutex::new(Vec::new()));
        let keep = saved.clone();
        app.services.save_pref = Some(Box::new(move |k, v| keep.lock().unwrap().push((k.to_string(), v.to_string()))));
        // Requests after the first are held back.
        app.services.http = Some(Box::new(|_, _| {}));
        let config =
            Config { provider: "custom".into(), base_url: "http://localhost:1/v1".into(), model: "m".into(), ..Config::from_env("custom") };
        let mut agent = Agent::new(config, &app.session);
        agent.ask("hi", &app.session);
        let call = |id: &str, name: &str, args: serde_json::Value| json!({"id": id, "type": "function", "function": {"name": name, "arguments": args.to_string()}});
        let answer = |message: serde_json::Value| {
            let body = json!({"choices": [{"message": message, "finish_reason": "stop"}]}).to_string().into_bytes();
            Ok(HttpResponse { status: 200, body, headers: vec![] })
        };
        let calls = [
            call("1", "list_layers", json!({})),
            call("2", "run_command", json!({"command": "no.such", "params": {}})),
            call("3", "run_command", json!({"command": "sql.query", "params": {"sql": "SELECT 1"}})),
        ];
        agent.receive(agent.generation(), answer(json!({"role": "assistant", "content": null, "tool_calls": calls})), &mut app.session);
        app.assistant.agent = Some(agent);
        // Open settings would leave the conversation no room to be clicked in.
        app.assistant.settings = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 860.0)).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(4);
        // Waiting for approval: the card is outside the line.
        h.get_by_label("2 actions so far · 1 failed · ✗ no.such");
        h.get_by_label("Allow this action?");
        assert!(h.query_by_label("✓ Looked at the layers").is_none());
        h.get_by_label("Decline").click();
        h.run_steps(4);
        h.get_by_label_contains("3 actions so far · 1 failed · 1 declined · ✗ ");
        let app = h.state_mut();
        let agent = app.assistant.agent.as_mut().unwrap();
        agent.receive(agent.generation(), answer(json!({"role": "assistant", "content": "All checked."})), &mut app.session);
        h.run_steps(4);
        h.get_by_label("All checked.");
        h.get_by_label("Worked through 3 actions · 1 failed · 1 declined").click();
        h.run_steps(8);
        h.get_by_label("✓ Looked at the layers");
        h.get_by_label("✗ no.such");
        h.get_by_label("Assistant settings").click();
        h.run_steps(4);
        h.get_by_label("Advanced").click();
        h.run_steps(12);
        h.get_by_label("Show every step").click();
        h.run_steps(4);
        h.get_by_label("Back to the conversation").click();
        h.run_steps(4);
        assert!(h.query_by_label_contains("Worked through").is_none());
        h.get_by_label("✓ Looked at the layers");
        assert!(saved.lock().unwrap().contains(&("assistant_show_every_step".into(), "on".into())));
    }

    /// A line of calls ends at a message, a note (a pause, a retry) and an error, and takes in
    /// calls made either side of what the model said between them; one call alone keeps its own.
    #[test]
    fn a_line_of_calls_ends_at_messages_notes_and_errors() {
        let mut app = plan_app();
        let tool = || Entry::Tool { name: "list_layers".into(), summary: "list_layers {}".into(), result: "[]".into(), error: false };
        app.assistant.agent.as_mut().unwrap().transcript = vec![
            Entry::User("go".into()),
            tool(),
            Entry::Assistant("Now the rest.".into()),
            tool(),
            Entry::Note(rustgis_assistant::Note::new("Stopped.")),
            tool(),
            Entry::Error(String::from("no").into()),
            tool(),
            tool(),
            Entry::Assistant("Done.".into()),
        ];
        let shape = |app: &RustGisApp| -> Vec<String> {
            assistant::lines(app)
                .iter()
                .map(|line| match line {
                    assistant::Line::Entry(i, _) => i.to_string(),
                    assistant::Line::Steps(s) => format!("{:?}", s.calls.iter().map(|(i, _)| *i).collect::<Vec<_>>()),
                })
                .collect()
        };
        assert_eq!(shape(&app), ["0", "2", "[1, 3]", "4", "5", "6", "[7, 8]", "9"]);
        app.assistant.every_step = true;
        assert_eq!(shape(&app), ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"]);
    }

    /// Steps in words: the command's name and its layer, what a search was for, a subagent's
    /// mark, and the call itself where its parameters were cut.
    #[test]
    fn steps_are_said_in_words() {
        let app = RustGisApp::with_sample();
        let said = |name: &str, summary: &str| assistant::plain_call(&app, name, summary);
        assert_eq!(said("run_command", r#"layer.visibility {"layer":"Rivers","visible":false}"#), "Visibility · Rivers");
        assert_eq!(said("run_command", "map.zoomIn {}"), "Fixed Zoom In");
        assert_eq!(said("run_command", "no.such {}"), "no.such");
        assert_eq!(said("read_features", r#"read_features {"layer":"Countries","limit":5}"#), "Read features of Countries");
        assert_eq!(said("read_features", r#"read_features {"table":"Stats"}"#), "Read features of Stats");
        assert_eq!(said("read_features", r#"read_features {"layer":"Countries","table":"Stats"}"#), "Read features of Stats");
        assert_eq!(said("read_features", r#"read_features {"layer":"Countries","table":7}"#), "Read features of 7");
        assert_eq!(said("search_tools", r#"search_tools {"query":"buffer"}"#), "Looked for a tool: buffer");
        assert_eq!(said("describe_tool", r#"describe_tool {"tool":"clip"}"#), "Read about a tool: clip");
        assert_eq!(said("run_tool", r#"gp.run {"params":{},"tool":"buffer"}"#), "Ran the tool buffer");
        assert_eq!(said("list_layers", "↳ list_layers {}"), "↳ Looked at the layers");
        let script = serde_json::json!({"script": "# two\nmap.zoomIn {}\nlayer.visibility {\"layer\": \"Rivers\"}"});
        assert_eq!(said("run", &format!("run {script}")), "Ran Fixed Zoom In, Visibility");
        // A script longer than a line is named from all of it.
        let long = serde_json::json!({"script": format!("# {}\nmap.zoomIn {{}}", "x".repeat(80))});
        assert_eq!(said("run", &format!("run {long}")), "Ran Fixed Zoom In");
        // Parameters cut short by the summary leave the name alone.
        assert_eq!(said("read_features", r#"read_features {"layer":"Count…"#), "Read features");
    }

    /// An approval to remember is one action's: the box starts unticked for the next one. A query's
    /// card shows its text without opening Details.
    #[test]
    fn the_next_approval_starts_unticked_and_a_query_shows_its_text() {
        use egui_kittest::kittest::Queryable;
        use serde_json::json;
        let mut app = RustGisApp::with_sample();
        let config =
            Config { provider: "custom".into(), base_url: "http://localhost:1/v1".into(), model: "m".into(), ..Config::from_env("custom") };
        let mut agent = Agent::new(config, &app.session);
        agent.ask("ask", &app.session);
        let query = |id: &str, sql: &str| {
            json!({"id": id, "type": "function", "function": {"name": "run_command",
            "arguments": json!({"command": "sql.query", "params": {"sql": sql}}).to_string()}})
        };
        let calls = [query("1", "SELECT 1 AS first"), query("2", "SELECT 2 AS second")];
        let body =
            json!({"choices": [{"message": {"role": "assistant", "content": null, "tool_calls": calls}, "finish_reason": "tool_calls"}]});
        let body = body.to_string().into_bytes();
        agent.receive(agent.generation(), Ok(HttpResponse { status: 200, body, headers: vec![] }), &mut app.session);
        app.assistant.agent = Some(agent);
        app.assistant.loaded = true;
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(680.0, 600.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    ui.ctx().request_repaint();
                    return;
                }
                let ctx = ui.ctx().clone();
                let room = ui.available_height();
                composer(app, ui, &Tokens::light(), true, &ctx, room);
            },
            app,
        );
        h.run_steps(3);
        h.get_by_label("SELECT 1 AS first");
        assert!(h.query_by_label_contains("are hidden here").is_none(), "a query without secrets says nothing");
        h.get_by_label("Don't ask again for exactly this action").click();
        h.run_steps(3);
        assert!(h.state().assistant.always);
        h.get_by_label("Decline").click();
        h.run_steps(3);
        h.get_by_label("SELECT 2 AS second");
        assert!(!h.state().assistant.always);
    }

    /// A choice made is kept as made, even where it matches the default, and a pause a newer
    /// RustGIS saved, which this one doesn't read, isn't written over by saving the settings.
    #[test]
    fn pause_choices_stay_as_made_and_an_unread_one_is_kept() {
        use std::sync::{Arc, Mutex};
        let metered = Config { model: "m".into(), base_url: "https://llm.example/v1".into(), ..Config::from_env("custom") };
        let mut cfg = metered.clone();
        assistant::pause_choice(&mut cfg, Some(provider::METERED_STEPS));
        assert_eq!(cfg.pause, provider::Pause::After(provider::METERED_STEPS));
        let mut local = Config { base_url: "http://localhost:1234/v1".into(), ..metered.clone() };
        assistant::pause_choice(&mut local, None);
        assert_eq!(local.pause, provider::Pause::Never);
        let mut app = RustGisApp::with_sample();
        let prefs = Arc::new(Mutex::new(vec![("assistant_pause_custom".to_string(), "by-cost:5".to_string())]));
        let (read, write) = (prefs.clone(), prefs.clone());
        app.services.load_pref = Some(Box::new(move |k| read.lock().unwrap().iter().find(|(n, _)| n == k).map(|(_, v)| v.clone())));
        app.services.save_pref = Some(Box::new(move |k, v| write.lock().unwrap().push((k.to_string(), v.to_string()))));
        let ctx = egui::Context::default();
        assistant::save_config(&mut app, &metered, &ctx);
        assert!(!prefs.lock().unwrap().iter().any(|(k, v)| k == "assistant_pause_custom" && v != "by-cost:5"), "kept as it was");
        assistant::save_config(&mut app, &Config { pause: provider::Pause::Never, ..metered }, &ctx);
        assert!(prefs.lock().unwrap().contains(&("assistant_pause_custom".into(), "off".into())), "another choice is saved");
    }

    /// A saved pause this version doesn't read is said once as the Assistant starts; one it reads
    /// says nothing.
    #[test]
    fn an_unread_saved_pause_is_said() {
        use std::sync::{Arc, Mutex};
        let said = |pause: &str| {
            let mut app = RustGisApp::with_sample();
            let prefs = Arc::new(Mutex::new(vec![
                (provider::PROVIDER_PREF.to_string(), "custom".to_string()),
                ("assistant_pause_custom".to_string(), pause.to_string()),
            ]));
            let read = prefs.clone();
            app.services.load_pref = Some(Box::new(move |k| read.lock().unwrap().iter().find(|(n, _)| n == k).map(|(_, v)| v.clone())));
            app.services.save_pref = Some(Box::new(|_, _| {}));
            ensure_loaded(&mut app, &egui::Context::default());
            app.session.notices.iter().filter(|n| n.text.contains("isn't one this version reads")).count()
        };
        assert_eq!(said("by-cost:5"), 1);
        assert_eq!(said("20"), 0);
        // Choosing a provider in the settings says it too, once a session.
        let mut app = RustGisApp::with_sample();
        app.services.load_pref = Some(Box::new(|k| (k == "assistant_pause_openai").then(|| "by-cost:5".to_string())));
        app.services.save_pref = Some(Box::new(|_, _| {}));
        let ctx = egui::Context::default();
        let mut cfg = crate::assistant::load_config(&mut app, "anthropic", &ctx);
        crate::assistant::choose_provider(&mut app, &mut cfg, "openai", &ctx);
        crate::assistant::choose_provider(&mut app, &mut cfg, "anthropic", &ctx);
        crate::assistant::choose_provider(&mut app, &mut cfg, "openai", &ctx);
        assert_eq!(app.session.notices.iter().filter(|n| n.text.contains("isn't one this version reads")).count(), 1);
    }

    /// A pause chosen in so many words stays chosen while the settings are drawn, even when it is
    /// the default's number: it doesn't turn back into the default.
    #[test]
    fn an_explicit_pause_survives_the_settings_being_drawn() {
        let mut app = plan_app();
        let cfg = Config {
            model: "m".into(),
            base_url: "https://llm.example/v1".into(),
            pause: provider::Pause::After(provider::METERED_STEPS),
            ..Config::from_env("custom")
        };
        app.assistant.agent = Some(Agent::new(cfg, &app.session));
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 860.0)).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(4);
        assert_eq!(h.state().assistant.config().map(|c| c.pause), Some(provider::Pause::After(provider::METERED_STEPS)));
    }

    /// The actual Remember checkbox goes through the deferred save path and deletes the stored key.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn assistant_remember_checkbox_forgets_the_key() {
        use egui_kittest::kittest::Queryable;
        use rustgis_engine::data::secrets::{MemorySecrets, SecretStore};
        let store = std::sync::Arc::new(MemorySecrets::new());
        let (mut app, prefs) = keys_app(Some("synthetic-legacy"), Some(store.clone()));
        settle_keys(&mut app);
        let mut h = keys_harness(app);
        h.run_steps(3);
        h.get_by_label("Remember the key on this computer").click();
        h.run_steps(4);
        settle_keys(h.state_mut());
        assert!(!h.state().assistant.remember_key);
        assert_eq!(store.load("assistant/custom").unwrap(), None);
        assert_eq!(prefs.lock().unwrap().get(provider::REMEMBER_KEY_PREF).map(String::as_str), Some("off"));
    }

    /// Ticking Remember after an off startup loads the existing key instead of deleting it.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn assistant_remember_checkbox_loads_an_unread_key() {
        use egui_kittest::kittest::Queryable;
        use rustgis_engine::data::secrets::{MemorySecrets, Secret, SecretStore};
        let store = std::sync::Arc::new(MemorySecrets::new());
        store.save("assistant/custom", &Secret::new("synthetic-stored")).unwrap();
        let (app, prefs) = keys_app_remember(None, Some(store.clone()), false);
        let mut h = keys_harness(app);
        h.run_steps(3);
        h.get_by_label("Remember the key on this computer").click();
        h.run_steps(4);
        settle_keys(h.state_mut());
        assert!(h.state().assistant.remember_key);
        assert_eq!(h.state().assistant.agent.as_ref().unwrap().config.key, "synthetic-stored");
        assert_eq!(store.load("assistant/custom").unwrap(), Some(Secret::new("synthetic-stored")));
        assert_eq!(prefs.lock().unwrap().get(provider::REMEMBER_KEY_PREF).map(String::as_str), Some("on"));
    }

    /// Clearing the focused password field deletes its saved key before the field loses focus.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn assistant_keys_clear_without_waiting_for_focus_loss() {
        use egui_kittest::kittest::Queryable;
        use rustgis_engine::data::secrets::{MemorySecrets, SecretStore};
        let store = std::sync::Arc::new(MemorySecrets::new());
        let (mut app, _) = keys_app(Some("synthetic-legacy"), Some(store.clone()));
        settle_keys(&mut app);
        let mut h = keys_harness(app);
        h.run_steps(3);
        h.get_by_label("API key").focus();
        h.run_steps(2);
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        h.key_press(egui::Key::Backspace);
        h.run_steps(3);
        assert!(h.get_by_label("API key").is_focused());
        assert!(h.state().assistant.agent.as_ref().unwrap().config.key.is_empty());
        settle_keys(h.state_mut());
        assert_eq!(store.load("assistant/custom").unwrap(), None);
    }

    /// Session-only typing waits for focus loss instead of deleting a key on each keystroke.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn assistant_session_key_typing_defers_storage() {
        use egui_kittest::kittest::Queryable;
        use rustgis_engine::data::secrets::{MemorySecrets, SecretError};
        let (app, prefs) = keys_app_remember(None, Some(std::sync::Arc::new(MemorySecrets::failing(SecretError::Denied))), false);
        let mut h = keys_harness(app);
        h.run_steps(3);
        h.get_by_label("API key").focus();
        h.run_steps(2);
        prefs.lock().unwrap().remove("assistant_model_custom");
        for text in ["synthetic", "-session"] {
            h.get_by_label("API key").type_text(text);
            h.run_steps(3);
            assert!(h.get_by_label("API key").is_focused());
            assert!(matches!(h.state().assistant.keys.status("custom"), Some(crate::assistantkeys::Status::Session)));
            assert!(!prefs.lock().unwrap().contains_key("assistant_model_custom"));
        }
        assert_eq!(h.state().assistant.agent.as_ref().unwrap().config.key, "synthetic-session");
        h.get_by_label("Remember the key on this computer").focus();
        h.run_steps(3);
        settle_keys(h.state_mut());
        assert!(prefs.lock().unwrap().contains_key("assistant_model_custom"));
        assert!(matches!(h.state().assistant.keys.status("custom"), Some(crate::assistantkeys::Status::Failed { deleting: true, .. })));
    }

    /// Startup migrates keys for unselected providers without opening the Assistant or contacting models.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn assistant_keys_migrate_all_legacy_providers_at_startup() {
        use rustgis_engine::data::secrets::{MemorySecrets, Secret, SecretStore};
        use std::{
            collections::BTreeMap,
            sync::{Arc, Mutex},
        };
        let prefs = Arc::new(Mutex::new(BTreeMap::from([
            (provider::REMEMBER_KEY_PREF.to_string(), "on".to_string()),
            ("assistant_key_custom".into(), "first".into()),
            ("assistant_key_anthropic".into(), "second".into()),
        ])));
        let store = Arc::new(MemorySecrets::new());
        let mut app = RustGisApp::with_sample();
        let read = prefs.clone();
        app.services.load_pref = Some(Box::new(move |key| read.lock().unwrap().get(key).cloned()));
        let write = prefs.clone();
        app.services.save_pref = Some(Box::new(move |key, value| {
            write.lock().unwrap().insert(key.into(), value.into());
        }));
        app.services.secrets = Some(store.clone());
        let ctx = egui::Context::default();
        poll_keys(&mut app, &ctx);
        let end = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while ["custom", "anthropic"]
            .iter()
            .any(|p| matches!(app.assistant.keys.status(p), Some(crate::assistantkeys::Status::Pending { .. })))
        {
            assert!(std::time::Instant::now() < end);
            std::thread::sleep(std::time::Duration::from_millis(1)); // test-wait: legacy polling for migrated provider keys
            poll_keys(&mut app, &ctx);
        }
        assert!(app.assistant.agent.is_none());
        assert_eq!(store.load("assistant/custom").unwrap(), Some(Secret::new("first")));
        assert_eq!(store.load("assistant/anthropic").unwrap(), Some(Secret::new("second")));
        for p in ["custom", "anthropic"] {
            assert_eq!(prefs.lock().unwrap().get(&format!("assistant_key_{p}")).map(String::as_str), Some(""));
        }
    }

    /// A signed-out ChatGPT settings pane for tests that never contact a provider.
    fn plan_app() -> RustGisApp {
        let mut app = RustGisApp::with_sample();
        let mut cfg = Config::from_env("chatgpt");
        cfg.key.clear();
        cfg.account.clear();
        cfg.client_id.clear();
        app.assistant.agent = Some(Agent::new(cfg, &app.session));
        app.assistant.loaded = true;
        app.run("ui.pane.assistant", serde_json::Value::Null).unwrap();
        app.assistant.settings = true;
        app
    }

    /// Turned off as its extension with a run under way, through the app's own frame: the run
    /// stops, the conversation and the message waiting are kept and said, and nothing is sent
    /// until it is on again.
    #[test]
    fn turning_the_extension_off_stops_a_run_keeps_the_conversation_and_sends_nothing() {
        let mut app = RustGisApp::with_sample();
        let sent = std::sync::Arc::new(std::sync::Mutex::new(0));
        let count = sent.clone();
        app.services.http = Some(Box::new(move |_, _| *count.lock().unwrap() += 1));
        let mut config = Config::from_env("custom");
        config.base_url = "https://example.test/v1".into();
        config.model = "test".into();
        let mut agent = Agent::new(config, &app.session);
        let request = agent.ask("Zoom to Tokyo", &app.session);
        assert!(agent.busy());
        app.assistant.inflight = Some((agent.generation(), crate::Slot::default()));
        app.assistant.agent = Some(agent);
        app.assistant.loaded = true;
        let ctx = egui::Context::default();
        let frame = |app: &mut RustGisApp| {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| app.logic(ui.ctx()));
            output.textures_delta.clear();
        };
        frame(&mut app);
        let said = |app: &RustGisApp| -> Vec<String> {
            app.session.notices.iter().filter(|n| n.text.contains("AI Assistant")).map(|n| n.text.clone()).collect()
        };
        assert_eq!(said(&app), Vec::<String>::new());
        // A message asked for and not sent yet.
        app.run("ui.pane.assistant", serde_json::json!({"ask": "Label the cities"})).unwrap();

        app.run("extension.disable", serde_json::json!({"id": "assistant"})).unwrap();
        // A step that follows the command turning it off (an approved one of its own) isn't sent.
        crate::assistant::follow(&mut app, request, &ctx);
        // A model list due waits too.
        app.assistant.catalog_pending = true;
        frame(&mut app);
        frame(&mut app);
        let agent = app.assistant.agent.as_ref().unwrap();
        assert!(!agent.busy());
        let kept = agent.transcript.len();
        assert!(kept > 0);
        assert!(app.assistant.inflight.is_none() && app.assistant.asked.is_empty());
        assert_eq!(app.assistant.input, "Label the cities");
        assert!(app.ui.right_open.is_empty());
        let notices = said(&app);
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert!(notices[0].contains("running request was stopped") && notices[0].contains("conversation is kept"), "{notices:?}");
        assert_eq!(*sent.lock().unwrap(), 0);
        // Pictures picked before, landing now, are counted in one notice rather than attached; a
        // cancelled pick isn't one.
        for name in ["map.png", "sketch.png", ""] {
            app.open_picked(&format!("{}{name}", crate::ASSISTANT_PICK), &[0]).unwrap();
        }
        frame(&mut app);
        let late: Vec<String> = said(&app).into_iter().filter(|n| n.contains("Pictures not attached")).collect();
        assert_eq!(late.len(), 1, "{late:?}");
        assert!(late[0].ends_with("not attached: 2."), "{late:?}");
        assert!(!app.assistant.pictures.any() && !app.assistant.pictures.reading());

        app.run("extension.enable", serde_json::json!({"id": "assistant"})).unwrap();
        frame(&mut app);
        assert_eq!(app.assistant.agent.as_ref().unwrap().transcript.len(), kept);
        assert_eq!(*sent.lock().unwrap(), 1);
    }

    /// Clicking Stop drops the old UI backoff deadline and streamed chunks before another run.
    #[test]
    fn stop_button_clears_retry_deadline_and_chunks() {
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        let mut config = Config::from_env("custom");
        config.model = "test".into();
        let mut agent = Agent::new(config, &app.session);
        assert!(matches!(agent.ask("hello", &app.session), Step::Send(_)));
        let response = Ok(HttpResponse { status: 503, body: b"{}".to_vec(), headers: vec![("retry-after".into(), "0".into())] });
        assert!(matches!(agent.receive_result(agent.generation(), response, &mut app.session), Step::Retry(_)));
        let generation = agent.generation();
        app.assistant.agent = Some(agent);
        app.assistant.retry = Some((generation, web_time::Instant::now()));
        app.assistant.chunks = Some((generation, Chunks::default()));
        app.assistant.inflight = Some((generation, Slot::default()));
        // Render just the composer: no polling or network dispatch is needed to press Stop.
        let mut h = egui_kittest::Harness::builder().with_size(vec2(600.0, 160.0)).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                let busy = app.assistant.agent.as_ref().is_some_and(Agent::busy);
                let room = ui.available_height();
                composer(app, ui, &Tokens::light(), busy, &ctx, room);
            },
            app,
        );
        h.run();
        h.get_by_label("Stop").click();
        h.step();
        assert!(h.state().assistant.retry.is_none());
        assert!(h.state().assistant.chunks.is_none());
        assert!(h.state().assistant.inflight.is_none());
        assert!(!h.state().assistant.agent.as_ref().unwrap().busy());
    }

    /// A message sent while the assistant is busy is refused with a notice and leaves the draft,
    /// the conversation and the provider alone; an idle assistant raises no such notice.
    #[test]
    fn send_while_busy_is_refused_with_a_notice() {
        const BUSY: &str = "The assistant is busy";
        let ctx = egui::Context::default();
        let mut app = RustGisApp::with_sample();
        let mut config = Config::from_env("custom");
        config.model = "test".into();
        app.assistant.agent = Some(Agent::new(config.clone(), &app.session));
        app.assistant.loaded = true;
        app.session.notices.clear();
        send(&mut app, "   ".into(), &ctx);
        assert!(app.session.notices.iter().all(|n| !n.text.contains(BUSY)));

        let mut agent = Agent::new(config, &app.session);
        assert!(matches!(agent.ask("hello", &app.session), Step::Send(_)));
        let entries = agent.transcript.len();
        app.assistant.agent = Some(agent);
        app.assistant.input = "second thoughts".into();
        send(&mut app, "second thoughts".into(), &ctx);
        assert_eq!(app.session.notices.iter().filter(|n| n.text.contains(BUSY)).count(), 1);
        assert_eq!(app.assistant.input, "second thoughts");
        assert!(!app.assistant.sending_when_ready());
        let agent = app.assistant.agent.as_ref().unwrap();
        assert_eq!(agent.transcript.len(), entries);
        assert!(app.assistant.history.iter().all(|h| h != "second thoughts"));
        // A suggestion, or a command's message, refused while busy is put in the box to send again.
        app.assistant.input.clear();
        send(&mut app, "a suggestion".into(), &ctx);
        assert_eq!(app.assistant.input, "a suggestion");
    }

    /// A sent message clears the draft only when the draft still holds it: text typed while a
    /// message waited (for the key, say) stays in the box.
    #[test]
    fn sending_clears_only_the_draft_it_sent() {
        let ctx = egui::Context::default();
        let mut app = RustGisApp::with_sample();
        let mut config = Config::from_env("custom");
        config.model = "test".into();
        app.assistant.loaded = true;
        // The request goes nowhere: the test is about the draft, not the reply.
        app.services.http = Some(Box::new(|_, _| {}));
        for (draft, sent, kept) in [("newer draft", "waited", "newer draft"), ("  waited ", "waited", "")] {
            app.assistant.agent = Some(Agent::new(config.clone(), &app.session));
            app.assistant.input = draft.into();
            send(&mut app, sent.into(), &ctx);
            assert_eq!(app.assistant.input, kept);
            let agent = app.assistant.agent.as_ref().unwrap();
            assert!(matches!(agent.transcript.first(), Some(Entry::User(t)) if t == sent));
        }
    }

    /// A message the user sent goes before one a command asked for meanwhile, which is then held
    /// in the box with a notice, as any message while the assistant is busy.
    #[test]
    fn a_message_the_user_sent_goes_before_one_a_command_asked_for() {
        let mut app = RustGisApp::with_sample();
        let mut cfg = Config::from_env("custom");
        cfg.model = "test".into();
        app.assistant.agent = Some(Agent::new(cfg, &app.session));
        app.assistant.loaded = true;
        app.services.http = Some(Box::new(|_, _| {}));
        app.assistant.input = "mine".into();
        app.assistant.send_when_ready = true;
        app.assistant.asked.push("theirs".into());
        poll(&mut app, &egui::Context::default());
        let agent = app.assistant.agent.as_ref().unwrap();
        assert!(matches!(agent.transcript.first(), Some(Entry::User(t)) if t == "mine"), "{:?}", agent.transcript);
        assert_eq!(app.assistant.input, "theirs");
    }

    /// What commands ask to send is refused past a limit, whether one message or many, and counting
    /// what the box holds; what was taken before is kept.
    #[test]
    fn messages_asked_for_are_refused_past_a_limit() {
        let mut app = RustGisApp::with_sample();
        let ask = |app: &mut RustGisApp, n: usize| app.run("ui.pane.assistant", serde_json::json!({"ask": "a".repeat(n)}));
        assert!(ask(&mut app, (1 << 20) + 1).is_err());
        assert!(app.assistant.asked.is_empty());
        assert!(ask(&mut app, 600 << 10).is_ok());
        assert!(ask(&mut app, 600 << 10).is_err_and(|e| e.contains("1024 KiB")));
        assert!(ask(&mut app, 10).is_ok());
        assert_eq!(app.assistant.asked.len(), 2);
        app.assistant.input = "b".repeat(500 << 10);
        assert!(ask(&mut app, 10).is_err());
        app.assistant.input.clear();
        app.assistant.asked.clear();
        for _ in 0..64 {
            assert!(ask(&mut app, 1).is_ok());
        }
        assert!(ask(&mut app, 1).is_err_and(|e| e.contains("64")));
        assert_eq!(app.assistant.asked.len(), 64);
    }

    /// A message waits for text a phone's own field sent until the touch interface takes it, and
    /// only where that is drawn: not behind the backstage, nor in the desktop interface.
    #[test]
    fn a_message_waits_for_the_fields_text_only_where_it_is_taken() {
        use rustgis_engine::platform::Typed;
        let places = [(true, false, true), (true, true, false), (false, false, false)];
        // The one being written, and one a command asked for.
        for (command, (touch, backstage, waits)) in places.map(|p| (false, p)).into_iter().chain(places.map(|p| (true, p))) {
            let mut app = RustGisApp::with_sample();
            let mut cfg = Config::from_env("custom");
            cfg.model = "test".into();
            app.assistant.agent = Some(Agent::new(cfg, &app.session));
            app.assistant.loaded = true;
            app.services.http = Some(Box::new(|_, _| {}));
            app.chrome = if touch { Some(|_, _| {}) } else { None };
            app.ui.backstage = backstage;
            app.typed.push(Typed::Text { id: "assistant:message:0".into(), text: "more".into() });
            if command {
                app.assistant.asked.push("Zoom to Tokyo".into());
            } else {
                app.assistant.input = "Zoom to Tokyo".into();
                app.assistant.send_when_ready = true;
            }
            poll(&mut app, &egui::Context::default());
            let at = format!("command {command}, touch {touch}, backstage {backstage}");
            assert_eq!(app.assistant.waiting_to_send(), waits, "{at}");
            assert_eq!(app.assistant.agent.as_ref().unwrap().busy(), !waits, "{at}");
        }
    }

    /// Signing out sends nothing still waiting: the message stays in the box, and one a command
    /// asked for goes into it, above what was being written.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn signing_out_leaves_a_waiting_message_in_the_box() {
        let mut app = RustGisApp::with_sample();
        let mut cfg = Config::from_env("custom");
        app.assistant.input = "waited".into();
        app.assistant.send_when_ready = true;
        app.assistant.asked.push("asked".into());
        app.assistant.asked.push("asked next".into());
        app.assistant.asked.push("asked next".into());
        assistant::forget_sign_in(&mut app, &mut cfg);
        assert!(!app.assistant.sending_when_ready() && app.assistant.asked.is_empty());
        // In the order they were asked for, above what was being written, one asked for twice
        // kept twice.
        assert_eq!(app.assistant.input, "asked\nasked next\nasked next\nwaited");
        // The same with nothing being written.
        app.assistant.input.clear();
        app.assistant.asked = vec!["again".into(), "again".into()];
        app.assistant.hold();
        assert_eq!(app.assistant.input, "again\nagain");
    }

    /// A new conversation, or a peer's project replacing this one, sends nothing still waiting
    /// into it: the message stays in the box. A command's message, asked for before, goes there too.
    #[test]
    fn a_message_waiting_is_kept_in_the_box_and_not_sent_into_what_follows() {
        let mut app = RustGisApp::with_sample();
        app.assistant.agent = Some(Agent::new(Config::from_env("custom"), &app.session));
        for replace in [assistant::new_conversation as fn(&mut RustGisApp), assistant::peer_replaced] {
            app.assistant.input = "from before".into();
            app.assistant.send_when_ready = true;
            replace(&mut app);
            assert!(!app.assistant.sending_when_ready());
            assert_eq!(app.assistant.input, "from before");
            app.assistant.input.clear();
            app.run("ui.pane.assistant", serde_json::json!({"ask": "from a command"})).unwrap();
            replace(&mut app);
            assert!(app.assistant.asked.is_empty());
            assert_eq!(app.assistant.input, "from a command");
        }
    }

    /// Real pending reviews keep their reach visible while exact requests wait under Details.
    #[test]
    fn compact_approval_details_preserve_frozen_request_and_defaults() {
        use egui_kittest::kittest::Queryable;
        use serde_json::json;

        for (tool, args, expected) in [
            (
                "run",
                json!({"script": concat!(
                    "layer.visibility {\"layer\":\"Countries\",\"visible\":false}\n",
                    "layer.visibility {\"visible\":false}\n",
                    "map.addTiles {\"name\":\"Synthetic tiles\",\"url\":\"https://tiles.invalid/{z}/{x}/{y}.png\"}"
                )}),
                vec!["3 project edits", "line 3 (map.addTiles)", "World / Countries", "https://tiles.invalid/{z}/{x}/{y}.png"],
            ),
            (
                "run_command",
                json!({"command":"layer.addSql","params":{"sql":"FROM t","database":"/synthetic/views.duckdb"}}),
                vec!["views in the database /synthetic/views.duckdb", "Destinations"],
            ),
        ] {
            let mut app = RustGisApp::with_sample();
            app.session.run("map.basemap", &json!({"name":"ocean"})).unwrap();
            app.session.run("layer.select", &json!({"layer":"Cities"})).unwrap();
            let config = Config {
                provider: "custom".into(),
                base_url: "https://provider.invalid/v1".into(),
                model: "synthetic".into(),
                key: String::new(),
                account: String::new(),
                client_id: String::new(),
                session: String::new(),
                reasoning: None,
                effort: String::new(),
                efforts: Vec::new(),
                openrouter_private: true,
                tool_output_token_limit: rustgis_assistant::tools::DEFAULT_OUTPUT_TOKENS,
                pause: rustgis_assistant::provider::Pause::ByBilling,
            };
            let mut agent = Agent::new(config, &app.session);
            assert!(matches!(agent.ask("Review only", &app.session), Step::Send(_)));
            let body = json!({"choices":[{"message":{"role":"assistant","content":null,"tool_calls":[{
                "id":"compact-card","type":"function","function":{"name":tool,"arguments":args.to_string()}
            }]},"finish_reason":"tool_calls"}]})
            .to_string()
            .into_bytes();
            assert_eq!(
                agent.receive(agent.generation(), Ok(HttpResponse { status: 200, body, headers: vec![] }), &mut app.session),
                Step::Confirm
            );
            let exact = agent.pending_review().unwrap().what.clone();
            let can_always = agent.pending(&app.session).unwrap().2;
            let project = serde_json::to_value(&app.session.project).unwrap();
            app.assistant.agent = Some(agent);
            let mut fonts = false;
            let mut h = egui_kittest::Harness::builder().with_size(vec2(680.0, 600.0)).build_ui_state(
                move |ui, app: &mut RustGisApp| {
                    if !fonts {
                        crate::theme::install_fonts(ui.ctx(), &[], None);
                        fonts = true;
                        ui.ctx().request_repaint();
                        return;
                    }
                    let ctx = ui.ctx().clone();
                    let room = ui.available_height();
                    composer(app, ui, &Tokens::light(), true, &ctx, room);
                },
                app,
            );
            h.run();
            assert!(h.query_by_label(&exact).is_none(), "raw vehicle starts collapsed");
            for text in expected {
                assert!(h.query_by_label_contains(text).is_some(), "missing overview context: {text}");
            }
            assert!(h.query_by_label_contains("Starting active layer: Cities; selected layers: [Cities]").is_some());
            assert_eq!(h.query_by_label("Don't ask again for exactly this action").is_some(), can_always);
            h.get_by_label("Details").click();
            h.run();
            h.get_by_label(&exact);
            h.get_by_label("Allow");
            h.get_by_label("Decline");
            h.get_by_label("Details").click();
            h.run();
            assert!(h.query_by_label(&exact).is_none());
            assert_eq!(h.state().assistant.agent.as_ref().unwrap().pending_review().unwrap().what, exact);
            assert_eq!(serde_json::to_value(&h.state().session.project).unwrap(), project);
            assert!(!h.state().assistant.always);
        }
    }

    #[test]
    fn plan_settings_order_and_signed_out_model() {
        use egui_kittest::kittest::{NodeT, Queryable};
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(800.0, 600.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                // The fonts its headings need are there from the second frame.
                if !std::mem::replace(&mut fonts, true) {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    return;
                }
                settings(app, ui, &Tokens::light());
            },
            plan_app(),
        );
        h.run();
        let provider = h.get_by_label("Provider").rect().min.y;
        let account = h.get_by_label("Account").rect().min.y;
        let model = h.get_by_label("Model").rect().min.y;
        assert!(provider < account && account < model);
        assert!(h.query_by_label("Address").is_none());
        assert!(h.get_by_label("Sign in to choose a model.").accesskit_node().is_disabled());
        let mut cfg = Config::from_env("custom");
        cfg.model = "local-model".into();
        h.state_mut().assistant.agent.as_mut().unwrap().config = cfg;
        h.run();
        assert!(h.query_by_label("Address").is_some());
        assert!(h.query_by_label("API key").is_some());
    }

    /// The AI provider section folds away once set up, and the choice is saved.
    #[test]
    fn provider_section_collapses_and_is_remembered() {
        use egui_kittest::kittest::Queryable;
        use std::sync::{Arc, Mutex};
        let mut app = plan_app();
        let saved = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
        let log = saved.clone();
        app.services.save_pref = Some(Box::new(move |k, v| log.lock().unwrap().push((k.to_string(), v.to_string()))));
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(800.0, 600.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                // The fonts its headings need are there from the second frame.
                if !std::mem::replace(&mut fonts, true) {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    return;
                }
                settings(app, ui, &Tokens::light());
            },
            app,
        );
        h.run();
        assert!(h.query_by_label("Provider").is_some());
        h.get_by_label("AI provider").click();
        h.run();
        assert!(h.query_by_label("Provider").is_none());
        assert!(h.state().assistant.provider_closed);
        assert!(saved.lock().unwrap().contains(&("assistant_provider_closed".into(), "on".into())));
        h.get_by_label("AI provider").click();
        h.run();
        assert!(h.query_by_label("Provider").is_some());
        assert!(saved.lock().unwrap().contains(&("assistant_provider_closed".into(), String::new())));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn waiting_controls_reopen_copy_and_cancel() {
        use egui_kittest::kittest::Queryable;
        let url = "https://auth.openai.com/synthetic-sign-in";
        let mut h = egui_kittest::Harness::builder().with_size(vec2(260.0, 220.0)).build_ui_state(
            |ui, actions: &mut (bool, bool)| {
                let (reopen, cancel) = waiting_for_browser(ui, &Tokens::light(), url);
                actions.0 |= reopen;
                actions.1 |= cancel;
            },
            (false, false),
        );
        h.step();
        for label in ["Waiting for the browser…", "Open browser again", "Copy sign-in link", "Cancel"] {
            let rect = h.get_by_label(label).rect();
            assert!(rect.max.x <= 260.0 && rect.max.y <= 220.0, "{label}: {rect:?}");
        }
        h.get_by_label("Open browser again").click();
        h.step();
        assert_eq!(*h.state(), (true, false));
        h.get_by_label("Copy sign-in link").click();
        h.step();
        assert!(h.output().platform_output.commands.iter().any(|c| matches!(c, egui::OutputCommand::CopyText(text) if text == url)));
        h.get_by_label("Cancel").click();
        h.step();
        assert_eq!(*h.state(), (true, true));
    }

    /// A provider's page takes the pane: neither the message box nor the conversation shows under
    /// it, and its main button is in the smallest window without scrolling.
    #[test]
    fn a_page_takes_the_pane_and_keeps_its_button_in_view() {
        use egui_kittest::kittest::Queryable;
        for (plan, button) in [(true, "Continue with ChatGPT"), (false, "Start chatting")] {
            for size in [vec2(1280.0, 672.0), vec2(800.0, 600.0)] {
                let mut app = plan_app();
                if !plan {
                    let mut config = Config::from_env("anthropic");
                    config.key.clear();
                    app.assistant.agent = Some(Agent::new(config, &app.session));
                }
                let mut h = egui_kittest::Harness::builder().with_size(size).build_ui_state(
                    |ui, app: &mut RustGisApp| {
                        let ctx = ui.ctx().clone();
                        app.logic(&ctx);
                        app.ui(ui);
                    },
                    app,
                );
                h.run_steps(8);
                // By its role: the page's title may read the same.
                let main = h.get_by_role_and_label(egui::accesskit::Role::Button, button).rect();
                assert!(main.min.y >= 0.0 && main.max.y <= h.ctx.content_rect().max.y - 26.0, "{button} at {size:?}: {main:?}");
                assert!(h.query_by_label("Send").is_none());
                h.get_by_label("Back to choices").click();
                h.run_steps(8);
                assert!(in_window(&h, "Connect my agent") && in_window(&h, "Use an API key"), "{size:?}");
                h.get_by_label("Back to the conversation").click();
                h.run_steps(8);
                assert!(in_window(&h, "Send"));
            }
        }
    }

    /// With no AI chosen the pane asks how to use one, its own page for each and no key first. A
    /// saved choice only a newer RustGIS has counts as none, and looking around leaves it saved.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_pane_starts_with_the_choices_and_keeps_one_it_does_not_know() {
        use egui_kittest::kittest::Queryable;
        use std::sync::{Arc, Mutex};
        if !in_isolated_settings("assistantpane::tests::the_pane_starts_with_the_choices_and_keeps_one_it_does_not_know") {
            return;
        }
        for newer in [None, Some("a-newer-provider")] {
            let prefs = Arc::new(Mutex::new(std::collections::HashMap::<String, String>::new()));
            if let Some(newer) = newer {
                prefs.lock().unwrap().insert(provider::PROVIDER_PREF.into(), newer.into());
            }
            let mut app = RustGisApp::with_sample();
            let (read, write) = (prefs.clone(), prefs.clone());
            app.services.load_pref = Some(Box::new(move |k| read.lock().unwrap().get(k).cloned()));
            app.services.save_pref = Some(Box::new(move |k, v| {
                write.lock().unwrap().insert(k.into(), v.into());
            }));
            app.connect.detected = Some(Vec::new());
            app.run("ui.pane.assistant", serde_json::Value::Null).unwrap();
            let mut h = page_window(app);
            h.get_by_label("Connect my agent");
            assert!(h.query_by_label("API key").is_none(), "a key is asked for first");
            h.get_by_label("Use an API key").click();
            h.run_steps(3);
            assert!(h.query_all_by_label("API key").next().is_some(), "its page asks for the key");
            h.get_by_label("Back to choices").click();
            h.run_steps(3);
            h.get_by_label("Connect my agent");
            let saved = prefs.lock().unwrap().get(provider::PROVIDER_PREF).cloned().unwrap_or_default();
            assert_eq!(saved, newer.unwrap_or_default());
        }
    }

    /// The Assistant's window with `saved` as its settings, which it reads and writes.
    #[cfg(not(target_arch = "wasm32"))]
    fn window_with_settings(saved: &[(&str, &str)]) -> (egui_kittest::Harness<'static, RustGisApp>, KeyPrefs) {
        let saved = saved.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let prefs: KeyPrefs = std::sync::Arc::new(std::sync::Mutex::new(saved));
        let mut app = RustGisApp::with_sample();
        let (read, write) = (prefs.clone(), prefs.clone());
        app.services.load_pref = Some(Box::new(move |k| read.lock().unwrap().get(k).cloned()));
        app.services.save_pref = Some(Box::new(move |k, v| {
            write.lock().unwrap().insert(k.into(), v.into());
        }));
        app.connect.detected = Some(Vec::new());
        app.run("ui.pane.assistant", serde_json::Value::Null).unwrap();
        (page_window(app), prefs)
    }

    /// An AI only looked at isn't the one RustGIS opens with next time, whatever is entered on its
    /// page; one put to use is, and so is the first one.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn an_ai_only_looked_at_is_not_saved_as_the_one_in_use() {
        use egui_kittest::kittest::Queryable;
        if !in_isolated_settings("assistantpane::tests::an_ai_only_looked_at_is_not_saved_as_the_one_in_use") {
            return;
        }
        let mine = [(provider::PROVIDER_PREF, "custom"), ("assistant_model_custom", "mine")];
        let saved = |prefs: &KeyPrefs, key: &str| prefs.lock().unwrap().get(key).cloned().unwrap_or_default();
        for (end, then) in [
            ("look", "custom"),
            ("enter", "custom"),
            ("another page", "custom"),
            ("start", "ollama"),
            ("gear", "ollama"),
            ("send", "ollama"),
            ("sign in", "chatgpt"),
            ("menu", "ollama"),
        ] {
            let (mut h, prefs) = window_with_settings(&mine);
            let ctx = h.ctx.clone();
            if end == "menu" {
                // It lacks nothing: chosen, not looked at.
                crate::assistantstart::switch_provider(h.state_mut(), "ollama", &ctx);
                h.run_steps(4);
                assert_eq!(saved(&prefs, provider::PROVIDER_PREF), then, "{end}");
                continue;
            }
            crate::assistantstart::show_choices(h.state_mut());
            h.run_steps(4);
            h.get_by_label(if end == "sign in" { "Sign in with ChatGPT" } else { "Use Ollama" }).click();
            h.run_steps(4);
            assert_eq!(saved(&prefs, provider::PROVIDER_PREF), "custom", "{end}: its page opened");
            match end {
                "enter" => {
                    let app = h.state_mut();
                    let before = (app.assistant.config().unwrap().clone(), app.assistant.remember_key());
                    let typed = Config { model: "typed".into(), ..before.0.clone() };
                    assistant::apply_settings(app, typed, before, &ctx);
                    h.run_steps(4);
                    assert_eq!(saved(&prefs, "assistant_model_ollama"), "typed", "what is entered is kept");
                }
                "another page" => {
                    crate::assistantstart::show_choices(h.state_mut());
                    h.run_steps(4);
                    h.get_by_label("Use an API key").click();
                    h.run_steps(4);
                    assert_eq!(saved(&prefs, provider::PROVIDER_PREF), "custom", "{end}");
                    h.get_by_label("Back to choices").click();
                    h.run_steps(4);
                    assert_eq!(h.state().assistant.config().unwrap().provider, "custom");
                }
                "start" => h.get_by_label("Start chatting").click(),
                "gear" => crate::assistantstart::gear(h.state_mut()),
                "send" => assert!(crate::assistantstart::may_send(h.state_mut())),
                "sign in" => {
                    let account = chatgpt::Credentials { scopes: vec![chatgpt::PLAN_SCOPE.into()], ..Default::default() };
                    assistant::signed_in(h.state_mut(), &account, &ctx);
                }
                _ => {}
            }
            h.run_steps(4);
            assert_eq!(saved(&prefs, provider::PROVIDER_PREF), then, "{end}");
        }
        // The first one, with none before it, also from one page to another.
        let (mut h, prefs) = window_with_settings(&[]);
        for (choice, id) in [("Use Ollama", "ollama"), ("Use LM Studio or another OpenAI-compatible server", "custom")] {
            crate::assistantstart::show_choices(h.state_mut());
            h.run_steps(4);
            h.get_by_label(choice).click();
            h.run_steps(4);
            assert_eq!(saved(&prefs, provider::PROVIDER_PREF), id);
        }
        // One named outside RustGIS, its page opened by itself for what it lacks: left, it isn't saved.
        let (mut h, prefs) = window_with_settings(&[]);
        let app = h.state_mut();
        app.assistant.agent = Some(Agent::new(Config::from_env("openai"), &app.session));
        app.assistant.start = Default::default();
        app.assistant.settings = true;
        h.run_steps(4);
        h.get_by_label("Back to choices");
        crate::assistantstart::gear(h.state_mut());
        h.run_steps(4);
        assert_eq!(saved(&prefs, provider::PROVIDER_PREF), "");
    }

    /// **Use an API key** opens the provider set up before, also when Anthropic's page, which it
    /// opens when there is none, was looked at first.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn use_an_api_key_opens_the_provider_set_up_before() {
        use egui_kittest::kittest::Queryable;
        if !in_isolated_settings("assistantpane::tests::use_an_api_key_opens_the_provider_set_up_before") {
            return;
        }
        let opens = |h: &mut egui_kittest::Harness<'static, RustGisApp>| {
            crate::assistantstart::show_choices(h.state_mut());
            h.run_steps(4);
            h.get_by_label("Use an API key").click();
            h.run_steps(4);
            h.state().assistant.config().unwrap().provider.clone()
        };
        let (mut h, prefs) = window_with_settings(&[(provider::PROVIDER_PREF, "ollama"), ("assistant_model_ollama", "m")]);
        assert_eq!(opens(&mut h), "anthropic", "none set up");
        prefs.lock().unwrap().insert("assistant_model_openai".into(), "gpt".into());
        let prefs = prefs.lock().unwrap().clone();
        let saved: Vec<(&str, &str)> = prefs.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let (mut h, _) = window_with_settings(&saved);
        assert_eq!(opens(&mut h), "openai");
        // One whose key is known comes before one that only has a model saved.
        let (mut h, _) = window_with_settings(&saved);
        let ctx = h.ctx.clone();
        let app = h.state_mut();
        app.assistant.keys.load("mistral", "", None, false, None, &ctx);
        app.assistant.keys.edit("mistral", "k");
        assert_eq!(opens(&mut h), "mistral");
    }

    /// An AI only picked in the key page's list, or opened from the AI menus, isn't one set up before.
    /// From the settings, the pick is the AI in use.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn an_ai_only_picked_in_the_list_is_not_one_set_up_before() {
        use egui_kittest::kittest::Queryable;
        if !in_isolated_settings("assistantpane::tests::an_ai_only_picked_in_the_list_is_not_one_set_up_before") {
            return;
        }
        for way in ["list", "settings", "menu"] {
            let from_settings = way == "settings";
            let id = if from_settings { "openai" } else { "ollama" };
            let model = format!("assistant_model_{id}");
            let (mut h, prefs) = window_with_settings(&[(provider::PROVIDER_PREF, id), (&model, "m")]);
            until_read(&mut h);
            let saved = |key: &str| prefs.lock().unwrap().get(key).cloned().unwrap_or_default();
            if from_settings {
                let app = h.state_mut();
                app.assistant.agent.as_mut().unwrap().config.key = "k".into();
                crate::assistantstart::gear(app);
                h.run_steps(4);
                h.get_by_label("Change the model").click();
            } else if way == "list" {
                crate::assistantstart::show_choices(h.state_mut());
                h.run_steps(4);
                h.get_by_label("Use an API key").click();
            }
            h.run_steps(4);
            if way == "menu" {
                let ctx = h.ctx.clone();
                crate::assistantstart::switch_provider(h.state_mut(), "mistral", &ctx);
            } else {
                h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Provider").click();
                h.run_steps(4);
                h.get_by_label("Mistral").click();
            }
            until_read(&mut h);
            assert_eq!(h.state().assistant.config().unwrap().provider, "mistral");
            assert_eq!(saved("assistant_model_mistral"), "", "{way}: nothing was entered");
            assert_eq!(saved(provider::PROVIDER_PREF), if from_settings { "mistral" } else { "ollama" });
            if from_settings {
                continue;
            }
            h.get_by_label("Back to choices").click();
            h.run_steps(4);
            h.get_by_label("Use an API key").click();
            h.run_steps(4);
            assert_eq!(h.state().assistant.config().unwrap().provider, "anthropic", "none set up");
        }
    }

    /// The settings say where the key is, for an AI that has one.
    #[test]
    fn the_settings_name_the_key_of_an_ai_that_has_one() {
        use egui_kittest::kittest::Queryable;
        for (id, key, named) in [("anthropic", "k", true), ("custom", "k", true), ("custom", "", false), ("ollama", "", false)] {
            let mut app = plan_app();
            let config = Config { model: "m".into(), key: key.into(), ..Config::from_env(id) };
            app.assistant.agent = Some(Agent::new(config, &app.session));
            crate::assistantstart::gear(&mut app);
            let h = page_window(app);
            h.get_by_label("Change the model");
            assert_eq!(h.query_by_label("Model and key").is_some(), named, "{id} {key:?}");
        }
    }

    /// **Back** from another AI gives the one in use as its page left it, and a later change saves that.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn back_keeps_what_was_changed_on_the_page_of_the_ai_in_use() {
        use egui_kittest::kittest::Queryable;
        if !in_isolated_settings("assistantpane::tests::back_keeps_what_was_changed_on_the_page_of_the_ai_in_use") {
            return;
        }
        let (mut h, prefs) = window_with_settings(&[
            (provider::PROVIDER_PREF, "openrouter"),
            ("assistant_model_openrouter", "old"),
            ("assistant_key_openrouter", "k"),
            (provider::OPENROUTER_PRIVATE_PREF, "off"),
        ]);
        let ctx = h.ctx.clone();
        let change = |h: &mut egui_kittest::Harness<'static, RustGisApp>, set: &dyn Fn(&mut Config)| {
            let app = h.state_mut();
            let before = (app.assistant.config().unwrap().clone(), app.assistant.remember_key());
            let mut cfg = before.0.clone();
            set(&mut cfg);
            assistant::apply_settings(app, cfg, before, &ctx);
            h.run_steps(4);
        };
        crate::assistantstart::show_choices(h.state_mut());
        h.run_steps(4);
        h.get_by_label("Use an API key").click();
        h.run_steps(4);
        change(&mut h, &|cfg| {
            (cfg.model, cfg.base_url, cfg.openrouter_private) = ("new".into(), "https://proxy.example/v1".into(), true);
        });
        h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Provider").click();
        h.run_steps(4);
        h.get_by_label("Mistral").click();
        h.run_steps(4);
        assert_eq!(h.state().assistant.config().unwrap().provider, "mistral");
        h.get_by_label("Back to choices").click();
        h.run_steps(4);
        let now = h.state().assistant.config().unwrap();
        assert_eq!((now.provider.as_str(), now.model.as_str(), now.base_url.as_str()), ("openrouter", "new", "https://proxy.example/v1"));
        assert!(now.openrouter_private);
        change(&mut h, &|cfg| cfg.pause = provider::Pause::Never);
        let prefs = prefs.lock().unwrap();
        assert_eq!(prefs["assistant_model_openrouter"], "new");
        assert_eq!(prefs[&provider::url_pref("openrouter")], "https://proxy.example/v1");
        assert_eq!(prefs[provider::OPENROUTER_PRIVATE_PREF], "on");
    }

    /// What a provider does with requests is on its page, not in a fold.
    #[test]
    fn a_providers_page_says_what_it_does_with_the_data() {
        use egui_kittest::kittest::Queryable;
        for (id, said) in [("chatgpt", "Improve the model"), ("gemini", "people may read them"), ("ollama", "at the chosen address")] {
            let mut app = plan_app();
            let mut config = Config::from_env(id);
            config.key.clear();
            app.assistant.agent = Some(Agent::new(config, &app.session));
            let mut h = page_window(app);
            // One that is ready opens the settings first.
            if id == "ollama" {
                h.get_by_label("Change the model").click();
                h.run_steps(3);
            }
            h.get_by_label_contains(said);
        }
    }

    /// The whole window, a few frames in.
    fn page_window(app: RustGisApp) -> egui_kittest::Harness<'static, RustGisApp> {
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1280.0, 900.0)).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(8);
        h
    }

    /// Looking at another AI while a reply is on its way: the choices wait, and the reply goes on.
    #[test]
    fn the_choices_never_stop_a_reply() {
        use egui_kittest::kittest::Queryable;
        const FIRST: &str = "Wait for the Assistant to finish.";
        let mut app = plan_app();
        let config = Config { model: "m".into(), ..Config::from_env("custom") };
        let mut agent = Agent::new(config, &app.session);
        assert!(matches!(agent.ask("hello", &app.session), Step::Send(_)));
        let generation = agent.generation();
        app.assistant.agent = Some(agent);
        app.assistant.inflight = Some((generation, Slot::default()));
        app.assistant.start.unchosen = false;
        crate::assistantstart::show_choices(&mut app);
        let mut h = page_window(app);
        h.get_by_label(FIRST);
        for label in ["Sign in with ChatGPT", "Use Ollama", "Use an API key"] {
            h.get_by_label(label).click();
            h.run_steps(3);
            let agent = h.state().assistant.agent.as_ref().unwrap();
            assert!(agent.busy() && agent.generation() == generation && agent.config.provider == "custom", "{label} stopped it");
        }
        crate::assistant::stop(h.state_mut());
        h.run_steps(3);
        assert!(h.query_by_label(FIRST).is_none());
        h.get_by_label("Use Ollama").click();
        h.run_steps(3);
        assert_eq!(h.state().assistant.config().unwrap().provider, "ollama");
    }

    /// The message box shown over a page for a reply stays, on the next page too, once the reply ends: what is typed goes
    /// on in it, and Delete there deletes no feature.
    #[test]
    fn typing_over_a_page_outlasts_the_reply() {
        use egui_kittest::kittest::{NodeT, Queryable};
        for page in ["settings", "model", "connect"] {
            let mut h = chat(Vec::new(), "m");
            let config = Config { model: "m".into(), ..Config::from_env("custom") };
            let mut agent = Agent::new(config, &h.state().session);
            assert!(matches!(agent.ask("hello", &h.state().session), Step::Send(_)));
            let (generation, slot) = (agent.generation(), Slot::default());
            let app = h.state_mut();
            app.assistant.agent = Some(agent);
            app.assistant.inflight = Some((generation, slot.clone()));
            let id = app.session.map().layers.iter().find(|l| l.name == "Cities").unwrap().id;
            app.run("select.all", serde_json::json!({"layer": id})).unwrap();
            let rows = |app: &RustGisApp| app.session.map().layers.iter().find(|l| l.name == "Cities").unwrap().dataset.features.len();
            let before = rows(app);
            if page == "connect" {
                crate::connectui::open_view(app);
            } else {
                crate::assistantstart::gear(app);
            }
            h.run_steps(4);
            if page == "model" {
                h.get_by_label("Change the model").click();
                h.run_steps(4);
            }
            let input = egui::Id::unique("assistant_input");
            h.ctx.memory_mut(|m| m.request_focus(input));
            h.run_steps(2);
            h.event(egui::Event::Text("Zoom".into()));
            h.run_steps(2);
            let body = serde_json::json!({"choices": [{"message": {"role": "assistant", "content": "Done."}, "finish_reason": "stop"}]});
            *slot.lock().unwrap() = Some(Ok(HttpResponse { status: 200, body: body.to_string().into_bytes(), headers: vec![] }));
            h.run_steps(6);
            assert!(!h.state().assistant.busy(), "{page}: the reply ended");
            h.event(egui::Event::Text(" in".into()));
            h.run_steps(2);
            h.key_press(egui::Key::Delete);
            h.run_steps(4);
            assert_eq!(h.state().assistant.input, "Zoom in", "{page}");
            assert_eq!(rows(h.state()), before, "{page}: Delete in the box deleted features");
            // It stays from one page to the next too.
            if page == "settings" {
                h.get_by_label("Change the model").click();
                h.run_steps(4);
                assert_eq!(h.get_by_role(egui::accesskit::Role::MultilineTextInput).accesskit_node().value().as_deref(), Some("Zoom in"));
                h.get_by_label("Back to settings").click();
                h.run_steps(4);
            }
            // Off the page, and on one again with nothing under way, it isn't kept.
            h.get_by_label(if page == "model" { "Back to settings" } else { "Back to the conversation" }).click();
            h.run_steps(4);
            if page == "model" {
                h.get_by_label("Back to the conversation").click();
                h.run_steps(4);
            }
            crate::assistantstart::gear(h.state_mut());
            h.run_steps(4);
            assert!(h.query_by_role(egui::accesskit::Role::MultilineTextInput).is_none(), "{page}");
        }
    }

    /// Switching to an AI that lacks its key from the menu, then **Back**, gives the one before back.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn back_after_switching_in_the_menu_gives_the_ai_before() {
        use egui_kittest::kittest::Queryable;
        if !in_isolated_settings("assistantpane::tests::back_after_switching_in_the_menu_gives_the_ai_before") {
            return;
        }
        let mut h = chat(Vec::new(), "m");
        let app = h.state_mut();
        app.assistant.agent = Some(Agent::new(Config { model: "mine".into(), ..Config::from_env("ollama") }, &app.session));
        h.run_steps(4);
        let ctx = h.ctx.clone();
        crate::assistantstart::switch_provider(h.state_mut(), "ollama-cloud", &ctx);
        until_read(&mut h);
        assert_eq!(h.state().assistant.config().unwrap().provider, "ollama-cloud");
        h.get_by_label("Back to choices").click();
        h.run_steps(4);
        h.get_by_label("Back to the conversation").click();
        h.run_steps(4);
        let config = h.state().assistant.config().unwrap();
        assert_eq!((config.provider.as_str(), config.model.as_str()), ("ollama", "mine"));
    }

    /// Runs until the key or sign-in being read is in, and what follows it is drawn.
    #[cfg(not(target_arch = "wasm32"))]
    fn until_read(h: &mut egui_kittest::Harness<'_, RustGisApp>) {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while assistant::key_loading(h.state()) {
            assert!(std::time::Instant::now() < until, "the key wasn't read");
            h.step();
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the read is on a worker, and the harness steps by hand
        }
        h.run_steps(6);
    }

    /// A key read while another AI was in use is there again after **Back**.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn back_gives_the_key_read_meanwhile() {
        use egui_kittest::kittest::Queryable;
        if !in_isolated_settings("assistantpane::tests::back_gives_the_key_read_meanwhile") {
            return;
        }
        let mut h = chat(Vec::new(), "m");
        let ctx = h.ctx.clone();
        let app = h.state_mut();
        app.assistant.keys.load("openai", "", None, false, None, &ctx);
        app.assistant.agent = Some(Agent::new(Config { model: "mine".into(), ..Config::from_env("openai") }, &app.session));
        crate::assistantstart::switch_provider(app, "ollama-cloud", &ctx);
        until_read(&mut h);
        h.state_mut().assistant.keys.edit("openai", "read-late");
        h.get_by_label("Back to choices").click();
        h.run_steps(4);
        let config = h.state().assistant.config().unwrap();
        assert_eq!((config.provider.as_str(), config.key.as_str()), ("openai", "read-late"));
    }

    /// **Back** to a ChatGPT sign-in reads it and its models again: they hold the efforts it offers.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn back_to_a_sign_in_reads_its_models_again() {
        if !in_isolated_settings("assistantpane::tests::back_to_a_sign_in_reads_its_models_again") {
            return;
        }
        for key in ["", "token"] {
            let mut app = plan_app();
            app.assistant.agent.as_mut().unwrap().config.key = key.into();
            let ctx = egui::Context::default();
            crate::assistantstart::switch_provider(&mut app, "ollama-cloud", &ctx);
            app.assistant.catalog_pending = false;
            crate::assistantstart::back(&mut app, &ctx);
            assert_eq!(app.assistant.config().unwrap().provider, "chatgpt");
            assert!(app.assistant.sign_in_read.is_some(), "{key:?}");
            assert_eq!(app.assistant.catalog_pending, !key.is_empty(), "signed out, there is no list to ask for");
        }
    }

    /// Switching to an AI whose sign-in is still being read waits for it: the page to set it up
    /// opens only when it is missing.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn switching_waits_for_the_sign_in_before_asking_for_one() {
        use egui_kittest::kittest::Queryable;
        if !in_isolated_settings("assistantpane::tests::switching_waits_for_the_sign_in_before_asking_for_one") {
            return;
        }
        for signed_in in [true, false] {
            let mut h = chat(Vec::new(), "m");
            let ctx = h.ctx.clone();
            let app = h.state_mut();
            app.assistant.agent = Some(Agent::new(Config { model: "mine".into(), ..Config::from_env("ollama") }, &app.session));
            crate::assistantstart::switch_provider(app, "chatgpt", &ctx);
            assert!(assistant::key_loading(app) && !app.assistant.settings, "not known yet");
            // The read ends.
            app.assistant.sign_in_read = None;
            app.assistant.agent.as_mut().unwrap().config.key = if signed_in { "token".into() } else { String::new() };
            h.run_steps(6);
            assert_eq!(h.state().assistant.settings, !signed_in);
            assert_eq!(h.query_by_label("Back to choices").is_some(), !signed_in);
        }
    }

    /// Going back to the conversation while a key or sign-in is still being read is the user's choice:
    /// the page to set the AI up doesn't open over it when the read ends without one.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_read_that_ends_later_leaves_the_conversation() {
        use egui_kittest::kittest::Queryable;
        if !in_isolated_settings("assistantpane::tests::a_read_that_ends_later_leaves_the_conversation") {
            return;
        }
        for page in ["Another AI…", "Connect my agent"] {
            let mut h = chat(Vec::new(), "m");
            let ctx = h.ctx.clone();
            let app = h.state_mut();
            app.connect.detected = Some(Vec::new());
            app.assistant.agent = Some(Agent::new(Config { model: "mine".into(), ..Config::from_env("ollama") }, &app.session));
            crate::assistantstart::switch_provider(app, "chatgpt", &ctx);
            // The read goes on until the test ends it.
            app.assistant.sign_in_read = Some((None, Slot::default()));
            h.run_steps(4);
            h.get_by_label("Who answers").click();
            h.run_steps(4);
            h.get_by_label(page).click();
            h.run_steps(4);
            h.get_by_label("Back to the conversation").click();
            h.run_steps(4);
            assert!(assistant::key_loading(h.state()));
            assert!(!crate::assistantstart::only_tried(h.state(), "chatgpt"), "{page}: it is the one in use");
            let app = h.state_mut();
            app.assistant.sign_in_read = None;
            app.assistant.agent.as_mut().unwrap().config.key.clear();
            h.run_steps(6);
            assert!(!h.state().assistant.settings, "{page}");
            h.get_by_label("Who answers");
        }
    }

    /// Back to the choices from the connect view shows them at once, also while the startup's key read
    /// goes on, and the read's end doesn't open the connect view again, though agents are let in.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_read_that_ends_later_leaves_the_choices() {
        use egui_kittest::kittest::Queryable;
        if !in_isolated_settings("assistantpane::tests::a_read_that_ends_later_leaves_the_choices") {
            return;
        }
        let mut h = chat(Vec::new(), "m");
        let app = h.state_mut();
        app.connect.detected = Some(Vec::new());
        app.connect.on = Some(true);
        app.assistant.agent = Some(Agent::new(Config { key: String::new(), ..Config::from_env("chatgpt") }, &app.session));
        app.assistant.start.unchosen = true;
        // The read goes on until the test ends it.
        app.assistant.sign_in_read = Some((None, Slot::default()));
        app.assistant.settings_pending = Some("chatgpt".into());
        crate::connectui::open_view(app);
        h.run_steps(4);
        h.get_by_label("Back to choices").click();
        h.run_steps(4);
        assert!(assistant::key_loading(h.state()));
        assert!(h.state().assistant.start.shown, "the choices, as the button says");
        h.state_mut().assistant.sign_in_read = None;
        h.run_steps(6);
        assert!(h.state().assistant.settings_pending.is_none(), "the read has ended");
        assert!(!h.state().connect.view && h.state().assistant.start.shown);
    }

    /// Whatever page was opened while the startup's key read went on stays as it is when the read ends,
    /// with a key or without, an AI chosen before or none; its **Back** goes where it says.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_read_that_ends_later_leaves_every_page() {
        use egui_kittest::kittest::Queryable;
        if !in_isolated_settings("assistantpane::tests::a_read_that_ends_later_leaves_every_page") {
            return;
        }
        for page in ["connect", "connect_detailed", "choices", "settings"] {
            for (unchosen, found) in [(true, false), (true, true), (false, false), (false, true)] {
                let case = format!("{page}, unchosen: {unchosen}, key found: {found}");
                let mut h = chat(Vec::new(), "m");
                let app = h.state_mut();
                app.connect.detected = Some(Vec::new());
                app.connect.on = Some(true);
                app.assistant.agent =
                    Some(Agent::new(Config { model: "m".into(), key: String::new(), ..Config::from_env("chatgpt") }, &app.session));
                app.assistant.start.unchosen = unchosen;
                // The read goes on until the test ends it.
                app.assistant.sign_in_read = Some((None, Slot::default()));
                app.assistant.settings_pending = Some("chatgpt".into());
                match page {
                    "choices" => crate::assistantstart::show_choices(app),
                    "settings" => crate::assistantstart::gear(app),
                    _ => crate::connectui::open_view(app),
                }
                h.run_steps(4);
                if page == "connect_detailed" {
                    // Only a running relay has instructions to show.
                    h.state_mut().relay = Some(rustgis_assistant::relay::Relay::start(0).unwrap());
                    h.state_mut().connect.detailed = true;
                }
                h.run_steps(4);
                assert_eq!(h.state().assistant.start.drawn, page, "{case}");
                let app = h.state_mut();
                app.assistant.sign_in_read = None;
                if found {
                    app.assistant.agent.as_mut().unwrap().config.key = "k".into();
                }
                h.run_steps(6);
                assert!(h.state().assistant.settings_pending.is_none(), "{case}");
                assert_eq!(h.state().assistant.start.drawn, page, "{case}: the page stays");
                if page == "connect_detailed" {
                    h.get_by_label("Back to Connect my agent").click();
                    h.run_steps(4);
                    assert_eq!(h.state().assistant.start.drawn, "connect", "{case}");
                }
                if h.state().assistant.start.unchosen {
                    // The choices are where one is chosen: there is no way on from them.
                    if page != "choices" {
                        h.get_by_label("Back to choices").click();
                        h.run_steps(4);
                    }
                    assert_eq!(h.state().assistant.start.drawn, "choices", "{case}");
                    assert!(h.query_by_label("Back to the conversation").is_none(), "{case}");
                } else {
                    h.get_by_label("Back to the conversation").click();
                    h.run_steps(4);
                    assert_eq!(h.state().assistant.start.drawn, "", "{case}: the conversation");
                }
            }
        }
    }

    /// A finished ChatGPT sign-in is the choice of it: **Back to choices** keeps it, whatever was in
    /// use before, and the way it was opened. One whose plan can't be used isn't.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn back_after_a_finished_sign_in_keeps_it() {
        use egui_kittest::kittest::Queryable;
        if !in_isolated_settings("assistantpane::tests::back_after_a_finished_sign_in_keeps_it") {
            return;
        }
        let mine = [(provider::PROVIDER_PREF, "custom"), ("assistant_model_custom", "mine")];
        for (before, way) in [(true, "choices"), (false, "choices"), (true, "menu"), (true, "connect view")] {
            for allowed in [true, false] {
                let case = format!("an AI before: {before}, from: {way}, plan allowed: {allowed}");
                let (mut h, prefs) = window_with_settings(if before { &mine } else { &[] });
                let ctx = h.ctx.clone();
                if way == "menu" {
                    crate::assistantstart::switch_provider(h.state_mut(), "chatgpt", &ctx);
                } else {
                    crate::assistantstart::show_choices(h.state_mut());
                    h.run_steps(4);
                    h.get_by_label("Sign in with ChatGPT").click();
                }
                until_read(&mut h);
                h.get_by_label("Back to choices");
                if way == "connect view" {
                    // The sign-in ends in the browser while another page is over its own.
                    crate::connectui::open_view(h.state_mut());
                    h.run_steps(4);
                }
                let scopes = if allowed { vec![chatgpt::PLAN_SCOPE.into()] } else { Vec::new() };
                let account = chatgpt::Credentials { access_token: "a".into(), refresh_token: "r".into(), scopes, ..Default::default() };
                signed_in(h.state_mut(), &account, &ctx);
                // Its list of models stays on its way: this account is only the test's.
                h.state_mut().assistant.models_slot = Some(Slot::default());
                h.run_steps(4);
                if way == "connect view" {
                    h.get_by_label("Back to AI setup").click();
                    h.run_steps(4);
                }
                h.get_by_label("Back to choices").click();
                h.run_steps(4);
                let then = if allowed {
                    "chatgpt"
                } else if before {
                    "custom"
                } else {
                    ""
                };
                assert_eq!(prefs.lock().unwrap().get(provider::PROVIDER_PREF).cloned().unwrap_or_default(), then, "{case}");
                let state = h.state();
                assert_eq!(state.assistant.start.drawn, "choices", "{case}");
                assert_eq!(state.assistant.start.unchosen, then.is_empty(), "{case}");
                if !then.is_empty() {
                    assert_eq!(state.assistant.config().unwrap().provider, then, "{case}");
                    h.get_by_label("Back to the conversation").click();
                    h.run_steps(4);
                    assert_eq!(h.state().assistant.start.drawn, "", "{case}: the conversation");
                    assert_eq!(h.state().assistant.config().unwrap().missing(), None, "{case}");
                }
            }
        }
    }

    /// The settings say who is signed in with ChatGPT, with **Sign out** beside it; without a
    /// sign-in there is no such row.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_settings_sign_out_of_chatgpt() {
        use egui_kittest::kittest::Queryable;
        if !in_isolated_settings("assistantpane::tests::the_settings_sign_out_of_chatgpt") {
            return;
        }
        let mut h = chat(Vec::new(), "m");
        h.get_by_label("Assistant settings").click();
        h.run_steps(4);
        assert_eq!(h.state().assistant.start.drawn, "settings");
        assert!(h.query_by_label("Account").is_none() && h.query_by_label("Sign out").is_none(), "nobody is signed in");
        for email in ["me@example.com", ""] {
            let mut h = chat(Vec::new(), "m");
            let app = h.state_mut();
            let account = chatgpt::Credentials { scopes: vec![chatgpt::PLAN_SCOPE.into()], ..Default::default() };
            let mut cfg = Config { model: "m".into(), ..Config::from_env("chatgpt") };
            cfg.sign_in(&account);
            cfg.key = "k".into();
            app.assistant.agent = Some(Agent::new(cfg, &app.session));
            app.assistant.account = Some(chatgpt::Account { email: email.into(), ..Default::default() });
            // Its list of models stays on its way: this account is only the test's.
            app.assistant.models_slot = Some(Slot::default());
            h.run_steps(4);
            h.get_by_label("Assistant settings").click();
            h.run_steps(4);
            h.get_by_label("Account");
            h.get_by_label(if email.is_empty() { "signed in" } else { email });
            h.get_by_label("Sign out").click();
            h.run_steps(4);
            // Its page, which says what went wrong, if anything did, and signs in again.
            assert_eq!(h.state().assistant.start.drawn, "provider");
            assert!(h.state().assistant.config().unwrap().key.is_empty(), "signed out");
            h.get_by_label("Continue with ChatGPT");
            h.get_by_label("Back to settings").click();
            h.run_steps(4);
            assert_eq!(h.state().assistant.start.drawn, "settings");
            assert!(h.query_by_label("Account").is_none() && h.query_by_label("Sign out").is_none(), "signed out already");
        }
    }

    /// A sign-in found to have run out while another page is open leaves that page, and the way back
    /// from it says where it goes.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_sign_in_that_runs_out_behind_a_page_leaves_it() {
        use egui_kittest::kittest::Queryable;
        if !in_isolated_settings("assistantpane::tests::a_sign_in_that_runs_out_behind_a_page_leaves_it") {
            return;
        }
        for (page, back, then) in [("connect", "Back to AI setup", "provider"), ("choices", "Back to the conversation", "")] {
            let mut h = chat(Vec::new(), "m");
            let app = h.state_mut();
            app.connect.detected = Some(Vec::new());
            let account = chatgpt::Credentials { scopes: vec![chatgpt::PLAN_SCOPE.into()], ..Default::default() };
            let mut cfg = Config { model: "m".into(), ..Config::from_env("chatgpt") };
            cfg.sign_in(&account);
            cfg.key = "k".into();
            let binding = cfg.binding();
            app.assistant.agent = Some(Agent::new(cfg, &app.session));
            match page {
                "choices" => crate::assistantstart::show_choices(app),
                _ => crate::connectui::open_view(app),
            }
            h.run_steps(4);
            let ended: SignInResult = (None, None);
            h.state_mut().assistant.sign_in_read = Some((Some(binding), std::sync::Arc::new(std::sync::Mutex::new(Some(ended)))));
            h.run_steps(6);
            assert!(h.state().assistant.config().unwrap().key.is_empty(), "{page}: it has run out");
            assert_eq!(h.state().assistant.start.drawn, page);
            h.get_by_label(back).click();
            h.run_steps(4);
            assert_eq!(h.state().assistant.start.drawn, then, "{page}");
        }
    }

    /// In each language the interface fonts cover, at the pane's default width and its narrowest:
    /// nothing on the API key and connect pages runs past the pane, and
    /// the three access choices are equally tall.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_pages_fit_the_pane_in_other_languages() {
        use crate::i18n::{Lang, Script, set_current};
        use egui::accesskit::Role;
        use egui_kittest::kittest::{NodeT, Queryable};
        let mut wrong = Vec::new();
        for lang in Lang::all().filter(|lang| lang.script() == Script::Alphabetic) {
            for (width, connect) in [(320.0, false), (320.0, true), (260.0, false), (260.0, true)] {
                let mut app = RustGisApp::with_sample();
                app.connect.detected = Some(Vec::new());
                app.assistant.agents_found = Some(Default::default());
                let mut config = Config { model: "m".into(), ..Config::from_env("anthropic") };
                config.key.clear();
                app.assistant.agent = Some(Agent::new(config, &app.session));
                app.assistant.loaded = true;
                if connect {
                    app.services.load_pref = Some(Box::new(|key| (key == crate::connectui::PREF).then(|| "on".into())));
                    app.run("ui.mcpRelay", serde_json::json!({"port": 0})).unwrap();
                    crate::connectui::open_view(&mut app);
                } else {
                    app.assistant.settings = true;
                }
                let mut h = egui_kittest::Harness::builder().with_size(vec2(width, 900.0)).build_ui_state(
                    move |ui, app: &mut RustGisApp| {
                        let ctx = ui.ctx().clone();
                        app.logic(&ctx);
                        set_current(lang);
                        show(app, ui, &Tokens::light());
                    },
                    app,
                );
                h.run_steps(4);
                let at = format!("{} at {width}", lang.code());
                for node in h.get_all_by(|node| node.raw_bounds().is_some()) {
                    let right = node.rect().max.x;
                    if right > width + 0.5 {
                        let node = node.accesskit_node();
                        wrong.push(format!("{at}: {:?} {:?} ends at {right}", node.role(), node.label()));
                    }
                }
                if connect {
                    let parts = [tl!("Ask"), tl!("Project folder"), tl!("Full access")].map(|label| {
                        let part = h.get_by_role_and_label(Role::Button, label).rect();
                        let font = egui::TextStyle::Button.resolve(&h.ctx.global_style());
                        let wrap = part.width() - 4.0;
                        let text = h.ctx.fonts_mut(|f| f.layout(label.into(), font, egui::Color32::BLACK, wrap)).size().y;
                        (part.height(), text)
                    });
                    if parts.iter().any(|(height, text)| (height - parts[0].0).abs() > 0.1 || text > height) {
                        wrong.push(format!("{at}: each part's height and its text's: {parts:?}"));
                    }
                } else {
                    // One too wide pushes the page into its margin first.
                    let show = h.get_by_role_and_label(Role::Button, tl!("Show")).rect().max.x;
                    let page = h.get_by_role_and_label(Role::ComboBox, tl!("Provider")).rect().max.x;
                    if show > page + 0.5 {
                        wrong.push(format!("{at}: Show ends at {show}, the page at {page}"));
                    }
                    // Under the box only where there is no room beside it.
                    let row = h.get_by_role_and_label(Role::Button, tl!("Show")).rect().center().y;
                    let key = h.get_by_role_and_label(Role::PasswordInput, tl!("API key")).rect().center().y;
                    if width == 320.0 && (row - key).abs() > 4.0 {
                        wrong.push(format!("{at}: Show is under the box"));
                    }
                }
                set_current(Lang::EN);
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// The key page's list of providers waits for a reply, which another one would stop.
    #[test]
    fn the_key_pages_providers_wait_for_a_reply() {
        use egui_kittest::kittest::{NodeT, Queryable};
        for replying in [false, true] {
            let mut h = chat(Vec::new(), "m");
            let app = h.state_mut();
            let config = Config { model: "m".into(), key: "k".into(), ..Config::from_env("openai") };
            let mut agent = Agent::new(config, &app.session);
            if replying {
                assert!(matches!(agent.ask("hello", &app.session), Step::Send(_)));
                app.assistant.inflight = Some((agent.generation(), Slot::default()));
            }
            app.assistant.agent = Some(agent);
            crate::assistantstart::gear(app);
            h.run_steps(4);
            h.get_by_label("Change the model").click();
            h.run_steps(4);
            let list = h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Provider");
            assert_eq!(list.accesskit_node().is_disabled(), replying);
        }
    }

    /// A command's message to an AI still to be set up, whose page hides the conversation, waits in
    /// the box and is said to; one that can go closes the connect view to show the reply.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_message_behind_a_page_is_said_to_wait_or_shows_its_reply() {
        let mut h = chat(Vec::new(), "m");
        let ctx = h.ctx.clone();
        let app = h.state_mut();
        app.services.http = Some(Box::new(|_, _| {}));
        let mut config = Config { model: "m".into(), ..Config::from_env("openai") };
        config.key.clear();
        app.assistant.agent = Some(Agent::new(config, &app.session));
        app.assistant.settings = true;
        h.run_steps(3);
        let mark = h.state().session.notice_mark();
        assistant::send(h.state_mut(), "Zoom to Tokyo".into(), &ctx);
        let app = h.state_mut();
        let waits = "The message waits in the message box: set up an AI, then send it from there.";
        assert_eq!(app.session.notices_since(mark).iter().filter(|n| n.text == waits).count(), 1);
        assert_eq!(app.assistant.input, "Zoom to Tokyo");
        assert!(app.assistant.messages().is_empty() && app.assistant.settings, "its page stays");

        app.assistant.agent.as_mut().unwrap().config.key = "k".into();
        crate::connectui::open_view(app);
        assistant::send(app, "Zoom to Tokyo".into(), &ctx);
        assert!(app.assistant.busy() && !app.connect.view, "the conversation shows");
    }

    /// The phone's desktop interface keeps **Connect my agent**, with its way back.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_phones_desktop_interface_shows_the_connect_view() {
        use egui_kittest::kittest::Queryable;
        let mut h = chat(Vec::new(), "m");
        h.state_mut().touch = Some(|_, _| {});
        h.run_steps(4);
        h.get_by_label("Connect my agent").click();
        h.run_steps(4);
        h.get_by_label("Let your Agents Control RustGIS");
        h.get_by_label("Back to the conversation").click();
        h.run_steps(4);
        assert!(h.query_by_label("Let your Agents Control RustGIS").is_none());

        // A message sent over the view shows its reply.
        h.state_mut().services.http = Some(Box::new(|_, _| {}));
        h.state_mut().assistant.agent.as_mut().unwrap().config = Config { model: "m".into(), ..Config::from_env("custom") };
        crate::connectui::open_view(h.state_mut());
        let ctx = h.ctx.clone();
        assistant::send(h.state_mut(), "Zoom to Tokyo".into(), &ctx);
        assert!(h.state().assistant.busy() && !h.state().connect.view);
    }

    /// How wide a green button is for its text.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn green(ctx: &egui::Context, label: &str) -> f32 {
        ctx.fonts_mut(|f| f.layout_no_wrap(label.into(), semibold(13.0), egui::Color32::WHITE)).size().x + 28.0
    }

    /// The pages' green buttons are as wide as their text, as elsewhere in RustGIS.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_pages_main_buttons_are_as_wide_as_their_text() {
        use egui_kittest::kittest::Queryable;
        for (provider, button) in [("chatgpt", "Continue with ChatGPT"), ("anthropic", "Start chatting")] {
            let mut h = chat(Vec::new(), "m");
            let app = h.state_mut();
            let mut config = Config { model: "m".into(), ..Config::from_env(provider) };
            config.key.clear();
            app.assistant.agent = Some(Agent::new(config, &app.session));
            app.assistant.settings = true;
            h.run_steps(4);
            let width = h.get_by_role_and_label(egui::accesskit::Role::Button, button).rect().width();
            assert!((width - green(&h.ctx, button)).abs() < 1.0, "{button}: {width}");
        }
    }

    /// A sign-in that ends during a chat opens its page, which says why the message failed: once,
    /// and not over what already says it. In the phone's interface the conversation still shows it.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_sign_in_that_ends_mid_chat_is_said_on_its_page() {
        use egui_kittest::kittest::Queryable;
        use rustgis_assistant::{Error, Recovery};
        if !in_isolated_settings("assistantpane::tests::a_sign_in_that_ends_mid_chat_is_said_on_its_page") {
            return;
        }
        let said = "The sign-in expired or was revoked. Sign in again.";
        for case in ["older failures", "settings open", "said by the list", "accounts unreadable", "typing", "phone"] {
            let touch = case == "phone";
            let mut h = chat(Vec::new(), "m");
            let ctx = h.ctx.clone();
            let app = h.state_mut();
            app.services.http = Some(Box::new(|_, _| {}));
            let config = Config { key: "synthetic-token".into(), account: "user".into(), ..Config::from_env("chatgpt") };
            let binding = config.binding();
            app.assistant.agent = Some(Agent::new(config, &app.session));
            let why = Error::new(Recovery::SignIn, "synthetic detail");
            app.assistant.agent.as_mut().unwrap().transcript = vec![Entry::User("hello".into()), Entry::Error(why.clone())];
            let mut warning = None;
            match case {
                // They say nothing about this sign-in: the list's shows too, another account's goes.
                "older failures" => {
                    app.assistant.models_error = Some(Error::new(Recovery::Auth, "synthetic outage"));
                    app.assistant.login_error = Some(Error::new(Recovery::Timeout, "synthetic timeout"));
                }
                "settings open" => crate::assistantstart::gear(app),
                "said by the list" => app.assistant.models_error = Some(why),
                "typing" => ctx.memory_mut(|m| m.request_focus(egui::Id::unique("assistant_input"))),
                "accounts unreadable" => warning = Some(Error::new(Recovery::Auth, "synthetic refusal")),
                _ => app.touch = Some(|_, _| {}),
            }
            let slot: Slot<SignInResult> = Slot::default();
            *slot.lock().unwrap() = Some((None, warning));
            app.assistant.sign_in_read = Some((Some(binding), slot));
            poll_sign_in(app, &ctx);
            assert!(app.assistant.settings);
            let expected = match case {
                "older failures" | "settings open" | "typing" => Some("synthetic detail"),
                "accounts unreadable" => Some("synthetic refusal"),
                _ => None,
            };
            assert_eq!(app.assistant.login_error.as_ref().map(|e| e.detail.as_str()), expected, "{case}");
            if touch {
                continue;
            }
            h.run_steps(4);
            h.get_by_label("Continue with ChatGPT");
            if case != "accounts unreadable" {
                h.get_by_label(said);
            }
            if case == "older failures" {
                // Each error's diagnostics open by themselves.
                h.get_all_by_label("Diagnostics").next().unwrap().click();
                h.run_steps(20);
                h.get_by_label("synthetic outage");
                assert!(h.query_by_label("synthetic detail").is_none());
            }
            // The typing goes on in the message box, and presses nothing on the page.
            let boxes = |h: &egui_kittest::Harness<'_, RustGisApp>| h.query_all_by_role(egui::accesskit::Role::MultilineTextInput).count();
            assert_eq!(boxes(&h), usize::from(case == "typing"), "{case}");
            if case == "typing" {
                for _ in 0..2 {
                    h.key_press(egui::Key::Space);
                    h.event(egui::Event::Text(" ".into()));
                    h.run_steps(3);
                }
                h.get_by_label(said);
                assert_eq!(h.state().assistant.input, "  ");
                // Not on a page opened later, by the mouse.
                h.get_by_label("Back to choices").click();
                h.run_steps(4);
                h.get_by_label("Back to the conversation").click();
                h.run_steps(4);
                h.ctx.memory_mut(|m| m.request_focus(egui::Id::unique("assistant_input")));
                h.run_steps(4);
                h.get_by_label("Assistant settings").click();
                h.run_steps(4);
                h.get_by_label("Change the AI");
                assert_eq!(boxes(&h), 0);
            }
        }
    }

    /// Enter in an empty message box over a page sends nothing and leaves the page open.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn an_empty_message_leaves_the_page_open() {
        let mut h = chat(Vec::new(), "m");
        let ctx = h.ctx.clone();
        let app = h.state_mut();
        app.assistant.agent = Some(Agent::new(Config { model: "m".into(), ..Config::from_env("custom") }, &app.session));
        crate::assistantstart::gear(app);
        assistant::send(app, " ".into(), &ctx);
        assert!(app.assistant.settings);
        crate::connectui::open_view(app);
        assistant::send(app, String::new(), &ctx);
        assert!(app.connect.view && !app.assistant.busy());
    }

    /// A message to an AI that isn't set up stays in the box while the connect view hides why.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_message_over_the_connect_view_waits_for_an_ai_set_up() {
        let mut h = chat(Vec::new(), "m");
        let ctx = h.ctx.clone();
        let app = h.state_mut();
        let mut config = Config { model: "m".into(), ..Config::from_env("openai") };
        config.key.clear();
        app.assistant.agent = Some(Agent::new(config, &app.session));
        crate::connectui::open_view(app);
        assistant::send(app, "Zoom to Tokyo".into(), &ctx);
        assert!(app.connect.view && app.assistant.messages().is_empty());
        assert_eq!(app.assistant.input, "Zoom to Tokyo");
        // So does a picture alone, and it is said too.
        app.assistant.input.clear();
        app.session.notices.clear();
        app.assistant.pictures.put_back(vec![rustgis_assistant::attach::Picture {
            name: "map.png".into(),
            data: vec![1],
            mime: "image/png",
            width: 1,
            height: 1,
            original: (1, 1),
        }]);
        assistant::send(app, String::new(), &ctx);
        assert!(app.connect.view && app.assistant.pictures.any());
        assert!(app.session.notices.iter().any(|n| n.text.contains("waits in the message box")));
    }

    /// The start pages say to a screen reader what they show.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_start_pages_can_be_read_out() {
        use egui_kittest::kittest::{NodeT, Queryable};
        let mut h = chat(Vec::new(), "m");
        h.state_mut().connect.detected = Some(Vec::new());
        crate::assistantstart::show_choices(h.state_mut());
        h.run_steps(4);
        for (name, line) in [
            ("Connect my agent", Some("Use Claude Code, Codex or another agent you already have on this map")),
            ("Sign in with ChatGPT", Some("With a plan you have")),
            ("Use Ollama", None),
        ] {
            let choice = h.get_by_role_and_label(egui::accesskit::Role::Button, name);
            assert_eq!(choice.accesskit_node().description().as_deref(), line, "{name}");
        }
        crate::assistantstart::gear(h.state_mut());
        h.run_steps(4);
        h.get_by_label("Manage agents");
    }

    /// Shift+Enter starts a new line in the message box, as the line under it says, and only Enter
    /// sends (#6158).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn shift_enter_starts_a_new_line_and_enter_sends() {
        let mut h = chat(Vec::new(), "m");
        let input = egui::Id::unique("assistant_input");
        h.ctx.memory_mut(|m| m.request_focus(input));
        h.run_steps(2);
        h.state_mut().assistant.input = "one".into();
        h.run_steps(2);
        let sent = h.state().assistant.sent();
        h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::Enter);
        h.run_steps(2);
        assert_eq!(h.state().assistant.sent(), sent, "nothing was sent");
        assert!(h.state().assistant.input.contains('\n'), "{:?}", h.state().assistant.input);
        h.key_press(egui::Key::Enter);
        h.run_steps(2);
        assert_ne!(h.state().assistant.sent(), sent, "Enter sends");
    }

    /// Opened by the keyboard, a page puts it on its way back; opened by the mouse, or with the
    /// message box in use, it takes nothing.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_page_opened_by_the_keyboard_keeps_it() {
        use egui_kittest::kittest::{NodeT, Queryable};
        for keyboard in [true, false] {
            let mut h = chat(Vec::new(), "m");
            h.state_mut().connect.detected = Some(Vec::new());
            for (open, back) in [
                // The settings a second time too, from the conversation again.
                ("Assistant settings", "Back to the conversation"),
                ("Back to the conversation", ""),
                ("Assistant settings", "Back to the conversation"),
                ("Change the AI", "Back to the conversation"),
                ("Use Ollama", "Back to choices"),
                ("Back to choices", "Back to the conversation"),
                ("Connect my agent", "Back to choices"),
            ] {
                if keyboard {
                    h.get_by_label(open).focus();
                    h.run_steps(2);
                    h.key_press(egui::Key::Enter);
                } else {
                    h.get_by_label(open).scroll_to_me();
                    h.run_steps(4);
                    h.get_by_label(open).click();
                }
                h.run_steps(6);
                if back.is_empty() {
                    continue;
                }
                assert_eq!(h.get_by_label(back).accesskit_node().is_focused(), keyboard, "{open}");
                assert_eq!(h.ctx.memory(|m| m.focused()).is_some(), keyboard, "{open}");
            }
        }
        // The message box over a page.
        let mut h = chat(Vec::new(), "m");
        let mut agent = Agent::new(Config { model: "m".into(), ..Config::from_env("custom") }, &h.state().session);
        assert!(matches!(agent.ask("hello", &h.state().session), Step::Send(_)));
        let generation = agent.generation();
        let app = h.state_mut();
        app.assistant.agent = Some(agent);
        app.assistant.inflight = Some((generation, Slot::default()));
        let input = egui::Id::unique("assistant_input");
        h.ctx.memory_mut(|m| m.request_focus(input));
        h.run_steps(4);
        crate::assistantstart::gear(h.state_mut());
        h.run_steps(6);
        h.get_by_label("Back to the conversation");
        assert_eq!(h.ctx.memory(|m| m.focused()), Some(input));
    }

    /// **Connect my agent**, in the AI menu or in its own row where there is no menu, opens while a
    /// reply is under way, which carries on.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn connect_my_agent_opens_during_a_reply() {
        use egui_kittest::kittest::Queryable;
        for menu in [true, false] {
            let mut h = chat(Vec::new(), "m");
            if !menu {
                h.state_mut().touch = Some(|_, _| {});
            }
            let mut agent = Agent::new(Config { model: "m".into(), ..Config::from_env("custom") }, &h.state().session);
            assert!(matches!(agent.ask("hello", &h.state().session), Step::Send(_)));
            let (generation, slot) = (agent.generation(), Slot::default());
            let app = h.state_mut();
            app.connect.detected = Some(Vec::new());
            app.assistant.agent = Some(agent);
            app.assistant.inflight = Some((generation, slot.clone()));
            h.run_steps(4);
            if menu {
                h.get_by_label("Who answers").click();
                h.run_steps(4);
            }
            h.get_by_label("Connect my agent").click();
            h.run_steps(4);
            assert!(h.state().connect.view && h.state().assistant.busy(), "{menu}");
            let body = serde_json::json!({"choices": [{"message": {"role": "assistant", "content": "Done."}, "finish_reason": "stop"}]});
            *slot.lock().unwrap() = Some(Ok(HttpResponse { status: 200, body: body.to_string().into_bytes(), headers: vec![] }));
            h.run_steps(6);
            assert!(matches!(h.state().assistant.messages().last(), Some(Entry::Assistant(said)) if said == "Done."));
        }
    }

    /// Choosing the AI in use from the menu opens its page while it isn't set up, and nothing once
    /// it is.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn choosing_the_ai_in_use_opens_what_it_lacks() {
        use egui_kittest::kittest::Queryable;
        let mut h = chat(Vec::new(), "m");
        let ctx = h.ctx.clone();
        let app = h.state_mut();
        let mut config = Config { model: "m".into(), ..Config::from_env("openai") };
        config.key = "k".into();
        app.assistant.agent = Some(Agent::new(config, &app.session));
        crate::assistantstart::switch_provider(app, "openai", &ctx);
        assert!(!app.assistant.settings);
        app.assistant.agent.as_mut().unwrap().config.key.clear();
        for (menu, entry) in [("Who answers", "ChatGPT"), ("How it answers", "Your API key")] {
            let app = h.state_mut();
            app.assistant.settings = false;
            crate::assistantstart::left_settings(app);
            h.run_steps(4);
            h.get_by_label(menu).click();
            h.run_steps(4);
            h.get_by_role_and_label(egui::accesskit::Role::Button, entry).click();
            h.run_steps(4);
            assert!(h.state().assistant.settings, "{menu}");
            h.get_by_label("Back to choices");
        }
    }

    /// The connect view opened by a command over the page of an AI being set up goes back to it,
    /// and from there to the AI from before.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_connect_view_keeps_the_page_of_an_ai_being_set_up() {
        use egui_kittest::kittest::Queryable;
        if !in_isolated_settings("assistantpane::tests::the_connect_view_keeps_the_page_of_an_ai_being_set_up") {
            return;
        }
        let mut h = chat(Vec::new(), "m");
        let ctx = h.ctx.clone();
        let app = h.state_mut();
        app.assistant.agent = Some(Agent::new(Config { model: "mine".into(), ..Config::from_env("custom") }, &app.session));
        crate::assistantstart::switch_provider(app, "openai", &ctx);
        until_read(&mut h);
        h.get_by_label("Back to choices");
        h.state_mut().run("ui.pane.assistant", serde_json::json!({"connect": true})).unwrap();
        h.run_steps(4);
        h.get_by_label("Back to AI setup").click();
        h.run_steps(4);
        h.get_by_label("Back to choices").click();
        h.run_steps(4);
        let config = h.state().assistant.config().unwrap();
        assert_eq!((config.provider.as_str(), config.model.as_str()), ("custom", "mine"));
    }

    /// With no AI chosen the choices have no way back: left by the keyboard, a page puts it on the
    /// first choice, and a click takes nothing.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn back_to_the_choices_keeps_the_keyboard_with_none_chosen() {
        use egui_kittest::kittest::{NodeT, Queryable};
        if !in_isolated_settings("assistantpane::tests::back_to_the_choices_keeps_the_keyboard_with_none_chosen") {
            return;
        }
        for keyboard in [true, false] {
            for (open, back) in [("Use Ollama", "Back to choices"), ("Assistant settings", "Back to choices")] {
                let (mut h, _) = window_with_settings(&[]);
                for control in [open, back] {
                    if keyboard {
                        h.get_by_label(control).focus();
                        h.run_steps(2);
                        h.key_press(egui::Key::Enter);
                    } else {
                        h.get_by_label(control).click();
                    }
                    h.run_steps(6);
                }
                assert_eq!(h.get_by_label("Connect my agent").accesskit_node().is_focused(), keyboard, "{open}");
                assert_eq!(h.ctx.memory(|m| m.focused()).is_some(), keyboard, "{open}");
            }
        }
    }

    /// **Start chatting** puts the cursor in the message box; going back to the conversation with a
    /// click takes nothing.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_conversation_opens_ready_to_type() {
        use egui_kittest::kittest::Queryable;
        let input = egui::Id::unique("assistant_input");
        for (last, keyboard, typing) in [("Start chatting", false, true), ("Start chatting", true, true), ("Back", false, false)] {
            let mut h = chat(Vec::new(), "m");
            h.get_by_label("Assistant settings").click();
            h.run_steps(4);
            let last = if last == "Back" {
                "Back to the conversation"
            } else {
                h.get_by_label("Change the AI").click();
                h.run_steps(4);
                h.get_by_label("Use Ollama").click();
                h.run_steps(4);
                last
            };
            if keyboard {
                h.get_by_label(last).focus();
                h.run_steps(2);
                h.key_press(egui::Key::Enter);
            } else {
                h.get_by_label(last).click();
            }
            h.run_steps(6);
            assert_eq!(h.ctx.memory(|m| m.has_focus(input)), typing, "{last}, by the keyboard: {keyboard}");
            if typing {
                h.event(egui::Event::Text("Zoom to Tokyo".into()));
                h.run_steps(2);
                assert_eq!(h.state().assistant.input, "Zoom to Tokyo", "{last}");
            }
        }
    }

    /// Holds `key` for a while, as the keyboard repeats it, and lets it go.
    #[cfg(not(target_arch = "wasm32"))]
    fn hold_key(h: &mut egui_kittest::Harness<'static, RustGisApp>, key: egui::Key) {
        for _ in 0..8 {
            h.key_down(key);
            if key == egui::Key::Space {
                h.event(egui::Event::Text(" ".into()));
            }
            h.run_steps(1);
        }
        h.key_up(key);
        h.run_steps(2);
    }

    /// A key still held from **Start chatting** neither sends the message that waits in the box nor
    /// adds to it, during a reply too; pressed again, it is the message's.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_key_held_from_start_chatting_leaves_the_message() {
        use egui_kittest::kittest::Queryable;
        for (key, busy) in [(egui::Key::Enter, false), (egui::Key::Enter, true), (egui::Key::Space, false)] {
            let mut h = chat(Vec::new(), "m");
            let ctx = h.ctx.clone();
            let app = h.state_mut();
            app.services.http = Some(Box::new(|_, _| {}));
            app.assistant.agent.as_mut().unwrap().config = Config { model: "m".into(), ..Config::from_env("custom") };
            if busy {
                assistant::send(app, "Zoom to Tokyo".into(), &ctx);
            }
            app.assistant.input = "Zoom to".into();
            let sent = app.assistant.messages().len();
            h.run_steps(4);
            for control in ["Assistant settings", "Change the model"] {
                h.get_by_label(control).click();
                h.run_steps(4);
            }
            h.get_by_label("Start chatting").focus();
            h.run_steps(2);
            hold_key(&mut h, key);
            let case = format!("{key:?}, busy: {busy}");
            assert!(h.ctx.memory(|m| m.has_focus(egui::Id::unique("assistant_input"))), "{case}");
            assert_eq!(h.state().assistant.input, "Zoom to", "still being written, {case}");
            assert_eq!((h.state().assistant.messages().len(), h.state().assistant.busy()), (sent, busy), "nothing was sent, {case}");
            if busy {
                // Held in the box itself, it adds lines as before.
                hold_key(&mut h, key);
                assert_eq!(h.state().assistant.input.matches('\n').count(), 8, "{case}");
            } else if key == egui::Key::Enter {
                h.key_press(key);
                h.run_steps(2);
                assert!(h.state().assistant.busy() && h.state().assistant.input.is_empty(), "sent, {case}");
            }
        }
    }

    /// Enter and Space pressed together on **Start chatting** both leave the message that waits, each
    /// until it is pressed again.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn both_keys_held_from_start_chatting_leave_the_message() {
        use egui::{Event, Key};
        use egui_kittest::kittest::Queryable;
        let press = |key| Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
        for (released, kept) in [(Key::Enter, Key::Space), (Key::Space, Key::Enter)] {
            let mut h = chat(Vec::new(), "m");
            let app = h.state_mut();
            app.services.http = Some(Box::new(|_, _| {}));
            app.assistant.agent.as_mut().unwrap().config = Config { model: "m".into(), ..Config::from_env("custom") };
            app.assistant.input = "Zoom to".into();
            h.run_steps(4);
            for control in ["Assistant settings", "Change the model"] {
                h.get_by_label(control).click();
                h.run_steps(4);
            }
            h.get_by_label("Start chatting").focus();
            h.run_steps(2);
            // Both go down in one frame, which the harness's own key events don't.
            h.input_mut().events.extend([press(Key::Enter), press(Key::Space), Event::Text(" ".into())]);
            h.run_steps(2);
            let waits = |h: &egui_kittest::Harness<'static, RustGisApp>, case: &str| {
                assert_eq!((h.state().assistant.input.as_str(), h.state().assistant.busy()), ("Zoom to", false), "{case}, {kept:?} kept");
            };
            assert!(h.ctx.memory(|m| m.has_focus(egui::Id::unique("assistant_input"))));
            hold_key(&mut h, released);
            waits(&h, "both held");
            // The other is held on after that, and still left out.
            hold_key(&mut h, kept);
            waits(&h, "one let go");
            h.key_press(kept);
            if kept == Key::Space {
                h.event(Event::Text(" ".into()));
            }
            h.run_steps(2);
            let (text, busy) = if kept == Key::Space { ("Zoom to ", false) } else { ("", true) };
            assert_eq!((h.state().assistant.input.as_str(), h.state().assistant.busy()), (text, busy), "pressed again, {kept:?}");
        }
    }

    /// A key held on a button that opens another page doesn't press the one that takes the focus there.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_key_held_from_one_page_presses_nothing_on_the_next() {
        use egui_kittest::kittest::Queryable;
        if !in_isolated_settings("assistantpane::tests::a_key_held_from_one_page_presses_nothing_on_the_next") {
            return;
        }
        for key in [egui::Key::Enter, egui::Key::Space] {
            let (mut h, _) = window_with_settings(&[]);
            h.get_by_label("Assistant settings").click();
            h.run_steps(4);
            for (control, page) in [("Back to choices", "choices"), ("Connect my agent", "connect")] {
                h.get_by_label(control).focus();
                h.run_steps(2);
                hold_key(&mut h, key);
                assert_eq!(h.state().assistant.start.drawn, page, "{control}, {key:?}");
            }
        }
    }

    /// A sign-out OpenAI didn't confirm is said once wherever the user is by then: also after another
    /// sign-out, and with the extension turned off.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn an_unconfirmed_sign_out_is_said_away_from_its_page() {
        let failed = || Some(Err(rustgis_assistant::Error::from("synthetic")));
        for (answers, on, times) in [
            (vec![failed()], true, 1),
            (vec![Some(Ok(()))], true, 0),
            (vec![failed(), None], true, 1),
            (vec![None, failed()], true, 1),
            (vec![failed(), Some(Ok(()))], true, 1),
            (vec![failed()], false, 1),
        ] {
            let mut h = chat(Vec::new(), "m");
            if !on {
                h.state_mut().run("extension.enable", serde_json::json!({"id": "assistant", "enabled": false})).unwrap();
                h.run_steps(2);
            }
            let (mark, waiting) = (h.state().session.notice_mark(), answers.iter().filter(|a| a.is_none()).count());
            let case = format!("{answers:?}, on: {on}");
            h.state_mut().assistant.signouts = answers.into_iter().map(|a| std::sync::Arc::new(std::sync::Mutex::new(a))).collect();
            h.run_steps(6);
            let said = h.state().session.notices_since(mark).iter().filter(|n| n.error && n.text.contains("didn't confirm it")).count();
            assert_eq!((said, h.state().assistant.signouts.len()), (times, waiting), "{case}");
        }
    }

    /// **Connect my agent** opens on its steps, also after its detailed instructions were left.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn connect_my_agent_opens_on_its_steps() {
        use egui_kittest::kittest::Queryable;
        let mut h = chat(Vec::new(), "m");
        h.state_mut().connect.detailed = true;
        h.run_steps(2);
        h.get_by_label("Who answers").click();
        h.run_steps(3);
        h.get_by_label("Connect my agent").click();
        h.run_steps(4);
        assert!(h.state().connect.view && !h.state().connect.detailed);
        h.get_by_label("Let your Agents Control RustGIS");
    }

    /// A sign-in waiting in the browser that another AI replaces is said to have ended.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn choosing_another_ai_says_that_a_sign_in_ended() {
        use egui_kittest::kittest::Queryable;
        if !in_isolated_settings("assistantpane::tests::choosing_another_ai_says_that_a_sign_in_ended") {
            return;
        }
        for waiting in [false, true] {
            let mut app = plan_app();
            app.assistant.start.unchosen = false;
            crate::assistantstart::show_choices(&mut app);
            let mut h = page_window(app);
            h.state_mut().assistant.login = waiting.then(|| chatgpt::login(false).unwrap());
            let mark = h.state().session.notice_mark();
            h.get_by_label("Use Ollama").click();
            h.run_steps(3);
            assert!(h.state().assistant.login.is_none());
            let said = h.state().session.notices_since(mark).iter().filter(|n| n.text == "Sign-in cancelled.").count();
            assert_eq!(said, usize::from(waiting));
        }
    }

    /// A message a command asks for before an AI is chosen waits in the box, which the choices hide:
    /// it is said once. Nothing to send says nothing.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_message_before_an_ai_is_chosen_is_said_to_wait() {
        let mut app = plan_app();
        app.assistant.start.unchosen = true;
        crate::assistantstart::show_choices(&mut app);
        let mut h = page_window(app);
        let ctx = h.ctx.clone();
        for (text, said) in [("", 0), ("Zoom to Tokyo", 1)] {
            let mark = h.state().session.notice_mark();
            crate::assistant::send(h.state_mut(), text.into(), &ctx);
            h.run_steps(3);
            let waits = "The message waits in the message box: set up an AI, then send it from there.";
            assert_eq!(h.state().session.notices_since(mark).iter().filter(|n| n.text == waits).count(), said, "{text:?}");
            assert_eq!(h.state().assistant.input, text);
        }
    }

    /// Messages commands ask for before an AI is chosen wait under what was being written, in the
    /// order they were asked for, together or later, with a repeat kept.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn messages_before_an_ai_is_chosen_keep_their_order() {
        let mut app = plan_app();
        app.assistant.start.unchosen = true;
        crate::assistantstart::show_choices(&mut app);
        let mut h = page_window(app);
        let app = h.state_mut();
        app.assistant.input = "My draft".into();
        let mark = app.session.notice_mark();
        for ask in ["First", "Second", "Second"] {
            app.run("ui.pane.assistant", serde_json::json!({"ask": ask})).unwrap();
        }
        h.run_steps(3);
        assert_eq!(h.state().assistant.input, "My draft\nFirst\nSecond\nSecond");
        let waits = "The message waits in the message box: set up an AI, then send it from there.";
        assert_eq!(h.state().session.notices_since(mark).iter().filter(|n| n.text == waits).count(), 1, "said once");
        h.state_mut().run("ui.pane.assistant", serde_json::json!({"ask": "Third"})).unwrap();
        h.run_steps(3);
        assert_eq!(h.state().assistant.input, "My draft\nFirst\nSecond\nSecond\nThird");
    }

    /// Each choice shows when it is pointed at, and when the keyboard is on it.
    #[test]
    fn a_choice_shows_the_pointer_and_the_keyboard() {
        use egui_kittest::kittest::{NodeT, Queryable};
        let mut app = plan_app();
        crate::assistantstart::show_choices(&mut app);
        let mut h = page_window(app);
        // How the button's own rectangle is painted.
        let painted = |h: &egui_kittest::Harness<'_, RustGisApp>, at: egui::Rect| {
            let found = h.output().shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Rect(r) if (r.rect.center() - at.center()).length() < 2.0 && r.rect.height() > 20.0 => {
                    Some((r.fill, r.stroke.color))
                }
                _ => None,
            });
            found.expect("the choice's rectangle")
        };
        let at = h.get_by_label("Use Ollama").rect();
        h.event(egui::Event::PointerMoved(egui::pos2(5.0, 5.0)));
        h.run_steps(8);
        let rest = painted(&h, at);
        h.event(egui::Event::PointerMoved(at.center()));
        h.run_steps(8);
        assert_ne!(painted(&h, at), rest, "pointed at");
        h.event(egui::Event::PointerMoved(egui::pos2(5.0, 5.0)));
        h.run_steps(8);
        assert_eq!(painted(&h, at), rest);
        h.get_by_label("Use Ollama").focus();
        h.run_steps(8);
        assert!(h.get_by_label("Use Ollama").accesskit_node().is_focused());
        assert_ne!(painted(&h, at), rest, "the keyboard is on it");
    }

    /// Back from a sign-in under way says that it ended; without one it says nothing.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn back_says_that_a_sign_in_ended() {
        use egui_kittest::kittest::Queryable;
        if !in_isolated_settings("assistantpane::tests::back_says_that_a_sign_in_ended") {
            return;
        }
        for waiting in [false, true] {
            let mut app = plan_app();
            app.assistant.start.unchosen = false;
            crate::assistantstart::show_choices(&mut app);
            let mut h = page_window(app);
            h.get_by_label("Sign in with ChatGPT").click();
            h.run_steps(3);
            if waiting {
                h.state_mut().assistant.login = Some(chatgpt::login(false).unwrap());
                h.run_steps(3);
            }
            let mark = h.state().session.notice_mark();
            h.get_by_label("Back to choices").click();
            h.run_steps(3);
            assert!(h.state().assistant.login.is_none());
            let said = h.state().session.notices_since(mark).iter().any(|n| n.text == "Sign-in cancelled.");
            assert_eq!(said, waiting);
        }
    }

    /// The layout that the browser and the phone's desktop interface keep.
    #[test]
    fn tall_settings_keep_transcript_above_composer() {
        use egui_kittest::kittest::Queryable;
        // A ChatGPT plan and a provider with a key: the settings scroll above the composer either way.
        for (plan, width, height) in [(true, 960.0, 700.0), (true, 800.0, 600.0), (false, 800.0, 420.0)] {
            let mut app = if plan {
                plan_app()
            } else {
                let mut app = RustGisApp::with_sample();
                app.assistant.agent = Some(Agent::new(Config::from_env("custom"), &app.session));
                app.assistant.loaded = true;
                app.run("ui.pane.assistant", serde_json::Value::Null).unwrap();
                app.assistant.settings = true;
                app
            };
            app.touch = Some(|_, _| {});
            app.assistant.login_error = Some(rustgis_assistant::Error::new(rustgis_assistant::Recovery::Auth, ""));
            let mut h = egui_kittest::Harness::builder().with_size(vec2(width, height)).build_ui_state(
                |ui, app: &mut RustGisApp| {
                    let ctx = ui.ctx().clone();
                    app.logic(&ctx);
                    app.ui(ui);
                },
                app,
            );
            h.run();
            let send = h.get_by_label("Send").rect();
            assert!(send.max.y <= height - 26.0, "Send at {send:?} is outside the pane at {width} × {height}");
            let input_top = h.get_by_role(egui::accesskit::Role::MultilineTextInput).rect().min.y;
            for shape in &h.output().shapes {
                if let egui::epaint::Shape::Text(text) = &shape.shape
                    && SUGGESTIONS.contains(&text.galley.job.text.as_str())
                {
                    assert!(shape.clip_rect.max.y <= input_top, "suggestions overlap the composer");
                }
            }
        }
    }

    /// Runs the test `name` again in a child process whose settings folder is a fresh temporary
    /// one, so ChatGPT credentials and lock files never touch the developer's own (the
    /// environment of this process is left alone). Gives whether this is the child, which runs
    /// the test's body.
    #[cfg(not(target_arch = "wasm32"))]
    fn in_isolated_settings(name: &str) -> bool {
        if std::env::var_os("RUSTGIS_TEST_ISOLATED").is_some() {
            return true;
        }
        let short = name.rsplit("::").next().unwrap_or(name);
        let dir = std::env::temp_dir().join(format!("rustgis-ui-{short}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child
            .args(["--exact", name])
            .env("RUSTGIS_TEST_ISOLATED", "1")
            .env(rustgis_engine::data::dirs::CONFIG_ENV, &dir)
            .env("RUSTGIS_LANGUAGE", "en");
        // No provider named or keyed by the developer's own environment.
        for name in PRESETS.iter().flat_map(|p| p.key_env).chain(&["RUSTGIS_ASSISTANT_PROVIDER"]) {
            child.env_remove(name);
        }
        let output = child.output().unwrap();
        std::fs::remove_dir_all(dir).unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{stdout}\n{}", String::from_utf8_lossy(&output.stderr));
        assert!(stdout.contains("1 passed"), "the isolated run didn't run {name}:\n{stdout}");
        false
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn saved_accounts_load_models_at_startup_and_on_provider_and_account_switch() {
        use egui_kittest::kittest::Queryable;
        if !in_isolated_settings("assistantpane::tests::saved_accounts_load_models_at_startup_and_on_provider_and_account_switch") {
            return;
        }
        let a = chatgpt::Credentials {
            client_id: "test-personal".into(),
            subject: "test-user".into(),
            email: "same@example.test".into(),
            // No expiry and no refresh token: a request fails at renewal, without network I/O.
            access_token: "synthetic-token".into(),
            scopes: vec![chatgpt::PLAN_SCOPE.into()],
            ..Default::default()
        };
        let b = chatgpt::Credentials { client_id: "test-workspace".into(), ..a.clone() };
        let path = chatgpt::auth_path().unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        // As versions before the keychain saved them, with their tokens; this run has no keychain,
        // so they stay there.
        let saved = |c: &chatgpt::Credentials| {
            let mut v = c.to_json();
            v["access_token"] = c.access_token.clone().into();
            v
        };
        std::fs::write(
            &path,
            serde_json::json!({"version":2, "active":{"client_id":a.client_id,"subject":a.subject},
            "accounts":[saved(&a),saved(&b)]})
            .to_string(),
        )
        .unwrap();
        let mut app = RustGisApp::with_sample();
        app.services.load_pref = Some(Box::new(|key| (key == "assistant_provider").then(|| "chatgpt".into())));
        ensure_loaded(&mut app, &egui::Context::default());
        // The sign-in is read on a worker; the catalog request follows once it arrives.
        let ctx = egui::Context::default();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while app.assistant.models_slot.is_none() && app.assistant.models_error.is_none() {
            assert!(std::time::Instant::now() < end, "the sign-in read never finished");
            std::thread::sleep(std::time::Duration::from_millis(1)); // test-wait: legacy polling for saved-account models
            poll(&mut app, &ctx);
        }
        assert_eq!(app.assistant.account.as_ref().map(|a| a.kept), Some(chatgpt::Kept::SettingsFile));
        app.run("ui.pane.assistant", serde_json::Value::Null).unwrap();
        app.assistant.settings = true;
        // Draw settings without polling, so each click's catalog request remains observable.
        // A fixed number of frames, not `run`: each catalog request ends on a thread that asks for a
        // repaint, which can land mid-run (it did on Windows) and run past `run`'s step limit.
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(400.0, 600.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    ui.ctx().request_repaint();
                    return;
                }
                settings(app, ui, &Tokens::light());
            },
            app,
        );
        h.run_steps(4);
        h.state_mut().assistant.models_slot = None;
        h.get_by_value("ChatGPT (sign in)").click();
        h.run_steps(4);
        h.get_by_label("Ollama (local)").click();
        h.run_steps(4);
        assert!(h.state().assistant.models_slot.is_none());
        h.get_by_value("Ollama (local)").click();
        h.run_steps(4);
        h.get_by_label("ChatGPT (sign in)").click();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while h.state().assistant.models_slot.is_none() {
            assert!(std::time::Instant::now() < end, "the sign-in read never finished");
            std::thread::sleep(std::time::Duration::from_millis(1)); // test-wait: legacy polling for switched-account models
            h.run_steps(1);
        }
        h.state_mut().assistant.models_slot = None;
        // A read begun before choosing an account must not undo the choice when it finishes.
        let stale: Slot<SignInResult> = Slot::default();
        h.state_mut().assistant.sign_in_read = Some((None, stale.clone()));
        h.state_mut().assistant.login_error = Some(rustgis_assistant::Error::new(rustgis_assistant::Recovery::SignIn, "synthetic"));
        h.get_by_value(&a.label()).click();
        h.run_steps(4);
        h.get_by_label(&b.label()).click();
        h.run_steps(4);
        assert!(h.state().assistant.login_error.is_none(), "why the other account failed stays over this one");
        *stale.lock().unwrap() = Some((Some(a.clone()), None));
        h.run_steps(4);
        assert!(h.state().assistant.models_slot.is_some());
        assert_eq!(h.state().assistant.agent.as_ref().unwrap().config.client_id, b.client_id);
        assert_eq!(chatgpt::load_any().unwrap().client_id, b.client_id);
    }

    /// A refused store is distinct from no saved account and reaches notices once, not just logs.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_refused_sign_in_read_is_visible_once_and_a_clean_read_is_quiet() {
        let ctx = egui::Context::default();
        let mut app = plan_app();
        app.session.notices.clear();
        let finish = |app: &mut RustGisApp, warning: Option<rustgis_assistant::Error>| {
            let slot: Slot<SignInResult> = Slot::default();
            *slot.lock().unwrap() = Some((None, warning));
            app.assistant.sign_in_read = Some((None, slot));
            poll_sign_in(app, &ctx);
        };
        finish(&mut app, None);
        assert!(app.session.notices.is_empty());
        let warning =
            rustgis_assistant::Error::new(rustgis_assistant::Recovery::Auth, "the ChatGPT sign-ins were saved by a newer RustGIS");
        finish(&mut app, Some(warning.clone()));
        finish(&mut app, Some(warning));
        assert_eq!(app.session.notices.len(), 1);
        assert!(app.session.notices[0].text.contains("newer RustGIS"));
        assert!(app.assistant.login_error.as_ref().unwrap().detail.contains("newer RustGIS"));
        let mut other = plan_app();
        other.assistant.agent.as_mut().unwrap().config = Config::from_env("custom");
        other.session.notices.clear();
        finish(&mut other, Some("a stale read for another provider".into()));
        assert!(other.session.notices.is_empty() && other.assistant.login_error.is_none());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_sign_in_check_never_switches_accounts_and_a_switch_stops_work() {
        if !in_isolated_settings("assistantpane::tests::a_sign_in_check_never_switches_accounts_and_a_switch_stops_work") {
            return;
        }
        let ctx = egui::Context::default();
        let creds = |client: &str| chatgpt::Credentials {
            client_id: client.into(),
            subject: "user".into(),
            session: "session".into(),
            access_token: "synthetic-token".into(),
            scopes: vec![chatgpt::PLAN_SCOPE.into()],
            ..Default::default()
        };
        let finish = |app: &mut RustGisApp, checking: Option<chatgpt::Binding>, read: Option<chatgpt::Credentials>| {
            let slot: Slot<SignInResult> = Slot::default();
            *slot.lock().unwrap() = Some((read, None));
            app.assistant.sign_in_read = Some((checking, slot));
            poll_sign_in(app, &ctx);
        };
        let mut app = plan_app();
        let mut first = app.assistant.agent.as_ref().unwrap().config.clone();
        first.sign_in(&creds("first"));
        apply_config(&mut app, first.clone());
        // A check after a failed request that finds another account selected changes nothing:
        // the user chooses.
        app.assistant.retry = Some((1, web_time::Instant::now()));
        finish(&mut app, Some(first.binding()), Some(creds("second")));
        assert_eq!(app.assistant.agent.as_ref().unwrap().config, first);
        assert!(app.assistant.retry.is_some());
        // One that finds the sign-in gone clears it and stops the work bound to it, and a model
        // list still on its way can't bring its catalog back.
        let late: Reply = Slot::default();
        app.assistant.models_slot = Some(late.clone());
        app.assistant.models = vec!["first-model".into()];
        // A message typed while the check was under way, and a catalog request it deferred.
        app.assistant.input = "synthetic question".into();
        app.assistant.send_when_ready = true;
        app.assistant.catalog_pending = true;
        finish(&mut app, Some(first.binding()), None);
        assert!(app.assistant.agent.as_ref().unwrap().config.key.is_empty());
        assert!(app.assistant.retry.is_none() && app.assistant.settings);
        assert!(app.assistant.models.is_empty() && app.assistant.models_slot.is_none());
        *late.lock().unwrap() = Some(Ok(HttpResponse {
            status: 200,
            headers: vec![],
            body: serde_json::json!({"models": [{"slug": "late", "visibility": "list"}]}).to_string().into_bytes(),
        }));
        poll(&mut app, &ctx);
        assert!(app.assistant.models.is_empty() && app.assistant.catalog.is_empty());
        // Neither goes out after the sign-out; the message stays in the input box.
        assert!(!app.assistant.sending_when_ready() && !app.assistant.catalog_pending);
        assert!(app.assistant.inflight.is_none() && app.assistant.models_slot.is_none());
        assert_eq!(app.assistant.input, "synthetic question");
        // Taking the selected account: another one stops work for the first and drops its catalog.
        apply_config(&mut app, first.clone());
        app.assistant.retry = Some((2, web_time::Instant::now()));
        app.assistant.models = vec!["first-model".into()];
        finish(&mut app, None, Some(creds("second")));
        assert_eq!(app.assistant.agent.as_ref().unwrap().config.client_id, "second");
        assert!(app.assistant.retry.is_none());
        assert!(!app.assistant.models.contains(&"first-model".to_string()));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn sign_in_loads_catalog_and_applies_first_offered_model() {
        if !in_isolated_settings("assistantpane::tests::sign_in_loads_catalog_and_applies_first_offered_model") {
            return;
        }
        let mut app = plan_app();
        let c = chatgpt::Credentials {
            access_token: "synthetic-token".into(),
            client_id: "client".into(),
            subject: "user".into(),
            scopes: vec![chatgpt::PLAN_SCOPE.into()],
            ..Default::default()
        };
        let ctx = egui::Context::default();
        signed_in(&mut app, &c, &ctx);
        assert!(app.assistant.models_slot.is_some());
        let slot = Slot::default();
        *slot.lock().unwrap() = Some(Ok(HttpResponse { status: 200, headers: vec![],
            body: serde_json::json!({"models":[{"slug":"offered", "display_name":"Offered model", "visibility":"list", "supports_reasoning":false}]}).to_string().into_bytes() }));
        app.assistant.models_slot = Some(slot);
        poll(&mut app, &ctx);
        let cfg = &app.assistant.agent.as_ref().unwrap().config;
        assert_eq!(cfg.model, "offered");
        assert_eq!(cfg.reasoning, Some(false));
        assert_eq!(app.assistant.catalog[0].name, "Offered model");
        signed_in(&mut app, &chatgpt::Credentials { scopes: vec![], ..c }, &ctx);
        assert!(app.assistant.models_slot.is_none());
        assert!(app.assistant.agent.as_ref().unwrap().config.key.is_empty());
        assert!(!app.assistant.welcome);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn native_plan_requests_cannot_bypass_auth_through_host_http() {
        if !in_isolated_settings("assistantpane::tests::native_plan_requests_cannot_bypass_auth_through_host_http") {
            return;
        }
        let mut app = plan_app();
        app.services.http = Some(Box::new(|_, _| panic!("the host hook must not receive plan credentials")));
        let request = HttpRequest { method: "GET", url: format!("{}/models", chatgpt::API), headers: vec![], body: None };
        let slot = dispatch(&mut app, request, Some(chatgpt::Binding::default()), None, &egui::Context::default());
        let start = std::time::Instant::now();
        loop {
            if let Some(result) = take(&slot) {
                assert_eq!(result.unwrap_err().recovery, rustgis_assistant::Recovery::SignIn);
                break;
            }
            assert!(start.elapsed() < std::time::Duration::from_secs(2));
            std::thread::yield_now();
        }
    }

    #[test]
    fn usage_error_offers_weekly_usage() {
        use egui_kittest::kittest::Queryable;
        let error = rustgis_assistant::Error::new(rustgis_assistant::Recovery::Usage, "");
        let mut app = plan_app();
        app.assistant.settings = false;
        app.assistant.agent.as_mut().unwrap().transcript.push(Entry::Error(error));
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 860.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run();
        assert!(h.query_by_label("Weekly usage").is_some());
        h.get_by_label("Weekly usage").click();
        h.step();
        assert!(
            h.output().platform_output.commands.iter().any(|c| {
                matches!(c, egui::OutputCommand::OpenUrl(url) if url.url == "https://chatgpt.com/settings/usage?tab=overview")
            })
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn late_sign_in_never_changes_another_providers_key() {
        if !in_isolated_settings("assistantpane::tests::late_sign_in_never_changes_another_providers_key") {
            return;
        }
        let mut app = RustGisApp::with_sample();
        let cfg = Config {
            provider: "custom".into(),
            base_url: "http://localhost:1234/v1".into(),
            model: "test".into(),
            key: "original-key".into(),
            account: String::new(),
            client_id: String::new(),
            session: String::new(),
            reasoning: None,
            effort: String::new(),
            efforts: Vec::new(),
            openrouter_private: true,
            tool_output_token_limit: rustgis_assistant::tools::DEFAULT_OUTPUT_TOKENS,
            pause: rustgis_assistant::provider::Pause::ByBilling,
        };
        app.assistant.agent = Some(Agent::new(cfg.clone(), &app.session));
        let c = chatgpt::Credentials { access_token: "synthetic-chatgpt-token".into(), ..Default::default() };
        signed_in(&mut app, &c, &egui::Context::default());
        assert_eq!(app.assistant.agent.as_ref().unwrap().config, cfg);
        assert!(app.assistant.models_slot.is_none());
    }

    #[test]
    fn provider_change_stops_the_previous_request() {
        let mut app = RustGisApp::with_sample();
        let cfg = Config {
            provider: "custom".into(),
            base_url: "http://localhost:1234/v1".into(),
            model: "test".into(),
            key: String::new(),
            account: String::new(),
            client_id: String::new(),
            session: String::new(),
            reasoning: None,
            effort: String::new(),
            efforts: Vec::new(),
            openrouter_private: true,
            tool_output_token_limit: rustgis_assistant::tools::DEFAULT_OUTPUT_TOKENS,
            pause: rustgis_assistant::provider::Pause::ByBilling,
        };
        let mut agent = Agent::new(cfg.clone(), &app.session);
        assert!(matches!(agent.ask("hello", &app.session), Step::Send(_)));
        let generation = agent.generation();
        app.assistant.agent = Some(agent);
        app.assistant.inflight = Some((generation, Slot::default()));
        apply_config(&mut app, Config { provider: "openai".into(), ..cfg });
        let agent = app.assistant.agent.as_ref().unwrap();
        assert!(!agent.busy());
        assert_ne!(agent.generation(), generation);
        assert!(app.assistant.inflight.is_none());
    }

    #[test]
    fn openrouter_privacy_change_stops_the_previous_request() {
        let mut app = RustGisApp::with_sample();
        let mut cfg = Config::from_env("openrouter");
        cfg.key = "k".into();
        cfg.openrouter_private = false;
        let mut agent = Agent::new(cfg.clone(), &app.session);
        assert!(matches!(agent.ask("hello", &app.session), Step::Send(_)));
        let generation = agent.generation();
        app.assistant.agent = Some(agent);
        app.assistant.inflight = Some((generation, Slot::default()));
        cfg.openrouter_private = true;
        apply_config(&mut app, cfg);
        let agent = app.assistant.agent.as_ref().unwrap();
        assert!(!agent.busy());
        assert_ne!(agent.generation(), generation);
        assert!(app.assistant.inflight.is_none());
    }

    /// The window at `size` with the assistant open, its settings too, and an SQL query waiting
    /// for approval at the given access level, or the newest reply when `access` is `None`.
    fn settings_open(size: egui::Vec2, access: Option<AssistantAccess>) -> egui_kittest::Harness<'static, RustGisApp> {
        settings_open_with_sql(size, access, "SELECT name FROM Cities")
    }

    fn settings_open_with_sql(size: egui::Vec2, access: Option<AssistantAccess>, sql: &str) -> egui_kittest::Harness<'static, RustGisApp> {
        let mut app = RustGisApp::with_sample();
        #[cfg(not(target_arch = "wasm32"))]
        {
            app.connect.detected = Some(Vec::new());
        }
        let mut config = Config::from_env("custom");
        config.base_url = "https://provider.invalid/v1".into();
        config.model = "synthetic".into();
        let mut agent = Agent::new(config, &app.session);
        if let Some(access) = access {
            assistant::set_access(&mut app, access);
            agent.set_access(access);
            assert!(matches!(agent.ask("Review only", &app.session), Step::Send(_)));
            let args = serde_json::json!({"command": "layer.addSql", "params": {"sql": sql}});
            let body = serde_json::json!({"choices":[{"message":{"role":"assistant","content":null,"tool_calls":[{
                "id":"c","type":"function","function":{"name":"run_command","arguments":args.to_string()}
            }]},"finish_reason":"tool_calls"}]})
            .to_string()
            .into_bytes();
            let step = agent.receive(agent.generation(), Ok(HttpResponse { status: 200, body, headers: vec![] }), &mut app.session);
            assert_eq!(step, Step::Confirm);
        } else {
            agent.transcript = vec![Entry::Assistant("The newest reply.".into())];
        }
        app.assistant.agent = Some(agent);
        app.assistant.loaded = true;
        app.run("ui.pane.assistant", serde_json::Value::Null).unwrap();
        app.assistant.settings = true;
        let mut h = egui_kittest::Harness::builder().with_size(size).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(8);
        h
    }

    /// Whether the control named `label` lies whole in the window, over the status bar.
    fn in_window(h: &egui_kittest::Harness<'_, RustGisApp>, label: &str) -> bool {
        use egui_kittest::kittest::Queryable;
        let rect = h.get_by_label(label).rect();
        rect.min.y >= 0.0 && rect.max.y <= h.ctx.content_rect().max.y - 26.0
    }

    /// So do they leave an action waiting for approval in the layout that the browser and the phone's
    /// desktop interface keep, with the settings over the conversation.
    #[test]
    fn settings_over_the_conversation_leave_the_approval_in_view() {
        use egui_kittest::kittest::Queryable;
        let open = |size, access| {
            let mut h = settings_open(size, access);
            h.state_mut().touch = Some(|_, _| {});
            h.run_steps(8);
            h.get_by_label("Provider");
            let input = h.get_by_role(egui::accesskit::Role::MultilineTextInput).rect();
            assert!(input.max.y <= h.ctx.content_rect().max.y - 26.0, "{input:?} at {size:?}");
            h
        };
        for size in [vec2(1280.0, 720.0), vec2(900.0, 560.0)] {
            let h = open(size, None);
            assert!(in_window(&h, "The newest reply."), "{size:?}");
            // Under the settings, not behind them.
            let reply = h.get_by_label("The newest reply.").rect();
            assert!(reply.min.y > h.get_by_label("Provider").rect().max.y, "{size:?}");
        }
        for access in [AssistantAccess::Ask, AssistantAccess::Full] {
            let h = open(vec2(1280.0, 720.0), Some(access));
            assert!(in_window(&h, "Allow") && in_window(&h, "Decline"));
            let h = open(vec2(900.0, 560.0), Some(access));
            assert!(h.query_by_label("Allow").is_none(), "never allowed unseen");
            assert!(in_window(&h, "Review it") && in_window(&h, "Decline"));
        }
    }

    /// Open settings leave an action waiting for approval and the message box in view, down to the
    /// smallest window.
    #[test]
    fn open_settings_leave_the_approval_in_view() {
        use egui_kittest::kittest::Queryable;
        let input_in_window = |h: &egui_kittest::Harness<'_, RustGisApp>| {
            h.get_by_role(egui::accesskit::Role::MultilineTextInput).rect().max.y <= h.ctx.content_rect().max.y - 26.0
        };
        // With nothing waiting, the settings take the pane.
        let h = settings_open(vec2(1280.0, 720.0), None);
        h.get_by_label("Change the model");
        assert!(h.query_by_label("The newest reply.").is_none());

        let access_in_window = |h: &egui_kittest::Harness<'_, RustGisApp>, access| {
            if access == AssistantAccess::Full {
                assert!(in_window(h, "Assistant has full access"));
                assert!(in_window(h, "Back to Ask"));
            } else {
                assert!(h.query_by_label("Back to Ask").is_none());
            }
        };
        for access in [AssistantAccess::Ask, AssistantAccess::Full] {
            // A laptop's window has room for the whole card under the settings.
            let h = settings_open(vec2(1280.0, 720.0), Some(access));
            h.get_by_label("Change the model");
            access_in_window(&h, access);
            assert!(in_window(&h, "Allow") && in_window(&h, "Decline") && input_in_window(&h));

            // The smallest window says an action waits, and shows it on request.
            let mut h = settings_open(vec2(900.0, 560.0), Some(access));
            h.get_by_label("Change the model");
            access_in_window(&h, access);
            assert!(h.query_by_label("Allow").is_none(), "never allowed unseen");
            assert!(in_window(&h, "Review it") && in_window(&h, "Decline") && input_in_window(&h));
            h.get_by_label("Review it").click();
            h.run_steps(8);
            assert!(!h.state().assistant.settings);
            assert!(in_window(&h, "Allow") && in_window(&h, "Decline") && input_in_window(&h), "{access:?} after Review it");
            access_in_window(&h, access);
            assert!(
                h.output().shapes.iter().any(|shape| {
                    matches!(&shape.shape, egui::Shape::Text(text)
                        if text.galley.text() == "SELECT name FROM Cities" && shape.clip_rect.contains_rect(text.visual_bounding_rect()))
                }),
                "the query fits in the visible part of the approval card"
            );
        }
    }

    /// An action waiting for approval and the page over the conversation never lie on each other.
    #[test]
    fn a_page_and_the_approval_never_overlap() {
        let mut on_each_other = Vec::new();
        for (width, height) in [(900.0, 560.0), (1280.0, 672.0), (1280.0, 720.0), (1280.0, 768.0), (1280.0, 900.0)] {
            for page in ["settings", "connect", "detailed", "choices"] {
                let mut h = settings_open(vec2(width, height), Some(AssistantAccess::Ask));
                let app = h.state_mut();
                match page {
                    "connect" | "detailed" => {
                        crate::connectui::open_view(app);
                        if page == "detailed" {
                            app.relay = Some(rustgis_assistant::relay::Relay::start(0).unwrap());
                            app.connect.detailed = true;
                        }
                    }
                    "choices" => crate::assistantstart::show_choices(app),
                    _ => {}
                }
                h.run_steps(8);
                let pane = right_pane(&h);
                let texts: Vec<_> = h
                    .output()
                    .shapes
                    .iter()
                    .filter_map(|shape| {
                        let egui::Shape::Text(text) = &shape.shape else { return None };
                        let seen = text.visual_bounding_rect().intersect(shape.clip_rect).intersect(pane);
                        let blank = text.galley.text().trim().is_empty();
                        (!blank && seen.width() > 2.0 && seen.height() > 2.0).then(|| (text.galley.text().to_owned(), seen))
                    })
                    .collect();
                for (i, (one, a)) in texts.iter().enumerate() {
                    for (other, b) in texts.iter().skip(i + 1) {
                        let both = a.intersect(*b);
                        if both.width() > 2.0 && both.height() > 2.0 {
                            on_each_other.push(format!("{width}x{height} {page}: {one:?} and {other:?}"));
                        }
                    }
                }
            }
        }
        assert!(on_each_other.is_empty(), "{on_each_other:#?}");
    }

    #[test]
    fn review_it_reopens_a_scrolled_approval_at_the_start_of_the_query() {
        use egui_kittest::kittest::Queryable;
        let sql = format!("SELECT name FROM Cities\n{}ORDER BY name", "UNION ALL SELECT name FROM Cities\n".repeat(20));
        let mut h = settings_open_with_sql(vec2(900.0, 560.0), Some(AssistantAccess::Ask), &sql);
        let first_line = |h: &egui_kittest::Harness<'_, RustGisApp>| {
            h.output().shapes.iter().find_map(|shape| {
                let egui::Shape::Text(text) = &shape.shape else { return None };
                if !text.galley.text().starts_with("SELECT name FROM Cities") {
                    return None;
                }
                let point = text.pos + vec2(6.0, 4.0);
                shape.clip_rect.contains(point).then_some(point)
            })
        };
        h.get_by_label("Review it").click();
        h.run_steps(8);
        // The settings opened next show what the AI in use then lacks, not the page left here.
        assert!(!crate::assistantstart::has_page(h.state()));
        let top = first_line(&h).expect("start of SQL is visible on first open");
        h.event(egui::Event::PointerMoved(top));
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, -200.0),
            modifiers: egui::Modifiers::NONE,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
        });
        h.run_steps(8);
        assert!(first_line(&h).is_none(), "scrolling hides the start of the SQL");

        h.get_by_label("Assistant settings").click();
        h.run_steps(8);
        h.get_by_label("Review it").click();
        h.run_steps(8);
        assert!(first_line(&h).is_some(), "Review it brings the start of the SQL back into view");
        assert!(in_window(&h, "Allow") && in_window(&h, "Decline"));
    }

    #[test]
    fn a_short_pane_keeps_the_approval_buttons_in_view() {
        use egui_kittest::kittest::Queryable;
        for (window_height, input_height, has_footer_room) in [(400.0, INPUT_HEIGHT, false), (400.0, 200.0, false), (560.0, 280.0, true)] {
            let mut h = settings_open(vec2(900.0, window_height), Some(AssistantAccess::Ask));
            h.state_mut().assistant.settings = false;
            h.state_mut().assistant.input_height = input_height;
            h.run_steps(8);

            let pane = right_pane(&h);
            for label in ["Allow", "Decline"] {
                let rect = h.get_by_label(label).rect();
                assert!(pane.contains_rect(rect), "{label} {rect:?} is outside {pane:?}");
            }
            if has_footer_room {
                assert!(pane.contains_rect(h.get_by_label("Stop").rect()));
            }
            h.get_by_label("Decline").click();
            h.run_steps(3);
            assert!(assistant::pending(h.state()).is_none(), "Decline can be clicked inside the pane");
        }
    }

    fn undo_reply_provider(app: &mut RustGisApp, messages: impl IntoIterator<Item = serde_json::Value>) {
        use serde_json::json;
        let config = Config {
            provider: "custom".into(),
            base_url: "http://localhost:1/v1".into(),
            model: "test".into(),
            key: String::new(),
            pause: provider::Pause::Never,
            ..Config::from_env("custom")
        };
        app.assistant.agent.as_mut().unwrap().config = config;
        let response = |message: serde_json::Value| HttpResponse {
            status: 200,
            body: json!({"choices": [{"message": message, "finish_reason": "stop"}]}).to_string().into_bytes(),
            headers: vec![],
        };
        let responses: std::cell::RefCell<std::collections::VecDeque<_>> =
            std::cell::RefCell::new(messages.into_iter().map(response).collect());
        app.services.http = Some(Box::new(move |request, slot| {
            if request.method == "POST" {
                *slot.lock().unwrap() = responses.borrow_mut().pop_front().map(Ok);
            }
        }));
    }

    #[test]
    fn undo_assistant_reply_restores_both_edits_and_can_redo() {
        use egui_kittest::kittest::{NodeT, Queryable};
        use serde_json::json;

        let mut h = chat(Vec::new(), "test");
        let app = h.state_mut();
        let before = app.session.state();
        let call = |id: &str, command: &str, params: serde_json::Value| {
            let arguments = json!({"command": command, "params": params}).to_string();
            json!({"id": id, "type": "function", "function": {"name": "run_command", "arguments": arguments}})
        };
        let dir = tempfile::tempdir().unwrap();
        let exported = dir.path().join("cities.csv");
        let first_call = call("a", "layer.rename", json!({"layer": "Cities", "name": "Test cities"}));
        let calls = [
            call("b", "layer.rename", json!({"layer": "Countries", "name": "Test countries"})),
            call("c", "share.exportLayer", json!({"layer": "Test cities", "path": exported})),
        ];
        undo_reply_provider(
            app,
            [
                json!({"role": "assistant", "tool_calls": [first_call]}),
                json!({"role": "assistant", "tool_calls": calls}),
                json!({"role": "assistant", "content": "Renamed both layers and exported cities."}),
            ],
        );
        app.run("ui.pane.assistant", json!({"ask": "Rename two layers and export the cities."})).unwrap();
        h.run_steps(6);
        h.get_by_label("Allow").click();
        exported_off_the_window(&mut h);
        assert!(exported.is_file());
        h.get_by_label("Undo this reply");
        let app = h.state_mut();
        let after = app.session.state();
        assert_ne!(before, after);
        app.run("layer.rename", json!({"layer": "Test cities", "name": "User cities"})).unwrap();
        h.run_steps(4);
        let icon = h.get_by_role_and_label(egui::Role::Button, "Undo this reply");
        assert!(icon.accesskit_node().is_disabled());
        icon.hover();
        h.run_steps(6);
        h.get_by_label("Undo the later changes first.");
        h.get_by_label("Any files this reply touched stay where they are.");
        h.state_mut().run("edit.undo", json!({})).unwrap();
        h.run_steps(4);
        h.get_by_role_and_label(egui::Role::Button, "Undo this reply").click();
        h.run_steps(4);
        assert_eq!(h.state().session.state(), before);
        h.get_by_role_and_label(egui::Role::Button, "Redo this reply").click();
        h.run_steps(4);
        assert_eq!(h.state().session.state(), after);
        h.get_by_role_and_label(egui::Role::Button, "Undo this reply").click();
        h.run_steps(4);
        assert_eq!(h.state().session.state(), before);
        assert!(exported.is_file());
        h.state_mut().run("edit.redo", json!({})).unwrap();
        h.run_steps(4);
        let icon = h.get_by_role_and_label(egui::Role::Button, "Undo this reply");
        assert!(icon.accesskit_node().is_disabled());
        icon.hover();
        h.run_steps(6);
        h.get_by_label("Redo the rest of this reply first.");
        h.state_mut().run("edit.redo", json!({})).unwrap();
        assert_eq!(h.state().session.state(), after);
        h.state_mut().assistant.agent.as_mut().unwrap().config.model.clear();
        h.run_steps(4);
        let undo = h.get_by_role_and_label(egui::Role::Button, "Undo this reply");
        assert!(!undo.accesskit_node().is_disabled());
        undo.click();
        h.run_steps(4);
        assert_eq!(h.state().session.state(), before);
        h.state_mut().assistant.agent.as_mut().unwrap().config.model = "test".into();
        h.state_mut().session.clear_history();
        h.run_steps(4);
        assert!(h.query_by_label("Undo this reply").is_none());
        assert!(h.query_by_label("Undo history no longer contains the whole reply.").is_none());
    }

    #[test]
    fn assistant_reply_undo_disappears_on_project_replacement() {
        use egui_kittest::kittest::Queryable;
        use serde_json::json;

        let mut h = chat(Vec::new(), "test");
        let app = h.state_mut();
        let arguments = json!({"command": "layer.rename", "params": {"layer": "Cities", "name": "Test cities"}}).to_string();
        undo_reply_provider(
            app,
            [
                json!({"role": "assistant", "tool_calls": [
                    {"id": "rename", "type": "function", "function": {"name": "run_command", "arguments": arguments}}
                ]}),
                json!({"role": "assistant", "content": "Renamed cities."}),
            ],
        );
        app.run("ui.pane.assistant", json!({"ask": "Rename the cities."})).unwrap();
        h.run_steps(6);
        h.get_by_label("Undo this reply");
        h.state_mut().run("project.new", json!({})).unwrap();
        h.run_steps(4);
        h.get_by_label("Renamed cities.");
        assert!(h.query_by_label("Undo this reply").is_none());
        assert!(h.query_by_label("Undo history no longer contains the whole reply.").is_none());
    }

    /// Steps until an allowed export, written on a thread of its own, has landed.
    fn exported_off_the_window(h: &mut egui_kittest::Harness<'_, RustGisApp>) {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        h.run_steps(2);
        while crate::assistant::call_under_way(h.state()) {
            assert!(std::time::Instant::now() < end, "the export never landed");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: polls the export's worker
            h.run_steps(1);
        }
        h.run_steps(6);
    }

    #[test]
    fn assistant_export_only_reply_says_the_file_stays_without_offering_undo() {
        use egui_kittest::kittest::{NodeT, Queryable};
        use serde_json::json;

        let mut h = chat(Vec::new(), "test");
        let dir = tempfile::tempdir().unwrap();
        let exported = dir.path().join("cities.csv");
        let arguments = json!({"command": "share.exportLayer", "params": {"layer": "Cities", "path": exported}}).to_string();
        let app = h.state_mut();
        let before = app.session.state();
        undo_reply_provider(
            app,
            [
                json!({"role": "assistant", "content": "Exporting.", "tool_calls": [
                    {"id": "export", "type": "function", "function": {"name": "run_command", "arguments": arguments}}
                ]}),
                json!({"role": "assistant", "content": "Exported cities."}),
                json!({"role": "assistant", "content": "The export is a CSV."}),
            ],
        );
        app.run("ui.pane.assistant", json!({"ask": "Export the cities."})).unwrap();
        h.run_steps(6);
        h.get_by_label("Allow").click();
        exported_off_the_window(&mut h);
        assert!(exported.is_file());
        assert_eq!(h.state().session.state(), before);
        let icon = h.get_by_role_and_label(egui::Role::Button, "Undo this reply");
        assert!(icon.accesskit_node().is_disabled());
        icon.hover();
        h.run_steps(6);
        h.get_by_label("Any files this reply touched stay where they are.");
        h.state_mut().run("ui.pane.assistant", json!({"ask": "What format is that?"})).unwrap();
        h.run_steps(6);
        h.get_by_label("The export is a CSV.");
        assert!(h.get_by_role_and_label(egui::Role::Button, "Undo this reply").accesskit_node().is_disabled());
    }

    #[test]
    fn assistant_reply_undo_preserves_user_edits_made_after_an_export() {
        use egui_kittest::kittest::{NodeT, Queryable};
        use serde_json::json;

        let mut h = chat(Vec::new(), "test");
        let dir = tempfile::tempdir().unwrap();
        let exported = dir.path().join("cities.csv");
        let export = json!({"command": "share.exportLayer", "params": {"layer": "Cities", "path": exported}}).to_string();
        let app = h.state_mut();
        undo_reply_provider(
            app,
            [
                json!({"role": "assistant", "tool_calls": [
                    {"id": "export", "type": "function", "function": {"name": "run_command", "arguments": export}}
                ]}),
                json!({"role": "assistant", "content": "Exported and renamed."}),
            ],
        );
        let held = std::rc::Rc::new(std::cell::RefCell::new(None));
        let waiting = held.clone();
        let requests = std::cell::Cell::new(0);
        let provider = app.services.http.take().unwrap();
        app.services.http = Some(Box::new(move |request, slot| {
            if request.method == "POST" && requests.replace(requests.get() + 1) == 1 {
                *waiting.borrow_mut() = Some(slot);
            } else {
                provider(request, slot);
            }
        }));
        app.run("ui.pane.assistant", json!({"ask": "Export, then rename Cities."})).unwrap();
        h.run_steps(6);
        h.get_by_label("Allow").click();
        exported_off_the_window(&mut h);
        assert!(exported.is_file());
        let app = h.state_mut();
        app.run("layer.rename", json!({"layer": "Rivers", "name": "User rivers"})).unwrap();
        let user_state = app.session.state();
        let rename = json!({"command": "layer.rename", "params": {"layer": "Cities", "name": "Test cities"}}).to_string();
        let message = json!({"role": "assistant", "tool_calls": [
            {"id": "rename", "type": "function", "function": {"name": "run_command", "arguments": rename}}
        ]});
        let body = json!({"choices": [{"message": message, "finish_reason": "stop"}]}).to_string().into_bytes();
        *held.borrow_mut().take().unwrap().lock().unwrap() = Some(Ok(HttpResponse { status: 200, body, headers: vec![] }));
        h.run_steps(6);
        let undo = h.get_by_role_and_label(egui::Role::Button, "Undo this reply");
        assert!(!undo.accesskit_node().is_disabled());
        undo.click();
        h.run_steps(4);
        assert_eq!(h.state().session.state(), user_state);
        assert!(h.state().session.map().layer_by_name("User rivers").is_some());
        assert!(h.state().session.map().layer_by_name("Cities").is_some());
        assert!(exported.is_file());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn assistant_reply_undo_is_disabled_during_key_read_for_paused_run() {
        use egui_kittest::kittest::{NodeT, Queryable};
        use serde_json::json;

        let mut h = chat(Vec::new(), "test");
        let app = h.state_mut();
        let rename = json!({"command": "layer.rename", "params": {"layer": "Cities", "name": "Test cities"}}).to_string();
        undo_reply_provider(
            app,
            [json!({"role": "assistant", "tool_calls": [
                {"id": "rename", "type": "function", "function": {"name": "run_command", "arguments": rename}}
            ]})],
        );
        app.assistant.agent.as_mut().unwrap().config.pause = provider::Pause::After(1);
        app.run("ui.pane.assistant", json!({"ask": "Rename Cities."})).unwrap();
        h.run_steps(6);
        let app = h.state_mut();
        let agent = app.assistant.agent.as_mut().unwrap();
        assert!(agent.can_continue());
        agent.config.provider = "chatgpt".into();
        app.assistant.sign_in_read = Some((None, Default::default()));
        h.run_steps(2);
        assert!(assistant::key_loading(h.state()));
        assert!(!assistant::can_continue(h.state()));
        let icon = h.get_by_role_and_label(egui::Role::Button, "Undo this reply");
        assert!(icon.accesskit_node().is_disabled());
        icon.hover();
        h.run_steps(6);
        h.get_by_label("Continue or stop the Assistant first.");
    }

    /// The right pane's width with `entries` in the conversation and `model` as the model's name.
    fn pane_width(entries: Vec<Entry>, model: &str) -> f32 {
        let h = chat(entries, model);
        right_pane(&h).width()
    }

    fn right_pane(h: &egui_kittest::Harness<'_, RustGisApp>) -> egui::Rect {
        h.state().ui.pane_rects[1].unwrap()
    }

    /// The window with the assistant open and `entries` in the conversation.
    fn chat(entries: Vec<Entry>, model: &str) -> egui_kittest::Harness<'static, RustGisApp> {
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 860.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            RustGisApp::with_sample(),
        );
        h.state_mut().run("ui.pane.assistant", serde_json::Value::Null).unwrap();
        for _ in 0..4 {
            h.step();
        }
        let app = h.state_mut();
        app.assistant.settings = false;
        // As once an AI is chosen: the conversation, not the ways to use one.
        app.assistant.start = Default::default();
        let agent = app.assistant.agent.as_mut().unwrap();
        agent.config.model = model.into();
        agent.transcript = entries;
        for _ in 0..6 {
            h.step();
        }
        h
    }

    /// Full access is picked by the message box, shown there and in the status bar, left by one
    /// click on either, ended with the extension, and neither saved nor restored.
    #[test]
    fn full_access_is_chosen_shown_and_never_restored() {
        use egui_kittest::kittest::Queryable;
        use rustgis_assistant::AssistantAccess;
        use std::sync::{Arc, Mutex};
        let mut h = chat(Vec::new(), "m");
        let saved = Arc::new(Mutex::new(Vec::new()));
        let keep = saved.clone();
        let app = h.state_mut();
        app.services.load_pref = Some(Box::new(|key: &str| match key {
            // An AI that needs no key was chosen, so the launch opens on the conversation.
            provider::PROVIDER_PREF => Some("ollama".to_string()),
            _ => key.contains("access").then(|| "full".to_string()),
        }));
        app.services.save_pref = Some(Box::new(move |k, v| keep.lock().unwrap().push((k.to_string(), v.to_string()))));
        app.assistant.loaded = false;
        app.assistant.agent = None;
        h.run_steps(4);
        let level = |h: &egui_kittest::Harness<'_, RustGisApp>| {
            let app = h.state();
            (assistant::access(app), app.assistant.agent.as_ref().unwrap().access())
        };
        assert_eq!(level(&h), (AssistantAccess::Ask, AssistantAccess::Ask), "a launch never restores full access");
        const SAID: &str = "Assistant has full access";
        assert!(h.query_by_label(SAID).is_none() && h.query_by_label("Assistant: full access").is_none());
        let choose = |h: &mut egui_kittest::Harness<'_, RustGisApp>| {
            h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Access").click();
            h.run_steps(4);
            h.get_by_label("Full access, for this session").click();
            h.run_steps(4);
        };
        choose(&mut h);
        assert_eq!(level(&h), (AssistantAccess::Full, AssistantAccess::Full));
        h.get_by_label(SAID);
        h.get_by_label("Back to Ask").click();
        h.run_steps(4);
        assert_eq!(level(&h), (AssistantAccess::Ask, AssistantAccess::Ask));
        assert!(h.query_by_label(SAID).is_none());
        // The status bar says it with the pane closed, and ends it.
        choose(&mut h);
        h.state_mut().run("ui.pane.assistant", serde_json::Value::Null).unwrap();
        h.run_steps(4);
        assert!(h.query_by_label(SAID).is_none(), "the pane is closed");
        h.get_by_label("Assistant: full access").click();
        h.run_steps(4);
        assert_eq!(level(&h), (AssistantAccess::Ask, AssistantAccess::Ask));
        assert!(h.query_by_label("Assistant: full access").is_none());
        // Turning the extension off ends it, and says so.
        assistant::set_access(h.state_mut(), AssistantAccess::Full);
        let mark = h.state().session.notice_mark();
        h.state_mut().session.run("extension.disable", &serde_json::json!({"id": "assistant"})).unwrap();
        h.run_steps(4);
        assert_eq!(level(&h), (AssistantAccess::Ask, AssistantAccess::Ask));
        assert!(h.state().session.notices_since(mark).iter().any(|n| n.text.contains("full access ended")));
        assert!(saved.lock().unwrap().iter().all(|(k, v)| !k.contains("access") || v == "ask"), "full access is never saved");
    }

    /// Project folder is chosen like the others, remembered for the next launch, says why it asks
    /// while the project has no file, and is what full access returns to when it ends.
    #[test]
    fn project_folder_access_is_remembered_and_says_when_it_asks() {
        use egui_kittest::kittest::Queryable;
        use rustgis_assistant::AssistantAccess;
        use std::sync::{Arc, Mutex};
        let mut h = chat(Vec::new(), "m");
        // Keep the competing agent access choices present even on machines without agents.
        #[cfg(not(target_arch = "wasm32"))]
        {
            h.state_mut().assistant.agents_found = Some((vec![(&rustgis_assistant::acp::AGENTS[0], vec!["claude".into()])], Vec::new()));
        }
        // An AI that needs no key was chosen, so each launch opens on the conversation.
        let chosen = std::collections::HashMap::from([(provider::PROVIDER_PREF.to_string(), "ollama".to_string())]);
        let saved = Arc::new(Mutex::new(chosen));
        let (read, write) = (saved.clone(), saved.clone());
        let app = h.state_mut();
        app.services.load_pref = Some(Box::new(move |k| read.lock().unwrap().get(k).cloned()));
        app.services.save_pref = Some(Box::new(move |k, v| {
            write.lock().unwrap().insert(k.to_string(), v.to_string());
        }));
        h.state_mut().assistant.loaded = false;
        h.state_mut().assistant.agent = None;
        h.run_steps(4);
        assert_eq!(assistant::access(h.state()), AssistantAccess::ProjectFolder);
        assert_eq!(h.state().assistant.agent.as_ref().unwrap().access(), AssistantAccess::ProjectFolder);
        assert!(!saved.lock().unwrap().contains_key("assistant_access"));
        h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Access").click();
        h.run_steps(4);
        let choose_access = |h: &egui_kittest::Harness<'_, RustGisApp>, label: &str| {
            // The open settings show agents' choices too: the pane's choice is next to its menu.
            let menu = h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Access").rect();
            let near = |n: &egui_kittest::Node<'_>| (n.rect().center().y - menu.center().y).abs();
            h.get_all_by_label(label).min_by(|a, b| near(a).total_cmp(&near(b))).unwrap().click();
        };
        choose_access(&h, "Project folder");
        h.run_steps(4);
        assert_eq!(assistant::access(h.state()), AssistantAccess::ProjectFolder);
        assert_eq!(saved.lock().unwrap().get("assistant_access").map(String::as_str), Some("project"));
        const UNSAVED: &str = "Asks before opening or writing files until the project is saved.";
        h.get_by_label(UNSAVED);
        let dir = tempfile::tempdir().unwrap();
        h.state_mut().session.run("project.saveAs", &serde_json::json!({"path": dir.path().join("atlas.rgis")})).unwrap();
        h.run_steps(4);
        assert!(h.query_by_label(UNSAVED).is_none());
        // The next launch starts there.
        h.state_mut().assistant.loaded = false;
        h.state_mut().assistant.agent = None;
        h.run_steps(4);
        assert_eq!(h.state().assistant.agent.as_ref().unwrap().access(), AssistantAccess::ProjectFolder);
        // Full access isn't remembered, and ending it with the extension goes back to the folder.
        assistant::set_access(h.state_mut(), AssistantAccess::Full);
        assert_eq!(saved.lock().unwrap().get("assistant_access").map(String::as_str), Some("project"));
        h.state_mut().session.run("extension.disable", &serde_json::json!({"id": "assistant"})).unwrap();
        h.run_steps(4);
        assert_eq!(assistant::access(h.state()), AssistantAccess::ProjectFolder);
        // A level a newer RustGIS saved asks, and is left as it was.
        saved.lock().unwrap().insert("assistant_access".into(), "websites".into());
        h.state_mut().session.run("extension.enable", &serde_json::json!({"id": "assistant"})).unwrap();
        h.state_mut().assistant.loaded = false;
        h.state_mut().assistant.agent = None;
        h.state_mut().run("ui.pane.assistant", serde_json::Value::Null).unwrap();
        h.run_steps(4);
        assert_eq!(assistant::access(h.state()), AssistantAccess::Ask);
        assert_eq!(saved.lock().unwrap().get("assistant_access").map(String::as_str), Some("websites"));
        // Choosing Ask, the level already shown, is still a choice, and replaces it. The notice that
        // full access ended can still be up on a slow machine, over the list: it goes first.
        h.state_mut().map.toasts.clear();
        h.run_steps(2);
        h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Access").click();
        h.run_steps(4);
        choose_access(&h, "Ask");
        h.run_steps(4);
        assert_eq!(saved.lock().unwrap().get("assistant_access").map(String::as_str), Some("ask"));
        h.state_mut().assistant.loaded = false;
        h.state_mut().assistant.agent = None;
        h.run_steps(4);
        assert_eq!(h.state().assistant.agent.as_ref().unwrap().access(), AssistantAccess::Ask);
    }

    /// #307: a reply wider than the pane pushed its edge off the window, so the map covered the
    /// chat and the edge could not be dragged. The pane stays in the window and keeps resizing.
    #[test]
    fn wide_reply_keeps_the_pane_in_the_window_and_resizable() {
        let sentence = "The assistant ran the buffer tool on the cities layer and added the result to the map. ".repeat(4);
        let mut h = chat(vec![Entry::Assistant(format!("{}- {sentence}", " ".repeat(400)))], "m");
        for _ in 0..20 {
            h.step();
        }
        let before = right_pane(&h);
        let window = h.ctx.content_rect();
        assert!(before.max.x <= window.max.x + 0.5, "the pane's edge left the window: {before:?} in {window:?}");
        // Drag the pane's edge 150 points towards the map (grabbed just inside the pane, as the
        // map's own drag sense is on top at the boundary).
        let edge = egui::pos2(before.min.x + 2.0, before.center().y);
        h.hover_at(edge);
        h.step();
        h.drag_at(edge);
        h.step();
        for dx in [50.0, 100.0, 150.0] {
            h.hover_at(edge - vec2(dx, 0.0));
            h.step();
        }
        h.event(egui::Event::PointerButton {
            pos: edge - vec2(150.0, 0.0),
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        for _ in 0..4 {
            h.step();
        }
        let after = right_pane(&h);
        assert!((after.min.x - (edge.x - 150.0)).abs() < 3.0, "the pane did not follow the drag: {before:?} to {after:?}");
        assert!(after.max.x <= window.max.x + 0.5, "the pane's edge left the window: {after:?} in {window:?}");
    }

    /// Dragging the grip above the input box up makes the box taller; Send stays in the window.
    #[test]
    fn input_box_resizes_by_its_grip() {
        use egui_kittest::kittest::Queryable;
        let mut h = chat(Vec::new(), "m");
        let input = |h: &egui_kittest::Harness<'_, RustGisApp>| h.get_by_role(egui::accesskit::Role::MultilineTextInput).rect();
        let before = input(&h);
        let grip = egui::pos2(before.center().x, before.min.y - 4.0);
        h.hover_at(grip);
        h.step();
        h.drag_at(grip);
        h.step();
        for dy in [40.0, 80.0, 120.0] {
            h.hover_at(grip - vec2(0.0, dy));
            h.step();
        }
        h.event(egui::Event::PointerButton {
            pos: grip - vec2(0.0, 120.0),
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        for _ in 0..4 {
            h.step();
        }
        let after = input(&h);
        assert!((after.height() - before.height() - 120.0).abs() < 4.0, "the box did not follow the drag: {before:?} to {after:?}");
        assert!(h.get_by_label("Send").rect().max.y <= h.ctx.content_rect().max.y);
    }

    #[test]
    fn long_lines_wrap_instead_of_widening_the_pane() {
        let sentence = "The assistant ran the buffer tool on the cities layer and added the result to the map. ".repeat(4);
        let empty = pane_width(Vec::new(), "m");
        let mut widened = Vec::new();
        for (what, entry, model) in [
            ("a list item", Entry::Assistant(format!("- {sentence}")), "m"),
            ("a numbered item", Entry::Assistant(format!("1. {sentence}")), "m"),
            ("a quote", Entry::Assistant(format!("> {sentence}")), "m"),
            ("a table row", Entry::Assistant(format!("| **{sentence}** | `{sentence}` |")), "m"),
            ("a table with a long cell", Entry::Assistant(format!("| a | b |\n|---|---|\n| {sentence} | {} |", "x".repeat(400))), "m"),
            ("a table of many columns", Entry::Assistant(format!("|{}\n|{}", " column |".repeat(16), " value |".repeat(16))), "m"),
            ("a link in a list", Entry::Assistant(format!("- [A guide](https://example.com/{})", "x".repeat(400))), "m"),
            ("a word with no spaces", Entry::Assistant(format!("- {}", "x".repeat(400))), "m"),
            ("a deeply indented item", Entry::Assistant(format!("{}- {sentence}", " ".repeat(200))), "m"),
            ("the user's message", Entry::User(sentence.clone()), "m"),
            (
                "a tool call",
                Entry::Tool { name: "run_command".into(), summary: "gp.run ".repeat(20), result: sentence.clone(), error: false },
                "m",
            ),
            (
                "the model's name",
                Entry::Assistant("Done.".into()),
                "provider/a-very-long-model-name-with-many-parts-preview-2026-10-14-extended",
            ),
        ] {
            let w = pane_width(vec![entry], model);
            if (w - empty).abs() > 0.5 {
                widened.push(format!("{what}: {empty} to {w}"));
            }
        }
        assert!(widened.is_empty(), "the pane grew wider with {widened:?}");
    }

    /// A reply with a table, a rule and TeX arrows shows them laid out, not as markup: the table in
    /// columns, each cell's text where its column starts.
    #[test]
    fn a_reply_shows_table_markup_rules_and_tex_arrows_laid_out() {
        use egui_kittest::kittest::Queryable;
        let reply = "| Class | Colour | County |\n\
                     |---|---|---|\n\
                     | **2-2** | `■ #D9CD86` (beige) | **Shelby, Tipton** |\n\
                     | 1-3 | *young low, old high* | Fayette |\n\
                     \n\
                     ---\n\
                     \n\
                     1. Green axis (X): left to right (1 $\\rightarrow$ 3), more young people.";
        let h = chat(vec![Entry::Assistant(reply.into())], "m");
        // Each cell is a label of its own, its markup laid out (an italic ends before a space).
        let columns =
            [["Class", "2-2", "1-3"], ["Colour", "■ #D9CD86 (beige)", "young low, old high"], ["County", "Shelby, Tipton", "Fayette"]];
        let mut lefts = Vec::new();
        for column in columns {
            let x: Vec<f32> = column.iter().map(|cell| h.get_by_label(cell).rect().left()).collect();
            assert!(x.iter().all(|l| (l - x[0]).abs() < 0.5), "{column:?} start at {x:?}, not in a column");
            lefts.push(x[0]);
        }
        assert!(lefts.windows(2).all(|w| w[0] < w[1]), "columns left to right: {lefts:?}");
        assert!(h.query_by_label_contains("(1 → 3)").is_some(), "the TeX arrow as a character");
        for markup in ["**", "`■", "$\\rightarrow", "---", "│", "|---"] {
            assert!(h.query_by_label_contains(markup).is_none(), "{markup} is shown as written");
        }
    }

    /// A reply's `■` before a colour in code, bold or italic is that colour's square, not one of two.
    #[test]
    fn a_square_before_a_coloured_code_span_is_not_doubled() {
        use egui_kittest::kittest::Queryable;
        let h =
            chat(vec![Entry::Assistant("Legend: ■ `#4A90D9` blue, `#E07B39` orange, ■ **#D9CD86** beige, ■ *#00FF00* green".into())], "m");
        assert!(
            h.query_by_label_contains("Legend: ■ #4A90D9 blue, ■ #E07B39 orange, ■ #D9CD86 beige, ■ #00FF00 green").is_some(),
            "one square each"
        );
    }

    /// Dollars that are money stay as written; a `$…$` with a symbol in it is the symbol.
    #[test]
    fn money_stays_as_written_beside_tex() {
        use egui_kittest::kittest::Queryable;
        let h = chat(vec![Entry::Assistant("Price $5 \\times 3 and $10, arrow $\\to$ next".into())], "m");
        assert!(h.query_by_label_contains("Price $5 \\times 3 and $10, arrow → next").is_some(), "money kept, TeX read");
    }

    /// A `*` after a space inside an italic is a literal one; the italic closes at the last.
    #[test]
    fn a_spaced_star_inside_an_italic_is_kept() {
        use egui_kittest::kittest::Queryable;
        let h = chat(vec![Entry::Assistant("*5 * 3* and *x* | y".into())], "m");
        assert!(h.query_by_label_contains("5 * 3 and x | y").is_some(), "the middle star is shown");
    }

    /// A row of dashes after the divider is data, `||x|` is an empty first cell and `\|` a `|` in
    /// its cell: each cell stays in its column.
    #[test]
    fn dash_rows_empty_cells_and_escaped_bars_stay_in_their_columns() {
        use egui_kittest::kittest::Queryable;
        let reply = "| Name | Count |\n|---|---|\n| - | - |\n|| beta |\n| alpha \\| gamma | 3 |";
        let h = chat(vec![Entry::Assistant(reply.into())], "m");
        let left = |label: &str| h.get_by_label(label).rect().left();
        let (first, second) = (left("Name"), left("Count"));
        let mut dashes: Vec<f32> = h.query_all_by_label("-").map(|n| n.rect().left()).collect();
        dashes.sort_by(f32::total_cmp);
        assert_eq!(dashes.len(), 2, "the row of dashes is shown");
        assert!((dashes[0] - first).abs() < 0.5 && (dashes[1] - second).abs() < 0.5, "dashes at {dashes:?}");
        assert!((left("beta") - second).abs() < 0.5, "beta in the second column");
        assert!((left("alpha | gamma") - first).abs() < 0.5, "an escaped bar stays in its cell");
        assert!((left("3") - second).abs() < 0.5, "3 in the second column");
    }

    /// `|` lines in a code block stay in the block, not a table.
    #[test]
    fn a_table_in_a_code_block_stays_code() {
        use egui_kittest::kittest::Queryable;
        let h = chat(vec![Entry::Assistant("```\n| a | b |\n|---|---|\n```".into())], "m");
        assert!(h.query_by_label_contains("| a | b |\n|---|---|").is_some(), "the block as written");
    }

    /// A colour's square takes the colour: the reply's own `■` before it, or one added.
    #[test]
    fn colours_get_a_square_of_their_colour() {
        let squares = |runs: &[&str]| {
            let mut job = egui::text::LayoutJob::default();
            append_with_swatches(&mut job, runs.iter().map(|r| (r.to_string(), egui::text::TextFormat::default())).collect());
            let colored = job
                .sections
                .iter()
                .filter(|s| s.format.color != egui::text::TextFormat::default().color)
                .map(|s| (job.text.get(s.byte_range.start.0..s.byte_range.end.0).unwrap_or("").to_string(), s.format.color))
                .collect::<Vec<_>>();
            (job.text, colored)
        };
        let beige = egui::Color32::from_rgb(0xD9, 0xCD, 0x86);
        assert_eq!(squares(&["■ #D9CD86 (米黃)"]), ("■ #D9CD86 (米黃)".into(), vec![("■".into(), beige)]));
        assert_eq!(squares(&["米黃 #D9CD86"]), ("米黃 ■ #D9CD86".into(), vec![("■ ".into(), beige)]));
        assert_eq!(squares(&["issue #3671"]), ("issue #3671".into(), vec![]));
        // The `■` in one run, the colour in the next (`■ **#D9CD86**`).
        assert_eq!(squares(&["■ ", "", "#D9CD86"]), ("■ #D9CD86".into(), vec![("■".into(), beige)]));
        // A colour after another's square gets one of its own.
        let red = egui::Color32::from_rgb(0xFF, 0, 0);
        assert_eq!(squares(&["■ #D9CD86", " #FF0000"]), ("■ #D9CD86 ■ #FF0000".into(), vec![("■".into(), beige), ("■ ".into(), red)]));
    }

    #[test]
    fn rules_tables_and_tex_symbols_are_read() {
        for rule in ["---", "***", "___", "- - -", "* * *", "-----"] {
            assert!(is_rule(rule), "{rule}");
        }
        for not_rule in ["--", "-*-", "- item", "**bold**", "--- x"] {
            assert!(!is_rule(not_rule), "{not_rule}");
        }
        assert_eq!(table_cells("| a | **b** |"), vec!["a", "**b**"]);
        // One bar at each end is the edge: an empty first cell is kept; `\|` is a bar in its cell.
        assert_eq!(table_cells("||x|"), vec!["", "x"]);
        assert_eq!(table_cells("| a \\| b | c |"), vec!["a | b", "c"]);
        assert_eq!(table_cells("| a \\|"), vec!["a |"]);
        assert_eq!(table_cells("| |"), vec![""]);
        for divider in ["|---|:-:|", "| - |", "|:--|--:|"] {
            assert!(is_divider(divider), "{divider}");
        }
        // A row of empty cells, or of words, is a row, not the divider.
        for row in ["| |", "| a |", "| : |", "| - | x |"] {
            assert!(!is_divider(row), "{row}");
        }
        // A table that fits keeps its widths; a wide one shares the room, narrow columns kept whole.
        assert_eq!(share_widths(&[50.0, 80.0], 200.0), vec![50.0, 80.0]);
        assert_eq!(share_widths(&[50.0, 400.0, 300.0], 350.0), vec![50.0, 150.0, 150.0]);
        assert_eq!(tex_symbols("\\rightarrow").as_deref(), Some("→"));
        assert_eq!(tex_symbols("1 \\times 3 \\leq 4").as_deref(), Some("1 × 3 ≤ 4"));
        // Dollars that aren't TeX, and commands this doesn't know, stay as written.
        assert_eq!(tex_symbols("5 and "), None);
        assert_eq!(tex_symbols("\\frac{1}{2}"), None);
        assert_eq!(tex_symbols("\\left"), None);
        // Colours: six or eight hex digits standing alone; issue numbers and longer runs are not.
        assert_eq!(find_color("色#D9CD86。"), Some((3, egui::Color32::from_rgb(0xD9, 0xCD, 0x86), 7)));
        assert_eq!(find_color("#FF000080").map(|(_, c, n)| (c.a(), n)), Some((0x80, 9)));
        for not_color in ["#3671", "#D9CD8", "#D9CD86F", "a#D9CD86", "#D9CD86x", "#GGGGGG"] {
            assert_eq!(find_color(not_color), None, "{not_color}");
        }
    }

    #[test]
    fn reply_display_lays_out_more_markdown() {
        use egui_kittest::kittest::Queryable;
        let reply = "# First\n## Second\n### Third\n#### Fourth\n##### Fifth\n###### Sixth\n\
                     - [ ] To do\n- [X] Done\n1) One\n2. Two\n\
                     ~~Old name~~\n\
                     Start<br>End <span title=\"a > b\">**bold**</span>\n\
                     \\* \\_ \\# \\` \\[\n\
                     `\\*\\_`\n\
                     Ordinary text, 5 * 3 and issue #3677.";
        let h = chat(vec![Entry::Assistant(reply.into())], "m");
        let heights = ["First", "Second", "Third", "Fourth", "Fifth", "Sixth"].map(|heading| h.get_by_label(heading).rect().height());
        assert!(heights[0] > heights[1] && heights[1] > heights[2], "{heights:?}");
        assert!(heights[2..].iter().all(|height| (*height - heights[2]).abs() < 0.5), "{heights:?}");
        for label in [
            "□",
            "☑",
            "To do",
            "Done",
            "1)",
            "One",
            "2.",
            "Two",
            "Old name",
            "* _ # ` [",
            "\\*\\_",
            "Ordinary text, 5 * 3 and issue #3677.",
        ] {
            h.get_by_label(label);
        }
        let html = h.get_by_label("Start\nEnd <span title=\"a > b\">bold</span>");
        assert!(html.rect().height() > h.get_by_label("Ordinary text, 5 * 3 and issue #3677.").rect().height());
    }

    #[test]
    fn reply_display_copies_literal_addresses_without_opening_or_loading_them() {
        use egui_kittest::kittest::Queryable;
        const SITE: &str = "https://example.com/Atlas_(maps)";
        const IMAGE: &str = "https://example.com/atlas.png";
        let reply = format!(
            "See [the guide \\*]({SITE}).\n![Map preview]({IMAGE})\nRead [the notes]({IMAGE} \"Notes\" ).\nOpen [the map](<{SITE}>)."
        );
        let mut h = chat(vec![Entry::Assistant(reply)], "m");
        for (label, value) in [
            (format!("See the guide * ({SITE})."), SITE),
            (format!("Image: Map preview ({IMAGE})"), IMAGE),
            (format!("Read the notes ({IMAGE})."), IMAGE),
            (format!("Open the map ({SITE})."), SITE),
        ] {
            let no_navigation = |h: &egui_kittest::Harness<'_, RustGisApp>| {
                assert!(!h.output().platform_output.commands.iter().any(|command| matches!(command, egui::OutputCommand::OpenUrl(_))));
            };
            no_navigation(&h);
            h.get_by_label(&label).click_secondary();
            h.run_steps(4);
            h.get_by_role_and_label(egui::accesskit::Role::Button, "Copy link address").click();
            h.step();
            assert!(
                h.output()
                    .platform_output
                    .commands
                    .iter()
                    .any(|command| matches!(command, egui::OutputCommand::CopyText(text) if text == value))
            );
            no_navigation(&h);
        }
        let mut h = chat(vec![Entry::Assistant(format!("Compare [the guide]({SITE}) and [the image]({IMAGE})."))], "m");
        h.get_by_label(&format!("Compare the guide ({SITE}) and the image ({IMAGE}).")).click_secondary();
        h.run_steps(4);
        h.get_by_role_and_label(egui::accesskit::Role::Button, SITE);
        h.get_by_role_and_label(egui::accesskit::Role::Button, IMAGE).click();
        h.step();
        assert!(
            h.output()
                .platform_output
                .commands
                .iter()
                .any(|command| { matches!(command, egui::OutputCommand::CopyText(text) if text == IMAGE) })
        );
    }

    /// A `~~` inside a link's address neither opens nor closes a strike.
    #[test]
    fn reply_display_keeps_a_strike_out_of_a_link_address() {
        use egui_kittest::kittest::Queryable;
        let h = chat(vec![Entry::Assistant("~~Keep [ref](https://example.com/~~) this".into())], "m");
        assert!(h.query_by_label_contains("~~Keep ref").is_some(), "the opening marker stays as written");
    }

    /// A `~~` inside a TeX span neither opens nor closes a strike.
    #[test]
    fn reply_display_keeps_a_strike_out_of_a_tex_span() {
        use egui_kittest::kittest::Queryable;
        let h = chat(vec![Entry::Assistant("~~a $\\to~~$ b".into())], "m");
        assert!(h.query_by_label_contains("~~a →~~ b").is_some(), "the opening marker stays as written");
    }

    /// A link with no address shows its text alone, with nothing to copy.
    #[test]
    fn reply_display_shows_an_empty_link_as_its_text() {
        use egui_kittest::kittest::Queryable;
        let mut h = chat(vec![Entry::Assistant("See [Guide]() here.".into())], "m");
        h.get_by_label("See Guide here.").click_secondary();
        h.run_steps(4);
        assert!(h.query_by_label("Copy link address").is_none());
    }

    /// A link whose address holds an escape stays as written: no cut address is offered to copy.
    #[test]
    fn reply_display_offers_no_cut_address_for_an_escaped_destination() {
        use egui_kittest::kittest::Queryable;
        let mut h = chat(vec![Entry::Assistant("See [Guide](https://example.com/a\\)b).".into())], "m");
        h.get_by_label_contains("See [Guide]").click_secondary();
        h.run_steps(4);
        assert!(h.query_by_label("Copy link address").is_none());
    }

    #[test]
    fn reply_display_keeps_wide_code_on_one_line_and_copies_the_source() {
        use egui_kittest::kittest::Queryable;
        let code = format!("  SELECT {} FROM Cities;\n\n  -- Keep indentation", "population, ".repeat(40));
        let reply = format!("```sql\n{code}\n```\nOrdinary text.");
        let mut h = chat(vec![Entry::Assistant(reply.clone())], "m");
        let language = h.get_by_label("sql").rect();
        let pane = right_pane(&h);
        let copy = h.get_by_label("Copy code").rect();
        let block = h.get_by_label(&code).rect();
        assert!(copy.left() > language.right() && pane.right() - copy.right() < 32.0, "copy icon at the header's right edge");
        assert!(block.top() - copy.bottom() < 12.0, "compact code header: {copy:?} above {block:?}");
        assert!(block.height() < 60.0, "three unwrapped lines: {block:?}");
        assert!(h.get_by_label("Ordinary text.").rect().right() < pane.right());
        for (button, value) in [("Copy code", code), ("Copy reply", reply)] {
            h.get_by_role_and_label(egui::accesskit::Role::Button, button).click();
            h.step();
            assert!(
                h.output()
                    .platform_output
                    .commands
                    .iter()
                    .any(|command| matches!(command, egui::OutputCommand::CopyText(text) if text == &value))
            );
        }
    }

    #[test]
    fn reply_display_explains_a_tool_call_and_counts_omitted_characters() {
        use egui_kittest::kittest::Queryable;
        let shown = format!("{}é", "a".repeat(1_999));
        let summary = "map.zoomIn {}";
        let tool = |result: String| Entry::Tool { name: "run_command".into(), summary: summary.into(), result, error: false };
        let mut h = chat(vec![tool(format!("{shown}{}", "é".repeat(12_345)))], "m");
        h.get_by_label("✓ Fixed Zoom In").click();
        h.run_steps(5);
        let plain = h.get_by_label("Fixed Zoom In").rect();
        let raw = h.get_by_label(summary).rect();
        assert!(plain.bottom() <= raw.top(), "the explanation comes first");
        h.get_by_label(&shown);
        h.get_by_label("… and 12 345 more characters.");
        let mut h = chat(vec![tool(shown.clone())], "m");
        h.get_by_label("✓ Fixed Zoom In").click();
        h.run_steps(5);
        h.get_by_label(&shown);
        assert!(h.query_by_label_contains("more characters").is_none());
    }

    #[test]
    fn reply_display_streams_an_open_fence_and_partial_link_in_place() {
        use egui_kittest::kittest::Queryable;
        let mut h = chat(Vec::new(), "m");
        let app = h.state_mut();
        let agent = app.assistant.agent.as_mut().unwrap();
        agent.config.provider = "custom".into();
        assert!(matches!(agent.ask("Show a query", &app.session), rustgis_assistant::Step::Send(_)));
        let push = |h: &mut egui_kittest::Harness<'_, RustGisApp>, text: &str| {
            let agent = h.state_mut().assistant.agent.as_mut().unwrap();
            let chunk = serde_json::json!({"choices": [{"delta": {"content": text}}]});
            assert!(agent.stream(agent.generation(), format!("data: {chunk}\n\n").as_bytes()));
            h.run_steps(4);
        };
        push(&mut h, "An example.\n\n```sql\nSELECT");
        assert!(h.query_by_label("Copy reply").is_none());
        h.get_by_label("SELECT");
        let code_top = h.get_by_label("Copy code").rect().top();
        let pane = right_pane(&h);
        push(&mut h, &format!(" {}\n```\n[Guide](https://example.com/", "population, ".repeat(80)));
        assert!(h.query_by_label("[Guide](https://example.com/").is_some());
        assert!(h.query_by_label("Copy link address").is_none());
        assert_eq!(right_pane(&h), pane);
        assert!((h.get_by_label("Copy code").rect().top() - code_top).abs() < 0.5);
        push(&mut h, "atlas)");
        assert_eq!(right_pane(&h), pane);
        assert!((h.get_by_label("Copy code").rect().top() - code_top).abs() < 0.5);
        h.get_by_label("Guide (https://example.com/atlas)").click_secondary();
        h.run_steps(4);
        h.get_by_label("Copy link address");
    }
}
