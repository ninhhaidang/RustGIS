//! Agent threads on this computer (desktop). The assistant hands tasks to coding agents through
//! ACP ([`rustgis_assistant::acp`]); each task starts a thread that works in the background while
//! the conversation goes on, with a small window showing what it does and asking the user what it
//! asks. When it finishes, its report goes to the assistant, and the thread waits for follow-ups
//! with what it did in its context. Several threads can work at once.
//!
//! Threads end with a new conversation, when the user closes them, or after half an hour idle.

use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use egui::{Align, Layout, RichText, Ui, vec2};
use rustgis_assistant::{
    AssistantAccess,
    acp::{self, AgentSpec, Choice, Event, Permission},
};

use crate::RustGisApp;
use crate::localagents::{PreparedRun, Run};
use crate::theme::{Tokens, semibold};

/// How long a thread may wait for a follow-up before it's closed.
const IDLE_LIMIT: Duration = Duration::from_secs(30 * 60);

/// A line in a thread's window.
enum Feed {
    /// A task it was given.
    Task(String),
    Said(String),
    Tool(String),
    Plan(String),
    Status(String),
}

struct ThreadRun {
    id: String,
    label: &'static str,
    run: Run,
    chat: Chat,
    window: bool,
    /// The newest of its RustGIS actions seen waiting (their ids only grow): the window opens when
    /// a newer one waits, so Hide still works while the same ones wait.
    map_seen: Option<u64>,
}

/// The most entries a chat keeps (the oldest go first).
const MAX_FEED: usize = 500;

/// Transcript and approval UI shared by a delegated window and a direct chat.
struct Chat {
    feed: Vec<Feed>,
    requests: Vec<Permission>,
    working: bool,
    /// When the task started, or when it went idle.
    since: web_time::Instant,
}

impl Default for Chat {
    fn default() -> Self {
        Self { feed: Vec::new(), requests: Vec::new(), working: false, since: web_time::Instant::now() }
    }
}

impl Chat {
    fn task(&mut self, task: String) {
        self.working = true;
        self.since = web_time::Instant::now();
        self.feed(Feed::Task(task));
    }

    fn ended(&mut self) {
        self.working = false;
        self.requests.clear();
        self.since = web_time::Instant::now();
    }

    fn poll(&mut self, run: &Run, auto: bool) -> (Option<(String, bool)>, bool) {
        // Automatic approval allows once; requests without a once-only option wait for
        // the user's decision.
        if auto {
            self.requests.retain(|p| {
                if p.can_once {
                    run.answer(p, Choice::Allow);
                    false
                } else {
                    true
                }
            });
        }
        let mut done = None;
        let mut asked = false;
        for event in run.events() {
            match event {
                Event::Permission(p) if auto && p.can_once => run.answer(&p, Choice::Allow),
                Event::Permission(p) => {
                    self.requests.push(p);
                    asked = true;
                }
                Event::Text(s) => self.feed(Feed::Said(s)),
                Event::Tool(s) => self.feed(Feed::Tool(s)),
                Event::Plan(p) => self.feed(Feed::Plan(p.join(" · "))),
                Event::Done { report, error } => {
                    self.ended();
                    done = Some((report, error));
                }
                Event::ModelChangeFailed => self.feed(Feed::Status(tl!("The agent did not confirm the model change.").into())),
                Event::Closed => self.ended(),
            }
        }
        (done, asked)
    }

    fn feed(&mut self, f: Feed) {
        if self.feed.len() >= MAX_FEED {
            self.feed.remove(0);
        }
        self.feed.push(f);
    }
}

/// The threads, and whether they started the relay (and stop it when the last one ends).
#[derive(Default)]
pub struct Threads {
    runs: Vec<ThreadRun>,
    relay_ours: bool,
    pane: Option<Pane>,
    starting_jobs: Vec<StartupJob>,
}

struct StartupJob {
    launch_claimed: Arc<AtomicBool>,
    worker: std::thread::JoinHandle<()>,
}

impl Threads {
    /// How many threads there are, working or waiting for a follow-up.
    pub(crate) fn count(&self) -> usize {
        self.runs.len() + usize::from(self.pane.as_ref().is_some_and(Pane::live))
    }

    /// Publish the shared approval setting synchronously to every live ACP session.
    pub(crate) fn set_access(&self, access: AssistantAccess) {
        for t in &self.runs {
            t.run.set_access(access);
        }
        if let Some(run) = self.pane.as_ref().and_then(|p| p.run.as_ref()) {
            run.set_access(access);
        }
    }
}

/// Put the real process fixture into the same live-thread collection the checkbox updates.
#[cfg(test)]
pub(crate) fn insert_test_run(app: &mut RustGisApp, run: Run) {
    app.assistant.threads.runs.push(ThreadRun {
        id: "goose-1".into(),
        label: "goose",
        run,
        chat: Chat { working: true, ..Chat::default() },
        window: false,
        map_seen: None,
    });
}

impl Threads {
    /// Whether a thread works or waits for an answer: its line stays in view.
    pub(crate) fn at_work(&self) -> bool {
        self.runs.iter().any(|t| t.chat.working || !t.chat.requests.is_empty() || !t.run.map_approvals().is_empty())
    }
}

impl Drop for Threads {
    fn drop(&mut self) {
        // Ordinary Close/New conversation clears runs without blocking. Actual application
        // shutdown also waits for cleanup workers, so no child is abandoned on process exit.
        self.runs.clear();
        self.pane = None;
        for job in self.starting_jobs.drain(..) {
            // Claim the launch if the worker is still resolving paths or creating its work
            // folder. It can finish on its own, but it can no longer spawn a child.
            if job.launch_claimed.swap(true, Ordering::AcqRel) {
                let _ = job.worker.join();
            }
        }
        crate::localagents::finish_stops();
    }
}

pub(crate) const CLI_NAME: &str = if cfg!(windows) { "rustgis-cli.exe" } else { "rustgis-cli" };

/// The CLI shipped beside the app.
pub(crate) fn cli_beside(app_exe: &Path) -> Option<PathBuf> {
    let cli = app_exe.with_file_name(CLI_NAME);
    cli.is_file().then_some(cli)
}

/// The CLI of the running app: beside it, or where the macOS installs put it (the same lookup as
/// the connection test's, so the two never disagree).
pub(crate) fn cli() -> Option<PathBuf> {
    crate::connectui::installed_cli(std::env::current_exe().ok().as_deref())
}

/// Starts the tasks the assistant handed out, passes on what threads did, asked and reported,
/// and gives the assistant the reports once it's free.
pub fn poll(app: &mut RustGisApp, ctx: &egui::Context) {
    // Apply restored/programmatic setting changes before queued tasks or follow-ups start.
    let access = app.assistant.agents_access;
    let auto = access == AssistantAccess::Full;
    app.assistant.threads.set_access(access);
    let delegations = app.assistant.agent.as_mut().map(|a| a.take_delegations()).unwrap_or_default();
    for d in delegations {
        start(app, d, ctx);
    }
    poll_pane(app, ctx);
    let (mut reports, mut closed) = (Vec::new(), Vec::new());
    for t in &mut app.assistant.threads.runs {
        let newest = t.run.map_approvals().iter().map(|a| a.id).max();
        if newest > t.map_seen {
            t.window = true;
            t.map_seen = newest;
        }
        let (done, asked) = t.chat.poll(&t.run, auto);
        if let Some((report, error)) = done {
            t.window = !t.run.map_approvals().is_empty();
            reports.push((t.id.clone(), format!("{report}\n\n(Its files: {})", t.run.work.display()), error));
        } else if asked {
            t.window = true;
        }
        if !t.chat.working && (t.run.finished() || t.chat.since.elapsed() > IDLE_LIMIT) {
            closed.push(t.id.clone());
        }
    }
    if let Some(agent) = app.assistant.agent.as_mut() {
        for (id, report, error) in reports {
            agent.thread_report(&id, report, error);
        }
    }
    for id in closed {
        close(app, &id);
    }
    // Hold delegated reports only while the direct ACP session is active. The pane
    // keeps its transcript after Stop, exit or closure, but that cannot block delivery.
    // An AI only looked at doesn't get them either: they wait for the one chosen.
    let tried = app.assistant.config().is_some_and(|c| crate::assistantstart::only_tried(app, &c.provider));
    if !tried && !app.assistant.threads.pane.as_ref().is_some_and(Pane::live) {
        deliver(app, ctx);
    }
}

/// The threads' reports, to the assistant once it's free.
fn deliver(app: &mut RustGisApp, ctx: &egui::Context) {
    let Some(mut agent) = app.assistant.agent.take() else { return };
    let step = agent.deliver(&app.session);
    app.assistant.agent = Some(agent);
    if let Some(step) = step {
        crate::assistant::follow(app, step, ctx);
    }
}

