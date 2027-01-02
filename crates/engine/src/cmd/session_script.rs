//! The whole session as a script that does it again (`project.sessionScript`): every command the
//! session log kept, in order, as Python for the `rustgis` package or as `command-id {json}` lines
//! for the `run` tool, the Script pane and `script.run`.
//!
//! The source is the session log ([`crate::project_log`]): it holds each top-level command that
//! changed the project or named a file, from every front end and caller (the app, the command
//! line, Python, the Assistant and agents), with its parameters redacted as Copy as Code redacts
//! them. Reading and moving the view are not in it. What the log can't give back as it ran is a
//! comment saying why, never left out: a command that failed, one whose parameters were cut or had
//! secrets taken out, one a plugin asked for while it ran, one that read a file that is gone. What
//! the log no longer holds (past its limit, cleared, or run while it was off) is said at the top of
//! the script and as a `dropped.session-commands` loss.
//!
//! [`LOG_LIMIT`]: crate::project_log::LOG_LIMIT
//! [`LOG_PARAMS_BYTES`]: crate::project_log::LOG_PARAMS_BYTES

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};

use super::history::{file_stem, line, python, quoted};
use crate::project_log::{LogEntry, LogHistory};
use crate::{CmdResult, CommandSpec as C, Session};
use rustgis_data::error::ErrorCode;
use rustgis_data::loss::LossCode;

pub fn commands() -> Vec<C> {
    // It reads the session log, which holds the user's own commands, so it takes the file effect
    // as the log's own commands do, and asks wherever reading the log asks
    // (`policy::decide::full_access_asks`); a `path` writes it to a file too.
    vec![
        C::new("project.sessionScript", "Save Session As Script", "Project", script)
            .inputs(super::history::written_file)
            .roles(&[])
            .effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
            .view()
            .params(
                r#"{"format"?: "python" (default; for the rustgis package)|"command" (a line each: a command id, then its parameters as JSON, as the run tool and the Script pane take them), "path"?: ".py, .sh or .txt file to write it to as well (replaced when it is there)"} → without path: {fileName, text, commands: lines that run, comments: commands written as comments}; with path: {fileName, commands, comments, path: the file written} (and text in the browser, where the file is a download)"#,
            ),
    ]
}

/// Commands that don't do the session's work again: they read or write its log and its code.
const NOT_WORK: &[&str] = &["project.sessionScript", "project.exportLog", "project.log", "gp.historyScript", "gp.historyCode"];

/// Commands whose picture is drawn at the map's view, which the log doesn't keep.
const DRAWN_AT_THE_VIEW: &[&str] = &["share.exportMap", "map.exportOrbit", "map.exportBlock", "animation.export"];

#[derive(Clone, Copy, PartialEq)]
enum Format {
    Python,
    Command,
}

/// One entry of the log as the script writes it.
enum Step {
    /// A command to run, with its parameters, and notes to put above it.
    Run { notes: Vec<String>, cmd: String, params: Value, calls: usize },
    /// A comment saying why the command isn't run, with the command commented out when it can be
    /// written.
    Comment { why: String, cmd: Option<(String, Value)> },
    /// A note with no command: the log was cleared or turned off or on here.
    Note(String),
    /// A `script.run`'s own lines, written as they are (the command format: a script can't run
    /// a script).
    Lines { notes: Vec<String>, script: String },
}

/// What the script knows while it goes through the log.
struct Walk {
    format: Format,
    gone: Files,
    history: ReplayHistory,
    /// Files a step the script runs writes: a later read of one finds it there again.
    made: HashSet<String>,
    /// The script no longer makes the same undo steps the session did (a step it leaves out, or
    /// makes in parts): an undo or redo from here on would take back a different one.
    diverged: bool,
    /// A step before this was omitted or failed (not just flattened from a succeeding script),
    /// so a later restore could bring back a different checkpoint than the session did.
    checkpoint_diverged: bool,
}

