//! "Connect my agent" (desktop), a view of the AI Assistant pane for using an agent the user
//! already has. Clicking "Let your Agents Control RustGIS" turns on the MCP relay
//! ([`rustgis_assistant::relay`]): AI agents on this computer that connect (Claude Code, Codex,
//! Cursor…) work on the open map using the access level the user chose. While the
//! relay runs, the view shows who is connected, tests the connection and gives what an agent needs
//! to connect. The choice is remembered: the relay starts with the app. An empty conversation
//! offers the view once when an agent is installed here; nothing is turned on for the user.

use std::path::{Path, PathBuf};
use std::time::Duration;

use egui::RichText;
use rustgis_assistant::AssistantAccess;
use rustgis_engine::policy::NoProjectFolder;
use serde_json::{Value, json};

use crate::agentthreads::{self, CLI_NAME};
use crate::assistant::{pref, save_pref};
use crate::theme::{Tokens, semibold};
use crate::{RustGisApp, Slot};

/// The preference that remembers the choice.
pub const PREF: &str = "agents_control";
pub(crate) const ACCESS_PREF: &str = "connected_agent_access";

/// The preference that remembers that the offer to connect an agent was answered.
const OFFER_PREF: &str = "agents_offer";

/// The connection test's message: MCP's ping, which every connection may send and which changes
/// nothing.
const PING: &str = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;

/// How long a connection test waits for `rustgis-cli` to answer and end.
const TEST_WAIT: Duration = Duration::from_secs(15);

/// A connection test: the port of the relay it asks, and how it went once it has.
struct Test {
    port: u16,
    /// Its answer was scrolled into view.
    seen: bool,
    outcome: Slot<Result<(), String>>,
}

#[derive(Default)]
pub struct ConnectState {
    /// The choice, once read from the preferences.
    pub(crate) on: Option<bool>,
    /// The relay was started for a remembered choice (once, at launch).
    resumed: bool,
    /// Why the relay couldn't start, when it couldn't.
    error: Option<String>,
    /// The folder the file bridge uses instead of the relay's private one (tests).
    #[cfg(test)]
    bridge_dir: Option<std::path::PathBuf>,
    access: Option<AssistantAccess>,
    /// The assistant pane shows the view.
    pub(crate) view: bool,
    /// The view shows its detailed instructions.
    pub(crate) detailed: bool,
    /// The connection test under way or last made.
    test: Option<Test>,
    /// The agents installed here, by name, looked for once, for the offer.
    pub(crate) detected: Option<Vec<&'static str>>,
    /// The answer to the offer, read from preferences on first use.
    offer_answered: Option<bool>,
}

/// Whether the user lets agents control RustGIS.
pub fn enabled(app: &RustGisApp) -> bool {
    app.connect.on.unwrap_or_else(|| app.services.load_pref.as_ref().and_then(|l| l(PREF)).as_deref() == Some("on"))
}

/// Lets agents in on a free port and shows their page, or its detailed instructions.
#[cfg(all(test, target_os = "linux"))]
#[expect(clippy::expect_used, reason = "a test without its relay fails there")]
pub(crate) fn page_fixture(app: &mut RustGisApp, detailed: bool) {
    // First, as loading the provider picks the page.
    crate::assistant::ensure_loaded(app, &egui::Context::default());
    app.run("ui.mcpRelay", json!({"port": 0})).expect("the relay starts on a free port");
    app.connect.view = true;
    app.connect.detailed = detailed;
}

/// Whether agents were let in and couldn't be: their page says why.
pub(crate) fn failed(app: &RustGisApp) -> bool {
    app.relay.is_none() && app.connect.error.is_some()
}

/// Connected agents and the file bridge have one choice; agent windows have their own.
pub fn access(app: &RustGisApp) -> AssistantAccess {
    app.connect.access.unwrap_or_else(|| crate::assistant::outside_access(app, ACCESS_PREF))
}

/// A relay started for an agent window or by itself defaults to Ask.
pub(crate) fn relay_access(app: &RustGisApp) -> AssistantAccess {
    if enabled(app) { access(app) } else { AssistantAccess::Ask }
}

/// At launch, starts the relay when the user had agents turned on.
pub fn resume(app: &mut RustGisApp) {
    // Read only once, and only said when agents are on (`resume_with` returns early otherwise).
    if app.connect.resumed {
        return;
    }
    let port = rustgis_assistant::relay::default_port();
    resume_with(app, port);
}

/// [`resume`] on a given port (tests, with a port of their own).
#[cfg(test)]
fn resume_on(app: &mut RustGisApp, port: u16) {
    resume_with(app, Ok(port));
}

/// [`resume`] on `port`, or with why there is none (a `RUSTGIS_MCP_PORT` that isn't a port).
fn resume_with(app: &mut RustGisApp, port: Result<u16, String>) {
    if std::mem::replace(&mut app.connect.resumed, true) {
        return;
    }
    let on = enabled(app);
    app.connect.on = Some(on);
    if !on {
        return;
    }
    let bridge = start_bridge(app);
    // A RUSTGIS_MCP_PORT that isn't a port fails the relay as a busy port would.
    let relay = match port {
        _ if app.relay.is_some() => Ok(()),
        Ok(port) => app.run("ui.mcpRelay", json!({"port": port})).map(|_| ()),
        Err(e) => Err(e),
    };
    started(app, relay, bridge);
    if let Some(relay) = &app.relay {
        relay.set_connected_access(access(app));
    }
    start_http(app);
}

/// Starts MCP over HTTP beside the relay ([`rustgis_assistant::relay::Relay::serve_http`]) for
/// clients that speak HTTP, while agents are on. Says why when it can't; the relay works without.
fn start_http(app: &mut RustGisApp) {
    let Some(relay) = app.relay.clone() else { return };
    if relay.http_port().is_some() {
        return;
    }
    match relay.serve_http(rustgis_assistant::relay::default_http_port()) {
        Ok(port) => {
            let text = crate::i18n::fmt("MCP over HTTP on 127.0.0.1:{port}", &[("port", &port.to_string())]);
            app.session.notify(text, false);
        }
        Err(e) => {
            // Kept in the settings section too, not only a passing notice.
            let said = crate::i18n::fmt("MCP over HTTP couldn't start: {error}", &[("error", &e)]);
            app.session.notify(said.clone(), true);
            // Beside the relay's own error, if it had one.
            app.connect.error = Some(match app.connect.error.take() {
                Some(before) => format!("{before}\n{said}"),
                None => said,
            });
        }
    }
}

/// Says how starting agents went, once: the relay's failure (with the bridge's, when both
/// failed), or the bridge's alone when only it failed.
fn started(app: &mut RustGisApp, relay: Result<(), String>, bridge: Result<(), String>) {
    match (relay, bridge) {
        (Ok(()), Ok(())) => {}
        (Ok(()), Err(e)) => app.session.notify(crate::i18n::fmt("The file bridge couldn't start: {error}", &[("error", &e)]), true),
        (Err(e), bridge) => relay_failed(app, e, bridge),
    }
}

/// The relay couldn't start (its port is taken, say). With the file bridge running, agents stay
/// on and can use it; without, the choice goes back off.
fn relay_failed(app: &mut RustGisApp, error: String, bridge: Result<(), String>) {
    let said = match bridge {
        Ok(()) => crate::i18n::fmt("MCP relay couldn't start ({error}); agents can still use the file bridge", &[("error", &error)]),
        Err(why) => {
            app.connect.on = Some(false);
            if let Some(save) = &app.services.save_pref {
                save(PREF, "off");
            }
            crate::i18n::fmt("{error}; the file bridge couldn't start either: {why}", &[("error", &error), ("why", &why)])
        }
    };
    app.session.notify(said.clone(), true);
    app.connect.error = Some(said);
}

/// Starts the file bridge ([`rustgis_assistant::filebridge`]) unless it runs already: agents
/// turned on may use files and the network through it, as through the relay.
fn start_bridge(app: &mut RustGisApp) -> Result<(), String> {
    if app.file_bridge.is_some() {
        return Ok(());
    }
    // Tests never touch the real folder (a running RustGIS holds its lock): one of their own, or none.
    #[cfg(test)]
    let started = match app.connect.bridge_dir.clone() {
        Some(dir) => rustgis_assistant::filebridge::FileBridge::start_in(dir),
        None => Err("no file bridge folder in this test".to_string()),
    };
    #[cfg(not(test))]
    let started = rustgis_assistant::filebridge::FileBridge::start();
    let bridge = started?;
    bridge.set_access(access(app));
    // What scripts do to the user's project is kept, as agents' calls are.
    bridge.set_audit_dir(rustgis_assistant::audit::dir());
    app.file_bridge = Some(bridge);
    Ok(())
}

/// Every explicit stop, including the status bar/command, also withdraws remembered consent.
pub(crate) fn stopped(app: &mut RustGisApp) {
    let changed = app.connect.on != Some(false);
    app.connect.on = Some(false);
    app.connect.error = None;
    app.connect.test = None;
    // Full access ends with the agents it was given to: turned on again, they start at the
    // remembered level.
    app.connect.access = None;
    if let Some(bridge) = app.file_bridge.take() {
        bridge.stop();
    }
    if changed && let Some(save) = &app.services.save_pref {
        save(PREF, "off");
    }
}

/// PowerShell treats typographic single quotes as verbatim string delimiters and typographic
/// double quotes as expandable string delimiters.
#[cfg(any(windows, test))]
const PS_SINGLE_QUOTES: [char; 5] = ['\'', '\u{2018}', '\u{2019}', '\u{201A}', '\u{201B}'];
#[cfg(any(windows, test))]
const PS_DOUBLE_QUOTES: [char; 4] = ['"', '\u{201C}', '\u{201D}', '\u{201E}'];

/// Literal argument syntax for Windows PowerShell (and Git Bash when safe double quotes apply).
#[cfg(any(windows, test))]
fn shell_arg_windows(text: &str) -> String {
    // An agent on Windows may run the line in Git Bash, where '' is lost: double quotes keep an
    // apostrophe (ASCII or typographic) in both shells, unless something else in the path means
    // more in them.
    if text.contains(PS_SINGLE_QUOTES)
        && !text.contains(['$', '`'])
        && !text.contains(PS_DOUBLE_QUOTES)
        && !text.contains("\\\\")
        && !text.ends_with('\\')
    {
        return format!("\"{text}\"");
    }
    let mut escaped = String::with_capacity(text.len() + 2);
    escaped.push('\'');
    for ch in text.chars() {
        if PS_SINGLE_QUOTES.contains(&ch) {
            escaped.push(ch);
        }
        escaped.push(ch);
    }
    escaped.push('\'');
    escaped
}

/// Literal argument syntax for the shell named beside the copyable command.
fn shell_arg(text: &str) -> String {
    #[cfg(windows)]
    {
        shell_arg_windows(text)
    }
    #[cfg(not(windows))]
    {
        let escaped = text.replace('\'', "'\\''");
        format!("'{escaped}'")
    }
}

/// A saved agent must launch the AppImage again, never a file from its temporary mount.
/// The connection test still uses the running app's sibling.
fn cli() -> String {
    let exe = std::env::current_exe().ok();
    #[cfg(target_os = "linux")]
    {
        cli_with(std::env::var_os("RUSTGIS_APPIMAGE").as_deref(), exe.as_deref())
    }
    #[cfg(not(target_os = "linux"))]
    {
        installed_cli(exe.as_deref()).map_or_else(|| CLI_NAME.to_string(), |p| p.display().to_string())
    }
}

