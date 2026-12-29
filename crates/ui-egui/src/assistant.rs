//! The AI Assistant's conversation, without a layout: its messages, the action waiting for
//! approval, the provider's settings and keys, and sending, deciding and stopping. The desktop
//! pane (`assistantpane`) draws it, and another interface can drive it the same way:
//!
//! - [`open`] on each frame that shows it, which loads the chosen provider the first time;
//! - [`AssistantState::config`] and [`key_loading`] say which provider is chosen, and
//!   [`rustgis_assistant::Config::missing`] why it isn't set up;
//! - [`AssistantState::messages`] and [`AssistantState::preview`] are what to draw, and
//!   [`AssistantState::busy`] and [`AssistantState::waiting`] what is going on;
//! - [`AssistantState::input`] is the message being written, which [`send`] sends (or holds until
//!   the key is read: [`AssistantState::sending_when_ready`]); [`stop`] the run, start a
//!   [`new_conversation`] or [`compact`] it;
//! - [`pending`] is the action waiting for approval, which [`decide`] answers;
//! - [`choose_provider`] and [`apply_settings`] change the provider's settings.
//!
//! Requests go out off the frame: on a thread on the desktop, through `Services::http` (the
//! browser's fetch) on the web. Their replies are taken in by [`RustGisApp::logic`] each frame.

use rustgis_assistant::{Agent, AssistantAccess, Config, Entry, HttpRequest, HttpResponse, Step, chatgpt, provider};
use rustgis_engine::policy::NoProjectFolder;

use crate::{RustGisApp, Slot};

/// The desktop pane's pieces another interface draws the conversation with.
pub use crate::assistantpane::{approval_details, complete_reply, error, reply, tool_details};

type PointRead = (u64, Slot<Result<rustgis_engine::cmd::reads::Read, String>>, std::sync::Arc<rustgis_engine::analysis::control::Control>);

/// Where a response lands.
pub(crate) type Reply = Slot<Result<HttpResponse, rustgis_assistant::Error>>;
/// A streamed reply's pieces, as they arrive.
pub(crate) type Chunks = std::sync::Arc<std::sync::Mutex<Vec<u8>>>;

/// The Assistant's conversation and settings.
#[derive(Default)]
pub struct AssistantState {
    pub(crate) agent: Option<Agent>,
    reply_undos: std::collections::BTreeMap<usize, ReplyUndo>,
    reply_project_starts: u64,
    /// The message being written. While it waits to be sent ([`AssistantState::sending_when_ready`])
    /// it is the message that goes, as it is when the key and its pictures are read.
    pub input: String,
    /// The pictures attached to the message being written.
    pub(crate) pictures: crate::assistantpictures::Pictures,
    /// The providers whose saved pause this version can't read, said this session.
    pause_unread_said: std::collections::HashSet<String>,
    /// The input box's height, set by dragging the grip above it (0 until dragged: two lines).
    pub(crate) input_height: f32,
    /// The message being written ([`AssistantState::input`]) is sent once the key and the pictures
    /// it waits for are read: what the box shows while it waits is what goes, and what a send
    /// clears.
    pub(crate) send_when_ready: bool,
    /// How many times the message being written has gone ([`AssistantState::sent`]).
    sent: u64,
    /// Messages a command asked to send (`ui.pane.assistant {"ask": …}`), oldest first: each is sent
    /// by itself, as a suggestion would be, on the next frame once the key and pictures are read.
    /// They never go into the message being written unless they can't be sent, as while the
    /// assistant is busy with one before ([`AssistantState::hold`]).
    pub(crate) asked: Vec<String>,
    /// Pictures that landed while the extension was off, to be said once.
    pub(crate) late_pictures: usize,
    /// The request out: its generation and where its response lands.
    pub(crate) inflight: Option<(u64, Reply)>,
    point_read: Option<PointRead>,
    /// The GeoLibre run a call left to the web app's runner (#3890), with its generation, until the
    /// runner is free to start it ([`crate::panes::poll_geolibre`]).
    geolibre_left: Option<(u64, rustgis_engine::cmd::plugins::geolibre_runs::LeftRun)>,
    /// The pieces of the request out's reply, as they stream in (desktop).
    pub(crate) chunks: Option<(u64, Chunks)>,
    /// The settings form is open.
    pub settings: bool,
    /// Startup layout waits for the initial key read unless the user chooses it first.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) settings_pending: Option<String>,
    /// The choices shown until an AI is chosen (desktop).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) start: crate::assistantstart::Start,
    pub(crate) show_key: bool,
    /// Keys are remembered only when the user says so.
    pub(crate) remember_key: bool,
    /// Desktop keychain operations and session keys, separate from preference storage.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) keys: crate::assistantkeys::Keys,
    /// Legacy migration is scheduled once after the platform preferences are available.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) keys_migrated: bool,
    /// The AI provider section of the settings is folded away (kept in the preferences).
    pub(crate) provider_closed: bool,
    pub(crate) models: Vec<String>,
    pub(crate) catalog: Vec<provider::Model>,
    /// The catalog is fetched once per provider/account selection.
    pub(crate) catalog_pending: bool,
    pub(crate) models_slot: Option<Reply>,
    pub(crate) models_error: Option<rustgis_assistant::Error>,
    /// Earlier messages, for Up/Down in the composer.
    pub(crate) history: Vec<String>,
    pub(crate) history_pos: Option<usize>,
    /// "Allow for this conversation" in the approval card.
    pub(crate) always: bool,
    /// The approval [`Self::always`] was ticked for.
    pub(crate) always_for: Option<rustgis_assistant::Asking>,
    /// Show the start of the details when Review it opens the full approval card.
    pub(crate) reset_approval_scroll: bool,
    pub(crate) loaded: bool,
    /// Settings changed and not yet saved: they are saved once no settings field is being typed in.
    pub(crate) unsaved: bool,
    /// A ChatGPT sign-in under way in the browser (desktop only).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) login: Option<chatgpt::Login>,
    /// The ChatGPT account signed in, for the settings.
    pub(crate) account: Option<chatgpt::Account>,
    pub(crate) login_error: Option<rustgis_assistant::Error>,
    /// The revocations at OpenAI under way, one for each sign-out (desktop only).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) signouts: Vec<Slot<Result<(), rustgis_assistant::Error>>>,
    /// The ChatGPT sign-in, being read on a worker: its tokens are in the system keychain, which
    /// may block or ask (desktop only).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) sign_in_read: Option<SignInRead>,
    /// A refused saved-account store is reported once through this app session's notices.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) sign_in_store_error_said: bool,
    /// The first sign-in's confirmation that the ChatGPT plan is in use, until dismissed.
    pub(crate) welcome: bool,
    /// A failed request to send again: its generation and when.
    pub(crate) retry: Option<(u64, web_time::Instant)>,
    /// The user lets the assistant hand tasks to local agents (Claude Code, Codex).
    pub(crate) local_agents: bool,
    /// What the assistant runs without asking ([`set_access`]). Full access is never saved.
    access: AssistantAccess,
    /// Whether the project saved at this path gives Project folder access a folder, looked up
    /// when the path changes rather than each frame.
    folder: Option<(Option<std::path::PathBuf>, Result<(), NoProjectFolder>)>,
    /// The tokens a message took are left out of the conversation (shown unless the user says).
    pub(crate) hide_tokens: bool,
    /// Each call has a line of its own instead of sharing one ([`lines`]).
    pub(crate) every_step: bool,
    /// Agent threads on this computer: their processes, windows and requests (desktop).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) threads: crate::agentthreads::Threads,
    /// The user lets agents' requests through without asking (off unless chosen).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) agents_access: AssistantAccess,
    #[cfg(not(target_arch = "wasm32"))]
    agents_access_upgrade_checked: bool,
    /// The saved ChatGPT registrations, read once (the file is locked across processes) and
    /// again after a sign-in, sign-out or selection.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) accounts: Option<Vec<chatgpt::Credentials>>,
    /// The last sign-in added a second registration for an account already saved.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) duplicate: bool,
    /// The plugins' revision when the agent's skills were read: plugins carry skills, so they're
    /// read again when plugins change.
    pub(crate) skills_rev: u64,
    /// The settings' Skills list, read when shown (desktop).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) skills_list: Option<(Vec<rustgis_assistant::skills::Listed>, Vec<String>)>,
    /// What the last change to the skills did: whether it worked, and what to say.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) skills_message: Option<(bool, String)>,
    /// The agents on this computer, looked for when the settings open (a search of `PATH`, not
    /// every frame) and again when the switch changes.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) agents_found: Option<rustgis_assistant::acp::Installed>,
}

impl AssistantState {
    /// The conversation's messages, oldest first: the user's, the replies, each command run with
    /// what came back, errors and notes.
    pub fn messages(&self) -> &[Entry] {
        self.agent.as_ref().map_or(&[], |a| a.transcript.as_slice())
    }

    /// A line of the tokens the last message took so far, "at least" when some of its requests
    /// didn't say; `None` when none did, or when the user turned the line off.
    pub fn usage_line(&self) -> Option<String> {
        if self.hide_tokens {
            return None;
        }
        let usage = self.agent.as_ref().and_then(Agent::usage)?;
        let counts = [("input", count_text(usage.input)), ("output", count_text(usage.output))];
        let counts = counts.each_ref().map(|(k, v)| (*k, v.as_str()));
        Some(if usage.partial {
            crate::i18n::fmt("Tokens for this message: at least {input} in, {output} out (some requests didn't say)", &counts)
        } else {
            crate::i18n::fmt("Tokens for this message: {input} in, {output} out", &counts)
        })
    }

    /// The text so far of a reply still streaming in.
    pub fn preview(&self) -> Option<&str> {
        self.agent.as_ref().and_then(Agent::preview)
    }

    /// A request is out, or an action waits for approval.
    pub fn busy(&self) -> bool {
        self.agent.as_ref().is_some_and(Agent::busy)
    }

    /// A reply is on its way.
    pub fn waiting(&self) -> bool {
        self.agent.as_ref().is_some_and(Agent::waiting)
    }

    /// The chosen provider's settings; `None` until it is loaded, which [`open`] and [`send`] do.
    pub fn config(&self) -> Option<&Config> {
        self.agent.as_ref().map(|a| &a.config)
    }

    /// The message being written waits to be sent until the key or a picture is read.
    pub fn sending_when_ready(&self) -> bool {
        self.send_when_ready
    }

    /// Takes a message a command asked to send, unless what waits, in the box and apart, would pass
    /// [`MAX_WAITING`] with it.
    pub(crate) fn ask(&mut self, text: &str) -> Result<(), String> {
        if self.asked.len() >= MAX_ASKED {
            return Err(crate::i18n::fmt(
                "At most {count} messages wait for the assistant: this one isn't sent.",
                &[("count", &MAX_ASKED.to_string())],
            ));
        }
        let waiting = self.asked.iter().fold(self.input.len(), |n, t| n.saturating_add(t.len()));
        if waiting.saturating_add(text.len()) > MAX_WAITING {
            return Err(crate::i18n::fmt(
                "The messages waiting for the assistant are at most {size} KiB together: this one isn't sent.",
                &[("size", &(MAX_WAITING / 1024).to_string())],
            ));
        }
        self.asked.push(text.to_string());
        Ok(())
    }

    /// How many times the message being written has gone: a front end typing it in a field of its
    /// own tells by it that what the field holds was sent.
    pub fn sent(&self) -> u64 {
        self.sent
    }

    /// A message waits to be sent until the key or a picture is read: the one being written, or
    /// one a command asked for.
    pub fn waiting_to_send(&self) -> bool {
        self.send_when_ready || !self.asked.is_empty()
    }

    /// Whether API keys are remembered on this device ("Remember the key"), which
    /// [`apply_settings`] compares with what the form started from.
    pub fn remember_key(&self) -> bool {
        self.remember_key
    }

    /// Sets "Remember the key", for [`apply_settings`] to apply with the form's other changes.
    pub fn set_remember_key(&mut self, on: bool) {
        self.remember_key = on;
    }

    /// The models the provider listed, once it has.
    pub fn models(&self) -> &[String] {
        &self.models
    }

    /// Nothing waiting goes by itself any more: the message being written stays in the box, unsent,
    /// and what a command asked to send goes into the box with it.
    pub(crate) fn hold(&mut self) {
        self.send_when_ready = false;
        // Above what the box holds, oldest first. Each was asked for by itself, so one said twice
        // stays twice.
        let asked = std::mem::take(&mut self.asked);
        if !asked.is_empty() {
            let lines: Vec<&str> =
                asked.iter().map(String::as_str).chain((!self.input.trim().is_empty()).then_some(self.input.as_str())).collect();
            self.input = lines.join("\n");
        }
    }
}