/// Starts a thread on a task, or sends a follow-up to one.
fn start(app: &mut RustGisApp, d: rustgis_assistant::agent::Delegation, ctx: &egui::Context) {
    crate::assistant::notice_agent_access_upgrade(app);
    if d.follow_up {
        let access = app.assistant.agents_access;
        let sent = app.assistant.threads.runs.iter_mut().find(|t| t.id == d.thread).is_some_and(|t| {
            let sent = !t.chat.working && t.run.follow_up(&d.task, access);
            if sent {
                t.window = true;
                t.chat.task(d.task.clone());
            }
            sent
        });
        if !sent {
            fail(app, &d.thread, format!("{} couldn't take the follow-up: its thread has ended.", d.agent.label));
        }
        return;
    }
    let started = ensure_relay(app).and_then(|relay| {
        let (command, cli, work) = launch_details(d.agent)?;
        Run::start(d.agent, &command, &d.task, &relay, &cli, work, app.assistant.agents_access, ctx.clone())
    });
    match started {
        Ok(run) => app.assistant.threads.runs.push(ThreadRun {
            id: d.thread,
            label: d.agent.label,
            run,
            chat: Chat { feed: vec![Feed::Task(d.task)], working: true, ..Chat::default() },
            window: true,
            map_seen: None,
        }),
        Err(e) => fail(app, &d.thread, e),
    }
}

/// Agent windows and the pane share the same listener and its lifetime.
fn ensure_relay(app: &mut RustGisApp) -> Result<rustgis_assistant::relay::Relay, String> {
    if app.relay.is_none() {
        app.run("ui.mcpRelay", serde_json::json!({}))?;
        app.assistant.threads.relay_ours = app.relay.is_some();
    }
    app.relay.clone().ok_or_else(|| tl!("The MCP relay couldn't start.").into())
}

fn launch_details(spec: &AgentSpec) -> Result<(Vec<String>, PathBuf, PathBuf), String> {
    let command = acp::command(spec).ok_or_else(|| {
        let message = if spec.adapter.is_some() {
            "{agent} or the Node.js needed for its ACP adapter wasn't found. Install it and try again."
        } else {
            "{agent} wasn't found. Install it and try again."
        };
        crate::i18n::fmt(message, &[("agent", spec.label)])
    })?;
    let cli = cli().ok_or(if cfg!(target_os = "macos") {
        tl!("rustgis-cli isn't beside RustGIS or where the macOS installs put it")
    } else {
        tl!("rustgis-cli isn't beside RustGIS")
    })?;
    let work = crate::localagents::work_folder(spec.id)?;
    Ok((command, cli, work))
}

/// A thread that couldn't do its task: the assistant hears why, and the thread is gone.
fn fail(app: &mut RustGisApp, id: &str, why: String) {
    if let Some(agent) = app.assistant.agent.as_mut() {
        agent.thread_report(id, why, true);
    }
    close(app, id);
}

/// Ends a thread (stopping its agent and everything it started).
fn close(app: &mut RustGisApp, id: &str) {
    app.assistant.threads.runs.retain(|t| t.id != id);
    if let Some(agent) = app.assistant.agent.as_mut() {
        agent.thread_closed(id);
    }
    stop_relay_if_unused(app);
}

/// Stops a working thread at the user's word: the assistant hears that, and the thread ends.
fn stop(app: &mut RustGisApp, id: &str) {
    let label = app.assistant.threads.runs.iter().find(|t| t.id == id).map(|t| t.label).unwrap_or_default();
    let working = app.assistant.threads.runs.iter().any(|t| t.id == id && t.chat.working);
    if working && let Some(agent) = app.assistant.agent.as_mut() {
        agent.thread_report(id, crate::i18n::fmt("{agent} was stopped by you.", &[("agent", label)]), true);
    }
    close(app, id);
}

/// The relay another part of the app started and is done with: stopped, or once the last agent
/// using it ends.
pub(crate) fn hand_relay_back(app: &mut RustGisApp) {
    app.assistant.threads.relay_ours = app.relay.is_some();
    stop_relay_if_unused(app);
}

fn stop_relay_if_unused(app: &mut RustGisApp) {
    if app.assistant.threads.count() == 0 && std::mem::take(&mut app.assistant.threads.relay_ours) && !crate::connectui::enabled(app) {
        // Started for the agents, not asked for: it stops without a notice, as `ui.mcpRelay`
        // with `stop` does otherwise.
        if let Some(relay) = app.relay.take() {
            relay.stop();
        }
    }
}

/// Ends every thread (a new conversation).
pub fn end_all(app: &mut RustGisApp) {
    app.assistant.threads.runs.clear();
    use_builtin(app);
}

fn clock(since: web_time::Instant) -> String {
    let secs = since.elapsed().as_secs();
    format!("{}:{:02}", secs / 60, secs % 60)
}

/// The threads in the assistant pane: each one's state, Show or Hide its window, and Close.
pub fn list(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    if app.assistant.threads.runs.is_empty() {
        return;
    }
    let mut close_id = None;
    ui.label(RichText::new(tl!("Agent threads")).small().strong());
    for th in &mut app.assistant.threads.runs {
        ui.horizontal(|ui| {
            let (state, color) = if !th.chat.requests.is_empty() || !th.run.map_approvals().is_empty() {
                (tl!("Waiting for your answer").to_string(), t.amber)
            } else if th.chat.working {
                (format!("{} {}", tl!("Working"), clock(th.chat.since)), t.accent_text)
            } else {
                (tl!("Idle").to_string(), t.text_dim)
            };
            ui.label(RichText::new(format!("{} · {}", th.id, th.label)).small());
            ui.label(RichText::new(state).small().color(color));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.small_button("×").on_hover_text(tl!("Close thread")).clicked() {
                    close_id = Some(th.id.clone());
                }
                if th.chat.working || !th.chat.requests.is_empty() || !th.run.map_approvals().is_empty() {
                    let label = if th.window { tl!("Hide") } else { tl!("Show") };
                    if ui.small_button(label).clicked() {
                        th.window = !th.window;
                    }
                }
            });
        });
    }
    ui.add_space(4.0);
    if let Some(id) = close_id {
        stop(app, &id);
    }
    if app.assistant.threads.runs.iter().any(|th| th.chat.working || !th.run.map_approvals().is_empty()) {
        ui.ctx().request_repaint_after(Duration::from_millis(500));
    }
}

/// A small window for each working thread: what its agent says and does, what it asks, and Stop.
pub fn windows(app: &mut RustGisApp, ctx: &egui::Context) {
    if app.assistant.threads.runs.is_empty() {
        return;
    }
    let t = Tokens::get(ctx);
    let screen = ctx.content_rect();
    let mut stop_id = None;
    for (i, th) in app.assistant.threads.runs.iter_mut().enumerate() {
        if !th.window || !(th.chat.working || !th.chat.requests.is_empty() || !th.run.map_approvals().is_empty()) {
            continue;
        }
        let offset = 28.0 * i as f32;
        let mut open = true;
        egui::Window::new(format!("{} · {}", th.label, th.id))
            .id(egui::Id::unique(("acp_thread", th.id.as_str())))
            .open(&mut open)
            .collapsible(true)
            .resizable(true)
            .default_size(vec2(380.0, 320.0))
            .default_pos(egui::pos2(screen.right() - 400.0 - offset, screen.bottom() - 380.0 - offset))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new(clock(th.chat.since)).small().color(t.text_dim));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button(tl!("Stop")).clicked() {
                            stop_id = Some(th.id.clone());
                        }
                        if ui.small_button(tl!("Open folder")).clicked() {
                            let _ = crate::open_with_system(&th.run.work);
                        }
                    });
                });
                th.chat.approvals(ui, &t, &app.session.registry, &th.run);
                ui.separator();
                egui::ScrollArea::vertical().stick_to_bottom(true).auto_shrink([false, false]).show(ui, |ui| th.chat.transcript(ui, &t));
            });
        // Closing the window hides it; the thread goes on (Show brings it back).
        if !open {
            th.window = false;
        }
    }
    if let Some(id) = stop_id {
        stop(app, &id);
    }
    // Clocks and feeds move without input.
    ctx.request_repaint_after(Duration::from_millis(500));
}

impl Chat {
    fn approvals(&mut self, ui: &mut Ui, t: &Tokens, registry: &rustgis_engine::Registry, run: &Run) {
        let frame = egui::Frame::NONE.fill(t.amber.gamma_multiply(0.15)).corner_radius(6).inner_margin(8);
        let pending = run.map_approvals();
        if let Some(p) = pending.first() {
            frame.show(ui, |ui| {
                ui.push_id(p.id, |ui| {
                    if let Some(allow) = crate::approvalcard::agent_request(ui, registry, &p.reviews, pending.len()) {
                        run.answer_map(p.id, allow);
                    }
                });
            });
        }
        if let Some(p) = self.requests.first() {
            let answer = ui
                .push_id(&p.id, |ui| {
                    frame
                        .stroke(egui::Stroke::new(1.0, t.amber))
                        .show(ui, |ui| {
                            ui.label(RichText::new(tl!("An agent on this computer asks to:")).font(semibold(12.5)));
                            ui.label(RichText::new(&p.title).small());
                            if !p.detail.is_empty() {
                                // The whole input (up to 4 KB), scrolled rather than cut.
                                egui::ScrollArea::vertical().max_height(160.0).show(ui, |ui| {
                                    ui.label(RichText::new(&p.detail).monospace().small());
                                });
                            }
                            if !p.can_once {
                                ui.label(tl!("This request has no one-time allow option."));
                            }
                            ui.horizontal_wrapped(|ui| {
                                let mut choice = None;
                                if crate::widgets::primary_button(ui, tl!("Allow"), p.can_once && p.complete, vec2(70.0, 26.0)).clicked() {
                                    choice = Some(Choice::Allow);
                                }
                                if p.can_always && ui.add_enabled(p.complete, egui::Button::new(tl!("Always allow"))).clicked() {
                                    choice = Some(Choice::AllowAlways);
                                }
                                if ui.button(tl!("Decline")).clicked() {
                                    choice = Some(Choice::Reject);
                                }
                                choice
                            })
                            .inner
                        })
                        .inner
                })
                .inner;
            if let Some(choice) = answer {
                run.answer(p, choice);
                self.requests.remove(0);
            }
        }
    }