#[cfg(target_os = "linux")]
fn cli_with(appimage: Option<&std::ffi::OsStr>, app_exe: Option<&Path>) -> String {
    if let Some(image) = appimage {
        return appimage_command(Path::new(image)).to_owned();
    }
    installed_cli(app_exe).map_or_else(|| CLI_NAME.to_string(), |p| p.display().to_string())
}

#[cfg(target_os = "linux")]
fn appimage_command(image: &Path) -> &str {
    image.to_str().filter(|_| image.is_absolute()).unwrap_or(CLI_NAME)
}

/// Checks the app's sibling and the fixed macOS installation paths. Only the copied instructions
/// can fall back to a program name.
pub(crate) fn installed_cli(app_exe: Option<&Path>) -> Option<PathBuf> {
    let beside = app_exe.and_then(agentthreads::cli_beside);
    #[cfg(target_os = "macos")]
    let beside = beside.or_else(|| {
        let brew = if cfg!(target_arch = "aarch64") { "/opt/homebrew" } else { "/usr/local" };
        macos_cli(std::env::home_dir().as_deref(), Path::new(brew))
    });
    beside
}

#[cfg(any(target_os = "macos", all(test, unix)))]
fn macos_cli(home: Option<&Path>, brew_prefix: &Path) -> Option<PathBuf> {
    // The standalone archive install and Homebrew's version-independent formula path.
    let manual = home.filter(|path| path.is_absolute()).map(|home| home.join(".local/bin/rustgis-cli"));
    let brew = brew_prefix.join("opt/rustgis-cli/bin/rustgis-cli");
    manual.into_iter().chain([brew]).find(|path| path.is_file())
}

/// A line to copy: shown in monospace, with a Copy button.
fn copyable(ui: &mut egui::Ui, text: &str, name: &str) {
    // The button first, at the right, so long text wraps in the room left instead of pushing it out.
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
        if ui.small_button(tl!("Copy")).accessible_name(name).clicked() {
            ui.ctx().copy_text(text.to_string());
        }
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
            ui.add(egui::Label::new(RichText::new(text).monospace().size(11.5)).wrap());
        });
    });
}

/// Shows the view in the assistant pane (opening the pane is the caller's).
/// Settings open under it close, so Back to the conversation shows the conversation, not them,
/// except the page of an AI being set up; a startup key read still running doesn't open them under it as it ends (`poll_keys`).
pub(crate) fn open_view(app: &mut RustGisApp) {
    if !crate::assistantstart::setting_up(app) {
        crate::assistantstart::left_settings(app);
        app.assistant.settings = false;
    }
    app.connect.detailed = false;
    app.connect.view = true;
}

/// The pane's way into the view where it has no AI menu, with whether agents can connect or are.
pub(crate) fn entry(app: &mut RustGisApp, ui: &mut egui::Ui, t: &Tokens) {
    ui.horizontal(|ui| {
        let hint = tl!("Use Claude Code, Codex or another agent you already have on this map");
        let button = egui::Button::new(RichText::new(tl!("Connect my agent")).small()).selected(app.connect.view);
        if ui.add(button).on_hover_text(hint).clicked() {
            app.connect.view = !app.connect.view;
            app.connect.detailed = false;
        }
        let said = match &app.relay {
            Some(relay) => match relay.attached_clients() {
                0 => Some(tl!("MCP relay on").to_string()),
                n => Some(crate::i18n::fmt("{n} connected", &[("n", &n.to_string())])),
            },
            None => app.file_bridge.is_some().then(|| tl!("File bridge only").to_string()),
        };
        if let Some(said) = said {
            ui.add(egui::Label::new(RichText::new(said).small().color(t.text_dim)).truncate());
        }
    });
}

/// The agents installed on this computer, by name: those the assistant could start, and those
/// whose ACP adapter would need Node.js (connecting over MCP needs neither).
fn installed_agents() -> Vec<&'static str> {
    let (ready, need_node) = rustgis_assistant::acp::installed();
    rustgis_assistant::acp::AGENTS
        .iter()
        .filter(|a| ready.iter().any(|(r, _)| r.id == a.id) || need_node.iter().any(|n| n.id == a.id))
        .map(|a| a.label)
        .collect()
}

/// Records that the offer was answered, so it isn't made again.
fn answer_offer(app: &mut RustGisApp) {
    app.connect.offer_answered = Some(true);
    save_pref(app, OFFER_PREF, "answered");
}

/// In an empty conversation: when an agent is installed here, offers to connect it alongside the
/// built-in assistant, until that is answered. Never once agents can already connect.
pub(crate) fn offer(app: &mut RustGisApp, ui: &mut egui::Ui, t: &Tokens) {
    // The Assistant's own menu offers the agents it can chat with.
    if enabled(app) || app.relay.is_some() || crate::agentthreads::offers_agents(app) {
        return;
    }
    let answered = app.connect.offer_answered.unwrap_or_else(|| pref(app, OFFER_PREF).is_some());
    app.connect.offer_answered = Some(answered);
    if answered {
        return;
    }
    let names = app.connect.detected.get_or_insert_with(installed_agents);
    if names.is_empty() {
        return;
    }
    let names = names.join(", ");
    egui::Frame::group(ui.style()).show(ui, |ui| {
        let said = crate::i18n::fmt(
            "Found on this computer: {names}. You can connect one to work on this map with its own sign-in, alongside the assistant here.",
            &[("names", &names)],
        );
        ui.label(RichText::new(said).small().color(t.text));
        ui.horizontal_wrapped(|ui| {
            if ui.button(tl!("Show how to connect")).clicked() {
                answer_offer(app);
                open_view(app);
            }
            if ui.button(tl!("Not now")).clicked() {
                answer_offer(app);
            }
        });
    });
    ui.add_space(8.0);
}

/// The view: whether an agent is connected, then letting agents in, setting one up and restarting
/// it, in three steps, or, once one has called, the setup folded.
pub(crate) fn view(app: &mut RustGisApp, ui: &mut egui::Ui, t: &Tokens) {
    if app.connect.detailed {
        heading(ui, tl!("Detailed instructions"));
        instructions(app, ui, t);
        return;
    }
    heading(ui, tl!("Connect my agent"));
    // Also while the relay runs by the MCP Relay command alone.
    let Some(relay) = app.relay.clone() else {
        // One thing to do here: the yes. What follows it shows once it is given.
        if enabled(app) || app.connect.error.is_some() {
            switch(app, ui, t);
        } else {
            step(ui, t, "1", |ui| switch(app, ui, t));
        }
        if app.file_bridge.is_some() {
            ui.separator();
            detailed_row(app, ui, t);
        }
        return;
    };
    let attached = status(&relay, ui, t);
    ui.separator();
    // What changes as an agent works goes under the switch, which stays where it is: Turn Off and
    // Full access never trade places under the pointer.
    let called = attached > 0 || relay.last_action().is_some();
    step(ui, t, if called { "" } else { "1" }, |ui| {
        switch(app, ui, t);
        if called {
            connection_activity(ui, t, attached, relay.last_action());
        }
    });
    ui.separator();
    if called {
        ui.collapsing(tl!("Set up another agent"), |ui| setup_prompt(app, ui, t));
    } else {
        step(ui, t, "2", |ui| {
            ui.label(RichText::new(tl!("Set up your agent")).font(semibold(13.0)));
            setup_prompt(app, ui, t);
        });
        ui.separator();
        step(ui, t, "3", |ui| {
            ui.label(RichText::new(tl!("Restart your agent")).font(semibold(13.0)));
            ui.label(RichText::new(tl!("An agent connects when it starts, once RustGIS is added to it.")).small().color(t.text_dim));
            connection_activity(ui, t, 0, None);
        });
    }
    ui.separator();
    ui.collapsing(tl!("Not connecting?"), |ui| {
        check(app, ui, t);
    });
    ui.separator();
    detailed_row(app, ui, t);
}

/// A page's title.
pub(crate) fn heading(ui: &mut egui::Ui, title: &str) {
    ui.add(egui::Label::new(RichText::new(title).font(semibold(15.0))).wrap());
    ui.add_space(4.0);
}

/// The way to the detailed instructions, a page of their own.
fn detailed_row(app: &mut RustGisApp, ui: &mut egui::Ui, t: &Tokens) {
    if crate::assistantstart::way_on(ui, t, tl!("Detailed instructions")) {
        app.connect.detailed = true;
    }
}

/// A numbered step, its number in the margin, which stays when there is none.
fn step(ui: &mut egui::Ui, t: &Tokens, number: &str, add: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal_top(|ui| {
        let (r, _) = ui.allocate_exact_size(egui::vec2(20.0, 20.0), egui::Sense::hover());
        if !number.is_empty() {
            ui.painter().circle_filled(r.center(), 9.5, t.checked);
            ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, number, semibold(11.5), t.accent_text);
        }
        ui.vertical(add);
    });
}

/// Lets agents in, and remembers it.
fn turn_on(app: &mut RustGisApp) {
    app.connect.on = Some(true);
    app.connect.error = None;
    save_pref(app, PREF, "on");
    answer_offer(app);
    // The relay not started (the port is taken, say): with the file bridge agents stay on;
    // without, the box and the remembered choice go back off.
    let bridge = start_bridge(app);
    let relay = app.run("ui.mcpRelay", json!({})).map(|_| ());
    started(app, relay, bridge);
    if let Some(relay) = &app.relay {
        relay.set_connected_access(access(app));
    }
    start_http(app);
}

/// Lets programs with this app's token in until [`let_in_as`], unless they are already, and gives the
/// MCP over HTTP port: for the notebooks of a JupyterLab the user starts here. The remembered
/// choice stays as it is.
pub(crate) fn let_in_for_now(app: &mut RustGisApp) -> Result<u16, String> {
    if app.relay.is_none() {
        app.run("ui.mcpRelay", json!({}))?;
    }
    if app.connect.on != Some(true) {
        app.connect.on = Some(true);
        if let Some(relay) = &app.relay {
            relay.set_connected_access(access(app));
        }
    }
    start_http(app);
    app.relay.as_ref().and_then(|relay| relay.http_port()).ok_or_else(|| {
        let why = app.connect.error.clone().unwrap_or_else(|| tl!("its port didn't open").to_string());
        crate::i18n::fmt("JupyterLab's notebooks couldn't reach RustGIS: {error}", &[("error", &why)])
    })
}

/// Whether agents were in, and whether the relay and MCP over HTTP ran, before [`let_in_for_now`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Before {
    pub on: Option<bool>,
    pub relay: bool,
    pub http: bool,
}

pub(crate) fn who_is_in(app: &RustGisApp) -> Before {
    Before { on: app.connect.on, relay: app.relay.is_some(), http: app.relay.as_ref().is_some_and(|r| r.http_port().is_some()) }
}

/// Puts back who was let in before [`let_in_for_now`], and stops what it started of the relay and
/// MCP over HTTP, unless the user let agents in for good, or turned them off, since.
pub(crate) fn let_in_as(app: &mut RustGisApp, before: Before) {
    let kept = app.services.load_pref.as_ref().and_then(|load| load(PREF)).as_deref() == Some("on");
    // (With agents on before, a relay is what they were let in for, started or not.)
    if kept || app.connect.on != Some(true) || before.on == Some(true) {
        return;
    }
    app.connect.on = before.on;
    if let Some(relay) = &app.relay {
        relay.set_connected_access(relay_access(app));
        if !before.http {
            relay.stop_http();
        }
    }
    if !before.relay {
        // An agent's window may have come to use it meanwhile.
        crate::agentthreads::hand_relay_back(app);
    }
}