/// The most text that waits to be sent, in bytes: the message being written and those commands
/// asked for.
const MAX_WAITING: usize = 1 << 20;

/// The most messages commands asked for that wait to be sent.
const MAX_ASKED: usize = 64;

/// The ids of the settings fields typed into: changes are saved once none has focus.
pub(crate) const FIELDS: [&str; 3] = ["assistant_model", "assistant_url", "assistant_key"];

/// Whether a provider settings field still owns the keyboard focus.
fn typing(ctx: &egui::Context) -> bool {
    ctx.memory(|m| FIELDS.iter().any(|f| m.has_focus(egui::Id::unique(f))))
}

/// What the assistant in the pane runs without asking.
pub fn access(app: &RustGisApp) -> AssistantAccess {
    app.assistant.access
}

/// The preference that remembers Ask or Project folder ("project"). Full access is not one.
const ACCESS_PREF: &str = "assistant_access";

/// The level a launch starts at. A missing preference gets the platform default; an
/// unrecognized value asks and is kept until another choice is made.
fn remembered_access(app: &RustGisApp, key: &str) -> AssistantAccess {
    let saved = app.services.load_access_pref.as_ref().or(app.services.load_pref.as_ref()).and_then(|load| load(key));
    match saved.as_deref() {
        Some("project") if !cfg!(target_arch = "wasm32") => AssistantAccess::ProjectFolder,
        // A touch chrome on a desktop build is the phone layout in tests: it keeps the phone's
        // default, Ask.
        None if app.chrome.is_none() && !cfg!(any(target_arch = "wasm32", target_os = "android", target_os = "ios")) => {
            AssistantAccess::ProjectFolder
        }
        _ => AssistantAccess::Ask,
    }
}

/// Chooses what the assistant runs without asking, from its next call on, and remembers a choice
/// other than full access. Only the user's own controls call this: it is no command, so nothing
/// the assistant or an agent runs can widen it. It leaves connected agents and agent threads as
/// their settings have them.
pub fn set_access(app: &mut RustGisApp, access: AssistantAccess) {
    match access {
        AssistantAccess::Ask => save_pref(app, ACCESS_PREF, "ask"),
        AssistantAccess::ProjectFolder => save_pref(app, ACCESS_PREF, "project"),
        AssistantAccess::Full => {}
    }
    apply_access(app, access);
}

/// [`set_access`] without remembering it.
fn apply_access(app: &mut RustGisApp, access: AssistantAccess) {
    app.assistant.access = access;
    if let Some(agent) = app.assistant.agent.as_mut() {
        agent.set_access(access);
    }
}

/// The access levels offered, with their names. A browser has no project folder.
pub fn access_choices() -> Vec<(AssistantAccess, &'static str)> {
    let mut choices = vec![(AssistantAccess::Ask, tl!("Ask"))];
    if !cfg!(target_arch = "wasm32") {
        choices.push((AssistantAccess::ProjectFolder, tl!("Project folder")));
    }
    choices.push((AssistantAccess::Full, tl!("Full access, for this session")));
    choices
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) const AGENT_WINDOWS_ACCESS: &str = "assistant_agent_windows_access";

#[cfg(not(target_arch = "wasm32"))]
const LEGACY_AGENTS_AUTO: &str = "assistant_agents_auto";

/// Restores an outside agent's own preference using the same defaults as the built-in assistant.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn outside_access(app: &RustGisApp, key: &str) -> AssistantAccess {
    remembered_access(app, key)
}

/// Both places that run ACP agents use the same live and remembered access.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn set_agent_window_access(app: &mut RustGisApp, access: AssistantAccess) {
    app.assistant.agents_access = access;
    app.assistant.threads.set_access(access);
    save_outside_access(app, AGENT_WINDOWS_ACCESS, access);
    if let Some(agent) = app.assistant.agent.as_mut() {
        agent.set_agents_auto(access == AssistantAccess::Full);
    }
}

/// Remembers Ask or Project folder. Full access lasts until RustGIS closes, so it leaves the
/// remembered level as it was.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn save_outside_access(app: &RustGisApp, key: &str, level: AssistantAccess) {
    if key == AGENT_WINDOWS_ACCESS {
        // The old switch meant a different grant. A downgrade must not revive it.
        save_pref(app, LEGACY_AGENTS_AUTO, "off");
    }
    match level {
        AssistantAccess::Ask => save_pref(app, key, "ask"),
        AssistantAccess::ProjectFolder => save_pref(app, key, "project"),
        AssistantAccess::Full => {}
    }
}

/// Tells users about the retired automatic-approval switch when they reach agent windows.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn notice_agent_access_upgrade(app: &mut RustGisApp) {
    if std::mem::replace(&mut app.assistant.agents_access_upgrade_checked, true)
        || pref(app, AGENT_WINDOWS_ACCESS).is_some()
        || pref(app, LEGACY_AGENTS_AUTO).as_deref() != Some("on")
    {
        return;
    }
    app.session.notify(
        tl!("The old automatic approval setting for agent windows has been retired, and agent windows now start at Project folder. To use automatic approval, choose Full access under Agent access in the Assistant settings."),
        false,
    );
    save_pref(app, LEGACY_AGENTS_AUTO, "off");
}

/// Whether Project folder access has a folder to work in, looked up once for each project file.
pub(crate) fn project_folder(app: &mut RustGisApp) -> Result<(), NoProjectFolder> {
    if let Some((path, found)) = &app.assistant.folder
        && *path == app.session.path
    {
        return *found;
    }
    let found = app.session.assistant_project_folder().map(|_| ());
    app.assistant.folder = Some((app.session.path.clone(), found));
    found
}

/// The explanation and colour when Project folder access falls back to Ask.
pub fn access_note(app: &mut RustGisApp, theme: &crate::theme::Tokens) -> Option<(&'static str, egui::Color32)> {
    if app.assistant.access != AssistantAccess::ProjectFolder {
        return None;
    }
    match project_folder(app) {
        Ok(()) => None,
        Err(NoProjectFolder::Unsaved) => Some((tl!("Asks before opening or writing files until the project is saved."), theme.text_dim)),
        Err(NoProjectFolder::TooBroad) => {
            Some((tl!("The project is saved in your home folder or above it, so the assistant asks, as at Ask."), theme.amber))
        }
    }
}

/// What a level lets run without asking, for the control's explanation.
pub fn access_explanation(access: AssistantAccess) -> &'static str {
    match access {
        AssistantAccess::Ask => {
            tl!("Project edits run without asking. Files, the internet, SQL, scripts and plugins wait for your approval.")
        }
        AssistantAccess::ProjectFolder => tl!(
            "Adding data from files in the saved project's folder, and exporting maps, layers and tables to new files there, run without asking. It still asks before overwriting a file, using files elsewhere or hidden ones, the internet, SQL, scripts and plugins. The assistant is told the folder's path. This choice is remembered."
        ),
        #[cfg(not(target_arch = "wasm32"))]
        AssistantAccess::Full => tl!(
            "The assistant can use files, the internet, scripts and installed plugins without asking. It still asks about protected or unidentified file paths, SQL queries, plugin installs, connections, sign-ins, saved credentials, app settings and replacing the project. It lasts until RustGIS closes."
        ),
        #[cfg(target_arch = "wasm32")]
        AssistantAccess::Full => tl!(
            "The internet, downloads of exported files, scripts and installed plugins run without asking. It still asks before installing plugins, changing connections, sign-ins, saved credentials or app settings, and replacing the project. It lasts until you close or reload this page."
        ),
    }
}

/// Reads a nonempty preference, including legacy keys awaiting migration.
pub(crate) fn pref(app: &RustGisApp, key: &str) -> Option<String> {
    app.services.load_pref.as_ref().and_then(|l| l(key)).filter(|v| !v.is_empty())
}

/// The preference that hides the tokens a message took ("off"), shown otherwise.
const TOKENS_PREF: &str = "assistant_show_tokens";

/// Shows or hides the tokens each message took, and remembers it.
pub fn show_tokens(app: &mut RustGisApp, show: bool) {
    app.assistant.hide_tokens = !show;
    save_pref(app, TOKENS_PREF, if show { "on" } else { "off" });
}

/// Whether the tokens each message took are shown.
pub fn showing_tokens(app: &RustGisApp) -> bool {
    !app.assistant.hide_tokens
}

/// The preference that gives each call the assistant makes a line of its own ("on").
const EVERY_STEP_PREF: &str = "assistant_show_every_step";

/// Gives each call a line of its own, or groups them ([`lines`]), and remembers it.
pub fn show_every_step(app: &mut RustGisApp, every: bool) {
    app.assistant.every_step = every;
    save_pref(app, EVERY_STEP_PREF, if every { "on" } else { "off" });
}

/// Whether each call the assistant makes has a line of its own.
pub fn showing_every_step(app: &RustGisApp) -> bool {
    app.assistant.every_step
}

/// Saves a preference through the platform hook.
pub(crate) fn save_pref(app: &RustGisApp, key: &str, value: &str) {
    if let Some(s) = &app.services.save_pref {
        s(key, value);
    }
}

/// The preference that keeps when a provider's runs pause.
fn pause_pref(provider: &str) -> String {
    format!("assistant_pause_{provider}")
}

/// A provider's settings: its defaults and the environment, then what the user saved.
pub(crate) fn load_config(app: &mut RustGisApp, provider: &str, ctx: &egui::Context) -> Config {
    let mut c = Config::from_env(provider);
    if let Some(m) = pref(app, &format!("assistant_model_{provider}")) {
        c.model = m;
    }
    if let Some(u) = pref(app, &provider::url_pref(provider)).filter(|_| !c.login()) {
        c.base_url = u;
    }
    if provider == "openrouter" {
        c.openrouter_private = pref(app, provider::OPENROUTER_PRIVATE_PREF).as_deref() != Some("off");
    }
    if let Some(effort) = pref(app, &format!("assistant_effort_{provider}")).filter(|_| c.login()) {
        c.effort = effort;
    }
    if let Some(pause) = pref(app, &pause_pref(provider)) {
        c.pause = provider::Pause::from_pref(Some(&pause));
    }
    if !c.login() {
        let legacy = pref(app, &format!("assistant_key_{provider}"));
        #[cfg(not(target_arch = "wasm32"))]
        {
            c.key = app.assistant.keys.load(provider, &c.key, legacy, app.assistant.remember_key, app.services.secrets.clone(), ctx);
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = ctx;
            if let Some(key) = legacy {
                c.key = key;
            }
        }
    }
    c
}

