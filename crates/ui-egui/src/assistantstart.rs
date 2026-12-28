//! The Assistant's pages on the desktop: the ways to use AI, shown until one is chosen, one page
//! for each, and the settings. They add no way of their own to connect and no setting: each holds
//! what the connect view, the AI menu or the settings hold elsewhere.

use egui::{RichText, Ui, vec2};
use rustgis_assistant::{AssistantAccess, Config, PRESETS, provider};

use crate::RustGisApp;
use crate::assistant::{self, FIELDS, apply_config, apply_settings, choose_provider, save_config, save_pref};
use crate::assistantpane as pane;
use crate::connectui::heading;
use crate::theme::{Tokens, semibold};

#[derive(Default)]
pub(crate) struct Start {
    /// No provider was chosen before, here or in the environment: the one loaded is only the
    /// default.
    pub(crate) unchosen: bool,
    /// The choices show.
    pub(crate) shown: bool,
    /// The message box shows over the page: it stays until the page closes, so what is being
    /// typed when a reply ends goes on in it and not to the map.
    pub(crate) boxed: bool,
    /// The provider's page was opened from the choices, or by itself at the start.
    trying: Option<Trying>,
    /// What the open settings show, once decided.
    page: Option<Page>,
    /// The page drawn last, to know when another opens; none over the conversation.
    pub(crate) drawn: &'static str,
    /// A page has just opened from a control that had the keyboard focus.
    focused: bool,
    /// The first choice takes the keyboard focus.
    focus_first: bool,
    /// The keys that press a control and were down when another page opened, each while it is held.
    held: Vec<egui::Key>,
}

/// What the open settings show.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    /// What is in use, and the settings of every provider.
    Settings,
    /// The provider's own.
    Provider,
}

/// What **Back** puts back: the provider from before, or that none was chosen.
struct Trying {
    before: Config,
    unchosen: bool,
    /// The choice as it was saved, which may name a provider only a newer RustGIS has.
    saved: Option<String>,
}

fn trying(app: &mut RustGisApp, before: Config, unchosen: bool) -> Trying {
    // From one page to another, the AI from before is still the first one's.
    if let Some(trying) = app.assistant.start.trying.take() {
        return trying;
    }
    Trying { before, unchosen, saved: assistant::pref(app, provider::PROVIDER_PREF) }
}

/// Whether `provider` is only looked at, over the AI from before, which stays the saved one.
pub(crate) fn only_tried(app: &RustGisApp, provider: &str) -> bool {
    app.assistant.start.trying.as_ref().is_some_and(|t| !t.unchosen && t.before.provider != provider)
}

/// The AI being tried is the one in use from now on, and is saved as it.
fn keep(app: &mut RustGisApp) {
    let another = app.assistant.config().is_some_and(|c| only_tried(app, &c.provider));
    app.assistant.start.trying = None;
    app.assistant.unsaved |= another;
}

/// A finished sign-in is the choice of it: **Back** gives it, not the AI from before.
pub(crate) fn chosen(app: &mut RustGisApp, cfg: &Config) {
    if let Some(trying) = &mut app.assistant.start.trying {
        *trying = Trying { before: cfg.clone(), unchosen: false, saved: Some(cfg.provider.clone()) };
    }
}

/// Whether the start screen and its pages are used here: not on a phone, nor in the touch interface.
pub(crate) fn desktop(app: &RustGisApp) -> bool {
    app.chrome.is_none() && app.touch.is_none() && !cfg!(any(target_os = "android", target_os = "ios"))
}

/// What the pane opens with, once the provider's key is read: the choices while none is chosen, or
/// the settings of one that isn't set up, with the way to the choices.
pub(crate) fn begin(app: &mut RustGisApp, cfg: &Config) {
    if !desktop(app) {
        return;
    }
    let missing = cfg.missing().is_some();
    app.assistant.start.unchosen &= missing;
    if !missing {
        keep(app);
    }
    if app.assistant.start.unchosen {
        app.assistant.settings = false;
        let went_back = std::mem::replace(&mut app.assistant.start.shown, true);
        // Detailed instructions opened while the key was read stay.
        app.connect.detailed &= app.connect.view;
        // Agents already let in, or that couldn't be: their page first.
        // Not over an agent's chat, or the choices gone back to, while the key was read.
        app.connect.view |=
            !went_back && !crate::agentthreads::in_pane(app) && (crate::connectui::enabled(app) || crate::connectui::failed(app));
    } else if missing && app.assistant.start.trying.is_none() {
        app.assistant.start.trying = Some(trying(app, cfg.clone(), false));
    }
}

/// Shows the choices (**Another AI…**).
pub(crate) fn show_choices(app: &mut RustGisApp) {
    app.connect.view = false;
    app.assistant.settings = false;
    app.assistant.start.page = None;
    app.assistant.start.shown = true;
}