    fn transcript(&self, ui: &mut Ui, t: &Tokens) {
        for line in &self.feed {
            let text = match line {
                Feed::Task(s) => RichText::new(s).strong(),
                Feed::Said(s) => RichText::new(s),
                Feed::Tool(s) => RichText::new(format!("• {s}")).color(t.text_dim),
                Feed::Plan(s) => RichText::new(s).italics().color(t.text_dim),
                Feed::Status(s) => RichText::new(s).color(t.text_dim),
            };
            ui.label(text.small());
        }
    }
}

struct Pane {
    spec: &'static AgentSpec,
    opened: u64,
    input: String,
    chat: Chat,
    run: Option<Run>,
    starting: Option<Starting>,
}

struct Starting {
    cancelled: Arc<AtomicBool>,
    result: std::sync::mpsc::Receiver<Result<PreparedRun, String>>,
    message: String,
}

impl Drop for Starting {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

impl Pane {
    fn new(spec: &'static AgentSpec, opened: u64) -> Self {
        Self { spec, opened, input: String::new(), chat: Chat::default(), run: None, starting: None }
    }

    fn live(&self) -> bool {
        self.run.is_some() || self.starting.is_some()
    }

    fn end(&mut self, message: impl Into<String>) {
        self.starting = None;
        self.run = None;
        self.chat.ended();
        self.chat.feed(Feed::Status(message.into()));
    }
}

/// Leaving this responder revokes its grant. The built-in chat, drafts and settings are preserved.
/// A message not sent goes to the message box.
pub(crate) fn use_builtin(app: &mut RustGisApp) {
    if let Some(pane) = app.assistant.threads.pane.take() {
        crate::assistant::to_box(&mut app.assistant, &pane.input);
    }
    stop_relay_if_unused(app);
}

/// An explicit command can switch the conversation without a click in the pane.
pub(crate) fn use_builtin_from_command(app: &mut RustGisApp) {
    if app.assistant.threads.pane.as_ref().is_some_and(Pane::live) {
        app.session.notify(tl!("Agent stopped because a command switched the Assistant conversation."), false);
    }
    use_builtin(app);
}

/// Revoke the pane's grant before the relay can run another call on a replacement project
/// or deliver a request to a pane that can no longer show its approvals.
pub(crate) fn stop_unavailable_pane(app: &mut RustGisApp) {
    let Some(pane) = &mut app.assistant.threads.pane else { return };
    if pane.live()
        && (pane.opened != app.session.opened || !app.ui.shows(crate::RightPane::Assistant) || app.ui.backstage || app.relay.is_none())
    {
        pane.end(tl!("Agent stopped. Send a message to start a new session."));
        stop_relay_if_unused(app);
    }
}

fn poll_pane(app: &mut RustGisApp, ctx: &egui::Context) {
    use std::sync::mpsc::TryRecvError;

    // Downloads can replace the project after the pre-relay check in the same frame.
    stop_unavailable_pane(app);
    let Some(pane) = &mut app.assistant.threads.pane else { return };
    if !pane.live() {
        return;
    }
    let access = app.assistant.agents_access;
    if let Some(starting) = &pane.starting {
        let landed = match starting.result.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(tl!("The agent couldn't start. Try again.").into())),
        };
        if let Some(result) = landed
            && let Some(mut starting) = pane.starting.take()
        {
            match result.and_then(|prepared| prepared.begin(access)) {
                Ok(run) => {
                    if pane.input == starting.message {
                        pane.input.clear();
                    }
                    pane.chat.task(std::mem::take(&mut starting.message));
                    pane.run = Some(run);
                }
                Err(why) => pane.end(why),
            }
        }
    }
    if let Some(run) = &pane.run {
        let (done, _) = pane.chat.poll(run, access == AssistantAccess::Full);
        let finished = !pane.chat.working && run.finished();
        if let Some((report, error)) = done {
            if finished && error {
                pane.end(report);
            } else if error || !matches!(pane.chat.feed.last(), Some(Feed::Said(text)) if *text == report) {
                pane.chat.feed(if error { Feed::Status(report) } else { Feed::Said(report) });
            }
        }
        if finished && pane.live() {
            pane.end(tl!("The agent exited. Send a message to start a new session."));
        } else if !pane.chat.working && pane.chat.since.elapsed() > IDLE_LIMIT {
            pane.end(tl!("The agent session closed after being idle. Send a message to start a new session."));
        }
    }
    if pane.live() {
        // The worker and relay wake on events. Also give startup and idle deadlines a frame.
        ctx.request_repaint_after(Duration::from_millis(500));
    } else {
        stop_relay_if_unused(app);
    }
}

fn send_to_pane(app: &mut RustGisApp, ctx: &egui::Context) {
    let access = app.assistant.agents_access;
    let Some(pane) = &mut app.assistant.threads.pane else { return };
    let task = pane.input.trim().to_owned();
    // A message waits while a model change is unconfirmed, rather than ending the session.
    if task.is_empty() || pane.chat.working || pane.starting.is_some() || pane.run.as_ref().is_some_and(|run| run.models().1) {
        return;
    }
    if let Some(run) = &pane.run {
        if run.follow_up(&task, access) {
            pane.input.clear();
            pane.chat.task(task);
        } else {
            pane.end(tl!("The agent couldn't take the message. Send it again to start a new session."));
            stop_relay_if_unused(app);
        }
        return;
    }

    let spec = pane.spec;
    crate::assistant::notice_agent_access_upgrade(app);
    let relay = ensure_relay(app);
    let Some(pane) = &mut app.assistant.threads.pane else { return };
    let relay = match relay {
        Ok(relay) => relay,
        Err(why) => {
            pane.end(why);
            return;
        }
    };
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    let wake = ctx.clone();
    let launch_claimed = Arc::new(AtomicBool::new(false));
    let claim = launch_claimed.clone();
    let cancelled = Arc::new(AtomicBool::new(false));
    let stop = cancelled.clone();
    let language = crate::i18n::current();
    let starting = std::thread::Builder::new().name("rustgis-agent-start".into()).spawn(move || {
        crate::i18n::set_current(language);
        let result = launch_details(spec).and_then(|(command, cli, work)| {
            if claim.swap(true, Ordering::AcqRel) || stop.load(Ordering::Acquire) {
                return Err(tl!("Agent stopped. Send a message to start a new session.").into());
            }
            // The frame applies the current level when it accepts this startup.
            Run::prepare(
                spec,
                &command,
                &task,
                &relay,
                &cli,
                work,
                AssistantAccess::Ask,
                wake.clone(),
                acp::Conversation::Direct,
                Some(&stop),
            )
        });
        let _ = sender.try_send(result);
        wake.request_repaint();
    });
    match starting {
        Ok(worker) => {
            pane.opened = app.session.opened;
            pane.starting = Some(Starting { cancelled, result: receiver, message: pane.input.clone() });
            let jobs = &mut app.assistant.threads.starting_jobs;
            jobs.retain(|j| !j.worker.is_finished());
            jobs.push(StartupJob { launch_claimed, worker });
        }
        Err(why) => {
            pane.end(crate::thread_refused(&why));
            stop_relay_if_unused(app);
        }
    }
}

/// The AI a provider set up in RustGIS runs, as people know it: a maker's AI, or a service that
/// carries many makers' models, by its own name.
fn builtin_brand(provider: &str) -> &'static str {
    match provider {
        "anthropic" => "Claude",
        "openai" | "chatgpt" => "ChatGPT",
        "gemini" => "Gemini",
        "mistral" => "Mistral",
        "bedrock" | "bedrock-mantle" => "Amazon Bedrock",
        "ollama" | "ollama-cloud" => "Ollama",
        other => rustgis_assistant::provider::preset(other).map_or("", |p| p.label),
    }
}

/// How a provider set up in RustGIS is reached, as the Using line says it: whose account or key
/// pays, or where the model runs.
fn builtin_route(provider: &str, base_url: &str) -> &'static str {
    let here = ["://localhost", "://127.", "://[::1]"].iter().any(|h| base_url.contains(h));
    match provider {
        "chatgpt" => "Your ChatGPT account",
        "bedrock" => "Bedrock Runtime",
        "bedrock-mantle" => "Bedrock Mantle",
        "ollama-cloud" => "Your Ollama account",
        "ollama" | "custom" if here => "This computer",
        "ollama" | "custom" => "Your server",
        _ => "Your API key",
    }
}

/// Who can answer here: the provider set up in RustGIS, and the agents on this computer the
/// Assistant pane offers ([`AgentSpec::chat`]).
struct Responders {
    /// The provider's id, model and address.
    builtin: Option<(String, String, String)>,
    agents: Vec<&'static AgentSpec>,
    current: Option<&'static AgentSpec>,
}

impl Responders {
    fn of(app: &mut RustGisApp) -> Self {
        let current = app.assistant.threads.pane.as_ref().map(|pane| pane.spec);
        let builtin = app
            .assistant
            .config()
            .filter(|_| !app.assistant.start.unchosen)
            .map(|c| (c.provider.clone(), c.model.clone(), c.base_url.clone()));
        let (found, _) = app.assistant.agents_found.get_or_insert_with(acp::installed);
        let agents = found.iter().map(|(spec, _)| *spec).filter(|spec| spec.chat).collect();
        Responders { builtin, agents, current }
    }