/// Initializes the selected provider once, without blocking on its keychain.
pub(crate) fn ensure_loaded(app: &mut RustGisApp, ctx: &egui::Context) {
    if app.assistant.loaded {
        return;
    }
    app.assistant.loaded = true;
    app.assistant.remember_key = provider::remembers_keys(pref(app, provider::REMEMBER_KEY_PREF).as_deref());
    let provider = pref(app, provider::PROVIDER_PREF)
        .or_else(|| std::env::var("RUSTGIS_ASSISTANT_PROVIDER").ok())
        // One the web app can't use (Ollama Cloud, or a ChatGPT sign-in) falls back there.
        .filter(|p| provider::usable_choice(p, cfg!(target_arch = "wasm32")))
        // The first provider with a key in the environment (a ChatGPT sign-in and Ollama Cloud are
        // chosen, not assumed).
        .or_else(|| provider::first_keyed(Config::from_env).map(str::to_string));
    #[cfg(not(target_arch = "wasm32"))]
    {
        app.assistant.start.unchosen = provider.is_none() && crate::assistantstart::desktop(app);
    }
    let provider = provider.unwrap_or_else(|| "anthropic".into());
    let mut cfg = load_config(app, &provider, ctx);
    say_unread_pause(app, &provider);
    #[cfg(not(target_arch = "wasm32"))]
    migrate_keys(app, ctx);
    if let Ok(m) = std::env::var("RUSTGIS_ASSISTANT_MODEL")
        && !m.trim().is_empty()
        && pref(app, &format!("assistant_model_{provider}")).is_none()
    {
        cfg.model = m.trim().to_string();
    }
    #[cfg(not(target_arch = "wasm32"))]
    if cfg.login() {
        read_sign_in(app, None, ctx);
    }
    #[cfg(not(target_arch = "wasm32"))]
    let loading = reading(app, &provider);
    #[cfg(target_arch = "wasm32")]
    let loading = false;
    if !loading {
        init_settings(app, &cfg);
    }
    #[cfg(not(target_arch = "wasm32"))]
    if loading {
        app.assistant.settings_pending = Some(provider);
    }
    let mut agent = Agent::new(cfg, &app.session);
    app.assistant.local_agents = pref(app, "assistant_local_agents").as_deref() == Some("on");
    app.assistant.hide_tokens = pref(app, TOKENS_PREF).as_deref() == Some("off");
    app.assistant.every_step = pref(app, EVERY_STEP_PREF).as_deref() == Some("on");
    // A pause set in the environment that isn't one is said, as the command line says it.
    if let Ok(asked) = std::env::var(provider::PAUSE_ENV)
        && !asked.trim().is_empty()
        && !provider::Pause::understood(&asked)
    {
        app.session.notify(
            crate::i18n::fmt(
                "{name} is {value}, not a number of steps from 1 to {max} or off: the default is used.",
                &[("name", provider::PAUSE_ENV), ("value", &asked), ("max", &provider::MAX_PAUSE.to_string())],
            ),
            true,
        );
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        app.assistant.agents_access = outside_access(app, AGENT_WINDOWS_ACCESS);
    }
    // The skills switched on (the plugins' too), and the local agents the user allows (desktop).
    agent.set_skills(rustgis_assistant::skills::installed());
    app.assistant.access = remembered_access(app, ACCESS_PREF);
    agent.set_access(app.assistant.access);
    #[cfg(not(target_arch = "wasm32"))]
    agent.set_agents_auto(app.assistant.agents_access == AssistantAccess::Full);
    app.assistant.skills_rev = rustgis_engine::plugins::revision();
    #[cfg(not(target_arch = "wasm32"))]
    if app.assistant.local_agents {
        let (found, _) = app.assistant.agents_found.get_or_insert_with(rustgis_assistant::acp::installed);
        agent.set_harnesses(found.iter().map(|(spec, _)| *spec).collect());
    }
    app.assistant.agent = Some(agent);
}

/// An unconfigured provider opens its fields; a configured one restores the saved fold state.
fn init_settings(app: &mut RustGisApp, cfg: &Config) {
    let missing = cfg.missing().is_some();
    app.assistant.settings = missing;
    app.assistant.provider_closed = !missing && pref(app, "assistant_provider_closed").as_deref() == Some("on");
    #[cfg(not(target_arch = "wasm32"))]
    crate::assistantstart::begin(app, cfg);
}

/// Says a saved pause for `provider` this version doesn't read (a newer one's), once a session for
/// each provider: the default is used, and the saved value stays until another is chosen
/// (`save_config`).
fn say_unread_pause(app: &mut RustGisApp, provider: &str) {
    let Some(stored) = pref(app, &pause_pref(provider)).filter(|v| !v.trim().is_empty() && !provider::Pause::understood(v)) else {
        return;
    };
    if !app.assistant.pause_unread_said.insert(provider.to_string()) {
        return;
    }
    app.session.notify(
        crate::i18n::fmt(
            "The saved pause for {provider}, {value}, isn't one this version reads: the default is used, and the saved value is kept until you choose another.",
            &[("provider", provider), ("value", &stored)],
        ),
        false,
    );
}

/// An explicit settings choice takes precedence over startup's pending key read.
pub(crate) fn toggle_settings(app: &mut RustGisApp) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        app.assistant.settings_pending = None;
        // Asked for from the connect view: the settings show, whether or not they were open
        // under it.
        let from_connect = std::mem::take(&mut app.connect.view);
        if from_connect || !app.assistant.settings {
            app.assistant.agents_found = None;
            app.assistant.settings = true;
            return;
        }
    }
    app.assistant.settings = !app.assistant.settings;
}

/// Schedules all remembered legacy providers once, without opening the Assistant or making requests.
#[cfg(not(target_arch = "wasm32"))]
fn migrate_keys(app: &mut RustGisApp, ctx: &egui::Context) {
    if app.assistant.keys_migrated {
        return;
    }
    app.assistant.keys_migrated = true;
    if !provider::remembers_keys(pref(app, provider::REMEMBER_KEY_PREF).as_deref()) {
        return;
    }
    for p in rustgis_assistant::PRESETS.iter().filter(|p| !p.login) {
        if let Some(legacy) = pref(app, &format!("assistant_key_{}", p.id)) {
            app.assistant.keys.load(p.id, "", Some(legacy), true, app.services.secrets.clone(), ctx);
        }
    }
}

/// Reads the skills again when they changed (`force`) or the plugins did.
pub(crate) fn sync_skills(app: &mut RustGisApp, force: bool) {
    let rev = rustgis_engine::plugins::revision();
    if !force && rev == app.assistant.skills_rev {
        return;
    }
    app.assistant.skills_rev = rev;
    #[cfg(not(target_arch = "wasm32"))]
    {
        app.assistant.skills_list = None;
    }
    if let Some(a) = app.assistant.agent.as_mut() {
        a.set_skills(rustgis_assistant::skills::installed());
    }
}

/// A saved account and the reason its store or tokens could not be read.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) type SignInResult = (Option<chatgpt::Credentials>, Option<rustgis_assistant::Error>);
/// A read under way: the account checked (`None`: whichever is selected) and its result slot.
#[cfg(not(target_arch = "wasm32"))]
type SignInRead = (Option<chatgpt::Binding>, Slot<SignInResult>);

/// Starts reading the selected ChatGPT sign-in on a worker; [`poll_sign_in`] applies it. With
/// `checking`, it only says whether that sign-in is still there (after a failed request).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn read_sign_in(app: &mut RustGisApp, checking: Option<chatgpt::Binding>, ctx: &egui::Context) {
    let slot: Slot<SignInResult> = Slot::default();
    let (out, ctx) = (slot.clone(), ctx.clone());
    let spawned = std::thread::Builder::new().name("rustgis-chatgpt-sign-in".into()).spawn(move || {
        let c = chatgpt::load_any_report();
        if let Ok(mut s) = out.lock() {
            *s = Some(c);
        }
        ctx.request_repaint();
    });
    match spawned {
        Ok(_) => app.assistant.sign_in_read = Some((checking, slot)),
        // Not read is not signed out: the sign-in stays as it is, and the refusal is said.
        Err(e) => sign_in_store_error(
            app,
            crate::i18n::fmt("the system refused a thread to read them on ({error})", &[("error", &e.to_string())]).into(),
        ),
    }
}

/// Keeps account-store refusal visible without emitting the same failure on every poll.
#[cfg(not(target_arch = "wasm32"))]
fn sign_in_store_error(app: &mut RustGisApp, error: rustgis_assistant::Error) {
    if !app.assistant.sign_in_store_error_said {
        app.assistant.sign_in_store_error_said = true;
        app.session.warn(crate::i18n::fmt("Could not read saved ChatGPT sign-ins: {reason}", &[("reason", &error.to_string())]));
    }
    app.assistant.login_error = Some(error.auth_context());
}

/// Reads the account list while preserving the same refusal notice as the background read.
#[cfg(not(target_arch = "wasm32"))]
fn saved_accounts(app: &mut RustGisApp) -> Vec<chatgpt::Credentials> {
    match chatgpt::accounts() {
        Ok(accounts) => accounts,
        Err(error) => {
            sign_in_store_error(app, error);
            Vec::new()
        }
    }
}

/// Applies a finished sign-in read, if the sign-in provider is still the one chosen (account
/// actions drop a read begun before them). A check after a failed request never takes another
/// account; when its sign-in is gone (expired, revoked, signed out elsewhere) the key is cleared
/// and the settings open to sign in again. A read taking the selected account goes through
/// [`apply_config`], which stops work bound to another account, and loads the new catalog.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn poll_sign_in(app: &mut RustGisApp, ctx: &egui::Context) {
    let Some((checking, slot)) = app.assistant.sign_in_read.as_ref() else { return };
    let Some(read) = slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take() else { return };
    let checking = checking.clone();
    app.assistant.sign_in_read = None;
    let Some(cfg) = app.assistant.agent.as_ref().map(|a| a.config.clone()).filter(Config::login) else { return };
    let (read, warning) = read;
    let warned = warning.is_some();
    if let Some(warning) = warning {
        sign_in_store_error(app, warning);
    }
    let usable = read.filter(|c| c.signed_in() && c.plan_allowed());
    if let Some(binding) = checking {
        // Still signed in, or another account selected and signed in (requests for this one
        // then fail with "the account changed", and the user chooses): nothing to clear.
        let signed_in_somewhere = usable.is_some();
        if signed_in_somewhere || cfg.binding() != binding || cfg.key.is_empty() {
            return;
        }
        // The same as signing out here: no key, account or catalog, and a model list still on
        // its way is dropped.
        let mut next = cfg;
        forget_sign_in(app, &mut next);
        crate::assistantstart::forget_page(app);
        // The desktop's page covers the conversation, and with it why the message failed: said there
        // too, unless the model list or this read of the saved accounts says why already.
        let listed = app.assistant.models_error.as_ref().is_some_and(|e| e.recovery == rustgis_assistant::Recovery::SignIn);
        if crate::assistantstart::desktop(app)
            && !listed
            && !warned
            && let Some(Entry::Error(why)) = app.assistant.messages().last()
        {
            app.assistant.login_error = Some(why.clone());
        }
        apply_config(app, next);
        app.assistant.settings = true;
        return;
    }
    let mut next = cfg.clone();
    match &usable {
        Some(c) => next.sign_in(c),
        None => next.key.clear(),
    }
    if next == cfg {
        return;
    }
    apply_config(app, next.clone());
    app.assistant.account = usable.map(|c| c.account());
    app.assistant.models.clear();
    app.assistant.catalog.clear();
    app.assistant.models_error = None;
    app.assistant.models_slot = None;
    if !next.key.is_empty() {
        list_models(app, &next, ctx);
    }
}

/// Whether the provider's key or sign-in is still being read (off the frame).
#[cfg(not(target_arch = "wasm32"))]
fn reading(app: &RustGisApp, provider: &str) -> bool {
    app.assistant.keys.loading(provider) || (provider::preset(provider).is_some_and(|p| p.login) && app.assistant.sign_in_read.is_some())
}

/// Persists ordinary settings; desktop secrets are queued for the keychain worker.
pub(crate) fn save_config(app: &mut RustGisApp, c: &Config, ctx: &egui::Context) {
    #[cfg(not(target_arch = "wasm32"))]
    let tried = crate::assistantstart::only_tried(app, &c.provider);
    #[cfg(target_arch = "wasm32")]
    let tried = false;
    if !tried {
        save_pref(app, provider::PROVIDER_PREF, &c.provider);
    }
    save_pref(app, &format!("assistant_model_{}", c.provider), c.model.trim());
    save_pref(app, &provider::url_pref(&c.provider), c.base_url.trim());
    if c.provider == "openrouter" {
        save_pref(app, provider::OPENROUTER_PRIVATE_PREF, provider::remember_key_value(c.openrouter_private));
    }
    // The environment's choice stays there, unless another was made here.
    // A value this RustGIS doesn't read (a newer one's) stays as it is unless another is chosen.
    let stored = pref(app, &pause_pref(&c.provider));
    let unread = stored.as_deref().is_some_and(|v| !provider::Pause::understood(v));
    let keep = unread && c.pause == provider::Pause::ByBilling;
    if !keep && (c.pause != Config::from_env(&c.provider).pause || stored.is_some()) {
        save_pref(app, &pause_pref(&c.provider), &c.pause.to_pref());
    }
    // A key from the environment stays there; a sign-in's tokens live in their own file.
    let from_env = Config::from_env(&c.provider).key;
    if c.login() {
        let name = format!("assistant_effort_{}", c.provider);
        // The environment's choice stays there, unless another was made here.
        if c.effort != Config::from_env(&c.provider).effort || pref(app, &name).is_some() {
            save_pref(app, &name, &c.effort);
        }
        return;
    }
    let pref_key = format!("assistant_key_{}", c.provider);
    #[cfg(not(target_arch = "wasm32"))]
    {
        if !app.assistant.keys.changed(&c.provider) {
            return;
        }
        let key = crate::assistantkeys::remembered(&c.key, app.assistant.remember_key, &from_env);
        let legacy = pref(app, &pref_key);
        // Forgetting plaintext is immediate, even if the OS refuses to delete its copy.
        if key.is_none() {
            save_pref(app, &pref_key, "");
        }
        app.assistant.keys.save(&c.provider, key, legacy, app.services.secrets.clone(), ctx);
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = ctx;
        let keep = app.assistant.remember_key && c.key.trim() != from_env;
        save_pref(app, &pref_key, if keep { c.key.trim() } else { "" });
    }
}