/// Agents can't connect here: why, what usually helps, and the way to try again.
fn not_started(app: &mut RustGisApp, ui: &mut egui::Ui, t: &Tokens, error: &str) {
    ui.add_space(4.0);
    ui.label(RichText::new(error).small().color(t.red));
    ui.label(RichText::new(tl!("Another RustGIS may be open. Close it, then try again.")).small());
    if !enabled(app) {
        // The remembered choice went off with it (`relay_failed`).
        ui.label(RichText::new(tl!("This is now off, also for next time.")).small());
    }
    if ui.button(tl!("Try again")).clicked() {
        turn_on(app);
    }
}

/// Stops letting agents in, and remembers it.
fn turn_off(app: &mut RustGisApp) {
    app.connect.on = Some(false);
    app.connect.error = None;
    save_pref(app, PREF, "off");
    if let Err(e) = app.run("ui.mcpRelay", json!({"stop": true})) {
        app.connect.error = Some(e);
    }
}

/// The user's yes to agents, a click of its own ("Let your Agents Control RustGIS") that says
/// what they may do; once given, that level to choose and the way to end it.
fn switch(app: &mut RustGisApp, ui: &mut egui::Ui, t: &Tokens) {
    let hint = tl!(
        "Connected agents and scripts sent through the file bridge can work on the open map. The choice is remembered across launches; Full access lasts until RustGIS closes."
    );
    if enabled(app) {
        // With the file bridge alone, agents can't connect: the message below says so.
        let said = if app.relay.is_some() { tl!("Agents can control RustGIS") } else { tl!("Let your Agents Control RustGIS") };
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
            if ui.button(tl!("Turn Off")).clicked() {
                turn_off(app);
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
                ui.add(egui::Label::new(RichText::new(said).font(semibold(13.0))).wrap()).on_hover_text(hint);
            });
        });
    }
    if let Some(e) = app.connect.error.clone() {
        if app.relay.is_some() {
            ui.label(RichText::new(e).small().color(t.red));
        } else {
            not_started(app, ui, t, &e);
            // Try again there is the same yes.
            if !enabled(app) {
                return;
            }
        }
    }
    if !enabled(app) {
        if crate::widgets::primary_button(ui, tl!("Let your Agents Control RustGIS"), true, egui::vec2(0.0, 28.0))
            .on_hover_text(hint)
            .clicked()
        {
            turn_on(app);
        }
        let keep = tl!(
            "Keep using Claude Code, Codex, Cursor or another agent in its own terminal or app, with its own sign-in. It works on the map open here with RustGIS's tools."
        );
        let beyond = tl!(
            "The agent's own shell, files and web access follow that agent's permissions. RustGIS controls only what it does through RustGIS."
        );
        for line in [keep, level_line(app), beyond] {
            ui.label(RichText::new(line).small().color(t.text_dim));
        }
        return;
    }
    let level = access(app);
    ui.label(tl!("Connected agent access"));
    if let Some(level) = crate::assistantstart::access_choice(ui, t, tl!("Connected agent access"), level) {
        app.connect.access = Some(level);
        crate::assistant::save_outside_access(app, ACCESS_PREF, level);
        if let Some(relay) = &app.relay {
            relay.set_connected_access(level);
        }
        if let Some(bridge) = &app.file_bridge {
            bridge.set_access(level);
        }
    }
    ui.label(RichText::new(level_line(app)).small().color(t.text_dim));
}

/// One line: what the level does with the project as it is saved now.
fn level_line(app: &mut RustGisApp) -> &'static str {
    match (access(app), crate::assistant::project_folder(app)) {
        (AssistantAccess::ProjectFolder, Err(NoProjectFolder::Unsaved)) => {
            tl!("Asks before opening or writing files until the project is saved.")
        }
        (AssistantAccess::ProjectFolder, Err(NoProjectFolder::TooBroad)) => {
            tl!("The project is saved in your home folder or above it, so agents ask, as at Ask.")
        }
        (level, _) => crate::assistantstart::access_line(level),
    }
}

/// Shows requests even when the Assistant pane is closed. Each answer goes to its own ingress.
pub(crate) fn approval_window(app: &RustGisApp, ctx: &egui::Context) {
    let pending = app.relay.as_ref().map(|relay| relay.connected_approvals()).unwrap_or_default();
    let bridge = app.file_bridge.as_ref().and_then(|bridge| bridge.pending());
    let waiting = pending.len() + usize::from(bridge.is_some());
    if let Some(p) = pending.first() {
        if let Some(allow) = show_approval(ctx, &app.session.registry, &p.reviews, waiting, egui::IdSalt::new(("relay", p.id)))
            && let Some(relay) = &app.relay
        {
            relay.decide_connected(p.id, allow);
        }
    } else if let Some((id, review)) = bridge
        // Keyed by the approval, so a press begun on one review can't land on its replacement.
        && let Some(allow) = show_approval(ctx, &app.session.registry, &[review], waiting, egui::IdSalt::new(("bridge", id)))
        && let Some(bridge) = &app.file_bridge
    {
        bridge.decide(id, allow);
        ctx.request_repaint();
    }
}

pub(crate) fn show_approval(
    ctx: &egui::Context,
    registry: &rustgis_engine::Registry,
    reviews: &[rustgis_engine::policy::Review],
    waiting: usize,
    key: egui::IdSalt,
) -> Option<bool> {
    egui::Window::new(tl!("Connected agent approval"))
        .id(egui::Id::unique("connected_agent_approval"))
        .collapsible(false)
        .default_width(420.0)
        .show(ctx, |ui| ui.push_id(key, |ui| crate::approvalcard::agent_request(ui, registry, reviews, waiting)).inner)
        .and_then(|window| window.inner.flatten())
}

/// How many agents are connected, said in one line whatever their names.
fn status(relay: &rustgis_assistant::relay::Relay, ui: &mut egui::Ui, t: &Tokens) -> usize {
    let names = relay.client_names();
    let n = relay.attached_clients().max(names.len());
    let said = if n == 0 {
        RichText::new(tl!("No agent is connected."))
    } else {
        let count = n.to_string();
        let connected = if names.is_empty() {
            crate::i18n::fmt("Connected agents: {n}", &[("n", &count)])
        } else {
            crate::i18n::fmt("Connected agents: {n} ({names})", &[("n", &count), ("names", &names.join(", "))])
        };
        RichText::new(connected).font(semibold(13.0)).color(t.green)
    };
    // Names cut short show whole under the pointer.
    ui.add(egui::Label::new(said).truncate());
    n
}

/// The last call, and the note on agents that don't stay connected.
fn connection_activity(ui: &mut egui::Ui, t: &Tokens, attached: usize, last: Option<rustgis_assistant::relay::Action>) {
    if let Some(last) = last.as_ref() {
        // The age counts while it is shown.
        ui.ctx().request_repaint_after(Duration::from_secs(1));
        let secs = last.at.elapsed().as_secs().to_string();
        let args = [("call", last.detail.as_str()), ("secs", secs.as_str())];
        let (text, colour) = if last.ok {
            (crate::i18n::fmt("Last agent call: {call} ({secs} s ago)", &args), t.text_dim)
        } else {
            (crate::i18n::fmt("Last agent call failed: {call} ({secs} s ago)", &args), t.red)
        };
        ui.label(RichText::new(text).small().color(colour));
    }
    if attached == 0 {
        ui.label(RichText::new(tl!("One that uses HTTP doesn't stay connected: only its calls show here.")).small().color(t.text_dim));
    }
}

/// Which side a problem is on: whether RustGIS answers `rustgis-cli`, as an agent would start it.
fn check(app: &mut RustGisApp, ui: &mut egui::Ui, t: &Tokens) {
    let Some(relay) = app.relay.clone() else { return };
    // A test of a relay since stopped or moved says nothing about this one.
    if app.connect.test.as_ref().is_some_and(|test| test.port != relay.port()) {
        app.connect.test = None;
    }
    let outcome = app.connect.test.as_ref().map(|test| test.outcome.lock().ok().and_then(|o| o.clone()));
    let testing = matches!(outcome, Some(None));
    let does = tl!("Starts rustgis-cli as your agent would and asks this app for an answer. It doesn't check the agent's own setup.");
    ui.label(RichText::new(tl!("Tests RustGIS's side of the connection, not your agent's.")).small().color(t.text_dim));
    let started = ui
        .horizontal(|ui| {
            let clicked = ui.add_enabled(!testing, egui::Button::new(tl!("Test RustGIS"))).on_hover_text(does).clicked();
            if clicked {
                start_test(app, relay, ui.ctx());
            }
            if testing {
                ui.spinner();
            }
            clicked
        })
        .inner;
    if started {
        // The answer read above is the test's before.
        return;
    }
    let Some(outcome) = outcome.flatten() else { return };
    let answer = ui.scope(|ui| match outcome {
        Ok(()) => {
            ui.label(RichText::new(tl!("Test passed: rustgis-cli reached this app.")).small().color(t.green));
            let next = tl!("If your agent still can't connect, restart it or set it up again.");
            ui.label(RichText::new(next).small().color(t.text_dim));
        }
        Err(e) => {
            crate::diagnosticlog::error_sentence(
                ui,
                &e,
                |error| crate::i18n::fmt("Test failed: {error}", &[("error", error)]),
                |text| text.small().color(t.red),
            );
        }
    });
    // Once: it arrives below what was clicked, often under the pane's edge.
    if let Some(test) = app.connect.test.as_mut()
        && !std::mem::replace(&mut test.seen, true)
    {
        answer.response.scroll_to_me(None);
    }
}

/// Tests the relay on `port` off the frame, as an agent would reach it: through `rustgis-cli`.
fn start_test(app: &mut RustGisApp, relay: rustgis_assistant::relay::Relay, ctx: &egui::Context) {
    let port = relay.port();
    let outcome: Slot<Result<(), String>> = Default::default();
    let (slot, ctx) = (outcome.clone(), ctx.clone());
    let spawned = std::thread::Builder::new().name("rustgis-connect-test".into()).spawn(move || {
        let went = ping_relay(std::env::current_exe().ok().as_deref(), &relay);
        if let Ok(mut slot) = slot.lock() {
            *slot = Some(went);
        }
        ctx.request_repaint();
    });
    if let Err(e) = spawned
        && let Ok(mut slot) = outcome.lock()
    {
        *slot = Some(Err(e.to_string()));
    }
    app.connect.test = Some(Test { port, seen: false, outcome });
}