/// Opens a provider's page from the choices. What is entered there saves as always.
fn open_provider(app: &mut RustGisApp, id: &str, ctx: &egui::Context) {
    let Some(before) = app.assistant.config().cloned() else { return };
    // What waits to be saved is the provider's from before.
    if std::mem::take(&mut app.assistant.unsaved) {
        save_config(app, &before, ctx);
    }
    let unchosen = app.assistant.start.unchosen;
    app.assistant.start.trying = Some(trying(app, before.clone(), unchosen));
    if id != before.provider {
        let (mut cfg, remember) = (before.clone(), app.assistant.remember_key());
        choose_provider(app, &mut cfg, id, ctx);
        apply_settings(app, cfg, (before, remember), ctx);
        opened(app, id);
    }
    app.assistant.start.unchosen = false;
    app.assistant.start.shown = false;
    open(app, Page::Provider);
}

/// Its page opened, nothing is entered yet: its model isn't saved as one that was set up.
fn opened(app: &mut RustGisApp, id: &str) {
    app.assistant.unsaved = false;
    if !only_tried(app, id) {
        save_pref(app, provider::PROVIDER_PREF, id);
    }
}

/// Puts `id` in use from the menus. One that isn't set up yet opens its page, whose **Back** gives
/// the AI from before.
pub(crate) fn switch_provider(app: &mut RustGisApp, id: &str, ctx: &egui::Context) {
    app.assistant.start.shown = false;
    let Some(before) = app.assistant.config().cloned() else { return };
    let unchosen = std::mem::take(&mut app.assistant.start.unchosen);
    let lacks = before.missing().is_some() && !assistant::key_loading(app);
    if before.provider == id && !unchosen && !lacks {
        return;
    }
    // What waits to be saved is the provider's from before.
    if std::mem::take(&mut app.assistant.unsaved) {
        save_config(app, &before, ctx);
    }
    let trying = trying(app, before.clone(), unchosen);
    if before.provider != id {
        let (mut cfg, remember) = (before.clone(), app.assistant.remember_key());
        choose_provider(app, &mut cfg, id, ctx);
        apply_settings(app, cfg, (before, remember), ctx);
    }
    if assistant::key_loading(app) {
        // Whether it is set up shows once its key or sign-in is read (`poll_keys`, then `begin`).
        app.assistant.start.trying = Some(trying);
        app.assistant.settings_pending = Some(id.to_owned());
        opened(app, id);
    } else if app.assistant.config().is_some_and(|c| c.missing().is_some()) {
        app.assistant.start.trying = Some(trying);
        opened(app, id);
        open(app, Page::Provider);
    }
}

fn open(app: &mut RustGisApp, page: Page) {
    app.assistant.start.page = Some(page);
    app.assistant.settings = true;
    app.assistant.provider_closed = false;
    app.assistant.settings_pending = None;
    app.assistant.agents_found = None;
}

/// Shows the page of `provider`, not set up yet, or the settings of one that is.
#[cfg(all(test, target_os = "linux"))]
pub(crate) fn page_fixture(app: &mut RustGisApp, provider: Option<&str>) {
    let mut config = Config::from_env(provider.unwrap_or("custom"));
    config.key.clear();
    if provider.is_none() {
        config.model = "m".into();
    }
    app.assistant.agent = Some(rustgis_assistant::Agent::new(config, &app.session));
    app.assistant.loaded = true;
    app.assistant.start = Start::default();
    open(app, if provider.is_some() { Page::Provider } else { Page::Settings });
    app.assistant.agents_found = Some(Default::default());
}

/// Whether the settings show the provider's page.
#[cfg(all(test, target_os = "linux"))]
pub(crate) fn shows_provider(app: &RustGisApp) -> bool {
    app.assistant.start.page == Some(Page::Provider)
}

fn to_conversation(app: &mut RustGisApp) {
    app.connect.view = false;
    keep(app);
    app.assistant.start.page = None;
    app.assistant.start.shown = false;
    app.assistant.settings = false;
    // A key still being read doesn't open the page over it once it is.
    app.assistant.settings_pending = None;
}

/// Back from the settings to the choices, with the provider from before.
pub(crate) fn back(app: &mut RustGisApp, ctx: &egui::Context) {
    let Some(now) = app.assistant.config().cloned() else { return };
    // The key, model and address typed stay with their provider.
    if std::mem::take(&mut app.assistant.unsaved) {
        save_config(app, &now, ctx);
    }
    let Some(trying) = app.assistant.start.trying.take() else { return };
    if app.assistant.login.take().is_some() {
        app.session.notify(tl!("Sign-in cancelled."), false);
    }
    save_pref(app, provider::PROVIDER_PREF, trying.saved.as_deref().unwrap_or_default());
    app.assistant.start.unchosen = trying.unchosen;
    if now.provider != trying.before.provider {
        app.assistant.models_slot = None;
        app.assistant.models.clear();
        app.assistant.catalog.clear();
        app.assistant.models_error = None;
        app.assistant.login_error = None;
        let mut before = trying.before;
        let login = before.login();
        // Its key may have been read while another AI was in use.
        if !login && let Some(key) = app.assistant.keys.key(&before.provider) {
            before.key = key.to_owned();
        }
        let signed_in = login && !before.key.is_empty();
        apply_config(app, before);
        if login {
            // The same for its sign-in; the list of models, which holds its efforts, follows it.
            assistant::read_sign_in(app, None, ctx);
            app.assistant.catalog_pending = signed_in;
        }
    }
    show_choices(app);
}