/// `project.sessionScript`. It runs on the thread that calls it: the log holds at most
/// [`LOG_LIMIT`] entries of at most [`LOG_PARAMS_BYTES`] of parameters each, and the only I/O is one
/// look at each file they read and the one file it writes.
///
/// [`LOG_LIMIT`]: crate::project_log::LOG_LIMIT
/// [`LOG_PARAMS_BYTES`]: crate::project_log::LOG_PARAMS_BYTES
fn script(s: &mut Session, p: &Value) -> CmdResult {
    super::history::code_path(p)?;
    let format = match p.get("format").filter(|v| !v.is_null()) {
        None => Format::Python,
        Some(Value::String(f)) if f.eq_ignore_ascii_case("python") => Format::Python,
        Some(Value::String(f)) if f.eq_ignore_ascii_case("command") => Format::Command,
        Some(other) => {
            let other = other.as_str().map_or_else(|| other.to_string(), line);
            return Err(ErrorCode::InvalidParameter.message(format!("unknown format '{other}': python or command")));
        }
    };
    if s.log.is_empty() {
        return Err("the session log is empty: nothing has changed the project yet".into());
    }
    // Turned off however it was, counted by the log itself: a script's line turning it off leaves
    // no entry, and then where the gap is isn't known, so no undo is trusted.
    let turned_off = s.log.turned_off();
    let off_entries = turned_off_in_entries(s.log.entries());
    let off = turned_off > 0;
    let initial_diverged = s.log.dropped() > 0 || turned_off > off_entries;
    let mut walk = Walk {
        format,
        history: ReplayHistory::default(),
        gone: Files::default(),
        made: HashSet::new(),
        diverged: initial_diverged,
        checkpoint_diverged: initial_diverged,
    };
    let mut cleared = false;
    let mut on = true;
    let mut steps = Vec::with_capacity(s.log.len());
    for e in s.log.entries() {
        let step = match e.command.as_str() {
            "project.logCommands" if e.ok => {
                let was = on;
                on = logged_on(e, was);
                match (was, on) {
                    (true, false) => {
                        walk.diverged = true;
                        walk.checkpoint_diverged = true;
                        Step::Note("The session log was turned off here: what ran until it was turned on again isn't in it.".into())
                    }
                    (false, true) => Step::Note("The session log was turned on here.".into()),
                    _ => Step::Note(if on { "The session log is on here." } else { "The session log is off here." }.into()),
                }
            }
            "project.clearLog" => {
                cleared = true;
                walk.diverged = true;
                walk.checkpoint_diverged = true;
                Step::Note("The session log was cleared here: what ran before isn't in it.".into())
            }
            _ => walk.step(e),
        };
        steps.push(step);
    }
    // The script starts from nothing when the first command it runs replaces the project (new,
    // open, a template); else it starts in the project open before the log's first command.
    let first_run = steps.iter().find_map(|step| match step {
        Step::Run { cmd, .. } => Some(cmd.clone()),
        Step::Lines { script, .. } => script.lines().filter_map(crate::parameters::script_line).find_map(Result::ok).map(|(id, _)| id),
        Step::Comment { .. } | Step::Note(_) => None,
    });
    let starts_new = first_run.is_none_or(|cmd| super::spec(&cmd).is_some_and(|c| c.effects.contains(crate::policy::Effect::Replaces)));
    let first = s.log.entries().find(|e| !matches!(e.command.as_str(), "project.logCommands" | "project.clearLog"));
    // That project's file, when it is known: the open one's, when no command since replaced the
    // project or saved it to another file (else the file it started from isn't known).
    let opening = (!starts_new).then(|| {
        let mut first = first.map(|e| (e.project.clone(), e.opened)).unwrap_or_default();
        if first.0.is_empty() {
            first.0 = s.project.name.clone();
        }
        let saved_elsewhere = |e: &LogEntry| {
            e.ok && (e.command == "project.saveAs" || e.command == "project.save" && e.params.get("path").is_some_and(|p| !p.is_null()))
        };
        let same = first.1 == s.opened && s.log.entries().all(|e| e.opened == first.1 && !saved_elsewhere(e));
        (s.path.as_ref().filter(|_| same).map(|p| p.display().to_string()), first.0)
    });

    let mut body = String::new();
    let (mut commands, mut comments) = (0usize, 0usize);
    if let Some((path, _)) = &opening {
        body.push('\n');
        match path {
            Some(path) => {
                body.push_str(&written(format, "project.open", &json!({"path": path})));
                commands += 1;
            }
            None => {
                for l in written(format, "project.open", &json!({"path": "…"})).lines() {
                    body.push_str(&format!("# {l}\n"));
                }
                body.push_str("# (fill in the file it was saved as then, or run the script in that project)");
            }
        }
        body.push('\n');
    }
    for (n, (e, step)) in s.log.entries().zip(steps).enumerate() {
        let title = format!("# {}. {} ({} UTC)", n + 1, line(&e.command), e.time_utc());
        body.push('\n');
        match step {
            Step::Run { notes, cmd, params, calls } => {
                body.push_str(&title);
                body.push('\n');
                for note in notes {
                    body.push_str(&format!("# {note}\n"));
                }
                // Command scripts already leave history moves as comments. A Python loop
                // keeps repeated Undo and Redo of a large drop linear in the log size.
                if calls > 1 {
                    body.push_str(&format!("for _ in range({calls}):\n    "));
                }
                body.push_str(&written(format, &cmd, &params));
                body.push('\n');
                commands += calls;
            }
            Step::Comment { why, cmd } => {
                body.push_str(&format!("{title}: {why}\n"));
                if let Some((cmd, params)) = cmd {
                    for l in written(format, &cmd, &params).lines() {
                        body.push_str(&format!("# {l}\n"));
                    }
                }
                comments += 1;
            }
            Step::Note(note) => body.push_str(&format!("{title}: {note}\n")),
            Step::Lines { notes, script } => {
                body.push_str(&format!("{title}: its lines, one by one\n"));
                for note in notes {
                    body.push_str(&format!("# {note}\n"));
                }
                for l in script.lines() {
                    body.push_str(l);
                    body.push('\n');
                    commands += usize::from(crate::parameters::script_line(l).is_some());
                }
            }
        }
    }

    let mut text = String::new();
    let mut header = vec![
        "The commands this RustGIS session ran that changed a project or wrote a file, in order, as its log kept them.".to_string(),
        "Run in a new session, they make the same changes and write the same files.".into(),
        "Reading and moving the view aren't in the log, nor which map and layer were active: a command that leaves out its layer acts on the one active when it runs.".into(),
        "A command that can't be run as it ran is a comment saying why.".into(),
    ];
    if let Some(dropped) = s.log.dropped_said() {
        header.push(format!("Not here: {dropped}."));
    }
    if cleared {
        header.push("The log was cleared during the session: what ran before that isn't here.".into());
    }
    if off {
        header.push("The log was turned off during the session: what ran while it was off isn't here.".into());
    }
    if let Some((path, name)) = &opening {
        header.push(format!("It starts in the project {}, open before the log's first command:", quoted(&line(name))));
        header.push(if path.is_some() {
            "this opens its file, which must be as it was then (not saved since with these changes).".into()
        } else {
            "its file isn't known (never saved, or saved elsewhere since): open it as it was then, or run the script in it.".into()
        });
    }
    // `script.run` and the `run` tool take so many lines at once (the header's own are counted).
    let lines = body.lines().count() + header.len() + 1;
    if format == Format::Command && lines > super::workflows::MAX_SCRIPT_LINES {
        header.push(format!(
            "It has {lines} lines, more than the {} a script runs at once: run it in parts, each starting after a numbered comment.",
            super::workflows::MAX_SCRIPT_LINES
        ));
    }
    for h in &header {
        text.push_str(&format!("# {h}\n"));
    }
    if format == Format::Python {
        text.push_str("import rustgis\n\ns = rustgis.Session()\n");
    }
    text.push_str(&body);

    // What the script can't do again, said once with its count.
    let dropped = s.log.dropped();
    let n = u64::try_from(comments).unwrap_or(u64::MAX).saturating_add(dropped);
    if n > 0 || cleared || off {
        // The log doesn't count what ran before it was cleared or while it was off.
        let template = if (cleared || off) && n == 0 {
            "The session script leaves out what ran before the session log was cleared or while it was off: the log doesn't hold how many commands that was."
        } else if cleared || off {
            "The session script can't do {n} of the session's commands again as they ran ({comments} are comments saying why, {dropped} are no longer in the session log), and leaves out what ran before the log was cleared or while it was off, which the log doesn't count."
        } else {
            "The session script can't do {n} of the session's commands again as they ran: {comments} are comments saying why, {dropped} are no longer in the session log."
        };
        let text = crate::notice_text::NoticeText::format(
            template,
            [("n", n.to_string().into()), ("comments", comments.to_string().into()), ("dropped", dropped.to_string().into())],
        );
        s.notify_loss(LossCode::DroppedSessionCommands, text);
    }
    let ext = if format == Format::Python { "py" } else { "txt" };
    let name = format!("{}_session.{ext}", file_stem(&s.project.name));
    // The file holds the text, unless it is a download, which the caller can't read back.
    let answer = if p.get("path").is_some_and(|path| !path.is_null()) && !s.downloads_files() {
        json!({"fileName": name, "commands": commands, "comments": comments})
    } else {
        json!({"fileName": name, "text": text, "commands": commands, "comments": comments})
    };
    super::history::written(s, "project.sessionScript", p, &text, answer)
}

