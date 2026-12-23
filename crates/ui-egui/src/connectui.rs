//! "Connect my agent" (desktop), a view of the AI Assistant pane for using an agent the user
//! already has. Ticking "Let your Agents Control RustGIS" turns on the MCP relay
//! ([`rustgis_assistant::relay`]): AI agents on this computer that connect (Claude Code, Codex,
//! Cursor…) work on the open map using the access level the user chose. While the
//! relay runs, the view shows who is connected, tests the connection and gives what an agent needs
//! to connect. The choice is remembered: the relay starts with the app. An empty conversation
//! offers the view once when an agent is installed here; nothing is turned on for the user.

use std::path::{Path, PathBuf};
use std::time::Duration;

use egui::RichText;
use rustgis_assistant::AssistantAccess;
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
    outcome: Slot<Result<(), String>>,
}

#[derive(Default)]
pub struct ConnectState {
    /// The choice, once read from the preferences.
    on: Option<bool>,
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

/// Literal argument syntax for the shell named beside the copyable command.
fn shell_arg(text: &str) -> String {
    #[cfg(windows)]
    let escaped = text.replace('\'', "''");
    #[cfg(not(windows))]
    let escaped = text.replace('\'', "'\\''");
    format!("'{escaped}'")
}

/// The installed CLI, or its name for the agent to look up in its environment.
fn cli() -> String {
    installed_cli(std::env::current_exe().ok().as_deref()).map_or_else(|| CLI_NAME.to_string(), |p| p.display().to_string())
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
/// Settings open under it close, so Back to the conversation shows the conversation, not them;
/// a startup key read still running doesn't open them under it as it ends (`poll_keys`).
pub(crate) fn open_view(app: &mut RustGisApp) {
    app.assistant.settings = false;
    app.connect.view = true;
}

/// The pane's way into the view, under the model's name, with whether agents can connect or are.
pub(crate) fn entry(app: &mut RustGisApp, ui: &mut egui::Ui, t: &Tokens) {
    ui.horizontal(|ui| {
        let hint = tl!("Use Claude Code, Codex or another agent you already have on this map");
        let button = egui::Button::new(RichText::new(tl!("Connect my agent")).small()).selected(app.connect.view);
        if ui.add(button).on_hover_text(hint).clicked() {
            app.connect.view = !app.connect.view;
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

/// The view: what connecting an agent means, the switch that lets agents in, and while they can
/// connect, who is connected, the connection test and what to give an agent.
pub(crate) fn view(app: &mut RustGisApp, ui: &mut egui::Ui, t: &Tokens) {
    if ui.button(tl!("Back to the conversation")).clicked() {
        app.connect.view = false;
    }
    ui.add_space(4.0);
    ui.label(RichText::new(tl!("Connect my agent")).font(semibold(14.0)));
    ui.label(
        RichText::new(tl!(
            "Keep using Claude Code, Codex, Cursor or another agent in its own terminal or app, with its own sign-in. It works on the map open here with RustGIS's tools."
        ))
        .small(),
    );
    ui.label(
        RichText::new(tl!(
            "The agent's own shell, files and web access follow that agent's permissions. RustGIS controls only what it does through RustGIS."
        ))
        .small()
        .color(t.text_dim),
    );
    ui.add_space(4.0);
    switch(app, ui);
    if let Some(e) = &app.connect.error {
        ui.label(RichText::new(e).small().color(t.red));
    }
    // Also while the relay runs by the MCP Relay command alone.
    if app.relay.is_none() && app.file_bridge.is_none() {
        return;
    }
    status(app, ui, t);
    instructions(app, ui);
}

/// "Let your Agents Control RustGIS", and under it full access while ticked.
fn switch(app: &mut RustGisApp, ui: &mut egui::Ui) {
    let mut on = enabled(app);
    let hint = tl!(
        "Connected agents and scripts sent through the file bridge can work on the open map. The choice is remembered across launches; Full access lasts until RustGIS closes."
    );
    if ui.checkbox(&mut on, tl!("Let your Agents Control RustGIS")).on_hover_text(hint).changed() {
        app.connect.on = Some(on);
        app.connect.error = None;
        save_pref(app, PREF, if on { "on" } else { "off" });
        if on {
            answer_offer(app);
            // The relay not started (the port is taken, say): with the file bridge agents stay
            // on; without, the box and the remembered choice go back off.
            let bridge = start_bridge(app);
            let relay = app.run("ui.mcpRelay", json!({})).map(|_| ());
            started(app, relay, bridge);
            if let Some(relay) = &app.relay {
                relay.set_connected_access(access(app));
            }
            start_http(app);
            on = enabled(app);
        } else if let Err(e) = app.run("ui.mcpRelay", json!({"stop": true})) {
            app.connect.error = Some(e);
        }
    }
    if on && let Some(level) = crate::assistant::outside_access_picker(ui, tl!("Connected agent access"), access(app)) {
        app.connect.access = Some(level);
        crate::assistant::save_outside_access(app, ACCESS_PREF, level);
        if let Some(relay) = &app.relay {
            relay.set_connected_access(level);
        }
        if let Some(bridge) = &app.file_bridge {
            bridge.set_access(level);
        }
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

/// Who is connected, what an agent did last, and the connection test.
fn status(app: &mut RustGisApp, ui: &mut egui::Ui, t: &Tokens) {
    let Some(relay) = app.relay.clone() else { return };
    ui.separator();
    ui.label(RichText::new(tl!("Connection")).font(semibold(12.5)));
    // A test of a relay since stopped or moved says nothing about this one.
    if app.connect.test.as_ref().is_some_and(|test| test.port != relay.port()) {
        app.connect.test = None;
    }
    let outcome = app.connect.test.as_ref().map(|test| test.outcome.lock().ok().and_then(|o| o.clone()));
    let testing = matches!(outcome, Some(None));
    let names = relay.client_names();
    let n = relay.attached_clients().max(names.len());
    let count = n.to_string();
    let said = if n == 0 {
        tl!("No agent is connected.").to_string()
    } else if names.is_empty() {
        crate::i18n::fmt("Connected agents: {n}", &[("n", &count)])
    } else {
        crate::i18n::fmt("Connected agents: {n} ({names})", &[("n", &count), ("names", &names.join(", "))])
    };
    ui.label(RichText::new(said).small().color(if n > 0 { t.green } else { t.text }));
    connection_activity(ui, t, n, relay.last_action());
    ui.horizontal_wrapped(|ui| {
        let hint = tl!("Starts rustgis-cli as your agent would and asks this app for an answer. It doesn't check the agent's own setup.");
        if ui.add_enabled(!testing, egui::Button::new(tl!("Test connection"))).on_hover_text(hint).clicked() {
            start_test(app, relay, ui.ctx());
        }
        if testing {
            ui.spinner();
        }
    });
    match outcome.flatten() {
        Some(Ok(())) => {
            ui.label(RichText::new(tl!("Test passed: rustgis-cli reached this app.")).small().color(t.green));
        }
        Some(Err(e)) => {
            crate::diagnosticlog::error_sentence(
                ui,
                &e,
                |error| crate::i18n::fmt("Test failed: {error}", &[("error", error)]),
                |text| text.small().color(t.red),
            );
        }
        None => {}
    }
}

/// The last call and the notes that explain the two ways an agent reaches this relay.
fn connection_activity(ui: &mut egui::Ui, t: &Tokens, attached: usize, last: Option<rustgis_assistant::relay::Action>) {
    if let Some(last) = last.as_ref() {
        let secs = last.at.elapsed().as_secs().to_string();
        let args = [("call", last.detail.as_str()), ("secs", secs.as_str())];
        let text = if last.ok {
            crate::i18n::fmt("Last agent call: {call} ({secs} s ago)", &args)
        } else {
            crate::i18n::fmt("Last agent call failed: {call} ({secs} s ago)", &args)
        };
        ui.label(RichText::new(text).small().color(if last.ok { t.text_dim } else { t.red }));
        // The age counts while it is shown.
        ui.ctx().request_repaint_after(Duration::from_secs(1));
    }
    if attached == 0 {
        if last.is_none() {
            ui.label(RichText::new(tl!("An agent connects when it starts, once RustGIS is added to it.")).small().color(t.text_dim));
        }
        ui.label(RichText::new(tl!("One that uses HTTP doesn't stay connected: only its calls show here.")).small().color(t.text_dim));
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
    app.connect.test = Some(Test { port, outcome });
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
        let message = tl!(
            "Install rustgis-cli with brew install opengeos/rustgis/rustgis-cli in the standard Homebrew location, or place the release's rustgis-cli in ~/.local/bin."
        );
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

/// What an agent needs to connect: the file bridge's files, the MCP server's configuration and
/// the lines that register it.
fn instructions(app: &RustGisApp, ui: &mut egui::Ui) {
    ui.separator();
    // Agents that can't use MCP: a script written to a file.
    let bridge = |ui: &mut egui::Ui| {
        if let Some(bridge) = &app.file_bridge {
            let (command, result) = (bridge.command_path().display().to_string(), bridge.result_path().display().to_string());
            ui.label(RichText::new(tl!("Agents without MCP can write a script (one command per line) to:")).small());
            copyable(ui, &command, tl!("Copy script path"));
            ui.label(RichText::new(tl!("RustGIS runs it and writes the outcome to:")).small());
            copyable(ui, &result, tl!("Copy result path"));
        }
    };
    let Some(port) = app.relay.as_ref().map(|r| r.port()) else {
        bridge(ui);
        return;
    };
    // What an agent needs: RustGIS's MCP server, attached to this app.
    let cli = cli();
    let args = copied_attach_args(port);
    let config = serde_json::to_string_pretty(&json!({"mcpServers": {"rustgis-app": {"command": cli, "args": args}}})).unwrap_or_default();
    let hint = if cfg!(windows) {
        tl!("Or run in PowerShell, for Claude Code or Codex:")
    } else {
        tl!("Or run in a POSIX shell, for Claude Code or Codex:")
    };
    ui.label(RichText::new(tl!("Add this MCP server to your agent:")).small());
    copyable(ui, &config, tl!("Copy MCP configuration"));
    ui.label(RichText::new(hint).small());
    let [claude, codex] = register_commands(&cli, &args);
    copyable(ui, &claude, tl!("Copy Claude Code command"));
    copyable(ui, &codex, tl!("Copy Codex command"));
    if port == rustgis_assistant::relay::DEFAULT_PORT {
        let note = crate::i18n::fmt(
            "If your agent sets RUSTGIS_MCP_PORT to another port, add {port} after --attach to connect here.",
            &[("port", &port.to_string())],
        );
        ui.label(RichText::new(note).small());
    }
    // Clients that speak MCP over HTTP: registered with the stable token, kept off the screen.
    if let Some(http) = app.relay.as_ref().and_then(|r| r.http_port()) {
        let text = crate::i18n::fmt("Or, for agents that use MCP over HTTP (port {port}):", &[("port", &http.to_string())]);
        ui.label(RichText::new(text).small());
        // PowerShell runs a quoted program only through its call operator.
        let call = if cfg!(windows) { "& " } else { "" };
        let quoted = shell_arg(&cli);
        let mut register = format!("{call}{quoted} mcp-register --client claude");
        if http != rustgis_assistant::relay::HTTP_PORT {
            register.push_str(&format!(" --port {http}"));
        }
        copyable(ui, &register, tl!("Copy HTTP registration command"));
    }
    bridge(ui);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// HTTP agents leave their last call behind, but not an attachment; their explanation stays
    /// until another agent is attached, while the start-up explanation is only shown beforehand.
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
        const START: &str = "An agent connects when it starts, once RustGIS is added to it.";
        const HTTP: &str = "One that uses HTTP doesn't stay connected: only its calls show here.";
        h.get_by_label(START);
        h.get_by_label(HTTP);

        h.state_mut().1 = true;
        h.run_steps(2);
        assert!(h.query_by_label(START).is_none(), "the start-up note remains after the first call");
        h.get_by_label(HTTP);

        h.state_mut().0 = 1;
        h.run_steps(2);
        assert!(h.query_by_label(HTTP).is_none(), "the HTTP note remains while an agent is attached");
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
        // An explicit stop ends the bridge with the choice.
        app.run("ui.mcpRelay", json!({"stop": true})).unwrap();
        assert!(app.file_bridge.is_none() && !enabled(&app));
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
        app.connect.test = Some(Test { port, outcome });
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

    /// The pane's "Connect my agent" shows without opening the settings, opens the view, and the
    /// lines the view copies are the ones that register RustGIS with its relay.
    #[test]
    fn the_pane_leads_to_the_commands_to_copy() {
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.connect.detected = Some(Vec::new());
        app.run("ui.pane.assistant", serde_json::Value::Null).unwrap();
        let mut h = window(app);
        assert!(!h.state().assistant.settings);
        h.get_by_label("Connect my agent").click();
        h.run_steps(3);
        assert!(h.query_by_label("Let your Agents Control RustGIS").is_some());
        assert!(h.query_by_label("Test connection").is_none(), "nothing to test while nothing listens");
        assert!(h.state().relay.is_none(), "opening the view turns nothing on");
        h.state_mut().run("ui.mcpRelay", json!({"port": 0})).unwrap();
        h.run_steps(3);
        h.get_by_label("No agent is connected.");
        let port = h.state().relay.as_ref().unwrap().port();
        let expected = register_commands(&cli(), &copied_attach_args(port));
        assert!(expected[0].starts_with("claude mcp add rustgis-app -- "), "{expected:?}");
        assert!(expected[0].ends_with(&format!(" mcp --attach {port}")), "{expected:?}");
        for (button, line) in [("Copy Claude Code command", &expected[0]), ("Copy Codex command", &expected[1])] {
            h.get_by_label(button).click();
            h.step();
            let copied = h.output().platform_output.commands.iter().any(|c| matches!(c, egui::OutputCommand::CopyText(t) if t == line));
            assert!(copied, "button {button} didn't copy {line}");
        }
        h.get_by_label("Back to the conversation").click();
        h.run_steps(3);
        assert!(!h.state().connect.view);
        assert!(h.query_by_label("Let your Agents Control RustGIS").is_none());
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
        assert_eq!(shell_arg("C:\\a'b\\$file.exe"), "'C:\\a''b\\$file.exe'");
    }
}