/// The gear: the settings, or closed again on the phone's layout, which keeps them over the
/// conversation.
pub(crate) fn gear(app: &mut RustGisApp) {
    if !desktop(app) {
        assistant::toggle_settings(app);
        return;
    }
    left_settings(app);
    app.connect.view = false;
    app.assistant.start.shown = false;
    open(app, Page::Settings);
}

/// Whether an AI being set up is on its page, which the connect view opens over: **Back** then
/// returns to it, and from it to the AI from before.
pub(crate) fn setting_up(app: &RustGisApp) -> bool {
    app.assistant.settings && app.assistant.start.trying.is_some() && app.assistant.start.page == Some(Page::Provider)
}

/// Whether the settings' page is decided.
#[cfg(test)]
pub(crate) fn has_page(app: &RustGisApp) -> bool {
    app.assistant.start.page.is_some()
}

/// The settings close another way than by **Back**: what they hold stays.
pub(crate) fn left_settings(app: &mut RustGisApp) {
    keep(app);
    app.assistant.start.page = None;
}

/// The settings page gives way to the page of an AI that has come to lack something.
pub(crate) fn forget_page(app: &mut RustGisApp) {
    app.assistant.start.page = None;
}

/// Before a message goes: false while no AI is chosen, and the choices stay. Sending from a page
/// shows the conversation, unless the provider still lacks something.
pub(crate) fn may_send(app: &mut RustGisApp) -> bool {
    if app.assistant.start.unchosen {
        return false;
    }
    if desktop(app) && !assistant::key_loading(app) {
        if app.assistant.config().is_some_and(|c| c.missing().is_none()) {
            to_conversation(app);
        } else if app.assistant.settings || app.connect.view {
            // The page hides the conversation, and so why nothing is sent.
            return false;
        }
    } else if !desktop(app) {
        // The connect view, the one page of the phone's desktop interface, would hide the reply.
        app.connect.view = false;
    }
    app.assistant.start.shown = false;
    true
}

/// Whether a page takes the pane: the choices, the settings or the connect view.
pub(crate) fn covers(app: &mut RustGisApp) -> bool {
    // With the connection ended there is nothing to set up: its page, not an empty one.
    app.connect.detailed &= !app.connect.view || app.relay.is_some() || app.file_bridge.is_some();
    if !desktop(app) {
        // The phone's desktop interface has the connect view, and its own settings.
        return app.connect.view;
    }
    // None chosen, after an agent's chat or another page: the choices, not a conversation that
    // sends nothing. The startup's key read decides first.
    if app.assistant.start.unchosen && app.assistant.settings_pending.is_none() && !app.connect.view && !app.assistant.settings {
        app.assistant.start.shown = true;
    }
    // Opened by something else than the pages: what the provider lacks first, if anything.
    if app.assistant.settings && app.assistant.start.page.is_none() {
        let lacks = app.assistant.config().filter(|c| c.missing().is_some()).cloned();
        let page = match lacks {
            Some(before) if !app.assistant.start.unchosen && !assistant::key_loading(app) => {
                if app.assistant.start.trying.is_none() {
                    app.assistant.start.trying = Some(trying(app, before, false));
                }
                Page::Provider
            }
            _ => Page::Settings,
        };
        app.assistant.start.page = Some(page);
    }
    app.connect.view || app.assistant.start.shown || app.assistant.settings
}

/// Where **Back** goes.
enum Way {
    Connect,
    /// The page of the AI being set up, under the connect view.
    SetUp,
    Settings,
    Choices,
    Chat,
}

/// Where **Back** goes from the page that shows; none from the choices while no AI is chosen.
fn way_back(app: &RustGisApp) -> Option<Way> {
    let start = &app.assistant.start;
    let home = if start.unchosen { Way::Choices } else { Way::Chat };
    if app.connect.view {
        return Some(match (app.connect.detailed, start.shown) {
            (true, _) => Way::Connect,
            _ if crate::agentthreads::in_pane(app) => Way::Chat,
            (_, true) => Way::Choices,
            _ if setting_up(app) => Way::SetUp,
            _ if app.assistant.settings => Way::Settings,
            _ => home,
        });
    }
    if start.shown {
        return (!start.unchosen).then_some(Way::Chat);
    }
    Some(match start.page {
        Some(Page::Provider) if start.trying.is_some() => Way::Choices,
        Some(Page::Provider) => Way::Settings,
        _ => home,
    })
}

/// Another page has the keyboard: what is held down since before isn't for it.
fn hold(app: &mut RustGisApp, ui: &Ui) {
    app.assistant.start.held = ui.input(|i| [egui::Key::Enter, egui::Key::Space].into_iter().filter(|key| i.key_down(*key)).collect());
}

/// Drops the repeats of each key held since before its page opened, until it is released or pressed
/// again: they would press the page's own button, or go into the message.
pub(crate) fn drop_held(app: &mut RustGisApp, ui: &Ui) {
    use egui::{Event, Key};
    if app.assistant.start.held.is_empty() {
        return;
    }
    let still = |i: &mut egui::InputState, held: Key| {
        if i.events.iter().any(|e| matches!(e, Event::Key { key, pressed: true, repeat: false, .. } if *key == held)) {
            return false;
        }
        i.events.retain(|e| match e {
            Event::Key { key, pressed: true, .. } => *key != held,
            Event::Text(text) => held != Key::Space || text != " ",
            _ => true,
        });
        i.key_down(held)
    };
    ui.input_mut(|i| app.assistant.start.held.retain(|held| still(i, *held)));
}