/// Python adds each dropped file separately. Track the retained steps even
/// after later edits evict the first file of a group.
#[derive(Default)]
struct ReplayHistory {
    depth: usize,
    files_by_state: HashMap<u64, usize>,
}

impl ReplayHistory {
    /// None if the whole move no longer fits. Never emit a partial Undo loop.
    fn calls(&mut self, e: &LogEntry) -> Option<usize> {
        use crate::undo_memory::MAX_HISTORY_STEPS;
        let calls = match e.history {
            Some(LogHistory::JoinedFile { before, after }) => {
                let files = self.files_by_state.remove(&before).unwrap_or(1) + 1;
                self.files_by_state.insert(after, files);
                1
            }
            Some(LogHistory::Move(state)) => {
                let count = self.files_by_state.get(&state).copied().unwrap_or(1);
                if e.command == "edit.undo" {
                    if count > self.depth && !self.files_by_state.is_empty() {
                        return None;
                    }
                    self.depth = self.depth.saturating_sub(count);
                    return Some(count);
                }
                count
            }
            Some(LogHistory::Edit) => 1,
            None => return Some(1),
        };
        self.depth = (self.depth + calls).min(MAX_HISTORY_STEPS);
        Some(calls)
    }
}

impl Walk {
    /// What the script does with log entry `e`.
    fn step(&mut self, e: &LogEntry) -> Step {
        let step = self.step_of(e);
        // A step the session made and the script doesn't, as it made it.
        let omitted =
            matches!(&step, Step::Comment { .. }) && (e.ok || changes_project(&e.command)) && !NOT_WORK.contains(&e.command.as_str());
        let made_differently = omitted || matches!(&step, Step::Lines { .. });
        self.diverged |= made_differently;
        self.checkpoint_diverged |= omitted;
        step
    }