    fn builtin_brand(&self) -> Option<&'static str> {
        self.builtin.as_ref().map(|(provider, _, _)| builtin_brand(provider))
    }

    /// Each AI once: the one set up here first, then the agents' in their order.
    fn brands(&self) -> Vec<&'static str> {
        let mut brands: Vec<&'static str> = self.builtin_brand().into_iter().collect();
        for spec in &self.agents {
            if !brands.contains(&spec.brand) {
                brands.push(spec.brand);
            }
        }
        brands
    }

    /// The AI answering now.
    fn brand(&self) -> Option<&'static str> {
        self.current.map(|spec| spec.brand).or(self.builtin_brand())
    }
}

/// Whether the Assistant pane offers an agent on this computer to chat with.
pub(crate) fn offers_agents(app: &mut RustGisApp) -> bool {
    !Responders::of(app).agents.is_empty()
}

/// The agent the start screen offers to chat with: one whose first message RustGIS takes at the
/// default access, when the program that connects it to the map is here too.
pub(crate) fn ready_to_chat(app: &mut RustGisApp) -> Option<&'static AgentSpec> {
    cli()?;
    Responders::of(app).agents.into_iter().find(|spec| spec.id == "antigravity")
}

/// Opens a chat with an agent on this computer.
pub(crate) fn chat_with(app: &mut RustGisApp, spec: &'static AgentSpec) {
    // What was being written to another agent goes along.
    let unsent = app.assistant.threads.pane.as_mut().map(|pane| std::mem::take(&mut pane.input)).unwrap_or_default();
    use_builtin(app);
    app.connect.view = false;
    app.assistant.start.shown = false;
    app.assistant.start.drawn = "";
    let mut pane = Pane::new(spec, app.session.opened);
    pane.input = unsent;
    app.assistant.threads.pane = Some(pane);
}