/// Applies background replies without overwriting a later edit or another provider.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn poll_keys(app: &mut RustGisApp, ctx: &egui::Context) {
    migrate_keys(app, ctx);
    let previous = app
        .assistant
        .agent
        .as_ref()
        .and_then(|a| app.assistant.keys.key(&a.config.provider).map(|key| (a.config.provider.clone(), key.to_string())));
    for (provider, migrated) in app.assistant.keys.poll() {
        let name = format!("assistant_key_{provider}");
        if pref(app, &name).as_deref() == Some(migrated.expose()) {
            save_pref(app, &name, "");
        }
    }
    if let Some(agent) = app.assistant.agent.as_mut()
        && !agent.config.login()
        && previous.as_ref().is_some_and(|(provider, key)| *provider == agent.config.provider && *key == agent.config.key)
        && let Some(key) = app.assistant.keys.key(&agent.config.provider)
    {
        agent.config.key = key.to_string();
    }
    if let Some(provider) = app.assistant.settings_pending.as_deref()
        && !reading(app, provider)
    {
        let cfg = app.assistant.agent.as_ref().filter(|a| a.config.provider == provider).map(|a| a.config.clone());
        app.assistant.settings_pending = None;
        if let Some(cfg) = cfg {
            init_settings(app, &cfg);
            // Not under the connect view: Back shows the conversation (`connectui::open_view`).
            if app.connect.view {
                app.assistant.settings = false;
            }
        }
    }
}

/// Sends a request off the frame. A signed-in account's requests renew its tokens as needed.
pub(crate) fn dispatch(
    app: &mut RustGisApp,
    req: HttpRequest,
    login: Option<chatgpt::Binding>,
    chunks: Option<Chunks>,
    ctx: &egui::Context,
) -> Reply {
    let slot: Reply = Slot::default();
    let fail = |slot: &Reply, e: String| {
        if let Ok(mut s) = slot.lock() {
            *s = Some(Err(e.into()));
        }
    };
    if login.is_some() && !chatgpt::api_url(&req.url) {
        fail(&slot, tl!("A ChatGPT sign-in can only be used with the OpenAI API.").into());
        return slot;
    }
    if !provider::allowed_url(&req.url) {
        fail(
            &slot,
            crate::i18n::fmt(
                "{url}: only HTTPS addresses, or plain HTTP on this computer or network, are allowed",
                &[("url", &rustgis_engine::sources::address_in_message(&req.url))],
            ),
        );
        return slot;
    }
    if let Some(http) = &app.services.http
        && login.is_none()
    {
        http(req, slot.clone());
        return slot;
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let (out, ctx) = (slot.clone(), ctx.clone());
        crate::work_off_frame("rustgis-assistant-request", &slot, move || {
            let repaint = ctx.clone();
            let mut on_chunk = |piece: &[u8]| {
                if let Some(Ok(mut buf)) = chunks.as_ref().map(|c| c.lock()) {
                    buf.extend_from_slice(piece);
                }
                repaint.request_repaint();
            };
            let r = match (&login, chunks.is_some()) {
                (Some(account), true) => chatgpt::send_streaming(&req, account, &mut on_chunk),
                (Some(account), false) => chatgpt::send(&req, account),
                (None, true) => rustgis_assistant::http::send_streaming(&req, &mut on_chunk),
                (None, false) => rustgis_assistant::http::send(&req),
            };
            if let Ok(mut s) = out.lock() {
                *s = Some(r);
            }
            ctx.request_repaint();
        });
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (req, ctx, login, chunks);
        fail(&slot, "this build can't reach AI providers".into());
    }
    slot
}

/// Asks the provider for its models.
pub(crate) fn list_models(app: &mut RustGisApp, cfg: &Config, ctx: &egui::Context) {
    if key_loading(app) {
        app.assistant.catalog_pending = true;
        return;
    }
    app.assistant.catalog_pending = false;
    if let Some(why) = cfg.models_missing() {
        app.assistant.models_error = Some(why.into());
        return;
    }
    let req = provider::models_request(cfg);
    app.assistant.models_slot = Some(dispatch(app, req, cfg.login().then(|| cfg.binding()), None, ctx));
}

/// Replaces settings, stopping work when its provider, sign-in or OpenRouter privacy policy changes.
pub(crate) fn apply_config(app: &mut RustGisApp, cfg: Config) {
    let another = app.assistant.config().is_some_and(|c| {
        c.provider != cfg.provider
            || (c.provider == "openrouter" && c.openrouter_private != cfg.openrouter_private)
            || (c.login() && (c.binding() != cfg.binding() || c.key != cfg.key))
    });
    if another {
        stop(app);
    }
    if let Some(agent) = app.assistant.agent.as_mut() {
        agent.config = cfg;
    }
}

/// Forgets the request out: its response, the pieces of it and a retry waiting.
fn drop_request(state: &mut AssistantState) {
    if let Some((_, _, control)) = state.point_read.take() {
        control.cancel();
    }
    state.inflight = None;
    state.chunks = None;
    state.retry = None;
}

/// A ChatGPT account signed in: the assistant uses its plan from now on.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn signed_in(app: &mut RustGisApp, c: &chatgpt::Credentials, ctx: &egui::Context) {
    app.assistant.sign_in_read = None;
    app.assistant.account = Some(c.account());
    app.assistant.login_error = None;
    let saved = saved_accounts(app);
    // "Use another account" with an account already saved registers RustGIS for it again.
    app.assistant.duplicate = saved.iter().any(|a| a.subject == c.subject && a.client_id != c.client_id);
    app.assistant.accounts = Some(saved);
    // The first sign-in says that the plan is now used (once).
    app.assistant.welcome = c.plan_allowed() && pref(app, "assistant_chatgpt_welcomed").as_deref() != Some("on");
    let Some(mut cfg) = app.assistant.agent.as_ref().map(|a| a.config.clone()) else { return };
    if !cfg.login() {
        return;
    }
    cfg.sign_in(c);
    app.assistant.models.clear();
    app.assistant.catalog.clear();
    app.assistant.models_error = None;
    if c.plan_allowed() {
        // Chosen by it, also while its page is still open.
        save_pref(app, provider::PROVIDER_PREF, &cfg.provider);
        crate::assistantstart::chosen(app, &cfg);
        list_models(app, &cfg, ctx);
    } else {
        app.assistant.models_slot = None;
        app.assistant.catalog_pending = false;
        app.assistant.login_error = Some(rustgis_assistant::Error::new(rustgis_assistant::Recovery::Consent, ""));
    }
    apply_config(app, cfg);
    app.assistant.unsaved = true;
}

/// After a failed request: when the sign-in on this computer no longer has tokens (they expired
/// or were revoked), the settings say so and offer to sign in again (read off the frame).
fn sync_sign_in(app: &mut RustGisApp, ctx: &egui::Context) {
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(binding) = app.assistant.agent.as_ref().filter(|a| a.config.login() && !a.config.key.is_empty()).map(|a| a.config.binding())
    {
        read_sign_in(app, Some(binding), ctx);
    }
    #[cfg(target_arch = "wasm32")]
    let _ = (app, ctx);
}

/// A response that has landed, taken out of its slot.
pub(crate) fn take(slot: &Reply) -> Option<Result<HttpResponse, rustgis_assistant::Error>> {
    slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take()
}

/// Ends the agent threads on this computer (with every process they started), and the relay if
/// they started it: nothing keeps acting on the map after the conversation.
fn end_threads(app: &mut RustGisApp) {
    #[cfg(not(target_arch = "wasm32"))]
    crate::agentthreads::end_all(app);
    #[cfg(target_arch = "wasm32")]
    let _ = app;
}

/// Whether a call's read, or its export, is under way on a thread of its own.
#[cfg(test)]
pub(crate) fn call_under_way(app: &RustGisApp) -> bool {
    app.assistant.point_read.is_some()
}

/// Carries out what the agent asked for.
pub(crate) fn follow(app: &mut RustGisApp, step: Step, ctx: &egui::Context) {
    app.map.invalidate();
    // A command it ran, approved, may have turned its own extension off: nothing more is sent,
    // and the next frame stops the run.
    if !app.session.extensions().is_on(rustgis_engine::extensions::ASSISTANT.id) {
        return;
    }
    if step == Step::Read {
        let Some(agent) = &mut app.assistant.agent else {
            return;
        };
        let generation = agent.generation();
        let Some(ahead) = agent.take_read() else {
            // A GeoLibre run in the web app waits for the browser's runner instead, which
            // `panes::poll_geolibre` starts once it is free (#3890).
            if let Some(left) = agent.take_geolibre_run()
                && let Some((_, prev)) = app.assistant.geolibre_left.replace((generation, left))
            {
                app.session.drop_geolibre_call(&prev.discard());
            }
            ctx.request_repaint();
            return;
        };
        let control = rustgis_engine::analysis::control::Control::stoppable();
        let slot = Slot::default();
        let out = slot.clone();
        #[cfg(not(target_arch = "wasm32"))]
        {
            let ctl = control.clone();
            let diagnostics = app.session.diagnostics.capture();
            crate::work_off_frame("assistant-identify", &slot, move || {
                let _diagnostics = diagnostics.enter();
                *out.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(ahead.run(&ctl));
            });
        }
        #[cfg(target_arch = "wasm32")]
        {
            let wake = ctx.clone();
            ahead.run_async(Box::new(move |answer| {
                *out.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(answer);
                wake.request_repaint();
            }));
        }
        app.assistant.point_read = Some((generation, slot, control));
        ctx.request_repaint();
        return;
    }
    if let Step::Retry(after) = step {
        let generation = app.assistant.agent.as_ref().map_or(0, Agent::generation);
        app.assistant.retry = Some((generation, web_time::Instant::now() + after));
        ctx.request_repaint_after(after);
        return;
    }
    if let Step::Send(req) = step {
        let generation = app.assistant.agent.as_ref().map_or(0, Agent::generation);
        let login = app.assistant.agent.as_ref().filter(|a| a.config.login()).map(|a| a.config.binding());
        let chunks = Chunks::default();
        let slot = dispatch(app, req, login, Some(chunks.clone()), ctx);
        app.assistant.inflight = Some((generation, slot));
        app.assistant.chunks = Some((generation, chunks));
    }
}

/// Runs `f` on the agent and the session; errors of the commands it ran show in the transcript,
/// not as notices too.
fn with_agent<T>(app: &mut RustGisApp, f: impl FnOnce(&mut Agent, &mut rustgis_engine::Session) -> T) -> Option<T> {
    crate::panes::without_drag_previews(app, true, |app| {
        let mut agent = app.assistant.agent.take()?;
        let before = app.session.notices.len();
        let position = app.session.history_position();
        let step = f(&mut agent, &mut app.session);
        remember_reply_edits(app, &agent, position, agent.turn_has_late_edit());
        let mut i = 0;
        app.session.notices.retain(|n| {
            i += 1;
            i <= before || !n.error
        });
        app.assistant.agent = Some(agent);
        Some(step)
    })
}

/// Retires a queued GeoLibre run whose call no longer waits for it on the current project and
/// active map, releasing its staged input files even while another browser run holds the runner.
pub(crate) fn retire_stale_geolibre_run(app: &mut RustGisApp, ctx: &egui::Context) {
    let stale =
        app.assistant.geolibre_left.as_ref().is_some_and(|(generation, left)| !waits_for_geolibre_run(app, *generation, left.run.id));
    if stale && let Some((generation, left)) = app.assistant.geolibre_left.take() {
        geolibre_landed(app, generation, &left.discard(), None, ctx);
    }
}

/// The GeoLibre run the assistant's call waits for in the web app (#3890), taken once with the
/// assistant's generation, for the browser's runner to start ([`crate::panes::poll_geolibre`]).
/// One no call waits for any more (including after a project or map change) is retired instead.
pub(crate) fn take_geolibre_run(
    app: &mut RustGisApp,
    ctx: &egui::Context,
) -> Option<(u64, rustgis_engine::cmd::plugins::geolibre_runs::LeftRun)> {
    let (generation, left) = app.assistant.geolibre_left.take()?;
    if waits_for_geolibre_run(app, generation, left.run.id) {
        return Some((generation, left));
    }
    geolibre_landed(app, generation, &left.discard(), None, ctx);
    None
}