/// The way back, over the page and always in view.
pub(crate) fn bar(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    // The control that opened the page may be gone with the focus, and Tab would start over at the
    // top of the window: the focus goes to the way back. Whatever still has it keeps it.
    let focus = ui.memory(|m| m.focused()).is_some();
    let lost = std::mem::take(&mut app.assistant.start.focused) && !focus;
    let page = shown(app);
    if std::mem::replace(&mut app.assistant.start.drawn, page) != page {
        app.assistant.start.focused = focus;
        hold(app, ui);
        ui.ctx().request_repaint();
    }
    let Some(way) = way_back(app) else {
        // Only the choices have none: their first takes the focus.
        app.assistant.start.focus_first = lost;
        return;
    };
    let label = match way {
        Way::Connect => tl!("Back to Connect my agent"),
        Way::SetUp => tl!("Back to AI setup"),
        Way::Settings => tl!("Back to settings"),
        Way::Choices => tl!("Back to choices"),
        Way::Chat => tl!("Back to the conversation"),
    };
    let button = egui::Frame::NONE
        .inner_margin(egui::Margin::symmetric(10, 5))
        .show(ui, |ui| ui.button(crate::i18n::fmt("‹  {label}", &[("label", label)])).accessible_name(label))
        .inner;
    if lost {
        button.request_focus();
    }
    let line = ui.available_rect_before_wrap();
    ui.painter().hline(line.x_range(), line.top(), egui::Stroke::new(1.0, t.border));
    if !button.clicked() {
        return;
    }
    match way {
        Way::Connect => app.connect.detailed = false,
        // From the connect view too, but where that leads to an agent's chat.
        Way::Chat if desktop(app) && !crate::agentthreads::in_pane(app) => to_conversation(app),
        _ if app.connect.view => {
            app.connect.view = false;
            // Also before the startup's key read shows them.
            app.assistant.start.shown |= matches!(way, Way::Choices);
        }
        Way::SetUp | Way::Settings => app.assistant.start.page = Some(Page::Settings),
        Way::Choices if app.assistant.start.trying.is_some() => back(app, ui.ctx()),
        Way::Choices => show_choices(app),
        Way::Chat => to_conversation(app),
    }
}

/// The page that shows, by name.
fn shown(app: &RustGisApp) -> &'static str {
    if app.connect.view {
        if app.connect.detailed { "connect_detailed" } else { "connect" }
    } else if app.assistant.start.shown {
        "choices"
    } else if app.assistant.start.page == Some(Page::Provider) {
        "provider"
    } else {
        "settings"
    }
}

/// The page that shows.
pub(crate) fn page(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    let which = shown(app);
    // Each page scrolls from its own top.
    // Under an approval in a low window it gives way, down to nothing.
    let area = egui::ScrollArea::vertical().id_salt(("assistant_page", which)).auto_shrink([false, false]);
    area.min_scrolled_height(0.0).show(ui, |ui| {
        egui::Frame::NONE.inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| match which {
            "connect" | "connect_detailed" => crate::connectui::view(app, ui, t),
            "choices" => choices(app, ui, t),
            "provider" => provider_page(app, ui, t),
            _ => settings_page(app, ui, t),
        });
    });
}