/// A choice in the menus: a provider set up in RustGIS, an agent, or the settings, to set up
/// another AI.
enum Pick {
    Provider(&'static str),
    Agent(&'static AgentSpec),
    Connect,
    Another,
}

fn pick(app: &mut RustGisApp, ui: &Ui, pick: Option<Pick>) {
    let Some(pick) = pick else { return };
    if let Pick::Agent(spec) = pick {
        chat_with(app, spec);
        ui.ctx().request_repaint();
        return;
    }
    // It changes no AI: an agent's chat goes on under the page.
    if !matches!(pick, Pick::Connect) {
        use_builtin(app);
    }
    match pick {
        Pick::Provider(id) => crate::assistantstart::switch_provider(app, id, ui.ctx()),
        Pick::Agent(_) => {}
        Pick::Connect => crate::connectui::open_view(app),
        Pick::Another => {
            crate::assistantstart::show_choices(app);
        }
    }
    ui.ctx().request_repaint();
}

/// A header line's name, as wide as the widest, so their menus line up.
fn header_label(ui: &mut Ui, t: &Tokens, text: &str) -> egui::Response {
    let font = egui::TextStyle::Small.resolve(ui.style());
    let widest = [tl!("AI"), tl!("Using"), tl!("Model"), tl!("Access")]
        .into_iter()
        .map(|name| ui.fonts_mut(|f| f.layout_no_wrap(name.to_owned(), font.clone(), t.text_dim).size().x))
        .fold(0.0, f32::max);
    let response = ui.label(RichText::new(text).small().color(t.text_dim));
    ui.add_space((widest - response.rect.width()).max(0.0));
    response
}

fn agent_hint(spec: &AgentSpec) -> String {
    crate::i18n::fmt(
        "Runs {agent} on this computer. Its own sign-in, limits and costs apply. Its shell, files and web access follow its permissions.",
        &[("agent", spec.label)],
    )
}

fn can_switch(app: &RustGisApp) -> bool {
    app.assistant.threads.pane.is_some() || (!app.assistant.busy() && !app.assistant.waiting_to_send())
}

/// Draws which AI answers as a menu, with [`route_line`] under it; false when there is nothing
/// to choose from, and the model line stays as it was.
pub(crate) fn responder_menu(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens, model: &str) -> bool {
    let who = Responders::of(app);
    let Some(shown) = who.brand() else {
        if app.assistant.start.unchosen {
            return brand_menu(app, ui, t, &who, tl!("Choose an AI"));
        }
        if who.agents.is_empty() {
            return false;
        }
        // Nothing set up in RustGIS: the agents, and the way to set it up.
        return brand_menu(app, ui, t, &who, model);
    };
    brand_menu(app, ui, t, &who, tl!(shown))
}

fn brand_menu(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens, who: &Responders, shown: &str) -> bool {
    let can_switch = can_switch(app);
    let current = who.brand();
    let mut chosen = None;
    header_label(ui, t, tl!("AI"));
    egui::ComboBox::from_id_salt("assistant_responder")
        .selected_text(RichText::new(shown).strong())
        .width(0.0)
        .truncate()
        .height(300.0)
        .show_ui(ui, |ui| {
            for brand in who.brands() {
                let selected = current == Some(brand);
                let response = ui.add_enabled(can_switch, egui::Button::selectable(selected, tl!(brand)));
                let response = match who.agents.iter().find(|s| s.brand == brand && s.account.is_empty()) {
                    Some(spec) => response.on_hover_text(agent_hint(spec)),
                    None => response,
                };
                // The one set up here too: its page opens while it lacks something.
                if response.clicked() && (!selected || who.current.is_none()) {
                    chosen = match &who.builtin {
                        Some((provider, _, _)) if builtin_brand(provider) == brand => {
                            rustgis_assistant::provider::preset(provider).map(|p| Pick::Provider(p.id))
                        }
                        _ => who.agents.iter().find(|s| s.brand == brand).copied().map(Pick::Agent),
                    };
                }
            }
            ui.separator();
            // It changes no AI, so a reply under way carries on.
            if ui.add(egui::Button::selectable(false, tl!("Connect my agent"))).clicked() {
                chosen = Some(Pick::Connect);
            }
            if ui.add_enabled(can_switch, egui::Button::selectable(false, tl!("Another AI…"))).clicked() {
                chosen = Some(Pick::Another);
            }
        })
        .response
        .accessible_name(tl!("Who answers"))
        .on_hover_text(who.current.map_or_else(|| tl!("Choose the AI that answers.").to_owned(), agent_hint));
    pick(app, ui, chosen);
    true
}

/// Draws how the AI answering is reached, under [`responder_menu`]: whose account or key, and the
/// model when it is set up in RustGIS. A menu when there is more than one way; nothing for an agent
/// that runs the AI it is set up with, and with `menu_only` (a short pane), nothing unless it is a menu.
/// `indent` lines it up with the AI line when something comes before that.
pub(crate) fn route_line(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens, menu_only: bool, indent: f32) {
    let who = Responders::of(app);
    let Some(brand) = who.brand() else { return };
    let can_switch = can_switch(app);
    let font = egui::TextStyle::Button.resolve(ui.style());
    let job = |route: &str, model: &str| {
        let mut job = egui::text::LayoutJob::default();
        job.append(route, 0.0, egui::TextFormat::simple(font.clone(), egui::Color32::PLACEHOLDER));
        if !model.is_empty() {
            job.append(&format!(" · {model}"), 0.0, egui::TextFormat::simple(font.clone(), t.text_dim));
        }
        job
    };
    // The providers that run this AI, as RustGIS reaches them; the one set up shows its model.
    let (set_up, model, base) = who.builtin.clone().unwrap_or_default();
    let providers: Vec<_> = rustgis_assistant::PRESETS
        .iter()
        .filter(|p| builtin_brand(p.id) == brand && rustgis_assistant::provider::usable_choice(p.id, false))
        .map(|p| {
            let (route, model) =
                if p.id == set_up { (builtin_route(p.id, &base), model.as_str()) } else { (builtin_route(p.id, p.base_url), "") };
            (p.id, tl!(route), model)
        })
        .collect();
    let agents: Vec<_> = who.agents.iter().filter(|s| s.brand == brand).copied().collect();
    let current = match who.current {
        Some(spec) => job(tl!(spec.account), ""),
        None => providers.iter().find(|(id, _, _)| *id == set_up).map_or_else(|| job("", ""), |(_, route, model)| job(route, model)),
    };
    let menu = providers.len() + agents.len() >= 2;
    if current.text.is_empty() || (menu_only && !menu) {
        return;
    }
    let mut chosen = None;
    ui.horizontal(|ui| {
        ui.add_space(indent);
        header_label(ui, t, tl!("Using"));
        if !menu {
            let response = ui.add(egui::Label::new(current).truncate());
            if let Some(spec) = who.current {
                response.on_hover_text(agent_hint(spec));
            }
            return;
        }
        egui::ComboBox::from_id_salt("assistant_route")
            .selected_text(current)
            .width(0.0)
            .truncate()
            .show_ui(ui, |ui| {
                for (id, route, model) in &providers {
                    let selected = who.current.is_none() && *id == set_up;
                    if ui.add_enabled(can_switch, egui::Button::selectable(selected, job(route, model))).accessible_name(*route).clicked() {
                        chosen = Some(Pick::Provider(id));
                    }
                }
                for spec in agents {
                    let selected = who.current.is_some_and(|c| c.id == spec.id);
                    let name = tl!(spec.account);
                    if ui
                        .add_enabled(can_switch, egui::Button::selectable(selected, job(name, "")))
                        .accessible_name(name)
                        .on_hover_text(agent_hint(spec))
                        .clicked()
                        && !selected
                    {
                        chosen = Some(Pick::Agent(spec));
                    }
                }
            })
            .response
            .accessible_name(tl!("How it answers"))
            .on_hover_text(who.current.map_or_else(|| tl!("Choose the account or key to use.").to_owned(), agent_hint));
    });
    pick(app, ui, chosen);
}

/// The agent's access, as the built-in assistant's: a menu, with what each level allows on hover.
/// The level picked, if one was.
fn agent_access_row(ui: &mut Ui, t: &Tokens, level: AssistantAccess) -> Option<AssistantAccess> {
    let mut picked = None;
    let choices = [
        (AssistantAccess::Ask, tl!("Ask"), tl!("Project edits run. Files, the internet, SQL, scripts and plugins ask.")),
        (
            AssistantAccess::ProjectFolder,
            tl!("Project folder"),
            tl!("Also opens supported files and creates new exports in the saved project's folder."),
        ),
        (
            AssistantAccess::Full,
            tl!("Full access"),
            tl!(
                "Also uses files, the internet, scripts and installed plugins until RustGIS closes. Protected files, SQL and changes to app settings still ask."
            ),
        ),
    ];
    ui.horizontal(|ui| {
        let label = header_label(ui, t, tl!("Access"));
        let (_, name, hint) = choices.iter().find(|(l, _, _)| *l == level).copied().unwrap_or(choices[0]);
        egui::ComboBox::from_id_salt("agent_access")
            .selected_text(name)
            .width(0.0)
            .show_ui(ui, |ui| {
                for (value, name, hint) in choices {
                    if ui
                        .selectable_label(level == value, name)
                        .on_hover_text(crate::i18n::fmt(
                            "RustGIS actions: {access} The agent's own shell, files and web access follow its permissions.",
                            &[("access", hint)],
                        ))
                        .clicked()
                        && level != value
                    {
                        picked = Some(value);
                    }
                }
            })
            .response
            .labelled_by(label.id)
            .on_hover_text(crate::i18n::fmt(
                "RustGIS actions: {access} The agent's own shell, files and web access follow its permissions.",
                &[("access", hint)],
            ));
    });
    picked
}

fn agent_model_row(ui: &mut Ui, t: &Tokens, models: &acp::Models, busy: bool, changing: bool) -> Option<String> {
    let (_, current) = models.choices.iter().find(|(id, _)| id == &models.current)?;
    let mut picked = None;
    ui.horizontal(|ui| {
        let label = header_label(ui, t, tl!("Model"));
        if models.choices.len() == 1 {
            ui.add(egui::Label::new(current).truncate()).on_hover_text(current);
            return;
        }
        ui.add_enabled_ui(!busy && !changing, |ui| {
            egui::ComboBox::from_id_salt("agent_model")
                .selected_text(current)
                .width(0.0)
                .truncate()
                .show_ui(ui, |ui| {
                    for (id, name) in &models.choices {
                        if ui.add(egui::Button::selectable(id == &models.current, name).wrap()).clicked() && id != &models.current {
                            picked = Some(id.clone());
                        }
                    }
                })
                .response
                .labelled_by(label.id)
                .on_disabled_hover_text(tl!("Choose a model between messages."))
                .on_hover_text(current);
        });
    });
    picked
}

/// What the agent in the pane waits for an answer to, under the connect view, which hides its chat.
pub(crate) fn pane_approvals(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    let Some(pane) = &mut app.assistant.threads.pane else { return };
    let Some(run) = &pane.run else { return };
    if pane.chat.requests.is_empty() && run.map_approvals().is_empty() {
        return;
    }
    let most = ui.available_height() * 0.6;
    let frame = egui::Frame::NONE.inner_margin(egui::Margin::symmetric(10, 6)).fill(t.pane);
    egui::Panel::bottom("agent_chat_approvals").frame(frame).show(ui, |ui| {
        egui::ScrollArea::vertical().max_height(most).min_scrolled_height(most).show(ui, |ui| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
            pane.chat.approvals(ui, t, &app.session.registry, run);
        });
    });
}

/// Draws the selected local agent's conversation in place of the built-in one, unless the connect
/// view is open over it.
pub(crate) fn show_pane(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) -> bool {
    if app.connect.view {
        return false;
    }
    let Some(pane) = &app.assistant.threads.pane else { return false };
    app.assistant.start.drawn = "";
    let (mut send, mut stop) = (false, false);
    let mut access = None;
    let mut picked_model = None;
    let (models, changing) = pane.run.as_ref().map(Run::models).unwrap_or_default();
    let spec = pane.spec;
    let live = pane.live();
    let busy = pane.chat.working || pane.starting.is_some();
    let frame = egui::Frame::NONE.inner_margin(egui::Margin::symmetric(10, 6));
    frame.show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if live {
                    stop = ui.button(tl!("Stop")).clicked();
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    let model = crate::assistantpane::model_label(app);
                    responder_menu(app, ui, t, &model);
                });
            });
        });
        route_line(app, ui, t, false, 0.0);
        if let Some(models) = &models {
            picked_model = agent_model_row(ui, t, models, busy, changing);
        }
        access = agent_access_row(ui, t, app.assistant.agents_access);
        if app.assistant.agents_access == AssistantAccess::Full {
            ui.label(
                RichText::new(tl!("The agent's requests that offer a one-time approval are allowed automatically.")).small().color(t.red),
            );
        }
    });
    if app.assistant.threads.pane.as_ref().is_none_or(|pane| pane.spec.id != spec.id) {
        return true;
    }
    if let Some(access) = access {
        crate::assistant::set_agent_window_access(app, access);
    }
    let Some(pane) = &mut app.assistant.threads.pane else { return false };
    let mut changing = changing;
    if let Some(model) = picked_model
        && let Some(run) = &pane.run
    {
        match run.set_model(&model) {
            Ok(()) => changing = true,
            Err(why) => pane.chat.feed(Feed::Status(why)),
        }
    }
    egui::Panel::bottom("agent_chat_composer").frame(frame.fill(t.pane)).show(ui, |ui| {
        let id = ui.make_persistent_id("agent_chat_message");
        if !busy && !changing && ui.memory(|m| m.has_focus(id)) {
            send = ui.input_mut(crate::take_send_key);
        }
        egui::ScrollArea::vertical().max_height(68.0).show(ui, |ui| {
            ui.add(
                egui::TextEdit::multiline(&mut pane.input)
                    .id(id)
                    .desired_width(f32::INFINITY)
                    .desired_rows(2)
                    .hint_text(tl!("Ask about the map, or tell it what to do…")),
            )
            .accessible_name(tl!("Message to the agent"));
        });
        ui.horizontal_wrapped(|ui| {
            if busy || changing {
                ui.spinner();
                ui.label(if changing {
                    tl!("Changing model…")
                } else if pane.starting.is_some() {
                    tl!("Starting agent…")
                } else {
                    tl!("Working")
                });
            } else {
                send |= crate::widgets::primary_button(ui, tl!("Send"), !pane.input.trim().is_empty(), vec2(64.0, 26.0)).clicked();
            }
        });
    });
    egui::ScrollArea::vertical().id_salt("agent_chat").stick_to_bottom(true).auto_shrink([false, false]).min_scrolled_height(0.0).show(
        ui,
        |ui| {
            frame.show(ui, |ui| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                if spec.id == "opencode" && pane.chat.feed.is_empty() {
                    ui.label(tl!("Before sending, set an approval mode in OpenCode. Its default Build mode cannot confirm Ask or Project folder permissions."));
                }
                pane.chat.transcript(ui, t);
                if let Some(run) = &pane.run {
                    pane.chat.approvals(ui, t, &app.session.registry, run);
                }
            });
        },
    );
    if stop {
        pane.end(tl!("Agent stopped. Send a message to start a new session."));
        stop_relay_if_unused(app);
    } else if send {
        send_to_pane(app, ui.ctx());
    }
    true
}

#[cfg(test)]
pub(crate) fn installed_fixture() -> acp::Installed {
    let goose = AgentSpec::from_id("goose").unwrap();
    let claude = AgentSpec::from_id("claude-code").unwrap();
    (vec![(goose, vec!["fixture".into()])], vec![claude])
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) fn pane_fixture(app: &mut RustGisApp) {
    if let Some(spec) = AgentSpec::from_id("goose") {
        let mut pane = Pane::new(spec, app.session.opened);
        pane.chat.feed(Feed::Task("Which layers are visible?".into()));
        pane.chat.feed(Feed::Tool("List layers".into()));
        pane.chat.feed(Feed::Said("Countries and Cities are visible.".into()));
        app.assistant.threads.pane = Some(pane);
    }
}