/// Runs `program` with `args` (an MCP server on its standard input and output), sends it
/// [`PING`] and says whether the answer came back before it ended, within `wait`.
fn ping(program: &Path, args: &[String], wait: Duration) -> Result<(), String> {
    use std::io::Write;
    use std::process::Stdio;
    let mut command = std::process::Command::new(program);
    command.args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    // No console window flashing up on Windows.
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000);
    let failed = |e: std::io::Error| {
        crate::i18n::fmt("{program}: {error}", &[("program", &program.display().to_string()), ("error", &e.to_string())])
    };
    let mut child = command.spawn().map_err(failed)?;
    // Closing its input after the message ends it once it has answered. A program that ended
    // already says why on its error output, so a write that fails is not the report.
    if let Some(mut input) = child.stdin.take() {
        let _ = writeln!(input, "{PING}");
    }
    // Both outputs are read while it runs: a program that filled a pipe nobody read would wait on
    // it until the time ran out, and the test would report that instead of what it said.
    // Whatever ends the test early ends the program with it.
    let stop = |child: &mut std::process::Child| {
        let _ = child.kill();
        let _ = child.wait();
    };
    let outputs = drain(child.stdout.take(), false).and_then(|out| Ok((out, drain(child.stderr.take(), true)?)));
    let (stdout, stderr) = match outputs {
        Ok(outputs) => outputs,
        Err(e) => {
            stop(&mut child);
            return Err(failed(e));
        }
    };
    let end = web_time::Instant::now() + wait;
    let no_answer = || crate::i18n::fmt("no answer after {secs} seconds", &[("secs", &wait.as_secs().to_string())]);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(e) => {
                stop(&mut child);
                return Err(failed(e));
            }
        }
        if web_time::Instant::now() >= end {
            stop(&mut child);
            return Err(no_answer());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    // Something the program started can hold its outputs open after it ends: the readers get what
    // is left of the same time, not a wait without end.
    let left = || end.saturating_duration_since(web_time::Instant::now());
    let (Ok(stdout), Ok(stderr)) = (stdout.recv_timeout(left()), stderr.recv_timeout(left())) else {
        return Err(no_answer());
    };
    let reply: Value = String::from_utf8_lossy(&stdout).lines().next().and_then(|l| serde_json::from_str(l).ok()).unwrap_or(Value::Null);
    if reply.get("id") == Some(&json!(1)) && reply.get("result").is_some() {
        return Ok(());
    }
    // The app's error reply, else the last thing the program said.
    let errors = String::from_utf8_lossy(&stderr);
    let why = reply
        .pointer("/error/message")
        .and_then(Value::as_str)
        .or_else(|| errors.lines().rev().find(|l| !l.trim().is_empty()))
        .map_or_else(|| status.to_string(), |why| rustgis_assistant::tools::clip(why.trim(), 300));
    Err(why)
}

/// Reads one of a child's outputs to its end on a thread of its own, and sends what it kept when
/// the output ends: its first 64 KiB, where the reply is, or with `tail`, its last, where an error
/// is. The rest is read and dropped, so the program never waits on a full pipe.
fn drain(from: Option<impl std::io::Read + Send + 'static>, tail: bool) -> std::io::Result<std::sync::mpsc::Receiver<Vec<u8>>> {
    const KEEP: usize = 64 * 1024;
    let (send, read) = std::sync::mpsc::channel();
    std::thread::Builder::new().name("connection test output".into()).spawn(move || {
        let mut kept = Vec::new();
        if let Some(mut from) = from {
            let mut chunk = [0u8; 8192];
            loop {
                let n = match from.read(&mut chunk) {
                    Ok(n) => n,
                    // A signal during the read: read again, not end there.
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                };
                let Some(read) = chunk.get(..n).filter(|r| !r.is_empty()) else { break };
                if tail {
                    kept.extend_from_slice(read);
                    // Trimmed once it holds twice what it keeps, so each byte moves at most once.
                    if kept.len() > 2 * KEEP {
                        kept.drain(..kept.len() - KEEP);
                    }
                } else if let Some(room) = KEEP.checked_sub(kept.len()) {
                    kept.extend_from_slice(read.get(..room.min(read.len())).unwrap_or_default());
                }
            }
        }
        if kept.len() > KEEP && tail {
            kept.drain(..kept.len() - KEEP);
        }
        let _ = send.send(kept);
    })?;
    Ok(read)
}

/// The arguments of `rustgis-cli` that attach an agent to the relay on `port`.
fn attach_args(port: Option<u16>) -> Vec<String> {
    let mut args = vec!["mcp".to_string(), "--attach".to_string()];
    if let Some(port) = port {
        args.push(port.to_string());
    }
    args
}

/// The connection test targets this relay's exact port with a ping-only grant.
fn ping_relay(app_exe: Option<&Path>, relay: &rustgis_assistant::relay::Relay) -> Result<(), String> {
    let program = installed_cli(app_exe).ok_or_else(|| {
        #[cfg(target_os = "macos")]
        let message = install_cli();
        #[cfg(not(target_os = "macos"))]
        let message = tl!("rustgis-cli isn't beside RustGIS");
        message.to_string()
    })?;
    let grant = relay.grant_probe()?;
    let token_file =
        grant.token_file().to_str().ok_or_else(|| tl!("The connection test's token file path isn't valid text").to_string())?;
    let mut args = attach_args(Some(relay.port()));
    args.extend(["--token-file".to_string(), token_file.to_string()]);
    ping(&program, &args, TEST_WAIT)
}

/// A copied configuration follows the CLI's default when the relay uses the standard port.
fn copied_attach_args(port: u16) -> Vec<String> {
    attach_args((port != rustgis_assistant::relay::DEFAULT_PORT).then_some(port))
}

/// The lines that add RustGIS to Claude Code and to Codex, with `cli` and its `args`.
fn register_commands(cli: &str, args: &[String]) -> [String; 2] {
    let quoted = shell_arg(cli);
    ["claude", "codex"].map(|agent| format!("{agent} mcp add rustgis-app -- {quoted} {}", args.join(" ")))
}

/// Where the connection looks for `rustgis-cli` on a Mac, whose app comes without it.
#[cfg(target_os = "macos")]
fn install_cli() -> &'static str {
    tl!(
        "Install rustgis-cli with brew install opengeos/rustgis/rustgis-cli in the standard Homebrew location, or place the release's rustgis-cli in ~/.local/bin."
    )
}

/// Said before the prompt is copied when `rustgis-cli` wasn't found: the lines in it then name the
/// program alone, which works only where a terminal finds it.
fn cli_note(ui: &mut egui::Ui, found: bool) {
    if found {
        return;
    }
    #[cfg(not(target_os = "macos"))]
    let note = tl!("rustgis-cli isn't beside RustGIS");
    #[cfg(target_os = "macos")]
    let note = install_cli();
    ui.label(RichText::new(note).small());
}

/// The short way: a prompt to paste into Claude Code or Codex, made of [`register_commands`]'
/// lines. Nothing without a relay to attach to.
fn setup_prompt(app: &mut RustGisApp, ui: &mut egui::Ui, t: &Tokens) {
    let Some(port) = app.relay.as_ref().map(|r| r.port()) else { return };
    cli_note(ui, cli() != CLI_NAME);
    let size = egui::vec2(0.0, 28.0);
    // The page's main button once the user has let agents in; until then that yes is (the relay
    // can also run by the MCP Relay command alone).
    let label = tl!("Copy setup prompt");
    let copy =
        if enabled(app) { crate::widgets::primary_button(ui, label, true, size) } else { ui.add(egui::Button::new(label).min_size(size)) };
    if copy.clicked() {
        ui.ctx().copy_text(prompt_text(&cli(), port));
        app.session.notify(tl!("Copied."), false);
    }
    ui.label(RichText::new(tl!("Paste it into Claude Code or Codex, not an ordinary chat.")).small().color(t.text_dim));
    ui.label(RichText::new(tl!("Claude Code is set up for the folder it is open in.")).small().color(t.text_dim));
}

/// The setup prompt, for the RustGIS on `port`.
fn prompt_text(cli: &str, port: u16) -> String {
    let [claude, codex] = register_commands(cli, &copied_attach_args(port));
    // As under Detailed instructions: without a port, the agent's environment chooses it.
    let note = if port == rustgis_assistant::relay::DEFAULT_PORT {
        format!("   If your environment sets RUSTGIS_MCP_PORT to another port, add {port} after --attach.\n")
    } else {
        String::new()
    };
    crate::assistantstart::setup_text(&claude, &codex, &note)
}

/// What an agent needs to connect: the lines that register the MCP server, its configuration and
/// the file bridge's files.
fn instructions(app: &RustGisApp, ui: &mut egui::Ui, t: &Tokens) {
    let Some(port) = app.relay.as_ref().map(|r| r.port()) else {
        script_files(app, ui);
        return;
    };
    let cli = cli();
    let args = copied_attach_args(port);
    let config = serde_json::to_string_pretty(&json!({"mcpServers": {"rustgis-app": {"command": cli, "args": args}}})).unwrap_or_default();
    copy_row(ui, tl!("Add this MCP server to your agent:"), &config, tl!("Copy MCP configuration"));
    ui.separator();
    let hint = if cfg!(windows) {
        tl!("Or run in PowerShell, for Claude Code or Codex:")
    } else {
        tl!("Or run in a POSIX shell, for Claude Code or Codex:")
    };
    ui.add(egui::Label::new(hint).wrap());
    let [claude, codex] = register_commands(&cli, &args);
    for (line, name) in [(&claude, tl!("Copy Claude Code command")), (&codex, tl!("Copy Codex command"))] {
        ui.add_space(4.0);
        egui::Frame::NONE.fill(t.pane_header).corner_radius(4).inner_margin(6).show(ui, |ui| copyable(ui, line, name));
    }
    if port == rustgis_assistant::relay::DEFAULT_PORT {
        let note = crate::i18n::fmt(
            "If your agent sets RUSTGIS_MCP_PORT to another port, add {port} after --attach to connect here.",
            &[("port", &port.to_string())],
        );
        ui.label(RichText::new(note).small().color(t.text_dim));
    }
    // Clients that speak MCP over HTTP: registered with the stable token, kept off the screen.
    if let Some(http) = app.relay.as_ref().and_then(|r| r.http_port()) {
        ui.separator();
        let text = crate::i18n::fmt("Or, for agents that use MCP over HTTP (port {port}):", &[("port", &http.to_string())]);
        // PowerShell runs a quoted program only through its call operator.
        let call = if cfg!(windows) { "& " } else { "" };
        let quoted = shell_arg(&cli);
        let mut register = format!("{call}{quoted} mcp-register --client claude");
        if http != rustgis_assistant::relay::HTTP_PORT {
            register.push_str(&format!(" --port {http}"));
        }
        copy_row(ui, &text, &register, tl!("Copy HTTP registration command"));
    }
    if app.file_bridge.is_some() {
        ui.separator();
        script_files(app, ui);
    }
    ui.separator();
    ui.label(RichText::new(tl!("An agent's own shell, files and web access follow that agent's permissions.")).small().color(t.text_dim));
}

/// Something to copy by name: the text itself shows when the pointer rests on it.
fn copy_row(ui: &mut egui::Ui, label: &str, text: &str, name: &str) {
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
        if ui.button(tl!("Copy")).on_hover_text(text).accessible_name(name).clicked() {
            ui.ctx().copy_text(text.to_string());
        }
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
            ui.add(egui::Label::new(label).wrap()).on_hover_text(text);
        });
    });
}