    fn step_of(&mut self, e: &LogEntry) -> Step {
        let cmd = e.command.clone();
        // Undo and redo take no parameter: the log keeps the step's label.
        let undo = matches!(cmd.as_str(), "edit.undo" | "edit.redo");
        let params = if undo { json!({}) } else { e.params.clone() };
        if !writable_id(&cmd) {
            return Step::Comment { why: "its id can't be written as a command".into(), cmd: None };
        }
        let with = |why: String| Step::Comment { why, cmd: Some((cmd.clone(), params.clone())) };
        if !e.ok {
            let error = e.error.as_deref().map(line).unwrap_or_default();
            let part = if changes_project(&cmd) { "; anything it changed before it failed isn't changed here" } else { "" };
            return with(format!("failed when it ran ({error}){part}"));
        }
        if NOT_WORK.contains(&cmd.as_str()) {
            return with("it reads or writes the session's code or log, not its work".into());
        }
        if undo && self.format == Format::Command {
            return with("a script is one undo step, so an undo in it can't take back one of its lines: run it by itself".into());
        }
        if undo && self.diverged {
            return with(
                "a step before it isn't made here as it was made then, so this would take back or bring back a different one".into(),
            );
        }
        // As it ran, not as its parameters read: a task may be another one since, or gone.
        if e.restored && self.checkpoint_diverged {
            return with("a step before it isn't made here as it was made then, so this would restore a different state".into());
        }
        if e.partial {
            return with(
                "its parameters were cut to fit the log, or had a password, key or token taken out: fill them in to run it".into(),
            );
        }
        if let Some(plugin) = &e.plugin {
            return with(format!(
                "the plugin {} asked for it while it ran, so running the plugin's command does it again",
                quoted(&line(plugin))
            ));
        }
        let nested = (cmd == "script.run").then(|| params.get("script").and_then(Value::as_str)).flatten().map(Nested::of);
        if let Some(path) = e.inputs.iter().find(|i| {
            i.incomplete.is_none()
                && !self.made.contains(&i.path)
                && !nested.as_ref().is_some_and(|nested| nested.made_first.contains(&i.path))
                && self.gone.missing(&i.path)
        }) {
            return with(format!("it read {}, which is no longer there", line(&path.path)));
        }
        let mut notes = Vec::new();
        if let Some(path) = e.inputs.iter().find(|i| i.incomplete.is_none() && self.gone.changed(i)) {
            notes.push(format!("It read {}, which has changed since.", line(&path.path)));
        }
        if self.format == Format::Command && super::workflows::refused_in_script(&cmd) {
            // A script's own lines run one by one; anything else a script can't run is run by itself.
            if cmd == "script.run"
                && let Some(lines) = params.get("script").and_then(Value::as_str)
            {
                // An undo among them would take back a step of the script's own instead.
                let undoes = lines
                    .lines()
                    .filter_map(crate::parameters::script_line)
                    .any(|l| l.is_ok_and(|(id, _)| matches!(id.as_str(), "edit.undo" | "edit.redo")));
                if !undoes {
                    let nested = nested.unwrap_or_else(|| Nested::of(lines));
                    self.made.extend(nested.made);
                    if nested.drawn {
                        notes.push(view_note().into());
                    }
                    return Step::Lines { notes, script: lines.to_string() };
                }
            }
            return with("a script can't run it: run it by itself".into());
        }
        if DRAWN_AT_THE_VIEW.contains(&cmd.as_str()) {
            notes.push(view_note().into());
        }
        if let Some(nested) = nested {
            if nested.drawn {
                notes.push(view_note().into());
            }
            self.made.extend(nested.made);
        }
        if let Some(path) = params.get("path").and_then(Value::as_str) {
            self.made.insert(path.to_string());
        }
        let calls = if self.format == Format::Python {
            let Some(calls) = self.history.calls(e) else {
                return with(format!(
                    "Python adds dropped files separately. This Undo needs more than the {} history steps kept during replay",
                    crate::undo_memory::MAX_HISTORY_STEPS
                ));
            };
            calls
        } else {
            1
        };
        Step::Run { notes, cmd, params, calls }
    }
}