/// Whether the assistant's call (same generation, project and active map) waits for GeoLibre run
/// `id`.
pub(crate) fn waits_for_geolibre_run(app: &RustGisApp, generation: u64, id: u64) -> bool {
    app.assistant.agent.as_ref().is_some_and(|agent| agent.generation() == generation && agent.waits_for_geolibre_run_in(id, &app.session))
}

/// Drops the assistant's GeoLibre runs, waiting or under way: nothing waits for them now.
fn drop_geolibre_runs(app: &mut RustGisApp) {
    if let Some((_, left)) = app.assistant.geolibre_left.take() {
        app.session.drop_geolibre_call(&left.discard());
    }
    if let Some((_, running, _, cancelled)) = app.gp.assistant_run.as_mut()
        && !*cancelled
    {
        *cancelled = true;
        app.session.drop_geolibre_call(running);
    }
}

/// Hands the runner's answer to `running` (`None` at its Cancel) to the assistant's call waiting
/// for it, which then goes on. A run nothing waits for any more is dropped.
pub(crate) fn geolibre_landed(
    app: &mut RustGisApp,
    generation: u64,
    running: &rustgis_engine::cmd::plugins::geolibre_runs::Running,
    out: Option<rustgis_engine::cmd::gp::ExternalOutput>,
    ctx: &egui::Context,
) {
    match with_agent(app, |agent, s| agent.finish_geolibre_run(generation, running, out, s)) {
        Some(step) => follow(app, step, ctx),
        None => app.session.drop_geolibre_call(running),
    }
}

/// A turn's project edits, attached to its latest visible reply or tool result.
struct ReplyUndo {
    turn: usize,
    before: u64,
    after: (u64, u64),
    interrupted: bool,
    late_edit: bool,
    files: bool,
    labels: Vec<&'static str>,
    more: bool,
}

fn sync_reply_history(app: &mut RustGisApp) {
    if app.assistant.reply_project_starts != app.session.project_starts {
        app.assistant.reply_undos.clear();
        app.assistant.reply_project_starts = app.session.project_starts;
    }
}

fn remember_reply_edits(app: &mut RustGisApp, agent: &Agent, before: (u64, u64), late_edit: bool) {
    sync_reply_history(app);
    let after = app.session.history_position();
    let turn = agent.turn_start();
    let Some(last) = agent.transcript.get(turn..) else { return };
    let Some(offset) = last.iter().rposition(|e| matches!(e, Entry::Assistant(_) | Entry::Tool { .. })) else { return };
    let index = turn + offset;
    let replies = &mut app.assistant.reply_undos;
    let previous = replies.last_entry().filter(|entry| entry.get().turn == turn).map(|entry| entry.remove());
    let changed = before.0 != after.0;
    let files = agent.turn_touched_files();
    if previous.is_none() && !changed && !files && !late_edit {
        return;
    }
    let mut edits = previous.unwrap_or(ReplyUndo {
        turn,
        before: before.0,
        after: before,
        interrupted: false,
        late_edit: false,
        files: false,
        labels: Vec::new(),
        more: false,
    });
    if changed {
        if edits.before == edits.after.0 {
            // A file-only action does not claim any project edits before the first change.
            edits.before = before.0;
        } else {
            edits.interrupted |= edits.after.0 != before.0;
        }
        edits.after = after;
        // A move back in history, or a dropped starting point, cannot be reversed by an
        // Undo jump from the current state.
        if let Some((steps, 0)) = app.session.undo_span(before.0, after.0) {
            for label in app.session.undo_labels().skip(app.session.undo_depth() - steps) {
                if !edits.labels.contains(&label) {
                    if edits.labels.len() < 3 {
                        edits.labels.push(label);
                    } else {
                        edits.more = true;
                    }
                }
            }
        } else {
            edits.interrupted = true;
        }
    }
    edits.files |= files;
    edits.late_edit |= late_edit;
    replies.insert(index, edits);
}

fn reply_undo_steps(app: &RustGisApp, edits: &ReplyUndo) -> Result<usize, &'static str> {
    if app.assistant.busy() {
        return Err(crate::tl!("Wait for the Assistant to finish."));
    }
    if app.assistant.agent.as_ref().is_some_and(Agent::can_continue) {
        return Err(crate::tl!("Continue or stop the Assistant first."));
    }
    if edits.late_edit {
        return Err(crate::tl!("A pending action from this reply can change the project later. Use Undo History."));
    }
    if app.ui.history_jump.is_some() {
        return Err(crate::tl!("Wait for the current history jump to finish."));
    }
    if edits.before == edits.after.0 {
        return Err(crate::tl!("This reply made no project changes."));
    }
    if !edits.interrupted
        && let Some(steps) = app.session.redo_steps_to(edits.after.0)
    {
        return if app.session.state() == edits.before {
            Ok(steps)
        } else if app.session.undo_span(edits.before, app.session.state()).is_some() {
            Err(crate::tl!("Redo the rest of this reply first."))
        } else {
            Err(crate::tl!("Redo the earlier changes first."))
        };
    }
    let Some((steps, later)) = app.session.undo_span(edits.before, edits.after.0) else {
        return Err(crate::tl!("Undo history no longer contains the whole reply."));
    };
    if later > 0 {
        return Err(crate::tl!("Undo the later changes first."));
    }
    if edits.interrupted {
        return Err(crate::tl!("Other changes or history moves interrupted this reply."));
    }
    Ok(steps)
}

/// The details shown on hover on desktop and in the confirmation sheet on the phone.
pub struct ReplyHistoryDetails {
    pub label: &'static str,
    pub changes: String,
    pub files_note: Option<&'static str>,
    pub unavailable: Option<&'static str>,
    pub redo: bool,
}

fn reply_is_undone(app: &RustGisApp, edits: &ReplyUndo) -> bool {
    !edits.interrupted && edits.before != edits.after.0 && app.session.state() == edits.before && app.session.can_redo_to(edits.after.0)
}

pub fn reply_history_details(app: &RustGisApp, index: usize) -> Option<ReplyHistoryDetails> {
    let edits = app.assistant.reply_undos.get(&index)?;
    let redo = reply_is_undone(app, edits);
    let mut labels: Vec<&str> = edits.labels.iter().map(|label| crate::i18n::t(label)).collect();
    if edits.more {
        labels.push(tl!("and more"));
    }
    Some(ReplyHistoryDetails {
        label: if redo { tl!("Redo this reply") } else { tl!("Undo this reply") },
        changes: labels.join(" · "),
        files_note: edits.files.then(|| tl!("Any files this reply touched stay where they are.")),
        unavailable: reply_undo_steps(app, edits).err(),
        redo,
    })
}

/// Draws an inline, labelled icon. On a phone even an unavailable action opens its details.
pub fn reply_history_icon(app: &RustGisApp, ui: &mut egui::Ui, index: usize, touch: bool) -> bool {
    let Some(details) = reply_history_details(app, index) else { return false };
    let available = details.unavailable.is_none();
    let enabled = touch || available;
    let size = if touch { crate::chrome::FINGER } else { 22.0 };
    let (rect, response) = ui.add_enabled_ui(enabled, |ui| ui.allocate_exact_size(egui::Vec2::splat(size), egui::Sense::click())).inner;
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, details.label));
    let theme = crate::theme::Tokens::get(ui.ctx());
    if response.hovered() || response.has_focus() {
        ui.painter().rect_filled(rect, 4.0, theme.hover);
    }
    let ink = if available { theme.text_dim } else { theme.text_dim.gamma_multiply(0.55) };
    let glyph = if details.redo { "redo" } else { "undo" };
    let glyph_size = if touch { 22.0 } else { 16.0 };
    crate::icons::paint(ui.painter(), egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(glyph_size)), glyph, ink, ink);
    if !touch {
        let tooltip = |ui: &mut egui::Ui| {
            ui.strong(details.label);
            if !details.changes.is_empty() {
                ui.label(&details.changes);
            }
            if let Some(note) = details.files_note {
                ui.label(note);
            }
            if let Some(reason) = details.unavailable {
                ui.label(reason);
            }
        };
        return response.on_hover_ui(tooltip).on_disabled_hover_ui(tooltip).clicked();
    }
    response.clicked()
}

/// Queues the same history jump as the Messages pane, if the full reply can be undone or redone.
pub fn apply_reply_history(app: &mut RustGisApp, index: usize, ctx: &egui::Context) {
    if let Some(edits) = app.assistant.reply_undos.get(&index)
        && let Ok(steps) = reply_undo_steps(app, edits)
    {
        let position = app.session.history_position();
        app.ui.history_jump = Some(if reply_is_undone(app, edits) {
            crate::chrome::HistoryJump::redo(position, steps)
        } else {
            crate::chrome::HistoryJump::undo(position, steps)
        });
        ctx.request_repaint();
    }
}

/// The AI Assistant extension was turned off: everything it would still do on its own stops
/// (the run, a message waiting to be sent, the agent threads, a sign-in under way), and the
/// conversation is kept for when it's on again. A chat request already sent may still reach its
/// provider; its reply is dropped. A model list under way is kept and applied when it's on again;
/// a sign-in is cancelled. Says what happened, when there was anything to say.
pub(crate) fn turned_off(app: &mut RustGisApp) {
    let busy = app.assistant.busy();
    #[cfg(not(target_arch = "wasm32"))]
    let threads = app.assistant.threads.count();
    #[cfg(target_arch = "wasm32")]
    let threads = 0;
    // Dropping a sign-in stops its callback server, so it can't finish while off.
    #[cfg(not(target_arch = "wasm32"))]
    let signing_in = app.assistant.login.take().is_some();
    #[cfg(target_arch = "wasm32")]
    let signing_in = false;
    // A message not sent yet stays in the message box.
    app.assistant.hold();
    // Full access ends with the assistant: turned on again, it is back at the remembered level.
    let had_full = app.assistant.access == AssistantAccess::Full;
    if had_full {
        apply_access(app, remembered_access(app, ACCESS_PREF));
    }
    if let Some(agent) = app.assistant.agent.as_mut() {
        agent.suspend();
    }
    drop_geolibre_runs(app);
    drop_request(&mut app.assistant);
    app.assistant.always = false;
    end_threads(app);
    let chat = app.assistant.agent.as_ref().is_some_and(|a| !a.transcript.is_empty())
        || !app.assistant.input.trim().is_empty()
        || app.assistant.pictures.any();
    let mut said = Vec::new();
    if had_full {
        said.push(tl!("The AI Assistant's full access ended.").to_string());
    }
    if busy {
        said.push(tl!("The AI Assistant's running request was stopped; what it had already done stays.").to_string());
    }
    if threads > 0 {
        said.push(crate::i18n::fmt("Agent threads stopped: {n}.", &[("n", &threads.to_string())]));
    }
    if signing_in {
        said.push(tl!("The ChatGPT sign-in under way was cancelled.").to_string());
    }
    if chat {
        said.push(tl!("The AI Assistant's conversation is kept until RustGIS closes: turn the extension on again to see it.").to_string());
    }
    // Still running: for agents the user runs, which the extension doesn't cover.
    #[cfg(not(target_arch = "wasm32"))]
    if app.relay.is_some() || app.file_bridge.is_some() {
        said.push(
            tl!("Agents on this computer can still control RustGIS: that isn't part of the extension. Click its status in the status bar to stop it.")
                .to_string(),
        );
    }
    if !said.is_empty() {
        app.session.notify(said.join(" "), false);
    }
}