/// The provider's page: what it needs, **Start chatting**, and the rest under **Advanced**.
fn provider_page(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    assistant::poll_sign_in(app, ui.ctx());
    let Some(mut cfg) = app.assistant.config().cloned() else { return };
    let before = (cfg.clone(), app.assistant.remember_key);
    // Back gives this AI as its page left it.
    if let Some(trying) = app.assistant.start.trying.as_mut().filter(|t| t.before.provider == cfg.provider) {
        trying.before = cfg.clone();
    }
    let Some(preset) = provider::preset(&cfg.provider) else { return };
    let small = |ui: &mut Ui, text: &str| {
        ui.label(RichText::new(text).small().color(t.text_dim));
    };
    let signed_out = preset.login && cfg.key.is_empty();
    // The first time, the provider's own model does; later, the model is what one comes here for.
    let setting_up = app.assistant.start.trying.is_some();
    let mut chat = false;
    if preset.login {
        heading(ui, if signed_out { tl!("Sign in with ChatGPT") } else { tl!("ChatGPT") });
        if signed_out {
            if app.assistant.login.is_some() {
                ui.horizontal_wrapped(|ui| pane::signing_in(app, ui, t));
            } else if main_button(ui, tl!("Continue with ChatGPT"), true) {
                assistant::start_login(app, &mut cfg, false);
            }
        } else {
            ui.horizontal_wrapped(|ui| {
                pane::signed_in(app, ui, t, &mut cfg);
            });
            if app.assistant.login.is_some() {
                ui.horizontal_wrapped(|ui| pane::signing_in(app, ui, t));
            }
            if !setting_up {
                egui::Grid::new("assistant_page_fields").num_columns(2).spacing(vec2(8.0, 8.0)).show(ui, |ui| {
                    model_row(app, ui, &mut cfg);
                    effort_row(ui, &mut cfg);
                });
            }
        }
    } else {
        let title = match preset.id {
            "ollama" => tl!("Use Ollama"),
            "custom" => tl!("Use LM Studio or another OpenAI-compatible server"),
            _ => tl!("Use an API key"),
        };
        heading(ui, title);
        if !preset.keyless {
            small(ui, tl!("With an API key, billed by use"));
        }
        ui.add_space(4.0);
        egui::Grid::new("assistant_page_fields").num_columns(2).spacing(vec2(8.0, 8.0)).show(ui, |ui| {
            if !preset.keyless {
                let label = ui.label(tl!("Provider"));
                // Another one would stop a reply under way, as in the choices.
                let busy = waits(app);
                let wait = tl!("Wait for the Assistant to finish.");
                let list = ui.add_enabled_ui(!busy, |ui| key_providers(app, ui, &mut cfg, label.id)).response;
                if busy {
                    list.on_hover_text(wait);
                }
                ui.end_row();
            }
            if preset.id == "custom" {
                address_row(ui, &mut cfg);
            }
            if preset.id != "ollama" {
                key_row(app, ui, &mut cfg);
            }
            if preset.keyless || !setting_up {
                model_row(app, ui, &mut cfg);
            }
        });
        // The one chosen above, from here on.
        if let Some(chosen) = provider::preset(&cfg.provider).filter(|p| !p.key_url.is_empty()) {
            let label = if chosen.keyless { tl!("Get it") } else { tl!("Get a key") };
            ui.hyperlink_to(RichText::new(label).small(), chosen.key_url);
        }
        if preset.id != "ollama" {
            ui.checkbox(&mut app.assistant.remember_key, tl!("Remember the key on this computer"));
        }
    }
    // Kept another way than asked for or than is safest: said here, not under Privacy details.
    let kept = pane::storage_trouble(app, &cfg);
    if let Some(kept) = &kept {
        ui.label(RichText::new(kept).small());
    }
    for (i, error) in [&app.assistant.models_error, &app.assistant.login_error].into_iter().flatten().enumerate() {
        // Each opens its own diagnostics.
        ui.push_id(i, |ui| pane::show_error(ui, error, t));
    }
    let missing = cfg.missing().filter(|_| !assistant::key_loading(app));
    if !cfg.login() || !cfg.key.is_empty() {
        ui.add_space(4.0);
        chat = main_button(ui, tl!("Start chatting"), cfg.missing().is_none() && !assistant::key_loading(app));
        if let Some(why) = missing {
            ui.label(RichText::new(tl!(why)).small().color(t.text_dim));
        }
    }
    let preset = provider::preset(&cfg.provider).unwrap_or(preset);
    // Nothing leaves this computer or its network from a server of the user's own.
    if !preset.keyless || cfg.metered() {
        small(ui, pane::sent_note());
    }
    // What they do with it.
    if preset.login || preset.keyless {
        small(ui, tl!(preset.description));
    } else {
        small(ui, &crate::i18n::fmt("At the default address: {description}", &[("description", crate::tl_raw!(preset.description))]));
    }
    if cfg.login() && !cfg.key.is_empty() {
        pane::plan_notice(app, ui, t);
    }
    ui.add_space(2.0);
    // Opened by itself when what is missing is in it.
    let inside = !preset.keyless && !signed_out && (cfg.model.trim().is_empty() || cfg.base_url.trim().is_empty());
    egui::CollapsingHeader::new(tl!("Advanced")).id_salt(("assistant_advanced", preset.id)).open(inside.then_some(true)).show(ui, |ui| {
        advanced(app, ui, t, &mut cfg, preset, setting_up);
    });
    let picked = (cfg.provider != before.0.provider).then(|| cfg.provider.clone());
    apply_settings(app, cfg, before, ui.ctx());
    if let Some(id) = picked {
        opened(app, &id);
    }
    if chat {
        app.assistant.unsaved = true;
        to_conversation(app);
        // The button is gone, and what comes next is a message.
        hold(app, ui);
        ui.memory_mut(|m| m.request_focus(egui::Id::unique("assistant_input")));
    }
}

/// The rest of a provider's settings.
fn advanced(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens, cfg: &mut Config, preset: &provider::Preset, setting_up: bool) {
    if preset.login && app.assistant.login.is_none() && !assistant::accounts(app).is_empty() {
        ui.horizontal_wrapped(|ui| {
            ui.label(tl!("Account"));
            pane::account_tools(app, ui, cfg);
        });
    }
    let signed_out = cfg.login() && cfg.key.is_empty();
    if !signed_out {
        egui::Grid::new("assistant_page_advanced").num_columns(2).spacing(vec2(8.0, 8.0)).show(ui, |ui| {
            if !preset.keyless && setting_up {
                model_row(app, ui, cfg);
                effort_row(ui, cfg);
            }
            if !preset.login && preset.id != "custom" {
                address_row(ui, cfg);
            }
            if preset.id == "ollama" {
                key_row(app, ui, cfg);
            }
        });
    }
    if preset.id == "ollama" {
        ui.checkbox(&mut app.assistant.remember_key, tl!("Remember the key on this computer"));
    }
    if cfg.provider == "openrouter" {
        ui.checkbox(&mut cfg.openrouter_private, tl!("Private routing"))
            .on_hover_text(tl!("Ask OpenRouter to exclude endpoints that collect request data. Turning this off permits more endpoints, subject to your OpenRouter account settings."));
    }
    pane::pause_row(ui, cfg);
    ui.collapsing(tl!("Privacy details"), |ui| {
        // What the page doesn't say already.
        let said = pane::storage_trouble(app, cfg);
        let sent = (!preset.keyless || cfg.metered()).then(pane::sent_note);
        for note in pane::notes(app, cfg).into_iter().filter(|n| Some(n) != said.as_ref() && Some(n.as_str()) != sent) {
            ui.label(RichText::new(note).small().color(t.text_dim));
        }
    });
}