/// What replaying a `script.run` makes. Paths keep the spelling in the script, as top-level output
/// paths keep theirs.
#[derive(Default)]
struct Nested {
    /// The files its lines write.
    made: HashSet<String>,
    /// Those named by no line before the one that writes them, nor there as an input too: a later
    /// line's read of one finds it there.
    made_first: HashSet<String>,
    /// Whether one of its lines draws the map at the view.
    drawn: bool,
}

impl Nested {
    fn of(script: &str) -> Self {
        let mut nested = Self::default();
        let lines: Vec<_> = script.lines().filter_map(crate::parameters::script_line).filter_map(Result::ok).collect();
        for (n, (id, params)) in lines.iter().enumerate() {
            nested.drawn |= DRAWN_AT_THE_VIEW.contains(&id.as_str());
            if let Some(path) = written_path(id, params)
                && nested.made.insert(path.to_string())
                && lines.iter().take(n + 1).map(|(_, params)| mentions(params, path)).sum::<usize>() <= 1
            {
                nested.made_first.insert(path.to_string());
            }
        }
        nested
    }
}

/// The file `id` writes when it runs with `params`, as given: a command's own, or the output of the
/// tool `gp.run` runs.
fn written_path<'a>(id: &str, params: &'a Value) -> Option<&'a str> {
    let written = if id == "gp.run" {
        let tool = super::gp::resolve_tool(params.get("tool")?.as_str()?)?;
        super::exports::destination(id, params.get("params")?, Some(tool))
    } else {
        super::exports::destination(id, params, None)
    };
    written.map(|(_, path)| path)
}