/// Per-frame: responses that arrived, a message waiting or asked for by a command, and settings to
/// save.
pub(crate) fn poll(app: &mut RustGisApp, ctx: &egui::Context) {
    sync_reply_history(app);
    // While the extension is off nothing is sent or run: what is already on its way (a model
    // list, a picture being read) waits for it to be on again. Keys and settings are still kept.
    let on = app.session.extensions().is_on(rustgis_engine::extensions::ASSISTANT.id);
    let late = std::mem::take(&mut app.assistant.late_pictures);
    if late > 0 {
        let said = crate::i18n::fmt("The AI Assistant is off. Pictures not attached: {n}.", &[("n", &late.to_string())]);
        app.session.notify(said, false);
    }
    #[cfg(not(target_arch = "wasm32"))]
    poll_keys(app, ctx);
    #[cfg(not(target_arch = "wasm32"))]
    if on {
        poll_sign_in(app, ctx);
    }
    if on
        && app.assistant.catalog_pending
        && let Some(cfg) = app.assistant.agent.as_ref().map(|a| a.config.clone())
    {
        list_models(app, &cfg, ctx);
    }
    if app.assistant.unsaved && !typing(ctx) {
        app.assistant.unsaved = false;
        save_pref(app, provider::REMEMBER_KEY_PREF, provider::remember_key_value(app.assistant.remember_key));
        if let Some(cfg) = app.assistant.agent.as_ref().map(|a| a.config.clone()) {
            save_config(app, &cfg, ctx);
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    poll_sign_outs(app);
    if !on {
        return;
    }
    // Pictures read off the frame are taken in here, not only by the desktop composer, so a
    // message waiting for one goes even while no composer is drawn.
    if crate::assistantpictures::take_read(app) {
        ctx.request_repaint_after(web_time::Duration::from_millis(100));
    }
    // A command's message is the first use of the Assistant, maybe: its provider is loaded (and
    // its key read begun) before anything is judged ready.
    if !app.assistant.asked.is_empty() {
        ensure_loaded(app, ctx);
    }
    // Text a phone's own field sent, which its touch interface takes as it draws, goes first. In
    // the backstage it isn't drawn, so nothing waits for it.
    let typed = app.chrome.is_some() && !app.ui.backstage && !app.typed.is_empty();
    if typed && app.assistant.waiting_to_send() {
        ctx.request_repaint();
    }
    let ready = !key_loading(app) && !app.assistant.pictures.reading() && !typed;
    // The user's own message goes before one a command asked for: it was sent before that was said.
    if app.assistant.send_when_ready && ready {
        app.assistant.send_when_ready = false;
        let text = app.assistant.input.clone();
        send_from(app, text, true, ctx);
    }
    if ready {
        while !app.assistant.busy() && !app.assistant.asked.is_empty() {
            let text = app.assistant.asked.remove(0);
            // The pictures are the message being written's, even where that says the same: it is
            // the user's to send.
            let pictures = app.assistant.pictures.take();
            send_from(app, text, false, ctx);
            app.assistant.pictures.put_back(pictures);
        }
        // While it is busy the rest aren't sent, as no message is: they go into the box in order.
        if !app.assistant.asked.is_empty() {
            app.assistant.hold();
            app.session.notify(tl!("The assistant is busy; stop it or wait for it to finish."), true);
        }
    }
    if let Some((generation, slot, _)) = &app.assistant.point_read {
        let generation = *generation;
        let answer = slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
        if let Some(answer) = answer {
            app.assistant.point_read = None;
            if let Some(step) = with_agent(app, |agent, s| agent.finish_read(generation, answer, s)) {
                follow(app, step, ctx);
            }
        } else {
            ctx.request_repaint_after(web_time::Duration::from_millis(100));
        }
    }
    // The reply's text so far, as it streams in.
    if let Some((generation, chunks)) = &app.assistant.chunks {
        let generation = *generation;
        let piece = chunks.lock().map(|mut c| std::mem::take(&mut *c)).unwrap_or_default();
        if !piece.is_empty()
            && let Some(agent) = app.assistant.agent.as_mut()
        {
            agent.stream(generation, &piece);
        }
    }
    if let Some((generation, slot)) = &app.assistant.inflight
        && let Some(r) = take(slot)
    {
        let generation = *generation;
        app.assistant.inflight = None;
        app.assistant.chunks = None;
        let failed = r.is_err();
        if let Some(step) = with_agent(app, |a, s| a.receive_result(generation, r, s)) {
            follow(app, step, ctx);
        }
        if failed {
            sync_sign_in(app, ctx);
        }
    }
    // Agent threads on this computer: what they did, asked and reported.
    #[cfg(not(target_arch = "wasm32"))]
    crate::agentthreads::poll(app, ctx);
    if let Some((generation, at)) = app.assistant.retry
        && web_time::Instant::now() >= at
    {
        app.assistant.retry = None;
        if let Some(step) = with_agent(app, |a, _| a.retry(generation)) {
            follow(app, step, ctx);
        }
    }
    if let Some(slot) = &app.assistant.models_slot
        && let Some(r) = take(slot)
    {
        app.assistant.models_slot = None;
        let api = app.assistant.agent.as_ref().map_or(rustgis_assistant::Api::OpenAi, |a| a.config.api());
        let models = r.and_then(|r| {
            if api == rustgis_assistant::Api::Responses {
                let catalog = provider::parse_catalog(&r)?;
                if catalog.is_empty() {
                    return Err("No models are available for this account.".into());
                }
                let mut dropped = None;
                if let Some(a) = app.assistant.agent.as_mut() {
                    provider::use_catalog(&mut a.config, &catalog, false);
                    app.assistant.unsaved = true;
                    dropped = Some(a.config.clone());
                }
                if let Some(cfg) = dropped {
                    say_dropped_effort(app, &cfg);
                }
                let ids = catalog.iter().map(|m| m.id.clone()).collect();
                app.assistant.catalog = catalog;
                Ok((ids, None))
            } else {
                provider::parse_models_with_notice(api, &r).map_err(Into::into)
            }
        });
        match models {
            Ok((m, notice)) => {
                // A signed-in account's catalog says which models it may use: the first is
                // the one to suggest when the chosen one isn't offered.
                if let Some(a) = app.assistant.agent.as_mut()
                    && a.config.login()
                    && let Some(first) = m.first()
                    && !m.contains(&a.config.model)
                {
                    a.config.model = first.clone();
                    app.assistant.unsaved = true;
                }
                app.assistant.models = m;
                app.assistant.models_error = notice.map(Into::into);
            }
            Err(e) => {
                app.assistant.models_error = Some(e);
                sync_sign_in(app, ctx);
            }
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(r) = app.assistant.login.as_ref().and_then(chatgpt::Login::poll) {
        app.assistant.login = None;
        match r {
            Ok(c) => signed_in(app, &c, ctx),
            Err(e) => app.assistant.login_error = Some(e),
        }
    }
}

/// Says when OpenAI didn't confirm a sign-out, also with the extension off by then.
#[cfg(not(target_arch = "wasm32"))]
fn poll_sign_outs(app: &mut RustGisApp) {
    let mut unconfirmed = false;
    app.assistant.signouts.retain(|slot| {
        let answer = slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
        unconfirmed |= matches!(answer, Some(Err(_)));
        answer.is_none()
    });
    if unconfirmed {
        let said = tl!("Signed out on this computer, but OpenAI didn't confirm it. You can disconnect RustGIS in ChatGPT's settings.");
        app.assistant.login_error = Some(said.into());
        // The answer can come once its page is left, which alone shows that.
        app.session.notify(said, true);
    }
}

/// Makes the conversation ready to show: the first time, loads the chosen provider (its key is
/// read off the frame: see [`key_loading`]); then reads changed skills and asks for a model list
/// still wanted. Call it on each frame that shows the conversation.
pub fn open(app: &mut RustGisApp, ctx: &egui::Context) {
    ensure_loaded(app, ctx);
    sync_skills(app, false);
    if app.assistant.catalog_pending
        && let Some(cfg) = app.assistant.agent.as_ref().map(|a| a.config.clone())
    {
        list_models(app, &cfg, ctx);
    }
}

/// Sends the user's message, with the pictures attached to it, to the selected provider (loading
/// it the first time). The message being written ([`AssistantState::input`]) is cleared when it is
/// the one sent; a message from elsewhere (a suggestion) leaves it as it is.
///
/// While the key or a picture is still being read, the message waits as the message being written
/// ([`AssistantState::sending_when_ready`]) and goes, as the box then holds it, once they are. A
/// message from elsewhere becomes the message being written when there is none; when there is one,
/// it is put above it, and a notice says to send them from there. While the assistant is busy
/// nothing is sent: a notice says so, and the message is in the box to send again.
pub fn send(app: &mut RustGisApp, text: String, ctx: &egui::Context) {
    let from_box = text.trim() == app.assistant.input.trim();
    send_from(app, text, from_box, ctx);
}

/// [`send`], told whether `text` is the message being written (`from_box`), which the box keeps
/// until it goes: a message from elsewhere (a suggestion, a command's) is put in the box when it
/// isn't sent, the box's own is already there.
fn send_from(app: &mut RustGisApp, text: String, from_box: bool, ctx: &egui::Context) {
    ensure_loaded(app, ctx);
    // No text and no picture, ready or being read (Enter on an empty box): nothing to send, and
    // nothing waiting is disturbed, nor a page closed.
    let pictures = &app.assistant.pictures;
    if text.trim().is_empty() && !pictures.any() && !pictures.reading() {
        return;
    }
    #[cfg(not(target_arch = "wasm32"))]
    if !crate::assistantstart::may_send(app) {
        if !from_box && !text.trim().is_empty() {
            // Under what the box holds, with those commands asked for after it: in order, also with
            // ones that come later.
            let state = &mut app.assistant;
            let draft = std::mem::take(&mut state.input);
            let mut lines = if draft.trim().is_empty() { Vec::new() } else { vec![draft] };
            lines.push(text.trim().to_string());
            lines.append(&mut state.asked);
            state.input = lines.join("\n");
        }
        app.session.notify(tl!("The message waits in the message box: set up an AI, then send it from there."), false);
        return;
    }
    if app.assistant.busy() {
        if !from_box {
            to_box(&mut app.assistant, &text);
        }
        app.session.notify(tl!("The assistant is busy; stop it or wait for it to finish."), true);
        return;
    }
    // A message waits for the key, and for a picture still being read, which goes with it, as the
    // message being written: there is one place for it, which the box shows.
    if key_loading(app) || app.assistant.pictures.reading() {
        let state = &mut app.assistant;
        let draft = state.input.trim();
        if !from_box && !draft.is_empty() && draft != text.trim() {
            // Not sent with what was being written, nor in its place: both stay to be sent.
            to_box(state, &text);
            state.send_when_ready = false;
            app.session.notify(tl!("The message is in the message box, above what was being written: send it from there."), false);
            return;
        }
        if !from_box && draft.is_empty() {
            state.input = text.trim().to_string();
        }
        state.send_when_ready = true;
        return;
    }
    let text = text.trim().to_string();
    if text.is_empty() && !app.assistant.pictures.any() {
        return;
    }
    if !text.is_empty() {
        app.assistant.history.retain(|h| *h != text);
        app.assistant.history.push(text.clone());
    }
    app.assistant.history_pos = None;
    app.assistant.always = false;
    let session = &app.session;
    // `ensure_loaded` gave it an agent; were there none, the message stays to send again.
    let Some(agent) = app.assistant.agent.as_mut() else {
        if !from_box {
            to_box(&mut app.assistant, &text);
        }
        return;
    };
    // Another message (a suggestion) goes without the pictures of the one being written.
    let pictures = if from_box || app.assistant.input.trim().is_empty() { app.assistant.pictures.take() } else { Vec::new() };
    let step = agent.ask_with(&text, pictures, session);
    if from_box {
        app.assistant.input.clear();
        app.assistant.sent = app.assistant.sent.wrapping_add(1);
    }
    follow(app, step, ctx);
}

/// Digits in threes, apart by a space, which reads the same in every language.
pub(crate) fn count_text(n: u64) -> String {
    let digits = n.to_string();
    let mut grouped = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            grouped.push(' ');
        }
        grouped.push(digit);
    }
    grouped
}

/// A tool call in plain words: the command's name and the layer it is given, or what the tool does.
/// In logical order: the caller puts the line it goes into in display form once.
pub fn plain_call(app: &RustGisApp, name: &str, summary: &str) -> String {
    use crate::i18n::fmt_raw;
    use serde_json::Value;
    const LONGEST: usize = 60;
    // A subagent's calls are marked as its.
    let (mark, summary) = match summary.strip_prefix("↳ ") {
        Some(rest) => ("↳ ", rest),
        None => ("", summary),
    };
    let first = summary.split_whitespace().next().unwrap_or_default();
    // The summary's parameters, unless they were too long for it.
    let args: Value = summary.split_once(' ').and_then(|(_, json)| serde_json::from_str(json).ok()).unwrap_or_default();
    // A text, or a number (a table's id), as it was given.
    let arg = |path: &str| {
        let text = match args.pointer(path) {
            Some(Value::String(t)) => Some(t.trim().to_string()),
            Some(Value::Number(n)) => Some(n.to_string()),
            _ => None,
        };
        text.filter(|t| !t.is_empty()).map(|t| rustgis_assistant::tools::clip(&t, LONGEST))
    };
    let words = match name {
        "run_command" => {
            let label = match app.session.registry.get(first) {
                // Without the dots of a label that opens a dialog: here it ran.
                Some(spec) => tl_raw!(spec.label).trim_end_matches('…').to_string(),
                None => rustgis_assistant::tools::clip(first, LONGEST),
            };
            match arg("/layer") {
                Some(layer) => format!("{label} · {layer}"),
                None => label,
            }
        }
        "run_tool" => match arg("/tool") {
            Some(tool) => fmt_raw("Ran the tool {tool}", &[("tool", &tool)]),
            None => tl_raw!("Ran a tool").to_string(),
        },
        "run" => {
            // The commands of each line, by name, from the whole script; the line is cut after.
            let script = args.pointer("/script").and_then(Value::as_str).unwrap_or_default();
            let named: Vec<String> = script
                .lines()
                .filter_map(|l| l.split_whitespace().next().filter(|w| !w.starts_with('#')))
                .map(|id| app.session.registry.get(id).map_or(id.to_string(), |s| tl_raw!(s.label).trim_end_matches('…').to_string()))
                .collect();
            match named.as_slice() {
                [] => tl_raw!("Ran several commands").to_string(),
                names => fmt_raw("Ran {commands}", &[("commands", &rustgis_assistant::tools::clip(&names.join(", "), LONGEST))]),
            }
        }
        "list_layers" => tl_raw!("Looked at the layers").to_string(),
        "view_map" => tl_raw!("Looked at the map").to_string(),
        "search_commands" => tl_raw!("Looked for a command").to_string(),
        "search_tools" => tl_raw!("Looked for a tool").to_string(),
        "describe_tool" => tl_raw!("Read about a tool").to_string(),
        // A table, when given, is what is read (as read_features takes it).
        "read_features" => match arg("/table").or_else(|| arg("/layer")) {
            Some(layer) => fmt_raw("Read features of {layer}", &[("layer", &layer)]),
            None => tl_raw!("Read features").to_string(),
        },
        "search_docs" | "read_doc" => tl_raw!("Read the user guide").to_string(),
        "load_skill" => tl_raw!("Loaded a skill").to_string(),
        "delegate" => tl_raw!("Handed a task to a subagent").to_string(),
        _ => rustgis_assistant::tools::clip(summary, LONGEST),
    };
    let query = if matches!(name, "search_commands" | "search_tools" | "search_docs") {
        arg("/query")
    } else {
        arg("/tool").filter(|_| name == "describe_tool")
    };
    match query {
        Some(query) => format!("{mark}{words}: {query}"),
        None => format!("{mark}{words}"),
    }
}

/// A line of the conversation as it is drawn ([`lines`]), each entry with its place in
/// [`AssistantState::messages`].
pub enum Line<'a> {
    /// A message, a note, an error, or a call on a line of its own.
    Entry(usize, &'a Entry),
    /// Calls that share a line.
    Steps(Steps<'a>),
}

/// Two or more calls that share a line, which opens to show each.
pub struct Steps<'a> {
    /// The calls ([`Entry::Tool`]), oldest first.
    pub calls: Vec<(usize, &'a Entry)>,
    /// More may still join them: the run they are part of goes on.
    pub running: bool,
}

/// The conversation as it is drawn. Unless every step is asked for ([`showing_every_step`]), the
/// calls between one message, note or error and the next share a line, which stands where the
/// latest of them was made: what the model said between them comes before it, and what it said
/// after them (its reply) comes after. Messages, notes (a pause, a stop, a retry) and errors are
/// never part of it.
pub fn lines(app: &RustGisApp) -> Vec<Line<'_>> {
    let entries = app.assistant.messages();
    if app.assistant.every_step {
        return entries.iter().enumerate().map(|(i, e)| Line::Entry(i, e)).collect();
    }
    let mut lines = Vec::new();
    let mut calls = Vec::new();
    // What the model said since the last call: before the calls' line if another call follows.
    let mut said = Vec::new();
    for (i, e) in entries.iter().enumerate() {
        match e {
            Entry::Tool { .. } => {
                lines.append(&mut said);
                calls.push((i, e));
            }
            Entry::Assistant(_) if !calls.is_empty() => said.push(Line::Entry(i, e)),
            Entry::Assistant(_) => lines.push(Line::Entry(i, e)),
            Entry::User(_) | Entry::Note(_) | Entry::Error(_) => {
                share_line(&mut lines, &mut calls, false);
                lines.append(&mut said);
                lines.push(Line::Entry(i, e));
            }
        }
    }
    share_line(&mut lines, &mut calls, app.assistant.busy());
    lines.append(&mut said);
    lines
}

/// Puts the calls gathered on one line of [`lines`]; one call alone keeps its own.
fn share_line<'a>(lines: &mut Vec<Line<'a>>, calls: &mut Vec<(usize, &'a Entry)>, running: bool) {
    if calls.len() > 1 {
        lines.push(Line::Steps(Steps { calls: std::mem::take(calls), running }));
    } else {
        lines.extend(calls.drain(..).map(|(i, e)| Line::Entry(i, e)));
    }
}

/// What the line of calls that share one says: how many, how many of them failed or were
/// declined, and while the run goes on, the latest in words ([`plain_call`]). In display form.
pub fn steps_line(app: &RustGisApp, steps: &Steps<'_>) -> String {
    use crate::i18n::fmt_raw;
    let (mut failed, mut declined) = (0, 0);
    for (_, e) in &steps.calls {
        if let Entry::Tool { result, error: true, .. } = e {
            if result == rustgis_assistant::DECLINED {
                declined += 1;
            } else {
                failed += 1;
            }
        }
    }
    let count = steps.calls.len().to_string();
    let count = [("count", count.as_str())];
    // "Actions", not "steps": a step, as the pause settings count them, may make several.
    let mut parts =
        vec![if steps.running { fmt_raw("{count} actions so far", &count) } else { fmt_raw("Worked through {count} actions", &count) }];
    if failed > 0 {
        parts.push(fmt_raw("{count} failed", &[("count", &failed.to_string())]));
    }
    if declined > 0 {
        parts.push(fmt_raw("{count} declined", &[("count", &declined.to_string())]));
    }
    if steps.running
        && let Some((_, Entry::Tool { name, summary, error, .. })) = steps.calls.last()
    {
        parts.push(format!("{} {}", if *error { "✗" } else { "✓" }, plain_call(app, name, summary)));
    }
    crate::i18n::display(&parts.join(" · "))
}

/// An action waiting for the user's approval.
#[derive(Clone)]
pub struct Approval {
    /// What would run, in words.
    pub what: String,
    /// Why it is asked about.
    pub why: String,
    /// Whether actions like it may be allowed for the rest of the conversation.
    pub can_always: bool,
    /// The engine's structured card of it, where there is one, taken before it was asked about.
    pub review: Option<rustgis_engine::policy::Review>,
    /// Which approval this is: [`decide`] answers it only while it is still the one waiting.
    pub asked: rustgis_assistant::Asking,
}

/// The action waiting for approval, if one is.
pub fn pending(app: &RustGisApp) -> Option<Approval> {
    let agent = app.assistant.agent.as_ref()?;
    let asked = agent.asking()?;
    let (what, why, can_always) = agent.pending(&app.session)?;
    Some(Approval { what, why, can_always, review: agent.pending_review().cloned(), asked })
}

/// Answers the approval `asked` ([`Approval::asked`]): runs its action, or declines it. With
/// `always`, actions like it run without asking for the rest of the conversation, where
/// [`Approval::can_always`] says so. An approval no longer waiting (answered already, stopped, or
/// followed by another) is answered by nothing, and a notice says so.
pub fn decide(app: &mut RustGisApp, asked: &rustgis_assistant::Asking, allow: bool, always: bool, ctx: &egui::Context) {
    match with_agent(app, |a, s| a.decide(asked, allow, always, s)) {
        Some(Some(step)) => follow(app, step, ctx),
        Some(None) => app.session.notify(tl!("That approval was no longer waiting, so nothing was run or declined."), false),
        None => {}
    }
}

/// Stops the run: the request out is forgotten, calls not yet run are skipped, and a message
/// waiting for the key stays in the box unsent.
pub fn stop(app: &mut RustGisApp) {
    if let Some(a) = app.assistant.agent.as_mut() {
        a.stop();
    }
    drop_geolibre_runs(app);
    app.assistant.always = false;
    drop_request(&mut app.assistant);
    app.assistant.hold();
}

/// Whether the run paused and [`resume`] goes on with it.
pub fn can_continue(app: &RustGisApp) -> bool {
    app.assistant.agent.as_ref().is_some_and(Agent::can_continue) && !key_loading(app)
}

/// Goes on with a paused run. With `never`, the provider's runs no longer pause by their steps,
/// which is remembered. A message being written stays in the box.
pub fn resume(app: &mut RustGisApp, never: bool, ctx: &egui::Context) {
    if !can_continue(app) {
        return;
    }
    if never && let Some(agent) = app.assistant.agent.as_mut() {
        agent.config.pause = provider::Pause::Never;
        let name = pause_pref(&agent.config.provider);
        save_pref(app, &name, &provider::Pause::Never.to_pref());
    }
    if let Some(step) = with_agent(app, |a, s| a.resume(s)) {
        follow(app, step, ctx);
    }
}

/// The steps after which the provider's runs pause, as the user changes it in a settings form;
/// `None` for never. Called on an edit, not each time the form is drawn. The choice is kept as
/// made, even where it matches the default: only Default goes back to pausing by billing.
pub fn pause_choice(cfg: &mut Config, after: Option<u32>) {
    cfg.pause = after.map_or(provider::Pause::Never, provider::Pause::After);
}

/// Puts a message that isn't being sent into the input box: as the draft when the box is empty
/// or already holds it, above newer typing otherwise. A message of pictures alone adds no line.
pub(crate) fn to_box(state: &mut AssistantState, text: &str) {
    let (text, draft) = (text.trim(), state.input.trim());
    if text.is_empty() || draft == text {
        return;
    }
    state.input = if draft.is_empty() { text.to_string() } else { format!("{text}\n{}", state.input) };
}

/// Forgets the conversation, and ends the agent threads it started. A message still waiting to
/// be sent ([`AssistantState::sending_when_ready`]) isn't sent into the new one: it stays in the
/// box.
pub fn new_conversation(app: &mut RustGisApp) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        app.connect.view = false;
    }
    if let Some(a) = app.assistant.agent.as_mut() {
        a.clear();
    }
    drop_geolibre_runs(app);
    app.assistant.reply_undos.clear();
    app.assistant.always = false;
    app.assistant.hold();
    drop_request(&mut app.assistant);
    end_threads(app);
}