/// The providers that take a key.
fn key_providers(app: &mut RustGisApp, ui: &mut Ui, cfg: &mut Config, label: egui::Id) {
    let current = provider::preset(&cfg.provider).map_or("", |p| p.label);
    let width = ui.available_width().max(60.0);
    egui::ComboBox::from_id_salt("assistant_provider")
        .selected_text(tl!(current))
        .width(width)
        .truncate()
        .height(420.0)
        .show_ui(ui, |ui| {
            for p in PRESETS.iter().filter(|p| !p.login && !p.keyless && provider::usable_choice(p.id, false)) {
                if ui.selectable_label(cfg.provider == p.id, tl!(p.label)).clicked() && cfg.provider != p.id {
                    choose_provider(app, cfg, p.id, ui.ctx());
                }
            }
        })
        .response
        .labelled_by(label);
}

fn model_row(app: &mut RustGisApp, ui: &mut Ui, cfg: &mut Config) {
    let label = ui.label(tl!("Model"));
    ui.horizontal(|ui| {
        // Room for the list and the button that reads it.
        let width = (ui.available_width() - if app.assistant.models.is_empty() { 40.0 } else { 84.0 }).max(60.0);
        pane::model_editor(app, ui, cfg, width, label.id);
    });
    ui.end_row();
}

/// How much the model thinks, for one that lists it.
fn effort_row(ui: &mut Ui, cfg: &mut Config) {
    if cfg.login() && cfg.reasoning != Some(false) && !cfg.efforts.is_empty() {
        let label = ui.label(tl!("Effort"));
        pane::effort_picker(ui, cfg, label.id);
        ui.end_row();
    }
}

fn address_row(ui: &mut Ui, cfg: &mut Config) {
    let label = ui.label(tl!("Address"));
    let width = (ui.available_width() - 8.0).max(60.0);
    ui.add(egui::TextEdit::singleline(&mut cfg.base_url).id(egui::Id::unique(FIELDS[1])).desired_width(width)).labelled_by(label.id);
    ui.end_row();
}

fn key_row(app: &mut RustGisApp, ui: &mut Ui, cfg: &mut Config) {
    let label = ui.label(tl!("API key"));
    // The button drops under the box where a translation leaves too little room beside it.
    ui.horizontal_wrapped(|ui| {
        let row = ui.available_width();
        let beside = row - pane::key_button_width(ui) - ui.spacing().item_spacing.x;
        let width = if beside < 60.0 { row.max(60.0) } else { beside };
        pane::key_editor(app, ui, cfg, width, label.id);
    });
    ui.end_row();
}

/// A page's main button.
fn main_button(ui: &mut Ui, label: &str, enabled: bool) -> bool {
    crate::widgets::primary_button(ui, label, enabled, vec2(0.0, 28.0)).clicked()
}

/// The settings: what is in use, each with the way to change it, and the rest under **Advanced**.
fn settings_page(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    heading(ui, tl!("Assistant settings"));
    let unchosen = app.assistant.start.unchosen;
    let Some(cfg) = app.assistant.config().cloned() else { return };
    let provider = provider::preset(&cfg.provider).map_or("", |p| if p.login { tl!("ChatGPT") } else { tl!(p.label) });
    let said = if unchosen { tl!("None") } else { provider };
    if setting(ui, t, tl!("AI"), said, tl!("Change"), tl!("Change the AI")) {
        show_choices(app);
        return;
    }
    if cfg.login() && !cfg.key.is_empty() {
        let email = app.assistant.account.as_ref().map(|a| a.email.clone()).filter(|e| !e.is_empty());
        let who = email.unwrap_or_else(|| tl!("signed in").to_owned());
        if setting(ui, t, tl!("Account"), &who, tl!("Sign out"), tl!("Sign out")) {
            let (mut out, before) = (cfg.clone(), (cfg, app.assistant.remember_key));
            assistant::sign_out(app, &mut out, ui.ctx());
            apply_settings(app, out, before, ui.ctx());
            // It says what went wrong, if anything did, and signs in again.
            app.assistant.start.page = Some(Page::Provider);
            return;
        }
    }
    if !unchosen {
        let missing = cfg.missing().filter(|_| !assistant::key_loading(app));
        let said = missing.map_or(cfg.model.as_str(), |why| tl!(why));
        // Where a key that is refused is changed.
        let name = if takes_key(&cfg.provider) || (!cfg.login() && !cfg.key.is_empty()) { tl!("Model and key") } else { tl!("Model") };
        if setting(ui, t, name, said, tl!("Change"), tl!("Change the model")) {
            app.assistant.start.page = Some(Page::Provider);
        }
    }
    // Also while the relay runs by the MCP Relay command alone, which lets agents in at Ask.
    let agents = if crate::connectui::enabled(app) || app.relay.is_some() {
        match crate::connectui::relay_access(app) {
            AssistantAccess::Ask => tl!("Ask"),
            AssistantAccess::ProjectFolder => tl!("Project folder"),
            AssistantAccess::Full => tl!("Full access"),
        }
    } else {
        tl!("Off")
    };
    if setting(ui, t, tl!("Connect my agent"), agents, tl!("Manage"), tl!("Manage agents")) {
        app.connect.detailed = false;
        app.connect.view = true;
    }
    ui.collapsing(tl!("Advanced"), |ui| {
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
        ui.collapsing(tl!("Agents on this computer"), |ui| pane::local_agents_setting(app, ui, t));
        pane::skills_setting(app, ui, t);
    });
}

