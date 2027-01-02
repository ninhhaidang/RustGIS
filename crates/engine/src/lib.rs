//! L4: the session (project, undo, active map/layer/tool) and the command registry.
//!
//! **Everything is a command.** Each user-visible action is a [`CommandSpec`] with an id; the
//! ribbon, keyboard shortcuts, command search and the command line all dispatch through
//! [`Session::run`]. Programmatic calls never open dialogs.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod attention;
pub mod box_edit;
mod checkpoints;
pub mod circle_edit;
pub mod cmd;
pub mod connections;
mod construction;
#[cfg(any(target_arch = "wasm32", test))]
pub mod cooperative;
pub mod durable;
pub mod extensions;
mod failure;
#[cfg(not(target_arch = "wasm32"))]
pub use failure::BackgroundStart;
pub use failure::{StartedOn, given_file};
pub mod geometry_calc;
pub mod grids;
pub mod image_grid;
#[cfg(not(target_arch = "wasm32"))]
pub mod journal;
pub mod model;
mod notice_text;
#[cfg(not(target_arch = "wasm32"))]
pub mod observe;
pub mod peer;
pub mod platform;
pub mod policy;
#[cfg(not(target_arch = "wasm32"))]
pub mod prefs;
pub mod project;
mod roles;
pub mod shape_conversion;
pub use peer::Peer;
pub(crate) use roles::{Document, ParamRole, Role};
mod parameters;
pub mod problem_report;
pub mod project_log;
mod received;
pub use parameters::{params_envelope, script_line, split_script_id};
pub use project_log::{LogCopy, log_identifier, log_params};
pub mod s3_connections;
pub mod s3_keys;
#[cfg(test)]
mod s3_saved_tests;
pub mod sample;
#[cfg(feature = "schema")]
pub mod schema;
pub mod service_logins;
pub mod service_tokens;
pub mod sources;
pub mod surface;
#[cfg(test)]
mod tests;
mod undo_memory;

pub use project::Project;
pub use project::capabilities::{commands_capabilities, unknown_capabilities};
pub use rustgis_analysis as analysis;
pub use rustgis_data as data;
pub use rustgis_geom as geom;
pub use rustgis_map as map;
pub use rustgis_plugins as plugins;
pub use rustgis_render as render;

use std::path::PathBuf;

use rustgis_map::{Camera, Map};
use serde_json::Value;

/// Opaque deferred request. Reading its parameters does not claim or widen its authority.
pub struct UrlRequest {
    key: u64,
    params: Value,
    authority: std::sync::Arc<policy::Continuation>,
    /// For a window asked with `"bbox": "view"`: the box the view was then, kept apart from its
    /// parameters, which a caller gives and a command run again is matched by.
    view: Option<[f64; 4]>,
}
impl UrlRequest {
    pub fn key(&self) -> u64 {
        self.key
    }
    pub fn params(&self) -> &Value {
        &self.params
    }
    /// The box `"bbox": "view"` was when the command asked (`cmd::layer::window_asked_in`).
    pub fn view_asked(&self) -> Option<[f64; 4]> {
        self.view
    }
}

/// Preference key for the whole-read cap, shared by the desktop and browser.
pub const READ_BUDGET_KEY: &str = "whole_read_budget";

/// The prefix for this version's whole-read cap preference.
pub const READ_BUDGET_VERSION: &str = "v1:";

/// What a command's handler returns.
pub type CmdResult = Result<Value, String>;
/// [`CmdResult`] with an error that says what is known of the failure ([`Session::run_detailed`]).
pub type RunResult = Result<Value, rustgis_data::cmd_error::CmdError>;

/// A download that landed read already: its layer, and what reading it skipped or noticed.
pub(crate) type LandedRead = Box<(rustgis_data::Dataset, rustgis_data::ReadReport)>;

/// A command's desktop background execution path, when its parameters call for it.
#[derive(Clone, Copy)]
pub(crate) enum OffTheWindow {
    None,
    TableEdit { name: &'static str, handler: cmd::edit::TableHandler, read: Option<cmd::reads::ReadSpec> },
    Read(cmd::reads::ReadSpec),
    Export { name: &'static str, start: cmd::exports::Start, opens: Option<cmd::exports::Opens> },
    Raster { name: &'static str, start: cmd::workflows::Start },
}

impl OffTheWindow {
    pub(crate) const fn read(self) -> Option<cmd::reads::ReadSpec> {
        match self {
            Self::Read(read) => Some(read),
            Self::TableEdit { read, .. } => read,
            _ => None,
        }
    }
}

/// Who is selecting a background read for a scoped command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackgroundCaller {
    /// Selects asynchronous source reads and selects additional read workers on native targets.
    Assistant,
    /// Selects the reads offered by the relay, including every valid Identify request.
    Mcp,
}

/// How a declaration opts into scoped read preparation. Commands are closed to it by default.
#[derive(Clone, Copy)]
pub(crate) enum ScopedRead {
    /// Scoped preparation is unavailable.
    None,
    /// MCP selects this read on any target. The Assistant selects it on native targets.
    Native,
    /// MCP selects Identify. The Assistant also requires an in-place raster and a non-deferred call.
    Identify,
    /// Both callers select spectral reads from rasters read in place.
    Spectral,
    /// Both callers select elevation reads from a raster surface read in place.
    Surface,
    /// MCP selects a required reread. The Assistant also requires a native target.
    RasterUnits,
    /// Both callers select a required ambiguous-area scan on native targets.
    AmbiguousAreas,
    /// Both callers select package listing on native targets.
    Package,
    /// Both callers have an export's file written off the window on native targets.
    Export,
    /// Both callers select what asks a STAC server, or a search area that is widened or read from a file, on native targets.
    SearchArea,
}

/// Whether a script can run a command on a copy and replay the line on the live session.
/// The copy can run a line whose results replay takes, or one that changes only state compared by
/// value, such as a selection or definition query. Layer edits make their own rows on each run.
/// Standalone table edits record their result and have a separate selector check.
#[derive(Clone, Copy)]
pub(crate) enum OnACopy {
    #[cfg(not(target_arch = "wasm32"))]
    /// Run on the live session, subject to the standalone table rule.
    No,
    /// Replay takes the recorded work. Models and batches still check the tools they run.
    Yes,
    /// Check the invocation with the file and authority classifier before running on the copy.
    UnlessItTouchesFiles,
}

/// A command.
#[derive(Clone, Copy)]
pub struct CommandSpec {
    pub id: &'static str,
    pub label: &'static str,
    /// Where it lives in the UI: `Home › Navigate`, `Analyze › Geoprocessing`…
    pub location: &'static str,
    /// Default shortcut (`Mod+S`, `F5`); `Mod` = Ctrl, or ⌘ on macOS. The UI's keymap adds it
    /// to its own defaults when the key is free.
    pub shortcut: &'static str,
    /// Parameter description for scripts and agents.
    pub params: &'static str,
    /// Whether it takes an automatic project-edit transaction (undo snapshot and dirty marking).
    /// Changes committed without that transaction declare `Effect::Edits` explicitly.
    pub mutates: bool,
    /// `None` = enabled; `Some(reason)` = disabled.
    pub enabled: fn(&Session) -> Option<&'static str>,
    pub run: policy::Handler,
    /// Reviewed reach, independently consumed by the engine policy.
    pub effects: policy::Effects,
    /// Optional parameter-dependent effects declared by the command itself (#1316, #2642).
    pub(crate) param_effects: Option<fn(&Value) -> policy::Effects>,
    /// Whether an explicit `"path": null` means no output file (stay in memory) rather than a
    /// place key reaching files (#1316, #2642).
    pub(crate) null_path_in_memory: bool,
    /// Optional predicate declaring when a `Files`-marked command stays inside the in-memory
    /// project (e.g. `raster.mosaic` over in-memory layers with no output `path`) (#1316, #2642).
    pub(crate) stays_in_project: Option<fn(&Session, &Value) -> bool>,
    /// Reviewed builtin durable-output roles. Extension parameters remain opaque.
    pub(crate) roles: Option<&'static [ParamRole]>,
    /// Pure executor-owned resolution for commands whose inputs exceed the common layer selector.
    pub(crate) transition: Option<fn(&cmd::InputContext<'_>, &Value) -> Result<Option<cmd::Selection>, String>>,
    pub(crate) inputs: Option<fn(&cmd::InputContext<'_>, &Value) -> Result<cmd::Inputs, String>>,
    /// As a step of another command, it is atomic: it runs in a [`Session::savepoint`], undone
    /// whole when it fails, since a plugin may handle the error and go on.
    pub(crate) atomic: bool,
    pub(crate) off_the_window: OffTheWindow,
    pub(crate) scoped_read: ScopedRead,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) on_a_copy: OnACopy,
}

fn always(_: &Session) -> Option<&'static str> {
    None
}

impl CommandSpec {
    /// The top-level keys its [`params`](CommandSpec::params) description names, or `None` when
    /// the description is not a `{"key": …}` object (nothing to check against).
    pub fn param_keys(&self) -> Option<Vec<&'static str>> {
        param_keys(self.params)
    }

    /// Whether it can change the project, including external commits that update metadata
    /// without an automatic undo snapshot. Logging and command discovery use this contract.
    pub const fn changes_project(&self) -> bool {
        self.mutates || self.effects.contains(policy::Effect::Edits)
    }

    /// Whether the parameter description includes a required top-level input.
    pub fn needs_input(&self) -> bool {
        needs_input(self.params)
    }

    pub const fn new(id: &'static str, label: &'static str, location: &'static str, run: fn(&mut Session, &Value) -> CmdResult) -> Self {
        CommandSpec {
            id,
            label,
            location,
            shortcut: "",
            params: "{}",
            mutates: true,
            enabled: always,
            run: policy::Handler::new(run),
            effects: policy::Effects::UNREVIEWED,
            param_effects: None,
            null_path_in_memory: false,
            stays_in_project: None,
            roles: None,
            inputs: None,
            transition: None,
            atomic: false,
            off_the_window: OffTheWindow::None,
            scoped_read: ScopedRead::None,
            #[cfg(not(target_arch = "wasm32"))]
            on_a_copy: OnACopy::No,
        }
    }
    /// Whether this command declares a desktop background path for any of its inputs.
    #[cfg(not(target_arch = "wasm32"))]
    pub const fn declares_background_work(&self) -> bool {
        !matches!(self.off_the_window, OffTheWindow::None)
    }

    /// A table write prepared on a worker, with its progress label and a handler that runs
    /// on a session containing only the input table.
    pub(crate) const fn table_edit(mut self, name: &'static str, handler: cmd::edit::TableHandler) -> Self {
        self.off_the_window = OffTheWindow::TableEdit { name, handler, read: self.off_the_window.read() };
        self
    }
    /// Whether this command opted into scoped read preparation.
    pub(crate) const fn declares_scoped_read(&self) -> bool {
        !matches!(self.scoped_read, ScopedRead::None)
    }

    /// Opts into scoped read preparation with the command's worker-selection rule.
    pub(crate) const fn scoped_read(mut self, rule: ScopedRead) -> Self {
        self.scoped_read = rule;
        self
    }

    /// Declares the preparation, label and worker-start fallback for a read before the command.
    pub(crate) const fn read_ahead(mut self, name: &'static str, refuses_without_thread: bool, ahead: cmd::reads::Ahead) -> Self {
        #[cfg(target_arch = "wasm32")]
        let _ = refuses_without_thread;
        let read = cmd::reads::ReadSpec {
            name,
            #[cfg(not(target_arch = "wasm32"))]
            refuses_without_thread,
            ahead,
            opens: None,
        };
        self.off_the_window = match self.off_the_window {
            // Adding a feature can prepare an elevation read or a standalone table write.
            OffTheWindow::TableEdit { name, handler, .. } => OffTheWindow::TableEdit { name, handler, read: Some(read) },
            _ => OffTheWindow::Read(read),
        };
        self
    }
    /// An export's progress label and the preparation function that captures its inputs. One an
    /// agent asks for is written off the window too, unless `scoped_read` after this says not.
    pub(crate) const fn export(mut self, name: &'static str, start: cmd::exports::Start) -> Self {
        self.off_the_window = OffTheWindow::Export { name, start, opens: None };
        debug_assert!(matches!(self.scoped_read, ScopedRead::None), "scoped_read follows export, which sets its own");
        self.scoped_read = ScopedRead::Export;
        self
    }
    /// What an export or a read ahead opens in the session before its preparation function (a saved
    /// login is read, as a request to it reads it): it changes the accounts the work is bound to, so
    /// it comes before they are recorded. An export's runs where the export starts, on the command's
    /// own run and where the app starts it; a read's where the read is prepared.
    pub(crate) const fn opens(mut self, opens: cmd::exports::Opens) -> Self {
        debug_assert!(
            matches!(self.off_the_window, OffTheWindow::Export { .. } | OffTheWindow::Read(_)),
            "opens follows export or read_ahead"
        );
        self.off_the_window = match self.off_the_window {
            OffTheWindow::Export { name, start, .. } => OffTheWindow::Export { name, start, opens: Some(opens) },
            OffTheWindow::Read(read) => OffTheWindow::Read(cmd::reads::ReadSpec { opens: Some(opens), ..read }),
            other => other,
        };
        self
    }
    /// A raster command's progress label and the preparation function that captures its inputs.
    pub(crate) const fn raster(mut self, name: &'static str, start: cmd::workflows::Start) -> Self {
        self.off_the_window = OffTheWindow::Raster { name, start };
        self
    }
    /// Declares whether the script worker can run this command on a session copy.
    pub(crate) const fn on_a_copy(self, mode: OnACopy) -> Self {
        #[cfg(not(target_arch = "wasm32"))]
        {
            Self { on_a_copy: mode, ..self }
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = mode;
            self
        }
    }
    /// See [`CommandSpec::atomic`].
    pub(crate) const fn atomic(mut self) -> Self {
        self.atomic = true;
        self
    }
    /// Declares the effects reviewed for this command; omitted declarations fail closed.
    pub const fn effects(mut self, effects: policy::Effects) -> Self {
        self.effects = effects;
        self
    }
    /// Declares parameter-dependent additive effects for this command (#1316, #2642).
    pub(crate) const fn param_effects(mut self, f: fn(&Value) -> policy::Effects) -> Self {
        self.param_effects = Some(f);
        self
    }
    /// Declares that an explicit `"path": null` means no output file (stay in memory) (#1316, #2642).
    pub(crate) const fn null_path_in_memory(mut self) -> Self {
        self.null_path_in_memory = true;
        self
    }
    /// Declares when a command that may reach files stays inside the in-memory project (#1316, #2642).
    pub(crate) const fn stays_in_project(mut self, f: fn(&Session, &Value) -> bool) -> Self {
        self.stays_in_project = Some(f);
        self
    }
    /// Declares builtin durable-output roles; an empty list uses reviewed common parameter rules.
    pub(crate) const fn roles(mut self, roles: &'static [ParamRole]) -> Self {
        self.roles = Some(roles);
        self
    }
    /// Shares a command owner's actual selectors with exact approval; never performs I/O.
    pub(crate) const fn inputs(mut self, inputs: fn(&cmd::InputContext<'_>, &Value) -> Result<cmd::Inputs, String>) -> Self {
        self.inputs = Some(inputs);
        self
    }
    /// Declares a pure scalar selector transition; exact Ask refuses an unmodelled transition.
    pub(crate) const fn transition(
        mut self,
        transition: fn(&cmd::InputContext<'_>, &Value) -> Result<Option<cmd::Selection>, String>,
    ) -> Self {
        self.transition = Some(transition);
        self
    }
    pub const fn key(mut self, s: &'static str) -> Self {
        self.shortcut = s;
        self
    }
    pub const fn params(mut self, p: &'static str) -> Self {
        self.params = p;
        self
    }
    /// Suppresses automatic undo snapshots and dirty marking. Usually read-only; a command
    /// committing external changes can update metadata itself and declares `Effect::Edits`.
    pub const fn view(mut self) -> Self {
        self.mutates = false;
        self
    }
    pub const fn when(mut self, f: fn(&Session) -> Option<&'static str>) -> Self {
        self.enabled = f;
        self
    }
}

/// The keys of a `{"key": …, "other"?: …}` description: quoted words at the top level that open
/// an entry (after `{` or a top-level `,`, followed by `?`, `:`, `,`, `}` or `|`) or an
/// alternative (after `|`, followed by `?` or `:`, as in `"path": folder | "url": …` or
/// `"lon" | "x": number`).
pub fn param_keys(desc: &str) -> Option<Vec<&str>> {
    let mut keys = Vec::new();
    param_entries(desc, |key, _| keys.push(key))?;
    Some(keys)
}

/// The keys of a parameter description whose value is an expression in the language of queries:
/// those whose type is written `sql` or `expression` (`"where": sql`, `"size"?: expression|null`).
/// A quoted type (`"where": "an SQL condition…"`) is prose for another language (a database's,
/// a service's) and isn't one.
pub fn expression_keys(desc: &str) -> Vec<&str> {
    let is_expression = |p: &Param| {
        let Some((_, ty)) = p.text.split_once(':') else { return false };
        let word = ty.trim_start().split(|c: char| !c.is_ascii_alphabetic()).next().unwrap_or("");
        matches!(word, "sql" | "expression")
    };
    param_list(desc).unwrap_or_default().into_iter().filter(|p| is_expression(p)).map(|p| p.key).collect()
}

/// One entry of a parameter description: its key, whether it may be left out, and its text as
/// written (`"size"?: number`), for help that lists the parameters one per line.
#[derive(Clone, Debug, PartialEq)]
pub struct Param<'a> {
    pub key: &'a str,
    pub optional: bool,
    pub text: &'a str,
}

/// The entries of a `{"key": …, "other"?: …}` description, split at its top-level commas (commas
/// inside quotes, parentheses, brackets or braces belong to an entry's text). The key is an
/// entry's first quoted word; an entry without one (prose) is left out. None when the
/// description isn't an object.
pub fn param_list(desc: &str) -> Option<Vec<Param<'_>>> {
    // Up to the last brace: a note may follow the object, as in `{"path"?: file} (a style)`.
    let body = desc.trim().strip_prefix('{')?;
    let inner = body.get(..body.rfind('}')?)?;
    let mut out = Vec::new();
    let (mut depth, mut start, mut q) = (0usize, 0, Quotes::default());
    for (i, c) in inner.char_indices() {
        if !q.read(c) {
            continue;
        }
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                out.extend(inner.get(start..i).and_then(param));
                start = i + 1;
            }
            _ => {}
        }
    }
    out.extend(inner.get(start..).and_then(param));
    Some(out)
}

/// An entry of a parameter description (see `param_list`): None for prose without a key.
fn param(part: &str) -> Option<Param<'_>> {
    let text = part.trim();
    let rest = text.strip_prefix('"')?;
    let (key, after) = rest.split_at(string_end(rest)?);
    let optional = after.get(1..).is_some_and(|a| a.trim_start().starts_with('?'));
    Some(Param { key, optional, text })
}

/// Quoted text read one char at a time (`read`), as JSON has it: a `"` opens a string and the
/// next one not escaped closes it; a backslash escapes the char after it only in a string. The
/// one rule for everything that reads a description or a Script line by hand (#741).
#[derive(Clone, Copy, Debug, Default)]
pub struct Quotes {
    quoted: bool,
    escaped: bool,
}

impl Quotes {
    /// Inside a string, after its opening quote.
    pub fn in_string() -> Self {
        Quotes { quoted: true, escaped: false }
    }

    /// Reads `c`: whether it's code, outside every string (a string's quotes aren't).
    pub fn read(&mut self, c: char) -> bool {
        if !self.quoted {
            self.quoted = c == '"';
            return !self.quoted;
        }
        if self.escaped {
            self.escaped = false;
        } else if c == '\\' {
            self.escaped = true;
        } else if c == '"' {
            self.quoted = false;
        }
        false
    }

    /// Whether what was read ends in a string.
    pub fn quoted(&self) -> bool {
        self.quoted
    }
}

/// Where the string whose text starts `s` ends: the byte index of its closing quote. None when
/// nothing closes it.
pub fn string_end(s: &str) -> Option<usize> {
    let mut q = Quotes::in_string();
    for (i, c) in s.char_indices() {
        q.read(c);
        if !q.quoted() {
            return Some(i);
        }
    }
    None
}

/// Whether a parameter description has a required key. Question marks in values do not count.
pub fn needs_input(desc: &str) -> bool {
    let mut required = false;
    match param_entries(desc, |_, optional| required |= !optional) {
        Some(()) => required,
        None => desc.contains(':'),
    }
}

/// Visits top-level keys with their optional flag without allocating while checking requirements.
fn param_entries<'a>(desc: &'a str, mut visit: impl FnMut(&'a str, bool)) -> Option<()> {
    #[derive(PartialEq)]
    enum At {
        Value,
        Entry,
        Alternative,
    }
    let bytes = desc.as_bytes();
    if bytes.iter().find(|c| !c.is_ascii_whitespace()) != Some(&b'{') {
        return None;
    }
    let (mut depth, mut at, mut i) = (0usize, At::Value, 0);
    while let Some(&c) = bytes.get(i) {
        match c {
            b'"' => {
                let end = desc.get(i + 1..).and_then(string_end).map_or(bytes.len(), |n| i + 1 + n);
                let next = bytes.get(end + 1..).and_then(|r| r.iter().find(|c| !c.is_ascii_whitespace()));
                let key = match at {
                    At::Entry => matches!(next, Some(b'?' | b':' | b',' | b'}' | b'|')),
                    At::Alternative => matches!(next, Some(b'?' | b':')),
                    At::Value => false,
                };
                if depth == 1
                    && key
                    && let Some(key) = desc.get(i + 1..end)
                {
                    visit(key, next == Some(&b'?'));
                }
                at = At::Value;
                i = end;
            }
            b'{' | b'[' | b'(' => {
                depth += 1;
                at = if depth == 1 { At::Entry } else { At::Value };
            }
            b'}' | b']' | b')' => {
                depth = depth.saturating_sub(1);
                at = At::Value;
            }
            b',' if depth == 1 => at = At::Entry,
            b'|' if depth == 1 => at = At::Alternative,
            c if c.is_ascii_whitespace() => {}
            _ => at = At::Value,
        }
        i += 1;
    }
    Some(())
}

/// A scale denominator as a notice writes it: whole when it is, else to two decimals.
fn scale_text(scale: f64) -> String {
    if scale.fract() == 0.0 { format!("{scale:.0}") } else { format!("{scale:.2}") }
}

/// What a zoom to a place the map's projection doesn't reach says, once in a command.
const BEYOND_PROJECTION: &str = "The place lies beyond what the map's projection shows, so the view wasn't moved to it.";

/// What a command (#194) or a tool (#2307) says of the parameters it was given but doesn't read,
/// so a script or an agent can correct itself: "Buffer ignores 'unit' (it reads input, distance,
/// units, dissolve, output)". `None` when `unknown` is empty. The keys are listed as a tool's
/// missing-parameter error lists them ([`rustgis_analysis::quoted_keys`]).
pub(crate) fn ignored_keys(name: &str, unknown: Vec<&str>, known: &[&str]) -> Option<String> {
    if unknown.is_empty() {
        return None;
    }
    let reads = if known.is_empty() { "no parameters".to_string() } else { known.join(", ") };
    Some(format!("{name} ignores {} (it reads {reads})", rustgis_analysis::quoted_keys(unknown)))
}

/// The warning for unread command parameters, shared by direct calls and saved task steps.
fn command_ignored_params(spec: &CommandSpec, params: &Value) -> Option<String> {
    let (unknown, known) = unread_command_keys(spec, params)?;
    ignored_keys(spec.id, unknown, &known)
}

/// The keys of `params` that command `spec` doesn't read, with the keys it declares, or None
/// when `params` isn't an object or `spec`'s parameters are free-form.
fn unread_command_keys<'a>(spec: &CommandSpec, params: &'a Value) -> Option<(Vec<&'a str>, Vec<&'static str>)> {
    let (Value::Object(given), Some(known)) = (params, spec.param_keys()) else { return None };
    let unknown = given.keys().map(String::as_str).filter(|k| !known.contains(k)).collect();
    Some((unknown, known))
}

/// The refusal of a model's call with keys `unknown` that `name` doesn't read: those keys and the
/// parameters it reads (`reads`), so the model can correct itself in one call (decision D1 of the
/// agent plan: run without them, a call could make part of a change that then needs Undo).
pub(crate) fn unread_refusal_text(name: &str, unknown: Vec<&str>, reads: &str) -> String {
    rustgis_data::error::ErrorCode::InvalidParameter
        .message(format!("{name} doesn't read {}, so nothing was run; its parameters: {reads}", rustgis_analysis::quoted_keys(unknown)))
}

/// `s` cut to `n` characters, with `…` when cut.
fn clip(s: &str, n: usize) -> String {
    if s.chars().count() > n { s.chars().take(n).chain(['…']).collect() } else { s.to_string() }
}

/// The most layer names a notice lists (the rest counted), each cut to 80 characters: the notice
/// stays well within what a notice keeps.
const NAMES_SAID: usize = 5;

/// The first ten of `v` for a notice, separated by `; `, then how many more.
pub(crate) fn listed(v: &[String]) -> String {
    let more = v.len().saturating_sub(10);
    let shown = v.iter().take(10).cloned().collect::<Vec<_>>().join("; ");
    if more > 0 { format!("{shown}; and {more} more") } else { shown }
}

/// [`listed`] of entries that are each translated.
pub(crate) fn listed_text(v: Vec<notice_text::NoticeText>) -> notice_text::NoticeText {
    use notice_text::NoticeText;
    let more = v.len().saturating_sub(10);
    let shown = v
        .into_iter()
        .take(10)
        .reduce(|first, next| NoticeText::format("{first}; {next}", [("first", first), ("next", next)]))
        .unwrap_or_else(|| String::new().into());
    if more > 0 { NoticeText::format("{list}; and {more} more", [("list", shown), ("more", more.to_string().into())]) } else { shown }
}

/// One layer's heights converted by a less accurate model, for a notice.
fn heights_said(label: &str) -> notice_text::NoticeText {
    use notice_text::NoticeText;
    // Redacted before it is cut, which could leave part of a login that isn't recognised.
    let clipped = |text: &str| NoticeText::from(clip(Session::redacted(text).as_str(), 80));
    let Some(said) = rustgis_data::raster::crs::HeightsSaid::read(label) else { return clipped(label) };
    let system = |name: &str| {
        if name == rustgis_data::crs_block::CrsBlock::ellipsoidal().label() {
            NoticeText::term("heights above the ellipsoid")
        } else {
            clipped(name)
        }
    };
    NoticeText::format(
        "{count} of {total} in {layer}, {from} to {to}",
        [
            ("count", said.approximated.to_string().into()),
            ("total", said.heights.to_string().into()),
            ("layer", clipped(&said.layer)),
            ("from", system(&said.from)),
            ("to", system(&said.to)),
        ],
    )
}

/// Layer names for a notice: the first [`NAMES_SAID`], each clipped, and how many more.
pub(crate) fn names_said(names: &[String]) -> String {
    let shown: Vec<String> = names.iter().take(NAMES_SAID).map(|n| clip(n, 80)).collect();
    match names.len().saturating_sub(NAMES_SAID) {
        0 => shown.join(", "),
        more => format!("{} and {more} more", shown.join(", ")),
    }
}

/// What a raster layer read in place holds for its statistics and tools, when it holds an
/// overview of the image the map draws. A file on this computer (`tools_read_file`) is read again
/// by each geoprocessing tool, Line Of Sight and each command that makes a raster in the
/// background, at the finest level it can hold ([`crate::cmd::gp`], [`crate::cmd::workflows::Input`]).
pub(crate) fn in_place_overview(d: &rustgis_data::raster::Raster, tools_read_file: bool) -> Option<String> {
    let (fw, fh) = d.overview?;
    let (w, h) = (d.width, d.height);
    Some(if tools_read_file {
        format!(
            "read in place: the map draws its {fw} × {fh} pixels as it needs them, and geoprocessing tools, Line Of Sight (except in the app from a script, the Assistant or an attached agent), Export Raster and the commands that make a raster read the file (at the finest level they can hold, GeoLibre tools whole), while statistics, histograms, the Profile pane, plugin tools, Build Mosaic, Train Deep Learning Model, Polygons to Raster's template grid and other raster commands read a {w} × {h} overview"
        )
    } else {
        format!(
            "read in place: the map draws its {fw} × {fh} pixels as it needs them, while statistics, histograms and raster tools read a {w} × {h} overview"
        )
    })
}

pub struct Registry {
    pub commands: Vec<CommandSpec>,
}

impl Registry {
    pub fn get(&self, id: &str) -> Option<&CommandSpec> {
        self.commands.iter().find(|c| c.id == id)
    }
}

/// The interactive map tool.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tool {
    #[default]
    Explore,
    Select,
    SelectPolygon,
    SelectLasso,
    SelectRadius,
    ZoomIn,
    Measure,
    MeasureArea,
    CreatePoint,
    CreateLine,
    CreatePolygon,
    /// Moves, inserts and deletes the vertices of the selected features.
    EditVertices,
    /// Draws and edits session-local rectangle constructions on ordinary polygon layers.
    RotatedBox,
    Circle,
    /// Drags a layer's label to where it should be (`labels.move`), as QGIS's Move Label tool;
    /// dragging anything else pans the map.
    MoveLabel,
    /// Draws a line across the selected polygons to cut them (`edit.cutPolygon`).
    CutPolygon,
    /// Draws a line across the selected feature's boundary to reshape it (`edit.reshape`).
    Reshape,
    /// Draws a graphic: the shape is one of [`GRAPHIC_TOOLS`]' shapes.
    Graphic(&'static str),
}

/// The graphic drawing tools: (shape, tool code, label).
pub const GRAPHIC_TOOLS: &[(&str, &str, &str)] = &[
    ("point", "graphicPoint", "Point"),
    ("text", "graphicText", "Text"),
    ("line", "graphicLine", "Line"),
    ("curve", "graphicCurve", "Curve"),
    ("freehand", "graphicFreehand", "Freehand"),
    ("polygon", "graphicPolygon", "Polygon"),
    ("lasso", "graphicLasso", "Lasso"),
    ("rectangle", "graphicRectangle", "Rectangle"),
    ("circle", "graphicCircle", "Circle"),
    ("ellipse", "graphicEllipse", "Ellipse"),
    ("picture", "graphicPicture", "Picture"),
];

impl Tool {
    pub fn code(self) -> &'static str {
        match self {
            Tool::Explore => "explore",
            Tool::Select => "select",
            Tool::SelectPolygon => "selectPolygon",
            Tool::SelectLasso => "selectLasso",
            Tool::SelectRadius => "selectRadius",
            Tool::ZoomIn => "zoomIn",
            Tool::Measure => "measure",
            Tool::MeasureArea => "measureArea",
            Tool::CreatePoint => "createPoint",
            Tool::CreateLine => "createLine",
            Tool::CreatePolygon => "createPolygon",
            Tool::EditVertices => "editVertices",
            Tool::RotatedBox => "rotatedBox",
            Tool::Circle => "circle",
            Tool::MoveLabel => "moveLabel",
            Tool::CutPolygon => "cutPolygon",
            Tool::Reshape => "reshape",
            Tool::Graphic(shape) => GRAPHIC_TOOLS.iter().find(|g| g.0 == shape).map_or("graphicPoint", |g| g.1),
        }
    }
    pub fn from_code(s: &str) -> Option<Tool> {
        if let Some(g) = GRAPHIC_TOOLS.iter().find(|g| g.1.eq_ignore_ascii_case(s.trim())) {
            return Some(Tool::Graphic(g.0));
        }
        [
            Tool::Explore,
            Tool::Select,
            Tool::SelectPolygon,
            Tool::SelectLasso,
            Tool::SelectRadius,
            Tool::ZoomIn,
            Tool::Measure,
            Tool::MeasureArea,
            Tool::CreatePoint,
            Tool::CreateLine,
            Tool::CreatePolygon,
            Tool::EditVertices,
            Tool::RotatedBox,
            Tool::Circle,
            Tool::MoveLabel,
            Tool::CutPolygon,
            Tool::Reshape,
        ]
        .into_iter()
        .find(|t| t.code().eq_ignore_ascii_case(s.trim()))
    }
    pub fn label(self) -> &'static str {
        match self {
            Tool::Explore => "Explore",
            Tool::Select => "Select",
            Tool::SelectPolygon => "Select by Polygon",
            Tool::SelectLasso => "Select by Lasso",
            Tool::SelectRadius => "Select by Radius",
            Tool::ZoomIn => "Zoom In",
            Tool::Measure => "Measure Distance",
            Tool::MeasureArea => "Measure Area",
            Tool::CreatePoint => "Create Point",
            Tool::CreateLine => "Create Line",
            Tool::CreatePolygon => "Create Polygon",
            Tool::EditVertices => "Edit Vertices",
            Tool::RotatedBox => "Rotated Box",
            Tool::Circle => "Circle",
            Tool::MoveLabel => "Move Label",
            Tool::CutPolygon => "Cut Polygon",
            Tool::Reshape => "Reshape",
            Tool::Graphic(shape) => GRAPHIC_TOOLS.iter().find(|g| g.0 == shape).map_or("Point", |g| g.2),
        }
    }
    pub fn creates(self) -> bool {
        matches!(self, Tool::CreatePoint | Tool::CreateLine | Tool::CreatePolygon)
    }
    /// Whether the tool draws a line or polygon that edits features: vertices snap, and can
    /// follow an edge with Trace.
    pub fn draws_edit(self) -> bool {
        matches!(self, Tool::CreateLine | Tool::CreatePolygon | Tool::CutPolygon | Tool::Reshape)
    }
}

/// One geoprocessing history row.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct GpRecord {
    /// The tool's name, as shown.
    pub tool: String,
    /// The tool's id (`buffer`), to run it again (#539); empty in projects saved before it,
    /// where the name finds a built-in tool.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    pub params: Value,
    /// The command that ran the tool, when it wasn't `gp.run` with `params`: its id and its
    /// parameters, such as a point buffered where the map was clicked (`gp.bufferPoint`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<(String, Value)>,
    /// When it ran, in seconds since 1970 (UTC); 0 in projects saved before it.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub at: u64,
    pub ok: bool,
    pub messages: Vec<String>,
    pub millis: u64,
    /// The layers the run added (by name at the time).
    #[serde(default)]
    pub outputs: Vec<String>,
}

fn is_zero(v: &u64) -> bool {
    *v == 0
}

/// A topology problem found by `topology.validate` (shown in the Error Inspector).
#[derive(Clone, Debug, PartialEq)]
pub struct TopologyIssue {
    pub rule: String,
    pub layer: String,
    pub rows: Vec<usize>,
    pub lon: f64,
    pub lat: f64,
}

/// Something worth telling the user (status bar / notifications).
#[derive(Clone, Debug, PartialEq)]
pub struct Notice {
    pub text: String,
    pub error: bool,
    /// Trusted templates with already-redacted arguments; ordinary notices have no payload.
    localized: Option<notice_text::NoticeText>,
    /// How the troubleshooting history files it (an error, a warning or information).
    pub(crate) severity: rustgis_data::diagnostics::Severity,
    /// Describes a committed external write, which restoring a project cannot undo.
    written: bool,
    loss: Option<rustgis_data::loss::LossCode>,
    /// The Shaded Reliefs whose landing it says (`Session::reliefs_landing` entries): a command
    /// that withdraws it records them again, to be said at the next look (#3837).
    reliefs: Vec<(u64, u32)>,
    /// The troubleshooting history's record of it, once it is said (not while it is held).
    record: Option<u64>,
    /// The top-level command whose run said it, as the history's record names it.
    command: Option<String>,
    /// What is known of the failure it says, when it is a command's own error
    /// ([`Session::run_detailed`]).
    failed: Option<rustgis_data::cmd_error::Failed>,
    /// The layer, by its incarnation, and its field whose date-times it says were taken as UTC.
    unzoned: Option<(u64, String)>,
}

impl Notice {
    /// The layer ([`rustgis_map::Layer::instance_id`]) and field whose date-times without a zone
    /// it says were taken as UTC: a time zone set on the field settles it.
    pub fn unzoned(&self) -> Option<(u64, &str)> {
        self.unzoned.as_ref().map(|(layer, field)| (*layer, field.as_str()))
    }

    /// The cause when this notice describes a classified data loss.
    pub fn loss(&self) -> Option<rustgis_data::loss::LossCode> {
        self.loss
    }

    /// Its entry in the troubleshooting history ([`rustgis_data::diagnostics::Record::id`]), where
    /// the whole message stays: a short notification can lead there.
    pub fn record(&self) -> Option<u64> {
        self.record
    }

    /// The id of the top-level command whose run said it, if a command did.
    pub fn command(&self) -> Option<&str> {
        self.command.as_deref()
    }

    /// What is known of the failure it says, when it is the error a command run through
    /// [`Session::run_detailed`] returned: what it left and what it was about.
    pub fn failed(&self) -> Option<&rustgis_data::cmd_error::Failed> {
        self.failed.as_ref()
    }

    /// This read failure has its own cue in the Needs attention badge. Keep the notice for History
    /// and command clients, while the desktop and browser skip its transient notification.
    pub fn is_source_attention(&self) -> bool {
        matches!(self.localized, Some(notice_text::NoticeText::SourceAttention(_)))
    }

    /// Deferred interface text, or `None` for an ordinary notice whose text is already final.
    /// The formatter returns logical-order text; the front end shapes the complete result once.
    /// Arguments are redacted before retention, and the result has the ordinary notice limits.
    pub fn translated(&self, format: impl Fn(&str, &[(&str, &str)]) -> String) -> Option<String> {
        self.localized.as_ref().map(|text| Session::redacted(&text.render(&format)).into_string())
    }
}

/// One counted loss, independent of the changes a command can roll back.
struct LossNotice {
    code: Option<rustgis_data::loss::LossCode>,
    template: &'static str,
    count: u32,
    source: Option<&'static str>,
}

/// At most 32 counted kinds per outer command.
/// Further losses are counted in one overflow notice rather than silently discarded.
const MAX_LOSS_NOTICE_KINDS: usize = 32;

/// The file a project belongs to, which undo restores with it.
#[derive(PartialEq, Eq)]
#[cfg_attr(test, derive(Clone))]
struct ProjectFiles {
    identity: u64,
    path: Option<PathBuf>,
    opened_package: Option<PathBuf>,
}

/// Room made in memory for an edit ([`Session::room_for_edit`]): the history steps set aside for
/// it, and what to say or give back once it has run ([`Session::put_back`]).
pub(crate) struct RoomMade {
    slot: undo_memory::AsideSlot,
    count: usize,
    name: String,
    /// The copy, counted as held while a background edit runs ([`undo_memory::Budget::reserve`]).
    pub(crate) copy: u64,
    /// The prepared column still held when a versioned layer's Add Field lands.
    prepared_column_bytes: u64,
    /// The history when the steps were set aside ([`Session::history_stamp`]).
    pub(crate) stamp: (u64, usize),
}

impl RoomMade {
    /// Runs `f`, the edit, freeing the steps just before its copies pass the memory that was free
    /// without them, on the thread it runs on.
    pub(crate) fn copying<R>(&self, f: impl FnOnce() -> R) -> R {
        self.copying_with_held(0, f)
    }

    pub(crate) fn landing<R>(&self, f: impl FnOnce() -> R) -> R {
        self.copying_with_held(self.prepared_column_bytes, f)
    }

    fn copying_with_held<R>(&self, held: u64, f: impl FnOnce() -> R) -> R {
        let room = self.slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_ref().map_or(0, |aside| aside.room);
        rustgis_data::before_rows_copy_past(room.saturating_sub(held), undo_memory::free_on_copy(&self.slot), f).0
    }
}

/// What a bug RustGIS caught while doing `what` says ([`rustgis_data::incident::message`]), with its
/// incident's reference: the panic `payload` is told apart from a refusal, and its details kept.
pub(crate) fn bug(what: &str, payload: &(dyn std::any::Any + Send)) -> String {
    rustgis_data::incident::bug(what, payload)
}

impl Session {
    /// The tool a top-level command runs, by name, with the tool's own parameters: `gp.run`'s, or
    /// the run on another thread that `gp.finish` lands (only when the current caller owns it).
    fn run_tool(&self, command: &str, params: &Value) -> Option<(String, Value)> {
        match command {
            "gp.run" => {
                let spec = params.get("tool").and_then(Value::as_str).and_then(crate::cmd::gp::resolve_tool)?;
                Some((spec.name.to_string(), params.get("params").cloned().unwrap_or(Value::Null)))
            }
            "gp.finish" => {
                let id = params.get("id").and_then(Value::as_u64)?;
                self.pending
                    .iter()
                    .find(|run| run.id == id && self.same_owner(&run.continuation).is_ok())
                    .map(|run| (run.tool.clone(), run.params.clone()))
            }
            _ => None,
        }
    }

    /// What a tool's inner parameters worked on, only while it names a layer in the map in view or
    /// a table in the project, as a tool binds its input: otherwise the tool reads it as a file (some
    /// accept an on-disk path in `input`), which a run's target never names, even when another map
    /// has a layer of that name.
    pub(crate) fn tool_run_target(&self, params: &Value) -> Option<String> {
        let name = ["layer", "input"].iter().find_map(|key| params.get(*key).and_then(Value::as_str))?;
        let name = name.trim();
        if self.map().layer_by_name(name).is_none() && crate::project::find_table(&self.project.tables, name).is_none() {
            return None;
        }
        format_run_target(name)
    }
}

fn format_run_target(name: &str) -> Option<String> {
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    // As a message is: addresses, credentials and the values of the logins in use masked.
    let name = Session::redacted(name).into_string();
    let mut cut: String = name.chars().take(80).collect();
    if cut.len() < name.len() {
        cut.push('…');
    }
    Some(cut)
}

/// What a command run worked on, as its parameters name it, for the messages it says: a layer, a
/// table or an input by name, cut short. File paths are left out, as they can hold a login.
fn run_target(params: &Value) -> Option<String> {
    let name = ["layer", "table", "input", "map"].iter().find_map(|key| params.get(*key).and_then(Value::as_str))?;
    format_run_target(name)
}

/// The layout and other open items remembered with an undo/redo step.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(test, derive(serde::Serialize))]
struct OpenViews {
    layout: Option<usize>,
    report: Option<usize>,
    presentation: Option<usize>,
    notebook: Option<usize>,
}

/// An undo or redo step: the project before it, the views open then, its label, who made it,
/// which state of the project it is ([`Session::dirty`]), the identities of its feature
/// allocations for memory accounting, and its pending S3 connection choices. File origins
/// accompany changes made by the command only: undoing an ordinary edit must not undo a
/// subsequent Save As.
type Step = (
    Project,
    OpenViews,
    &'static str,
    Option<String>,
    u64,
    Option<ProjectFiles>,
    (policy::Trust, policy::Trust, policy::Trust),
    construction::Cache,
    undo_memory::SnapshotMemory,
    Vec<s3_connections::PendingS3>,
);

/// Work handed to the engine by a front end, pending or ready for its command. All of it
/// belongs to one open project, so replacement and rollback move it together. The session
/// keeps the id counter: late answers must never match new work.
#[derive(Default)]
struct ProjectWork {
    /// Data downloads of this project under way (Home › Add › Add Data › From URL), by id.
    downloading: Vec<u64>,
    /// Downloads that landed, waiting for `layer.addDownload`.
    downloaded: Vec<(u64, std::sync::Arc<Vec<u8>>)>,
    /// Where downloads connected, as the front end saw it ([`Session::download_read_at`]).
    downloaded_reach: Vec<(u64, render::rustgis_tiles::address::Reach)>,
    /// Downloads that landed already read (an ArcGIS layer's protocol buffer pages, joined),
    /// waiting for `layer.addDownload` too.
    landed_reads: Vec<(u64, LandedRead)>,
    /// Windows of cloud-optimised GeoTIFFs the app read off the frame, waiting for
    /// `layer.addDownload` too.
    landed_windows: Vec<(u64, cmd::layer::CogWindow)>,
    /// PDF pages the app drew off the frame from a download whose bytes landed with them, waiting
    /// for `layer.addDownload` too (#2336).
    #[cfg(not(target_arch = "wasm32"))]
    landed_pages: Vec<(u64, cmd::raster::PreparedDownload)>,
    /// Query results the app ran off the frame (the SQL pane), waiting for `layer.addSql {"ran"}`:
    /// the id, the query and database (label) they came from, and the result.
    #[cfg(not(target_arch = "wasm32"))]
    sql_results: Vec<(u64, String, Option<String>, rustgis_data::source::duckdb::Output)>,
    /// Trends and summaries the app worked out off the frame, waiting for `cube.trend {"ran"}` or
    /// `cube.reduce {"ran"}`: the id, the command, the layers and how many dates (see
    /// [`cmd::cube::land_for`]).
    trend_results: Vec<(u64, &'static str, cmd::cube::Kept)>,
    /// Rasters the app made on a thread for an Analysis workflow, waiting for its command with
    /// `{"ran"}` (see [`cmd::workflows::raster_land`]).
    raster_results: Vec<(u64, cmd::workflows::Made)>,
    /// The ids of the Analysis workflows running on a thread (see
    /// [`cmd::workflows::raster_start`]), apart from the downloads'.
    #[cfg(any(test, not(target_arch = "wasm32")))]
    raster_runs: Vec<(u64, policy::Continuation)>,
}

impl ProjectWork {
    fn has_download(&self, id: u64) -> bool {
        self.downloading.contains(&id)
            || self.downloaded.iter().any(|(n, _)| *n == id)
            || self.landed_reads.iter().any(|(n, _)| *n == id)
            || self.landed_windows.iter().any(|(n, _)| *n == id)
    }

    fn discard_download_data(&mut self, id: u64) {
        self.downloaded.retain(|(n, _)| *n != id);
        self.landed_reads.retain(|(n, _)| *n != id);
        self.landed_windows.retain(|(n, _)| *n != id);
        #[cfg(not(target_arch = "wasm32"))]
        self.landed_pages.retain(|(n, _)| *n != id);
    }
}

/// What a project holds in the session beside itself: what [`Session::clear_history`] forgets
/// when another project starts, and what opening one sets (its file, layer, tool…). When another
/// replaces it within a command that can be rolled back (a task's step), it is put aside rather
/// than dropped, and given back if that command fails and the project is restored. One list
/// ([`Session::take_project_state`]) serves both, and giving it back names every field, so a
/// field forgotten here can't be wiped by a replacement without coming back.
struct PutAside {
    constructions: construction::Cache,
    /// The project these belong to (`Session::opened` before the replacement).
    opened: u64,
    undo: Vec<Step>,
    undo_height: u64,
    redo: Vec<Step>,
    checkpoints: Vec<checkpoints::Checkpoint>,
    database_saves: Vec<String>,
    back: Vec<Camera>,
    forward: Vec<Camera>,
    last_camera: Option<Camera>,
    /// The projection those cameras are in: without it, the extent history given back would be
    /// taken for another projection's and cleared.
    history_projection: String,
    state: u64,
    saved: Option<u64>,
    trusted_tasks: policy::Trust,
    trusted_models: policy::Trust,
    trusted_notebooks: policy::Trust,
    project_starts: u64,
    history_from_file: usize,
    active_layer: Option<u32>,
    layer_selection: Vec<u32>,
    layer_selection_of: Option<u32>,
    table_layer: Option<u32>,
    table_standalone: Option<u32>,
    s3_pending: Vec<s3_connections::PendingS3>,
    tool: Tool,
    measurements: Vec<serde_json::Value>,
    topology_errors: Vec<TopologyIssue>,
    /// The file it was opened from or saved to: a Save after the rollback writes there, not to
    /// the file the replacement named (or none).
    path: Option<PathBuf>,
    opened_package: Option<PathBuf>,
    file_identity: u64,
    model_run: Option<model::RunReport>,
    /// Its work still under way (tool runs, downloads, plugin fetches, queries): the runs of
    /// the previous project mustn't land in the next one.
    pending: Vec<PendingRun>,
    file_outputs: Vec<cmd::gp::PendingFile>,
    /// The DEMs its open left to be read after it showed (#4383): a block off one, dropped when it
    /// lands after a rollback, is dropped as the open would have dropped it.
    terrain_blocks_opening: std::collections::HashMap<u64, (u64, u64)>,
    #[cfg(feature = "geolibre")]
    started: Vec<(u64, rustgis_geolibre::Job, serde_json::Value, u64, policy::Continuation)>,
    plugin_runs: Vec<cmd::gp::StartedRun>,
    work: ProjectWork,
    url_requests: Vec<UrlRequest>,
    policy_work: policy::downloads::Work,
    /// Its database layers opening off the frame: said as they land if it comes back.
    #[cfg(not(target_arch = "wasm32"))]
    opening_databases: Vec<cmd::connections::OpeningDatabase>,
    /// Its database opens said without their layer: its history can still bring one back.
    #[cfg(not(target_arch = "wasm32"))]
    missed_opens: std::collections::HashSet<u64>,
    plugin_retries: Vec<cmd::plugins::fetch::Retry>,
    url_waits: cmd::plugins::fetch::UrlWaits,
    /// A style of the project still loading, which mustn't move the next one's view.
    style_view: Option<(rustgis_map::TileLayer, Camera, u64)>,
    edit_counts: std::collections::HashMap<u32, cmd::design::EditCounts>,
    /// Deferred raster reads of the put-aside project: finalized only if the replacement commits.
    abandoned_open_reads: Vec<project_log::LandedOpenInput>,
}

/// What the steps of one transaction did ([`Session::shared_step`]).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct StepTally {
    /// A step left a request or changed nothing ([`Session::request_only`]); the plugin bridge
    /// reads it.
    pub(crate) requested: bool,
    /// A step mutated the project, or moved what [`Restored`] measures.
    pub(crate) edited: bool,
}

/// What a step can move of what undo restores without saying so: the history state
/// (`edit.undo`), the project replaced (`project.new`), its file (`project.saveAs`), the unsaved
/// mark a write that changed layers leaves (Publish to Source), and which layers each map has,
/// in what order, with the id its next layer takes. Measured before and after a shared step
/// ([`Session::shared_step`]), not inferred from what the command may reach. The project's other
/// contents (a layer's name, look or features) change only by commands that mutate, except its
/// history log, where an export records itself as a log entry, not an edit, as when it runs by
/// itself.
#[derive(PartialEq, Eq)]
struct Restored {
    state: u64,
    opened: u64,
    files: ProjectFiles,
    unsaved_marks: u64,
    layers: Vec<rustgis_map::LayerMark>,
}

/// A live PostGIS layer currently open in the session (loaded for editing or streamed), tracked
/// in an `Arc<Mutex<...>>` so a background `pg.exportLayer` with `replace: true` can re-check
/// right before `DROP TABLE` whether a layer was loaded from the target table while it ran.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone)]
pub(crate) struct LivePostgisLayer {
    pub(crate) instance_id: u64,
    pub(crate) name: String,
    pub(crate) origin: rustgis_map::source::PostgisOrigin,
    /// As [`rustgis_map::Layer::postgis_server_id`].
    pub(crate) server_id: Option<Option<String>>,
    /// Live handle for streamed PostGIS layers so reconnect invalidation (`*slot = None`) is
    /// observed immediately by background `pg.exportLayer` workers.
    pub(crate) live_source: Option<std::sync::Arc<dyn rustgis_data::source::FeatureSource>>,
    /// Non-`None` for temporary in-flight load reservations (`Session::reserve_live_postgis`).
    pub(crate) reservation_id: Option<u64>,
}

#[cfg(not(target_arch = "wasm32"))]
impl LivePostgisLayer {
    /// The servers it reads, `None` for one not known, reading the live source handle when present
    /// so reconnect invalidation is visible immediately without waiting for `sync_live_postgis`.
    pub(crate) fn servers(&self) -> Vec<Option<String>> {
        self.live_source.as_deref().map_or_else(|| vec![self.server_id.clone().flatten()], rustgis_map::source::postgis_servers)
    }
}

/// RAII guard removing a temporary `live_postgis` reservation when a PostGIS load finishes or
/// fails.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct LivePostgisReservation {
    slot: std::sync::Arc<std::sync::Mutex<Vec<LivePostgisLayer>>>,
    id: u64,
}

#[cfg(not(target_arch = "wasm32"))]
impl LivePostgisReservation {
    /// Reserves a PostGIS table directly against a shared `live_postgis` slot (e.g. from a
    /// background `add_database_ahead` worker before probing begins).
    pub(crate) fn new(
        slot: std::sync::Arc<std::sync::Mutex<Vec<LivePostgisLayer>>>,
        name: String,
        origin: rustgis_map::source::PostgisOrigin,
        server_id: Option<String>,
    ) -> Self {
        static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let id = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(LivePostgisLayer {
            instance_id: u64::MAX,
            name,
            origin,
            // One not known yet stays so until the load lands: no other connection's stands in.
            server_id: Some(server_id),
            live_source: None,
            reservation_id: Some(id),
        });
        Self { slot, id }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for LivePostgisReservation {
    fn drop(&mut self) {
        self.slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).retain(|e| e.reservation_id != Some(self.id));
    }
}

pub struct Session {
    pub(crate) constructions: construction::Cache,
    policy: policy::State,
    /// Project generation and trusted exact asset provenance, never serialized.
    pub(crate) document_assets: (u64, std::collections::BTreeMap<(String, String), crate::render::rustgis_tiles::address::Origin>),
    /// Project generation and admitted catalog-node provenance, scoped by connection definition.
    pub(crate) browse_origins: (u64, std::collections::BTreeMap<(String, String, String), crate::render::rustgis_tiles::address::Origin>),
    /// A native transport answer scoped over one synchronous connection.browse dispatch.
    pub(crate) browse_response: Option<(String, String, crate::render::rustgis_tiles::address::Origin)>,
    pub project: Project,
    pub(crate) basemap_choices: u64,
    /// Basemap for new maps in a themed interface. Headless sessions inherit the active map's basemap.
    pub new_map_basemap: Option<rustgis_map::Basemap>,
    /// The paper colour new maps get when `new_map_basemap` is the blank one; none is the theme's.
    pub new_map_paper: Option<rustgis_map::Rgba>,
    /// The projection and longitude/latitude extent New Map and New Project give a map, when a setup
    /// file names them; a project's coordinate system comes before both.
    pub new_map_view: (Option<rustgis_map::Projection>, Option<rustgis_geom::Extent>),
    pub path: Option<PathBuf>,
    /// What was run in this session (#797), whatever project was open: kept in memory only, so
    /// a saved or shared project carries none of it.
    pub log: project_log::SessionLog,
    /// Rasters a project's open read after it showed, landed, waiting to be added to its log entry
    /// ([`Session::apply_landed_open_inputs`]).
    pub(crate) landed_open_inputs: Vec<project_log::LandedOpenInput>,
    /// The reads of that kind still to land, by the open and the file ([`Session::note_open_reads`]).
    pub(crate) open_reads: std::collections::BTreeMap<(u64, String), project_log::OpenRead>,
    /// Those whose layer has left the map since, for Undo to bring back: at most one for each of
    /// the rasters the open project was opened with.
    left_open_reads: Vec<project_log::LeftOpenRead>,
    /// Non-mark fingerprints already evicted past [`project_log::LOG_LIST_ITEMS`] for an open
    /// generation while deferred reads for that open are still outstanding, so a shared sidecar
    /// (e.g. `scene.wld` shared by `scene.tif` and `scene.tiff`) past the 100-item limit is
    /// counted once in `inputs_omitted` (#4872). Empty for opens that stay within the limit.
    pub(crate) open_read_seen: std::collections::BTreeMap<u64, std::collections::BTreeSet<rustgis_data::provenance::Fingerprint>>,
    /// Package this project was opened from, protected as an input without making it the save
    /// destination. Kept after Save As; cleared when a different project starts.
    opened_package: Option<PathBuf>,
    /// Undoable identity of the project owning these origins. Allocated from the unique state
    /// counter at reset; separate from `opened`, whose values must not be reused by undo.
    file_identity: u64,
    /// Which state of the project is open: a new one after each change, an earlier one again
    /// after undo. Each is given once in a session (`states` counts them).
    state: u64,
    states: u64,
    /// The state last saved, or opened from its file; `None` when no state of the open project is
    /// (recovered work). The project has unsaved changes while another is open ([`Session::dirty`]).
    saved: Option<u64>,
    /// How many times [`Session::mark_unsaved`] has run, so a save that finishes later can tell
    /// whether a change outside undo came after the state it wrote.
    unsaved_marks: u64,
    /// Favourite, recent and saved data sources (kept with the app's preferences, not the
    /// project).
    pub sources: sources::Sources,
    /// Which extensions are on (#1752): the commands of one that is off are refused.
    extensions: extensions::State,
    /// Saved connections (`connection.*`): kept with the app's preferences, not the project; never a secret.
    pub connections: connections::Connections,
    /// The runtime token of each saved S3 connection's login in this session, by saved id (see
    /// `rustgis_tiles::s3::connect_saved`): given on the first successful login, kept after.
    pub(crate) s3_bindings: std::collections::BTreeMap<String, String>,
    /// Project sources that read an S3 bucket through a saved connection and wait for the user to
    /// choose which (see [`s3_connections`]); none is fetched meanwhile.
    pub s3_pending: Vec<s3_connections::PendingS3>,
    /// This run's connection credential store (desktop only), plus database passwords, selections
    /// and login requests. S3 uses the same store through `DatabaseLogins::secret_store`.
    /// Never saved; see [`connections::DatabaseLogins`].
    pub database_logins: connections::DatabaseLogins,
    /// The web-service logins this session made the ones sent to an origin, which the process's
    /// fetches share: they end with it (see [`service_logins`]).
    pub(crate) web_logins: service_logins::SessionLogins,
    /// How rasters added from now on are drawn (`raster.setDefaultStyle`; kept with the app's
    /// preferences, not the project).
    pub raster_defaults: rustgis_map::RasterDefaults,
    /// Raised each time `raster.setDefaultStyle` chooses a default, the one in use included, so the
    /// app keeps that choice over a preference that was brought into range as it was read (#4577).
    pub raster_defaults_chosen: u64,
    /// The favourite arrangement of publication layouts (`layout.arrangement`, #1379): a name or a
    /// corner for each surround, kept with the app's preferences, not the project.
    pub layout_favourite: serde_json::Value,
    /// The arrangements of publication layouts saved by name (`layout.arrangement {"save": …}`),
    /// each its corners, kept with the app's preferences too.
    pub layout_arrangements: serde_json::Map<String, serde_json::Value>,
    /// The Shaded Relief presets saved by name (`raster.saveReliefPreset`, #3150), each a relief's
    /// light as `raster.symbology` takes it, kept with the app's preferences, not the project.
    pub relief_presets: serde_json::Map<String, serde_json::Value>,
    /// Entries of the saved relief presets this version passes over (not usable by it, a second
    /// name for one kept, or past [`cmd::relief_presets::MAX_SAVED`]), kept as they were and saved
    /// back with the others: `raster.saveReliefPreset` never replaces or drops one.
    pub relief_presets_unread: serde_json::Map<String, serde_json::Value>,
    pub registry: Registry,
    /// Bumped on every change so views can cache.
    pub revision: u64,
    /// The latest external selection admission, including changes on other layers. Mutations
    /// conservatively record intent too; an older replay cannot advance it past newer intent.
    pub(crate) selection_intent: u64,
    /// External selection intent and Similar requests share one admission sequence.
    pub(crate) selection_sequence: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// A prepared script/model's admission and its inner Similar request sequence.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) selection_admission: Option<(u64, std::sync::Arc<std::sync::atomic::AtomicU64>)>,
    /// Highest map-publish sequence that has landed for each GeoLens map `dataset_key`, so an
    /// older overlapping publish's completion can't overwrite newer `shown` state.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) geolens_map_published: std::collections::HashMap<String, u64>,
    /// The same for each map publish that landed, by the map's key, whether or not it wrote the map:
    /// one that stopped before that still keeps its publisher from an older one.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) geolens_map_sent: std::collections::HashMap<String, u64>,
    /// The newest publish that landed of each dataset, by its server and key, alone or with any
    /// map. An older one landing later keeps what it sent, and its publisher. Only a map publish
    /// that lands drops the ones no item uses any more.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) geolens_datasets_published: std::collections::HashMap<(String, String), cmd::geolens::DatasetPublished>,
    /// The last Similar request that applied selection here, independently of external intent.
    pub(crate) similar_selected: (u64, u64),
    /// Bumped each time another project replaces this one (new, open, sample, template), however
    /// the command came (the app, an agent, a script): the interface drops what it kept for the
    /// old one.
    pub opened: u64,
    /// Session-local last bridge exchange; absent from project files and undo snapshots.
    pub(crate) exchange: Option<peer::Exchange>,
    pub tool: Tool,
    /// The layer selected in the Layers pane (the one the Style and Data tabs act on).
    pub active_layer: Option<u32>,
    /// The standalone table a command's parameters name while its conditions are checked
    /// ([`Session::named_table`]), as `active_layer` is the layer they name; None otherwise.
    pub(crate) condition_table: Option<u32>,
    /// The layers picked together in the Layers pane, the active layer among them. Read through
    /// [`Session::selected_layers`]: it holds only while `layer_selection_of` is still the active
    /// layer, so setting `active_layer` on its own (adding data, a removal) starts over with that
    /// layer alone.
    layer_selection: Vec<u32>,
    layer_selection_of: Option<u32>,
    /// Map view size in logical points (set by the UI each frame).
    pub view_size: (f64, f64),
    /// A MapLibre style tile layer (the added layer snapshot) whose own view the map goes to once it loads
    /// (`map.addTiles` with `"view": true`), or a PMTiles/MBTiles archive whose bounds it goes to, and the
    /// camera and owning map instance then: moved or switched since, the map stays.
    pub style_view: Option<(rustgis_map::TileLayer, Camera, u64)>,
    /// Whether commands wait for in-place raster overviews, assigned point cloud opens and, as a
    /// project or layer file opens, its saved conversions.
    /// The command line, Python and tests wait, with bounded waits on native targets.
    /// Desktop and browser sessions take the results as the map draws. Failed raster reads
    /// can retry through [`Session::read_in_place_again`].
    pub in_place_wait: bool,
    /// Set by the app around the `raster.gcpRead` of a file the user picked: a system its text defines is that file's
    /// and isn't counted as typed in a command. Not a parameter, which any caller could give.
    pub picked_file_text: bool,
    /// [`Session::read_in_place_again`] has started a read since this was last cleared, from a
    /// command or a frame: a copy of the maps made before doesn't have it.
    pub in_place_retried: bool,
    /// Whether commands run on the desktop window's own thread, which draws nothing until each
    /// answers: a plugin command there is held to the usual two minutes, whatever longer
    /// `timeout` it declares. The command line, Python, scripts and tests run off any window.
    pub on_window_thread: bool,
    /// Whether a front end draws the active map live, so its label lock is the one on screen.
    /// Without one (the command line, Python, a headless server), the first Export Map with Lock
    /// on keeps its lock for the exports that follow (#5115). Set by the app.
    pub live_view: bool,
    pub notices: Vec<Notice>,
    /// Counted losses await the outermost guard's cleanup, including failed nested commands.
    /// Runtime-only: never in Project, undo or PutAside, so replacement cannot erase them.
    loss_notices: Vec<LossNotice>,
    /// Occurrences past [`MAX_LOSS_NOTICE_KINDS`], by cause (`None` for unclassified advisories),
    /// so a strict run still sees the code: at most one entry per code.
    loss_notice_overflow: Vec<(Option<rustgis_data::loss::LossCode>, u32)>,
    /// Whether this session has said that native HTTPS trusts the bundled CA roots (#1591).
    bundled_roots_said: bool,
    /// Troubleshooting history, independent of the active pane, project files and undo.
    pub diagnostics: rustgis_data::diagnostics::History,
    /// Notices given in this session, including ones no longer kept (see [`Session::notices_since`]),
    /// less those a failed command withdrew.
    notices_given: u64,
    /// While a download's file is made, the notices that wait with it ([`Session::holding_notices`]).
    held_notices: Option<Vec<Notice>>,
    /// While the front end runs a command whose file it downloads, the most bytes it takes
    /// ([`Session::offer_files`]).
    offering: Option<usize>,
    /// Loss notices given in this session by code, including ones no longer kept, less those a
    /// failed command withdrew (see [`Session::losses_given`]).
    losses_given: Vec<(rustgis_data::loss::LossCode, u64)>,
    /// Whether the outermost command now running has said that a zoom couldn't reach its place;
    /// `None` between commands. Its inner steps would each say it (a zoom refused by each layer an
    /// add frames): it is said once in a command, however many notices come after.
    beyond_said: Option<bool>,
    /// The definitions of the systems whose datum grid note this session has said
    /// ([`Session::say_grid_notes`]).
    crs_notes_said: Vec<String>,
    /// The direct operations between two systems and the conversions of heights whose grid note this
    /// session has said, by the key each is noted under, so their grids are asked for again when
    /// downloads are turned on ([`Session::want_grids_in_use`]), as the systems in use are.
    grid_needs: Vec<String>,
    /// The coordinate systems a background export or a layout page used on its worker thread, as
    /// (definition, label), for [`Session::say_grid_notes`].
    pub crs_used_elsewhere: Vec<(String, String)>,
    /// What layout commands left for the page's drawing to say of their elements.
    pub(crate) element_checks: cmd::layout::ElementChecks,
    /// The coordinate systems a background tool's run converted through on its worker thread,
    /// taken by the command that applies it (`gp.finish`, a script's run taken ahead), for
    /// [`Session::note_grid_conversions`] after it, as (definition, label).
    pub(crate) crs_converted_elsewhere: Vec<(String, String)>,
    /// The systems a command converted through that a missing grid placed and that weren't said
    /// yet, for [`Session::say_grid_notes`] to say in full without asking again
    /// ([`Session::note_grid_conversions`]).
    grid_approximated: Vec<(String, String)>,
    /// The systems said before that the command converted through again, for the same notice.
    grid_again: Vec<String>,
    /// When the frame path last looked for missing datum grids ([`Session::say_grid_notes`]).
    grid_notes_checked: Option<web_time::Instant>,
    /// Whether a frame skipped those checks since they last ran, so what it found may wait to be
    /// said ([`Session::settle_notices`]).
    frame_notes_owed: bool,
    /// Each layer held in another system (by instance): the geometry revision and system whose
    /// places were last counted for [`Session::say_unplaced`], and the most it said of them, so a
    /// version of a layer is said once, and again only for a count above it.
    unplaced_checked: std::collections::HashMap<u64, (u64, rustgis_data::raster::Crs, Result<usize, String>)>,
    /// The datum grids the map's layers were last projected with
    /// ([`rustgis_data::raster::crs::grid_generation`]).
    grid_generation: u64,
    /// The Shaded Reliefs whose pixels were still being read when they arrived, by their map's
    /// instance and their id, whose textures' holes and values outside a land elevation are said as
    /// they land (`cmd::raster::say_landed_reliefs`). Kept when the project is replaced, and while
    /// their map isn't in the project: the new project's maps have other instances, so none is said
    /// for it, and a project given back by a command that failed still says its own, even after a
    /// look in between (a time export's, #3837): the entries it let go come back with the layers,
    /// but for those a notice it keeps still says (`Notice::reliefs`, [`Self::reliefs_said_now`]).
    /// An entry whose map never comes back stays, one `(u64, u32)` each.
    pub(crate) reliefs_landing: std::collections::HashSet<(u64, u32)>,
    /// The [`Self::reliefs_landing`] entries a landing notice said during the command running now
    /// (`Session::notify_landed`): the command, failing, gives back the entries it let go without
    /// saying them, and those whose notice it withdraws, not the others.
    pub(crate) reliefs_said_now: std::collections::HashSet<(u64, u32)>,
    /// The datum grids whose download was said ([`Self::want_grids_in_use`]).
    grid_downloads_said: std::collections::HashSet<String>,
    /// [`crate::grids::turns`] when [`Self::grid_downloads_said`] was last cleared.
    grid_turns: u64,
    /// The last datum grid download news this session said ([`crate::grids::news_since`]).
    grid_news_seen: u64,
    /// The rebuild failures this session said ([`rustgis_data::raster::crs::rebuild_failures_since`]).
    rebuild_failures_seen: (usize, usize),
    /// Whether this front end has the Download Datum Grids setting (the desktop and web apps), so
    /// a note about a missing grid can point to it; the command line and Python have none.
    pub offers_grid_downloads: bool,
    /// The count of cloud-optimised GeoTIFF headers landed when [`Session::notice_landed_rasters`]
    /// last looked back at the dates a dated series has shown (`cog::landed_count`).
    cog_headers_seen: u64,
    /// Last loaded DEM and block extent validated for each live map; no pixel buffers retained.
    terrain_blocks_checked: std::collections::HashMap<u64, cmd::terrain_blocks::Checked>,
    /// The maps whose saved block's DEM the last open left to be read after it showed, with the
    /// DEM layer and its read (`cmd::terrain_blocks::opened_with_dems_unread`, #4383).
    terrain_blocks_opening: std::collections::HashMap<u64, (u64, u64)>,
    /// Layer whose attribute table is open.
    pub table_layer: Option<u32>,
    /// The standalone table shown in the attribute table instead of a layer, by its id.
    pub table_standalone: Option<u32>,
    /// Edits per layer id since the project was last saved (Edit › Status). A failed command's
    /// are rolled back; undo doesn't subtract them, since they count edits made, not the net change.
    pub edit_counts: std::collections::HashMap<u32, cmd::design::EditCounts>,
    /// The PostGIS database that layers loaded for editing work with (`pg.connect`): its
    /// connection, never with its password. Kept for the session, not in the project.
    pub postgis: Option<String>,
    /// Server-side identity (`<system_identifier>:<datname>`) of the active [`Self::postgis`]
    /// connection, when the server allows reading `pg_control_system()`.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) postgis_server_id: Option<String>,
    /// Live snapshot of PostGIS layers across every map in this session, shared with background
    /// `pg.exportLayer` workers so `replace: true` re-checks active readers right before `DROP TABLE`.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) live_postgis: std::sync::Arc<std::sync::Mutex<Vec<LivePostgisLayer>>>,
    /// Source layers' row versions that `pg.saveEdits` or `gpkg.saveEdits` saved over: a layer back on one
    /// (undone, or restored by a failed command, past a save) would write its edits again.
    /// Outside the project, so undo keeps it.
    #[cfg_attr(target_arch = "wasm32", expect(dead_code, reason = "saving edits back to a database is desktop only"))]
    pub(crate) saved_over: Vec<rustgis_map::source::Versions>,
    /// The feature cache fills itself after projection changes (Data › Feature Cache).
    pub auto_cache: bool,
    /// How many times that was turned off, by anyone: a turn-on asked for before the last of them
    /// doesn't turn it back on when its fill lands.
    pub auto_cache_offs: u64,
    /// The scale a lone point is zoomed to (the app's Point Scale setting); None: the point's
    /// neighbourhood. Not in the project. A script or model's copy (`workflows::ahead_on_copy`)
    /// takes it; other copies (a layout preview, a QGIS import) run no zoom to a point.
    point_scale: Option<f64>,
    /// Where ArcGIS packages are unpacked ([`Session::set_packages_folder`]); `None` for the
    /// default, the user's documents ([`rustgis_data::dirs::packages_dir`]).
    packages_folder: Option<std::path::PathBuf>,
    /// The folder chosen for the package being added, by the path it is added by, while that
    /// add is asked for ([`Session::set_package_folder_for`]). The browser opens none.
    #[cfg(not(target_arch = "wasm32"))]
    packages_chosen: std::collections::HashMap<String, std::path::PathBuf>,
    /// The unpacked packages whose left-out parts this session has said, so that adding their
    /// layers one at a time (as the layer picker does) says them once: each by its folder and what
    /// tells the package from another that takes the folder. The browser opens none.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) packages_said: std::collections::HashSet<(std::path::PathBuf, String)>,
    /// Leaves unpacking folders that couldn't be removed to another session to say
    /// ([`Session::leave_packages_left_behind`]).
    #[cfg(not(target_arch = "wasm32"))]
    leaves_left_behind: bool,
    /// Mensuration results (Imagery › Mensuration › Results).
    pub measurements: Vec<serde_json::Value>,
    /// The last topology check's errors (Edit › Error Inspector).
    pub topology_errors: Vec<TopologyIssue>,
    /// The layout shown instead of the map view, if any (an index into `project.layouts`).
    pub active_layout: Option<usize>,
    /// Tasks made in this session (lower-cased names). Others came from files, and their steps
    /// may not touch files when run.
    trusted_tasks: policy::Trust,
    /// A task is executing: its steps may not start another task, even through scripts.
    /// Kept across project replacement until the active call returns; never part of undo.
    pub(crate) task_running: bool,
    /// A command declared as not mutating changed the layers (AGENTS.md): raised when the top-level
    /// command returns ([`Session::command_epilogue`], every entry), past any step's catch (a
    /// task's), so the tests fail on it.
    #[cfg(any(test, feature = "declaration-check"))]
    pub(crate) declaration_broken: Option<String>,
    /// Models made in this session (lower-cased names); the steps of others may not touch files.
    trusted_models: policy::Trust,
    /// What the last model run did, node by node (`model::RunReport`), kept even when the run
    /// failed and the project was restored, so Model Designer can show which node stopped it.
    pub model_run: Option<model::RunReport>,
    /// Counts the projects started in this session (new, open): front ends holding state about
    /// the project (Model Designer's canvas) drop it when this changes.
    pub project_starts: u64,
    /// Notebooks made in this session (lower-cased names); the cells of others may not touch files.
    trusted_notebooks: policy::Trust,
    /// A notebook is running: it may not start another, even through a task or model (no
    /// unbounded recursion).
    pub(crate) notebook_running: bool,
    /// How many commands are running other commands as their steps by calling them directly
    /// (a script's lines, a plugin's host calls): what those steps do is the script's, not the
    /// user's own move, so a Zarr step they move to is read before the next line runs.
    pub(crate) steps_running: u32,
    /// How many geoprocessing history records came with the opened project (from its file).
    pub history_from_file: usize,
    /// The report open in the Report pane, if any.
    pub active_report: Option<usize>,
    /// The presentation and notebook open in their panes, if any.
    pub active_presentation: Option<usize>,
    pub active_notebook: Option<usize>,
    /// Drawing tools stay active after a graphic is drawn (Edit › Graphics).
    pub keep_tool: bool,
    /// Copied features (Edit › Clipboard).
    pub clipboard: Option<cmd::clipboard::Clipboard>,
    /// A mark of the text the last Copy gave, and whether its polygons lie on the left of their rings,
    /// which the text doesn't say.
    copied_text: Option<(u64, bool)>,
    /// Copied layers (Layers › Copy, #491).
    pub layer_clipboard: Option<cmd::layer_copy::LayerClip>,
    /// A layer's copied symbology (Layers › Copy Symbology, #4060).
    pub symbology_clipboard: Option<cmd::symbology_copy::SymbologyClip>,
    /// Each step keeps the layout that was open with its project (`active_layout` is the
    /// session's, so a step that added or moved layouts opens the right one when undone).
    undo: Vec<Step>,
    redo: Vec<Step>,
    /// The Undo stack's height: steps pushed minus steps taken from the top. Steps set aside or dropped from the bottom for the
    /// memory budget don't change it, so a request made at some height still sees every step pushed above it ([`Session::has_step_above`]).
    undo_height: u64,
    undo_memory: undo_memory::Budget,
    /// Whole reads of layers read in place, kept for the tools that follow ([`cmd::kept_read`]).
    pub(crate) kept_read: cmd::kept_read::KeptRead,
    /// What the latest Check Geometry of each layer found this session ([`attention::geometry`]).
    pub geometry_checks: attention::geometry::GeometryChecks,
    /// History set aside for edits running in the background, and the project's state then
    /// ([`Session::remember_room`]).
    rooms: Vec<(undo_memory::AsideSlot, (u64, usize), usize, String)>,
    /// The key the next command's undo step merges by ([`Session::merge_undo`]), and the key the
    /// last step was made under.
    merge: Option<String>,
    merged: Option<String>,
    /// What the project replaced during the command running held beside itself, to give back if
    /// the command fails ([`PutAside`]); and how deep commands run within commands now.
    put_aside: Option<Box<PutAside>>,
    pub(crate) depth: u32,
    /// What the labels moved along lines are kept by ([`Session::keep_slid_labels`]), while a command that
    /// mutates runs.
    pub(crate) slid_layers: std::sync::Arc<[cmd::labels::SlidLayer]>,
    /// The maps there when the outermost mutating transaction started, or when it replaced the
    /// project: only one of them follows the first layer's coordinate system, not one a step inside
    /// the transaction made ([`cmd::project::first_layer_watch`]).
    pub(crate) first_layer_maps: Option<std::collections::HashSet<u64>>,
    /// Only the command's registered id, never its parameters. Nested commands restore this.
    pub(crate) diagnostic_source: Option<&'static str>,
    /// The top-level command running, as the messages it says remember it, and how many have run.
    run: Option<rustgis_data::diagnostics::Run>,
    runs: u64,
    /// Where this command's layers went, a local engineering drawing's and the others (#1971):
    /// each command's own, the enclosing one's put back after it. `None` outside a command: what
    /// a download or a finished run adds by itself is never sent to an earlier one's map.
    pub(crate) landing: Option<cmd::navigate::Landing>,
    #[cfg(not(target_arch = "wasm32"))]
    pub on_journal: Option<journal::Observe>,
    /// Enabled by the native recovery owner while autosave is on.
    #[cfg(not(target_arch = "wasm32"))]
    capture_recovery_file: bool,
    #[cfg(not(target_arch = "wasm32"))]
    recovery_file: Option<journal::SavedBase>,
    #[cfg(not(target_arch = "wasm32"))]
    journal_group: u64,
    #[cfg(not(target_arch = "wasm32"))]
    journal_replay: Option<journal::Check>,
    #[cfg(not(target_arch = "wasm32"))]
    journal_command_caller: Option<journal::Caller>,
    /// Told of each top-level command run as it starts, and with `None` as it ends: the desktop app
    /// notes it in its run marker, so a run that ends without closing can say what it was doing.
    pub on_run: Option<Box<dyn FnMut(Option<&rustgis_data::diagnostics::Run>) + Send>>,
    /// How many of the commands running now restore the project if they fail: a replacement is
    /// put aside only under one of them, as only then can it be rolled back.
    restorable: u32,
    /// Edits and history moves the user made, which an agent doesn't restore a checkpoint over
    /// (#4884).
    user_steps: u64,
    /// The layers saved to a GeoPackage or PostGIS, or reloaded/repaired from their source, in
    /// order: restoring a checkpoint names those changed since it, in the project or not.
    pub(crate) database_saves: Vec<String>,
    /// How many times a checkpoint was restored, for the recovery journal.
    restores: u64,
    /// How many times `data.archiveRestore` ran, so per-step source-ID reconciliation leaves
    /// archive-restored keys intact.
    pub(crate) archive_restores: u64,
    /// Shared record of streamed layers left empty and editable-layer row IDs brought back by a
    /// checkpoint restore in the running command/script (#4884).
    restored_checkpoint: Option<std::sync::Arc<checkpoints::Restored>>,
    /// The editable database layers as each transaction running now started, outermost first.
    layers_at_start: Vec<checkpoints::Started>,
    /// The bytes a checkpoint restore may hold row ids in, when a test sets them.
    #[cfg(test)]
    restore_budget: Option<usize>,
    /// File writes committed inside the outer command, retained through layer removal or a
    /// project replacement so its rollback can restore the current source-file record.
    published_syncs: Vec<(u64, String, rustgis_data::sync::Synced)>,
    /// Who runs commands now: `None` is the user; the MCP relay names an attached agent around
    /// its calls. Each undo step remembers who made it ([`Session::undo_actor`]).
    pub actor: Option<String>,
    back: Vec<Camera>,
    forward: Vec<Camera>,
    /// Last camera recorded in the extent history.
    last_camera: Option<Camera>,
    /// The projection the extent history's cameras are in (their units change with it).
    history_projection: String,
    /// Finished asynchronous tool runs waiting for `gp.finish` (the browser's GeoLibre tools).
    pub(crate) pending: Vec<PendingRun>,
    pub(crate) next_pending: u64,
    /// Tool files waiting for the front end to deliver and acknowledge.
    pub(crate) file_outputs: Vec<cmd::gp::PendingFile>,
    /// Exercises the browser delivery path with real tools in native engine tests.
    #[cfg(test)]
    queue_gp_files: bool,
    /// A smaller limit than [`cmd::exports::MAX_DOWNLOAD_BYTES`] for a test to reach.
    #[cfg(test)]
    pub(crate) download_cap: Option<usize>,
    /// Exercises the web app's GeoLibre runs left to the app by plugin commands
    /// ([`cmd::plugins::geolibre_runs`]) and the assistant in native tests.
    #[cfg(any(test, all(feature = "testing", debug_assertions)))]
    pub(crate) geolibre_runs_left: bool,
    /// Asynchronous runs started and not yet complete: (id, job, resolved params, start time).
    #[cfg(feature = "geolibre")]
    pub(crate) started: Vec<(u64, rustgis_geolibre::Job, serde_json::Value, u64, policy::Continuation)>,
    /// The staged input files asynchronous GeoLibre runners still hold. Weak references keep the
    /// count independent of the open project and let a runner's last copy free its room.
    #[cfg(feature = "geolibre")]
    pub(crate) staged_geolibre_files: Vec<std::sync::Weak<Vec<(String, Vec<u8>)>>>,
    /// Plugin tool runs started and not yet complete (`gp::plugin_start`).
    pub(crate) plugin_runs: Vec<cmd::gp::StartedRun>,
    /// Plugins' panels, by plugin id: the widgets' values and what the plugin last said about
    /// them (it keeps nothing between calls). Not saved with the project: a plugin's state
    /// command reads what it needs from the map when the panel opens.
    pub plugin_panels: std::collections::BTreeMap<String, rustgis_plugins::PanelState>,
    /// Plugins whose panel state was made again from a changed declaration (the plugin updated)
    /// since their state command last ran: the panel in view runs it again (#2550).
    panels_to_refresh: std::collections::BTreeSet<String>,
    /// What running session plugins were last told of the map, to send them events.
    #[cfg_attr(target_arch = "wasm32", expect(dead_code, reason = "session plugins run on the desktop only"))]
    pub(crate) plugin_watch: cmd::plugins::Watch,
    work: ProjectWork,
    /// Downloads a command asked for where nothing may wait (the browser): the parameters of
    /// `layer.addUrl` calls, for the front end to fetch and add (see [`Session::take_url_requests`]).
    pub(crate) url_requests: Vec<UrlRequest>,
    /// The view's box a window request being queued keeps ([`UrlRequest::view_asked`]).
    pub(crate) window_view: Option<[f64; 4]>,
    /// Set by [`Session::request_url`] for [`Session::guarded`]: the command running changed
    /// nothing, it only left a request (a plugin's own answer can't claim that). Also set by a move
    /// that left everything where it was (`layout.arrange`, `layer.move`): no step to undo.
    /// Each command has its own: [`Session::guarded`] clears it on entry and puts the enclosing
    /// command's back on exit.
    request_only: bool,
    /// What the outermost command has done so far ([`failure`]).
    attempt: failure::Attempt,
    /// What the commands run as steps of the transaction running now did ([`Session::shared_step`]):
    /// the one account scripts, tasks and plugins decide their undo step from.
    pub(crate) shared_steps: StepTally,
    /// Set by [`Session::run_leaving_downloads`]: `layer.addUrl` leaves what it would wait for
    /// to the front end ([`Session::request_url`]), as in the browser.
    leave_downloads: bool,
    /// Whether `cube.reduce` and `cube.trend` on a STAC collection run with callbacks where they
    /// leave their read to the app (#3883): in the browser, which has no thread to wait on; tests
    /// set it to take that path natively ([`Session::set_cubes_with_callbacks`]).
    pub(crate) cubes_with_callbacks: bool,
    /// This session is attached to an app that completes vector area downloads off the frame.
    pub vector_area_off_frame: bool,
    /// Set by [`Session::receiving`]: the files the commands run now open were downloaded from an
    /// address reached at this reach, which what they name is held within
    /// ([`Session::file_reach`]).
    received: Option<crate::render::rustgis_tiles::address::Reach>,
    /// Set by [`prefs::opt_in`]: the command line and Python read the remembered Earthdata token
    /// for a command that names a data host, before it binds its accounts.
    saved_secrets_opted_in: bool,
    /// Plugin commands waiting for their `host.fetch` answers, or the downloads their
    /// `layer.addUrl` left to the app, to run again.
    pub(crate) plugin_retries: Vec<cmd::plugins::fetch::Retry>,
    /// The downloads plugin commands wait for: being made by the app, or landed (#1202).
    pub(crate) url_waits: cmd::plugins::fetch::UrlWaits,
    /// The number of the last download request ([`Session::request_url`]).
    next_request: u64,
    /// Request numbers created or joined by [`Session::request_url`] while
    /// [`Session::track_url_requests`] is active (`None` outside tracked calls so other
    /// adapters never retain request history, #5114).
    last_url_requests: Option<Vec<u64>>,
    /// The download requests of the plugin call running now (none outside one): each one's
    /// number, and what was asked.
    pub(crate) call_requests: Option<Vec<(u64, serde_json::Value)>>,
    /// The data cube summaries the plugin call running now left to read off the frame (#3183),
    /// until the call is kept to run again.
    pub(crate) call_summaries: Vec<cmd::plugins::summary::Left>,
    /// The GeoLibre runs the plugin call running now left to the app in the web app (#3890), by
    /// request number, with their tools' names, until the call is kept to run again.
    pub(crate) call_geolibre_runs: Vec<(u64, cmd::gp::ExternalRun, String)>,
    /// The plugin command running now, so a replacement does not count its own queued GeoLibre run.
    pub(crate) call_plugin_command: Option<String>,
    /// The map, layers and tables that existed when the plugin call running now started, so a
    /// deferred GeoLibre run refuses inputs created in the same call before staging.
    pub(crate) call_geolibre_baseline: Option<cmd::plugins::geolibre_runs::CallBaseline>,
    /// While a plugin command runs again for its downloads: what each one asked for, and what
    /// adding it answered, for its `layer.addUrl` to answer once.
    pub(crate) rerun_landed: Vec<(serde_json::Value, CmdResult, cmd::plugins::fetch::Added)>,
    /// Which of those are failures already told in this run (see [`Session::rerun_answer`]).
    pub(crate) rerun_told: Vec<usize>,
    /// While a plugin command runs again: the errors its earlier runs said, not said again.
    pub(crate) rerun_said: Vec<String>,
    /// While one command adds several things that each say the same of its parameters
    /// ([`Session::saying_once`]), what it has said, which isn't said again.
    pub(crate) said_once: Option<std::collections::HashSet<String>>,
    /// While plugin commands whose downloads are in run again: the downloads they wait for, still
    /// theirs though the commands are out of `plugin_retries` until each has run.
    pub(crate) rerun_requests: Vec<u64>,
    /// How many times the plugin command running now has been run again for its fetches.
    pub(crate) retry_tries: u32,
    /// The run of the plugin command running again, as its first run was numbered
    /// (`Calls::in_run`): the POSTs it sent answer it again (#3885). 0 for a first run.
    pub(crate) retry_run: u64,
    /// Set for [`Session::guarded`] by a command whose failure is no news (a plugin command
    /// undone to run again once its fetches land): no error notice.
    pub(crate) quiet_failure: bool,
    /// Set where nothing waits on a command but a shell (`rustgis-cli run`): long runs a command
    /// works out where it's called (a trend over a state from a data cube) take the app's larger
    /// bounds, as its panes do on a thread, and tell their progress (a share, 0 to 1, and 1 when
    /// one succeeds) through this. Python leaves it unset: a run there holds the interpreter's
    /// lock and can't be interrupted, so it keeps the Script pane's bounds.
    pub long_runs: Option<fn(&str, f64)>,
    /// Zarr layers that follow the time slider read a step not read yet on a thread of their
    /// own, showing the step before until it lands (the desktop app; see
    /// [`Session::follow_time_landed`]). Off, as for scripts and the command line, a slider move
    /// waits for the step.
    pub zarr_off_frame: bool,
    /// The Zarr steps landed that [`Session::follow_time_landed`] has seen.
    zarr_seen: u64,
    /// Each off-frame Zarr step retains its initiating lifetime and private completion.
    #[cfg(not(target_arch = "wasm32"))]
    zarr_reads: cmd::zarr::ReadWaits,
    /// The authority a project opened in a window opens its database layers with, off the frame,
    /// once its saved logins are in ([`cmd::connections::resolve_project`]).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) deferred_databases: Option<rustgis_data::source::remote::Still>,
    /// The databases whose layers are opening off the frame, said when all of one's have landed
    /// ([`Session::notice_landed_databases`]).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) opening_databases: Vec<cmd::connections::OpeningDatabase>,
    /// The database opens said without their layer, away when they landed (removed, held by
    /// Undo): one back later waits for a Log In ([`cmd::connections::came_back`]).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) missed_opens: std::collections::HashSet<u64>,
    /// A read the app made on a thread of its own for the command it runs next, which takes it
    /// instead of reading again ([`cmd::reads`]).
    pub(crate) read_ahead: Option<cmd::reads::Ready>,
    /// A desktop window owner that must not count column statistics inline. Runtime only;
    /// worker copies and headless sessions can still use synchronous commands.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) statistics_window_thread: Option<std::thread::ThreadId>,
    /// A model's tools run ahead on a copy of the session, which a model's run here takes
    /// ([`cmd::gp::Ahead::Taking`]), or which that copy records ([`cmd::gp::Ahead::Recording`]).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) tools_ahead: Option<cmd::gp::Ahead>,
    /// On a copy of a session a script runs ahead on, the layers' rows it started with, by
    /// identity: the ones its lines changed aren't among them ([`cmd::labels`]).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) copied_rows: Vec<std::sync::Weak<rustgis_data::Table>>,
    /// Hashes of rows a script changed, by the rows' identity, so that each is made once however
    /// many of its lines ask ([`cmd::labels`]). Those of rows since gone are dropped.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) row_hashes: Vec<(std::sync::Weak<rustgis_data::Table>, u64)>,
    /// The files a batch read on that copy, which the batch's run here takes
    /// ([`cmd::gp::FilesAhead`]).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) files_ahead: Option<cmd::gp::FilesAhead>,
    /// Original grids read by a script worker and consumed at landing without file I/O.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) grids_ahead: Option<image_grid::Ahead>,
    /// Geocoder answers a script worker fetched, taken as the live script reaches their lines.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) geocodes_ahead: Option<cmd::geocode::Ahead>,
    /// STAC searches a script worker made, taken as the live script reaches their lines.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) searches_ahead: Option<cmd::stac::Ahead>,
    /// The zones' spectral means a script read on that copy, which its run here takes
    /// ([`cmd::imagery::ZonesAhead`]).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) zones_ahead: Option<cmd::imagery::ZonesAhead>,
    /// Full-resolution spectral points read by a script worker, consumed without live file I/O.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) points_ahead: Option<cmd::imagery::PointsAhead>,
    /// Saved project model snapshots recorded on a worker copy for `model.run` replay (#5877),
    /// kept separate from `tools_ahead` so tool fallback does not drop model-change guards.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) models_ahead: Option<cmd::workflows::ModelsAhead>,
    /// Trailing `layer.addSql` queries prepared by a script worker past its copy-ahead prefix,
    /// consumed by line number when the live script reaches each line (#4846).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) sql_ahead: std::collections::VecDeque<(usize, cmd::layer::PreparedSql)>,
    /// Where the requests a copy of the session makes for a model's run ahead go
    /// ([`cmd::workflows::ahead_on_copy`]): the session's own Diagnostics, as when they're made
    /// there. Its notices stay its own: the run there says them.
    pub(crate) requests_into: Option<rustgis_data::diagnostics::Capture>,
    /// A QGIS project's import prepared for the read about to run it on a copy, its logins opened
    /// before the read recorded the accounts (#2476): taken at once by that read.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) import_opened: Option<crate::cmd::qgis::ImportOpened>,
    /// The project an import's first part read for it ([`cmd::reads::scan_import`]), while its read starts.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) import_scanned: Option<crate::cmd::qgis::ImportScan>,
    /// The tools run ahead that a model's run took, for the tests.
    #[cfg(test)]
    pub(crate) tools_taken: usize,
    /// The zones' means read ahead that a command took, for the tests.
    #[cfg(test)]
    pub(crate) zones_taken: usize,
    /// Set where a person at a terminal waits on a command (`rustgis-cli run` with stdin and
    /// stderr a terminal), who can stop it with Ctrl-C: tools and rasters take no work cap
    /// ([`rustgis_analysis::control::Control::stoppable`]). A program that calls it (an agent, a
    /// CI job) may wait with a timeout, so there they keep their caps.
    pub stoppable: bool,
    /// Declared last so `project`, `undo`, `redo`, and `put_aside` drop before pruning dead
    /// network-graph cache entries (#2640), without preventing partial moves out of `Session`.
    _network_cache_purge: NetworkCachePurgeGuard,
}

struct NetworkCachePurgeGuard;

impl Drop for NetworkCachePurgeGuard {
    fn drop(&mut self) {
        rustgis_analysis::network::purge_dead_cache();
    }
}

/// The most `layer.addUrl` requests kept for the front end at a time.
const MAX_URL_REQUESTS: usize = 16;

/// A finished tool run, held until `gp.finish` applies it.
pub(crate) struct PendingRun {
    pub(crate) inputs: Vec<rustgis_data::provenance::Fingerprint>,
    pub(crate) continuation: policy::Continuation,
    pub id: u64,
    pub tool: String,
    /// The tool's id, for the history.
    pub tool_id: String,
    pub params: serde_json::Value,
    pub result: Result<rustgis_analysis::ToolResult, String>,
    /// When the run started, in milliseconds since 1970.
    pub started: u64,
    pub millis: u64,
    /// The coordinate systems its worker thread converted through, for the loss of the command
    /// that applies it ([`Session::note_grid_conversions`]).
    pub(crate) crs_converted: Vec<(String, String)>,
    /// The systems its worker thread asked for, as an export's (`Wrote::crs_used`).
    pub(crate) crs_used: Vec<(String, String)>,
    /// A selection's rows as it completed, fitted again when it is finished
    /// ([`cmd::gp::Fitted`]).
    pub(crate) fitted: Option<cmd::gp::Fitted>,
}

/// Empties the windows of a project's streamed layers (they are read again from their sources, or
/// take the rows read since, [`rustgis_map::Layer::take_read_rows`]).
fn strip_windows(p: &mut Project) {
    for l in p.maps.iter_mut().flat_map(|m| m.layers.iter_mut()) {
        l.empty_read_rows();
    }
}

/// The first streamed layer whose features or fields differ between two versions of a project
/// for a reason other than a read of its source. Each map is compared with its own earlier
/// version, wherever it now is among the maps (`map.move`, #2802). Layers in
/// `restored_empty_streamed` were left empty by a checkpoint restore in this command, so staying
/// empty with the same schema is a layer to read again, not an edit (#4884).
fn edited_streamed(before: &Project, after: &Project, restored_empty_streamed: &[(u64, u32)]) -> Option<String> {
    let schema = |l: &rustgis_map::Layer| l.dataset.fields.iter().map(|f| (f.name.clone(), f.ty)).collect::<Vec<_>>();
    let earlier = |ma: &rustgis_map::Map| before.maps.iter().find(|mb| mb.instance_id() == ma.instance_id());
    for (mb, ma) in after.maps.iter().filter_map(|ma| Some((earlier(ma)?, ma))) {
        let map_id = ma.instance_id();
        for la in ma.layers.iter().filter(|l| l.is_streamed()) {
            let Some(lb) = mb.layers.iter().find(|l| l.id == la.id && l.is_streamed()) else { continue };
            let reads = |l: &rustgis_map::Layer| l.source.as_ref().map(|s| s.reads);
            let restored_empty = la.dataset.features.is_empty() && restored_empty_streamed.contains(&(map_id, la.id));
            if reads(la) == reads(lb) && ((!restored_empty && la.dataset.features != lb.dataset.features) || schema(la) != schema(lb)) {
                return Some(la.name.clone());
            }
        }
    }
    None
}

/// The reconciliation set preallocates for every old key. Estimate the power-of-two buckets
/// at a 7/8 load factor, one control byte per bucket, and padding for a control group.
pub(crate) fn source_id_set_bytes(rows: usize) -> usize {
    if rows == 0 {
        return 0;
    }
    let buckets = rows.saturating_add(rows.div_ceil(7)).max(4).checked_next_power_of_two().unwrap_or(usize::MAX);
    undo_memory::block(buckets.saturating_mul(size_of::<u64>() + 1).saturating_add(16))
}

/// New features of a layer loaded for source editing never keep the key of a row it loaded (one
/// deleted since, whose id an editing tool can hand out again): saved, they would be that row,
/// changed. They take ids past every key instead. Layers whose rows were loaded or saved again by
/// the command (their versions replaced) are left alone. Session-only constructions and newly
/// appended insertion archive records follow the final ID; a full destination cache shard rejects
/// the command through the usual rollback. Runs synchronously at transaction commit without a
/// Cancel check (like checkpoint restore), copies no rows, and skips unchanged layers in O(1).
fn fresh_source_ids(
    before: &Project,
    after: &mut Project,
    restored: &[(u64, u32, std::collections::HashSet<u64>)],
    constructions: &mut construction::Cache,
) -> Result<(), String> {
    // Each map with its own earlier version, wherever it now is (`map.move`, #2802).
    for ma in after.maps.iter_mut() {
        let map = ma.instance_id();
        let Some(mb) = before.maps.iter().find(|mb| mb.instance_id() == map) else { continue };
        for la in ma.layers.iter_mut() {
            if la.dataset.features.is_empty() {
                continue;
            }
            let Some(versions) = la.edit_versions().cloned() else { continue };
            let Some(lb) = mb.layers.iter().find(|l| l.id == la.id) else { continue };
            let same_rows = lb.edit_versions().is_some_and(|b| b.shares(&versions));
            if !same_rows || la.dataset.features.shares(&lb.dataset.features) {
                continue;
            }
            let rows = &lb.dataset.features;
            rustgis_data::charge_edit_allocation(source_id_set_bytes(rows.len()));
            let mut had = std::collections::HashSet::new();
            had.try_reserve(rows.len()).map_err(|e| format!("could not reserve source row IDs: {e}"))?;
            had.extend(rows.rows().map(|f| f.id()));
            // Rows a checkpoint brought back had their keys when it was taken (#4884).
            if let Some((_, _, ids)) = restored.iter().find(|(m, l, _)| *m == map && *l == la.id) {
                had.try_reserve(ids.len()).map_err(|e| format!("could not reserve source row IDs: {e}"))?;
                had.extend(ids.iter().copied());
            }
            let prev_arch = lb.design.archive.as_deref().unwrap_or(&[]);
            reconcile_layer_source_ids(map, la, versions, had, prev_arch.len(), prev_arch.last(), constructions)?;
        }
    }
    Ok(())
}

fn archive_new_start(
    arch: &[rustgis_map::design::ArchiveEntry],
    prev_len: usize,
    prev_last: Option<&rustgis_map::design::ArchiveEntry>,
) -> usize {
    if prev_len == 0 {
        return 0;
    }
    if arch.len() >= prev_len && arch.get(prev_len - 1) == prev_last {
        prev_len
    } else {
        prev_last.and_then(|last| arch.iter().rposition(|e| e == last).map(|pos| pos + 1)).unwrap_or(0)
    }
}

fn reconcile_layer_source_ids(
    map: u64,
    la: &mut rustgis_map::Layer,
    versions: rustgis_map::source::Versions,
    mut had: std::collections::HashSet<u64>,
    prev_archive_len: usize,
    prev_archive_last: Option<&rustgis_map::design::ArchiveEntry>,
    constructions: &mut construction::Cache,
) -> Result<(), String> {
    // A layer bound to both sources (a hand-made project) reserves both baselines' keys.
    let also = la.postgis.as_ref().and(la.gpkg.as_ref()).map(|g| g.versions.clone());
    let loaded = |id: u64| versions.get(id).is_some() || also.as_ref().is_some_and(|v| v.get(id).is_some());
    // Removing each matched key from `had` ensures a duplicate row that inherited an
    // already-live loaded key (such as `-1` / `u64::MAX` via `saturating_add`) is also
    // rekeyed while the original row keeps its key. This relies on original rows coming
    // before newly added rows in table order (all feature insertion paths append at the
    // end).
    let reused: Vec<usize> = (0..la.dataset.features.len())
        .filter(|&i| la.dataset.features.row(i).is_some_and(|f| !had.remove(&f.id()) && loaded(f.id())))
        .collect();
    if reused.is_empty() {
        return Ok(());
    }
    // Past the largest non-negative key (a negative key's bits sit above `i64::MAX`),
    // staying below `i64::MAX` so batch allocators (`free_ids`) keep room when possible;
    // when no key fits above them, pick unused positive keys above the layer's floor.
    let floor = la.dataset.features.id_floor();
    let max_signed = i64::MAX.unsigned_abs();
    let mut next = la
        .dataset
        .features
        .rows()
        .map(|f| f.id())
        .chain(versions.iter().map(|(k, _)| k))
        .chain(also.iter().flat_map(|v| v.iter().map(|(k, _)| k)))
        .filter(|&k| k.cast_signed() >= 0)
        .max()
        .unwrap_or(0)
        .max(floor.min(max_signed));
    let needed = reused.len();
    let mut live: Option<std::collections::HashSet<u64>> = None;
    let mut low = floor.saturating_add(1);
    let mut archive_inserts: std::collections::HashMap<u64, Vec<usize>> = std::collections::HashMap::new();
    if let Some(arch) = la.design.archive.as_deref() {
        let start = archive_new_start(arch, prev_archive_len, prev_archive_last);
        let added = arch.get(start..).unwrap_or_default();
        let insert_count = added.iter().filter(|e| e.before.is_none()).count();
        if insert_count > 0 {
            archive_inserts.try_reserve(insert_count).map_err(|e| format!("could not reserve archive IDs: {e}"))?;
            for (offset, entry) in added.iter().enumerate() {
                if entry.before.is_none() {
                    archive_inserts.entry(entry.id).or_default().push(start + offset);
                }
            }
        }
    }
    let scope = (map, la.instance_id(), la.replacement_revision());
    for i in reused {
        let fresh = if next < max_signed - 1 {
            next += 1;
            next
        } else {
            let live = match &mut live {
                Some(set) => set,
                None => {
                    let rows = &la.dataset.features;
                    rustgis_data::charge_edit_allocation(source_id_set_bytes(rows.len().saturating_add(needed)));
                    let mut set = std::collections::HashSet::new();
                    set.try_reserve(rows.len().saturating_add(needed)).map_err(|e| format!("could not reserve source row IDs: {e}"))?;
                    set.extend(rows.rows().map(|f| f.id()));
                    live.insert(set)
                }
            };
            while low <= max_signed && (loaded(low) || live.contains(&low)) {
                low += 1;
            }
            if low > max_signed {
                return Err(format!("{}: no unused row ids are left", la.name));
            }
            let id = low;
            live.insert(id);
            low += 1;
            id
        };
        if let Some(old) = la.dataset.features.row(i).map(rustgis_data::RowRef::id) {
            constructions.rekey((scope.0, scope.1, scope.2, old), fresh, la.dataset.features.geometry(i).as_deref())?;
            la.dataset.features.set_id(i, fresh);
            // Pop the newest matching insertion record so an earlier insert/delete of the
            // same key within the archive window stays untouched.
            if let Some(idx) = archive_inserts.get_mut(&old).and_then(Vec::pop)
                && let Some(entry) = la.design.archive.as_mut().and_then(|arch| arch.get_mut(idx))
            {
                entry.id = fresh;
                entry.after = la.dataset.features.row(i).map(rustgis_data::RowRef::to_feature);
            }
        }
    }
    Ok(())
}

/// Floor ceiling that leaves ample room below `i64::MAX` for both single inserts and batch paste
/// (`free_ids`) without risking wrap into negative keys. Layers with any loaded key above this
/// (near `i64::MAX`, or negative) reconcile per step via [`reconcile_high_source_keys`] instead.
const SOURCE_KEY_FLOOR_LIMIT: u64 = i64::MAX.unsigned_abs() / 2;

fn layer_max_source_key(layer: &rustgis_map::Layer) -> Option<u64> {
    [layer.postgis.as_ref().map(|p| &p.versions), layer.gpkg.as_ref().map(|g| &g.versions)]
        .into_iter()
        .flatten()
        .filter_map(|v| v.highest_raw_key())
        .max()
}

/// Keeps new features of source-bound layers above every loaded key when all loaded keys lie
/// within [`SOURCE_KEY_FLOOR_LIMIT`]. A script step needs this because [`fresh_source_ids`] at the
/// script boundary sees only rows from before and after the whole script, where a key deleted by
/// one step and reused by another looks kept.
fn keep_source_floors(project: &mut Project) {
    for l in project.maps.iter_mut().flat_map(|m| &mut m.layers) {
        if let Some(key) = layer_max_source_key(l)
            && key <= SOURCE_KEY_FLOOR_LIMIT
        {
            l.dataset.features.keep_ids_above(key);
        }
    }
}

/// Compact pre-step state for a single source-bound layer whose loaded keys exceed
/// [`SOURCE_KEY_FLOOR_LIMIT`]. Holds only the row IDs, `Arc`-shared baseline pointer and archive
/// tail marker, avoiding any `Project`, `Features` (which would force `Arc::make_mut` table
/// copies) or full `Design::archive` clone.
struct HighKeyBefore {
    map: u64,
    layer: u32,
    versions: rustgis_map::source::Versions,
    had: std::collections::HashSet<u64>,
    archive_len: usize,
    archive_last: Option<rustgis_map::design::ArchiveEntry>,
}

/// Captures compact pre-step state only for source-bound layers with loaded keys above
/// [`SOURCE_KEY_FLOOR_LIMIT`] (near `i64::MAX`, or negative). Returns an empty `Vec` with zero
/// allocations for ordinary layers.
fn capture_high_source_keys(project: &Project) -> Result<Vec<HighKeyBefore>, String> {
    let mut captured = Vec::new();
    for map in &project.maps {
        let map_id = map.instance_id();
        for layer in &map.layers {
            if !layer_max_source_key(layer).is_some_and(|k| k > SOURCE_KEY_FLOOR_LIMIT) {
                continue;
            }
            let Some(versions) = layer.edit_versions().cloned() else { continue };
            let rows = &layer.dataset.features;
            rustgis_data::charge_edit_allocation(source_id_set_bytes(rows.len()));
            let mut had = std::collections::HashSet::new();
            had.try_reserve(rows.len()).map_err(|e| format!("could not reserve source row IDs: {e}"))?;
            had.extend(rows.rows().map(|f| f.id()));
            let (archive_len, archive_last) = layer.design.archive.as_deref().map_or((0, None), |arch| (arch.len(), arch.last().cloned()));
            captured.push(HighKeyBefore { map: map_id, layer: layer.id, versions, had, archive_len, archive_last });
        }
    }
    Ok(captured)
}

/// Reconciles source IDs after a mutating script step for the high-key layers captured by
/// [`capture_high_source_keys`]. Runs synchronously at step commit without a Cancel check and
/// touches only those captured layers.
fn reconcile_high_source_keys(
    before: &mut Vec<HighKeyBefore>,
    after: &mut Project,
    constructions: &mut construction::Cache,
) -> Result<(), String> {
    for prev in before.drain(..) {
        let Some(ma) = after.maps.iter_mut().find(|m| m.instance_id() == prev.map) else { continue };
        let Some(la) = ma.layers.iter_mut().find(|l| l.id == prev.layer) else { continue };
        if la.dataset.features.is_empty() {
            continue;
        }
        let Some(versions) = la.edit_versions().cloned() else { continue };
        if !prev.versions.shares(&versions) {
            continue;
        }
        reconcile_layer_source_ids(prev.map, la, versions, prev.had, prev.archive_len, prev.archive_last.as_ref(), constructions)?;
    }
    Ok(())
}

/// A lock names each label by its feature's id, and [`rustgis_data::Dataset::push`] hands the
/// largest id out again once its feature is deleted: the new feature would take the lock's place
/// without having been placed (#1135). Saved moved-label positions have the same identity rule.
/// So a command that removes features removes their locks, line anchors and saved moves,
/// whichever way it removes them. Undo brings them back with the rest of the project. A streamed
/// layer holds only the window in view, so its other features aren't gone. It compares ids, so an
/// id a single command both removes and hands out stays locked: only restoring from an archive can.
/// A command that removes a layer removes its locks and line anchors too, or each frame would read
/// them for nothing. It compares layer ids too: a layer id the map hands out again (after `u32::MAX`,
/// or once a failed add rewinds the counter) keeps the old layer's entries.
fn forget_label_state_of_removed_features(before: &Project, after: &mut Project) {
    for (i, m) in after.maps.iter_mut().enumerate() {
        let was = before.maps.get(i).filter(|o| o.name == m.name);
        for l in m.layers.iter_mut().filter(|l| !l.is_streamed()) {
            if was.and_then(|o| o.layers.iter().find(|o| o.id == l.id)).is_some_and(|o| o.dataset.features.shares(&l.dataset.features)) {
                continue;
            }
            // Bound the lookup by saved label state, not the feature count. Off-window ids stay put.
            let mut gone: std::collections::HashSet<u64> = l.labels.in_order().flat_map(|c| c.moved.iter().map(|m| m.id)).collect();
            if let Some(lock) = &m.label_lock {
                gone.extend(lock.iter().filter(|((layer, ..), _)| *layer == l.id).map(|((_, id, ..), _)| *id));
            }
            if gone.is_empty() {
                continue;
            }
            for f in l.dataset.features.rows() {
                gone.remove(&f.id());
                if gone.is_empty() {
                    break;
                }
            }
            for c in std::iter::once(&mut l.labels.default).chain(l.labels.classes.iter_mut()) {
                c.moved.retain(|entry| !gone.contains(&entry.id));
            }
            if let Some(lock) = &mut m.label_lock {
                lock.retain(|((layer, id, ..), _)| *layer != l.id || !gone.contains(id));
            }
            m.label_lock_line_anchors.retain(|(layer, id, ..), _| *layer != l.id || !gone.contains(id));
        }
        let kept: std::collections::HashSet<u32> = m.layers.iter().map(|l| l.id).collect();
        if let Some(lock) = &mut m.label_lock {
            lock.retain(|((layer, ..), _)| kept.contains(layer));
        }
        m.label_lock_line_anchors.retain(|(layer, ..), _| kept.contains(layer));
    }
}

/// Why command `label` can't edit streamed layer `layer`, refused up front or undone after.
fn streamed_refusal(label: &str, layer: &str) -> String {
    let detail = format!("{label}: {layer} is read in place from its file; Load All Features (layer.loadAll) to edit it");
    rustgis_data::error::ErrorCode::LayerReadInPlace.message(format!("Load all features in '{layer}' before editing it.\n\n{detail}"))
}

/// Commands that change a layer's features or fields, refused on streamed layers (whose features
/// are a window read again from the file as the view moves, so edits would be lost).
pub(crate) fn edits_features(id: &str) -> bool {
    const SETTINGS: &[&str] = &[
        "edit.enable",
        "edit.settings",
        "edit.status",
        "edit.template",
        "edit.snapping",
        "edit.snap",
        "edit.tools",
        "edit.copy",
        "edit.elevation",
        "edit.groundToGrid",
        // Kept with the project's fields, not in the rows a view reads.
        "edit.fieldTimeZone",
    ];
    id.starts_with("edit.") && !SETTINGS.contains(&id)
}

impl Session {
    /// Reserves a PostGIS table in `live_postgis` while it is being loaded, so a concurrent
    /// background `pg.exportLayer` (`replace: true`) cannot drop the table before the new layer
    /// lands in the map.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn reserve_live_postgis(
        &self,
        name: String,
        origin: rustgis_map::source::PostgisOrigin,
        server_id: Option<String>,
    ) -> LivePostgisReservation {
        LivePostgisReservation::new(self.live_postgis.clone(), name, origin, server_id)
    }

    /// Refreshes the shared snapshot of open PostGIS layers across every map in this session, for
    /// background `pg.exportLayer` workers checking concurrent loads before `DROP TABLE`.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn sync_live_postgis(&self) {
        let mut live = Vec::new();
        for map in &self.project.maps {
            for layer in &map.layers {
                let origin =
                    layer.postgis.as_ref().map(|edit| &edit.origin).or_else(|| layer.source.as_ref().and_then(|src| src.postgis.as_ref()));
                if let Some(origin) = origin {
                    let live_source = layer.source.as_ref().and_then(rustgis_map::source::SourceLayer::source_handle);
                    live.push(LivePostgisLayer {
                        instance_id: layer.instance_id(),
                        name: layer.name.clone(),
                        origin: origin.clone(),
                        // A source that is open says its servers itself; one not open yet has read nothing.
                        server_id: layer.postgis_server_id.clone(),
                        live_source,
                        reservation_id: None,
                    });
                }
            }
        }
        let mut guard = self.live_postgis.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        live.extend(guard.iter().filter(|e| e.reservation_id.is_some()).cloned());
        *guard = live;
    }
    /// Attributes replayed selection effects to their initiating script/model. Ordinary
    /// synchronous actions take a fresh admission, so later user intent wins over queued work.
    pub(crate) fn selection_epoch(&self) -> u64 {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some((epoch, _)) = &self.selection_admission {
            return *epoch;
        }
        self.selection_sequence.fetch_add(1, std::sync::atomic::Ordering::Relaxed).wrapping_add(1)
    }

    /// Marks this thread as the desktop window owner for column statistics and shape fitting. Adapters with a
    /// window use the prepared read queue; headless adapters leave this disabled.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn statistics_need_read_ahead(&mut self, enabled: bool) {
        self.statistics_window_thread = enabled.then(|| std::thread::current().id());
    }

    /// Keeps the ids new features are given above those field packages hold, in every layer they
    /// apply to ([`Project::keep_field_floors`]). Run when a project is opened, after every command
    /// wherever it runs (`invoke`: run, landed from a copy or a read, or a line of a script or task),
    /// after an export lands, and after Undo and Redo: a floor lives with a layer's rows, which a
    /// reload, a renewal or a restored snapshot replaces.
    pub(crate) fn keep_field_floors(&mut self) {
        self.project.keep_field_floors();
    }

    /// Whether the open field package's rows are waiting to be kept on this device
    /// (`offline.keepRows`), as opening a package from home asks.
    pub fn field_rows_waiting(&self) -> bool {
        self.project.given.is_some()
    }

    /// Lets go of the open field package's rows waiting to be kept, when they can't be: the rows
    /// they share with the project are then no longer held for them.
    pub fn forget_field_rows(&mut self) {
        self.project.given = None;
    }

    /// Starts an independent session with fresh runtime selection intent and request order.
    /// Prepared script copies explicitly share request order with their originating session.
    pub fn new(mut project: Project) -> Self {
        // Every panic an incident with a reference, whatever embeds the session (the apps, Python,
        // MCP): installed once, before the hook that was there (a crash log) runs.
        rustgis_data::incident::install();
        // A QGIS expression a note quotes cut short is redacted whole first, so a login it holds
        // can't be cut past the redactor (`rustgis_map::qgis::quoted_expression`).
        rustgis_map::qgis::set_redactor(|text| Session::redacted(text).into_string());
        // The engine's tests never add Shapefile indexes to the user's cache (#1230).
        #[cfg(all(test, not(target_arch = "wasm32")))]
        rustgis_data::source::shp::use_temporary_index_dir();
        // Unpacked zips an ended RustGIS left behind go off the window's thread; a running one's
        // stay, and if the OS refuses the thread the next unpack sweeps instead.
        #[cfg(not(target_arch = "wasm32"))]
        {
            static UNPACK_CLEANED: std::sync::Once = std::sync::Once::new();
            UNPACK_CLEANED.call_once(|| {
                let _ = std::thread::Builder::new().name("zip-shp-cleanup".into()).spawn(rustgis_data::source::shp::cleanup_abandoned);
            });
        }
        // Trusted native startup publishes tool schemas before restricted metadata consumers run.
        #[cfg(feature = "geolibre")]
        rustgis_geolibre::register();
        rustgis_plugins::tools::register();
        let _ = rustgis_analysis::external_tools();
        // FlatGeobuf and GeoParquet by their web address are read through the tile fetchers, and
        // cloud-optimised GeoTIFFs' overviews for raster layers read in place.
        render::rustgis_tiles::remote::install();
        map::raster::set_in_place_reader(render::rustgis_tiles::cog::raster::overview);
        // A scan fitted to control points is warped again as its project opens.
        cmd::imagery::register_georef();
        // A large tiled GeoTIFF on this computer is read in place too, on the desktop (#2761).
        #[cfg(not(target_arch = "wasm32"))]
        map::raster::set_tiled_probe(crate::cmd::raster::tiled_in_place);
        rustgis_data::diagnostics::set_clock(|| {
            web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
        });
        let label_notices = project.take_read_notices(&crate::project::ALL_PARTS);
        let open_layout = project.saved_open_layout();
        let mut session = Session {
            project,
            new_map_basemap: None,
            new_map_paper: None,
            new_map_view: (None, None),
            basemap_choices: 0,
            path: None,
            log: project_log::SessionLog::default(),
            landed_open_inputs: Vec::new(),
            open_reads: std::collections::BTreeMap::new(),
            left_open_reads: Vec::new(),
            open_read_seen: std::collections::BTreeMap::new(),
            opened_package: None,
            file_identity: 0,
            state: 0,
            states: 0,
            saved: Some(0),
            unsaved_marks: 0,
            sources: sources::Sources::default(),
            extensions: extensions::State::default(),
            connections: connections::Connections::default(),
            s3_bindings: std::collections::BTreeMap::new(),
            s3_pending: Vec::new(),
            database_logins: connections::DatabaseLogins::default(),
            web_logins: service_logins::SessionLogins::new(),
            raster_defaults: rustgis_map::RasterDefaults::default(),
            raster_defaults_chosen: 0,
            layout_favourite: serde_json::Value::String("classic".into()),
            layout_arrangements: serde_json::Map::new(),
            relief_presets: serde_json::Map::new(),
            relief_presets_unread: serde_json::Map::new(),
            registry: Registry { commands: cmd::all() },
            revision: 1,
            selection_intent: 0,
            selection_sequence: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            selection_admission: None,
            #[cfg(not(target_arch = "wasm32"))]
            geolens_map_published: std::collections::HashMap::new(),
            #[cfg(not(target_arch = "wasm32"))]
            geolens_map_sent: std::collections::HashMap::new(),
            #[cfg(not(target_arch = "wasm32"))]
            geolens_datasets_published: std::collections::HashMap::new(),
            similar_selected: (0, 0),
            opened: 0,
            exchange: None,
            tool: Tool::Explore,
            active_layer: None,
            condition_table: None,
            layer_selection: Vec::new(),
            layer_selection_of: None,
            view_size: (1200.0, 720.0),
            style_view: None,
            in_place_wait: true,
            picked_file_text: false,
            in_place_retried: false,
            on_window_thread: false,
            live_view: false,
            notices: Vec::new(),
            loss_notices: Vec::new(),
            loss_notice_overflow: Vec::new(),
            bundled_roots_said: false,
            diagnostics: rustgis_data::diagnostics::History::default(),
            notices_given: 0,
            held_notices: None,
            offering: None,
            losses_given: Vec::new(),
            beyond_said: None,
            crs_notes_said: Vec::new(),
            grid_needs: Vec::new(),
            crs_used_elsewhere: Vec::new(),
            element_checks: Default::default(),
            crs_converted_elsewhere: Vec::new(),
            grid_approximated: Vec::new(),
            grid_again: Vec::new(),
            grid_notes_checked: None,
            frame_notes_owed: false,
            unplaced_checked: Default::default(),
            grid_generation: rustgis_data::raster::crs::grid_generation(),
            reliefs_landing: Default::default(),
            reliefs_said_now: Default::default(),
            grid_downloads_said: Default::default(),
            grid_turns: 0,
            grid_news_seen: crate::grids::news_told(),
            // From the run's start: the transformers are the process's, so one this session uses
            // may have failed before it began.
            rebuild_failures_seen: (0, 0),
            offers_grid_downloads: false,
            cog_headers_seen: 0,
            terrain_blocks_checked: Default::default(),
            terrain_blocks_opening: Default::default(),
            table_layer: None,
            table_standalone: None,
            clipboard: None,
            copied_text: None,
            layer_clipboard: None,
            symbology_clipboard: None,
            keep_tool: false,
            active_layout: open_layout,
            policy: Default::default(),
            document_assets: Default::default(),
            browse_origins: Default::default(),
            browse_response: None,
            trusted_tasks: Default::default(),
            task_running: false,
            #[cfg(any(test, feature = "declaration-check"))]
            declaration_broken: None,
            trusted_models: Default::default(),
            model_run: None,
            project_starts: 0,
            trusted_notebooks: Default::default(),
            notebook_running: false,
            steps_running: 0,
            history_from_file: 0,
            active_report: None,
            active_presentation: None,
            active_notebook: None,
            constructions: Default::default(),
            edit_counts: std::collections::HashMap::new(),
            topology_errors: Vec::new(),
            measurements: Vec::new(),
            auto_cache: false,
            auto_cache_offs: 0,
            point_scale: None,
            packages_folder: None,
            #[cfg(not(target_arch = "wasm32"))]
            packages_chosen: std::collections::HashMap::new(),
            #[cfg(not(target_arch = "wasm32"))]
            packages_said: std::collections::HashSet::new(),
            #[cfg(not(target_arch = "wasm32"))]
            leaves_left_behind: false,
            postgis: None,
            #[cfg(not(target_arch = "wasm32"))]
            postgis_server_id: None,
            #[cfg(not(target_arch = "wasm32"))]
            live_postgis: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
            saved_over: Vec::new(),
            undo: Vec::new(),
            undo_height: 0,
            redo: Vec::new(),
            undo_memory: undo_memory::Budget::default(),
            kept_read: cmd::kept_read::KeptRead::default(),
            geometry_checks: attention::geometry::GeometryChecks::default(),
            rooms: Vec::new(),
            merge: None,
            merged: None,
            put_aside: None,
            depth: 0,
            slid_layers: Default::default(),
            first_layer_maps: None,
            diagnostic_source: None,
            run: None,
            runs: 0,
            landing: None,
            on_run: None,
            #[cfg(not(target_arch = "wasm32"))]
            on_journal: None,
            #[cfg(not(target_arch = "wasm32"))]
            capture_recovery_file: false,
            #[cfg(not(target_arch = "wasm32"))]
            recovery_file: None,
            #[cfg(not(target_arch = "wasm32"))]
            journal_group: 0,
            #[cfg(not(target_arch = "wasm32"))]
            journal_replay: None,
            #[cfg(not(target_arch = "wasm32"))]
            journal_command_caller: None,
            restorable: 0,
            user_steps: 0,
            database_saves: Vec::new(),
            restores: 0,
            archive_restores: 0,
            restored_checkpoint: None,
            layers_at_start: Vec::new(),
            #[cfg(test)]
            restore_budget: None,
            published_syncs: Vec::new(),
            actor: None,
            back: Vec::new(),
            forward: Vec::new(),
            last_camera: None,
            history_projection: String::new(),
            pending: Vec::new(),
            next_pending: 0,
            #[cfg(feature = "geolibre")]
            started: Vec::new(),
            #[cfg(feature = "geolibre")]
            staged_geolibre_files: Vec::new(),
            plugin_runs: Vec::new(),
            plugin_panels: std::collections::BTreeMap::new(),
            panels_to_refresh: std::collections::BTreeSet::new(),
            plugin_watch: Default::default(),
            work: ProjectWork::default(),
            url_requests: Vec::new(),
            window_view: None,
            file_outputs: Vec::new(),
            #[cfg(test)]
            queue_gp_files: false,
            #[cfg(test)]
            download_cap: None,
            #[cfg(any(test, all(feature = "testing", debug_assertions)))]
            geolibre_runs_left: false,
            request_only: false,
            attempt: Default::default(),
            shared_steps: StepTally::default(),
            leave_downloads: false,
            cubes_with_callbacks: cfg!(target_arch = "wasm32"),
            vector_area_off_frame: false,
            received: None,
            saved_secrets_opted_in: false,
            plugin_retries: Vec::new(),
            url_waits: cmd::plugins::fetch::UrlWaits::default(),
            next_request: 0,
            last_url_requests: None,
            call_requests: None,
            call_summaries: Vec::new(),
            call_geolibre_runs: Vec::new(),
            call_plugin_command: None,
            call_geolibre_baseline: None,
            rerun_landed: Vec::new(),
            rerun_told: Vec::new(),
            rerun_said: Vec::new(),
            said_once: None,
            rerun_requests: Vec::new(),
            retry_tries: 0,
            retry_run: 0,
            quiet_failure: false,
            long_runs: None,
            zarr_off_frame: false,
            zarr_seen: 0,
            #[cfg(not(target_arch = "wasm32"))]
            zarr_reads: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            deferred_databases: None,
            #[cfg(not(target_arch = "wasm32"))]
            opening_databases: Vec::new(),
            #[cfg(not(target_arch = "wasm32"))]
            missed_opens: Default::default(),
            read_ahead: None,
            #[cfg(not(target_arch = "wasm32"))]
            statistics_window_thread: None,
            #[cfg(not(target_arch = "wasm32"))]
            tools_ahead: None,
            #[cfg(not(target_arch = "wasm32"))]
            copied_rows: Vec::new(),
            #[cfg(not(target_arch = "wasm32"))]
            row_hashes: Vec::new(),
            #[cfg(not(target_arch = "wasm32"))]
            files_ahead: None,
            #[cfg(not(target_arch = "wasm32"))]
            grids_ahead: None,
            #[cfg(not(target_arch = "wasm32"))]
            geocodes_ahead: None,
            #[cfg(not(target_arch = "wasm32"))]
            searches_ahead: None,
            #[cfg(not(target_arch = "wasm32"))]
            zones_ahead: None,
            #[cfg(not(target_arch = "wasm32"))]
            points_ahead: None,
            #[cfg(not(target_arch = "wasm32"))]
            models_ahead: None,
            #[cfg(not(target_arch = "wasm32"))]
            sql_ahead: std::collections::VecDeque::new(),
            requests_into: None,
            #[cfg(not(target_arch = "wasm32"))]
            import_opened: None,
            #[cfg(not(target_arch = "wasm32"))]
            import_scanned: None,
            #[cfg(test)]
            tools_taken: 0,
            #[cfg(test)]
            zones_taken: 0,
            stoppable: false,
            _network_cache_purge: NetworkCachePurgeGuard,
        };
        for notice in label_notices {
            session.say_read(notice);
        }
        session.say_unread_styles();
        // A project opened: its layers keep new ids above those field packages hold.
        session.keep_field_floors();
        // A project saves a join, not its columns: here before anything reads the layers (#4161).
        session.refresh_joins();
        session
    }

    /// Keeps a query's result the app ran off the frame, for `layer.addSql {"ran": id}`, with the
    /// query and database it came from: the command takes it only for that same query, so the
    /// layer's saved query is the one that made it. A few at a time: past that many, the oldest
    /// are forgotten.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn sql_ran(&mut self, sql: &str, database: Option<&str>, out: rustgis_data::source::duckdb::Output) -> u64 {
        self.next_pending = self.next_pending.wrapping_add(1);
        if self.work.sql_results.len() >= 8 {
            self.work.sql_results.remove(0);
        }
        let database = database.and_then(|d| cmd::layer::database_param(&serde_json::json!({"database": d}))).map(|d| d.label());
        self.work.sql_results.push((self.next_pending, sql.to_string(), database, out));
        self.next_pending
    }

    /// Starts a data download for this project (the front end fetches it): its id, for
    /// [`Session::download_landed`].
    pub fn download_started(&mut self) -> u64 {
        self.next_pending = self.next_pending.wrapping_add(1);
        // A few at a time: past that many, the oldest are forgotten.
        if self.work.downloading.len() >= 64 {
            let retired = self.work.downloading.remove(0);
            self.retire_download_claim(retired, "this download was retired because 64 downloads were already pending");
            self.notify("1 pending download was retired because 64 downloads were already pending", true);
        }
        self.work.downloading.push(self.next_pending);
        self.next_pending
    }

    /// Hands over a download's bytes, for `layer.addDownload {"id"}`; `false` when it was dropped
    /// (another project was opened meanwhile).
    pub fn download_landed(&mut self, id: u64, bytes: Vec<u8>) -> bool {
        let landed = self.landed(id);
        if landed {
            self.work.downloaded.push((id, bytes.into()));
        }
        landed
    }

    /// Says where a download under way connected (`cache::Fetched::origin`), before its bytes are
    /// handed over: a GeoLibre project downloaded so is read within that reach
    /// (`layer.addDownload`), and one handed over without it reaches only the internet.
    pub fn download_read_at(&mut self, id: u64, reach: render::rustgis_tiles::address::Reach) {
        if !self.work.downloading.contains(&id) {
            return;
        }
        // As many as downloads under way can be: past that, the oldest are forgotten.
        if self.work.downloaded_reach.len() >= 64 {
            self.work.downloaded_reach.remove(0);
        }
        self.work.downloaded_reach.push((id, reach));
    }

    /// Hands over a decoded vector area or a service layer's joined feature pages for
    /// `layer.addDownload {"id"}`, as [`Session::download_landed`] does for bytes.
    pub fn download_landed_read(&mut self, id: u64, dataset: rustgis_data::Dataset, report: rustgis_data::ReadReport) -> bool {
        let landed = self.landed(id);
        if landed {
            self.work.landed_reads.push((id, Box::new((dataset, report))));
        }
        landed
    }

    /// Hands over a window of a cloud-optimised GeoTIFF read off the frame
    /// ([`cmd::layer::read_cog_window`]), for `layer.addDownload {"id"}` as
    /// [`Session::download_landed`] does.
    pub fn download_landed_window(&mut self, id: u64, window: cmd::layer::CogWindow) -> bool {
        let landed = self.landed(id);
        if landed {
            self.work.landed_windows.push((id, window));
        }
        landed
    }

    /// Hands over downloaded bytes and their read from the worker to `layer.addDownload {"id"}`.
    /// The name and parameters describe the worker's read. An open source can share the bytes.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn download_landed_page(
        &mut self,
        id: u64,
        bytes: impl Into<std::sync::Arc<Vec<u8>>>,
        name: String,
        params: &serde_json::Value,
        page: cmd::raster::DownloadRead,
    ) -> bool {
        let landed = self.landed(id);
        if landed {
            self.work.downloaded.push((id, bytes.into()));
            self.work.landed_pages.push((id, cmd::raster::PreparedDownload::new(name, params, page)));
        }
        landed
    }

    /// Takes a download off those under way: `false` when it isn't one of them (another project
    /// was opened meanwhile).
    fn landed(&mut self, id: u64) -> bool {
        if self.download_owner(id).is_err() {
            return false;
        }
        let pending = self.download_is_pending(id);
        if let Err(e) = self.download_continues(id) {
            if pending {
                self.notify(e, true);
            }
            return false;
        }
        let Some(i) = self.work.downloading.iter().position(|d| *d == id) else { return false };
        self.work.downloading.remove(i);
        true
    }

    /// Whether a download is still under way for this project: `false` once another project was
    /// opened.
    pub fn download_under_way(&self, id: u64) -> bool {
        self.work.downloading.contains(&id)
    }

    /// Forgets a download that failed.
    pub fn download_failed(&mut self, id: u64) {
        if self.download_owner(id).is_err() {
            return;
        }
        self.retire_download_claim(id, "this download failed before it completed");
        self.work.downloading.retain(|d| *d != id);
    }

    /// Forgets a download the front end opens itself (a project by its address), saying whether
    /// it still belongs to this project: `false` when another project was opened meanwhile.
    pub fn download_done(&mut self, id: u64) -> bool {
        if self.download_owner(id).is_err() {
            return false;
        }
        let current = self.work.downloading.contains(&id);
        self.forget_download_claim(id);
        self.work.downloading.retain(|d| *d != id);
        current
    }

    /// The MBTiles files the project's layers read.
    #[cfg(not(target_arch = "wasm32"))]
    fn mbtiles_files(&self) -> impl Iterator<Item = &str> {
        self.project
            .maps
            .iter()
            .flat_map(|m| &m.tiles)
            .filter(|t| t.kind == rustgis_map::TileKind::MbTiles)
            .filter_map(|t| t.archive_file())
    }

    /// Tests in other crates: `cube.reduce` and `cube.trend` on a STAC collection, left to the app,
    /// run with callbacks as in the browser (#3883). Only in a test build.
    #[cfg(any(test, all(feature = "testing", debug_assertions)))]
    #[doc(hidden)]
    pub fn set_cubes_with_callbacks(&mut self, on: bool) {
        self.cubes_with_callbacks = on;
    }

    /// Tests in other crates: GeoLibre runs are left to the app's runner, as in the web app
    /// (#3890). Only in a test build.
    #[cfg(any(test, all(feature = "testing", debug_assertions)))]
    #[doc(hidden)]
    pub fn set_geolibre_runs_left(&mut self, on: bool) {
        self.geolibre_runs_left = on;
    }

    /// Runs a command as [`Session::run`] does, except that the downloads `layer.addUrl` would
    /// wait for (on the desktop) are left to the front end, as in the browser: the app runs the
    /// commands of plugins this way, so a plugin adding data by address doesn't freeze it. The
    /// Headless callers can let commands wait and see what was added. An attached app also
    /// defers vector area reads made directly on its session, including by the assistant.
    pub fn run_leaving_downloads(&mut self, id: &str, params: &serde_json::Value) -> CmdResult {
        self.with_deferred_downloads(|s| s.run(id, params))
    }

    /// [`Session::run_leaving_downloads`], its error kept with what is known of it as
    /// [`Session::run_detailed`] keeps it: for a plugin's command the window runs.
    pub fn run_detailed_leaving_downloads(&mut self, id: &str, params: &serde_json::Value) -> RunResult {
        self.with_deferred_downloads(|s| s.run_detailed(id, params))
    }

    /// Restores the caller's download mode after a UI plugin invocation, including a failed one.
    pub(crate) fn with_deferred_downloads<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        let was = std::mem::replace(&mut self.leave_downloads, true);
        let r = f(self);
        self.leave_downloads = was;
        r
    }

    /// Whether the files commands make reach the user as downloads: the browser has no filesystem
    /// to write a path in, so a tool's file output and a command's file (an export, a save, a
    /// package, a share) queue their bytes for the front end ([`Session::take_gp_files`]).
    pub(crate) fn downloads_files(&self) -> bool {
        #[cfg(test)]
        if self.queue_gp_files {
            return true;
        }
        self.offering.is_some() || cfg!(target_arch = "wasm32")
    }

    /// For a front end whose button saves by downloading: until it is set back, a command that
    /// takes a path queues its file ([`Session::take_gp_files`]) as a browser's script does, held
    /// to `most` bytes ([`cmd::exports::NO_DOWNLOAD_LIMIT`] for no limit but memory). It leaves saying that the file was
    /// offered to the front end. Gives what was set before.
    pub fn offer_files(&mut self, most: Option<usize>) -> Option<usize> {
        std::mem::replace(&mut self.offering, most)
    }

    /// Whether the front end says itself that a file was offered ([`Session::offer_files`]).
    pub(crate) fn offers_files(&self) -> bool {
        self.offering.is_some()
    }

    /// The most bytes the files waiting for download may hold in all.
    pub(crate) fn download_cap(&self) -> usize {
        #[cfg(test)]
        if let Some(cap) = self.download_cap {
            return cap;
        }
        self.offering.unwrap_or(cmd::exports::MAX_DOWNLOAD_BYTES)
    }

    /// Where files are downloaded, the room for one more; `None` where they are written. Refused
    /// when no more can wait, before any of it is made.
    pub(crate) fn download_room(&self) -> Result<Option<cmd::exports::Room>, String> {
        if !self.downloads_files() {
            return Ok(None);
        }
        let waiting = self.waiting_download_bytes();
        // No limit stays none whatever waits.
        let cap = self.download_cap();
        let bytes = if cap == cmd::exports::NO_DOWNLOAD_LIMIT { cap } else { cap.saturating_sub(waiting) };
        if self.waiting_download_count() >= cmd::exports::MAX_DOWNLOADS || bytes == 0 {
            return Err(cmd::gp::queue_full(self.download_cap()));
        }
        Ok(Some(cmd::exports::Room { bytes, waiting }))
    }

    /// The files waiting for download: this project's, and those of a project a command replaced,
    /// kept until the command ends in case it gives that project back.
    fn waiting_downloads(&self) -> impl Iterator<Item = &cmd::gp::PendingFile> {
        self.file_outputs.iter().chain(self.put_aside.iter().flat_map(|aside| aside.file_outputs.iter()))
    }

    /// How many files wait for download, those put aside with a replaced project included.
    pub(crate) fn waiting_download_count(&self) -> usize {
        self.waiting_downloads().count()
    }

    /// The bytes the files waiting for download hold, those put aside included.
    pub(crate) fn waiting_download_bytes(&self) -> usize {
        self.waiting_downloads().filter_map(|f| f.bytes.as_ref()).map(|bytes| bytes.capacity()).sum()
    }

    /// Whether pending download `id` is a command's file, as an export's is: no geoprocessing run
    /// records it.
    pub fn is_export_file(&self, id: u64) -> bool {
        self.file_outputs.iter().any(|file| file.id == id && file.is_export())
    }

    /// Says which queued downloads among `files` are dropped, and `why`: the commands' files in one
    /// notice (the desktop would have written them by now), the tools' file outputs in
    /// another (a run is recorded only once its file is delivered, so these go unrecorded).
    fn say_dropped_downloads<'a>(&mut self, files: impl IntoIterator<Item = &'a cmd::gp::PendingFile>, why: &str) {
        let (exports, tools): (Vec<_>, Vec<_>) = files.into_iter().partition(|file| file.is_export());
        let names = |files: Vec<&cmd::gp::PendingFile>| files.iter().map(|file| file.file_name.clone()).collect::<Vec<_>>();
        let (exports, tools) = (names(exports), names(tools));
        if !exports.is_empty() {
            self.notify(format!("{} file(s) not downloaded, {why}: {}", exports.len(), listed(&exports)), true);
        }
        if !tools.is_empty() {
            self.notify(
                format!(
                    "{} tool output file(s) not downloaded, {why}, so their runs aren't in the geoprocessing history: {}",
                    tools.len(),
                    listed(&tools)
                ),
                true,
            );
        }
    }

    /// Takes tool and export files awaiting download. Metadata stays until `gp.fileDelivered`
    /// acknowledges delivery, so producing bytes alone never records a successful run. Another
    /// caller's queued files stay untouched until their owner or the native host takes them.
    pub fn take_gp_files(&mut self) -> Vec<(u64, String, std::sync::Arc<Vec<u8>>)> {
        let mut live = Vec::new();
        let mut refused: Vec<(String, Vec<String>)> = Vec::new();
        for mut file in std::mem::take(&mut self.file_outputs) {
            if self.check_delivery_owner(&file.continuation).is_err() {
                self.file_outputs.push(file);
                continue;
            }
            if let Err(e) = self.check_export_delivery(&file.continuation) {
                if let Some(report) = &mut self.model_run {
                    report.file_delivered(file.id, Some(&e));
                }
                // Redact before clipping: a partial credential must never become display text.
                let clean = Self::redacted(&file.file_name);
                let mut name: String = clean.as_str().chars().take(80).collect();
                if clean.as_str().chars().nth(80).is_some() {
                    name.push('…');
                }
                let name = format!("{name:?}");
                if let Some((_, names)) = refused.iter_mut().find(|(reason, _)| reason == &e) {
                    names.push(name);
                } else {
                    refused.push((e, vec![name]));
                }
                continue;
            }
            if let Some(bytes) = file.bytes.take() {
                live.push((file.id, file.file_name.clone(), bytes));
            }
            self.file_outputs.push(file);
        }
        for (reason, names) in refused {
            let count = names.len();
            let names = names.join(", ");
            self.notify(format!("{count} pending file export(s) could not be completed ({names}): {reason}"), true);
        }
        live
    }

    /// Whether background work still belongs to this project.
    pub fn download_is_pending(&self, id: u64) -> bool {
        self.work.downloading.contains(&id)
    }

    pub fn map(&self) -> &Map {
        self.project.map()
    }

    /// Counts explicit basemap commands, including those issued directly to the session.
    pub fn basemap_choices(&self) -> u64 {
        self.basemap_choices
    }

    pub fn map_mut(&mut self) -> &mut Map {
        self.project.map_mut()
    }

    /// Drops what is kept only to draw again sooner, for a system short of memory (a phone says
    /// so): the tile and drawing caches ([`render::release_memory`]), the drawing copies of the
    /// layers switched off, their merged features too, also where a snapshot shares them, and the
    /// merged features Undo, Redo and checkpoints hold that no layer shown shares. Each is made or
    /// fetched again when next wanted; layers, results and Undo history are kept.
    pub fn release_memory(&mut self) {
        crate::render::release_memory();
        for layer in self.project.maps.iter_mut().flat_map(|map| &mut map.layers).filter(|layer| !layer.visible) {
            layer.release_merged();
            layer.clear_cache();
        }
        let shown: Vec<&rustgis_map::Layer> = self.project.maps.iter().flat_map(|map| &map.layers).filter(|layer| layer.visible).collect();
        let steps = self.undo.iter_mut().chain(self.redo.iter_mut()).map(|step| &mut step.0);
        for project in steps.chain(self.undo_memory.checkpoints.iter_mut().map(|c| &mut c.project)) {
            for layer in project.maps.iter_mut().flat_map(|map| &mut map.layers) {
                if !shown.iter().any(|live| live.shares_merged_with(layer)) {
                    layer.release_merged();
                }
            }
        }
    }

    /// Whether a Zarr layer on the active map that follows the time slider is waiting for its
    /// step to be read off the frame ([`Session::zarr_off_frame`]): playing holds its next step.
    pub fn zarr_waiting(&self) -> bool {
        self.zarr_off_frame && cmd::zarr::waiting(self)
    }

    /// Shows the Zarr steps read off the frame ([`Session::zarr_off_frame`]) once they land: the
    /// app asks each frame. Named scopes leave the completion for its native owner. True when
    /// one landed, so the map draws again.
    pub fn follow_time_landed(&mut self) -> bool {
        if !self.policy_ingress_idle() || !cmd::zarr::landed_since(&mut self.zarr_seen) {
            return false;
        }
        cmd::zarr::follow_time(self);
        true
    }

    /// Moves the map to the view of a style added with `"view": true` once the style has loaded,
    /// or to an archive's bounds once its header is read (the UI asks each frame). True when the
    /// map moved.
    pub fn follow_style_view(&mut self) -> bool {
        cmd::tiles::follow_style_view(self, web_time::Duration::ZERO)
    }

    /// Runs command `id` as a part of the one running now (a command made of others): its
    /// changes are in that command's one undo step, not a step of their own. A part that fails
    /// (or panics) is undone by its own `run`, which restores what it started from; the parts
    /// before it stay until the command made of them fails too, whose `run` restores the project
    /// as the whole command found it. The stacks are put back on every return.
    pub(crate) fn run_part(&mut self, id: &str, params: &Value) -> CmdResult {
        let (undo, redo) = (std::mem::take(&mut self.undo), std::mem::take(&mut self.redo));
        let height = self.undo_height;
        let res = self.run(id, params);
        (self.undo, self.redo, self.undo_height) = (undo, redo, height);
        res
    }

    /// Runs a command by id. Mutating commands snapshot the project for undo; an error or a
    /// panic restores it. A command run by itself (not as a part of another) that changes the
    /// project, or reaches a file or a service, goes into the session's log (#797).
    pub fn run(&mut self, id: &str, params: &Value) -> CmdResult {
        // Before the policy plan or the journal makes a copy of inline document text.
        if id == crate::cmd::arcgis_pro::ID
            && let Err(error) = crate::cmd::arcgis_pro::check_size(params)
        {
            if self.depth == 0 {
                self.merge = None;
            }
            return Err(error);
        }
        self.command_epilogue(id, params, |s| {
            let native_maintenance = s.depth == 0 && s.policy_ingress_idle();
            // Before every command, a script's or task's too: one before it in the same script may
            // have changed a map's projection.
            s.note_shown_systems();
            let result = s.run_command(id, params);
            // A command may change a map's projection, or add layers to it.
            if s.depth == 0 {
                s.note_shown_systems();
                if !ui_owns_cjk_scan_notice()
                    && let Some(summary) = take_cjk_scan_summary_for_session()
                    && let Some(msg) = summary.notice()
                {
                    s.notify(msg, false);
                }
            }
            // Native sessions without a drawing loop recover their own failed overviews.
            // Named callers and sealed completions do not initiate unrelated maintenance.
            if native_maintenance && s.read_in_place_again() {
                s.attempt.disturbed = true;
                let settled = s.wait_in_place_reads();
                return result.and_then(|value| settled.map(|()| value));
            }
            result
        })
    }

    /// Background inputs must reach the journal even when the user turned the audit log off.
    pub fn capture_project_inputs(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        if self.on_journal.is_some() {
            return true;
        }
        self.log.on()
    }

    /// Shared command bookkeeping for ordinary dispatch and execution of an already pinned retry.
    /// Trims history once after both the command and its maintenance have recorded their steps.
    pub(crate) fn command_epilogue(&mut self, id: &str, params: &Value, run: impl FnOnce(&mut Self) -> CmdResult) -> CmdResult {
        let outermost = self.depth == 0;
        #[cfg(not(target_arch = "wasm32"))]
        let journal = outermost
            .then(|| {
                self.journal_command_caller = None;
                journal::Before::capture(self, id, params)
            })
            .flatten();
        #[cfg(not(target_arch = "wasm32"))]
        let journal_inputs = journal.is_some() || self.journal_replay.as_ref().is_some_and(|check| check.inputs.is_some());
        #[cfg(target_arch = "wasm32")]
        let journal_inputs = false;
        let _inputs = (outermost && (self.log.on() || journal_inputs)).then(rustgis_data::provenance::Capture::start);
        let _diagnostic_scope = self.requests_into.as_ref().map_or_else(|| self.diagnostics.enter(), |c| c.enter());
        let source = self.registry.get(id).map(|spec| spec.id).or_else(|| id.starts_with(rustgis_plugins::PREFIX).then_some("Plugin"));
        // Restored on every path, including panics outside `guarded`, so a later notice is not
        // attributed to an aborted command. Mirrors the capture scope's restore-on-drop.
        let previous = std::mem::replace(&mut self.diagnostic_source, source);
        // A run of its own for a top-level command: its messages are grouped by it, and the pane can
        // undo back to before it.
        let previous_run = outermost.then(|| {
            let tool = self.run_tool(id, params);
            self.runs = self.runs.wrapping_add(1);
            let run = rustgis_data::diagnostics::Run {
                id: self.runs,
                // The registered command's own id, never the text asked for: an unknown one could
                // hold anything, a login included.
                command: source.unwrap_or("unknown command").to_string(),
                before: self.state,
                after: None,
                target: run_target(params).or_else(|| tool.as_ref().and_then(|(_, inner)| self.tool_run_target(inner))),
                tool: tool.map(|(name, _)| name),
            };
            let previous = self.run.replace(run);
            if let Some(on_run) = self.on_run.as_mut() {
                on_run(self.run.as_ref());
            }
            previous
        });
        let history_deferred = std::mem::replace(&mut self.undo_memory.deferred, true);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let notice_mark = self.notice_mark();
            if self.depth > 0 {
                return run(self);
            }
            // Undo and redo are logged with the step they take back or bring back.
            let step = match id {
                "edit.undo" => self.undo_label(),
                "edit.redo" => self.redo_label(),
                _ => None,
            };
            // A nudge replaces the last position in the log. Files dropped together
            // share one Undo step too, but replay needs every path and its own inputs.
            let joins = self.merge.is_some() && self.merge == self.merged && !self.undo.is_empty();
            self.beyond_said = Some(false);
            let (at, start) = (project_log::now_ms(), web_time::Instant::now());
            #[cfg(not(target_arch = "wasm32"))]
            let files_before: Vec<String> = self.mbtiles_files().map(str::to_string).collect();
            let history_before = self.history_position();
            let kept_before = self.undo.len() + self.redo.len();
            let restores = self.restores;
            // What frames drew since the last command isn't this command's conversion.
            let _ = rustgis_data::raster::crs::take_converted();
            self.crs_converted_elsewhere.clear();
            let res = self.with_unread_bools(source, run);
            let mut converted = rustgis_data::raster::crs::take_approximated();
            converted.append(&mut self.crs_converted_elsewhere);
            self.beyond_said = None;
            // Whichever command took its last layer away (removed, undone, the project closed):
            // the file can now be moved or replaced, so what was read of it is forgotten too.
            #[cfg(not(target_arch = "wasm32"))]
            {
                let files: Vec<&str> = self.mbtiles_files().collect();
                for gone in files_before.iter().filter(|f| !files.contains(&f.as_str())) {
                    render::rustgis_tiles::cache::forget(gone);
                }
                render::rustgis_tiles::mbtiles::close_unused(files.into_iter());
                self.sync_live_postgis();
            }
            // Pixels the command read in place (a project, an import) say what they lost.
            if res.is_ok() {
                cmd::terrain_blocks::after_command(self, id);
            }
            self.notice_landed_pixels();
            // Restored steps move neither state number, even when a view or a refused
            // command reclaims them. Their larger stack still needs to fit the budget.
            let history_grew = self.undo.len() + self.redo.len() > kept_before;
            if !history_deferred && (history_grew || (res.is_ok() && self.history_position() != history_before)) {
                self.trim_undo_memory();
            }
            // Reads kept of layers since removed, replaced or loaded go before what is held is counted.
            self.kept_read.retain_layers(&self.project);
            // Check results are of the project they were made in: another one opened lets them go.
            self.geometry_checks.follow(self.opened);
            // What the session holds now, for the limits that plan for what is left (#2431).
            self.undo_memory.publish(&self.project, &self.undo, &self.redo, self.state);
            // Then the reads kept that would lower what the next job plans for, against what is held now.
            self.kept_read.make_way(|_, _| false);
            // And the coordinate systems that needed a missing datum grid, after every command:
            // those said before again when its data went through them, not when it only drew.
            if self.converts_data(id) {
                self.note_grid_conversions(&converted);
            }
            self.say_grid_notes();
            self.say_unplaced();
            self.say_public_only_full();
            // A plugin's command waiting for its fetches answers `pending` and runs again when they
            // land: logged then, once. (Another command's `pending`, a download the web app makes, is
            // logged as it is asked for: nothing runs it again.)
            let pending = id.starts_with(rustgis_plugins::PREFIX)
                && res.as_ref().is_ok_and(|v| v.get("pending").and_then(Value::as_bool) == Some(true));
            // With logging off, only its own switching and clearing go in: nothing else is clipped
            // or redacted for nothing.
            let wanted = self.log.on() || matches!(id, "project.logCommands" | "project.clearLog");
            // Undo and redo go in when they take a step back or bring one back: pressed with nothing
            // to undo, they change nothing, and each press would be an entry.
            let stepped = !matches!(id, "edit.undo" | "edit.redo") || res.is_ok();
            if !pending && wanted && stepped {
                // Outside `guarded`'s catch: logging is best-effort, so a panic in it leaves the
                // command's result as it was, without an entry, and says so in the app's log.
                let logged = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    if project_log::is_logged(self, id, params) {
                        // The step's label isn't a parameter: the command, run again, takes none.
                        let (params, partial) = match step {
                            Some(label) => (serde_json::json!({"step": label}), false),
                            None => project_log::kept_and_partial(params),
                        };
                        let project = (project_log::kept_name(&self.title()), self.opened);
                        let mut e = project_log::entry(project, id, params, partial, &res, at, start.elapsed());
                        e.restored = self.restores != restores;
                        let joined = joins && res.is_ok();
                        let add = id == "layer.addData";
                        e.history = match id {
                            "edit.undo" => Some(project_log::LogHistory::Move(history_before.0)),
                            "edit.redo" => Some(project_log::LogHistory::Move(self.state)),
                            "layer.addData" if joined && self.state != history_before.0 => {
                                Some(project_log::LogHistory::JoinedFile { before: history_before.0, after: self.state })
                            }
                            _ if self.state != history_before.0 => Some(project_log::LogHistory::Edit),
                            _ => None,
                        };
                        self.log_entry(e, joined && !add);
                    }
                }));
                if logged.is_err() {
                    log::warn!("the session log has no entry for {id}: writing it failed unexpectedly");
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(journal) = journal {
                journal.record(self, id, params, &res);
            }
            // A refused command is said once, without secrets, as the front ends show it.
            if let Err(error) = &res {
                let text = Session::redacted(error);
                if !self.notices_since(notice_mark).iter().any(|notice| notice.error && notice.text == text.as_str()) {
                    self.notify_redacted(text, true);
                }
            }
            res
        }));
        self.diagnostic_source = previous;
        if let Some(run) = previous_run {
            // Undo makes no step of its own: it moves back one, so "before" it isn't a step to take
            // back. Redo's step is its own, and undoing it returns to before it.
            if let Some(ended) = self.run.as_ref().filter(|_| id != "edit.undo") {
                self.diagnostics.finish_run(ended.id, self.state);
            }
            self.run = run;
            if let Some(on_run) = self.on_run.as_mut() {
                on_run(None);
            }
        }
        self.undo_memory.deferred = history_deferred;
        // Every top-level invocation consumes its key, even a refusal or panic before guarded.
        if outermost {
            self.merge = None;
            self.beyond_said = None;
        }
        // Taken on every top-level return, a panic's too, so it never reaches the next command.
        #[cfg(any(test, feature = "declaration-check"))]
        let broken = outermost.then(|| self.declaration_broken.take()).flatten();
        match result {
            Ok(result) => {
                #[cfg(any(test, feature = "declaration-check"))]
                assert!(broken.is_none(), "{}", broken.unwrap_or_default());
                result
            }
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    /// Cleans every returned error, including early refusal and plugin paths.
    fn run_command(&mut self, id: &str, params: &Value) -> CmdResult {
        self.run_command_inner(id, params).map_err(|e| durable::generated_text(&e))
    }

    fn run_command_inner(&mut self, id: &str, params: &Value) -> CmdResult {
        // The merge key asked for ([`Session::merge_undo`]) goes to this command if it runs, and is
        // gone if it's refused first, so it can't merge a later command into the last step.
        let merge = if self.depth == 0 { self.merge.take() } else { None };
        // A style that loaded since: its view first, so the command sees where the map is.
        if self.style_view.is_some() {
            self.follow_style_view();
        }
        if id.starts_with(rustgis_plugins::PREFIX) {
            let op = self.authorize(id, params)?;
            self.merge = merge;
            return self.invoke(op, policy::Txn::Own);
        }
        let Some(&spec) = self.registry.get(id) else {
            return Err(self.unknown_command(id));
        };
        // A command of an extension that is off says so before anything else about it (before
        // its parameters are read or a layer is made active for its conditions).
        if let Some(why) = self.extensions.blocks(id) {
            return Err(why);
        }
        // Keys the command does not read: refused for a model, said to anyone else. A command a
        // command runs gets the keys its code wrote, so they are said, whoever runs the first.
        self.unread_keys(&spec, params, self.depth == 0)?;
        let active = self.active_layer;
        // History a cancelled background edit set aside comes back before Undo is judged.
        self.reclaim_rooms();
        let (blocked, named, table) = self.conditions(&spec, params);
        if let Some(why) = blocked {
            return Err(self.condition_error(&spec, params, why));
        }
        let (mutates, label) = (spec.mutates, spec.label);
        let target = self.edit_preflight_target(&spec, params, named, active, table)?;
        // An edit of a table edits no layer: a streamed active layer doesn't stop it.
        if let Some(e) = self.streamed_edit(id, mutates, label, if table.is_some() { None } else { target }) {
            // Said, as a failure in `guarded` is: this returns before it (#468).
            self.notify(e.clone(), true);
            return Err(e);
        }
        let op = self.authorize(id, params)?;
        // After authorizing: an edit refused there (an Assistant call not approved) costs no history.
        let room = match self.room_for_edit(id, mutates, label, target, table, params) {
            Ok(room) => room,
            Err(e) => {
                self.notify(e.clone(), true);
                return Err(e);
            }
        };
        self.merge = merge;
        let res = match room.as_ref().filter(|room| room.count > 0) {
            None => self.invoke(op, policy::Txn::Own),
            Some(room) => {
                let res = room.copying(|| self.invoke(op, policy::Txn::Own));
                self.put_back(room, res.is_err(), true);
                res
            }
        };
        if id == "layer.addDownload"
            && res.is_ok()
            && let Some(token) = params.get("geolibreLayer").and_then(|v| v.get("token")).and_then(serde_json::Value::as_str)
        {
            self.retire_import_history(token);
        }
        // What was added, for the Data Sources pane's Recent list.
        if let Ok(result) = &res
            && let Some(src) = sources::added_with_result(id, params, result)
        {
            self.note_source(src);
        }
        res
    }

    /// What command `spec` does with keys of `params` it doesn't read (#194). A call a model wrote
    /// (the Assistant's or an MCP agent's, [`Session::policy_model_written`]) is refused, with the
    /// command's parameters, when `asked` says the call is the one the caller made (not one a
    /// command's own code makes); anyone else's runs without them, with a notice. A command whose
    /// parameters are free-form reads any key.
    pub(crate) fn unread_keys(&mut self, spec: &CommandSpec, params: &Value, asked: bool) -> Result<(), String> {
        if asked && self.policy_model_written() {
            return self.unread_refusal(spec.id, params).map_or(Ok(()), Err);
        }
        if let Some(said) = command_ignored_params(spec, params) {
            self.warn(said);
        }
        Ok(())
    }

    /// Why a model's call of command `id` with `params` is refused for keys it doesn't read, or
    /// None: `gp.run` and `gp.batch` also for the keys their tool doesn't read, and `script.run`
    /// for its script's lines. A tool `resolve_published` can't find is unknown and fails when
    /// `authorize_tool` or `gp.batch` resolves it, rather than running with a warning.
    pub(crate) fn unread_refusal(&self, id: &str, params: &Value) -> Option<String> {
        let spec = self.registry.get(id)?;
        if let Some((unknown, _)) = unread_command_keys(spec, params)
            && !unknown.is_empty()
        {
            return Some(unread_refusal_text(spec.id, unknown, &self.command_help(spec)));
        }
        if matches!(spec.id, "gp.run" | "gp.batch")
            && let Some(tool) = params.get("tool").and_then(Value::as_str)
            && let Some(resolved) = rustgis_analysis::resolve_published(tool)
        {
            return cmd::gp::unread_tool_refusal(resolved.spec(), params.get("params").unwrap_or(&Value::Null));
        }
        if spec.id == "script.run"
            && let Some(script) = params.get("script").and_then(Value::as_str)
        {
            return self.unread_script_refusal(script);
        }
        None
    }

    /// Why a model's script is refused whole for any line whose command or tool doesn't read one
    /// of its keys, naming that line; None when every line's keys are read or the script doesn't
    /// parse (which the script parser or planner refuses itself).
    pub(crate) fn unread_script_refusal(&self, script: &str) -> Option<String> {
        let lines = cmd::workflows::script_commands(script).ok()?;
        self.unread_script_lines_refusal(&lines)
    }

    /// [`Self::unread_script_refusal`] over already-parsed script lines.
    pub(crate) fn unread_script_lines_refusal(&self, lines: &[(usize, String, Value)]) -> Option<String> {
        for (n, id, params) in lines {
            if let Some(why) = self.unread_refusal(id, params) {
                return Some(rustgis_data::error::ErrorCode::with_context(&why, format!("line {n}: {}", project_log::log_identifier(id))));
            }
        }
        None
    }

    /// Retires only this consumed reservation, preserving unrelated pending imports in history.
    pub(crate) fn retire_import_history(&mut self, token: &str) {
        if token.is_empty() {
            return;
        }
        for step in self.undo.iter_mut().chain(self.redo.iter_mut()) {
            step.0.discard_import_reservation(token);
            step.8 = undo_memory::SnapshotMemory::of(&step.0);
        }
        for checkpoint in &mut self.undo_memory.checkpoints {
            checkpoint.project.discard_import_reservation(token);
            checkpoint.remeasure();
        }
    }

    /// Why command `id` can't run with `params` now, judged as [`Session::run`] judges it: against
    /// the layer or standalone table they name, else the active layer. None when it can (or isn't
    /// a registered command), for a button whose parameters name what it acts on.
    pub fn why_blocked(&mut self, id: &str, params: &Value) -> Option<&'static str> {
        let spec = *self.registry.get(id)?;
        self.conditions(&spec, params).0
    }

    /// Preserve named-layer failures before classifying source-owned condition refusals.
    /// Selection prompts indicate absence only when their resolved target is absent.
    pub(crate) fn condition_error(&self, spec: &CommandSpec, params: &Value, why: &str) -> String {
        let layer_params = if spec.id == "edit.applyShapeConversion" { params.get("preview").unwrap_or(params) } else { params };
        let table = cmd::table_given_as_layer(self, layer_params).is_some();
        let first;
        let layer_params = match layer_params.get("layer") {
            Some(Value::Array(layers)) if !self.condition_uses_default(spec, layer_params) => {
                first = serde_json::json!({"layer": layers.first()});
                &first
            }
            _ => layer_params,
        };
        let named = if table {
            None
        } else {
            match cmd::given_layer(self.map(), layer_params, "layer") {
                Some(Err(error)) => return error,
                Some(Ok(layer)) => Some(layer),
                None => None,
            }
        };
        // Preserve an explicit standalone-table error before classifying a layer selection
        // or type refusal that ran without that table as its condition target. Export to
        // PostGIS's "table" is the one it makes, not one of the project's (#5183).
        if spec.id != "pg.exportLayer"
            && matches!(why, cmd::NO_ACTIVE_LAYER | cmd::FEATURE_LAYER_REQUIRED)
            && params.get("layer").is_none_or(Value::is_null)
            && params.get("table").is_some_and(|table| !table.is_null())
            && spec.param_keys().is_some_and(|keys| keys.contains(&"table"))
            && let Err(error) = self.table_index(params)
        {
            return error;
        }
        let target = named.or_else(|| self.active_layer.and_then(|id| self.map().layer(id)));
        let detail = format!("{}: {why}", spec.label);
        if !table && target.is_none() && matches!(why, cmd::NO_ACTIVE_LAYER | cmd::NO_ACTIVE_RASTER | cmd::NO_ACTIVE_POLYGONS) {
            rustgis_data::error::ErrorCode::NoActiveLayer.message(detail)
        } else if !table
            && target.is_some_and(|layer| match why {
                cmd::NO_ACTIVE_RASTER | cmd::RASTER_LAYER_REQUIRED => !layer.is_raster(),
                cmd::FEATURE_LAYER_REQUIRED => layer.is_raster(),
                _ => false,
            })
        {
            rustgis_data::error::ErrorCode::WrongLayerType.message(detail)
        } else if why == cmd::design::EDITING_DISABLED {
            rustgis_data::error::ErrorCode::EditingDisabled.message(detail)
        } else if why == cmd::pg::NOT_CONNECTED {
            rustgis_data::error::ErrorCode::DatabaseNotConnected.message(detail)
        } else if why == cmd::NOTHING_SELECTED {
            rustgis_data::error::ErrorCode::NothingSelected.message(detail)
        } else {
            detail
        }
    }

    /// Command `spec`'s conditions with `params`, and the layer and table they name. Layer
    /// conditions apply to the layer the parameters name (the first of a list), falling back to
    /// the active one; a command that takes a standalone table is checked against the one they
    /// name.
    fn conditions(&mut self, spec: &CommandSpec, params: &Value) -> (Option<&'static str>, Option<u32>, Option<u32>) {
        let named = self.named_condition_layer(spec, params);
        let active = self.active_layer;
        if named.is_some() {
            self.active_layer = named;
        }
        let (blocked, table) = self.check_conditions(spec, params);
        self.active_layer = active;
        (blocked.unwrap_or(Some("unavailable")), named, table)
    }

    /// The named target used by conditions, including list and preview parameters.
    fn named_condition_layer(&self, spec: &CommandSpec, params: &Value) -> Option<u32> {
        // Apply carries its explicit target inside the preview, even when another layer is
        // active. Conditions and the streamed-edit preflight must judge that same target.
        let layer_params = if spec.id == "edit.applyShapeConversion" { params.get("preview").unwrap_or(params) } else { params };
        match layer_params.get("layer") {
            Some(serde_json::Value::Array(_)) if self.condition_uses_default(spec, layer_params) => None,
            Some(serde_json::Value::Array(list)) => list.first().and_then(|v| self.layer_id(&serde_json::json!({"layer": v})).ok()),
            Some(_) => self.layer_id(layer_params).ok(),
            None => None,
        }
    }

    /// Resolves only existing edit contracts, never an Inputs dependency as a write target.
    /// A command that edits the selection is judged by the layers it edits, not the active one.
    fn edit_preflight_target(
        &self,
        spec: &CommandSpec,
        params: &Value,
        named: Option<u32>,
        active: Option<u32>,
        table: Option<u32>,
    ) -> Result<Option<u32>, String> {
        if table.is_some() {
            return Ok(None);
        }
        if spec.id == "edit.addPoint" {
            return cmd::edit::point_target(self, params);
        }
        if spec.id == "edit.delete" {
            // Every layer's selected features go: one read in place among them refuses it.
            return Ok(self.map().layers.iter().find(|l| !l.selection.is_empty() && l.is_streamed()).map(|l| l.id));
        }
        // Cut takes one layer's selection (#6053).
        if spec.id == "edit.cut" {
            return Ok(cmd::clipboard::source_from(self, active));
        }
        // These change every layer's selection, or the one layer that holds it.
        if matches!(
            spec.id,
            "edit.move"
                | "edit.rotate"
                | "edit.scale"
                | "edit.flip"
                | "edit.merge"
                | "edit.explode"
                | "edit.split"
                | "edit.cutPolygon"
                | "edit.reshape"
        ) {
            let edited = || Self::selection_edited(self.map(), spec.id);
            let target = edited().find(|l| l.is_streamed()).or_else(|| edited().next());
            return Ok(target.map(|l| l.id));
        }
        if spec.mutates && edits_features(spec.id) {
            let p = if spec.id == "edit.applyShapeConversion" { params.get("preview").unwrap_or(params) } else { params };
            if spec.param_keys().is_some_and(|keys| keys.contains(&"layer")) || spec.id == "edit.applyShapeConversion" {
                // Scalar lookup errors must reach the caller, rather than guarding an unrelated default.
                if matches!(p.get("layer"), Some(Value::String(_) | Value::Number(_))) {
                    return self.layer_id(p).map(Some);
                }
            }
        }
        Ok(named.or(active))
    }

    /// Condition activation is temporary. Composites retain their historical top-level scalar
    /// activation for execution; lists and nested previews keep the execution default.
    fn composite_conditions(&mut self, spec: &CommandSpec, params: &Value) -> Result<(), String> {
        let active = self.active_layer;
        let named = self.named_condition_layer(spec, params);
        self.active_layer = named.or(active);
        let (blocked, table) = self.check_conditions(spec, params);
        self.active_layer = active;
        let blocked = blocked.unwrap_or_else(|panic| std::panic::resume_unwind(panic));
        if let Some(why) = blocked {
            return Err(self.condition_error(spec, params, why));
        }
        // The layer active as the command runs: a named one, for the step.
        let runs_on = if matches!(params.get("layer"), Some(Value::String(_) | Value::Number(_))) { named.or(active) } else { active };
        let target = self.edit_preflight_target(spec, params, named, runs_on, table)?;
        if let Some(error) = self.streamed_edit(spec.id, spec.mutates, spec.label, target) {
            return Err(error);
        }
        self.active_layer = runs_on;
        Ok(())
    }

    /// A single-layer owner can treat a non-scalar selector as its active/default layer.
    /// Native and admitted read conditions preserve that same reviewed target.
    fn condition_uses_default(&self, spec: &CommandSpec, params: &Value) -> bool {
        params.get("layer").is_some_and(Value::is_array)
            && spec
                .inputs
                .is_some_and(|inputs| inputs(&cmd::InputSource::input_context(self), params).is_ok_and(|inputs| inputs.uses_default))
    }

    /// Command `spec`'s conditions, checked against the standalone table `params` name, if any
    /// ([`Session::named_table`]), and that table. Every dispatcher checks them this way (it makes
    /// the layer the parameters name active itself), so `condition_table` is cleared on every path
    /// and never lets the next command's conditions pass. A condition that panics is caught and
    /// handed back: the dispatcher refuses the command or lets the panic go on, as it did before.
    pub(crate) fn check_conditions(
        &mut self,
        spec: &CommandSpec,
        params: &Value,
    ) -> (std::thread::Result<Option<&'static str>>, Option<u32>) {
        let table = self.named_table(spec, params);
        // Definition Query also accepts a standalone table named as its `layer`, so its condition
        // lets that name through even with no feature layer.
        self.condition_table = table.or_else(|| {
            if spec.id != "layer.definitionQuery" {
                return None;
            }
            cmd::table_given_as_layer(self, params).and_then(|i| self.project.tables.get(i)).map(|t| t.id)
        });
        let enabled = spec.enabled;
        let blocked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| enabled(self)));
        self.condition_table = None;
        (blocked, table)
    }

    /// The standalone table `params` name for the conditions of command `spec`: their `"table"`,
    /// when the command takes one (its parameters list `"table"`) and they name no layer. Only
    /// the conditions of commands that edit a table read it (`need_editable_or_table`,
    /// `need_layer_or_table`, `need_editable_selection_or_table`), so a `"table"` meaning
    /// something else (a GeoPackage's table)
    /// changes nothing.
    pub(crate) fn named_table(&self, spec: &CommandSpec, params: &Value) -> Option<u32> {
        if params.get("layer").is_some_and(|l| !l.is_null()) || !spec.param_keys().is_some_and(|k| k.contains(&"table")) {
            return None;
        }
        self.table_index(params).ok().and_then(|i| self.project.tables.get(i)).map(|t| t.id)
    }

    /// The layers whose selection command `id`, one that edits every layer's, changes: Rotate and
    /// Scale leave points as they are, and Flip changes only lines.
    fn selection_edited<'a>(map: &'a rustgis_map::Map, id: &'a str) -> impl Iterator<Item = &'a rustgis_map::Layer> {
        map.layers.iter().filter(move |l| {
            !l.is_raster()
                && l.selection.iter().any(|r| match (id, l.dataset.features.geometry(*r).as_deref()) {
                    ("edit.rotate" | "edit.scale", g) => !matches!(g, None | Some(rustgis_data::Geometry::Point(_))),
                    ("edit.flip", g) => matches!(g, Some(rustgis_data::Geometry::Line(_))),
                    // A row without a geometry has nowhere to move from.
                    ("edit.move", g) => g.is_some(),
                    _ => true,
                })
        })
    }

    /// Why a command can't run on `layer`: it edits features, and the layer is read in place from
    /// its file, whose next read would lose the edit.
    pub(crate) fn streamed_edit(&self, id: &str, mutates: bool, label: &str, layer: Option<u32>) -> Option<String> {
        if !(mutates && edits_features(id)) {
            return None;
        }
        let l = layer.and_then(|l| self.map().layer(l)).filter(|l| l.is_streamed())?;
        Some(streamed_refusal(label, &l.name))
    }

    /// Makes room in memory for an edit of a layer's or table's features or fields (#2431 fix 3):
    /// its allocations have to fit beside what the session holds. Adding or deleting a field
    /// shares existing chunks. Other edits allow for copying the rows the Undo snapshot shares.
    /// Older history is set aside ([`undo_memory::Budget::make_room`]): freed
    /// just before the edit copies, given back by [`Session::put_back`] if it never does. An edit
    /// that wouldn't fit even without history is refused before anything changes (`Err`).
    ///
    /// A command run by another (a script's, a task's step) isn't checked: its history belongs to
    /// the command running it, which may still roll back. A table edit the desktop runs in the
    /// background is checked when its work starts ([`cmd::reads::ReadAhead::refresh_table_input`]).
    /// An edit of several layers is measured by the one it names (except Delete, Move, Rotate, Scale
    /// and Flip, which sum the layers they change), and memory outside the project
    /// (results, caches, the clipboard) is left to the quarter [`rustgis_data::memory::usable`]
    /// keeps free.
    pub(crate) fn room_for_edit(
        &mut self,
        id: &str,
        mutates: bool,
        label: &str,
        layer_id: Option<u32>,
        table: Option<u32>,
        params: &Value,
    ) -> Result<Option<RoomMade>, String> {
        // Paste Special makes its own layer; an alias changes only fields. Neither copies rows.
        if !(mutates && edits_features(id))
            || matches!(id, "edit.pasteSpecial" | "edit.fieldAlias")
            || self.depth > 0
            || self.undo_memory.memory.is_none()
        {
            return Ok(None);
        }
        // These change several layers at once, and copy the rows of each.
        let several = matches!(id, "edit.delete" | "edit.move" | "edit.rotate" | "edit.scale" | "edit.flip");
        let (name, full_copy, why, prepared_column_bytes) = if several && table.is_none() {
            let mut full_copy: u64 = 0;
            let mut count = 0usize;
            let mut name = String::new();
            for l in Self::selection_edited(self.project.map(), id) {
                if l.is_streamed() {
                    continue;
                }
                full_copy = full_copy.saturating_add(self.undo_memory.rows_bytes(&l.dataset.features));
                if count == 0 {
                    name = l.name.clone();
                }
                count += 1;
            }
            if count == 0 {
                return Ok(None);
            }
            if count > 1 {
                (format!("{count} layers"), full_copy, "the edit copies their rows", 0)
            } else {
                (name, full_copy, "the edit copies its rows", 0)
            }
        } else {
            let edit_layer = layer_id.and_then(|id| self.project.map().layer(id)).filter(|l| !l.is_streamed());
            let target = match table {
                Some(t) => self.project.table(t).map(|t| (t.dataset.name.clone(), t.dataset.features.clone(), false)),
                None => edit_layer.map(|l| (l.name.clone(), l.dataset.features.clone(), l.edit_versions().is_some())),
            };
            let Some((name, features, versioned)) = target else { return Ok(None) };
            let keys = if versioned && matches!(id, "edit.addField" | "edit.deleteField") {
                source_id_set_bytes(features.len()) as u64
            } else {
                0
            };
            let (edit_bytes, why) = match id {
                "edit.addField" if keys > 0 => {
                    (features.column_edit_bytes(true) as u64, "the edit allocates a column, table indexes and source row keys")
                }
                "edit.addField" => (features.column_edit_bytes(true) as u64, "the edit allocates a new column and table indexes"),
                "edit.deleteField" if keys > 0 => {
                    (features.column_edit_bytes(false) as u64, "the edit allocates table indexes and source row keys")
                }
                "edit.deleteField" => (features.column_edit_bytes(false) as u64, "the edit copies the table indexes"),
                _ => (self.undo_memory.rows_bytes(&features), "the edit copies its rows"),
            };
            let full_copy = edit_bytes.saturating_add(keys);
            let prepared_column_bytes = if keys > 0 && id == "edit.addField" { edit_bytes } else { 0 };
            (name, full_copy, why, prepared_column_bytes)
        };
        let calculation = |budget: &mut undo_memory::Budget, below| {
            // The Undo snapshot clones design data even for layers the calculation does not edit.
            if cmd::reads::is_layer_calculation(id, params)
                && self
                    .project
                    .maps
                    .iter()
                    .chain(self.project.offline_areas.iter().map(|area| &area.data))
                    .all(|map| map.layers.iter().all(|layer| layer.design.is_empty()))
            {
                layer_id
                    .and_then(|id| self.project.map().layer(id))
                    .filter(|l| !l.is_streamed())
                    .map_or(Ok(None), |layer| cmd::edit::layer_calculation_bytes(layer, params, budget, below))
            } else {
                Ok(None)
            }
        };
        // Reads kept for tools only save reading their files again: they go before any history,
        // and before the edit is refused.
        let kept = self.kept_read.bytes();
        if kept > 0 && !self.undo_memory.fits_as_is(&self.project, &self.undo, &self.redo, full_copy, kept, self.state) {
            self.kept_read.clear();
        }
        let made = self.undo_memory.make_room(&self.project, &mut self.undo, &mut self.redo, full_copy, calculation, self.state);
        self.say_dropped_checkpoints();
        match made {
            Ok((aside, copy)) => Ok(Some(RoomMade {
                count: aside.as_ref().map_or(0, undo_memory::Aside::len),
                slot: std::sync::Arc::new(std::sync::Mutex::new(aside)),
                name,
                copy,
                prepared_column_bytes,
                stamp: self.history_stamp(),
            })),
            Err(undo_memory::RoomError::Estimate(err)) => Err(err.to_string()),
            Err(undo_memory::RoomError::NoRoom { held, usable, free }) => {
                Err(self.no_room_message(label, &name, why, full_copy, held, usable, free))
            }
        }
    }

    fn no_room_message(&self, label: &str, name: &str, why: &str, full_copy: u64, held: u64, usable: u64, free: Option<u64>) -> String {
        let size = undo_memory::size_said(full_copy);
        match free {
            Some(free) => format!(
                "{label}: not enough memory to edit {name}: {why} (about {size}), and the computer has only about {} free now, with about {} kept for drawing and the window, as other programs (and memory RustGIS freed but keeps for reuse) use the rest. Close other programs, or remove layers or tables you no longer need, then try again.",
                undo_memory::size_said(free),
                undo_memory::size_said(self.undo_memory.memory.map_or(0, rustgis_data::memory::margin)),
            ),
            None => format!(
                "{label}: not enough memory to edit {name}: {why} (about {size}), and the open layers and tables already hold about {} of the {} RustGIS plans to use on this computer. Remove layers or tables you no longer need, then try again.",
                undo_memory::size_said(held),
                undo_memory::size_said(usable),
            ),
        }
    }

    /// Checks whether `edit.delete` can run on `layer` alone (editing setting, streamed status,
    /// and memory budget) without mutating selections, Undo/Redo history, or the journal.
    pub fn check_layer_delete(&mut self, layer: u32) -> Result<(), String> {
        if let Some(why) = self.extensions.blocks("edit.delete") {
            return Err(why);
        }
        self.reclaim_rooms();
        let Some(l) = self.map().layer(layer) else {
            return Err("Delete: layer not found".into());
        };
        if let Some(why) = cmd::design::layer_delete_disabled(self, l) {
            return Err(rustgis_data::error::ErrorCode::EditingDisabled.message(format!("Delete: {why}")));
        }
        if l.is_streamed() {
            return Err(streamed_refusal("Delete", &l.name));
        }
        if self.depth == 0 && self.undo_memory.memory.is_some() {
            let name = l.name.clone();
            let features = l.dataset.features.clone();
            let full_copy = self.undo_memory.rows_bytes(&features);
            drop(features);
            let kept = self.kept_read.bytes();
            if kept > 0 && !self.undo_memory.fits_as_is(&self.project, &self.undo, &self.redo, full_copy, kept, self.state) {
                self.kept_read.clear();
            }
            if let Err(undo_memory::RoomError::NoRoom { held, usable, free }) =
                self.undo_memory.can_fit(&self.project, &self.undo, &self.redo, full_copy, self.state)
            {
                return Err(self.no_room_message("Delete", &name, "the edit copies its rows", full_copy, held, usable, free));
            }
        }
        Ok(())
    }

    /// After an edit that had room made for it: steps it never needed freed (it failed, or wrote
    /// nothing shared) go back where they were, Redo only when it failed, as success clears it.
    /// `in_place` says the history still follows on from them: nothing else changed the project
    /// since they were set aside (a background edit's may have); otherwise they are freed. Freed
    /// steps are said, once a project.
    pub(crate) fn put_back(&mut self, room: &RoomMade, failed: bool, in_place: bool) {
        if room.count == 0 {
            return;
        }
        let aside = room.slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
        let restored = in_place && aside.is_some();
        // Redo goes back unless the edit made a step of its own, which cleared it.
        let redo = in_place && (failed || room.stamp == self.history_stamp());
        self.return_steps(aside, in_place, redo, room.count, &room.name);
        if restored && self.depth == 0 && !self.undo_memory.deferred {
            self.trim_undo_memory();
            self.undo_memory.publish(&self.project, &self.undo, &self.redo, self.state);
        }
    }

    /// What tells whether the history moved on since steps were set aside: the count of states
    /// given (each edit makes one; Undo and Redo don't) and the number of steps, which trimming
    /// lowers.
    pub(crate) fn history_stamp(&self) -> (u64, usize) {
        (self.states, self.undo.len() + self.redo.len())
    }

    // Callers trim and publish after restoration; reclaim_rooms restores its whole batch first.
    fn return_steps(&mut self, aside: Option<undo_memory::Aside>, undo: bool, redo: bool, count: usize, name: &str) {
        match aside {
            // Redo not put back was cleared by the edit's own step, as it would have been anyway.
            Some(aside) if undo => {
                self.undo.splice(0..0, aside.undo);
                if redo {
                    self.redo.splice(0..0, aside.redo);
                }
            }
            // Not taken by a copy, but the history changed while a background edit ran (another
            // edit, Undo, trimming): the steps can't follow on from it. Rare, and not about making
            // room, so said each time.
            Some(_) => {
                let template = "Undo history set aside for a background edit of {layer} is dropped ({count} Undo or Redo steps), as the Undo history changed while the edit ran.";
                let args = [("count", count.to_string().into()), ("layer", name.to_string().into())];
                self.notify_text(notice_text::NoticeText::format(template, args), false);
            }
            // Freed by the edit's copy (the hook took them).
            None => {
                if self.undo_memory.say_room() {
                    let template = "Memory is nearly full: Redo steps, then the oldest Undo steps, are dropped to make room for edits ({count} before editing {layer}). An edit that still doesn't fit is refused.";
                    let args = [("count", count.to_string().into()), ("layer", name.to_string().into())];
                    self.notify_text(notice_text::NoticeText::format(template, args), false);
                }
            }
        }
    }

    /// Keeps track of history set aside for an edit running in the background, so it can be given
    /// back if the edit ends without landing ([`Session::reclaim_rooms`]).
    pub(crate) fn remember_room(&mut self, room: &RoomMade) {
        if room.count > 0 {
            self.rooms.push((std::sync::Arc::clone(&room.slot), room.stamp, room.count, room.name.clone()));
        }
    }

    /// Whether history is set aside for an edit running in the background.
    pub(crate) fn room_pending(&self) -> bool {
        !self.rooms.is_empty()
    }

    /// Forgets a background edit's set-aside history once it has landed.
    pub(crate) fn forget_room(&mut self, room: &RoomMade) {
        self.rooms.retain(|(slot, ..)| !std::sync::Arc::ptr_eq(slot, &room.slot));
    }

    /// Gives back the history set aside for background edits that ended without landing (cancelled,
    /// failed to start, or their worker failed): only the session still holds it. It goes back
    /// while nothing else changed the project since, newest set aside first so the oldest ends
    /// in front, and is freed and said otherwise. Run before each command run by itself, and by
    /// the desktop as its background jobs end, so Undo sees it. Logins opened for an import that
    /// ended without landing end again here too ([`service_logins::reclaim_held`]).
    pub fn reclaim_rooms(&mut self) {
        if self.depth > 0 {
            return;
        }
        // A login a finished import held, ended here: the command that runs now didn't, but a
        // failure of it can't say nothing outside the project changed.
        #[cfg(not(target_arch = "wasm32"))]
        if service_logins::reclaim_held(self) {
            self.attempt.reach = self.attempt.reach.with(policy::Effect::Network);
        }
        if self.rooms.is_empty() {
            return;
        }
        let (ended, running): (Vec<_>, Vec<_>) =
            std::mem::take(&mut self.rooms).into_iter().partition(|(slot, ..)| std::sync::Arc::strong_count(slot) == 1);
        self.rooms = running;
        // History handed back is no part of what the command did, so its failure claims nothing.
        self.attempt.disturbed |= !ended.is_empty();
        let mut restored = false;
        for (slot, stamp, count, name) in ended.into_iter().rev() {
            let aside = slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
            let in_place = stamp == self.history_stamp();
            restored |= in_place && aside.is_some();
            self.return_steps(aside, in_place, in_place, count, &name);
        }
        if restored {
            if !self.undo_memory.deferred {
                self.trim_undo_memory();
            }
            self.undo_memory.publish(&self.project, &self.undo, &self.redo, self.state);
        }
    }

    /// Runs `f` as the command `label`: when it `mutates`, the project is snapshotted for undo
    /// and restored if `f` fails or panics.
    pub(crate) fn guarded(&mut self, label: &'static str, mutates: bool, f: impl FnOnce(&mut Session) -> CmdResult) -> CmdResult {
        self.guarded_inner(label, mutates, true, f)
    }

    /// An atomic host-call savepoint. The enclosing plugin transaction owns Undo; a guest may
    /// handle this call's error and still succeed, so failure must restore its changes here.
    pub(crate) fn savepoint(&mut self, label: &'static str, f: impl FnOnce(&mut Session) -> CmdResult) -> CmdResult {
        self.guarded_inner(label, true, false, f)
    }

    /// Runs `run`, the command `spec`, as a step of the command running now (a script's line, a
    /// task's step, a plugin's call), in its transaction or, for an [atomic](CommandSpec::atomic)
    /// command, in a [`Session::savepoint`] of it. It takes no undo step of its own, and what it
    /// did goes into [`Session::shared_steps`].
    /// Whether it left a request or changed nothing ([`Session::request_only`]) is its own, never
    /// the enclosing command's. It edited when it mutates and didn't say it changed nothing, or
    /// when [`Restored`] moved. A failed step that mutates counts too unless a savepoint undid it:
    /// telling what it changed would cost a copy of each layer it touched.
    pub(crate) fn shared_step(&mut self, spec: &CommandSpec, run: impl FnOnce(&mut Session) -> CmdResult) -> CmdResult {
        let outer = std::mem::take(&mut self.request_only);
        // Once the account holds an edit, nothing a step does changes it: no need to measure.
        let before = (!self.shared_steps.edited).then(|| self.restored());
        // Raising `id_floor` monotonically before any savepoint is intentional: keeping the floor
        // after a rolled-back step only raises the allocator lower bound and cannot cause collisions.
        if spec.mutates {
            keep_source_floors(&mut self.project);
        }
        let mut high_before = if spec.mutates {
            match capture_high_source_keys(&self.project) {
                Ok(captured) => captured,
                Err(error) => {
                    self.request_only = outer;
                    return Err(error);
                }
            }
        } else {
            Vec::new()
        };
        let restores = self.restores;
        let archive_restores = self.archive_restores;
        let opened = self.opened;
        let run_checked = |s: &mut Session| {
            let res = run(s);
            if res.is_ok() && spec.mutates {
                s.settle_frame_themes();
            }
            if res.is_ok() && !s.request_only && s.restores == restores && s.archive_restores == archive_restores && !high_before.is_empty()
            {
                reconcile_high_source_keys(&mut high_before, &mut s.project, &mut s.constructions)?;
            }
            res
        };
        let step = |s: &mut Session| if spec.atomic { s.savepoint(spec.label, run_checked) } else { run_checked(s) };
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| step(self)));
        let unchanged = std::mem::replace(&mut self.request_only, outer);
        let moved = before.is_some_and(|before| self.restored() != before);
        let kept = !spec.atomic || matches!(res, Ok(Ok(_)));
        // One that failed too, for what it wrote: the next step may look at the labels, or go on from them. And one
        // that opened a project, whose labels are then the ones to keep.
        if kept && (spec.mutates || self.opened != opened) {
            self.keep_slid_labels();
        }
        let edited = moved || (spec.mutates && kept && !unchanged);
        self.shared_steps.requested |= unchanged;
        self.shared_steps.edited |= edited;
        if edited && !self.is_agent_caller() {
            self.user_steps = self.user_steps.wrapping_add(1);
        }
        self.keep_open_layout();
        res.unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    }

    /// After every command that may change the project, in its own undo step: a map frame doesn't
    /// keep following a map theme its map no longer has ([`cmd::themes::settle_frame_themes`]).
    fn settle_frame_themes(&mut self) {
        if let Some(said) = cmd::themes::settle_frame_themes(&mut self.project) {
            self.notify_loss(rustgis_data::loss::LossCode::ChangedRepaired, said);
        }
    }

    fn restored(&self) -> Restored {
        Restored {
            state: self.state,
            opened: self.opened,
            files: self.project_files(),
            unsaved_marks: self.unsaved_marks,
            layers: self.project.maps.iter().map(Map::layer_mark).collect(),
        }
    }

    fn project_files(&self) -> ProjectFiles {
        ProjectFiles { identity: self.file_identity, path: self.path.clone(), opened_package: self.opened_package.clone() }
    }

    /// Commits the snapshot to history only for commands that own an Undo step. Nested guards
    /// leave memory eviction to the enclosing transaction, which can still fail or replace them.
    fn guarded_inner(
        &mut self,
        label: &'static str,
        mutates: bool,
        record_undo: bool,
        f: impl FnOnce(&mut Session) -> CmdResult,
    ) -> CmdResult {
        if mutates && self.restorable == 0 {
            self.remember_slid_labels();
        }
        // They roll back with the project.
        let slid_layers = mutates.then(|| self.slid_layers.clone());
        let snapshot = mutates.then(|| self.project.clone());
        let layers_at_start = self.layers_at_start.len();
        self.layers_at_start.extend(snapshot.iter().flat_map(checkpoints::Started::of));
        let construction_snapshot = self.constructions.clone();
        let trust = (self.trusted_tasks.clone(), self.trusted_models.clone(), self.trusted_notebooks.clone());
        let state = self.state;
        let start_user_steps = self.user_steps;
        let start_archive_restores = self.archive_restores;
        let saved_restored = self.restored_checkpoint.clone();
        let restores = self.restores;
        // The merge key asked for applies to this command only, whatever it does; and to a
        // command run by itself, not to those it runs.
        let merge = if self.depth == 0 { self.merge.take() } else { None };
        let open_views = self.open_views();
        let open_s3 = mutates.then(|| self.s3_pending.clone());
        // The project's generation rolls back with it: a project opened part way (a task's step)
        // and then undone is the one before, still open.
        let opened = self.opened;
        // The layer chosen before the command comes back with the project when it fails.
        let open_layer = self.active_layer;
        let files = mutates.then(|| self.project_files());
        // The outermost mutating transaction records the maps present when it started so maps made
        // inside it (by an import, script or plugin) keep their projection when a later step sets
        // the project's coordinate system; nested mutating guards save it in case they roll back a
        // project replacement.
        let outer_first_layer_maps = if mutates {
            if self.depth == 0 {
                self.first_layer_maps = Some(crate::cmd::project::map_ids(&self.project));
                None
            } else {
                self.first_layer_maps.clone()
            }
        } else {
            None
        };
        self.depth += 1;
        self.restorable += u32::from(mutates);
        // Edit counts roll back with the project when a command fails part way.
        let counts = mutates.then(|| self.edit_counts.clone());
        // Its flag is its own: the enclosing command's comes back after it, whatever it left.
        let outer_request_only = std::mem::take(&mut self.request_only);
        // Its steps' account is its own: an enclosing command's comes back after it.
        let outer_steps = std::mem::take(&mut self.shared_steps);
        self.quiet_failure = false;
        // Requests a failed command left for the front end go with its other changes.
        let requests = self.url_request_checkpoint();
        let mut retry_state = (self.plugin_retries.clone(), self.url_waits.clone());
        let file_outputs: Vec<_> = self.file_outputs.iter().map(|file| file.id).collect();
        let said = self.notices_given;
        // The packages whose contents were said: one said during a command rolled back is said
        // again by the next add, as its notice is withdrawn (#4159).
        #[cfg(not(target_arch = "wasm32"))]
        let packages_said = mutates.then(|| self.packages_said.clone());
        // The reliefs waiting to land, and those said as they landed: its own account, added to
        // the enclosing command's after it (#3837).
        let landing = mutates.then(|| self.reliefs_landing.clone());
        let outer_said = std::mem::take(&mut self.reliefs_said_now);
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let res = f(self);
            if res.is_ok() && mutates {
                self.keep_slid_labels();
                self.settle_frame_themes();
            }
            res
        }))
        .unwrap_or_else(|payload| {
            // A bug in RustGIS: said as one, with a reference to its details in Messages.
            let incident = rustgis_data::incident::caught(payload.as_ref());
            Err(rustgis_data::incident::message(label, mutates, &incident.id))
        });
        self.layers_at_start.truncate(layers_at_start);
        self.shared_steps = outer_steps;
        self.depth = self.depth.saturating_sub(1);
        if self.depth == 0 {
            self.first_layer_maps = None;
        }
        let said_now = std::mem::replace(&mut self.reliefs_said_now, outer_said);
        if self.depth > 0 {
            self.reliefs_said_now.extend(said_now.iter().copied());
        }
        self.restorable = self.restorable.saturating_sub(u32::from(mutates));
        // A command that changed a streamed layer's features or fields (not by reading its
        // source) would lose the change at the next read: undone, with a way to edit it instead.
        let res = match (&res, &snapshot) {
            (Ok(_), Some(snap)) => {
                let empty_streamed = self.restored_checkpoint.as_deref().map_or(&[][..], |r| &r.empty_streamed);
                let source_ids = self.restored_checkpoint.as_deref().map_or(&[][..], |r| &r.source_ids);
                match edited_streamed(snap, &self.project, empty_streamed) {
                    Some(name) => Err(streamed_refusal(label, &name)),
                    None if self.request_only || self.archive_restores != start_archive_restores => res,
                    None => fresh_source_ids(snap, &mut self.project, source_ids, &mut self.constructions).and(res),
                }
            }
            _ => res,
        };
        // Queued for download in a project the command opened, then gave up for the one before.
        let mut opened_files = Vec::new();
        match (&res, snapshot) {
            // A command that only left a request for the front end (a download in the browser,
            // [`Session::request_url`]) changed nothing: no undo step, nothing to save yet. The
            // session's own flag says so, not the answer, which a plugin's command could forge.
            (Ok(_), Some(_)) if std::mem::take(&mut self.request_only) => {}
            (Ok(_), Some(_)) if !record_undo => {}
            (Ok(_), Some(mut snap)) => {
                // A successful script may publish and then remove the layer. Its undo
                // snapshot still needs the committed file record, even without a live layer
                // from which undo could carry that record forward.
                self.keep_published_syncs(&mut snap);
                forget_label_state_of_removed_features(&snap, &mut self.project);
                // An edit may change the dates the time slider's window filters on: bound layers
                // whose features or fields the command changed (features are shared with the
                // snapshot until written) take the window again.
                for (i, m) in self.project.maps.iter_mut().enumerate() {
                    // No slider (a layer pasted from a map with one): no window either.
                    let window = m.time.as_ref().map(rustgis_map::time::TimeSlider::window);
                    // Layer ids are a map's own: compared within the same map (any layer, when
                    // maps came or went).
                    let before = snap.maps.get(i).filter(|o| o.name == m.name).map(|o| o.layers.as_slice()).unwrap_or_default();
                    for l in m.layers.iter_mut().filter(|l| l.time.is_some()) {
                        let same = before.iter().find(|o| o.id == l.id).is_some_and(|o| {
                            o.dataset.features.shares(&l.dataset.features) && o.dataset.fields == l.dataset.fields && o.time.is_some()
                        });
                        let rustgis_map::Layer { time, dataset, .. } = l;
                        if let Some(b) = time.as_mut().filter(|_| !same) {
                            b.apply(dataset, window);
                        }
                    }
                }
                // Undo keeps streamed layers' sources, not their windows: they read the view again.
                strip_windows(&mut snap);
                // A step made under the same merge key as the last one is part of it: undo goes
                // back to before the first of them. Only a command run by itself merges.
                let key = merge;
                let files = files.filter(|files| *files != self.project_files());
                if key.is_none() || key != self.merged || self.undo.is_empty() {
                    let allocations = undo_memory::SnapshotMemory::of(&snap);
                    self.undo_height += 1;
                    self.undo.push((
                        snap,
                        open_views,
                        label,
                        self.actor.clone(),
                        state,
                        files,
                        trust.clone(),
                        construction_snapshot,
                        allocations,
                        open_s3.unwrap_or_default(),
                    ));
                } else if files.is_some()
                    && let Some(step) = self.undo.last_mut()
                    && step.5.is_none()
                {
                    step.5 = files;
                }
                if self.depth == 0 {
                    self.merged = key;
                }
                self.redo.clear();
                self.state = self.new_state();
                if !self.is_agent_caller() && self.user_steps == start_user_steps {
                    self.user_steps = self.user_steps.wrapping_add(1);
                }
            }
            (Err(_), Some(snap)) => {
                #[cfg(not(target_arch = "wasm32"))]
                if let Some(packages_said) = packages_said {
                    self.packages_said = packages_said;
                }
                // File exports report delivery failures as history, not as a successful map
                // edit. Keep those failure records while rolling back the command's edits.
                let history_from = snap.gp_history.len();
                let failed_history = if self.opened == opened { std::mem::take(&mut self.project.gp_history) } else { Vec::new() };
                // The project as it was before the command, so the layout open then, whatever
                // the command opened on the way (a task's steps).
                let committed = std::mem::replace(&mut self.project, snap);
                self.slid_layers = slid_layers.unwrap_or_default();
                self.keep_read_notes(&committed);
                let sync_changed = self.keep_synced(&committed);
                // Not into another project's: one opened during the command keeps its own items.
                let remote_kept = self.opened == opened && self.keep_shared_remote(&committed);
                if self.opened == opened {
                    self.project.keep_layer_ids(&committed);
                }
                (self.trusted_tasks, self.trusted_models, self.trusted_notebooks) = trust;
                self.active_layout = open_views.layout;
                (self.active_report, self.active_presentation, self.active_notebook) =
                    (open_views.report, open_views.presentation, open_views.notebook);
                self.active_layer = open_layer;
                // Replaced during the command: what it held beside itself (its undo history, its
                // trust, its unsaved state) comes back with it.
                if self.opened != opened {
                    opened_files = self.give_back(opened);
                }
                // Restore the choices from command start, after give_back (which holds
                // replacement-time state) and when the command failed without replacing.
                if let Some(open_s3) = open_s3 {
                    self.s3_pending = open_s3;
                    s3_connections::refresh_pending_candidates(self);
                }
                if let Some(files) = files {
                    self.file_identity = files.identity;
                    self.path = files.path;
                    self.opened_package = files.opened_package;
                }
                // What a project opened meanwhile left to land goes with it.
                self.forget_open_reads_after(opened);
                self.opened = opened;
                if self.depth > 0 {
                    self.first_layer_maps = outer_first_layer_maps;
                }
                self.constructions = construction_snapshot;
                self.sync_policy_generation();
                self.state = state;
                for checkpoint in &mut self.undo_memory.checkpoints {
                    if checkpoint.user_steps > start_user_steps {
                        checkpoint.user_steps = u64::MAX;
                    }
                }
                self.user_steps = start_user_steps;
                self.restored_checkpoint = saved_restored;
                self.restores = restores;
                if let Some(c) = counts {
                    self.edit_counts = c;
                }
                // What it said it had done ("Deleted 3 features") didn't happen: those notices
                // go; its errors and notices of committed external writes stay.
                let new = usize::try_from(self.notices_given.saturating_sub(said)).unwrap_or(usize::MAX).min(self.notices.len());
                let start = self.notices.len() - new;
                let withdrawn: Vec<Notice> = self.notices.drain(start..).collect();
                // A zoom it couldn't make, said and now withdrawn, is said again by the next one.
                if withdrawn.iter().any(|n| !n.error && !n.written && n.text == BEYOND_PROJECTION) && self.beyond_said == Some(true) {
                    self.beyond_said = Some(false);
                }
                let (kept, gone): (Vec<Notice>, Vec<Notice>) = withdrawn.into_iter().partition(|n| n.error || n.written);
                for code in gone.iter().filter_map(Notice::loss) {
                    if let Some(given) = self.losses_given.iter_mut().find(|(c, _)| *c == code) {
                        given.1 = given.1.saturating_sub(1);
                    }
                }
                self.notices_given -= (new - kept.len()) as u64;
                // The reliefs a look during it let go (a time export's, #3837) wait to land again
                // with the layers that come back: those it let go unsaid (a layer it removed), and
                // those whose notice it withdraws, to be said at the next look. Those a notice it
                // keeps still says (its file was written), or the queue already dropped, stay said.
                let stays: std::collections::HashSet<_> = kept.iter().flat_map(|n| n.reliefs.iter().copied()).collect();
                let withdrawn = gone.iter().flat_map(|n| n.reliefs.iter().copied());
                let unsaid = landing.into_iter().flatten().filter(|e| !said_now.contains(e));
                let back: Vec<_> = withdrawn.chain(unsaid).filter(|e| !stays.contains(e)).collect();
                // Waiting again, they aren't said for the enclosing command either: its rollback
                // gives them back too if it lets them go unsaid.
                for e in &back {
                    self.reliefs_said_now.remove(e);
                }
                self.reliefs_landing.extend(back);
                self.notices.extend(kept);
                let mut recorded_failure = false;
                for record in failed_history.into_iter().skip(history_from).filter(|record| {
                    !record.ok && rustgis_analysis::resolve_published(&record.id).is_some_and(|r| cmd::gp::writes_files(r.spec()))
                }) {
                    self.push_gp_record(record);
                    recorded_failure = true;
                }
                if sync_changed {
                    self.mark_unsaved();
                    self.warn("Source-file records were kept: rolling back a command does not undo its file writes");
                }
                if remote_kept {
                    self.mark_unsaved();
                }
                if recorded_failure || sync_changed {
                    if self.depth == 0 && self.project.gp_history.len() > 500 {
                        let excess = self.project.gp_history.len() - 500;
                        self.project.gp_history.drain(..excess);
                    }
                    self.state = self.new_state();
                }
            }
            _ => {}
        }
        self.request_only = outer_request_only;
        if mutates && self.restorable == 0 {
            self.slid_layers = Default::default();
        }
        if self.depth == 0 {
            self.attempt.rolled_back = res.is_err() && mutates;
        }
        if res.is_err() {
            self.restore_url_request_checkpoint(requests);
            // The summaries it started stop: those before it are kept, and nothing waits for the others.
            let stopped = self.url_waits.stop_summaries_beside(&mut retry_state.1);
            // So do the GeoLibre runs it left to the app: their staged files go.
            self.drop_geolibre_runs_beside(&retry_state.1);
            (self.plugin_retries, self.url_waits) = retry_state;
            // Those asked for directly answered pending: their status rows go, and this says why.
            match stopped {
                0 => {}
                1 => self
                    .notify("1 data cube summary asked for by the command was stopped as the command failed, so it adds no layers", true),
                n => self.notify(
                    format!("{n} data cube summaries asked for by the command were stopped as the command failed, so they add no layers"),
                    true,
                ),
            }
            // Keep only still-present old identities: drained bytes and terminal refusals stay consumed.
            let (kept, mut dropped): (Vec<_>, Vec<_>) =
                std::mem::take(&mut self.file_outputs).into_iter().partition(|file| file_outputs.contains(&file.id));
            self.file_outputs = kept;
            dropped.append(&mut opened_files);
            self.say_dropped_downloads(&dropped, "as the command that made them failed");
        }
        let quiet = std::mem::take(&mut self.quiet_failure);
        if let Err(e) = &res
            && !quiet
        {
            self.notify(e.clone(), true);
        }
        // The command, and those it ran, are done: a replaced project stays replaced.
        if self.depth == 0 {
            let had_replaced = if let Some(replaced) = self.put_aside.take() {
                self.say_dropped_downloads(&replaced.file_outputs, "as another project replaced theirs first");
                // Its summaries being read for plugin commands stop: their project won't come back.
                replaced.url_waits.stop_every_summary();
                self.finalize_abandoned_open_reads(replaced.opened, replaced.abandoned_open_reads);
                true
            } else {
                false
            };
            if had_replaced {
                rustgis_analysis::network::purge_dead_cache();
            }
            self.published_syncs.clear();
            // Frame maintenance and some policy adapters run a guard without command dispatch.
            // Otherwise the command epilogue trims once, after any maintenance steps.
            if res.is_ok() && !self.undo_memory.deferred && self.state != state {
                self.trim_undo_memory();
            }
        }
        self.fix_active_layer();
        self.revision = self.revision.wrapping_add(1);
        // Nested guards leave their losses pending: only after the outermost rollback has
        // withdrawn completion notices may these go to ordinary notice consumers.
        if self.depth == 0 {
            self.restored_checkpoint = None;
            self.flush_loss_notices();
        }
        if mutates {
            // A savepoint can cache temporary parameters without advancing the state,
            // then restore or replace them before returning.
            self.undo_memory.invalidate_live_parameters();
        }
        res
    }

    /// Puts aside what the project about to be replaced holds beside itself (`reset`), while a
    /// command that restores the project if it fails runs: the first replacement in it only, as
    /// that is the project a failure gives back. Elsewhere (opening a project from the menu) it is
    /// dropped as before, so nothing is kept longer.
    pub(crate) fn put_aside(&mut self) {
        if self.restorable == 0 || self.put_aside.is_some() {
            return;
        }
        self.put_aside = Some(Box::new(self.take_project_state()));
    }

    /// Defers finalizing the outgoing project's open reads while it sits in [`PutAside`] so a
    /// rollback leaves them intact; finalizes them immediately when the replacement cannot roll back.
    pub(crate) fn defer_abandoned_open_reads(&mut self, opened: u64, gone: Vec<project_log::LandedOpenInput>) {
        if let Some(aside) = self.put_aside.as_mut().filter(|a| a.opened == opened) {
            aside.abandoned_open_reads = gone;
        } else {
            self.finalize_abandoned_open_reads(opened, gone);
        }
    }

    /// Takes out what the project holds beside itself ([`PutAside`]), leaving what a project
    /// just started holds: what `clear_history` forgets is moved out, the rest (its file, layer,
    /// tool…, which opening sets) is copied.
    fn take_project_state(&mut self) -> PutAside {
        use std::mem::take;
        (self.merge, self.merged) = (None, None);
        PutAside {
            constructions: take(&mut self.constructions),
            opened: self.opened,
            undo: take(&mut self.undo),
            undo_height: take(&mut self.undo_height),
            redo: take(&mut self.redo),
            checkpoints: take(&mut self.undo_memory.checkpoints),
            database_saves: take(&mut self.database_saves),
            back: take(&mut self.back),
            forward: take(&mut self.forward),
            last_camera: self.last_camera.take(),
            history_projection: self.history_projection.clone(),
            state: self.state,
            saved: self.saved,
            trusted_tasks: take(&mut self.trusted_tasks),
            trusted_models: take(&mut self.trusted_models),
            trusted_notebooks: take(&mut self.trusted_notebooks),
            project_starts: self.project_starts,
            history_from_file: self.history_from_file,
            active_layer: self.active_layer,
            // Moved, not copied: the next project's layers reuse the same ids.
            layer_selection: take(&mut self.layer_selection),
            layer_selection_of: self.layer_selection_of.take(),
            table_layer: self.table_layer,
            table_standalone: self.table_standalone,
            s3_pending: take(&mut self.s3_pending),
            tool: self.tool,
            measurements: take(&mut self.measurements),
            topology_errors: take(&mut self.topology_errors),
            path: self.path.clone(),
            opened_package: self.opened_package.clone(),
            file_identity: self.file_identity,
            model_run: self.model_run.take(),
            pending: take(&mut self.pending),
            file_outputs: take(&mut self.file_outputs),
            terrain_blocks_opening: take(&mut self.terrain_blocks_opening),
            #[cfg(feature = "geolibre")]
            started: take(&mut self.started),
            plugin_runs: take(&mut self.plugin_runs),
            work: take(&mut self.work),
            #[cfg(not(target_arch = "wasm32"))]
            opening_databases: take(&mut self.opening_databases),
            #[cfg(not(target_arch = "wasm32"))]
            missed_opens: take(&mut self.missed_opens),
            url_requests: take(&mut self.url_requests),
            policy_work: self.take_policy_work(),
            plugin_retries: take(&mut self.plugin_retries),
            url_waits: take(&mut self.url_waits),
            style_view: self.style_view.take(),
            edit_counts: take(&mut self.edit_counts),
            abandoned_open_reads: Vec::new(),
        }
    }

    /// Gives back what project `opened` held beside itself, when it is restored. Every field is
    /// named (no `..`): one added to [`PutAside`] and not given back doesn't compile. Returns the
    /// files waiting for download that those given back take the place of.
    fn give_back(&mut self, opened: u64) -> Vec<cmd::gp::PendingFile> {
        let Some(a) = self.put_aside.take_if(|a| a.opened == opened) else { return Vec::new() };
        let PutAside {
            constructions,
            opened: _,
            undo,
            undo_height,
            redo,
            checkpoints,
            database_saves,
            back,
            forward,
            last_camera,
            history_projection,
            state,
            saved,
            trusted_tasks,
            trusted_models,
            trusted_notebooks,
            project_starts,
            history_from_file,
            active_layer,
            layer_selection,
            layer_selection_of,
            table_layer,
            table_standalone,
            s3_pending,
            tool,
            measurements,
            topology_errors,
            path,
            opened_package,
            file_identity,
            model_run,
            pending,
            file_outputs,
            terrain_blocks_opening,
            #[cfg(feature = "geolibre")]
            started,
            plugin_runs,
            work,
            #[cfg(not(target_arch = "wasm32"))]
            opening_databases,
            #[cfg(not(target_arch = "wasm32"))]
            missed_opens,
            url_requests,
            policy_work,
            plugin_retries,
            url_waits,
            style_view,
            edit_counts,
            abandoned_open_reads: _,
        } = *a;
        self.constructions = constructions;
        (self.undo, self.redo, self.back, self.forward, self.last_camera) = (undo, redo, back, forward, last_camera);
        self.undo_height = undo_height;
        self.undo_memory.checkpoints = checkpoints;
        self.database_saves = database_saves;
        self.history_projection = history_projection;
        (self.state, self.saved) = (state, saved);
        (self.project_starts, self.history_from_file) = (project_starts, history_from_file);
        (self.trusted_tasks, self.trusted_models, self.trusted_notebooks) = (trusted_tasks, trusted_models, trusted_notebooks);
        (self.active_layer, self.table_layer, self.table_standalone, self.tool) = (active_layer, table_layer, table_standalone, tool);
        self.s3_pending = s3_pending;
        (self.layer_selection, self.layer_selection_of) = (layer_selection, layer_selection_of);
        (self.measurements, self.topology_errors, self.edit_counts) = (measurements, topology_errors, edit_counts);
        (self.path, self.model_run, self.style_view) = (path, model_run, style_view);
        self.opened_package = opened_package;
        self.file_identity = file_identity;
        self.terrain_blocks_opening = terrain_blocks_opening;
        // The replacement's summaries being read for plugin commands stop: its project is gone.
        self.url_waits.stop_every_summary();
        (self.pending, self.plugin_runs, self.plugin_retries, self.url_waits) = (pending, plugin_runs, plugin_retries, url_waits);
        let replaced = std::mem::replace(&mut self.file_outputs, file_outputs);
        self.work = work;
        self.url_requests = url_requests;
        self.restore_policy_work(policy_work);
        #[cfg(not(target_arch = "wasm32"))]
        {
            // The replacement's opens are its own; one it was yet to start goes with it.
            self.opening_databases = opening_databases;
            cmd::connections::given_back(&mut self.opening_databases);
            self.missed_opens = missed_opens;
            self.deferred_databases = None;
        }
        #[cfg(feature = "geolibre")]
        {
            self.started = started;
        }
        replaced
    }

    /// Takes the database layers a project opened in a window read off the frame, once each
    /// database's have landed: says how they opened and asks again for a login refused. Called
    /// each frame.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn notice_landed_databases(&mut self) {
        cmd::connections::notice_landed(self);
    }

    /// Says what reading raster layers' pixels lost when it wasn't said as each was added (pixels
    /// read in place land later: in the browser, a project, an import): what the file's header
    /// left out (`Raster::lost`: a colour table missing or short, GDAL metadata that doesn't
    /// decode), an overview statistics and tools read, a layer read in place that couldn't be
    /// read, and why; and what the header of a cloud-optimised GeoTIFF drawn as a tile layer
    /// leaves out, once that header lands (each date's file of a dated series as it is shown).
    /// Once for each layer's pixels, failure or file, one notice of each kind; the app calls it
    /// each frame. Also reports streamed vector read failures once, naming their linked file
    /// and how to repair it when one is available.
    pub fn notice_landed_rasters(&mut self) {
        // Datum grids that have arrived move what the map draws in a system they shift: its
        // layers are projected again, and drawn.
        let news = crate::grids::news_since(&mut self.grid_news_seen);
        let missed: u64 = news.iter().map(|n| if let crate::grids::News::Missed(m) = n { *m } else { 0 }).sum();
        if missed > 0 {
            self.notify_text(crate::grids::missed_text(missed), false);
        }
        for (text, error) in crate::grids::news_texts(&news) {
            self.notify(text, error);
        }
        for n in &news {
            if let crate::grids::News::Finished { grids, bytes } = n {
                self.notify_text(
                    crate::notice_text::NoticeText::format(
                        if *grids == 1 { "Downloaded {count} datum grid, {size}" } else { "Downloaded {count} datum grids, {size}" },
                        [("count", grids.to_string().into()), ("size", crate::grids::size_text(*bytes).into())],
                    ),
                    false,
                );
            }
            // Its download is over: one tried again (the setting turned on again) is said again.
            if let crate::grids::News::Got { name, .. } | crate::grids::News::Failed { name, .. } = n {
                self.grid_downloads_said.remove(name);
            }
        }
        // A grid that arrived can bring up the next ones the systems in use need.
        // (Missed news may have held one: asking again is harmless, downloads aren't repeated.)
        if news.iter().any(|n| matches!(n, crate::grids::News::Got { .. } | crate::grids::News::Missed(_))) {
            self.want_grids_in_use();
        }
        let grids = rustgis_data::raster::crs::grid_generation();
        if grids != self.grid_generation {
            self.grid_generation = grids;
            self.touch_all_geometry();
        }
        cmd::terrain_blocks::landed(self);
        // A layer not drawn takes here a conversion made again for it off the frame, so what it
        // lost or why it failed is said, and saved, without it being drawn (#4605). A failure is
        // kept on its source, which says it below.
        #[cfg(not(target_arch = "wasm32"))]
        for layer in self.project.maps.iter_mut().flat_map(|map| &mut map.layers) {
            if layer.source.as_ref().is_some_and(rustgis_map::source::SourceLayer::reconversion_landed)
                && let Err(e) = layer.open_saved_source(false)
            {
                log::warn!("{}: {e}", layer.name);
            }
        }
        self.notice_landed_pixels();
        // The frame that installed a raster a project's open read after it showed adds its files to
        // that open's log entry.
        self.apply_landed_open_inputs(true);
        cmd::raster::say_landed_reliefs(self);
        // From frames too: a system a frame first drew needs no command after it to be said.
        self.say_grid_notes_now_and_then();
    }

    /// [`Self::notice_landed_rasters`] but for the datum grids, which a command says itself.
    fn notice_landed_pixels(&mut self) {
        // Streamed vector windows land after project opening too. Check each installed read
        // once, keeping the same counted notice channel as retained resident expressions.
        let mut landed = Vec::new();
        let mut dates: Vec<rustgis_data::loss::Note> = Vec::new();
        let mut not_utf8 = Vec::new();
        let mut converted = Vec::new();
        let mut source_errors = notice_text::SourceFailures::default();
        let mut address_errors = notice_text::SourceFailures::default();
        for map in &mut self.project.maps {
            for layer in &mut map.layers {
                // Only a source with a local file, or converted from an address, is said here; others
                // keep their error for their own reports.
                if let Some(source) = &mut layer.source
                    && source.linked_file().is_some()
                    && let Some(error) = source.error_unsaid()
                    && let Some(path) = source.linked_file()
                {
                    source_errors.push(&error, format!("{}: {path}", layer.name));
                }
                if let Some(source) = layer.source.as_mut().filter(|source| source.converted_from_address())
                    && let Some(error) = source.error_unsaid()
                {
                    address_errors.push(&error, layer.name.clone());
                }
                // Values that couldn't be read as their field's type, once for a layer read in place.
                let (unread, rounded) = layer.source.as_mut().map(|source| source.take_unread_dates()).unwrap_or_default();
                if let Some((note, lead)) = unread {
                    dates.push(note.map_text(|note| format!("{}: {lead} (Load All Features counts them all); so far, {note}", layer.name)));
                }
                if let Some(note) = rounded {
                    // The note says whether they are date-times or numbers.
                    dates.push(note.map_text(|note| format!("{}: so far, {note} (Load All Features counts them all)", layer.name)));
                }
                if let Some(note) = layer.source.as_mut().and_then(|source| source.take_null_text()) {
                    dates.push(note.map_text(|note| {
                        format!(
                            "{}: some text values written as Null in it show as empty (Load All Features counts them all); so far, {note}",
                            layer.name
                        )
                    }));
                }
                if let Some(note) = layer.source.as_mut().and_then(|source| source.take_not_utf8()) {
                    let text = notice_text::NoticeText::format(
                        "{name}: so far, {note} (Load All Features counts them all)",
                        [("name", layer.name.clone().into()), ("note", note.text.into())],
                    );
                    not_utf8.push((note.loss, text));
                }
                // What else the map's reads of it lost or assumed, each kind once for its opening.
                for note in layer.source.as_mut().map(|source| source.take_read_notes()).unwrap_or_default() {
                    dates.push(note.prefixed(&layer.name));
                }
                // What a conversion made again as it opened off the frame lost (#4605).
                let notes = layer.source.as_mut().map(|source| source.take_conversion_notes()).unwrap_or_default();
                if !notes.is_empty() {
                    converted.push((layer.name.clone(), notes));
                }
                if layer.source.as_mut().is_some_and(|source| source.take_display_news()) {
                    landed.push(&*layer);
                }
            }
        }
        if let Some(message) = cmd::design::display_area_messages(landed.into_iter()) {
            self.notify(message, false);
        }
        for note in dates {
            self.say(note);
        }
        for note in cmd::project::conversion_notices(converted) {
            self.say(note);
        }
        // A conversion made again off the frame that failed, its saved one shown instead (#5113).
        cmd::project::say_conversion_fallbacks(self);
        for (loss, note) in not_utf8 {
            match loss {
                Some(code) => self.notify_loss(code, note),
                None => self.notify_text(note, false),
            }
        }
        for message in source_errors.notices(true).chain(address_errors.notices(false)) {
            // The layers stay without their data, so `--strict` stops on it like the other kinds;
            // Warning matches the other `dropped.unreadable-layer` notices because the project
            // still opens and the affected layer is listed under Needs attention (#4792).
            self.publish_text(
                notice_text::NoticeText::SourceAttention(Box::new(message)),
                rustgis_data::diagnostics::Severity::Warning,
                Some(rustgis_data::loss::LossCode::DroppedUnreadableLayer),
            );
        }
        let (mut lost, mut held, mut dropped_failed, mut drawing_failed, mut dropped) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let mut preview_notices = Vec::new();
        let mut assumed_rgb = 0u32;
        // A file read whole off the window failed among them: not said to be read in place.
        let mut whole_dropped = false;
        let mut whole_drawing = false;
        // What the reads of a project's open observed as they landed, for its log entry.
        let mut landed_inputs = Vec::new();
        // Rasters whose file is read as the other kind than their map's (#1971).
        let mut misplaced = Vec::new();
        for m in &mut self.project.maps {
            let drawing = m.projection == rustgis_map::Projection::Engineering;
            for l in &mut m.layers {
                let Some(rl) = &mut l.raster else { continue };
                rl.poll_preview_hold();
                // A read of the project's open that landed goes in its log, its pixels kept or not.
                if let Some((read_id, landed)) = rl.take_landed_inputs()
                    && let Some(path) = rl.path.clone()
                {
                    landed_inputs.push(project_log::LandedOpenInput::new(self.opened, read_id, path, landed));
                }
                // A file read again, however it landed (a project opened, a map imported, a read in
                // the background, a reload), that is a local engineering drawing on a map with a
                // place on the globe, or the other way round, isn't shown there: said, and left out
                // of the map until it is added to one of its own. The project keeps it as saved.
                if let Some(why) = cmd::navigate::raster_kind_refused(drawing, &l.name, rl) {
                    rl.error = Some(why.clone());
                    rl.kind_refused = true;
                    // Said here, with its code, not again as a read that failed.
                    let _ = rl.error_unsaid();
                    rl.data = None;
                    misplaced.push((l.name.clone(), why));
                    continue;
                }
                if let Some(e) = rl.error_unsaid() {
                    // Tell apart rasters left out of the map (no drawing grid installed) from
                    // those that still draw (e.g. a failed or cancelled preview overview) (#4792).
                    if rl.drawing_grid().is_some() {
                        whole_drawing |= !rl.reads_in_place();
                        drawing_failed.push((l.name.clone(), e));
                    } else {
                        whole_dropped |= !rl.reads_in_place();
                        dropped_failed.push((l.name.clone(), e));
                    }
                }
                let dropped_here = rl.dropped_unsaid();
                if !dropped_here.is_empty() {
                    dropped.push((l.name.clone(), dropped_here));
                }
                assumed_rgb = assumed_rgb.saturating_add(u32::from(rl.assumed_rgb_unsaid()));
                if rl.take_landed_preview() {
                    preview_notices.extend(cmd::raster::take_read_notices(&l.name, rl, None));
                    continue;
                }
                // Its overview failed or was cancelled: what reading its header lost, said once.
                if let Some(grid) = rl.take_dropped_preview() {
                    lost.extend(grid.lost.iter().cloned().map(|what| (l.name.clone(), what)));
                }
                let (in_place, tiled) = (rl.reads_in_place(), rl.tiled);
                lost.extend(rl.lost_unsaid().into_iter().map(|what| (l.name.clone(), what)));
                let Some(d) = rl.pixels_unsaid() else { continue };
                if let Some(what) = in_place.then(|| in_place_overview(&d, tiled)).flatten() {
                    held.push((l.name.clone(), what));
                }
            }
        }
        match &misplaced[..] {
            [] => {}
            [(_, one)] => {
                self.say(rustgis_data::loss::Note::loss(rustgis_data::loss::LossCode::DroppedUnreadableLayer, one.clone()));
            }
            many => {
                let names: Vec<String> = many.iter().map(|(n, _)| n.clone()).collect();
                self.say(rustgis_data::loss::Note::loss(
                    rustgis_data::loss::LossCode::DroppedUnreadableLayer,
                    format!(
                        "{} raster layers aren't shown because their files are the other kind than their map's: {}: add each to a map of its own",
                        many.len(),
                        names_said(&names)
                    ),
                ));
            }
        }
        // A cloud-optimised GeoTIFF drawn as a tile layer (a dated series, a data cube's file,
        // AlphaEarth) whose header wasn't in as it was added (the browser, a project opened):
        // what its header leaves out, as adding it says it, once its header lands. Its header is
        // asked for by the map drawing or exporting it, or by adding it, not here: a layer the map
        // doesn't draw starts no read. A dated series' other dates' files it has shown (the slider
        // moved on before a header landed, an export of the time steps) are looked at again only
        // when a header has landed since the last look; those then neither said nor being read
        // (not asked for yet: the slider passed over them, or their tiles still wait their turn)
        // are let go, so the list holds only reads under way. A date let go draws nothing until it
        // is shown again, and is said then, as the date shown.
        use render::rustgis_tiles::cog;
        let landed = cog::landed_count();
        let look_back = landed != self.cog_headers_seen;
        self.cog_headers_seen = landed;
        for m in &mut self.project.maps {
            for t in m.tiles.iter_mut().filter(|t| t.kind == rustgis_map::tiles::TileKind::Cog) {
                // How each address is read, looked up before the layer is changed below.
                let files = t.public_files();
                let shown = t.headers_shown.iter().chain([&t.url]).filter(|u| files.contains(rustgis_map::tiles::file_of(u)));
                let public: std::collections::HashSet<String> = shown.cloned().collect();
                let anonymous = t.anonymous;
                let fetch = |u: &str| crate::service_logins::fetch_url(anonymous || public.contains(u), u);
                // The address shown now, while its header is being read, is kept among those shown,
                // whatever showed it (a dated series added, its project opened).
                let dated = t.time_url.is_some() || !t.time_urls.is_empty();
                if dated && cog::info_loading(&fetch(&t.url)) {
                    t.note_shown();
                }
                let back = look_back.then_some(t.headers_shown.iter().filter(|u| **u != t.url)).into_iter().flatten();
                // By its file: a look changed at the address's end (`#bands=…`) reads no new header.
                let mut hits = Vec::new();
                for address in std::iter::once(&t.url).chain(back) {
                    let file = cog::split(address).0;
                    if t.headers_said.iter().any(|f| f == file) || hits.iter().any(|(f, _, _, _): &(String, _, _, _)| f == file) {
                        continue;
                    }
                    let Some(info) = cog::info_landed(&fetch(address)) else { continue };
                    hits.push((file.to_string(), cmd::layer::cog_tile_where(t, address), info, cog::split(address).1));
                }
                for (file, shown, info, look) in hits {
                    t.headers_said.push(file);
                    lost.extend(cmd::layer::cog_tile_losses(&info, &look).into_iter().map(|line| (shown.clone(), line)));
                }
                if look_back {
                    // Kept while unsaid and shown now (its read may start as it is drawn), being
                    // read, or landed since this look (said on the next).
                    let (said, now) = (&t.headers_said, &t.url);
                    t.headers_shown.retain(|u| {
                        !said.iter().any(|f| f == cog::split(u).0)
                            && (u == now || cog::info_loading(&fetch(u)) || cog::info_landed(&fetch(u)).is_some())
                    });
                }
            }
        }
        // What a header left out, as adding the layer says it (one notice a kind, with counts).
        cmd::raster::say_losses(self, lost);
        for notice in preview_notices {
            self.say_read(notice);
        }
        self.notify_counted(
            Some(rustgis_data::loss::LossCode::AssumedBandColours),
            "{n} raster layer(s) use an assumed RGB mapping. See the band choices in Symbology.",
            assumed_rgb,
        );
        // The browser uses its own trust; only native clients can fall back.
        #[cfg(not(target_arch = "wasm32"))]
        self.notice_trust();
        if !dropped.is_empty() {
            let mut kinds: Vec<&str> = dropped.iter().flat_map(|(_, k)| k.iter().copied()).collect();
            kinds.sort_unstable();
            kinds.dedup();
            let names: Vec<String> = dropped.iter().map(|(n, _)| n.clone()).collect();
            self.notify(
                format!(
                    "{} COG tile layer(s) opened as raster layers read in place, which have no {}: not kept for {}",
                    dropped.len(),
                    kinds.join(", "),
                    names_said(&names)
                ),
                false,
            );
        }
        // Stashed, not added here: the open's own entry isn't written until its command ends.
        self.landed_open_inputs.extend(landed_inputs);
        let failure_text = |entries: &[(String, String)], whole: bool| -> Option<String> {
            let how = if whole { "" } else { " in place" };
            match entries {
                [] => None,
                [(one, e)] => Some(format!("{}: couldn't be read{how}: {e}", clip(one, 80))),
                many => {
                    let names: Vec<String> = many.iter().map(|(n, _)| n.clone()).collect();
                    Some(format!("{} raster layers couldn't be read{how}: {}", many.len(), names_said(&names)))
                }
            }
        };
        if let Some(text) = failure_text(&dropped_failed, whole_dropped) {
            // Left out of the map (no drawing grid): Warning with `dropped.unreadable-layer`,
            // kept off the transient toast because Needs attention lists the layer (#4792).
            self.publish_text(
                notice_text::NoticeText::SourceAttention(Box::new(text.into())),
                rustgis_data::diagnostics::Severity::Warning,
                Some(rustgis_data::loss::LossCode::DroppedUnreadableLayer),
            );
        }
        if let Some(text) = failure_text(&drawing_failed, whole_drawing) {
            // Still draws (e.g. failed or cancelled preview overview): uncoded toast as before (#4792).
            self.notify(text, true);
        }
        match &held[..] {
            [] => {}
            [(one, what)] => self.notify(format!("{}: {what}", clip(one, 80)), false),
            many => {
                let names: Vec<String> = many.iter().map(|(n, _)| n.clone()).collect();
                self.notify(
                    format!(
                        "{} rasters are read in place: the map draws them at full resolution as it needs it, while statistics, histograms and raster tools read an overview of each: {}",
                        many.len(),
                        names_said(&names)
                    ),
                    false,
                )
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn notify_source_attention(&mut self, text: notice_text::NoticeText) {
        self.notify_text(notice_text::NoticeText::SourceAttention(Box::new(text)), true);
    }

    /// Says once a session that native HTTPS trusts the bundled Mozilla roots, as a Linux or BSD
    /// system with no CA certificates and no `SSL_CERT_FILE` or `SSL_CERT_DIR` makes it
    /// ([`rustgis_data::http::bundled_roots`]): the trust source was assumed, not the system's.
    /// Checked after each command and each frame (with [`Session::notice_landed_rasters`]), as the
    /// clients are first made when a request is; a reader of the notices that runs no command (the
    /// Python package) calls it first, as a client made on a background thread chooses the trust.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn notice_trust(&mut self) {
        self.say_bundled_roots(rustgis_data::http::bundled_roots());
    }

    #[cfg_attr(target_arch = "wasm32", expect(dead_code, reason = "native HTTPS only: the browser checks certificates itself"))]
    fn say_bundled_roots(&mut self, bundled: bool) {
        if bundled && !self.bundled_roots_said {
            self.bundled_roots_said = true;
            // Android: the bundled roots are the only source yet (`rustgis_data::http`).
            #[cfg(target_os = "android")]
            self.warn(
                "HTTPS servers are checked against the Mozilla roots bundled with RustGIS, not this device's own certificates: a server trusted only by a certificate installed on the device is refused",
            );
            #[cfg(not(target_os = "android"))]
            self.warn(
                "This system has no CA certificates, so HTTPS servers are checked against the Mozilla roots bundled with RustGIS: install the system's CA certificates (or set SSL_CERT_FILE or SSL_CERT_DIR) to use its trust instead",
            );
        }
    }

    /// Installs point clouds and other pending local vector opens (such as FlatGeobuf date scans)
    /// whose opening runs off the frame. Headless sessions need their extents, counts and opening
    /// notes immediately; window sessions take the opens as they draw. All pending sources share
    /// one deadline, reusing `rustgis_data::raster::IN_PLACE_WAIT` on purpose.
    fn wait_in_place_point_clouds(project: &mut Project, in_place_wait: bool) -> Result<Vec<String>, String> {
        #[cfg(not(target_arch = "wasm32"))]
        if in_place_wait {
            use rustgis_data::source::remote::{check_still, current_still};

            let deadline = web_time::Instant::now() + rustgis_data::raster::IN_PLACE_WAIT;
            let mut warnings = Vec::new();
            let still = current_still();
            for l in project.maps.iter_mut().flat_map(|m| &mut m.layers) {
                if let Some(src) = l.source.as_mut().filter(|src| {
                    (src.reopens_assigned_point_cloud() && !src.is_open() && src.is_pending())
                        || (src.local_opening() && !src.saved_conversion_opening())
                }) {
                    let point_cloud = src.reopens_assigned_point_cloud();
                    let result = src.wait_open_in_place(deadline.saturating_duration_since(web_time::Instant::now()));
                    // Revocation fails the command. An unreadable or timed-out layer is reported.
                    check_still(&still)?;
                    if point_cloud && let Err(error) = result {
                        warnings.push(format!("{}: {error}", l.name));
                    }
                }
            }
            return Ok(warnings);
        }
        #[cfg(target_arch = "wasm32")]
        let _ = (project, in_place_wait);
        Ok(Vec::new())
    }

    /// Finishes the background source and raster reads started by an import where the session
    /// waits for them. A window session installs those results as the map draws.
    pub(crate) fn wait_in_place_reads(&mut self) -> Result<(), String> {
        for warning in Self::wait_in_place_point_clouds(&mut self.project, self.in_place_wait)? {
            self.warn(warning);
        }
        self.wait_in_place_raster_reads();
        Ok(())
    }

    /// Waits for the overviews of the rasters read in place that a project, an import or a layer
    /// file began reading together (see [`crate::project::read_in_place`]), where the session
    /// waits for them ([`Session::in_place_wait`]: natively, two minutes at most for all); where
    /// it doesn't, they land as the map draws. Failing is the layer's to say (see
    /// [`Session::notice_landed_rasters`]).
    pub(crate) fn wait_in_place_raster_reads(&mut self) {
        if !self.in_place_wait {
            return;
        }
        // Every map's at once: one wait bounds them all, not each map's in turn.
        let mut named: Vec<(String, &mut rustgis_map::raster::RasterLayer)> = self
            .project
            .maps
            .iter_mut()
            .flat_map(|m| m.layers.iter_mut())
            .filter_map(|l| {
                let name = l.name.clone();
                let rl = l.raster.as_mut()?;
                rl.reads_in_place().then_some((name, rl))
            })
            .collect();
        let mut layers: Vec<&mut rustgis_map::raster::RasterLayer> = named.iter_mut().map(|(_, rl)| &mut **rl).collect();
        for (i, e) in rustgis_map::raster::wait_for_reads(&mut layers) {
            if let Some((name, _)) = named.get(i) {
                log::warn!("{name}: {e}");
            }
        }
    }

    /// Reads again the overview of a raster layer read in place whose read failed, once its wait
    /// is over: a minute, or what its server's `Retry-After` said, as a tile or a file's header is
    /// read again (see `rustgis_tiles::cache::retry_wait`), doubled each time it fails again,
    /// within the hour (`cache::backoff`: a file that never reads isn't asked for every minute all
    /// session); until then the map is asked to draw again when the wait is over. The app calls it
    /// each frame, with [`Session::notice_landed_rasters`], and [`Session::run`] after each command
    /// (a session that doesn't draw, the command line or Python, asks again that way); the pixels
    /// land as the map draws, or are waited for where the session waits for reads in place
    /// ([`Session::in_place_wait`]). Whether a read was started.
    pub fn read_in_place_again(&mut self) -> bool {
        use render::rustgis_tiles::cache;
        if !self.policy_ingress_idle() || self.depth > 0 {
            return false;
        }
        let mut started = false;
        for m in &mut self.project.maps {
            for l in &mut m.layers {
                let anon = l.anonymous;
                let Some(rl) = &mut l.raster else { continue };
                rl.anonymous |= anon;
                let Some((e, at, failures)) = rl.read_failure() else { continue };
                let wait = cache::backoff(cache::retry_wait(e, cache::RETRY), failures);
                if at.elapsed() < wait {
                    cache::notify_at(at + wait);
                } else {
                    rl.read_again();
                    started = true;
                }
            }
        }
        self.in_place_retried |= started;
        started
    }

    /// Records `src` in the Data Sources pane's Recent list ([`sources::Sources::note`]), and says
    /// any value it left out because, beside the source as now listed, it holds a secret.
    pub fn note_source(&mut self, src: sources::Source) {
        let before = self.sources.secrets_left_out();
        let replaced = self.sources.replaced_details();
        self.sources.note(src);
        self.say_replaced_source_details(self.sources.replaced_details().saturating_sub(replaced));
        let left_out = self.sources.secrets_left_out().saturating_sub(before);
        if left_out > 0 {
            self.notify(sources::secrets_notice(left_out), false);
        }
    }

    pub fn notify(&mut self, text: impl Into<String>, error: bool) {
        use rustgis_data::diagnostics::Severity;
        self.notice(text.into(), if error { Severity::Error } else { Severity::Info });
    }

    /// Runs `run` saying each notice that isn't a loss or an error once, however many times it
    /// is given.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn saying_once<R>(&mut self, run: impl FnOnce(&mut Session) -> R) -> R {
        let outer = self.said_once.replace(Default::default());
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(self)));
        self.said_once = outer;
        result.unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    }

    /// A notice about a file or database write that has committed, not a pending delivery or
    /// an in-memory edit. It follows the ordinary redaction, bounds and diagnostics path, but
    /// survives a later enclosing command's rollback.
    pub(crate) fn notify_written(&mut self, text: impl Into<String>) {
        let mark = self.notice_mark();
        self.notify(text, false);
        self.retain_written_notices(mark);
    }

    /// Says that the last notice is about `field` of `layer`, whose date-times were taken as UTC
    /// ([`Notice::unzoned`]).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn offer_time_zone(&mut self, layer: u32, field: &str) {
        let instance = self.map().layer(layer).map(rustgis_map::Layer::instance_id);
        if let (Some(instance), Some(notice)) = (instance, self.notices.iter_mut().next_back()) {
            notice.unzoned = Some((instance, field.to_string()));
        }
    }

    /// Marks only the still-kept notices since `mark` as describing a confirmed external
    /// write. Call after commit, including for preparation losses published before it. A
    /// failed write or queued browser download must not retain its preparation notices.
    pub(crate) fn retain_written_notices(&mut self, mark: u64) {
        let n = usize::try_from(self.notices_given.saturating_sub(mark)).unwrap_or(usize::MAX).min(self.notices.len());
        let start = self.notices.len() - n;
        for notice in self.notices.iter_mut().skip(start) {
            notice.written = true;
        }
    }

    /// Whether command `id` makes or changes data, whose coordinates a conversion places: one
    /// that changes the project or writes or reads files (an export, a package), or a plugin's.
    /// Not the app's own (`ui.*`), nor one that only shows the map (a zoom draws through the same
    /// conversions). A conversion that only places the camera (the map's projection, a map
    /// link's) or checks is left unnoted where it is made.
    pub(crate) fn converts_data(&self, id: &str) -> bool {
        if id.starts_with("ui.") {
            return false;
        }
        id.starts_with(rustgis_plugins::PREFIX)
            || self.registry.get(id).is_some_and(|spec| {
                spec.changes_project() || spec.effects.contains(policy::Effect::Files) || spec.effects.contains(policy::Effect::Replaces)
            })
    }

    /// Notes, for the [`Self::say_grid_notes`] that follows, the systems a command's data went
    /// through that a missing datum grid placed (`converted`, as
    /// [`rustgis_data::raster::crs::take_approximated`] gives them, decided where they were
    /// converted): those not said yet are said in full, without asking again whether they need a
    /// grid (one may have arrived since), and those said before are counted in the same notice,
    /// so a command's own notices (Python's, MCP's, `--strict`) hold its loss, once.
    pub(crate) fn note_grid_conversions(&mut self, converted: &[(String, String)]) {
        for (def, label) in converted {
            if self.crs_notes_said.contains(def) {
                if !self.grid_again.contains(def) {
                    self.grid_again.push(def.clone());
                }
            } else if !self.grid_approximated.iter().any(|(d, _)| d == def) {
                self.grid_approximated.push((def.clone(), label.clone()));
            }
        }
    }

    /// Says, once per system, that a coordinate system this project uses (a map's projection, a
    /// layer's or a raster's) or a command used (an export's target, on its worker thread too)
    /// needed a datum grid RustGIS doesn't have, so a less accurate transformation placed it:
    /// after the command, or the frame, that first used it, in one notice with their count.
    fn say_grid_notes(&mut self) {
        use rustgis_data::raster::crs::{definition_and_label, grid_notes_text, needs_a_missing_grid, take_used};
        // What a command used beyond its layers and maps: on this thread (an export's target
        // system, a grid's, a calculation's), and on a background export's.
        let mut used = take_used();
        used.append(&mut self.crs_used_elsewhere);
        // Those a command's data went through that a missing grid placed then
        // ([`Self::note_grid_conversions`]): said without asking again.
        let approximated = std::mem::take(&mut self.grid_approximated);
        let (heights_again, again): (Vec<String>, Vec<String>) =
            std::mem::take(&mut self.grid_again).into_iter().partition(|key| rustgis_data::raster::crs::is_of_heights(key));
        let again = again.len();
        // Heights said before, as heights and not places, in the one notice of the loss.
        let with_heights = |notice: Option<notice_text::NoticeText>| {
            use notice_text::NoticeText;
            let key = match heights_again.len() {
                0 => return notice,
                1 => "{count} conversion of heights used a less accurate geoid model or transformation, for want of a grid, as said before",
                _ => {
                    "{count} conversions of heights used a less accurate geoid model or transformation, for want of a grid, as said before"
                }
            };
            let heights = NoticeText::format(key, [("count", heights_again.len().to_string().into())]);
            Some(match notice {
                Some(notice) => NoticeText::format("{notice}. {heights}", [("notice", notice), ("heights", heights)]),
                None => heights,
            })
        };
        // Each form a key of its own, to be translated whole.
        let (also, short) = if again == 1 {
            (
                "{notice}; {count} coordinate system said before placed this data too",
                "{count} coordinate system placed this data by a less accurate datum transformation, for want of a grid, as said before",
            )
        } else {
            (
                "{notice}; {count} coordinate systems said before placed this data too",
                "{count} coordinate systems placed this data by a less accurate datum transformation, for want of a grid, as said before",
            )
        };
        used.extend(approximated.iter().cloned());
        // Each system once: this runs after every frame.
        let mut codes: Vec<&str> = Vec::new();
        let mut systems: Vec<rustgis_data::raster::Crs> = Vec::new();
        for map in &self.project.maps {
            if let rustgis_map::Projection::Custom(code) = &map.projection
                && !codes.contains(&code.as_str())
            {
                codes.push(code);
            }
            for layer in &map.layers {
                // A preview's grid too: its overview may still be on its way.
                let raster = layer.raster.as_ref().and_then(|r| r.drawing_grid()).map(|r| r.crs);
                for crs in layer.dataset.crs.into_iter().chain(raster) {
                    if !systems.contains(&crs) {
                        systems.push(crs);
                    }
                }
            }
        }
        // A map's projection under the key its transformer is kept by (an ESRI code's catalog
        // WKT, else its PROJ definition), as `systems_in_use` keys it too.
        used.extend(codes.into_iter().filter_map(|code| {
            let (def, label) = rustgis_map::projection::lookup(code).ok()?;
            Some((rustgis_map::projection::transformer_key(&def, &label), label))
        }));
        used.extend(systems.into_iter().filter_map(definition_and_label));
        // By definition: two typed systems share a label ("Custom PROJ").
        let mut found: Vec<(String, String)> = Vec::new();
        for (def, label) in used {
            if !found.iter().any(|(d, _)| *d == def)
                && !self.crs_notes_said.contains(&def)
                && (approximated.iter().any(|(d, _)| *d == def) || needs_a_missing_grid(&def))
            {
                found.push((def, label));
            }
        }
        // Without a limit: each system is said once, and their number is bounded by the tables
        // and the custom systems a run keeps.
        if !found.is_empty() {
            let labelled = |heights: bool| -> Vec<String> {
                let of = found.iter().filter(|(d, _)| rustgis_data::raster::crs::is_of_heights(d) == heights);
                of.map(|(_, label)| label.clone()).collect()
            };
            let (labels, heights) = (labelled(false), labelled(true));
            // What gets the grids: the downloads started for them, when the user has them on,
            // else where to turn them on, where this front end has the setting.
            // The systems behind them, by definition, for downloading the grids a note says are missing.
            let behind = self.systems_in_use();
            // And the direct operations between two systems a command converted between (an
            // export from a layer's system to another) and conversions of heights, whose grids are
            // their own.
            let pairs: Vec<(&str, rustgis_data::raster::crs::GridsOf)> =
                found.iter().filter_map(|(d, _)| Some((d.as_str(), rustgis_data::raster::crs::noted_under(d)?))).collect();
            for (key, _) in &pairs {
                if !self.grid_needs.iter().any(|k| k == key) {
                    self.grid_needs.push(key.to_string());
                }
            }
            let mut coming: Vec<String> = Vec::new();
            let wanted = behind
                .iter()
                .filter(|(def, _)| found.iter().any(|(d, _)| d == def))
                .flat_map(|(_, crs)| crate::grids::want(*crs))
                .chain(pairs.iter().flat_map(|(_, of)| crate::grids::want_of(of)));
            for name in wanted {
                if !coming.contains(&name) {
                    coming.push(name);
                }
            }
            if !coming.is_empty() {
                self.attempt.reach = self.attempt.reach.with(policy::Effect::Network);
            }
            let tail = if !self.offers_grid_downloads {
                String::new()
            } else if crate::grids::enabled() && !coming.is_empty() {
                // Said here: not again by the next ask while they are under way.
                self.sync_grid_turns();
                self.grid_downloads_said.extend(coming.iter().cloned());
                format!(". RustGIS is downloading {}", names_said(&coming))
            } else if crate::grids::enabled()
                && found.iter().all(|(d, _)| behind.iter().any(|(b, _)| b == d) || pairs.iter().any(|(p, _)| p == d))
            {
                ". None of the grids they need can be downloaded from PROJ's grid server now".to_string()
            } else if crate::grids::enabled() {
                // A system only a command used (an export's target): its grids aren't asked for
                // here, so whether they can be downloaded isn't known.
                String::new()
            } else if behind
                .iter()
                .any(|(d, crs)| found.iter().any(|(f, _)| f == d) && !rustgis_data::raster::crs::missing_grids(*crs).is_empty())
                || pairs.iter().any(|(_, of)| !of.missing().is_empty())
            {
                ". Settings › Datum Grids › Download Datum Grids gets them from PROJ's grid server".to_string()
            } else {
                // None PROJ's grid server has openly, or a system only a command used: the
                // setting wouldn't (or can't be known to) bring them.
                String::new()
            };
            // A few named, each cut, and the rest counted: the notice stays short however many.
            let places = (!labels.is_empty()).then(|| notice_text::NoticeText::from(grid_notes_text(labels.len(), &names_said(&labels))));
            let heights = (!heights.is_empty()).then(|| {
                notice_text::NoticeText::format(
                    "Heights converted ({names}): the most accurate geoid model or transformation needs a grid RustGIS doesn't have yet, so the next one was used, and they are less accurate",
                    [("names", notice_text::NoticeText::list_capped(heights.iter().map(|label| heights_said(label)).collect()))],
                )
            });
            let said = match (places, heights) {
                (Some(places), Some(heights)) => {
                    notice_text::NoticeText::format("{places}. {heights}", [("places", places), ("heights", heights)])
                }
                (places, heights) => places.or(heights).unwrap_or_else(|| String::new().into()),
            };
            // Those said before that the command went through again are counted in it: one
            // notice of the loss per command.
            let full = if tail.is_empty() {
                said
            } else {
                notice_text::NoticeText::format("{notice}{tail}", [("notice", said), ("tail", tail.into())])
            };
            let text = match again {
                0 => full,
                _ => notice_text::NoticeText::format(also, [("notice", full), ("count", again.to_string().into())]),
            };
            if let Some(text) = with_heights(Some(text)) {
                self.notify_loss(rustgis_data::loss::LossCode::ApproximatedTransformation, text);
            }
            self.crs_notes_said.extend(found.into_iter().map(|(def, _)| def));
        } else {
            let places = (again > 0).then(|| notice_text::NoticeText::format(short, [("count", again.to_string().into())]));
            if let Some(text) = with_heights(places) {
                self.notify_loss(rustgis_data::loss::LossCode::ApproximatedTransformation, text);
            }
        }
        let (failed, shown) = rustgis_data::raster::crs::rebuild_failures_since(&mut self.rebuild_failures_seen);
        if failed > 0 {
            use notice_text::NoticeText;
            // Those named, and the rest counted; with none named (all past those kept by name),
            // the count alone. The names are the systems' own text, never translated.
            let key = match (failed == 1, shown.is_empty(), failed > shown.len()) {
                (true, false, _) => {
                    "{count} coordinate system couldn't be built again with the datum grids that arrived, so it goes on without it: {names}"
                }
                (true, true, _) => {
                    "{count} coordinate system couldn't be built again with the datum grids that arrived, so it goes on without it"
                }
                (false, true, _) => {
                    "{count} coordinate systems couldn't be built again with the datum grids that arrived, so they go on without them"
                }
                (false, false, false) => {
                    "{count} coordinate systems couldn't be built again with the datum grids that arrived, so they go on without them: {names}"
                }
                (false, false, true) => {
                    "{count} coordinate systems couldn't be built again with the datum grids that arrived, so they go on without them: {names} and {more} more"
                }
            };
            let text = NoticeText::format(
                key,
                [
                    ("count", failed.to_string().into()),
                    ("names", shown.join(", ").into()),
                    ("more", (failed - shown.len()).to_string().into()),
                ],
            );
            // As the note of a missing grid: it goes on as it was, places may be off.
            self.notify_text(text, false);
        }
        if rustgis_data::raster::crs::take_unnamed_grid_need() {
            self.notify(
                "A coordinate system that RustGIS can't name, one of the thousands used this run, needed a datum grid RustGIS doesn't have yet, so the next transformation was used; places may be metres off",
                false,
            );
        }
    }

    /// Forgets the downloads said when the setting was turned on again since: those dropped when
    /// it was turned off are said again when asked for again.
    fn sync_grid_turns(&mut self) {
        let turns = crate::grids::turns();
        if turns != self.grid_turns {
            self.grid_turns = turns;
            self.grid_downloads_said.clear();
        }
    }

    /// The coordinate systems the project's maps are drawn in and their layers are in, with the
    /// definitions their transformers are kept under.
    fn systems_in_use(&self) -> Vec<(String, rustgis_data::raster::Crs)> {
        use rustgis_data::raster::crs::definition_and_label;
        let mut out: Vec<(String, rustgis_data::raster::Crs)> = Vec::new();
        let mut add = |def: String, crs: rustgis_data::raster::Crs| {
            if !out.iter().any(|(d, _)| *d == def) {
                out.push((def, crs));
            }
        };
        for map in &self.project.maps {
            if let rustgis_map::Projection::Custom(code) = &map.projection
                && let (Ok((def, label)), Ok(crs)) = (rustgis_map::projection::lookup(code), rustgis_data::raster::Crs::parse(code))
            {
                // Under the key its grid note is found by (`say_grid_notes`).
                add(rustgis_map::projection::transformer_key(&def, &label), crs);
            }
            for layer in &map.layers {
                let raster = layer.raster.as_ref().and_then(|r| r.drawing_grid()).map(|r| r.crs);
                for crs in layer.dataset.crs.into_iter().chain(raster) {
                    if let Some((def, _)) = definition_and_label(crs) {
                        add(def, crs);
                    }
                }
            }
        }
        out
    }

    /// Starts downloading the datum grids the systems in use need, and those of the conversions
    /// between two systems and of heights a grid note named, when downloads are on (the
    /// setting turned on, a grid that arrived and brings up the next), and says which: the names of
    /// those on their way.
    pub fn want_grids_in_use(&mut self) -> Vec<String> {
        let mut coming: Vec<String> = Vec::new();
        let systems = self.systems_in_use().into_iter().flat_map(|(_, crs)| crate::grids::want(crs));
        // And those of the conversions between two systems, and of heights, a note named.
        let pairs =
            self.grid_needs.iter().filter_map(|key| rustgis_data::raster::crs::noted_under(key)).flat_map(|of| crate::grids::want_of(&of));
        for name in systems.chain(pairs).collect::<Vec<_>>() {
            if !coming.contains(&name) {
                coming.push(name);
            }
        }
        // Each grid's download said once: a later ask finds those still coming.
        self.sync_grid_turns();
        let new: Vec<String> = coming.iter().filter(|n| !self.grid_downloads_said.contains(*n)).cloned().collect();
        if !new.is_empty() {
            self.notify(format!("Downloading the datum grids {} from PROJ's grid server", names_said(&new)), false);
            self.grid_downloads_said.extend(new);
        }
        coming
    }

    /// [`Self::say_grid_notes`] from the frame path: at most once a second, as a frame comes many
    /// times a second and a system first drawn waits no longer than that to be said.
    fn say_grid_notes_now_and_then(&mut self) {
        let due = self.grid_notes_checked.is_none_or(|at| at.elapsed() >= std::time::Duration::from_secs(1));
        self.frame_notes_owed = !due;
        if due {
            self.grid_notes_checked = Some(web_time::Instant::now());
            self.say_frame_notes();
        }
    }

    /// What the frame path checks for now and then: the datum grids a frame found missing, the
    /// places a layer drawn couldn't give, a full table of web addresses.
    fn say_frame_notes(&mut self) {
        self.say_grid_notes();
        self.say_unplaced();
        self.say_public_only_full();
    }

    /// Says what a frame found but left for its next check ([`Self::say_grid_notes_now_and_then`]),
    /// so it isn't said after, and counted as a loss of, the next command. A caller that reports
    /// the notices or losses of one command ([`Session::notices_since`]: the AI Assistant, MCP)
    /// calls this before it takes its [`Session::notice_mark`]. Without a frame since the last
    /// check (the command line, Python), there is nothing to say.
    pub fn settle_notices(&mut self) {
        if std::mem::take(&mut self.frame_notes_owed) {
            self.say_frame_notes();
        }
    }

    /// Tells every map's layers the system their map draws them straight into
    /// ([`rustgis_map::Map::note_shown_system`]): before and after each command, and each frame
    /// of the app, which also covers layers landing from a background read.
    pub fn note_shown_systems(&mut self) {
        for m in &mut self.project.maps {
            m.note_shown_system();
        }
    }

    /// Says once that the table of web addresses held to the internet is full
    /// ([`render::rustgis_tiles::cache::take_public_only_full`]): from then on, until RustGIS
    /// restarts, an address it has no record of is read only from the internet, so the user's own
    /// on this computer or the local network is refused.
    fn say_public_only_full(&mut self) {
        // A copy run ahead (`requests_into`) leaves it for the session that takes its results.
        if self.requests_into.is_some() {
            return;
        }
        if render::rustgis_tiles::cache::take_public_only_full() {
            self.warn(
                "web addresses: RustGIS has recorded as many addresses that may reach only the internet as it can hold, so until it restarts an address it hasn't seen before is read only from the internet, not this computer or the local network",
            );
        } else if render::rustgis_tiles::cache::take_public_only_spilled() {
            self.warn(
                "web addresses: RustGIS moved older internet-only restrictions into a compact filter to keep memory bounded; until restart, other paths on hosts with spilled templates (and rarely an unrelated local address) are held to the internet",
            );
        }
        let dropped_named = render::rustgis_tiles::cache::take_named_templates_dropped();
        if dropped_named > 0 {
            self.notify_counted(
                Some(rustgis_data::loss::LossCode::DroppedOverLimit),
                "{n} older local tile template allowance(s) were dropped because the session limit was reached",
                dropped_named,
            );
        }
        let dropped_local = render::rustgis_tiles::cache::take_named_local_dropped();
        if dropped_local > 0 {
            self.notify_counted(
                Some(rustgis_data::loss::LossCode::DroppedOverLimit),
                "{n} older local web address allowance(s) were dropped because the session limit was reached",
                dropped_local,
            );
        }
    }

    /// Says, once for each version of a layer's geometry (and again for a larger count, as when the
    /// globe leaves out what a map in the layer's own system drew), that a layer held in another
    /// system has features with a place that can't be given in longitude/latitude, which the map
    /// and the globe draw from: they draw such a feature without that place (a line broken there, a
    /// point not at all), and labels' lines, block diagrams and terrain water leave it out. Or that
    /// none of the layer is drawn, when its system can't be converted. The map counts them as it
    /// converts the layer for drawing ([`rustgis_map::Layer::unplaced`]), so it costs nothing more,
    /// and it is said once the layer was drawn. Layers in longitude/latitude, every layer read
    /// today, have nothing to say.
    fn say_unplaced(&mut self) {
        // One notice per kind, with the count and the layers it is about.
        let (mut features, mut partly, mut undrawn) = (0usize, Vec::new(), Vec::new());
        let mut seen = std::collections::HashSet::new();
        for map in &self.project.maps {
            for l in map.layers.iter().filter(|l| !l.is_raster() && l.dataset.coord_crs() != rustgis_data::raster::Crs::LonLat) {
                seen.insert(l.instance_id());
                let Some(count) = l.unplaced() else { continue };
                // Said again at the same version only for a larger count: a drawing that leaves out
                // what an earlier one drew (the globe after the layer's own system), not each time
                // a map's projection goes back to one already said.
                let (rev, crs) = (l.geometry_rev(), l.dataset.coord_crs());
                let above = |said: &Result<usize, String>| match (count, said) {
                    (Err(_), Ok(_)) => true,
                    (Ok(n), Ok(m)) => n > m,
                    _ => false,
                };
                match self.unplaced_checked.get(&l.instance_id()) {
                    Some((r, c, said)) if (*r, *c) == (rev, crs) && !above(said) => continue,
                    _ => {
                        self.unplaced_checked.insert(l.instance_id(), (rev, crs, count.clone()));
                    }
                }
                use notice_text::NoticeText;
                let named = [("map", map.name.clone().into()), ("layer", l.name.clone().into())];
                match count {
                    Ok(0) => {}
                    Ok(n) => {
                        features += n;
                        let [map, layer] = named;
                        partly.push(NoticeText::format(
                            "map '{map}', layer '{layer}' ({count})",
                            [map, layer, ("count", n.to_string().into())],
                        ));
                    }
                    Err(e) => {
                        let [map, layer] = named;
                        undrawn
                            .push(NoticeText::format("map '{map}', layer '{layer}': {error}", [map, layer, ("error", e.clone().into())]));
                    }
                }
            }
        }
        // Layers gone are forgotten, so the map stays as small as the project.
        self.unplaced_checked.retain(|id, _| seen.contains(id));
        use notice_text::NoticeText;
        if features > 0 {
            let text = NoticeText::format(
                "{features} feature(s) have a place that can't be given in longitude/latitude: the map and the globe draw them without it, and labels' lines, block diagrams and terrain water leave them out ({layers})",
                [("features", features.to_string().into()), ("layers", listed_text(partly))],
            );
            self.notify_loss(rustgis_data::loss::LossCode::DroppedGeometry, text);
        }
        if !undrawn.is_empty() {
            let text = NoticeText::format(
                "{count} layer(s) aren't drawn, as their system can't be given in longitude/latitude: {layers}",
                [("count", undrawn.len().to_string().into()), ("layers", listed_text(undrawn))],
            );
            self.notify_loss(rustgis_data::loss::LossCode::DroppedGeometry, text);
        }
    }

    /// Publishes English diagnostics and retains redacted templates for translated interfaces.
    pub(crate) fn notify_text(&mut self, text: notice_text::NoticeText, error: bool) {
        use rustgis_data::diagnostics::Severity;
        self.publish_text(text, if error { Severity::Error } else { Severity::Info }, None);
    }

    /// Says what a reader, a source, a write or a tool said: a note that reports a loss as that
    /// loss, with its code ([`Session::notify_loss`]), any other as an ordinary notice.
    pub fn say(&mut self, note: rustgis_data::loss::Note) {
        match note.loss {
            Some(code) => self.notify_loss(code, note.text.into()),
            None => self.notify(note.text, false),
        }
    }

    /// [`Session::say`] for a read that always warned: a note that reports a loss as that loss, with
    /// its code, any other as a warning ([`Session::warn`]), not information.
    pub fn say_warning(&mut self, note: rustgis_data::loss::Note) {
        match note.loss {
            Some(code) => self.notify_loss(code, note.text.into()),
            None => self.warn(note.text),
        }
    }

    /// [`Session::say`] for what a committed external write said, which restoring a project
    /// cannot undo ([`Session::notify_written`]).
    pub(crate) fn say_written(&mut self, note: rustgis_data::loss::Note) {
        let mark = self.notice_mark();
        self.say(note);
        self.retain_written_notices(mark);
    }

    /// Reports the unsupported details removed when a saved data source's configuration changes.
    pub fn say_replaced_source_details(&mut self, count: usize) {
        if count > 0 {
            self.notify_loss(
                rustgis_data::loss::LossCode::DroppedSourceDetails,
                notice_text::NoticeText::format(
                    if count == 1 {
                        "Unsupported details were removed from 1 saved data source because this session replaced its configuration."
                    } else {
                        "Unsupported details were removed from {count} saved data sources because this session replaced their configuration."
                    },
                    [("count", count.to_string().into())],
                ),
            );
        }
    }

    /// Reports loss from an in-memory result, with text for translated interfaces.
    pub(crate) fn notify_loss(&mut self, code: rustgis_data::loss::LossCode, text: notice_text::NoticeText) {
        self.publish_text(text, rustgis_data::diagnostics::Severity::Warning, Some(code));
    }

    /// Says a notice of what a read changed, as a loss when it has a code.
    pub(crate) fn say_read(&mut self, notice: project::ReadNotice) {
        self.publish_text(notice.text, notice.severity, notice.loss);
    }

    /// Redacts deferred translations as well as the English notice before retaining them.
    fn publish_text(
        &mut self,
        text: notice_text::NoticeText,
        severity: rustgis_data::diagnostics::Severity,
        loss: Option<rustgis_data::loss::LossCode>,
    ) {
        let text = text.redacted();
        self.publish_notice(Self::redacted(&text.english()), severity, self.diagnostic_source, Some(text), false, loss);
    }

    /// Runs `f`, then says the true/false parameters it could not read: text taken as false,
    /// other values ignored (#1600), as `source`'s notice. Inside another such run (a command's
    /// script, a command run by a command) they are left for the outer one to say.
    pub(crate) fn with_unread_bools<T>(&mut self, source: Option<&'static str>, f: impl FnOnce(&mut Self) -> T) -> T {
        let scope = cmd::UnreadBoolsScope::open();
        let r = f(self);
        if let Some(text) = scope.close() {
            let said_by = source.or(self.diagnostic_source);
            let previous = std::mem::replace(&mut self.diagnostic_source, said_by);
            self.warn(text);
            self.diagnostic_source = previous;
        }
        r
    }

    /// A nonfatal problem: existing notice consumers still see it as a non-error, while
    /// troubleshooting history can distinguish it from ordinary informational notices.
    pub fn warn(&mut self, text: impl Into<String>) {
        self.notice(text.into(), rustgis_data::diagnostics::Severity::Warning);
    }

    /// [`Session::warn`] with text a translated interface can show in its own language.
    pub(crate) fn warn_text(&mut self, text: notice_text::NoticeText) {
        self.publish_text(text, rustgis_data::diagnostics::Severity::Warning, None);
    }

    fn notice(&mut self, text: String, severity: rustgis_data::diagnostics::Severity) {
        // A web-service connection's password or key never shows, whatever quoted it: scrubbed
        // first, as its login values are known only here, then redacted for the status bar and
        // the history alike. `redact` bounds the notice to 8 KiB (an ellipsis marks the cut) and
        // omits one over 16 KiB whole, so a clipped credential can't survive; the history's copy
        // is bounded further, to a record's 2 KiB.
        self.notice_redacted(Self::redacted(&text), severity);
    }

    /// `text` scrubbed of every active web-service login (and any login capability), then
    /// redacted: what a notice or history record may show. Login values are known only here, so
    /// a failure redacted by [`Session::notify_redacted`]'s callers goes through this first.
    pub fn redacted(text: &str) -> rustgis_data::diagnostics::Redacted {
        // Right-to-left text a front end shaped for painting is kept in logical order, and
        // first, so that a secret in it is recognised.
        let logical = rustgis_data::display_marks::logical(text);
        rustgis_data::diagnostics::Redacted::new(&durable::generated_text(logical.as_deref().unwrap_or(text)))
    }

    /// [`Session::notify`] for text already scrubbed and redacted by [`Session::redacted`] (a
    /// failure the caller redacted to compare it with the notices): the type says so, so it isn't
    /// redacted again.
    pub fn notify_redacted(&mut self, text: rustgis_data::diagnostics::Redacted, error: bool) {
        use rustgis_data::diagnostics::Severity;
        self.notice_redacted(text, if error { Severity::Error } else { Severity::Info });
    }

    /// Says, once, the legends a read of the project or of a layout file left levels of unset.
    pub(crate) fn say_styles_unread(&mut self, legends: usize) {
        let count = u32::try_from(legends).unwrap_or(u32::MAX);
        self.notify_counted(Some(rustgis_data::loss::LossCode::DroppedValue), crate::project::STYLES_UNREAD, count);
    }

    /// Says, once, the layout elements a read couldn't take a halo of in full, naming their
    /// layouts.
    pub(crate) fn say_halos_unread(&mut self, layouts: &[(String, usize)]) {
        if let Some(text) = crate::project::halos_unread_notice(layouts) {
            self.notify_loss(rustgis_data::loss::LossCode::DroppedValue, text);
        }
    }

    /// Says, once, the layout elements a read dropped a turn from, naming their layouts.
    pub(crate) fn say_turns_dropped(&mut self, layouts: &[(String, usize)]) {
        if let Some(text) = crate::project::turns_dropped_notice(layouts) {
            self.notify_loss(rustgis_data::loss::LossCode::DroppedValue, text);
        }
    }

    /// [`Session::say_styles_unread`], [`Session::say_halos_unread`] and
    /// [`Session::say_turns_dropped`] of the project just read.
    pub(crate) fn say_unread_styles(&mut self) {
        let legends = std::mem::take(&mut self.project.styles_unread);
        self.say_styles_unread(legends);
        let layouts = std::mem::take(&mut self.project.halos_unread);
        self.say_halos_unread(&layouts);
        let layouts = std::mem::take(&mut self.project.turns_dropped);
        self.say_turns_dropped(&layouts);
    }

    /// Counts a notice that remains true after rollback. Only static templates with `{n}` enter
    /// this channel. Counts saturate and repeated templates with the same code aggregate once
    /// per outer command. Unclassified advisories, such as withheld logins, have no code.
    pub(crate) fn notify_counted(&mut self, code: Option<rustgis_data::loss::LossCode>, template: &'static str, count: u32) {
        if count == 0 {
            return;
        }
        if self.depth == 0 {
            let text = notice_text::NoticeText::format(template, [("n", count.to_string().into())]);
            self.publish_counted(text, code, self.diagnostic_source);
        } else if let Some(loss) = self.loss_notices.iter_mut().find(|loss| loss.code == code && loss.template == template) {
            loss.count = loss.count.saturating_add(count);
        } else if self.loss_notices.len() < MAX_LOSS_NOTICE_KINDS {
            self.loss_notices.push(LossNotice { code, template, count, source: self.diagnostic_source });
        } else if let Some(over) = self.loss_notice_overflow.iter_mut().find(|(c, _)| *c == code) {
            over.1 = over.1.saturating_add(count);
        } else {
            self.loss_notice_overflow.push((code, count));
        }
    }

    /// Publishes and empties runtime notices after outermost cleanup, retaining the originating command.
    fn flush_loss_notices(&mut self) {
        for loss in std::mem::take(&mut self.loss_notices) {
            let text = notice_text::NoticeText::format(loss.template, [("n", loss.count.to_string().into())]);
            self.publish_counted(text, loss.code, loss.source);
        }
        for (code, n) in std::mem::take(&mut self.loss_notice_overflow) {
            match code {
                Some(code) => {
                    let text = notice_text::NoticeText::format(
                        "{n} further {code} occurrence(s) could not be described",
                        [("n", n.to_string().into()), ("code", code.spec().id.to_string().into())],
                    );
                    self.publish_counted(text, Some(code), self.diagnostic_source);
                }
                None => self.warn(format!("{n} further counted notice occurrence(s) could not be described")),
            }
        }
    }

    fn publish_counted(&mut self, text: notice_text::NoticeText, code: Option<rustgis_data::loss::LossCode>, source: Option<&'static str>) {
        use rustgis_data::diagnostics::Severity;
        let severity = if code.is_some() { Severity::Warning } else { Severity::Info };
        let english = text.english();
        let redacted = Self::redacted(&english);
        // A counted template can itself contain text that must be redacted before publication.
        let localized = (redacted.as_str() == english).then_some(text);
        self.publish_notice(redacted, severity, source, localized, false, code);
    }

    fn notice_redacted(&mut self, text: rustgis_data::diagnostics::Redacted, severity: rustgis_data::diagnostics::Severity) {
        self.publish_notice(text, severity, self.diagnostic_source, None, false, None);
    }

    /// Runs `f`, keeping aside what it says instead of saying it: the caller says each later
    /// ([`Session::relay_notice`]), or never. For a file whose notices wait for its download.
    pub(crate) fn holding_notices<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> (T, Vec<Notice>) {
        let outer = self.held_notices.replace(Vec::new());
        let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(self)));
        let held = std::mem::replace(&mut self.held_notices, outer).unwrap_or_default();
        match ran {
            Ok(result) => (result, held),
            Err(panic) => std::panic::resume_unwind(panic),
        }
    }

    /// Lands a worker's notice under the admitted command, preserving the notice's metadata.
    pub(crate) fn relay_notice(&mut self, notice: Notice) {
        let mark = self.last_notice_mark();
        self.publish_notice(
            Self::redacted(&notice.text),
            notice.severity,
            self.diagnostic_source,
            notice.localized,
            notice.written,
            notice.loss,
        );
        // The reliefs it says go with it: a command that withdraws it gives them back (#3837).
        self.tag_last_notice(mark, notice.reliefs);
    }

    /// The one publication path for the notice queue and the diagnostic history.
    fn publish_notice(
        &mut self,
        text: rustgis_data::diagnostics::Redacted,
        severity: rustgis_data::diagnostics::Severity,
        source: Option<&'static str>,
        localized: Option<notice_text::NoticeText>,
        written: bool,
        loss: Option<rustgis_data::loss::LossCode>,
    ) {
        if severity == rustgis_data::diagnostics::Severity::Error && self.rerun_said.iter().any(|said| said == text.as_str()) {
            return;
        }
        let error = severity == rustgis_data::diagnostics::Severity::Error;
        // Errors and losses are never left out: they are counted.
        if !error
            && loss.is_none()
            && let Some(said) = &mut self.said_once
            && !said.insert(text.as_str().to_string())
        {
            return;
        }
        if let Some(held) = &mut self.held_notices {
            // Every one: the queue cuts what it keeps when they are relayed, after it has counted them.
            held.push(Notice {
                text: text.into_string(),
                error,
                localized,
                severity,
                written,
                loss,
                reliefs: Vec::new(),
                record: None,
                command: None,
                failed: None,
                unzoned: None,
            });
            return;
        }
        let record = self.diagnostics.push_redacted(severity, source.unwrap_or("Application"), &text, loss, self.run.clone());
        // A bug's failure keeps its details (the panic's message and place) under it, for a report,
        // scrubbed as a message is, logins in use included.
        if error && let Some(incident) = rustgis_data::incident::named(text.as_str()) {
            self.diagnostics.detail(record, Self::redacted(&incident.details()).as_str());
        }
        let command = self.run.as_ref().map(|run| run.command.clone());
        self.notices.push(Notice {
            text: text.into_string(),
            error,
            localized,
            severity,
            written,
            loss,
            reliefs: Vec::new(),
            record: Some(record),
            command,
            failed: None,
            unzoned: None,
        });
        self.notices_given += 1;
        if let Some(code) = loss {
            match self.losses_given.iter_mut().find(|(c, _)| *c == code) {
                Some(given) => given.1 = given.1.saturating_add(1),
                None => self.losses_given.push((code, 1)),
            }
        }
        if self.notices.len() > 200 {
            self.notices.remove(0);
        }
    }

    /// Says `text` (information) as the notice of the Shaded Reliefs `reliefs` that landed: a
    /// command that withdraws it records them again (`Notice::reliefs`).
    pub(crate) fn notify_landed(&mut self, text: notice_text::NoticeText, reliefs: Vec<(u64, u32)>) {
        if self.depth > 0 {
            self.reliefs_said_now.extend(reliefs.iter().copied());
        }
        let mark = self.last_notice_mark();
        self.notify_text(text, false);
        self.tag_last_notice(mark, reliefs);
    }

    /// Where the next notice goes, to find it after it is said: how many were given, and how many
    /// are held ([`Self::holding_notices`]).
    fn last_notice_mark(&self) -> (u64, Option<usize>) {
        (self.notices_given, self.held_notices.as_ref().map(Vec::len))
    }

    /// Gives the notice said since `mark`, given or held, the reliefs whose landing it says
    /// (`Notice::reliefs`); a notice not said (a repeated error) takes none.
    fn tag_last_notice(&mut self, (given, held): (u64, Option<usize>), reliefs: Vec<(u64, u32)>) {
        let notice = if self.notices_given != given {
            self.notices.last_mut()
        } else if self.held_notices.as_ref().map(Vec::len) != held {
            self.held_notices.as_mut().and_then(|h| h.last_mut())
        } else {
            None
        };
        if let Some(notice) = notice {
            notice.reliefs = reliefs;
        }
    }

    /// How many notices were given in this session, including ones no longer kept.
    pub(crate) fn notices_given(&self) -> u64 {
        self.notices_given
    }

    /// A mark to pass to [`Session::notices_since`].
    pub fn notice_mark(&self) -> u64 {
        self.notices_given
    }

    /// How many loss notices this session has given for each code, including those the notice
    /// queue no longer keeps: compare two of these to learn what a run lost, however much it said.
    /// A failed command that is rolled back takes back the losses of the notices it withdraws, but
    /// keeps those of its errors and of its notices of committed writes; a failed command that
    /// isn't rolled back (a read-only one) keeps them all. Counted losses
    /// ([`Session::notify_counted`]) outlive any rollback, and so does one whose notice the queue
    /// had already let go: which of those described a committed write isn't kept, so it stays
    /// counted, erring towards a loss.
    pub fn losses_given(&self) -> &[(rustgis_data::loss::LossCode, u64)] {
        &self.losses_given
    }

    /// The losses given since `since_mark` (a [`Session::notice_mark`]) whose notices the queue no
    /// longer keeps, with how many for each code: `given_before` is [`Session::losses_given`] as it
    /// was when the mark was taken. Each code's count is what was given since, less the notices
    /// still kept ([`Session::notices_since`]), so a front end that reports those notices and
    /// these counts reports each loss once.
    pub fn losses_not_kept(
        &self,
        since_mark: u64,
        given_before: &[(rustgis_data::loss::LossCode, u64)],
    ) -> Vec<(rustgis_data::loss::LossCode, u64)> {
        let kept = self.notices_since(since_mark);
        self.losses_given
            .iter()
            .filter_map(|&(code, given)| {
                let was = given_before.iter().find(|(c, _)| *c == code).map_or(0, |(_, n)| *n);
                let held = kept.iter().filter(|n| n.loss() == Some(code)).count() as u64;
                let lost = given.saturating_sub(was).saturating_sub(held);
                (lost > 0).then_some((code, lost))
            })
            .collect()
    }

    /// What this copy of a session said, for the session its work lands in: call it wherever a
    /// worker hands back its notices, never `notices` itself, which holds only the last 200.
    /// `what` names the work in the counts of [`Session::said_since`]. The copy starts afresh, so
    /// a second call gives only what it says after this one, and a [`Session::notice_mark`] taken
    /// before is no longer valid. A count is one notice where it lands, so
    /// [`Session::losses_given`] there grows by one for it, not by the number it names.
    pub(crate) fn take_said(&mut self, what: notice_text::NoticeText) -> Vec<Notice> {
        let said = self.said_since(0, &[], what);
        self.forget_said();
        said
    }

    /// Forgets what this copy of a session has said so far, counts included.
    pub(crate) fn forget_said(&mut self) {
        self.notices.clear();
        self.notices_given = 0;
        self.losses_given.clear();
    }

    /// The notices kept since `mark`, then a count for each loss code whose notices the queue let
    /// go ([`Session::losses_not_kept`]), said as that loss, and one for the other notices it let
    /// go. Last, so the session they land in, which keeps as many, doesn't let the counts go first.
    pub(crate) fn said_since(
        &self,
        mark: u64,
        given_before: &[(rustgis_data::loss::LossCode, u64)],
        what: notice_text::NoticeText,
    ) -> Vec<Notice> {
        use notice_text::NoticeText;
        let count = |text: NoticeText, loss| {
            let text = text.redacted();
            Notice {
                text: Self::redacted(&text.english()).into_string(),
                error: false,
                localized: Some(text),
                severity: rustgis_data::diagnostics::Severity::Warning,
                written: false,
                loss,
                reliefs: Vec::new(),
                record: None,
                command: None,
                failed: None,
                unzoned: None,
            }
        };
        let mut said = self.notices_since(mark).to_vec();
        let mut others = self.notices_given().saturating_sub(mark).saturating_sub(said.len() as u64);
        for (code, lost) in self.losses_not_kept(mark, given_before) {
            others = others.saturating_sub(lost);
            let spec = code.spec();
            let text = NoticeText::format(
                "{what}: {count} earlier notice(s) of a loss aren't shown ({code}): {meaning}",
                [
                    ("what", what.clone()),
                    ("count", lost.to_string().into()),
                    ("code", spec.id.to_string().into()),
                    ("meaning", NoticeText::term(spec.meaning)),
                ],
            );
            said.push(count(text, Some(code)));
        }
        if others > 0 {
            let text = NoticeText::format(
                "{what}: {count} earlier notice(s) aren't shown",
                [("what", what), ("count", others.to_string().into())],
            );
            said.push(count(text, None));
        }
        said
    }

    /// Takes back the notices of the error `error` given since `mark`: a refusal the front end shows in its own place, for a command
    /// it asks again at every pause (the Georeference pane's automatic fit). Any other error of the same run stays said, and the
    /// command's entry in the history stays.
    pub fn withdraw_error_notices_since(&mut self, mark: u64, error: &str) {
        let said = Session::redacted(error);
        let new = usize::try_from(self.notices_given.saturating_sub(mark)).unwrap_or(usize::MAX).min(self.notices.len());
        let tail = self.notices.split_off(self.notices.len() - new);
        let (errors, kept): (Vec<Notice>, Vec<Notice>) = tail.into_iter().partition(|n| n.error && n.text == said.as_str());
        self.notices.extend(kept);
        self.notices_given -= errors.len() as u64;
        // As a rollback does for what it withdraws: an error that carried a loss code isn't counted as given.
        for code in errors.iter().filter_map(Notice::loss) {
            if let Some(given) = self.losses_given.iter_mut().find(|(c, _)| *c == code) {
                given.1 = given.1.saturating_sub(1);
            }
        }
    }

    /// The notices given since `mark` was taken (those still kept): what a command said beside its
    /// result, for front ends without a status bar (the CLI, the MCP server, the AI Assistant).
    pub fn notices_since(&self, mark: u64) -> &[Notice] {
        let n = usize::try_from(self.notices_given.saturating_sub(mark)).unwrap_or(usize::MAX).min(self.notices.len());
        self.notices.get(self.notices.len() - n..).unwrap_or_default()
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
    /// The Undo stack's height now: what a request records to find out later whether a step was pushed above it.
    pub fn undo_height(&self) -> u64 {
        self.undo_height
    }
    /// Whether a retained Undo step was pushed after the stack stood at `height` ([`Session::undo_height`]).
    pub fn has_step_above(&self, height: u64) -> bool {
        self.can_undo() && self.undo_height > height
    }
    /// Whether the retained Redo history reaches the given state.
    pub fn can_redo_to(&self, state: u64) -> bool {
        self.redo_steps_to(state).is_some()
    }

    /// How many Redo steps reach this state, starting at the current position.
    pub fn redo_steps_to(&self, state: u64) -> Option<usize> {
        self.redo.iter().rev().position(|step| step.4 == state).map(|index| index + 1)
    }
    /// Who made the step undo would take back: `Some(None)` for the user, `Some(Some(name))`
    /// for an agent ([`Session::actor`]), `None` when there is nothing to undo.
    pub fn undo_actor(&self) -> Option<Option<&str>> {
        self.undo.last().map(|u| u.3.as_deref())
    }
    /// Who made the step redo would bring back, as [`Session::undo_actor`].
    pub fn redo_actor(&self) -> Option<Option<&str>> {
        self.redo.last().map(|u| u.3.as_deref())
    }
    pub fn undo_label(&self) -> Option<&'static str> {
        self.undo.last().map(|u| u.2)
    }
    pub fn redo_label(&self) -> Option<&'static str> {
        self.redo.last().map(|u| u.2)
    }

    /// Labels of the retained changes leading to the current state, oldest first.
    pub fn undo_labels(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.undo.iter().map(|step| step.2)
    }

    /// Labels of changes after the current state, in the order redo would restore them.
    pub fn redo_labels(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.redo.iter().rev().map(|step| step.2)
    }

    /// How many Undo steps take back the change of a run that went from the state `before` to
    /// `after` (a message's [`Run`](rustgis_data::diagnostics::Run)), with the changes made since:
    /// `None` when the history no longer holds that change as a step of its own. A change makes a
    /// state no other has, so an edit made after undoing it, from the same state before, isn't taken
    /// for it; and the step Undo lands on must be `before`, so a run whose step was merged into an
    /// earlier one, or that made no step, isn't taken back past that earlier command.
    pub fn undo_steps_back_past(&self, before: u64, after: u64) -> Option<usize> {
        let (steps, later) = self.undo_span(before, after)?;
        (steps == 1).then_some(steps + later)
    }

    /// Counts the retained steps from the starting state to the ending state, and from the
    /// ending state to the current one. Both endpoints must belong to the current Undo history.
    pub fn undo_span(&self, before: u64, after: u64) -> Option<(usize, usize)> {
        let index = |state| {
            if self.state == state { Some(self.undo.len()) } else { self.undo.iter().rposition(|step| step.4 == state) }
        };
        let end = index(after)?;
        let start = index(before)?;
        (start < end).then(|| (end - start, self.undo.len() - end))
    }

    /// Identifies the current position and the history it belongs to. Editing and then undoing
    /// the edit returns to the same state with a different redo stack.
    pub fn history_position(&self) -> (u64, u64) {
        (self.state, self.states)
    }

    /// Makes the next command's undo step part of the last one, when that was made under the same
    /// `key`: a held arrow key nudging a layout element is one step to undo, not one per repeat
    /// (and doesn't push the work before it out of the history). Any other change in between,
    /// or an undo or redo, starts a new step.
    pub fn merge_undo(&mut self, key: impl Into<String>) {
        self.merge = Some(key.into());
    }

    /// Withdraw a pending [`Self::merge_undo`] request if dispatch ended before the command ran.
    /// This leaves the key of the last completed step alone.
    pub fn cancel_undo_merge(&mut self) {
        self.merge = None;
    }

    /// Forgets undo/redo and extent history and marks the project clean (after new/open, or a
    /// front end setting up how the project starts): what [`PutAside`] holds, dropped, except the
    /// pending S3 choices and in-flight opens that stay with the current project.
    pub fn clear_history(&mut self) {
        let mut replaced = self.take_project_state();
        // Clearing history leaves the current project waiting for its S3 choices.
        self.s3_pending = std::mem::take(&mut replaced.s3_pending);
        // So are the DEMs its open left to be read after it showed (#4383).
        self.terrain_blocks_opening = std::mem::take(&mut replaced.terrain_blocks_opening);
        // The layers still opening are the project's own, which stays. The opens said without
        // their layer go with the history that could bring one back.
        #[cfg(not(target_arch = "wasm32"))]
        let replaced = {
            let mut replaced = replaced;
            self.opening_databases = std::mem::take(&mut replaced.opening_databases);
            replaced
        };
        self.say_dropped_downloads(&replaced.file_outputs, "as another project replaced theirs first");
        // Its summaries being read for plugin commands stop with it.
        replaced.url_waits.stop_every_summary();
        self.undo_memory.clear();
        self.project_starts = self.project_starts.wrapping_add(1);
        // A state of its own: undo back past a replacement made within a command (a task's step)
        // reaches a state of the project before, which isn't this one's saved state.
        self.state = self.new_state();
        self.saved = Some(self.state);
    }

    /// Whether the project has changes that aren't saved: it is in another state than the one
    /// last saved or opened. Undo or redo back to that state leaves none.
    pub fn dirty(&self) -> bool {
        self.saved != Some(self.state)
    }

    /// The archive an open project came from. This is distinct from the file Save writes.
    pub fn opened_package(&self) -> Option<&std::path::Path> {
        self.opened_package.as_deref()
    }

    /// Restores file provenance after the shell has opened its own private recovery copy.
    /// The restored project has unsaved work, even when its original file still exists.
    pub fn restore_recovery_paths(&mut self, path: Option<PathBuf>, package: Option<PathBuf>) {
        self.path = path;
        self.opened_package = package;
        self.mark_unsaved();
    }

    /// Which state the project is in: another after each change, an earlier one after undo. A
    /// front end compares it to tell whether the project changed since it last looked.
    pub fn state(&self) -> u64 {
        self.state
    }

    /// The state last saved ([`Self::state`]), if the project was saved and not marked unsaved
    /// since: a save changes it even where undo then returns to the state it had before.
    pub fn saved_state(&self) -> Option<u64> {
        self.saved
    }

    /// The project as it is now is saved: written to its file. A browser download doesn't
    /// count, as the page can't tell whether the browser saved it.
    pub fn mark_saved(&mut self) {
        self.saved = Some(self.state);
    }

    /// The project has changes that aren't saved, whatever undo does (work recovered after a
    /// crash: no state of it is in a file).
    pub fn mark_unsaved(&mut self) {
        self.undo_memory.invalidate_live_parameters();
        self.saved = None;
        self.unsaved_marks = self.unsaved_marks.wrapping_add(1);
    }

    /// A state of the project not given before in this session, for a change just made.
    fn new_state(&mut self) -> u64 {
        self.states = self.states.wrapping_add(1);
        self.states
    }

    /// Applies the shared budget after a committed edit or a history move changes what the
    /// stacks hold. Nested edits and savepoints can still roll back or discard temporary steps.
    fn trim_undo_memory(&mut self) {
        if let Some(notice) = self.undo_memory.trim(&self.project, &mut self.undo, &mut self.redo) {
            self.notify_text(notice, false);
        }
        self.trim_checkpoints();
    }

    /// Waits for a pending restore before moving the history stacks so revocation leaves them intact.
    pub(crate) fn move_history(&mut self, redo: bool) -> CmdResult {
        let steps = if redo { &mut self.redo } else { &mut self.undo };
        let Some((project, ..)) = steps.last_mut() else {
            return Err(if redo { "nothing to redo" } else { "nothing to undo" }.into());
        };
        for warning in Self::wait_in_place_point_clouds(project, self.in_place_wait)? {
            self.warn(warning);
        }
        if redo {
            self.redo();
        } else {
            self.undo();
        }
        // A database layer back still opening, or landed while away, is reopened by hand.
        #[cfg(not(target_arch = "wasm32"))]
        cmd::connections::came_back(self);
        Ok(Value::Null)
    }

    fn open_views(&self) -> OpenViews {
        OpenViews {
            layout: self.active_layout,
            report: self.active_report,
            presentation: self.active_presentation,
            notebook: self.active_notebook,
        }
    }

    /// Puts `p` in the project's place, for Undo, Redo or a restored checkpoint, keeping what a
    /// swap doesn't take back. Returns the project swapped out, the views open in it, its trust,
    /// its constructions, and its pending S3 choices.
    fn swap_project(
        &mut self,
        p: Project,
        saved: OpenViews,
        trust: (policy::Trust, policy::Trust, policy::Trust),
        constructions: construction::Cache,
        s3_pending: Vec<s3_connections::PendingS3>,
        mut files: Option<&mut ProjectFiles>,
    ) -> (Project, OpenViews, (policy::Trust, policy::Trust, policy::Trust), construction::Cache, Vec<s3_connections::PendingS3>) {
        let (open, was) = (self.open_layout_name(), self.open_views());
        let cur = std::mem::replace(&mut self.project, p);
        let old_constructions = std::mem::replace(&mut self.constructions, constructions);
        let old_s3 = std::mem::replace(&mut self.s3_pending, s3_pending);
        s3_connections::refresh_pending_candidates(self);
        let old_trust = (
            std::mem::replace(&mut self.trusted_tasks, trust.0),
            std::mem::replace(&mut self.trusted_models, trust.1),
            std::mem::replace(&mut self.trusted_notebooks, trust.2),
        );
        if let Some(files) = &mut files {
            std::mem::swap(&mut self.file_identity, &mut files.identity);
            std::mem::swap(&mut self.path, &mut files.path);
            std::mem::swap(&mut self.opened_package, &mut files.opened_package);
        }
        let replaced_project = files.as_ref().is_some_and(|f| f.identity != self.file_identity);
        self.project.keep_table_ids(&cur);
        self.project.keep_layer_ids(&cur);
        self.project.keep_field_ids(&cur);
        self.keep_field_floors();
        self.reopen_layout(open, saved.layout);
        if replaced_project {
            self.active_report = saved.report.filter(|i| *i < self.project.reports.len());
            self.active_presentation = saved.presentation.filter(|i| *i < self.project.presentations.len());
            self.active_notebook = saved.notebook.filter(|i| *i < self.project.notebooks.len());
        }
        self.keep_time_position(&cur);
        self.keep_tile_pick(&cur);
        self.keep_headers_said(&cur);
        self.keep_read_notes(&cur);
        self.keep_synced(&cur);
        // Only within one project: a step that opened another (a task's) swaps whole projects.
        if replaced_project {
            self.undo_memory.checkpoints.clear();
            self.undo_memory.dropped_checkpoints.clear();
        }
        if !replaced_project && self.keep_shared_remote(&cur) {
            self.mark_unsaved();
        }
        if self.restorable > 0 {
            self.remember_slid_labels();
        }
        (cur, was, old_trust, old_constructions, old_s3)
    }

    /// Whether the current call comes from the Assistant, an agent, a plugin, or an attributed
    /// actor rather than the user (#4884). Shared by `user_steps` accounting and checkpoint
    /// restore protection so plugins can restore their own checkpoints while user and user-item
    /// edits remain protected.
    pub(crate) fn is_agent_caller(&self) -> bool {
        self.policy_agent() || self.policy_plugin() || self.actor.is_some()
    }

    /// The layers a swap left with the rows or geometry they had, by instance id.
    fn keep_swapped_rows(&mut self, before: &mut Project) -> Vec<u64> {
        let mut kept = self.keep_read_rows(before);
        kept.extend(self.keep_drawn_geometry(before));
        kept
    }

    /// Restores the newest Undo snapshot, keeping the outgoing project's allocations for Redo.
    pub(crate) fn undo(&mut self) -> bool {
        // A step moved inside a command that fails is somewhere else in the history after it.
        self.attempt.disturbed = true;
        self.merged = None;
        let Some((p, saved, label, actor, state, mut files, trust, constructions, _, s3_pending)) = self.undo.pop() else {
            return false;
        };
        self.undo_height = self.undo_height.saturating_sub(1);
        let (mut cur, was, old_trust, old_constructions, old_s3) =
            self.swap_project(p, saved, trust, constructions, s3_pending, files.as_mut());
        if !self.is_agent_caller() {
            self.user_steps = self.user_steps.wrapping_add(1);
        }
        let kept = self.keep_swapped_rows(&mut cur);
        let allocations = undo_memory::SnapshotMemory::of(&cur);
        self.redo.push((
            cur,
            was,
            label,
            actor,
            std::mem::replace(&mut self.state, state),
            files,
            old_trust,
            old_constructions,
            allocations,
            old_s3,
        ));
        self.touch_geometry_except(&kept);
        true
    }

    /// Restores the nearest Redo snapshot, keeping the outgoing project's allocations for Undo.
    pub(crate) fn redo(&mut self) -> bool {
        // A step moved inside a command that fails is somewhere else in the history after it.
        self.attempt.disturbed = true;
        self.merged = None;
        let Some((p, saved, label, actor, state, mut files, trust, constructions, _, s3_pending)) = self.redo.pop() else {
            return false;
        };
        let (mut cur, was, old_trust, old_constructions, old_s3) =
            self.swap_project(p, saved, trust, constructions, s3_pending, files.as_mut());
        if !self.is_agent_caller() {
            self.user_steps = self.user_steps.wrapping_add(1);
        }
        let kept = self.keep_swapped_rows(&mut cur);
        let allocations = undo_memory::SnapshotMemory::of(&cur);
        self.undo_height += 1;
        self.undo.push((
            cur,
            was,
            label,
            actor,
            std::mem::replace(&mut self.state, state),
            files,
            old_trust,
            old_constructions,
            allocations,
            old_s3,
        ));
        self.touch_geometry_except(&kept);
        true
    }

    /// After undo, redo or checkpoint restore swaps the project: each surviving map's time slider
    /// stays on the step it was moved to (moving through time isn't an undo step), matching by map
    /// identity so renames and reorders keep the slider position too.
    fn keep_time_position(&mut self, before: &Project) {
        for m in &mut self.project.maps {
            if let Some(old) = before.maps.iter().find(|o| o.instance_id() == m.instance_id())
                && let (Some(t), Some(at)) = (m.time.as_mut(), old.time.as_ref().map(|t| t.current))
            {
                t.go_to(at);
                m.apply_time();
            }
        }
        // Zarr layers that follow the slider read the step it is back at.
        cmd::zarr::follow_time(self);
    }

    /// Remembers a physical source write only while a command can still roll its project back.
    /// The outer guard clears these records on success or failure; they never go in a project.
    #[cfg(not(target_arch = "wasm32"))]
    fn remember_source_write(&mut self, instance: u64, path: String, synced: rustgis_data::sync::Synced) {
        if self.restorable > 0 {
            self.published_syncs.retain(|(i, p, _)| *i != instance || *p != path);
            self.published_syncs.push((instance, path, synced));
        }
    }

    /// Gives a command's undo snapshot the records of files it physically wrote, including
    /// layers the command removed after publishing. The records belong to these instances only.
    fn keep_published_syncs(&self, project: &mut Project) {
        for l in project.maps.iter_mut().flat_map(|m| m.layers.iter_mut()) {
            if let Some((_, _, synced)) =
                self.published_syncs.iter().rev().find(|(i, p, _)| *i == l.instance_id() && l.dataset.source.as_deref() == Some(p.as_str()))
            {
                l.synced = Some(synced.clone());
            }
        }
    }

    /// After undo, redo or failed-command rollback swaps the project: each layer keeps its
    /// file record (`synced`), as restoring the project doesn't change the file. A published
    /// layer keeps the record of what was written, so restored edits compare with that file.
    /// Returns whether the restored project took a different record and needs saving.
    fn keep_synced(&mut self, before: &Project) -> bool {
        let mut changed = false;
        for l in self.project.maps.iter_mut().flat_map(|m| m.layers.iter_mut()) {
            let old = before.maps.iter().flat_map(|m| &m.layers).find(|o| o.instance_id() == l.instance_id());
            let synced = old.filter(|o| o.dataset.source == l.dataset.source).map(|o| o.synced.clone()).or_else(|| {
                self.published_syncs
                    .iter()
                    .rev()
                    .find(|(i, p, _)| *i == l.instance_id() && l.dataset.source.as_deref() == Some(p.as_str()))
                    .map(|(_, _, synced)| Some(synced.clone()))
            });
            if let Some(synced) = synced {
                changed |= l.synced != synced;
                l.synced = synced;
            }
        }
        changed
    }

    /// The highest shared item id the project or a step of its Undo and Redo holds.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn highest_shared_id(&self) -> u32 {
        let kept = self.undo_memory.checkpoints.iter().flat_map(|c| &c.project.shared);
        let history = self.undo.iter().chain(&self.redo).flat_map(|step| &step.0.shared);
        history.chain(kept).chain(&self.project.shared).map(|i| i.id).max().unwrap_or(0)
    }

    /// Binds a published map's `item` to its map in the restored project: the map itself, whatever
    /// its name is there, or one whose removal this restore takes back.
    fn keep_map_binding(&self, before: &Project, item: &mut cmd::sharing::SharedItem) {
        let Some(r) = item.remote.as_ref() else { return };
        let named = |p: &Project, name: &str| p.maps.iter().find(|m| m.name == name).map(rustgis_map::Map::instance_id);
        let holds = |p: &Project, id: u64| p.maps.iter().any(|m| m.instance_id() == id);
        let saved = || {
            let saved = self.project.shared.iter().find(|i| i.id == item.id)?.remote.as_ref().filter(|s| s.dataset_key == r.dataset_key)?;
            named(&self.project, &saved.map).filter(|id| !holds(before, *id))
        };
        let owner = named(before, &r.map).filter(|id| holds(&self.project, *id)).or_else(saved);
        let name = owner.and_then(|id| self.project.maps.iter().find(|m| m.instance_id() == id)).map(|m| m.name.clone());
        item.bind_map(&name.unwrap_or_default());
    }

    /// Restoring a project keeps the latest server state and dataset keys while restoring
    /// local map bindings, and a published map gives none of the layer ids its item holds again.
    /// Items removed by `share.removeItem` return only when restoring a state before their removal.
    /// Returns whether the list needs saving.
    fn keep_shared_remote(&mut self, before: &Project) -> bool {
        // One this state took out may have been published since: a later Undo brings that back.
        for gone in &mut self.project.removed_shared {
            if let Some(i) = before.shared.iter().chain(&before.removed_shared).find(|i| i.is_same(gone)) {
                gone.clone_from(i);
            }
        }
        let removed = |p: &Project, i: &cmd::sharing::SharedItem| i.remote.is_some() && p.removed_shared.iter().any(|gone| gone.is_same(i));
        let mut live: Vec<_> = before.shared.iter().filter(|i| i.remote.is_some() && !removed(&self.project, i)).cloned().collect();
        // Copies share layer ids. A live binding survives only if it still names the same layer.
        for item in &mut live {
            if item.kind == cmd::geolens::MAP_KIND {
                self.keep_map_binding(before, item);
                continue;
            }
            let Some(r) = item.remote.as_mut() else { continue };
            let Some(id) = r.layer_id else { continue };
            let owner = |p: &Project, name: &str| {
                let map = p.maps.iter().find(|m| m.name == name)?;
                Some(crate::policy::LayerKey::of(map, map.layer(id)?))
            };
            let was = owner(before, &r.map).filter(|_| !r.map.is_empty());
            if !r.map.is_empty() && was == owner(&self.project, &r.map) {
                continue;
            }
            // The same layer of a map this restore renames.
            let holds = |m: &&rustgis_map::Map| m.layer(id).is_some_and(|l| Some(crate::policy::LayerKey::of(m, l)) == was);
            if let Some(m) = self.project.maps.iter().find(holds) {
                r.map.clone_from(&m.name);
                continue;
            }
            r.map.clear();
            // Undo of a rename or removal can bring the original binding back.
            if let Some(saved) = self.project.shared.iter().find(|i| i.id == item.id).and_then(|i| i.remote.as_ref())
                && saved.dataset_key == r.dataset_key
                && saved.layer_id == Some(id)
                && let Some(restored) = owner(&self.project, &saved.map)
                && owner(before, &saved.map) != Some(restored)
            {
                r.map.clone_from(&saved.map);
            }
        }
        let mut back: Vec<_> =
            self.project.shared.iter().filter(|i| removed(before, i) && !live.iter().any(|l| l.id == i.id)).cloned().collect();
        for item in &mut back {
            if let Some(last) = before.removed_shared.iter().rev().find(|gone| gone.is_same(item)) {
                item.keep_published(last);
            }
        }
        live.extend(back);
        live.sort_by_key(|i| i.id);
        // The state left may no longer have the map, so the ids its item sent are kept from here.
        // An item bound to no map, as when it was made and its map removed in the step taken back,
        // still has the map's name.
        for i in live.iter().filter(|i| i.kind == cmd::geolens::MAP_KIND) {
            let Some(r) = i.remote.as_ref() else { continue };
            let name = if r.map.is_empty() { &i.source } else { &r.map };
            let last = r.datasets.iter().map(|d| d.layer_id).max();
            if let Some((m, id)) = self.project.maps.iter_mut().find(|m| m.name == *name).zip(last) {
                m.keep_layer_id(id);
            }
        }
        if self.project.shared.iter().filter(|i| i.remote.is_some()).eq(live.iter()) {
            return false;
        }
        self.project.shared.retain(|i| i.remote.is_none() && !live.iter().any(|l| l.id == i.id));
        self.project.shared.extend(live);
        self.project.shared.sort_by_key(|i| i.id);
        cmd::sharing::keep_within_limit(&mut self.project.shared);
        true
    }

    /// After undo or redo swaps the project: the tile layer picked in the Layers pane stays the one
    /// picked (picking isn't an undo step), found again on the map of its name by its address,
    /// kind, role and name (without the name when only one layer has the rest: a rename undone);
    /// the restored project's own picks are dropped.
    fn keep_tile_pick(&mut self, before: &Project) {
        for t in self.project.maps.iter_mut().flat_map(|m| m.tiles.iter_mut()) {
            t.selected = false;
        }
        for m in &mut self.project.maps {
            let Some(old) = before.maps.iter().find(|o| o.name == m.name) else { continue };
            let Some(p) = old.tiles.iter().find(|t| t.selected) else { continue };
            // Of the same address, kind and role (a basemap and an overlay of one service can
            // both be there); a name that leaves more than one is too unsure to pick any.
            let same = |t: &&mut rustgis_map::tiles::TileLayer| t.url == p.url && t.kind == p.kind && t.overlay == p.overlay;
            let mut like: Vec<_> = m.tiles.iter_mut().filter(same).collect();
            let named: Vec<usize> = like.iter().enumerate().filter(|(_, t)| t.name == p.name).map(|(i, _)| i).collect();
            let at = match named[..] {
                [at] => Some(at),
                [] if like.len() == 1 => Some(0),
                _ => None,
            };
            if let Some(t) = at.and_then(|at| like.get_mut(at)) {
                t.selected = true;
            }
        }
    }

    /// After undo or redo swaps the project: a cloud-optimised GeoTIFF tile layer keeps the files
    /// whose header losses were said and the dates' addresses it has shown (neither is an undo
    /// step), found again on the map of its name by its kind and its name or file (a rename
    /// undone), so a file said since the restored copy was made isn't said again, and one shown
    /// since is still said once its header lands. The restored addresses are looked at again on
    /// the next landing check, a header having landed meanwhile or not.
    fn keep_headers_said(&mut self, before: &Project) {
        use render::rustgis_tiles::cog::split;
        self.cog_headers_seen = u64::MAX;
        let names: Vec<String> = self.project.maps.iter().map(|m| m.name.clone()).collect();
        for (i, m) in self.project.maps.iter_mut().enumerate() {
            // By its name, else (a map rename undone) the map in the same place, when no map of
            // the restored project has that one's name.
            let renamed = || before.maps.get(i).filter(|o| !names.contains(&o.name));
            let Some(old) = before.maps.iter().find(|o| o.name == m.name).or_else(renamed) else { continue };
            for t in m.tiles.iter_mut().filter(|t| t.kind == rustgis_map::tiles::TileKind::Cog) {
                let same =
                    |o: &&rustgis_map::tiles::TileLayer| o.kind == t.kind && (o.name == t.name || split(&o.url).0 == split(&t.url).0);
                let old: Vec<&rustgis_map::tiles::TileLayer> = old.tiles.iter().filter(same).collect();
                for file in old.iter().flat_map(|o| &o.headers_said) {
                    if !t.headers_said.contains(file) {
                        t.headers_said.push(file.clone());
                    }
                }
                for address in old.iter().flat_map(|o| &o.headers_shown) {
                    if t.headers_shown.len() < rustgis_map::time::MAX_STEPS && !t.headers_shown.contains(address) {
                        t.headers_shown.push(address.clone());
                    }
                }
            }
        }
    }

    /// After undo, redo or a rollback swaps the project: a streamed layer still on the same opening
    /// of its source keeps what its reads have said ([`SourceLayer::keep_read_notes`]), and a raster
    /// the failure it has said, so neither is said again because a project from before it was said
    /// came back; the session log follows the reads still to land ([`Session::follow_open_reads`]).
    ///
    /// [`SourceLayer::keep_read_notes`]: rustgis_map::source::SourceLayer::keep_read_notes
    fn keep_read_notes(&mut self, before: &Project) {
        for l in self.project.maps.iter_mut().flat_map(|m| m.layers.iter_mut()) {
            let live = before.maps.iter().flat_map(|m| &m.layers).find(|o| o.instance_id() == l.instance_id());
            if let (Some(source), Some(live)) = (l.source.as_mut(), live.and_then(|o| o.source.as_ref())) {
                source.keep_read_notes(live);
            }
            if let (Some(raster), Some(live)) = (l.raster.as_mut(), live.and_then(|o| o.raster.as_ref())) {
                raster.keep_error_said(live);
            }
        }
        self.follow_open_reads(before);
    }

    fn open_layout_name(&self) -> Option<String> {
        self.active_layout.and_then(|i| self.project.layouts.get(i)).map(|l| l.name.clone())
    }

    /// After undo or redo swaps the project: the open layout stays open wherever it now is (so
    /// redo doesn't move the view to a layout it brings back); one the swap took away gives way to
    /// the layout open with the restored project (`saved`). With no layout open, none opens.
    fn reopen_layout(&mut self, open: Option<String>, saved: Option<usize>) {
        let ls = &self.project.layouts;
        self.active_layout = open.and_then(|n| ls.iter().position(|l| l.name.eq_ignore_ascii_case(&n)).or(saved.filter(|i| *i < ls.len())));
    }

    fn touch_all_geometry(&mut self) {
        self.touch_geometry_except(&[]);
    }

    /// Marks the geometry of every layer changed but those (by instance id) that kept the rows
    /// they were drawn from ([`Self::keep_read_rows`]).
    fn touch_geometry_except(&mut self, kept: &[u64]) {
        for l in self.project.maps.iter_mut().flat_map(|m| m.layers.iter_mut()).filter(|l| !kept.contains(&l.instance_id())) {
            l.touch_geometry();
        }
        self.revision = self.revision.wrapping_add(1);
    }

    /// After undo or redo swaps the project: the layers that have the geometry they had before the
    /// swap, the same shapes in the same rows at the same revision in the same coordinate system,
    /// as when the step changed values alone. Their geometry isn't marked changed, so what drawing
    /// made of it (projected and simplified copies, boxes) is kept, the newer copies `before`'s
    /// layer holds taken; what drawing makes of values is keyed by the rows, which the swap
    /// changed. Rasters and layers read in place ([`Self::keep_read_rows`]) aren't among them.
    /// Returns their instance ids.
    fn keep_drawn_geometry(&mut self, before: &Project) -> Vec<u64> {
        let mut kept = Vec::new();
        for l in self.project.maps.iter_mut().flat_map(|m| m.layers.iter_mut()).filter(|l| l.raster.is_none() && !l.is_streamed()) {
            let id = l.instance_id();
            if let Some(old) = before.maps.iter().flat_map(|m| &m.layers).find(|o| o.instance_id() == id)
                && old.raster.is_none()
                && old.geometry_rev == l.geometry_rev
                && old.dataset.coord_crs() == l.dataset.coord_crs()
                && old.dataset.features.shares_geometry(&l.dataset.features)
            {
                l.adopt_cache(old);
                kept.push(id);
            }
        }
        kept
    }

    /// After undo or redo swaps the project: a layer read in place whose source reads as it did
    /// before the swap keeps the rows read for the view, and what drawing made of them
    /// ([`rustgis_map::Layer::take_read_rows`]), rather than reading its view again from the
    /// source. A command that edits the rows of a layer read in place is undone
    /// ([`edited_streamed`]), so rows read since are still the source's. `before` is the project
    /// swapped out: the layers whose rows were taken are left emptied there, as an Undo step holds
    /// them; another layer read in place keeps there the rows it had. Returns the instance ids of
    /// the layers that kept their rows.
    fn keep_read_rows(&mut self, before: &mut Project) -> Vec<u64> {
        let mut kept = Vec::new();
        for l in self.project.maps.iter_mut().flat_map(|m| m.layers.iter_mut()).filter(|l| l.is_streamed()) {
            let id = l.instance_id();
            let live = before.maps.iter_mut().flat_map(|m| m.layers.iter_mut()).find(|o| o.instance_id() == id);
            if let Some(live) = live
                && l.take_read_rows(live)
            {
                kept.push(id);
            }
        }
        kept
    }

    /// Drops the extent history when the map has switched projection since it was recorded (by a
    /// command, undo or opening a project): its cameras are in the old projection's units.
    fn check_history_projection(&mut self) {
        let code = self.map().projection.code();
        if code != self.history_projection {
            self.back.clear();
            self.forward.clear();
            self.last_camera = None;
            self.history_projection = code;
        }
    }

    /// Project snapshots held by Undo, Redo and retained checkpoints.
    fn history_projects(&self) -> impl Iterator<Item = &Project> {
        let kept = self.undo_memory.checkpoints.iter().map(|c| &c.project);
        self.undo.iter().chain(&self.redo).map(|step| &step.0).chain(kept)
    }

    /// Saved model revisions reachable through project Undo or Redo.
    pub fn model_history_revisions<'a>(&'a self, name: &'a str) -> impl Iterator<Item = u64> + 'a {
        self.history_projects().map(move |p| p.model_revision(name))
    }

    /// A rename can change the input names without changing the model revision.
    /// Borrow the reachable graphs so the Designer can recognize intermediate
    /// spellings even when several renames occurred between canvas refreshes.
    pub fn model_history<'a>(&'a self, name: &'a str) -> impl Iterator<Item = (u64, Option<&'a project::ModelGraph>)> + 'a {
        self.history_projects().filter_map(move |p| {
            let model = p.models.iter().find(|m| m.name.eq_ignore_ascii_case(name))?;
            Some((p.model_revision(name), model.graph.as_ref()))
        })
    }

    /// How many changes can be undone.
    pub fn undo_depth(&self) -> usize {
        self.undo.len()
    }

    /// Moves every other map to the active map's centre and scale (View › Link Views).
    pub fn sync_linked_views(&mut self) {
        let active_map = self.map();
        let c = active_map.flat().unnoted().inverse(active_map.camera.center).unwrap_or(rustgis_geom::Coord::new(0.0, 0.0));
        let (scale, active) = (self.scale(), self.project.active_map);
        for (i, m) in self.project.maps.iter_mut().enumerate() {
            if i == active || m.projection.is_globe() {
                continue;
            }
            if let Some(mc) = m.flat().unnoted().forward_checked(c) {
                m.camera.center = mc;
                m.set_scale(scale);
            }
        }
    }

    /// Records the camera in the previous/next extent history when it settles somewhere new.
    pub fn record_extent(&mut self) {
        if self.project.link_views {
            self.sync_linked_views();
        }
        self.check_history_projection();
        let cam = self.map().camera;
        if let Some(last) = self.last_camera {
            let moved = (last.center.x - cam.center.x).abs() > last.res * 2.0
                || (last.res / cam.res - 1.0).abs() > 0.01
                || rustgis_map::camera::normalize_bearing(last.bearing - cam.bearing).abs() > 0.5
                || (last.pitch - cam.pitch).abs() > 0.5;
            if !moved {
                return;
            }
            self.back.push(last);
            if self.back.len() > 50 {
                self.back.remove(0);
            }
            self.forward.clear();
        }
        self.last_camera = Some(cam);
    }

    pub(crate) fn extent_back(&mut self) -> bool {
        self.check_history_projection();
        let Some(c) = self.back.pop() else { return false };
        let cur = self.map().camera;
        self.forward.push(cur);
        self.map_mut().camera = c;
        self.last_camera = Some(c);
        true
    }

    pub(crate) fn extent_forward(&mut self) -> bool {
        self.check_history_projection();
        let Some(c) = self.forward.pop() else { return false };
        let cur = self.map().camera;
        self.back.push(cur);
        self.map_mut().camera = c;
        self.last_camera = Some(c);
        true
    }

    pub fn can_extent_back(&self) -> bool {
        !self.back.is_empty() && self.map().projection.code() == self.history_projection
    }
    pub fn can_extent_forward(&self) -> bool {
        !self.forward.is_empty() && self.map().projection.code() == self.history_projection
    }

    /// The layers picked together in the Layers pane, top of the drawing order first: the layer
    /// selection if it was made around the current active layer, else that layer alone (none
    /// when there is no active layer). Layers the map no longer has are left out.
    pub fn selected_layers(&self) -> Vec<u32> {
        cmd::InputSource::input_context(self).selected_layers()
    }

    /// The tile layer picked in the Layers pane (`map.selectTiles`): the topmost one marked, while
    /// no map layer is active (making one active ends it).
    pub fn selected_tile(&self) -> Option<usize> {
        if self.active_layer.is_some() {
            return None;
        }
        self.map().tiles.iter().position(|t| t.selected)
    }

    /// Makes `ids` the layer selection with `active` the active layer (one of them, else none).
    pub(crate) fn set_layer_selection(&mut self, mut ids: Vec<u32>, active: Option<u32>) {
        let mut seen = std::collections::HashSet::new();
        ids.retain(|id| seen.insert(*id));
        let active = active.filter(|a| ids.contains(a)).or_else(|| ids.last().copied());
        self.active_layer = active;
        self.layer_selection = ids;
        self.layer_selection_of = active;
    }

    /// Writes the open layout into the project, so a save carries it (#3446), after each command
    /// and each step of one: a step may save. An index the project has no layout for is let go.
    /// Writing it isn't an edit: [`Session::state`] doesn't change.
    fn keep_open_layout(&mut self) {
        if self.active_layout.is_some_and(|i| i >= self.project.layouts.len()) {
            self.active_layout = None;
        }
        self.project.open_layout = self.active_layout;
    }

    /// Keeps `active_layer` pointing at a layer of the active map and the other open items at
    /// items the project has.
    pub(crate) fn fix_active_layer(&mut self) {
        self.keep_open_layout();
        if self.active_report.is_some_and(|i| i >= self.project.reports.len()) {
            self.active_report = None;
        }
        if self.active_presentation.is_some_and(|i| i >= self.project.presentations.len()) {
            self.active_presentation = None;
        }
        if self.active_notebook.is_some_and(|i| i >= self.project.notebooks.len()) {
            self.active_notebook = None;
        }
        let map = self.project.map();
        if let Some(id) = self.active_layer
            && map.layer(id).is_none()
        {
            self.active_layer = map.layers.first().map(|l| l.id);
        }
        // A layer selection made around another active layer is over, for good: the active layer
        // coming back later doesn't bring it back.
        if self.layer_selection_of != self.active_layer {
            self.layer_selection.clear();
            self.layer_selection_of = self.active_layer;
        }
        if let Some(id) = self.table_layer
            && map.layer(id).is_none()
        {
            self.table_layer = None;
        }
        if self.table_standalone.is_some_and(|id| self.project.table(id).is_none()) {
            self.table_standalone = None;
        }
        // A tile layer picked in the Layers pane stops being picked once a map layer is active,
        // for good, as a layer selection does.
        if self.active_layer.is_some() && self.project.map().tiles.iter().any(|t| t.selected) {
            for t in &mut self.project.map_mut().tiles {
                t.selected = false;
            }
        }
    }

    /// A colour ramp by name: one of the built-in ones, else one of the project's custom ramps.
    pub fn ramp(&self, name: &str) -> Result<rustgis_map::Ramp, String> {
        rustgis_map::Ramp::from_name(name)
            .or_else(|| {
                self.project
                    .ramps
                    .iter()
                    .find(|r| r.name().eq_ignore_ascii_case(name.trim()))
                    .map(|r| rustgis_map::Ramp::Custom(Box::new(r.clone())))
            })
            .ok_or_else(|| format!("unknown colour scheme '{name}'"))
    }

    /// Puts `state` in place of which extensions are on, giving what was: for the front end to read
    /// something as if they were others, then put it back.
    pub fn replace_extensions(&mut self, state: extensions::State) -> extensions::State {
        std::mem::replace(&mut self.extensions, state)
    }

    /// Which extensions are on (#1752).
    pub fn extensions(&self) -> &extensions::State {
        &self.extensions
    }

    /// Takes the saved `extensions` setting (the desktop and web apps, at start), over each
    /// extension's default where it says nothing: what of it couldn't be read is said as a notice.
    pub fn load_extensions(&mut self, setting: Option<&str>) {
        let (state, said) = extensions::State::from_setting(setting);
        self.extensions = state;
        if let Some(said) = said {
            self.warn(said);
        }
    }

    /// Takes the saved `connections` preference (the apps at start, and the command line and
    /// Python when they use the desktop's saved secrets): what of it isn't used here is said as
    /// notices, one per kind (see [`connections::Connections::unread`]).
    pub fn load_connections(&mut self, text: &str) {
        self.connections = connections::Connections::from_json(text);
        for said in self.connections.unread() {
            self.warn(said);
        }
    }

    /// Takes another session's extension choices (a copy that runs a model or script ahead, on
    /// the desktop, or draws a publication preview).
    pub(crate) fn set_extensions(&mut self, state: extensions::State) {
        self.extensions = state;
    }

    /// Turns extension `id` on or off (`extension.enable` and `extension.disable`).
    pub(crate) fn set_extension(&mut self, id: &str, on: bool) -> Result<&'static extensions::Extension, String> {
        self.extensions.set(id, on)
    }

    /// Resolves a `layer` parameter (name or id), defaulting to the active layer.
    pub fn layer_id(&self, p: &Value) -> Result<u32, String> {
        cmd::InputSource::input_context(self).layer_id(p)
    }

    /// Resolves a `table` parameter to a standalone table's position in the project: by its id,
    /// or by text as [`project::find_table`] reads it (a name, else an id).
    pub fn table_index(&self, p: &Value) -> Result<usize, String> {
        let tables = &self.project.tables;
        match p.get("table") {
            Some(Value::Number(n)) => n.as_u64().and_then(|id| tables.iter().position(|t| u64::from(t.id) == id)).ok_or_else(|| {
                let detail = format!("no standalone table with id {n}");
                if n.as_u64().is_some() { rustgis_data::error::ErrorCode::TableNotFound.message(detail) } else { detail }
            }),
            Some(Value::String(s)) => project::find_table(tables, s)
                .ok_or_else(|| rustgis_data::error::ErrorCode::TableNotFound.message(format!("no standalone table named '{s}'"))),
            _ => Err("give the table's name or id (\"table\")".to_string()),
        }
    }

    /// The scale denominator now.
    pub fn scale(&self) -> f64 {
        self.map().scale()
    }

    /// The map's zoom level, as web maps count it (512-pixel tiles, MapLibre's zoom); None when
    /// the map's centre is no place on Earth.
    pub fn zoom(&self) -> Option<f64> {
        cmd::navigate::view_of(self.map()).map(|(_, z)| z)
    }

    /// Fits the camera to a lon/lat extent in the current view size; whether it did. One the map's
    /// projection doesn't reach (wholly past Web Mercator's 85°, say) doesn't move the view to it,
    /// and says so; an empty extent or view doesn't either, quietly.
    pub fn zoom_to(&mut self, e: &rustgis_geom::Extent) -> bool {
        self.zoom_map_to(self.project.active_map, e, true)
    }

    fn zoom_map_to(&mut self, map_index: usize, e: &rustgis_geom::Extent, record: bool) -> bool {
        let (w, h) = self.view_size;
        if e.is_empty() || w <= 1.0 || h <= 1.0 {
            return false;
        }
        let Some(m) = self.project.maps.get_mut(map_index) else {
            return false;
        };
        if m.projection.is_globe() {
            rustgis_map::Globe::fit(&mut m.camera, e, w, h);
        } else if !m.fit_lonlat(e, w, h) {
            // Once in a command, though several of its steps zoom (each layer an add frames).
            if self.beyond_said != Some(true) {
                self.notify(BEYOND_PROJECTION, false);
                if self.beyond_said.is_some() {
                    self.beyond_said = Some(true);
                }
            }
            return false;
        }
        if record {
            self.record_extent();
        }
        true
    }

    /// Sets the scale a lone point is zoomed to; none for its neighbourhood. A scale that is not a
    /// number within [`rustgis_map::REFERENCE_SCALES`] is refused and nothing changes.
    pub fn set_point_scale(&mut self, scale: Option<f64>) -> Result<(), String> {
        if scale.is_some_and(|sc| !Self::point_scale_is_valid(sc)) {
            return Err("the point scale is a number from 1 to 1,000,000,000, such as 1000 for 1:1,000".into());
        }
        self.point_scale = scale;
        Ok(())
    }

    /// Sets where ArcGIS packages are unpacked, each to a folder of its own (Add Data of a `.ppkx`,
    /// `.mpkx`, `.lpkx`, `.mpk` or `.lpk`); `None` for the default, `RustGIS/Packages` among the
    /// user's documents. `RUSTGIS_PACKAGES_DIR`, when set, wins over both.
    pub fn set_packages_folder(&mut self, folder: Option<std::path::PathBuf>) {
        self.packages_folder = folder;
    }

    /// Where ArcGIS packages are unpacked now: `RUSTGIS_PACKAGES_DIR`, else the folder set
    /// ([`Session::set_packages_folder`]), else the default; `None` when there is none (no
    /// documents folder, or the browser).
    pub fn packages_folder(&self) -> Option<std::path::PathBuf> {
        // A test's own folder, whatever this computer's `RUSTGIS_PACKAGES_DIR` names.
        #[cfg(test)]
        if let Some(own) = &self.packages_folder {
            return Some(own.clone());
        }
        let named = std::env::var_os(rustgis_data::dirs::PACKAGES_ENV).filter(|v| !v.is_empty()).map(std::path::PathBuf::from);
        named.or_else(|| self.packages_folder.clone()).or_else(rustgis_data::dirs::packages_dir)
    }

    /// Sets the folder the package added by the path `package` is unpacked in, chosen by the user
    /// (Ask Where to Unpack Packages); `None` for the folder every other package goes to
    /// ([`Session::packages_folder`]). The caller sets it to ask for one add, and clears it after:
    /// the add's read takes the folder when it is asked for, so a later choice doesn't move it.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn set_package_folder_for(&mut self, package: &str, folder: Option<std::path::PathBuf>) {
        let key = self.package_key(package);
        match folder {
            Some(folder) => self.packages_chosen.insert(key, folder),
            None => self.packages_chosen.remove(&key),
        };
    }

    /// `package` as `layer.addData` reads it now: a relative one from the project's folder.
    #[cfg(not(target_arch = "wasm32"))]
    fn package_key(&self, package: &str) -> String {
        let params = serde_json::json!({"path": package});
        self.command_paths("layer.addData", &params)["path"].as_str().unwrap_or(package).to_string()
    }

    /// The folder set for `package` ([`Session::set_package_folder_for`]), for an add that waits
    /// before it is asked for.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn package_folder_chosen(&self, package: &str) -> Option<std::path::PathBuf> {
        self.packages_chosen.get(&self.package_key(package)).cloned()
    }

    /// Where the package added by the path `package` is unpacked: `RUSTGIS_PACKAGES_DIR`, else the
    /// folder chosen for it ([`Session::set_package_folder_for`]), else
    /// [`Session::packages_folder`].
    #[cfg(not(target_arch = "wasm32"))]
    pub fn packages_folder_for(&self, package: &str) -> Option<std::path::PathBuf> {
        // A test's own folders, whatever this computer's `RUSTGIS_PACKAGES_DIR` names.
        #[cfg(test)]
        if let Some(own) = self.package_folder_chosen(package).or_else(|| self.packages_folder.clone()) {
            return Some(own);
        }
        let named = std::env::var_os(rustgis_data::dirs::PACKAGES_ENV).filter(|v| !v.is_empty()).map(std::path::PathBuf::from);
        named.or_else(|| self.package_folder_chosen(package)).or_else(|| self.packages_folder())
    }

    /// Says the folders left from unpacking ArcGIS packages that couldn't be removed by any
    /// thread since this was last called: an unpack on a read thread or in a picker's listing,
    /// cancelled or failed, among them. Add Data and `info.fileLayers` of a package call it, and
    /// the app as it draws, so they are said when no command lands. A session listing for another
    /// ([`Session::leave_packages_left_behind`]) leaves them for that one.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn say_packages_left_behind(&mut self) {
        if self.leaves_left_behind {
            return;
        }
        let left = rustgis_data::package::take_unremoved();
        cmd::packages::say_unremoved(self, &left);
    }

    /// Leaves the folders left from unpacking packages ([`Session::say_packages_left_behind`]) to
    /// another session to say: for a session made to list a file's layers on a thread of its own,
    /// whose notices nobody reads.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn leave_packages_left_behind(&mut self) {
        self.leaves_left_behind = true;
    }

    /// Whether `scale` is one [`Session::set_point_scale`] takes: a number from 1 to 1,000,000,000.
    pub fn point_scale_is_valid(scale: f64) -> bool {
        scale.is_finite() && (rustgis_map::REFERENCE_SCALES.0..=rustgis_map::REFERENCE_SCALES.1).contains(&scale)
    }

    /// The scale a lone point is zoomed to, none for its neighbourhood.
    pub fn point_scale(&self) -> Option<f64> {
        self.point_scale
    }

    /// Goes to one point: centres the flat map on `at` at the point scale
    /// ([`Session::set_point_scale`]), keeping its bearing and pitch, and says when the map can't
    /// reach that scale. Without a setting, on a globe, or for a point the projection can't show,
    /// fits `neighbourhood` as [`Session::zoom_to`] does (which says when it is beyond the
    /// projection). Whether it moved the view.
    pub fn zoom_to_point(&mut self, at: rustgis_geom::Coord, neighbourhood: &rustgis_geom::Extent) -> bool {
        let Some(scale) = self.point_scale.filter(|_| !self.map().projection.is_globe()) else {
            return self.zoom_to(neighbourhood);
        };
        // As `zoom_to` does, an empty view isn't moved, quietly.
        let (w, h) = self.view_size;
        if w <= 1.0 || h <= 1.0 {
            return false;
        }
        // Web Mercator maps any latitude, clamped to its 85°: a point past them isn't one it shows
        // (as `Map::fit_lonlat` says), so the neighbourhood's fit refuses it and says so.
        let shows =
            at.is_finite() && (!matches!(self.map().flat(), rustgis_map::projection::Flat::Mercator) || at.y.abs() < rustgis_geom::MAX_LAT);
        let Some(center) = self.map().to_map(at).filter(|_| shows) else {
            return self.zoom_to(neighbourhood);
        };
        let m = self.map_mut();
        m.camera.center = center;
        m.set_scale(scale);
        let got = m.scale();
        self.record_extent();
        if (got / scale - 1.0).abs() > 1e-3 {
            self.notify(format!("The map can't zoom to 1:{}; it zoomed to 1:{}.", scale_text(scale), scale_text(got)), false);
        }
        true
    }

    /// Fits the camera to the layers `ids` ([`rustgis_map::ExtentOf`] says which of their
    /// features): on a flat map in a coordinate system that holds one of them in its own
    /// coordinates ([`rustgis_map::Layer::in_map_units`]), around their places in map coordinates,
    /// those layers' exactly as held, with nothing converted; else as [`Session::zoom_to`] does,
    /// around their longitude/latitude extent. `None` when they have nothing to zoom to; else
    /// whether it did.
    pub fn zoom_to_layers(&mut self, ids: &[u32], of: rustgis_map::ExtentOf) -> Option<bool> {
        self.zoom_layers(ids, of, false)
    }

    /// Frames `ids` on the map at `map_index` without moving the active map or its navigation
    /// history when `map_index` is not the map in view.
    pub(crate) fn frame_map_layers(&mut self, map_index: usize, ids: &[u32], of: rustgis_map::ExtentOf) -> Option<bool> {
        self.zoom_layers_on(map_index, ids, of, false, map_index == self.project.active_map)
    }

    /// [`Session::zoom_to_layers`] for Zoom To Selection and Zoom To Layer, which take one point
    /// to the point scale ([`Session::set_point_scale`]) when there is one. Full Extent and the
    /// framing of what was just added keep the point's neighbourhood: they show the data, and
    /// don't ask to be close to it.
    pub fn zoom_to_layers_at_point_scale(&mut self, ids: &[u32], of: rustgis_map::ExtentOf) -> Option<bool> {
        self.zoom_layers(ids, of, true)
    }

    fn zoom_layers(&mut self, ids: &[u32], of: rustgis_map::ExtentOf, point_scale: bool) -> Option<bool> {
        self.zoom_layers_on(self.project.active_map, ids, of, point_scale, true)
    }

    fn zoom_layers_on(
        &mut self,
        map_index: usize,
        ids: &[u32],
        of: rustgis_map::ExtentOf,
        point_scale: bool,
        record: bool,
    ) -> Option<bool> {
        let m = self.project.maps.get(map_index)?;
        let layers: Vec<&rustgis_map::Layer> = ids.iter().filter_map(|id| m.layer(*id)).collect();
        // In map coordinates first, where a layer's are its own: its longitude/latitude extent,
        // which converts every place, isn't worked out for it then.
        if !m.projection.is_globe() {
            let flat = m.flat();
            if layers.iter().any(|l| l.in_map_units(&flat)) {
                let boxed = layers.iter().fold(rustgis_geom::Extent::EMPTY, |e, l| e.union(&l.extent_on(&flat, of)));
                // None of it on this map (a layer in its system with nothing to frame, another
                // wholly beyond the map), or a single point, which has no size to fit: framed in
                // longitude/latitude, which says when the map can't show it.
                if boxed.width() > 0.0 || boxed.height() > 0.0 {
                    let (w, h) = self.view_size;
                    if !self.project.maps.get_mut(map_index)?.fit_map_extent(&boxed, w, h) {
                        return Some(false);
                    }
                    if record {
                        self.record_extent();
                    }
                    return Some(true);
                }
            }
        }
        let lonlat = layers.iter().fold(rustgis_geom::Extent::EMPTY, |e, l| e.union(&l.extent_of(of)));
        if lonlat.is_empty() {
            return None;
        }
        // One point goes to the point scale, when asked to and there is one.
        if point_scale && record && lonlat.width() == 0.0 && lonlat.height() == 0.0 {
            return Some(self.zoom_to_point(lonlat.center(), &lonlat));
        }
        Some(self.zoom_map_to(map_index, &lonlat, record))
    }

    /// The layers on the active map it shows, by id, top first: what Full Extent zooms to.
    pub fn shown_layer_ids(&self) -> Vec<u32> {
        let m = self.map();
        m.layers.iter().filter(|l| m.shows(l)).map(|l| l.id).collect()
    }

    pub fn title(&self) -> String {
        self.project.name.clone()
    }
}

impl durable::Durable for GpRecord {
    fn prepare(&self, p: &mut durable::Prepare<'_>) {
        use durable::Leaf;
        let Self { tool, id, params, command, at: _, ok: _, messages, millis: _, outputs: _ } = self;
        let tool = if id.is_empty() { cmd::gp::tool_id(tool).unwrap_or("") } else { id };
        p.tool(Leaf::HistoryParams, Leaf::HistoryId, tool, params);
        if let Some((id, params)) = command {
            p.command(Leaf::HistoryCommand, Leaf::HistoryCommandId, id, params);
        }
        for (i, message) in messages.iter().enumerate() {
            p.generated(Leaf::Message(i), message);
        }
    }
    fn field_mut(&mut self, owners: &[durable::Owner], leaf: &durable::Leaf) -> Option<durable::FieldMut<'_>> {
        use durable::{FieldMut, Leaf};
        if !owners.is_empty() {
            return None;
        }
        match leaf {
            Leaf::HistoryParams => Some(FieldMut::Json(&mut self.params)),
            Leaf::HistoryId => Some(FieldMut::Text(&mut self.id)),
            Leaf::HistoryCommand => Some(FieldMut::Json(&mut self.command.as_mut()?.1)),
            Leaf::HistoryCommandId => Some(FieldMut::Text(&mut self.command.as_mut()?.0)),
            Leaf::Message(i) => self.messages.get_mut(*i).map(FieldMut::Text),
            _ => None,
        }
    }
}

impl Session {
    /// The single history production seam: retained generated messages never keep address keys.
    pub(crate) fn push_gp_record(&mut self, mut record: GpRecord) {
        for message in &mut record.messages {
            *message = durable::generated_text(message);
        }
        self.project.gp_history.push(record);
        self.undo_memory.invalidate_live_parameters();
    }
}

/// Process-wide ownership of the one-shot CJK font-folder scan summary. Set by a UI front end so
/// neither the live session nor any temporary `Session::new` copy consumes the summary inside
/// [`Session::run`] before the UI can translate and emit it.
static UI_OWNS_CJK_SCAN_NOTICE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Marks this process as having a UI front end that takes and translates the one-shot CJK
/// font-folder scan summary itself, leaving it untouched in [`Session::run`].
pub fn claim_ui_cjk_scan_notice() {
    UI_OWNS_CJK_SCAN_NOTICE.store(true, std::sync::atomic::Ordering::Release);
}

/// Whether a UI front end owns taking and translating the process-wide CJK scan summary.
pub fn ui_owns_cjk_scan_notice() -> bool {
    #[cfg(test)]
    if let Some(overridden) = TEST_UI_OWNS_CJK_SCAN_NOTICE.get() {
        return overridden;
    }
    UI_OWNS_CJK_SCAN_NOTICE.load(std::sync::atomic::Ordering::Acquire)
}

#[cfg(test)]
thread_local! {
    /// Thread-local override for [`take_cjk_scan_summary_for_session`] so tests can exercise
    /// `Session::run`'s CJK scan notice wiring in parallel without mutating the global font cache.
    static TEST_CJK_SCAN_SUMMARY: std::cell::RefCell<Option<Option<rustgis_render::fonts::CjkRootScanSummary>>> =
        const { std::cell::RefCell::new(None) };
    /// Thread-local override for [`ui_owns_cjk_scan_notice`] so parallel unit tests can cover
    /// headless sessions even after another test claims UI ownership.
    static TEST_UI_OWNS_CJK_SCAN_NOTICE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

fn take_cjk_scan_summary_for_session() -> Option<rustgis_render::fonts::CjkRootScanSummary> {
    #[cfg(test)]
    if let Some(summary) = TEST_CJK_SCAN_SUMMARY.with_borrow_mut(|slot| slot.as_mut().map(Option::take)) {
        return summary;
    }
    rustgis_render::fonts::take_cjk_scan_summary()
}

/// What a read says of the vertical coordinate systems in `read` (each dataset with its layer's or
/// table's name) that this version can't use (`CrsBlock::unread`): their heights taken as in an
/// unknown one, an `assumed.vertical-crs` loss, one notice with the count and the first names.
pub(crate) fn vertical_unread_notice<'a>(
    read: impl IntoIterator<Item = (&'a str, &'a rustgis_data::Dataset)>,
) -> Option<(rustgis_data::loss::LossCode, notice_text::NoticeText)> {
    use notice_text::NoticeText;
    let names: Vec<NoticeText> = read
        .into_iter()
        .filter(|(_, ds)| ds.crs_block.as_ref().is_some_and(rustgis_data::crs_block::CrsBlock::unread))
        .map(|(name, _)| format!("'{}'", project::short_name(name)).into())
        .collect();
    (!names.is_empty()).then(|| {
        let text = NoticeText::format(
            "{n} layer(s) or table(s) record a vertical coordinate system this version can't use, so their heights are taken as in an unknown one (the definition is kept and saved again unchanged): {names}",
            [("n", names.len().to_string().into()), ("names", NoticeText::list_capped(names))],
        );
        (rustgis_data::loss::LossCode::AssumedVerticalCrs, text)
    })
}

/// Coded repairs of the layers and styles retained by a read. Dropped strokes and changed
/// settings have separate counts; unrelated layers and styles contribute nothing.
pub(crate) fn style_read_notices<'a>(
    layers: impl IntoIterator<Item = &'a rustgis_map::Layer>,
    styles: impl IntoIterator<Item = &'a project::StyleItem>,
) -> Vec<(rustgis_data::loss::LossCode, notice_text::NoticeText)> {
    use notice_text::NoticeText;
    use rustgis_data::loss::LossCode;
    let layers: Vec<_> = layers.into_iter().collect();
    let styles: Vec<_> = styles.into_iter().collect();
    let unread: Vec<_> =
        layers.iter().map(|l| (&l.name, l.levels_unread.all)).chain(styles.iter().map(|s| (&s.name, s.levels_unread))).collect();
    let mut notices = unread_notices(&unread);
    for (dropped, code, message) in [
        (true, LossCode::DroppedOverLimit, "{n} line stroke(s) past the limit of {limit} in {names} dropped while reading"),
        (false, LossCode::ChangedRepaired, "{n} line stroke setting(s) in {names} brought into range while reading"),
    ] {
        let read = layers.iter().map(|l| (&l.name, l.stroke_reads.all)).chain(styles.iter().map(|s| (&s.name, s.stroke_repairs)));
        let (mut n, mut names) = (0usize, Vec::new());
        for (name, repairs) in read {
            let count = if dropped { repairs.dropped } else { repairs.adjusted };
            if count > 0 {
                n = n.saturating_add(count);
                names.push(format!("'{}'", project::short_name(name)).into());
            }
        }
        if n > 0 {
            notices.push((
                code,
                NoticeText::format(
                    message,
                    [
                        ("n", n.to_string().into()),
                        ("names", NoticeText::list_capped(names)),
                        ("limit", rustgis_map::symbology::MAX_STROKES.to_string().into()),
                    ],
                ),
            ));
        }
    }
    notices.extend(legend_values_undrawn(&layers, &styles));
    notices
}

/// The values a file chooses for legends of sizes past the most a legend draws, which the command
/// refuses: they are kept in the file, and no row stands for them (#3388). A size by field kept
/// unused counts too, as its legend would draw once it is used again.
fn legend_values_undrawn(
    layers: &[&rustgis_map::Layer],
    styles: &[&project::StyleItem],
) -> Option<(rustgis_data::loss::LossCode, notice_text::NoticeText)> {
    use notice_text::NoticeText;
    use rustgis_map::{Renderer, symbol_by::MAX_LEGEND_VALUES};
    let past = |values: &[f64]| values.len().saturating_sub(MAX_LEGEND_VALUES);
    let of = |renderer: &Renderer| match renderer {
        Renderer::Proportional { legend_values, .. } => past(legend_values),
        _ => 0,
    };
    let of_layer = |l: &rustgis_map::Layer| of(&l.renderer) + l.size_by.as_ref().map_or(0, |by| past(&by.legend_values));
    let read = layers.iter().map(|l| (&l.name, of_layer(l))).chain(styles.iter().map(|s| (&s.name, of(&s.renderer))));
    let (mut n, mut names) = (0usize, Vec::new());
    for (name, more) in read.filter(|(_, more)| *more > 0) {
        n = n.saturating_add(more);
        names.push(format!("'{}'", project::short_name(name)).into());
    }
    (n > 0).then(|| {
        let text = NoticeText::format(
            "{n} legend value(s) in {names} not drawn: a legend of sizes draws the {limit} smallest of those chosen",
            [("n", n.to_string().into()), ("names", NoticeText::list_capped(names)), ("limit", MAX_LEGEND_VALUES.to_string().into())],
        );
        (rustgis_data::loss::LossCode::DroppedOverLimit, text)
    })
}

/// Fill or outline levels read otherwise and settings that didn't read, each named only for the
/// items the read retains.
fn unread_notices(read: &[(&String, rustgis_map::fills::Unread)]) -> Vec<(rustgis_data::loss::LossCode, notice_text::NoticeText)> {
    use notice_text::NoticeText;
    use rustgis_data::loss::LossCode;
    let said = |code: LossCode, message: &'static str, of: fn(&rustgis_map::fills::Unread) -> u32| {
        let (mut n, mut names) = (0u64, Vec::new());
        for (name, count) in read.iter().map(|(name, unread)| (name, of(unread))).filter(|(_, count)| *count > 0) {
            n = n.saturating_add(u64::from(count));
            names.push(format!("'{}'", project::short_name(name)).into());
        }
        let args = |names| [("n", n.to_string().into()), ("names", NoticeText::list_capped(names))];
        (n > 0).then(|| (code, NoticeText::format(message, args(names))))
    };
    [
        said(
            LossCode::ApproximatedLevels,
            "{n} fill or outline level(s) in {names} that aren't whole numbers from 0 to 255 read as the nearest one, or as none (a fill at its place in its stack, an outline with its feature's top fill)",
            |unread| unread.levels,
        ),
        said(
            LossCode::DroppedValue,
            "{n} setting(s) in {names} left out (damaged, a later version's, or past a limit): each is as if the file didn't give it, except that a colour ramp with an unknown name is drawn gray",
            |unread| unread.settings,
        ),
    ]
    .into_iter()
    .flatten()
    .collect()
}