/// Summarises the conversation so far, so a long one stays within the model's context. Does
/// nothing while the assistant is busy.
pub fn compact(app: &mut RustGisApp, ctx: &egui::Context) {
    if app.assistant.busy() {
        return;
    }
    if let Some(step) = with_agent(app, |a, _| a.compact()) {
        follow(app, step, ctx);
    }
}

/// Whether the provider's key or sign-in is still being read, which requests wait for. Only an
/// initial keychain read delays them; a known legacy key works during migration.
pub fn key_loading(app: &RustGisApp) -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    {
        app.assistant.agent.as_ref().is_some_and(|a| reading(app, &a.config.provider))
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = app;
        false
    }
}

/// Folds the settings' AI provider section away, or opens it, and remembers which. Like opening
/// or closing the settings, the choice wins over the default still waiting for the key.
pub(crate) fn fold_provider(app: &mut RustGisApp, closed: bool) {
    app.assistant.provider_closed = closed;
    #[cfg(not(target_arch = "wasm32"))]
    {
        app.assistant.settings_pending = None;
    }
    save_pref(app, "assistant_provider_closed", if closed { "on" } else { "" });
}

/// Puts another provider into the settings being edited (`cfg`, which [`apply_settings`] then
/// takes), and drops what was read for the one before.
pub fn choose_provider(app: &mut RustGisApp, cfg: &mut Config, id: &str, ctx: &egui::Context) {
    #[cfg(not(target_arch = "wasm32"))]
    if app.assistant.login.take().is_some() {
        app.session.notify(tl!("Sign-in cancelled."), false);
    }
    // Switching providers is also a focus change: save the previous key first.
    if app.assistant.unsaved {
        save_config(app, cfg, ctx);
    }
    *cfg = load_config(app, id, ctx);
    say_unread_pause(app, id);
    app.assistant.models_slot = None;
    app.assistant.models.clear();
    app.assistant.catalog.clear();
    app.assistant.models_error = None;
    app.assistant.login_error = None;
    #[cfg(not(target_arch = "wasm32"))]
    if cfg.login() {
        read_sign_in(app, None, ctx);
    }
}