/// One thing in use, and the button to change it.
fn setting(ui: &mut Ui, t: &Tokens, name: &str, said: &str, act: &str, action: &str) -> bool {
    let clicked = ui
        .with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
            let clicked = ui.button(act).accessible_name(action).clicked();
            ui.vertical(|ui| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                ui.label(name);
                ui.label(RichText::new(said).small().color(t.text_dim));
            });
            clicked
        })
        .inner;
    ui.separator();
    clicked
}

/// The three levels side by side, one chosen.
pub(crate) fn access_choice(ui: &mut Ui, t: &Tokens, name: &str, level: AssistantAccess) -> Option<AssistantAccess> {
    let mut picked = None;
    let width = ((ui.available_width() - 2.0) / 3.0).max(40.0);
    let choices = [
        (AssistantAccess::Ask, tl!("Ask")),
        (AssistantAccess::ProjectFolder, tl!("Project folder")),
        (AssistantAccess::Full, tl!("Full access")),
    ]
    .map(|(value, label)| {
        let colour = match value {
            AssistantAccess::Full => t.red,
            _ if value == level => t.accent_text,
            _ => t.text,
        };
        let font = egui::TextStyle::Button.resolve(ui.style());
        let mut job = egui::text::LayoutJob::simple(label.to_owned(), font, colour, width - 4.0);
        job.halign = egui::Align::Center;
        (value, label, ui.painter().layout_job(job))
    });
    // As tall as the tallest, which a translation can put on two lines.
    let height = choices.iter().map(|(_, _, text)| text.size().y + 2.0 * ui.spacing().button_padding.y).fold(26.0, f32::max);
    egui::Frame::NONE.stroke(egui::Stroke::new(1.0, t.input_border)).corner_radius(ui.visuals().widgets.inactive.corner_radius).show(
        ui,
        |ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.horizontal(|ui| {
                for (value, label, text) in choices {
                    let button = egui::Button::selectable(value == level, "").min_size(vec2(width, height));
                    let hint = crate::i18n::fmt("{name}: {access}", &[("name", name), ("access", access_line(value))]);
                    let part = ui.add_sized(vec2(width, height), button).accessible_name(label);
                    let top = part.rect.center().y - text.size().y / 2.0;
                    ui.painter().galley(egui::pos2(part.rect.center().x, top), text, t.text);
                    if part.on_hover_text(hint).clicked() {
                        picked = Some(value);
                    }
                }
            });
        },
    );
    picked
}

/// What a level lets a connected agent do.
pub(crate) fn access_line(level: AssistantAccess) -> &'static str {
    match level {
        AssistantAccess::Ask => tl!("Project edits run. Files, the internet, SQL, scripts and plugins ask."),
        AssistantAccess::ProjectFolder => {
            tl!("Also opens supported files and creates new exports in the saved project's folder.")
        }
        AssistantAccess::Full => tl!(
            "Also uses files, the internet, scripts and installed plugins until RustGIS closes. Protected files, SQL and changes to app settings still ask."
        ),
    }
}