/// For agents that can't use MCP: a script written to a file.
fn script_files(app: &RustGisApp, ui: &mut egui::Ui) {
    let Some(bridge) = &app.file_bridge else { return };
    let (command, result) = (bridge.command_path().display().to_string(), bridge.result_path().display().to_string());
    ui.label(RichText::new(tl!("Agents without MCP can write a script (one command per line) to:")).small());
    copyable(ui, &command, tl!("Copy script path"));
    ui.label(RichText::new(tl!("RustGIS runs it and writes the outcome to:")).small());
    copyable(ui, &result, tl!("Copy result path"));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// HTTP agents leave their last call behind, but not an attachment; their explanation stays
    /// until another agent is attached.
    #[test]
    fn the_http_agent_note_stays_after_a_call_while_no_agent_is_attached() {
        use egui_kittest::kittest::Queryable;

        let mut h = egui_kittest::Harness::builder().build_ui_state(
            |ui, state: &mut (usize, bool)| {
                let last = state.1.then(|| rustgis_assistant::relay::Action {
                    label: "map.zoomIn".into(),
                    detail: "map.zoomIn".into(),
                    ok: true,
                    at: std::time::Instant::now(),
                });
                connection_activity(ui, &Tokens::light(), state.0, last);
            },
            (0, false),
        );
        const HTTP: &str = "One that uses HTTP doesn't stay connected: only its calls show here.";
        h.get_by_label(HTTP);

        h.state_mut().1 = true;
        h.run_steps(2);
        h.get_by_label(HTTP);

        h.state_mut().0 = 1;
        h.run_steps(2);
        assert!(h.query_by_label(HTTP).is_none(), "the HTTP note remains while an agent is attached");
    }

    /// The lines add RustGIS the way each app does by itself, wherever `rustgis-cli` is.
    #[test]
    fn the_commands_leave_the_folders_to_each_app() {
        for cli in [std::env::temp_dir().join(CLI_NAME).display().to_string(), CLI_NAME.to_string()] {
            let [claude, codex] = register_commands(&cli, &[]);
            assert!(claude.starts_with("claude mcp add rustgis-app -- "), "{claude}");
            assert!(codex.starts_with("codex mcp add rustgis-app -- "), "{codex}");
        }
    }

    /// The setup prompt has what **Detailed instructions** says about the port, when it leaves it out:
    /// an agent whose environment names another would connect to another RustGIS.
    #[test]
    fn the_setup_prompt_says_how_to_reach_its_window() {
        let usual = rustgis_assistant::relay::DEFAULT_PORT;
        for port in [usual, 9000] {
            let text = prompt_text(CLI_NAME, port);
            assert_eq!(text.contains(&format!("RUSTGIS_MCP_PORT to another port, add {port} after --attach")), port == usual, "{text}");
            assert_eq!(text.contains("mcp --attach 9000\n"), port == 9000, "{text}");
        }
    }

    /// A missing `rustgis-cli` is said before the prompt is copied, and only then.
    #[test]
    fn a_missing_cli_is_said_beside_the_prompt() {
        use egui_kittest::kittest::Queryable;
        let mut h = egui_kittest::Harness::builder().build_ui_state(|ui, found: &mut bool| cli_note(ui, *found), false);
        h.get_by_label_contains(if cfg!(target_os = "macos") { "Install rustgis-cli" } else { "rustgis-cli isn't beside RustGIS" });
        *h.state_mut() = true;
        h.run_steps(2);
        assert!(h.query_by_label_contains("rustgis-cli").is_none());
    }

    /// Whether an agent is connected shows above the steps, and what connects one in the last.
    #[test]
    fn the_status_shows_above_the_steps() {
        use egui_kittest::kittest::Queryable;
        const HTTP: &str = "One that uses HTTP doesn't stay connected: only its calls show here.";
        for (on, first) in [(false, "Let your Agents Control RustGIS"), (true, "Agents can control RustGIS")] {
            let mut app = RustGisApp::with_sample();
            app.connect.detected = Some(Vec::new());
            app.connect.on = Some(on);
            app.run("ui.mcpRelay", json!({"port": 0})).unwrap();
            app.run("ui.pane.assistant", json!({"connect": true})).unwrap();
            let mut h = window(app);
            let top = |label: &str| h.get_by_label(label).rect().min.y;
            assert!(top("No agent is connected.") < top(first), "{on}");
            let connects = top("An agent connects when it starts, once RustGIS is added to it.");
            assert!(top("Restart your agent") < connects && connects < top(HTTP), "{on}");
            h.state_mut().run("ui.mcpRelay", json!({"stop": true})).unwrap();
        }
    }

    /// The green buttons are as wide as their text, as elsewhere in RustGIS.
    #[test]
    fn the_connect_buttons_are_as_wide_as_their_text() {
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.connect.detected = Some(Vec::new());
        app.run("ui.mcpRelay", json!({"port": 0})).unwrap();
        app.run("ui.pane.assistant", json!({"connect": true})).unwrap();
        let mut h = window(app);
        let width = |h: &egui_kittest::Harness<'_, RustGisApp>, label: &str| h.get_by_label(label).rect().width();
        assert!(width(&h, "Copy setup prompt") < 170.0, "the plain one, before the yes");
        assert!(
            (width(&h, "Let your Agents Control RustGIS") - crate::assistantpane::tests::green(&h.ctx, "Let your Agents Control RustGIS"))
                .abs()
                < 1.0
        );
        h.state_mut().connect.on = Some(true);
        h.run_steps(3);
        assert!((width(&h, "Copy setup prompt") - crate::assistantpane::tests::green(&h.ctx, "Copy setup prompt")).abs() < 1.0);
        h.state_mut().run("ui.mcpRelay", json!({"stop": true})).unwrap();
    }

    /// After a check that passed, and only then, the page says what to do with an agent that still
    /// can't connect, in view.
    #[test]
    fn a_passed_check_says_what_to_do_next() {
        use egui_kittest::kittest::Queryable;
        const NEXT: &str = "If your agent still can't connect, restart it or set it up again.";
        for (outcome, says) in [(None, false), (Some(Err("no answer".to_string())), false), (Some(Ok(())), true)] {
            let mut app = RustGisApp::with_sample();
            app.run("ui.mcpRelay", json!({"port": 0})).unwrap();
            let port = app.relay.as_ref().unwrap().port();
            let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(420.0, 60.0)).build_ui_state(
                |ui, app: &mut RustGisApp| {
                    egui::ScrollArea::vertical().min_scrolled_height(0.0).show(ui, |ui| check(app, ui, &Tokens::light()));
                },
                app,
            );
            h.run_steps(3);
            assert!(h.query_by_label(NEXT).is_none(), "before a check");
            h.state_mut().connect.test = Some(Test { port, seen: false, outcome: std::sync::Arc::new(std::sync::Mutex::new(outcome)) });
            h.run_steps(40);
            assert_eq!(h.query_by_label(NEXT).map(|line| line.rect().max.y <= 53.0), says.then_some(true));
            h.state_mut().run("ui.mcpRelay", json!({"stop": true})).unwrap();
        }
    }

    /// The check says which side it tests, and how when the pointer rests on its button.
    #[test]
    fn the_check_says_which_side_it_tests() {
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.run("ui.mcpRelay", json!({"port": 0})).unwrap();
        let mut h = egui_kittest::Harness::builder()
            .with_size(egui::vec2(400.0, 300.0))
            .build_ui_state(|ui, app: &mut RustGisApp| check(app, ui, &Tokens::light()), app);
        h.run_steps(3);
        h.get_by_label("Tests RustGIS's side of the connection, not your agent's.");
        let how = "Starts rustgis-cli as your agent would and asks this app for an answer. It doesn't check the agent's own setup.";
        assert!(h.query_by_label(how).is_none());
        h.get_by_label("Test RustGIS").hover();
        h.run_steps(40);
        h.get_by_label(how);
        h.state_mut().run("ui.mcpRelay", json!({"stop": true})).unwrap();
    }

    /// A second check's answer is scrolled into view too: the first one's doesn't count for it.
    #[test]
    fn a_second_checks_answer_comes_into_view() {
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.run("ui.mcpRelay", json!({"port": 0})).unwrap();
        let port = app.relay.as_ref().unwrap().port();
        app.connect.test = Some(Test { port, seen: true, outcome: std::sync::Arc::new(std::sync::Mutex::new(Some(Ok(())))) });
        // Room for the button or the answer, not both.
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(900.0, 40.0)).build_ui_state(
            |ui, app: &mut RustGisApp| {
                egui::ScrollArea::vertical().min_scrolled_height(0.0).show(ui, |ui| check(app, ui, &Tokens::light()));
            },
            app,
        );
        h.run_steps(3);
        h.get_by_label("Test RustGIS").scroll_to_me();
        h.run_steps(40);
        assert!(h.get_by_label_contains("Test passed").rect().max.y > 33.0);
        h.get_by_label("Test RustGIS").click();
        h.step();
        let test = h.state_mut().connect.test.as_mut().unwrap();
        assert!(!test.seen, "the first check's answer counted for the second");
        // A check takes a while, unlike this one, which finds no rustgis-cli to start.
        test.outcome = Slot::default();
        h.run_steps(10);
        *h.state().connect.test.as_ref().unwrap().outcome.lock().unwrap() = Some(Err("no answer".into()));
        h.run_steps(40);
        let r = h.get_by_label_contains("no answer").rect();
        assert!(r.max.y <= 33.0, "{r:?}");
        h.state_mut().run("ui.mcpRelay", json!({"stop": true})).unwrap();
    }

    /// The check's answer, passed or failed, is scrolled into a short pane as it arrives, once.
    #[test]
    fn the_checks_answer_comes_into_view() {
        use egui_kittest::kittest::Queryable;
        for (outcome, said) in [(Ok(()), "Test passed: rustgis-cli reached this app."), (Err("no answer".to_string()), "no answer")] {
            let mut app = RustGisApp::with_sample();
            app.run("ui.mcpRelay", json!({"port": 0})).unwrap();
            let port = app.relay.as_ref().unwrap().port();
            let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(320.0, 200.0)).build_ui_state(
                |ui, app: &mut RustGisApp| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        ui.add_space(180.0);
                        check(app, ui, &Tokens::light());
                        ui.add_space(400.0);
                    });
                },
                app,
            );
            h.run_steps(3);
            h.state_mut().connect.test = Some(Test { port, seen: false, outcome: Slot::default() });
            h.run_steps(3);
            *h.state().connect.test.as_ref().unwrap().outcome.lock().unwrap() = Some(outcome);
            h.run_steps(40);
            let r = h.get_by_label_contains(said).rect();
            assert!(r.min.y >= 0.0 && r.max.y <= 200.0, "{said}: {r:?}");
            assert!(h.state().connect.test.as_ref().unwrap().seen);
            h.state_mut().run("ui.mcpRelay", json!({"stop": true})).unwrap();
        }
    }

    /// Letting agents in that failed whole says that the remembered choice went off, on the page
    /// the pane opens with while no AI is chosen.
    #[test]
    fn a_forgotten_yes_is_said_first() {
        use egui_kittest::kittest::Queryable;
        const OFF: &str = "This is now off, also for next time.";
        let mut app = RustGisApp::with_sample();
        app.connect.detected = Some(Vec::new());
        relay_failed(&mut app, "the port is in use".into(), Err("the folder is in use".into()));
        assert!(!enabled(&app) && failed(&app));
        let mut config = rustgis_assistant::Config::from_env("anthropic");
        config.key.clear();
        app.assistant.start.unchosen = true;
        crate::assistantstart::begin(&mut app, &config);
        assert!(app.connect.view, "the pane opens where it is said");
        app.run("ui.pane.assistant", json!({"connect": true})).unwrap();
        let mut h = window(app);
        h.get_by_label(OFF);
        // The file bridge alone keeps the choice.
        h.state_mut().connect.on = Some(true);
        h.run_steps(3);
        assert!(h.query_by_label(OFF).is_none());
    }

    /// A remembered relay that cannot start leaves agents on with the file bridge, and says so.
    #[test]
    fn failed_relay_resume_keeps_the_file_bridge() {
        use std::sync::{Arc, Mutex};
        let occupied = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = occupied.local_addr().unwrap().port();
        let saved = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
        let mut app = RustGisApp::with_sample();
        app.services.load_pref = Some(Box::new(|key: &str| (key == PREF).then(|| "on".to_string())));
        let sink = saved.clone();
        app.services.save_pref = Some(Box::new(move |key: &str, value: &str| {
            sink.lock().unwrap().push((key.into(), value.into()));
        }));
        let bridge_dir = tempfile::tempdir().unwrap();
        app.connect.bridge_dir = Some(bridge_dir.path().to_path_buf());
        let mark = app.session.notice_mark();
        resume_on(&mut app, port);
        assert!(app.relay.is_none());
        assert!(enabled(&app) && app.file_bridge.is_some(), "agents stay on with the file bridge");
        assert!(!saved.lock().unwrap().iter().any(|(k, v)| k == PREF && v == "off"));
        let error = app.connect.error.as_ref().unwrap();
        assert!(error.contains("file bridge"), "{error}");
        assert!(app.session.notices_since(mark).iter().any(|n| &n.text == error));
        // The page says why, what helps, and offers to try again.
        use egui_kittest::kittest::Queryable;
        let error = error.clone();
        app.connect.detected = Some(Vec::new());
        app.run("ui.pane.assistant", json!({"connect": true})).unwrap();
        let mut h = window(app);
        h.state_mut().map.toasts.clear();
        h.run_steps(3);
        // The status bar may say the notice too.
        assert!(h.query_all_by_label(&error).next().is_some(), "{error}");
        h.get_by_label("Another RustGIS may be open. Close it, then try again.");
        h.get_by_label("Try again");
        assert!(h.query_by_label("Copy setup prompt").is_none(), "nothing to set up yet");
        assert!(h.query_by_label("Agents can control RustGIS").is_none(), "they can't connect");
        let app = h.state_mut();
        // An explicit stop ends the bridge with the choice.
        app.run("ui.mcpRelay", json!({"stop": true})).unwrap();
        assert!(app.file_bridge.is_none() && !enabled(app));
        assert!(saved.lock().unwrap().iter().any(|(k, v)| k == PREF && v == "off"));
    }
    /// A port variable that isn't a port is said only when agents are on.
    #[test]
    fn a_bad_port_variable_is_said_only_with_agents_on() {
        let mut app = RustGisApp::with_sample();
        let mark = app.session.notice_mark();
        resume_with(&mut app, Err("RUSTGIS_MCP_PORT=x is not a port number".into()));
        assert!(app.session.notices_since(mark).is_empty() && app.connect.error.is_none(), "agents are off");
        let mut app = RustGisApp::with_sample();
        app.services.load_pref = Some(Box::new(|key: &str| (key == PREF).then(|| "on".to_string())));
        resume_with(&mut app, Err("RUSTGIS_MCP_PORT=x is not a port number".into()));
        assert!(app.connect.error.as_deref().is_some_and(|e| e.contains("RUSTGIS_MCP_PORT")));
        assert!(app.relay.is_none());
    }

    /// The app runs what an agent writes to the file bridge on its frame, and says how it went.
    #[test]
    fn the_app_runs_file_bridge_scripts() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = RustGisApp::with_sample();
        let bridge = rustgis_assistant::filebridge::FileBridge::start_in(dir.path().to_path_buf()).unwrap();
        app.file_bridge = Some(bridge.clone());
        let layers = app.session.map().layers.len();
        let ctx = egui::Context::default();
        app.logic(&ctx);
        assert!(bridge.has_wake(), "the frame gives the bridge its wake");
        // Writes a script and runs frames until the app says how it went.
        let run = |app: &mut RustGisApp, script: &str| {
            let mark = app.session.notice_mark();
            std::fs::write(bridge.command_path(), script).unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                if let Some(n) = app.session.notices_since(mark).iter().find(|n| n.text.starts_with("File bridge")) {
                    return n.clone();
                }
                assert!(std::time::Instant::now() < deadline, "the frame never ran the script");
                std::thread::sleep(std::time::Duration::from_millis(50)); // test-wait: legacy polling for the bridge script to run
                app.logic(&ctx);
            }
        };
        let said = run(&mut app, "layer.addSample {\"name\": \"countries\"}\n");
        assert!(said.text == "File bridge: the script ran" && !said.error, "{}", said.text);
        assert_eq!(app.session.map().layers.len(), layers + 1);
        let result: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(bridge.result_path()).unwrap()).unwrap();
        assert_eq!(result["success"], true, "{result}");
        // A failing script: an error notice naming the line, and nothing kept.
        let said = run(&mut app, "layer.addSample {\"name\": \"rivers\"}\nmap.basemap {\"name\": \"nowhere\"}\n");
        assert!(said.error && said.text.starts_with("File bridge: line 2"), "{}", said.text);
        assert_eq!(app.session.map().layers.len(), layers + 1);
    }

    #[test]
    fn connected_access_defaults_to_project_folder_and_keeps_saved_choices() {
        let mut app = RustGisApp::with_sample();
        assert_eq!(access(&app), AssistantAccess::ProjectFolder);
        app.services.load_pref = Some(Box::new(|key: &str| (key == ACCESS_PREF).then(|| "ask".into())));
        assert_eq!(access(&app), AssistantAccess::Ask);
        for value in ["", "future"] {
            app.services.load_pref = Some(Box::new(move |key: &str| (key == ACCESS_PREF).then(|| value.into())));
            assert_eq!(access(&app), AssistantAccess::Ask);
        }
        app.services.load_pref = Some(Box::new(|key: &str| (key == ACCESS_PREF).then(|| "full".into())));
        assert_eq!(access(&app), AssistantAccess::Ask, "a launch never restores full access");
    }

    #[test]
    fn turning_agents_off_ends_full_access() {
        let mut app = RustGisApp::with_sample();
        app.services.load_pref = Some(Box::new(|key: &str| (key == ACCESS_PREF).then(|| "project".into())));
        app.connect.access = Some(AssistantAccess::Full);
        stopped(&mut app);
        assert_eq!(access(&app), AssistantAccess::ProjectFolder);
    }

    #[test]
    fn full_access_for_connected_agents_is_never_remembered() {
        use std::sync::{Arc, Mutex};
        let mut app = RustGisApp::with_sample();
        let saved = Arc::new(Mutex::new(Vec::new()));
        let keep = saved.clone();
        app.services.save_pref = Some(Box::new(move |k, v| keep.lock().unwrap().push((k.to_string(), v.to_string()))));
        crate::assistant::save_outside_access(&app, ACCESS_PREF, AssistantAccess::ProjectFolder);
        crate::assistant::save_outside_access(&app, ACCESS_PREF, AssistantAccess::Full);
        assert_eq!(*saved.lock().unwrap(), vec![(ACCESS_PREF.to_string(), "project".to_string())]);
    }

    #[test]
    fn explicit_stop_updates_cached_and_remembered_choice() {
        use std::sync::{Arc, Mutex};
        let saved = Arc::new(Mutex::new(String::from("on")));
        let mut app = RustGisApp::with_sample();
        let read = saved.clone();
        app.services.load_pref = Some(Box::new(move |key| (key == PREF).then(|| read.lock().unwrap().clone())));
        let write = saved.clone();
        app.services.save_pref = Some(Box::new(move |key, value| {
            if key == PREF {
                *write.lock().unwrap() = value.into();
            }
        }));
        let bridge_dir = tempfile::tempdir().unwrap();
        app.connect.bridge_dir = Some(bridge_dir.path().to_path_buf());
        resume_on(&mut app, 0);
        let port = app.relay.as_ref().unwrap().port();
        assert!(enabled(&app));
        let outcome = Arc::new(Mutex::new(Some(Ok(()))));
        app.connect.test = Some(Test { port, seen: false, outcome });
        app.run("ui.mcpRelay", json!({"stop":true})).unwrap();
        assert!(app.relay.is_none());
        assert!(app.connect.test.is_none(), "the result can't outlive its relay");
        assert!(!enabled(&app));
        assert_eq!(*saved.lock().unwrap(), "off");
    }

    /// The whole window, tall enough to lay out the view to its end.
    fn window(mut app: RustGisApp) -> egui_kittest::Harness<'static, RustGisApp> {
        app.assistant.agent = Some(rustgis_assistant::Agent::new(rustgis_assistant::Config::from_env("custom"), &app.session));
        app.assistant.loaded = true;
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1400.0, 2000.0)).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(3);
        h
    }

    /// With the connection ended there is nothing to set up: the detailed instructions give way to
    /// the page that lets agents in, not to an empty one.
    #[test]
    fn detailed_instructions_close_when_the_connection_ends() {
        use egui_kittest::kittest::Queryable;
        for ours in [false, true] {
            let mut app = RustGisApp::with_sample();
            app.connect.detected = Some(Vec::new());
            app.run("ui.mcpRelay", json!({"port": 0})).unwrap();
            app.connect.on = Some(!ours);
            app.run("ui.pane.assistant", json!({"connect": true})).unwrap();
            let mut h = window(app);
            h.get_by_label("Detailed instructions").click();
            h.run_steps(4);
            h.get_by_label("Copy Claude Code command");
            let app = h.state_mut();
            if ours {
                // As when the chat of the agent it was started for ends.
                app.relay.take().unwrap().stop();
            } else {
                app.run("ui.mcpRelay", json!({"stop": true})).unwrap();
            }
            h.run_steps(4);
            h.get_by_label("Let your Agents Control RustGIS");
            assert!(h.query_by_label("Back to Connect my agent").is_none(), "ours: {ours}");
        }
    }

    /// Under the AI menu, which has **Connect my agent**, the pane has no row of its own for it,
    /// with an agent connected or without.
    #[test]
    fn no_row_to_connect_an_agent_under_the_ai_menu() {
        use egui_kittest::kittest::Queryable;
        use std::io::Write;
        let mut app = RustGisApp::with_sample();
        app.connect.detected = Some(Vec::new());
        app.run("ui.mcpRelay", json!({"port": 0})).unwrap();
        app.run("ui.pane.assistant", Value::Null).unwrap();
        let mut h = window(app);
        let relay = h.state().relay.clone().unwrap();
        let token = rustgis_assistant::relay::read_token(relay.port()).unwrap();
        let mut client = None;
        for attached in [0, 1] {
            if attached == 1 {
                let mut stream = std::net::TcpStream::connect(("127.0.0.1", relay.port())).unwrap();
                writeln!(stream, "{}", json!({"jsonrpc": "2.0", "method": "rustgis/attach", "params": {"access": false, "token": token}}))
                    .unwrap();
                client = Some(stream);
                let end = std::time::Instant::now() + Duration::from_secs(10);
                while relay.attached_clients() == 0 {
                    assert!(std::time::Instant::now() < end, "the agent attaches");
                    std::thread::sleep(Duration::from_millis(5)); // test-wait: the relay's own threads answer
                }
                h.run_steps(4);
            }
            h.get_by_label("Who answers");
            for text in ["Connect my agent", "MCP relay on", "1 connected"] {
                assert!(h.query_by_label(text).is_none(), "{text} with {attached} attached");
            }
        }
        drop(client);
        h.state_mut().run("ui.mcpRelay", json!({"stop": true})).unwrap();
    }

    /// The pane's AI menu has "Connect my agent", which opens the view, and the lines the view
    /// copies are the ones that register RustGIS with its relay.
    #[test]
    fn the_pane_leads_to_the_commands_to_copy() {
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.connect.detected = Some(Vec::new());
        app.run("ui.pane.assistant", serde_json::Value::Null).unwrap();
        let mut h = window(app);
        assert!(!h.state().assistant.settings);
        h.get_by_label("Who answers").click();
        h.run_steps(3);
        h.get_by_label("Connect my agent").click();
        h.run_steps(3);
        assert!(h.query_by_label("Let your Agents Control RustGIS").is_some());
        assert!(h.query_by_label("Not connecting?").is_none(), "nothing to check while nothing listens");
        h.get_by_label("Asks before opening or writing files until the project is saved.");
        h.get_by_label_contains("RustGIS controls only what it does through RustGIS.");
        assert!(h.state().relay.is_none(), "opening the view turns nothing on");
        h.state_mut().run("ui.mcpRelay", json!({"port": 0})).unwrap();
        h.run_steps(3);
        h.get_by_label("No agent is connected.");
        // The command starts the relay without the user's yes, which is still asked for.
        assert!(!enabled(h.state()));
        h.get_by_label("Let your Agents Control RustGIS");
        // They are in at Ask, whatever level the yes would give: the settings say so.
        crate::assistantstart::gear(h.state_mut());
        h.run_steps(3);
        h.get_by_label("Ask");
        h.state_mut().assistant.settings = false;
        h.state_mut().connect.view = true;
        h.run_steps(3);
        assert!(h.query_by_label("Test RustGIS").is_none(), "only for when it doesn't connect");
        h.get_by_label("Not connecting?").click();
        h.run_steps(20);
        h.get_by_label("Test RustGIS");
        // Once given, it is said and can be taken back.
        h.state_mut().connect.on = Some(true);
        h.run_steps(3);
        assert!(h.query_by_label("Let your Agents Control RustGIS").is_none());
        h.get_by_label("Agents can control RustGIS");
        h.get_by_label("Connected agent access");
        h.get_by_label("Turn Off");
        let port = h.state().relay.as_ref().unwrap().port();
        let expected = register_commands(&cli(), &copied_attach_args(port));
        assert!(expected[0].starts_with("claude mcp add "), "{expected:?}");
        assert!(expected[0].ends_with(&format!(" mcp --attach {port}")), "{expected:?}");
        // Without a frame, the row outlines itself while the keyboard is on it.
        let outlined = |h: &egui_kittest::Harness<'_, RustGisApp>| {
            let row = h.get_by_label("Detailed instructions").rect();
            let near = |r: egui::Rect| (r.min - row.min).length() < 2.0 && (r.max - row.max).length() < 2.0;
            h.output().shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Rect(r) if near(r.rect) && r.stroke.width > 0.0))
        };
        assert!(!outlined(&h));
        h.get_by_label("Detailed instructions").focus();
        h.run_steps(3);
        assert!(outlined(&h));
        h.get_by_label("Detailed instructions").click();
        h.run_steps(3);
        for (button, line) in [("Copy Claude Code command", &expected[0]), ("Copy Codex command", &expected[1])] {
            h.get_by_label(button).click();
            h.step();
            let copied = h.output().platform_output.commands.iter().any(|c| matches!(c, egui::OutputCommand::CopyText(t) if t == line));
            assert!(copied, "button {button} didn't copy {line}");
        }
        h.get_by_label("Back to Connect my agent").click();
        h.run_steps(3);
        h.get_by_label("Back to the conversation").click();
        h.run_steps(3);
        assert!(!h.state().connect.view);
        assert!(h.query_by_label("Turn Off").is_none());
    }

    /// The switch and the access levels stay where they are while agents join, call and leave.
    #[test]
    fn the_switch_stays_in_place_while_an_agent_works() {
        use egui_kittest::kittest::Queryable;
        use std::io::{BufRead, Write};
        let mut app = RustGisApp::with_sample();
        app.connect.detected = Some(Vec::new());
        app.connect.on = Some(true);
        app.run("ui.mcpRelay", json!({"port": 0})).unwrap();
        app.run("ui.pane.assistant", json!({"connect": true})).unwrap();
        let mut h = window(app);
        let relay = h.state().relay.clone().unwrap();
        let at = |h: &egui_kittest::Harness<'_, RustGisApp>| {
            ["Turn Off", "Ask", "Project folder", "Full access"]
                .map(|label| h.get_by_role_and_label(egui::accesskit::Role::Button, label).rect())
        };
        let before = at(&h);
        let until = |h: &mut egui_kittest::Harness<'_, RustGisApp>, what: &str, done: &dyn Fn() -> bool| {
            let end = std::time::Instant::now() + Duration::from_secs(10);
            while !done() {
                assert!(std::time::Instant::now() < end, "{what}");
                h.step();
                std::thread::sleep(Duration::from_millis(5)); // test-wait: the relay's own threads answer, and the harness steps by hand
            }
            h.run_steps(4);
        };
        let token = rustgis_assistant::relay::read_token(relay.port()).unwrap();
        let join = |name: &str| {
            let mut client = std::net::TcpStream::connect(("127.0.0.1", relay.port())).unwrap();
            for line in [
                json!({"jsonrpc": "2.0", "method": "rustgis/attach", "params": {"access": false, "token": token}}),
                json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"clientInfo": {"name": name}}}),
            ] {
                writeln!(client, "{line}").unwrap();
            }
            client
        };
        let mut clients = Vec::new();
        for n in 1..=3 {
            clients.push(join(&format!("an-agent-with-quite-a-long-name-{n}")));
            until(&mut h, "the agent joins", &|| relay.client_names().len() == n);
            h.get_by_label_contains(&format!("Connected agents: {n}"));
            assert_eq!(at(&h), before, "{n} joined");
            assert!(h.query_by_label_contains("One that uses HTTP").is_none(), "{n} joined");
        }
        let call = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {
            "name": "run_command", "arguments": {"command": "map.basemap", "params": {"name": "no such basemap ".repeat(20)}}
        }});
        writeln!(clients[0], "{call}").unwrap();
        until(&mut h, "the call", &|| relay.last_action().is_some());
        let last = h.get_by_label_contains("Last agent call").rect();
        assert!(last.height() > 25.0, "a call long enough to wrap: {last:?}");
        assert!(last.min.y > before[3].max.y, "it shows under the switch");
        assert_eq!(at(&h), before, "after a call");
        std::io::BufReader::new(&clients[0]).read_line(&mut String::new()).unwrap();
        clients.clear();
        until(&mut h, "the agents leave", &|| relay.attached_clients() == 0);
        h.get_by_label("No agent is connected.");
        assert_eq!(at(&h), before, "all left");
        assert!(h.get_by_label_contains("One that uses HTTP").rect().min.y > h.get_by_label_contains("Last agent call").rect().min.y);
        h.state_mut().run("ui.mcpRelay", json!({"stop": true})).unwrap();
    }

    /// Opening the view closes the Assistant's settings: Back shows the conversation.
    #[test]
    fn the_view_closes_the_settings_under_it() {
        let mut app = RustGisApp::with_sample();
        crate::assistant::toggle_settings(&mut app);
        assert!(app.assistant.settings);
        app.run("ui.pane.assistant", json!({"connect": true})).unwrap();
        assert!(app.connect.view && !app.assistant.settings);
        // A startup key read still running, for a provider without a key, doesn't open them
        // under the view as it ends, and the saved fold of the provider section still applies.
        let read_ends = |key: &str| {
            let mut app = RustGisApp::with_sample();
            app.services.load_pref = Some(Box::new(|k| (k == "assistant_provider_closed").then(|| "on".to_string())));
            let config =
                rustgis_assistant::Config { model: "m".into(), key: key.into(), ..rustgis_assistant::Config::from_env("anthropic") };
            app.assistant.agent = Some(rustgis_assistant::Agent::new(config, &app.session));
            app.assistant.settings_pending = Some("anthropic".into());
            app.run("ui.pane.assistant", json!({"connect": true})).unwrap();
            crate::assistant::poll_keys(&mut app, &egui::Context::default());
            assert!(app.connect.view && !app.assistant.settings && app.assistant.settings_pending.is_none());
            app.assistant.provider_closed
        };
        assert!(!read_ends(""), "no key: the provider section stays open for it");
        assert!(read_ends("k"), "the saved fold applies");
    }

    /// The command that opens the view refuses a message to send with it.
    #[test]
    fn the_view_opens_by_command_without_a_message() {
        let mut app = RustGisApp::with_sample();
        assert!(app.run("ui.pane.assistant", json!({"connect": true, "ask": "hello"})).is_err());
        assert!(!app.connect.view && app.assistant.asked.is_empty());
        for bad in [json!("yes"), json!(null), json!(1), json!({}), json!([])] {
            let error = app.run("ui.pane.assistant", json!({"connect": bad})).unwrap_err();
            assert_eq!(error, "ui.pane.assistant's connect is true or false");
            assert!(app.ui.right.is_none() && !app.connect.view);
        }
        app.run("ui.pane.assistant", json!({"connect": true})).unwrap();
        app.run("ui.pane.assistant", json!({"connect": true})).unwrap();
        assert!(app.connect.view && app.ui.right == Some(crate::RightPane::Assistant), "opened, not toggled");
        app.run("ui.pane.assistant", json!({"ask": "Zoom to Tokyo"})).unwrap();
        assert!(!app.connect.view, "a message is sent where the conversation shows");
    }

    /// The offer to connect an installed agent is made until it is answered, and stays answered;
    /// it is never made with none installed or agents already on, and never turns anything on.
    #[test]
    fn an_installed_agent_is_offered_until_answered() {
        use egui_kittest::kittest::Queryable;
        use std::collections::HashMap;
        use std::sync::{Arc, Mutex};
        let prefs: Arc<Mutex<HashMap<String, String>>> = Arc::default();
        let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let app_with = |found: Vec<&'static str>| {
            let mut app = RustGisApp::with_sample();
            let read = prefs.clone();
            let reads = reads.clone();
            app.services.load_pref = Some(Box::new(move |k: &str| {
                if k == OFFER_PREF {
                    reads.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                read.lock().unwrap().get(k).cloned()
            }));
            let write = prefs.clone();
            app.services.save_pref = Some(Box::new(move |k: &str, v: &str| {
                write.lock().unwrap().insert(k.into(), v.into());
            }));
            app.connect.detected = Some(found);
            // A chat agent on the host would suppress the offer in favor of the Assistant menu.
            app.assistant.agents_found = Some(Default::default());
            app.run("ui.pane.assistant", serde_json::Value::Null).unwrap();
            window(app)
        };
        const OFFER: &str = "Found on this computer: Claude Code, Codex.";
        let empty = app_with(Vec::new());
        assert!(empty.query_by_label("Not now").is_none(), "no agent, no offer");
        assert!(empty.query_by_label_contains("Found on this computer:").is_none());
        let before = reads.load(std::sync::atomic::Ordering::Relaxed);
        let mut h = app_with(vec!["Claude Code", "Codex"]);
        h.run_steps(3);
        h.get_by_label_contains(OFFER);
        assert_eq!(reads.load(std::sync::atomic::Ordering::Relaxed), before + 1);
        // Unanswered, it is made again.
        let mut h = app_with(vec!["Claude Code", "Codex"]);
        h.get_by_label("Not now").click();
        h.run_steps(3);
        assert!(h.query_by_label_contains(OFFER).is_none());
        assert!(h.state().relay.is_none() && !enabled(h.state()));
        assert!(!prefs.lock().unwrap().contains_key(PREF));
        assert!(app_with(vec!["Claude Code", "Codex"]).query_by_label_contains(OFFER).is_none(), "remembered");
        // Accepting shows the view, with agents still off, and answers it too.
        prefs.lock().unwrap().clear();
        let mut h = app_with(vec!["Claude Code", "Codex"]);
        h.get_by_label("Show how to connect").click();
        h.run_steps(3);
        assert!(h.state().connect.view && !enabled(h.state()) && h.state().relay.is_none());
        assert!(app_with(vec!["Claude Code", "Codex"]).query_by_label_contains(OFFER).is_none());
        // Agents already on.
        prefs.lock().unwrap().clear();
        let mut h = app_with(Vec::new());
        h.state_mut().connect.on = Some(true);
        h.state_mut().connect.detected = Some(vec!["Claude Code", "Codex"]);
        h.run_steps(3);
        assert!(h.query_by_label_contains(OFFER).is_none());
    }

    /// The connection test passes only on the app's answer to its ping, and says why otherwise.
    #[cfg(unix)]
    #[test]
    fn the_connection_test_reports_the_answer_or_why_there_is_none() {
        let run = |script: &str, wait: Duration| ping(Path::new("/bin/sh"), &["-c".to_string(), script.to_string()], wait);
        let long = Duration::from_secs(30);
        // The stand-in answers only when it reads the ping itself.
        let answers = format!(r#"read line; [ "$line" = '{PING}' ] && echo '{{"jsonrpc":"2.0","id":1,"result":{{}}}}'"#);
        assert_eq!(run(&answers, long), Ok(()));
        let refused = r#"echo '{"jsonrpc":"2.0","id":1,"error":{"code":-32001,"message":"the app is busy"}}'"#;
        assert_eq!(run(refused, long), Err("the app is busy".to_string()));
        let nothing = run("echo ready >&2; echo 'nothing is listening' >&2; exit 1", long);
        assert_eq!(nothing, Err("nothing is listening".to_string()));
        let hung = run("exec sleep 30", Duration::from_millis(200)).unwrap_err();
        assert!(hung.starts_with("no answer after"), "{hung}");
        let missing = ping(Path::new("/nonexistent/rustgis-cli"), &[], long).unwrap_err();
        assert!(missing.starts_with("/nonexistent/rustgis-cli: "), "{missing}");
    }

    #[test]
    fn copied_attach_omits_the_default_port() {
        let default_port = rustgis_assistant::relay::DEFAULT_PORT;
        assert_eq!(copied_attach_args(default_port), ["mcp", "--attach"]);
        assert_eq!(copied_attach_args(9000), ["mcp", "--attach", "9000"]);
    }

    #[cfg(unix)]
    #[test]
    fn the_connection_test_attaches_with_its_own_temporary_token() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let app_exe = dir.path().join("rustgis");
        let relay = rustgis_assistant::relay::Relay::start(0).unwrap();
        let port = relay.port();
        #[cfg(not(target_os = "macos"))]
        assert_eq!(ping_relay(Some(&app_exe), &relay), Err("rustgis-cli isn't beside RustGIS".to_string()));

        // The sibling replies only to a ping aimed at this relay with a readable grant file.
        let used_grant = dir.path().join("used-grant-path");
        let cli = dir.path().join(CLI_NAME);
        let script = format!(
            r#"#!/bin/sh
read line
[ "$1 $2 $3 $4" = 'mcp --attach {port} --token-file' ] && [ -r "$5" ] && [ "$line" = '{PING}' ] || exit 1
printf '%s' "$5" >{}
echo '{{"jsonrpc":"2.0","id":1,"result":{{}}}}'
"#,
            shell_arg(&used_grant.display().to_string())
        );
        std::fs::write(&cli, script).unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(ping_relay(Some(&app_exe), &relay), Ok(()));
        let used_grant = std::fs::read_to_string(used_grant).unwrap();
        assert!(!Path::new(&used_grant).exists(), "the probe grant is cleaned up");
    }

    #[cfg(unix)]
    #[test]
    fn macos_cli_uses_the_documented_archive_and_homebrew_locations() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let brew = dir.path().join("brew");
        let manual = home.join(".local/bin/rustgis-cli");
        let formula = brew.join("opt/rustgis-cli/bin/rustgis-cli");
        assert_eq!(macos_cli(Some(&home), &brew), None);
        std::fs::create_dir_all(formula.parent().unwrap()).unwrap();
        std::fs::write(&formula, "").unwrap();
        assert_eq!(macos_cli(Some(&home), &brew), Some(formula));
        std::fs::create_dir_all(manual.parent().unwrap()).unwrap();
        std::fs::write(&manual, "").unwrap();
        assert_eq!(macos_cli(Some(&home), &brew), Some(manual));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn appimage_agent_commands_use_the_image_after_unmount() {
        use std::os::unix::fs::PermissionsExt;
        let mount = tempfile::tempdir().unwrap();
        let run = mount.path().join("AppRun");
        std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packaging/linux/AppRun"), &run).unwrap();
        let bin = mount.path().join("usr/bin");
        std::fs::create_dir_all(&bin).unwrap();
        for (name, script) in [("rustgis", r#"printf '%s' "$RUSTGIS_APPIMAGE""#), ("rustgis-cli", r#"printf '%s' "$*""#)] {
            let path = bin.join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let launch = |appimage: Option<&str>, appdir: Option<&Path>, inherited_marker: Option<&str>, args: &[&str]| {
            let mut cmd = std::process::Command::new("/bin/sh");
            cmd.arg(&run).args(args);
            match appimage {
                Some(path) => {
                    cmd.env("APPIMAGE", path);
                }
                None => {
                    cmd.env_remove("APPIMAGE");
                }
            }
            match appdir {
                Some(path) => {
                    cmd.env("APPDIR", path);
                }
                None => {
                    cmd.env_remove("APPDIR");
                }
            }
            match inherited_marker {
                Some(path) => {
                    cmd.env("RUSTGIS_APPIMAGE", path);
                }
                None => {
                    cmd.env_remove("RUSTGIS_APPIMAGE");
                }
            }
            let result = cmd.output().unwrap();
            assert!(result.status.success());
            String::from_utf8(result.stdout).unwrap()
        };
        let saved = launch(Some("/opt/My GIS/RustGIS.AppImage"), Some(mount.path()), None, &[]);
        let image = cli_with(Some(std::ffi::OsStr::new(&saved)), Some(&bin.join("rustgis")));
        assert_eq!(image, "/opt/My GIS/RustGIS.AppImage");
        assert_eq!(
            launch(Some("/opt/My GIS/RustGIS.AppImage"), Some(mount.path()), None, &["mcp", "--attach", "9000"]),
            "mcp --attach 9000"
        );
        assert_eq!(
            launch(Some("/opt/My GIS/RustGIS.AppImage"), Some(mount.path()), None, &["mcp-register", "--client", "claude"]),
            "mcp-register --client claude"
        );
        // An extracted AppDir run without a matching APPDIR clears any foreign APPIMAGE or stale RUSTGIS_APPIMAGE.
        let other = tempfile::tempdir().unwrap();
        assert_eq!(launch(None, None, Some("/opt/Old/RustGIS.AppImage"), &[]), "");
        assert_eq!(launch(Some("/opt/Other.AppImage"), None, Some("/opt/Old/RustGIS.AppImage"), &[]), "");
        assert_eq!(launch(Some("/opt/Other.AppImage"), Some(other.path()), Some("/opt/Old/RustGIS.AppImage"), &[]), "");
        assert_eq!(cli_with(None, Some(&bin.join("rustgis"))), bin.join("rustgis-cli").display().to_string());
        // If RUSTGIS_APPIMAGE is set to an invalid or relative value, never leak a temporary mount sibling.
        assert_eq!(cli_with(Some(std::ffi::OsStr::new("")), Some(&bin.join("rustgis"))), CLI_NAME);
        assert_eq!(cli_with(Some(std::ffi::OsStr::new("relative/RustGIS.AppImage")), Some(&bin.join("rustgis"))), CLI_NAME);
        drop(mount);
        assert!(!run.exists(), "temporary AppImage mount must be gone before checking saved commands");
        for line in register_commands(&image, &copied_attach_args(9000)) {
            assert!(line.ends_with("'/opt/My GIS/RustGIS.AppImage' mcp --attach 9000"), "{line}");
        }
        assert_eq!(appimage_command(Path::new("")), CLI_NAME);
        assert_eq!(appimage_command(Path::new("relative/RustGIS.AppImage")), CLI_NAME);
    }

    #[test]
    fn copyable_program_paths_are_literal_shell_arguments() {
        #[cfg(not(windows))]
        {
            let value = r#"space path/'"$(printf BAD)`printf BAD`\agent"#;
            let script = format!("printf '%s' {}", shell_arg(value));
            let result = std::process::Command::new("/bin/sh").args(["-c", &script]).output().unwrap();
            assert!(result.status.success());
            assert_eq!(String::from_utf8(result.stdout).unwrap(), value);
        }
        #[cfg(windows)]
        {
            assert_eq!(shell_arg("C:\\a'b\\$file.exe"), "'C:\\a''b\\$file.exe'");
            // The same in PowerShell and in Git Bash.
            assert_eq!(shell_arg("C:\\O'Brien\\a b.exe"), "\"C:\\O'Brien\\a b.exe\"");
            assert_eq!(shell_arg("\\\\server\\O'Brien\\a.exe"), "'\\\\server\\O''Brien\\a.exe'");
        }
        // PowerShell treats typographic single and double quotes as string delimiters too.
        assert_eq!(shell_arg_windows("C:\\a'b\\$file.exe"), "'C:\\a''b\\$file.exe'");
        assert_eq!(shell_arg_windows("C:\\O'Brien\\a b.exe"), "\"C:\\O'Brien\\a b.exe\"");
        assert_eq!(shell_arg_windows("C:\\O\u{2019}Brien\\a b.exe"), "\"C:\\O\u{2019}Brien\\a b.exe\"");
        assert_eq!(shell_arg_windows("\\\\server\\O'Brien\\a.exe"), "'\\\\server\\O''Brien\\a.exe'");
        assert_eq!(shell_arg_windows("C:\\O'Brien\\"), "'C:\\O''Brien\\'");
        for sq in PS_SINGLE_QUOTES {
            let with_dollar = format!("C:\\a{sq}b\\$file.exe");
            assert_eq!(shell_arg_windows(&with_dollar), format!("'C:\\a{sq}{sq}b\\$file.exe'"));
            for dq in PS_DOUBLE_QUOTES {
                let both = format!("C:\\a{sq}b\\{dq}c{dq}\\cli.exe");
                assert_eq!(shell_arg_windows(&both), format!("'C:\\a{sq}{sq}b\\{dq}c{dq}\\cli.exe'"));
            }
        }
    }
}