/// Says that the effort chosen isn't sent, because the model doesn't list it, and which is, as
/// the command line says it. Nothing when it is sent.
fn say_dropped_effort(app: &mut RustGisApp, cfg: &Config) {
    if cfg.effort_dropped() {
        let text = crate::i18n::fmt(
            "The effort {effort} isn't offered for {model}; {used} is used.",
            &[("effort", cfg.effort.trim()), ("model", &cfg.model), ("used", cfg.effort_sent())],
        );
        app.session.notify(text, false);
    }
}

/// Applies what a settings form made of the provider's settings and of "Remember the key"; `before`
/// is what the form started from. Nothing changes when they are the same.
pub fn apply_settings(app: &mut RustGisApp, mut cfg: Config, before: (Config, bool), ctx: &egui::Context) {
    if cfg.login() {
        provider::use_catalog(&mut cfg, &app.assistant.catalog, true);
    }
    if (cfg.clone(), app.assistant.remember_key) == before {
        return;
    }
    // Another model, or another level, that leaves the one chosen unsent is said, and so is
    // another level used in its place.
    let changed = cfg.model != before.0.model || cfg.effort != before.0.effort;
    if changed && (!before.0.effort_dropped() || before.0.effort_sent() != cfg.effort_sent()) {
        say_dropped_effort(app, &cfg);
    }
    if app.assistant.remember_key != before.1 {
        save_pref(app, provider::REMEMBER_KEY_PREF, provider::remember_key_value(app.assistant.remember_key));
    }
    #[cfg(not(target_arch = "wasm32"))]
    if !cfg.login() {
        let key_changed = cfg.provider == before.0.provider && cfg.key != before.0.key;
        let enabling = app.assistant.remember_key && !before.1;
        let legacy = pref(app, &format!("assistant_key_{}", cfg.provider));
        let reading = enabling && !key_changed && app.assistant.keys.enable(&cfg.provider, legacy, app.services.secrets.clone(), ctx);
        if key_changed || (app.assistant.remember_key != before.1 && !reading) {
            app.assistant.keys.edit(&cfg.provider, &cfg.key);
            // Forget immediately on an explicit clear/opt-out, even while the key field has focus.
            let opted_out = !app.assistant.remember_key && before.1;
            if opted_out || (key_changed && cfg.key.trim().is_empty()) {
                save_config(app, &cfg, ctx);
            }
        }
    }
    #[cfg(target_arch = "wasm32")]
    let _ = ctx;
    app.assistant.unsaved = true;
    apply_config(app, cfg);
}

/// The saved ChatGPT accounts, read once and again after a sign-in, sign-out or selection.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn accounts(app: &mut RustGisApp) -> Vec<chatgpt::Credentials> {
    if app.assistant.accounts.is_none() {
        app.assistant.accounts = Some(saved_accounts(app));
    }
    app.assistant.accounts.clone().unwrap_or_default()
}

/// Selects a saved account for the settings being edited, and asks for its models.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn choose_account(app: &mut RustGisApp, cfg: &mut Config, account: &chatgpt::Credentials, ctx: &egui::Context) {
    app.assistant.accounts = None;
    app.assistant.duplicate = false;
    // A read begun before this choice must not undo it.
    app.assistant.sign_in_read = None;
    match chatgpt::select(&account.client_id, &account.subject) {
        Ok(c) => {
            cfg.sign_in(&c);
            if !c.plan_allowed() {
                cfg.key.clear();
            }
            app.assistant.account = Some(c.account());
            app.assistant.models.clear();
            app.assistant.catalog.clear();
            app.assistant.models_slot = None;
            app.assistant.models_error = None;
            app.assistant.login_error = None;
            if !cfg.key.is_empty() {
                list_models(app, cfg, ctx);
            }
        }
        Err(e) => app.assistant.login_error = Some(e.auth_context()),
    }
}

/// Signs a saved account out and forgets it on this computer, with its saved sign-in.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn remove_account(app: &mut RustGisApp, cfg: &mut Config, client_id: &str, subject: &str, ctx: &egui::Context) {
    match chatgpt::remove(client_id, subject) {
        Ok(revocation) => {
            revoke_later(app, revocation, ctx);
            forget_sign_in(app, cfg);
            cfg.client_id.clear();
            cfg.account.clear();
            cfg.session.clear();
        }
        Err(e) => app.assistant.login_error = Some(e.auth_context()),
    }
}

/// Signs the selected account out; `false` when that failed, which the settings then say.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn sign_out(app: &mut RustGisApp, cfg: &mut Config, ctx: &egui::Context) -> bool {
    match chatgpt::sign_out_selected(&cfg.binding()) {
        Ok(out) => {
            revoke_later(app, out.revocation, ctx);
            forget_sign_in(app, cfg);
            if out.unrevoked.is_some() {
                app.assistant.login_error = Some(
                    tl!("Signed out on this computer, but the system keychain couldn't be read, so OpenAI wasn't asked to end the session. You can disconnect RustGIS in ChatGPT's settings.")
                        .into(),
                );
            }
            true
        }
        Err(e) => {
            app.assistant.login_error = Some(e.auth_context());
            false
        }
    }
}

/// Revokes a signed-out session at OpenAI: network I/O, off the frame.
#[cfg(not(target_arch = "wasm32"))]
fn revoke_later(app: &mut RustGisApp, revocation: Option<chatgpt::Revocation>, ctx: &egui::Context) {
    let Some(r) = revocation else { return };
    let slot: Slot<Result<(), rustgis_assistant::Error>> = Slot::default();
    let (out, ctx) = (slot.clone(), ctx.clone());
    crate::work_off_frame("rustgis-chatgpt-revoke", &slot, move || {
        let result = chatgpt::revoke(&r);
        if let Ok(mut s) = out.lock() {
            *s = Some(result);
        }
        ctx.request_repaint();
    });
    app.assistant.signouts.push(slot);
}

/// After signing out or removing the account: no tokens, no catalog, and nothing waiting to be
/// sent with them (a message waiting stays in the input box, unsent).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn forget_sign_in(app: &mut RustGisApp, cfg: &mut Config) {
    app.assistant.sign_in_read = None;
    app.assistant.models_slot = None;
    app.assistant.catalog_pending = false;
    app.assistant.hold();
    cfg.key.clear();
    app.assistant.account = None;
    app.assistant.models.clear();
    app.assistant.catalog.clear();
    app.assistant.welcome = false;
    app.assistant.accounts = None;
}

/// Starts a ChatGPT sign-in in the browser: for the account chosen in `cfg`, or with `another`,
/// for a new one.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn start_login(app: &mut RustGisApp, cfg: &mut Config, another: bool) {
    app.assistant.sign_in_read = None;
    if !another && !cfg.client_id.is_empty() {
        match chatgpt::select(&cfg.client_id, &cfg.account) {
            Ok(c) => cfg.sign_in(&c),
            Err(e) => {
                app.assistant.login_error = Some(e.auth_context());
                return;
            }
        }
    }
    match chatgpt::login(another) {
        Ok(login) => {
            app.ui.open_url = Some(login.browser_url.clone());
            app.assistant.login = Some(login);
            app.assistant.login_error = None;
        }
        Err(e) => app.assistant.login_error = Some(e),
    }
}

/// A peer's project cannot inherit a pending approval, provider reply or queued user action.
pub(crate) fn peer_replaced(app: &mut RustGisApp) {
    sync_reply_history(app);
    if let Some(agent) = &mut app.assistant.agent {
        agent.project_replaced();
    }
    drop_geolibre_runs(app);
    app.assistant.inflight = None;
    app.assistant.chunks = None;
    // Not sent into the peer's project: it stays in the box.
    app.assistant.hold();
    app.assistant.always = false;
}

#[cfg(test)]
#[test]
fn bedrock_partial_refresh_keeps_choices_and_clears_the_notice_on_success() {
    let mut app = RustGisApp::with_sample();
    let cfg = Config::from_env("bedrock");
    app.assistant.agent = Some(Agent::new(cfg, &app.session));
    app.assistant.loaded = true;
    let ctx = egui::Context::default();
    for partial in [true, false] {
        let slot: Reply = Slot::default();
        let catalog = serde_json::json!({"data":[{"id":"direct"}],"profilesIncomplete":partial});
        *slot.lock().unwrap() = Some(Ok(HttpResponse { status: 200, headers: vec![], body: catalog.to_string().into_bytes() }));
        app.assistant.models_slot = Some(slot);
        poll(&mut app, &ctx);
        assert_eq!(app.assistant.models, ["direct"]);
        assert_eq!(app.assistant.models_error.is_some(), partial);
    }
}

#[cfg(test)]
mod reply_undo_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn assistant_session_queues_a_vector_area_for_the_app() {
        let mut app = RustGisApp::with_sample();
        let p = json!({"url": "http://127.0.0.1:1/roads.fgb", "bbox": [1, 2, 3, 4], "where": "kind = 2"});
        // The Assistant runs commands directly on the app's session.
        let result = app.session.run("layer.addUrl", &p).unwrap();
        assert_eq!(result["pending"], true);
        let request = app.session.take_url_requests().pop().unwrap();
        assert_eq!(request.params()["bbox"], p["bbox"]);
        assert_eq!(request.params()["where"], p["where"]);
        app.ws.recording = Some(Vec::new());
        let result = app.run("layer.addUrl", p).unwrap();
        assert_eq!(result["pending"], true);
        assert!(app.ws.recording.as_ref().unwrap().is_empty());
    }

    #[test]
    fn assistant_reply_undo_is_disabled_after_a_pending_add_url() {
        let mut app = RustGisApp::with_sample();
        let mut agent = Agent::new(Config::from_env("custom"), &app.session);
        agent.transcript.push(Entry::Assistant("Renaming Cities and requesting a download.".into()));
        let before = app.session.history_position();
        app.run("layer.rename", json!({"layer": "Cities", "name": "Test cities"})).unwrap();
        let result = app.session.run_leaving_downloads("layer.addUrl", &json!({"url": "https://example.org/cities.geojson"})).unwrap();
        assert_eq!(result["pending"], true);
        remember_reply_edits(&mut app, &agent, before, result["pending"] == true);

        let reply = app.assistant.reply_undos.get(&0).unwrap();
        assert_eq!(reply_undo_steps(&app, reply), Err("A pending action from this reply can change the project later. Use Undo History."));
    }

    #[test]
    fn assistant_reply_interruption_requires_a_change_that_stays() {
        for undo_user_edit in [true, false] {
            let mut app = RustGisApp::with_sample();
            let mut agent = Agent::new(Config::from_env("custom"), &app.session);
            agent.transcript.push(Entry::Assistant("Renaming layers.".into()));
            let before = app.session.history_position();
            app.run("layer.rename", json!({"layer": "Cities", "name": "Test cities"})).unwrap();
            remember_reply_edits(&mut app, &agent, before, false);

            app.run("layer.rename", json!({"layer": "Rivers", "name": "User rivers"})).unwrap();
            if undo_user_edit {
                app.run("edit.undo", json!({})).unwrap();
            }
            let before_second = app.session.history_position();
            app.run("layer.rename", json!({"layer": "Countries", "name": "Test countries"})).unwrap();
            remember_reply_edits(&mut app, &agent, before_second, false);

            let reply = app.assistant.reply_undos.get(&0).unwrap();
            if undo_user_edit {
                assert_eq!(reply_undo_steps(&app, reply), Ok(2));
            } else {
                assert_eq!(reply_undo_steps(&app, reply), Err("Other changes or history moves interrupted this reply."));
            }
        }
    }
}

#[cfg(test)]
mod point_read_tests {
    use super::*;

    #[test]
    fn identify_pending_point_read_uses_bounded_polling() {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        app.assistant.point_read = Some((0, crate::Slot::default(), rustgis_engine::analysis::control::Control::stoppable()));
        let ctx = egui::Context::default();
        let mut delay = std::time::Duration::ZERO;
        for _ in 0..3 {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| poll(&mut app, ui.ctx()));
            output.textures_delta.clear();
            delay = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        }
        assert!(delay >= std::time::Duration::from_millis(50) && delay <= std::time::Duration::from_millis(100), "{delay:?}");
    }
}

#[cfg(test)]
mod access_key_tests {
    /// Recovery from malformed preferences starts these at Ask, so it must know every one.
    #[test]
    fn recovered_preferences_name_every_access_level() {
        let keys = rustgis_engine::prefs::ACCESS_KEYS;
        for key in [super::ACCESS_PREF, crate::connectui::ACCESS_PREF, super::AGENT_WINDOWS_ACCESS] {
            assert!(keys.contains(&key), "{key}");
        }
    }
}