/// A row as wide as the page that opens another, with an arrow at its end.
pub(crate) fn way_on(ui: &mut Ui, t: &Tokens, name: &str) -> bool {
    let button = egui::Button::new(name).frame(false).wrap().min_size(vec2(ui.available_width(), 26.0));
    let response = ui.with_layout(egui::Layout::top_down_justified(egui::Align::Min), |ui| ui.add(button)).inner;
    arrow(ui, t, response.rect);
    // Without a frame, nothing else shows that the keyboard is on it.
    if response.has_focus() {
        let stroke = egui::Stroke::new(1.0, t.accent);
        ui.painter().rect_stroke(response.rect, ui.visuals().widgets.active.corner_radius, stroke, egui::StrokeKind::Inside);
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

fn arrow(ui: &Ui, t: &Tokens, r: egui::Rect) {
    let (c, stroke) = (r.right_center() - vec2(12.0, 0.0), egui::Stroke::new(1.5, t.text_dim));
    ui.painter().line_segment([c - vec2(2.0, 4.0), c + vec2(2.0, 0.0)], stroke);
    ui.painter().line_segment([c + vec2(2.0, 0.0), c + vec2(-2.0, 4.0)], stroke);
}

/// One choice: a button as wide as the pane, with a line under its name when that needs one.
fn choice(ui: &mut Ui, t: &Tokens, name: &str, line: Option<&str>) -> egui::Response {
    let mut text = egui::text::LayoutJob::default();
    text.append(name, 0.0, egui::TextFormat::simple(semibold(13.0), t.text));
    if let Some(line) = line {
        let small = egui::TextStyle::Small.resolve(ui.style());
        let small = egui::TextFormat::simple(small, t.text_dim);
        text.append("\n", 0.0, small.clone());
        text.append(line, 0.0, small);
    }
    let width = ui.available_width();
    // Clear of the arrow.
    text.wrap.max_width = (width - ui.spacing().button_padding.x * 2.0 - 20.0).max(40.0);
    let text = ui.painter().layout_job(text);
    let button = egui::Button::new(text).min_size(vec2(width, 34.0));
    let response = ui.with_layout(egui::Layout::top_down_justified(egui::Align::Min), |ui| ui.add(button)).inner.accessible_name(name);
    // The name alone replaces the button's text: the line goes with it.
    if let Some(line) = line {
        ui.ctx().accesskit_node_builder(response.id, |node| node.set_description(line));
    }
    arrow(ui, t, response.rect);
    response
}

/// A reply is under way or waits to be sent: another AI put in use would stop it.
fn waits(app: &RustGisApp) -> bool {
    app.assistant.busy() || app.assistant.waiting_to_send()
}

/// Whether the provider needs a key.
fn takes_key(id: &str) -> bool {
    provider::preset(id).is_some_and(|p| !p.login && !p.keyless)
}

/// The provider **Use an API key** opens: the one in use, else one whose key is known here, one set
/// up before, whose key may still have to be read, or one with a key in the environment.
fn key_provider(app: &RustGisApp) -> &'static str {
    let used = |id: &str| app.assistant.config().is_some_and(|c| c.provider == id);
    let known = |id: &str| app.assistant.keys.key(id).is_some_and(|key| !key.is_empty());
    let saved = |id: &str| assistant::pref(app, &format!("assistant_model_{id}")).is_some();
    let outside = |id: &str| !Config::from_env(id).key.is_empty();
    let ways: [&dyn Fn(&str) -> bool; 4] = [&used, &known, &saved, &outside];
    let find = |way: &&dyn Fn(&str) -> bool| PRESETS.iter().map(|p| p.id).find(|id| takes_key(id) && way(id));
    ways.iter().find_map(find).unwrap_or("anthropic")
}

/// The choices.
fn choices(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    let ctx = ui.ctx().clone();
    ui.add(egui::Label::new(RichText::new(tl!("How do you want to use AI with your map?")).font(semibold(15.0))).wrap());
    ui.add_space(10.0);
    ui.label(RichText::new(tl!("Chat in my AI app")).font(semibold(13.0)).color(t.text_dim));
    let first = choice(ui, t, tl!("Connect my agent"), Some(tl!("Use Claude Code, Codex or another agent you already have on this map")));
    if std::mem::take(&mut app.assistant.start.focus_first) {
        first.request_focus();
    }
    if first.clicked() {
        crate::connectui::open_view(app);
    }
    ui.add_space(12.0);
    ui.label(RichText::new(tl!("Chat here in RustGIS")).font(semibold(13.0)).color(t.text_dim));
    // Another provider's page puts it in use, which would stop a reply under way.
    let busy = waits(app);
    if busy {
        ui.label(RichText::new(tl!("Wait for the Assistant to finish.")).small());
    }
    ui.add_enabled_ui(!busy, |ui| {
        if choice(ui, t, tl!("Sign in with ChatGPT"), Some(tl!("With a plan you have"))).clicked() {
            open_provider(app, "chatgpt", &ctx);
        }
        if let Some(spec) = crate::agentthreads::ready_to_chat(app)
            && choice(ui, t, spec.brand, Some(spec.label)).clicked()
        {
            crate::agentthreads::chat_with(app, spec);
        }
        if choice(ui, t, tl!("Use Ollama"), None).clicked() {
            open_provider(app, "ollama", &ctx);
        }
        if choice(ui, t, tl!("Use LM Studio or another OpenAI-compatible server"), None).clicked() {
            open_provider(app, "custom", &ctx);
        }
        if choice(ui, t, tl!("Use an API key"), None).clicked() {
            let id = key_provider(app);
            open_provider(app, id, &ctx);
        }
    });
    ui.add_space(8.0);
    if ui.link(RichText::new(tl!("Assistant settings")).small()).clicked() {
        app.assistant.start.shown = false;
        open(app, Page::Settings);
    }
}

/// What **Copy setup prompt** copies: words for an AI that sets itself up with the lines the
/// connect view already gives (`claude` and `codex`), and its `note` on them. They hold no token:
/// the program they start reads its own file. Not translated: an AI reads them.
pub(crate) fn setup_text(claude: &str, codex: &str, note: &str) -> String {
    format!(
        "Please connect yourself to RustGIS, the GIS app open on this computer, so you can work on the map I have open in it.

1. Check whether its MCP server, rustgis-app, is already set up (`claude mcp list` or `codex mcp list`). \
If it is, change nothing and tell me. If it is there but different, or fails, ask me before changing it.
2. Run the one line for the app you are.
   Claude Code: {claude}
   Codex: {codex}
{note}   If the command isn't found, stop and tell me.
3. Tell me to restart you.

Change nothing else: no other settings, files or permissions.
"
    )
}