/// Whether an agent's chat has the pane.
pub(crate) fn in_pane(app: &RustGisApp) -> bool {
    app.assistant.threads.pane.is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};
    use serde_json::Value;

    fn wait_for(h: &mut Harness<'_, RustGisApp>, label: &str) {
        let until = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            h.step();
            if h.query_by_label(label).is_some() {
                return;
            }
            assert!(std::time::Instant::now() < until, "Agent pane did not show {label}");
            std::thread::sleep(Duration::from_millis(10)); // test-wait: process output wakes the app, but the harness steps manually
        }
    }

    fn assistant_harness(app: RustGisApp) -> Harness<'static, RustGisApp> {
        harness_with(app, "custom")
    }

    fn harness_with(mut app: RustGisApp, provider: &str) -> Harness<'static, RustGisApp> {
        app.connect.detected = Some(Vec::new());
        let config = rustgis_assistant::Config { model: "map-helper".into(), ..rustgis_assistant::Config::from_env(provider) };
        app.assistant.agent = Some(rustgis_assistant::Agent::new(config, &app.session));
        app.assistant.loaded = true;
        app.run("ui.pane.assistant", Value::Null).unwrap();
        Harness::builder().with_size(vec2(1400.0, 860.0)).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        )
    }

    /// Leaving an agent keeps the message that wasn't sent to it, above what the box holds.
    #[test]
    fn leaving_an_agent_keeps_its_unsent_message() {
        let mut app = RustGisApp::with_sample();
        let mut pane = Pane::new(AgentSpec::from_id("goose").unwrap(), app.session.opened);
        pane.input = "Which layers are visible?".into();
        app.assistant.threads.pane = Some(pane);
        app.assistant.input = "My draft".into();
        use_builtin(&mut app);
        assert!(app.assistant.threads.pane.is_none());
        let kept = &app.assistant.input;
        assert!(kept.starts_with("Which layers are visible?") && kept.ends_with("My draft"), "{kept}");
    }

    /// An agent's chat box starts a new line with Shift+Enter, and takes Enter for itself (#6158).
    #[test]
    fn shift_enter_starts_a_new_line_in_an_agents_chat() {
        let mut app = RustGisApp::with_sample();
        app.assistant.agents_found = Some((Vec::new(), Vec::new()));
        app.assistant.threads.pane = Some(Pane::new(AgentSpec::from_id("goose").unwrap(), app.session.opened));
        let mut h = assistant_harness(app);
        h.run_steps(3);
        h.get_by_label("Message to the agent").focus();
        h.run_steps(2);
        h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::Enter);
        h.run_steps(2);
        let typed = |h: &egui_kittest::Harness<'_, RustGisApp>| h.state().assistant.threads.pane.as_ref().map(|p| p.input.clone());
        assert_eq!(typed(&h).as_deref(), Some("\n"), "a new line, and nothing sent");
        // Nothing but that line to send: Enter is taken all the same, adding no other.
        h.key_press(egui::Key::Enter);
        h.run_steps(2);
        assert_eq!(typed(&h).as_deref(), Some("\n"));
    }

    #[test]
    fn another_ai_is_set_up_in_the_settings() {
        let mut app = RustGisApp::with_sample();
        let (_, need_node) = installed_fixture();
        app.assistant.agents_found = Some((Vec::new(), need_node));
        let mut h = assistant_harness(app);
        h.run_steps(3);
        assert!(h.query_by_label("How it answers").is_none(), "one way to reach it");
        h.get_by_label("Who answers").click();
        h.run_steps(3);
        h.get_by_label("Another AI…").click();
        h.run_steps(3);
        assert!(h.state().assistant.start.shown);
    }

    #[test]
    fn each_ai_is_listed_once_and_reached_through_the_using_menu() {
        let mut app = RustGisApp::with_sample();
        let ids = ["claude-code", "codex", "gemini", "antigravity", "goose"];
        let found = ids.map(|id| (AgentSpec::from_id(id).unwrap(), vec!["fixture".to_owned()]));
        app.assistant.agents_found = Some((found.to_vec(), Vec::new()));
        let mut h = harness_with(app, "openai");
        h.run_steps(3);
        h.get_by_label("Who answers").click();
        h.run_steps(3);
        h.get_by_label("goose");
        assert!(h.query_by_label("Claude").is_none(), "Claude Code isn't offered here");
        h.get_by_label("Who answers").click();
        h.run_steps(3);
        assert!(h.query_by_label("goose").is_none(), "the menu closed");
        // ChatGPT through RustGIS: a key or the ChatGPT sign-in, not Codex.
        h.get_by_label("How it answers").click();
        h.run_steps(3);
        h.get_by_label("Your API key");
        h.get_by_label("Your ChatGPT account").click();
        h.run_steps(3);
        assert_eq!(h.state().assistant.config().map(|c| c.provider.as_str()), Some("chatgpt"));
        wait_for(&mut h, "Back to choices");
        assert!(h.state().assistant.settings, "not signed in: the sign-in is asked for");
        assert!(h.state().assistant.threads.pane.is_none());
        // Its page takes the pane; the ways back lead to the choices, then the conversation.
        assert!(h.query_by_label("Who answers").is_none());
        for back in ["Back to choices", "Back to the conversation"] {
            h.get_by_role_and_label(egui::accesskit::Role::Button, back).click();
            h.run_steps(3);
        }
        // Opening the settings looks for agents again; the fixture stands in for them.
        h.state_mut().assistant.agents_found = Some((found.to_vec(), Vec::new()));
        // Gemini: Antigravity with the Google account, or a Gemini key in RustGIS; not Gemini CLI.
        h.get_by_label("Who answers").click();
        h.run_steps(3);
        h.get_by_label("Gemini").click();
        h.run_steps(3);
        assert_eq!(h.state().assistant.threads.pane.as_ref().map(|p| p.spec.id), Some("antigravity"));
        h.get_by_label("How it answers").click();
        h.run_steps(3);
        h.get_by_label("Your API key");
        assert!(h.query_by_label("Your Gemini API key").is_none(), "Gemini CLI isn't offered here");
    }

    /// An agent's chat opened from the start screen, with no AI chosen.
    fn unchosen_agent_chat() -> Harness<'static, RustGisApp> {
        let mut app = RustGisApp::with_sample();
        let spec = AgentSpec::from_id("antigravity").unwrap();
        app.assistant.agents_found = Some((vec![(spec, vec!["fixture".to_owned()])], Vec::new()));
        app.services.http = Some(Box::new(|_, _| {}));
        let mut h = harness_with(app, "anthropic");
        let app = h.state_mut();
        app.assistant.start.unchosen = true;
        chat_with(app, spec);
        h.run_steps(3);
        assert!(in_pane(h.state()));
        h
    }

    /// The choices opened again after an agent's chat, by the keyboard, put it on the way back.
    #[test]
    fn the_choices_after_an_agents_chat_keep_the_keyboard() {
        use egui_kittest::kittest::NodeT;
        let mut h = unchosen_agent_chat();
        let app = h.state_mut();
        app.assistant.start.unchosen = false;
        use_builtin(app);
        crate::assistantstart::show_choices(app);
        h.run_steps(3);
        chat_with(h.state_mut(), AgentSpec::from_id("antigravity").unwrap());
        h.run_steps(3);
        for control in ["Who answers", "Another AI…"] {
            h.get_by_label(control).focus();
            h.run_steps(2);
            h.key_press(egui::Key::Enter);
            h.run_steps(4);
        }
        assert!(h.get_by_label("Back to the conversation").accesskit_node().is_focused());
    }

    /// With no AI chosen, one set up from the Using menu is chosen: its messages go.
    #[test]
    fn an_ai_set_up_from_the_using_menu_is_chosen() {
        let mut h = unchosen_agent_chat();
        h.get_by_label("How it answers").click();
        h.run_steps(3);
        h.get_by_label("Your API key").click();
        h.run_steps(3);
        let app = h.state_mut();
        let agent = app.assistant.agent.as_mut().unwrap();
        assert_eq!(agent.config.provider, "gemini");
        agent.config.key = "fixture".into();
        agent.config.model = "m".into();
        app.assistant.keys.edit("gemini", "fixture");
        let ctx = h.ctx.clone();
        crate::assistant::send(h.state_mut(), "Zoom to Tokyo".into(), &ctx);
        assert!(h.state().assistant.busy(), "{}", h.state().assistant.input);
    }

    /// With no AI chosen, leaving an agent's chat shows the choices, not a conversation that sends
    /// nothing.
    #[test]
    fn leaving_an_agent_with_no_ai_chosen_shows_the_choices() {
        const CHOICES: &str = "How do you want to use AI with your map?";
        let mut h = unchosen_agent_chat();
        h.get_by_label("Who answers").click();
        h.run_steps(3);
        h.get_by_role_and_label(egui::accesskit::Role::Button, "Connect my agent").click();
        h.run_steps(3);
        // The chat stays under that page; another AI leaves it.
        h.get_by_label("Back to the conversation").click();
        h.run_steps(3);
        assert!(in_pane(h.state()));
        h.get_by_label("Who answers").click();
        h.run_steps(3);
        h.get_by_label("Another AI…").click();
        h.run_steps(3);
        assert!(!in_pane(h.state()));
        h.get_by_label(CHOICES);
        // A command that ends the chat leaves its message in the box, and the choices.
        let mut h = unchosen_agent_chat();
        h.state_mut().run("ui.pane.assistant", serde_json::json!({"ask": "Zoom to Tokyo"})).unwrap();
        h.run_steps(4);
        assert_eq!(h.state().assistant.input, "Zoom to Tokyo");
        h.get_by_label(CHOICES);
    }

    /// **Connect my agent** opens over an agent's chat, which goes on under it and shows again after
    /// **Back**, whether or not an AI was chosen before.
    #[test]
    fn connect_my_agent_keeps_an_agents_chat() {
        for unchosen in [true, false] {
            let mut h = unchosen_agent_chat();
            let app = h.state_mut();
            app.assistant.start.unchosen = unchosen;
            // What the start screen left behind doesn't name the way back.
            app.assistant.start.shown = true;
            app.assistant.start.boxed = true;
            // Whether an AI was set up before shows once its sign-in is read.
            app.assistant.sign_in_read = Some((None, Default::default()));
            app.assistant.settings_pending = Some("chatgpt".into());
            app.relay = Some(rustgis_assistant::relay::Relay::start(0).unwrap());
            let pane = app.assistant.threads.pane.as_mut().unwrap();
            pane.input = "My draft".into();
            let (_sender, receiver) = std::sync::mpsc::sync_channel(1);
            pane.starting = Some(Starting { cancelled: Arc::default(), result: receiver, message: "Waiting".into() });
            h.run_steps(2);
            h.get_by_label("Who answers").click();
            h.run_steps(3);
            h.get_by_role_and_label(egui::accesskit::Role::Button, "Connect my agent").click();
            h.run_steps(3);
            assert!(h.state().connect.view && h.query_by_label("Who answers").is_none(), "the page shows");
            let boxes = h.query_all_by_role(egui::accesskit::Role::MultilineTextInput).count();
            assert_eq!(boxes, 0, "no box of another conversation under it");
            assert!(h.state().assistant.threads.pane.as_ref().is_some_and(Pane::live), "the reply goes on");
            h.get_by_label("Back to the conversation").click();
            h.run_steps(3);
            h.get_by_label("Message to the agent");
            let pane = h.state().assistant.threads.pane.as_ref().unwrap();
            assert!(pane.live() && pane.input == "My draft");
            assert!(h.state().assistant.settings_pending.is_some(), "the read still decides");
            assert!(h.state().assistant.input.is_empty());
        }
    }

    /// A key read that ends during an agent's chat doesn't put the connect page over it.
    #[test]
    fn a_key_read_leaves_an_agents_chat_in_view() {
        let mut h = unchosen_agent_chat();
        let app = h.state_mut();
        app.connect.on = Some(true);
        app.assistant.settings_pending = Some("anthropic".into());
        app.assistant.agent.as_mut().unwrap().config.key.clear();
        h.run_steps(3);
        assert!(h.state().assistant.settings_pending.is_none());
        h.get_by_label("Message to the agent");
    }

    #[test]
    fn an_agent_whose_pane_is_in_its_window_goes_on() {
        let mut app = RustGisApp::with_sample();
        app.relay = Some(rustgis_assistant::relay::Relay::start(0).unwrap());
        app.run("ui.pane.window", serde_json::json!({"pane": "Assistant", "detached": true})).unwrap();
        app.ui.pane_windows[0].out = true;
        let mut pane = Pane::new(AgentSpec::from_id("goose").unwrap(), app.session.opened);
        let (_sender, receiver) = std::sync::mpsc::sync_channel(1);
        pane.starting = Some(Starting { cancelled: Arc::default(), result: receiver, message: "Waiting".into() });
        app.assistant.threads.pane = Some(pane);
        assert_eq!(app.ui.right, None);
        stop_unavailable_pane(&mut app);
        assert!(app.assistant.threads.pane.as_ref().is_some_and(Pane::live), "the pane shows in its window");
        // Back in no pane at all, it stops.
        app.ui.pane_windows[0].out = false;
        stop_unavailable_pane(&mut app);
        assert!(!app.assistant.threads.pane.as_ref().is_some_and(Pane::live));
    }

    #[test]
    fn closing_the_pane_releases_queued_delegation_reports() {
        use rustgis_assistant::{Agent, Config, Entry, HttpResponse, Step, provider::Pause};
        use serde_json::json;

        let mut app = RustGisApp::with_sample();
        let mut agent = Agent::new(
            Config { model: "fixture".into(), key: "fixture".into(), pause: Pause::Never, ..Config::from_env("openai") },
            &app.session,
        );
        let spec = AgentSpec::from_id("goose").unwrap();
        agent.set_harnesses(vec![spec]);
        agent.set_agents_auto(true);
        assert!(matches!(agent.ask("Delegate a task", &app.session), Step::Send(_)));
        let response = |message: Value| {
            Ok(HttpResponse { status: 200, body: json!({"choices": [{"message": message}]}).to_string().into_bytes(), headers: vec![] })
        };
        let call = json!({"role": "assistant", "content": null, "tool_calls": [{
            "id": "d", "type": "function", "function": {
                "name": "delegate", "arguments": json!({"agent": "goose", "task": "Look"}).to_string()
            }
        }]});
        assert!(matches!(agent.receive(agent.generation(), response(call), &mut app.session), Step::Send(_)));
        assert_eq!(
            agent.receive(agent.generation(), response(json!({"role": "assistant", "content": "Delegated."})), &mut app.session),
            Step::Done
        );
        let delegation = agent.take_delegations().pop().unwrap();
        agent.thread_report(&delegation.thread, "Looked from the agent window.".into(), false);
        app.assistant.agent = Some(agent);
        app.services.http = Some(Box::new(|_, _| {}));
        app.relay = Some(rustgis_assistant::relay::Relay::start(0).unwrap());
        app.run("ui.pane.assistant", Value::Null).unwrap();
        let mut pane = Pane::new(spec, app.session.opened);
        let (_sender, receiver) = std::sync::mpsc::sync_channel(1);
        pane.starting = Some(Starting { cancelled: Arc::default(), result: receiver, message: "Waiting".into() });
        app.assistant.threads.pane = Some(pane);
        let ctx = egui::Context::default();

        let reported = |app: &RustGisApp| {
            app.assistant
                .messages()
                .iter()
                .any(|entry| matches!(entry, Entry::Note(note) if note.to_string().contains("Looked from the agent window.")))
        };
        poll(&mut app, &ctx);
        assert!(!reported(&app), "the direct session is still active");
        app.run("ui.pane.assistant", Value::Null).unwrap();
        stop_unavailable_pane(&mut app);
        assert!(in_pane(&app), "closing the pane keeps its transcript");
        poll(&mut app, &ctx);
        assert!(reported(&app), "the ended session no longer holds the report");
    }

    /// A thread's report waits while another AI is only looked at, also with the pane closed, and
    /// goes to the AI chosen in the end.
    #[test]
    fn a_threads_report_waits_for_the_ai_chosen() {
        use rustgis_assistant::{Agent, Config, Entry, HttpResponse, Step, provider::Pause};
        use serde_json::json;

        for (look, end, then) in [
            ("Use LM Studio or another OpenAI-compatible server", "Back to choices", "openai"),
            ("Use Ollama", "Back to choices", "openai"),
            ("Use Ollama", "Start chatting", "ollama"),
        ] {
            let mut app = RustGisApp::with_sample();
            app.services.http = Some(Box::new(|_, _| {}));
            app.assistant.agents_found = Some(Default::default());
            let mut h = harness_with(app, "openai");
            let app = h.state_mut();
            let config = Config { model: "m".into(), key: "k".into(), pause: Pause::Never, ..Config::from_env("openai") };
            let mut agent = Agent::new(config, &app.session);
            agent.set_harnesses(vec![AgentSpec::from_id("goose").unwrap()]);
            agent.set_agents_auto(true);
            assert!(matches!(agent.ask("Delegate a task", &app.session), Step::Send(_)));
            let response = |message: Value| {
                Ok(HttpResponse { status: 200, body: json!({"choices": [{"message": message}]}).to_string().into_bytes(), headers: vec![] })
            };
            let call = json!({"role": "assistant", "content": null, "tool_calls": [{"id": "d", "type": "function", "function": {
                "name": "delegate", "arguments": json!({"agent": "goose", "task": "Look"}).to_string()
            }}]});
            assert!(matches!(agent.receive(agent.generation(), response(call), &mut app.session), Step::Send(_)));
            let said = response(json!({"role": "assistant", "content": "Delegated."}));
            assert_eq!(agent.receive(agent.generation(), said, &mut app.session), Step::Done);
            let thread = agent.take_delegations().pop().unwrap().thread;
            app.assistant.agent = Some(agent);
            crate::assistantstart::show_choices(app);
            h.run_steps(4);
            h.get_by_label(look).click();
            h.run_steps(4);
            // The thread finishes while the page is open.
            h.state_mut().assistant.agent.as_mut().unwrap().thread_report(&thread, "Looked.".into(), false);
            let reported = |h: &Harness<'_, RustGisApp>| {
                h.state().assistant.messages().iter().any(|e| matches!(e, Entry::Note(n) if n.to_string().contains("Looked.")))
            };
            h.run_steps(4);
            assert!(!reported(&h), "{look}: not to an AI only looked at");
            for _ in 0..2 {
                h.state_mut().run("ui.pane.assistant", Value::Null).unwrap();
                h.run_steps(4);
                assert!(!reported(&h), "{look}: nor with the pane closed and opened");
            }
            h.get_by_label(end).click();
            h.run_steps(4);
            assert!(reported(&h) && h.state().assistant.busy(), "{look}, {end}: reported, and to be answered");
            assert_eq!(h.state().assistant.config().unwrap().provider, then, "{look}, {end}");
        }
    }

    #[test]
    fn agent_session_command_switch_reports_the_stopped_agent() {
        for params in [serde_json::json!({"ask": "Zoom to Tokyo"}), serde_json::json!({"connect": true})] {
            let mut app = RustGisApp::with_sample();
            let mut pane = Pane::new(AgentSpec::from_id("goose").unwrap(), app.session.opened);
            let (_sender, receiver) = std::sync::mpsc::sync_channel(1);
            pane.starting = Some(Starting { cancelled: Arc::default(), result: receiver, message: "Waiting".into() });
            app.assistant.threads.pane = Some(pane);
            let mark = app.session.notice_mark();
            app.run("ui.pane.assistant", params).unwrap();
            assert!(app.assistant.threads.pane.is_none());
            assert!(
                app.session
                    .notices_since(mark)
                    .iter()
                    .any(|n| n.text == "Agent stopped because a command switched the Assistant conversation.")
            );
        }
    }

    #[test]
    fn agent_session_private_relay_cleanup_preserves_saved_consent() {
        let mut app = RustGisApp::with_sample();
        let saved = Arc::new(std::sync::Mutex::new(Vec::new()));
        let writes = saved.clone();
        app.services.save_pref = Some(Box::new(move |key, value| writes.lock().unwrap().push((key.to_owned(), value.to_owned()))));
        app.relay = Some(rustgis_assistant::relay::Relay::start(0).unwrap());
        app.assistant.threads.relay_ours = true;
        stop_relay_if_unused(&mut app);
        assert!(app.relay.is_none());
        assert!(saved.lock().unwrap().is_empty(), "automatic cleanup is not a saved consent choice");
    }

    #[test]
    fn stopping_or_leaving_a_pending_pane_cancels_its_launch() {
        for stop in [true, false] {
            let mut pane = Pane::new(AgentSpec::from_id("goose").unwrap(), 0);
            let cancelled = Arc::new(AtomicBool::new(false));
            let (_sender, receiver) = std::sync::mpsc::sync_channel(1);
            pane.starting = Some(Starting { cancelled: cancelled.clone(), result: receiver, message: "Question".into() });
            if stop {
                pane.end("Stopped");
            } else {
                drop(pane);
            }
            assert!(cancelled.load(Ordering::Acquire), "the pending worker must see cancellation");
            let relay = rustgis_assistant::relay::Relay::start(0).unwrap();
            let work = tempfile::tempdir().unwrap();
            let exe = std::env::current_exe().unwrap();
            let result = Run::prepare(
                AgentSpec::from_id("goose").unwrap(),
                &crate::localagents::fixture_command(&exe),
                "ASK",
                &relay,
                &exe,
                work.path().to_path_buf(),
                AssistantAccess::Ask,
                egui::Context::default(),
                acp::Conversation::Direct,
                Some(&cancelled),
            );
            assert!(matches!(result, Err(why) if why == "Agent stopped. Send a message to start a new session."));
        }
    }

    #[test]
    fn failed_or_stale_start_leaves_the_draft_available() {
        let mut app = RustGisApp::with_sample();
        app.relay = Some(rustgis_assistant::relay::Relay::start(0).unwrap());
        app.run("ui.pane.assistant", Value::Null).unwrap();
        let ctx = egui::Context::default();
        let mut pane = Pane::new(AgentSpec::from_id("goose").unwrap(), app.session.opened);
        let ready_failure = || {
            let (sender, receiver) = std::sync::mpsc::sync_channel(1);
            assert!(sender.try_send(Err("Fixture launch failed".into())).is_ok());
            Starting { cancelled: Arc::default(), result: receiver, message: "Original question".into() }
        };
        pane.input = "Edit made during startup".into();
        pane.starting = Some(ready_failure());
        app.assistant.threads.pane = Some(pane);
        poll_pane(&mut app, &ctx);
        let pane = app.assistant.threads.pane.as_mut().unwrap();
        assert_eq!(pane.input, "Edit made during startup");
        assert!(matches!(pane.chat.feed.last(), Some(Feed::Status(text)) if text == "Fixture launch failed"));

        pane.starting = Some(ready_failure());
        pane.opened = app.session.opened.wrapping_add(1);
        poll_pane(&mut app, &ctx);
        let pane = app.assistant.threads.pane.as_ref().unwrap();
        assert!(!pane.live());
        assert!(matches!(pane.chat.feed.last(), Some(Feed::Status(text)) if text.starts_with("Agent stopped.")));
    }

    #[test]
    fn agent_pane_asks_stops_and_returns_to_the_builtin_draft() {
        let relay = rustgis_assistant::relay::Relay::start(0).unwrap();
        let mut app = RustGisApp::with_sample();
        app.assistant.agents_found = Some(installed_fixture());
        app.assistant.input = "Keep this draft".into();
        app.relay = Some(relay.clone());
        let mut h = assistant_harness(app);
        h.run_steps(3);
        assert!(!h.state().assistant.local_agents);
        h.get_by_label("Who answers").click();
        h.run_steps(3);
        h.get_by_label("OpenAI-compatible");
        assert!(h.query_by_label("ChatGPT").is_none(), "missing agent");
        h.get_by_label("goose").click();
        h.run_steps(3);
        assert!(in_pane(h.state()));
        assert!(h.query_by_label("How it answers").is_none(), "goose runs the AI set up in it");
        h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Access");
        assert!(h.query_by_label("Model").is_none());
        assert!(h.query_by_label("Assistant settings").is_none());

        // Submit a prepared child in place of a user's installed executable. The pane must
        // activate it at Ask, even if the worker started with a now-stale Full setting.
        let work = tempfile::tempdir().unwrap();
        let exe = std::env::current_exe().unwrap();
        let ctx = h.ctx.clone();
        let pane = h.state_mut().assistant.threads.pane.as_mut().unwrap();
        let prepared = Run::prepare(
            pane.spec,
            &crate::localagents::fixture_command(&exe),
            "ASK",
            &relay,
            &exe,
            work.path().to_path_buf(),
            AssistantAccess::Full,
            ctx,
            acp::Conversation::Direct,
            None,
        )
        .unwrap();
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        assert!(sender.try_send(Ok(prepared)).is_ok());
        pane.input = "ASK".into();
        pane.starting = Some(Starting { cancelled: Arc::default(), result: receiver, message: "ASK".into() });

        wait_for(&mut h, "An agent on this computer asks to:");
        // The connect page over the chat doesn't hide what waits for an answer.
        h.get_by_label("Who answers").click();
        h.run_steps(3);
        h.get_by_role_and_label(egui::accesskit::Role::Button, "Connect my agent").click();
        h.run_steps(3);
        h.get_by_label("Back to the conversation");
        h.get_by_label("An agent on this computer asks to:");
        h.get_by_label("Decline").click();
        h.run_steps(3);
        assert!(h.query_by_label("An agent on this computer asks to:").is_none());
        h.get_by_label("Back to the conversation").click();
        wait_for(&mut h, "Declined.");
        wait_for(&mut h, "Send");
        let model = |h: &Harness<'_, RustGisApp>| {
            h.state().assistant.threads.pane.as_ref().unwrap().run.as_ref().unwrap().models().0.unwrap().current
        };
        assert_eq!(model(&h), "standard");
        h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Model").click();
        h.run_steps(3);
        h.get_by_label("Advanced");
        h.get_by_label("Fast").click();
        let until = std::time::Instant::now() + Duration::from_secs(10);
        while model(&h) != "fast" {
            h.step();
            assert!(std::time::Instant::now() < until, "fake agent did not switch models");
            std::thread::sleep(Duration::from_millis(10)); // test-wait: the child replies asynchronously
        }

        h.step();
        assert_eq!(h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Model").value().as_deref(), Some("Fast"));
        h.state_mut().assistant.threads.pane.as_mut().unwrap().input = "HANG".into();
        h.step();
        h.get_by_label("Stop");
        h.get_by_label("Send").click();
        wait_for(&mut h, "• Working forever");
        h.get_by_label("Stop").click();
        h.run_steps(3);
        assert!(!h.state().assistant.threads.pane.as_ref().unwrap().live());
        h.get_by_label("Agent stopped. Send a message to start a new session.");

        // Let the child finish and exit before the next frame sees either event.
        let ctx = h.ctx.clone();
        let pane = h.state_mut().assistant.threads.pane.as_mut().unwrap();
        let run = Run::prepare(
            pane.spec,
            &crate::localagents::fixture_command(&exe),
            "ANSWER_AND_EXIT",
            &relay,
            &exe,
            work.path().to_path_buf(),
            AssistantAccess::Ask,
            ctx,
            acp::Conversation::Direct,
            None,
        )
        .unwrap()
        .begin(AssistantAccess::Ask)
        .unwrap();
        let until = std::time::Instant::now() + Duration::from_secs(10);
        while !run.finished() {
            assert!(std::time::Instant::now() < until, "fake agent did not exit");
            std::thread::sleep(Duration::from_millis(10)); // test-wait: wait for process exit before polling the pane
        }
        pane.chat.task("Please finish".into());
        pane.run = Some(run);
        wait_for(&mut h, "The agent exited. Send a message to start a new session.");
        assert_eq!(
            h.state()
                .assistant
                .threads
                .pane
                .as_ref()
                .unwrap()
                .chat
                .feed
                .iter()
                .filter(|line| { matches!(line, Feed::Said(text) | Feed::Status(text) if text == "Did the task.") })
                .count(),
            1,
            "an answer is shown once, as a reply"
        );
        h.get_by_label("Who answers").click();
        h.run_steps(3);
        h.get_by_label("OpenAI-compatible").click();
        h.run_steps(3);
        assert!(!in_pane(h.state()));
        assert_eq!(h.state().assistant.input, "Keep this draft");
        h.get_by_label("Assistant settings");
    }
}