/// How many texts in `params` are `path`, spaces around them aside: a tool's output is trimmed.
fn mentions(params: &Value, path: &str) -> usize {
    match params {
        Value::String(text) => usize::from(text.trim() == path.trim()),
        Value::Array(values) => values.iter().map(|v| mentions(v, path)).sum(),
        Value::Object(keys) => keys.values().map(|v| mentions(v, path)).sum(),
        _ => 0,
    }
}

fn view_note() -> &'static str {
    "It drew the map at the view of the time, which the log doesn't keep: set the view before it."
}

/// Whether `id` is a command that changes the project (an unknown one may).
fn changes_project(id: &str) -> bool {
    super::spec(id).is_none_or(crate::CommandSpec::changes_project)
}

/// Whether the log is on after `e`, a `project.logCommands` that ran well, when it was `was`.
fn logged_on(e: &LogEntry, was: bool) -> bool {
    match e.params.get("on") {
        None | Some(Value::Null) => !was,
        Some(v) => v.as_bool().unwrap_or(was),
    }
}

/// How many times the log's own entries turned it off.
fn turned_off_in_entries<'a>(entries: impl Iterator<Item = &'a LogEntry>) -> u64 {
    let mut on = true;
    let mut n = 0u64;
    for e in entries.filter(|e| e.ok && e.command == "project.logCommands") {
        let was = on;
        on = logged_on(e, was);
        n += u64::from(was && !on);
    }
    n
}

/// The line that runs `cmd` with `params` in `format`.
fn written(format: Format, cmd: &str, params: &Value) -> String {
    let empty = params.is_null() || params.as_object().is_some_and(serde_json::Map::is_empty);
    match format {
        Format::Python if empty => format!("s.run({})", quoted(cmd)),
        Format::Python => python(cmd, params),
        Format::Command if empty => cmd.to_string(),
        Format::Command => format!("{cmd} {params}"),
    }
}

/// Whether `id` can be written as the start of a command line and in a comment: a registered
/// command's or a plugin's, with no space, quote or control character in it.
fn writable_id(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ':' | '/'))
}

/// What is known of the files the log's entries read: looked at once each.
#[derive(Default)]
#[cfg_attr(target_arch = "wasm32", allow(dead_code, reason = "the browser has no files to look at"))]
struct Files(HashMap<String, Look>);

/// What a look at a file found.
#[derive(Clone)]
#[cfg_attr(target_arch = "wasm32", allow(dead_code, reason = "the browser has no files to look at"))]
enum Look {
    /// It is there, with its size and modification time.
    There(u64, Option<String>),
    /// It isn't there.
    Gone,
    /// It wasn't or couldn't be looked at (another error than its absence, a path that isn't a
    /// full local one or that the log kept with a secret taken out, the browser).
    Unknown,
}

impl Files {
    #[cfg(not(target_arch = "wasm32"))]
    fn now(&mut self, path: &str) -> Look {
        if !std::path::Path::new(path).is_absolute() || path.contains("[REDACTED]") {
            return Look::Unknown;
        }
        self.0
            .entry(path.to_string())
            .or_insert_with(|| match std::fs::metadata(path) {
                Ok(m) => {
                    let modified =
                        m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_nanos().to_string());
                    Look::There(m.len(), modified)
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Look::Gone,
                Err(_) => Look::Unknown,
            })
            .clone()
    }

    #[cfg(target_arch = "wasm32")]
    fn now(&mut self, _: &str) -> Look {
        Look::Unknown
    }

    fn missing(&mut self, path: &str) -> bool {
        matches!(self.now(path), Look::Gone)
    }

    fn changed(&mut self, read: &rustgis_data::provenance::Fingerprint) -> bool {
        match self.now(&read.path) {
            Look::There(size, modified) => {
                read.size.is_some_and(|s| s != size) || read.modified_ns.as_ref().zip(modified.as_ref()).is_some_and(|(a, b)| a != b)
            }
            Look::Gone | Look::Unknown => false,
        }
    }
}
