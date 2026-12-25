//! A Model Context Protocol server: RustGIS for any MCP client (Claude Code, Claude Desktop,
//! Cursor, VS Code…). The client's model drives a session through the assistant's tools
//! ([`crate::tools`]), sees the map as an image and reads the built-in documentation
//! ([`crate::docs`]).
//!
//! Sans I/O: [`Server::handle`] takes one JSON-RPC message and gives back the reply, so
//! `rustgis-cli mcp` (standard input and output) and the tests drive the same code.
//!
//! The client asks its user before each tool call; the server adds its own floor. File and
//! network access is refused unless the server was started allowing it, and the user's own
//! automation (scripts, tasks, models, plugin management) is never run. Without access, the only
//! network use left is drawing web tile layers that the project the user opened already has.

use rustgis_engine::Session;
use rustgis_engine::data::cmd_error::CmdError;
use rustgis_engine::policy::{AgentAccess, AssistantAccess, Effects, Permit, Scope};
use serde_json::{Value, json};
use std::sync::Arc;

use crate::provider::ToolCall;
use crate::{docs, tools};

/// The protocol versions this server speaks, newest first.
pub const VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

/// The most messages one batch may hold.
pub const MAX_BATCH: usize = 16;

/// The longest a screen snapshot waits for the map to finish drawing (seconds), and the default.
pub const MAX_SNAPSHOT_WAIT: f64 = 30.0;
const SNAPSHOT_WAIT: f64 = 5.0;

/// What the model is told about the server when it connects, around the namespace index
/// ([`namespaces`]). With the desktop relay's [`LIVE`] block it stays under 3,500 characters:
/// some clients cut a server's instructions at 4,096. Say here only what the tool descriptions
/// don't.
const INSTRUCTIONS: &str = "RustGIS is a desktop GIS. This server holds one RustGIS project in memory and acts on it.\n\
- list_layers shows the project. view_map shows the map as an image: look after changing it.\n\
- Every action is a command: run_command runs one by id, run runs several as one undo step. Run a command you know; search_commands finds others by words, with their keys. An unknown id is refused with the closest ids, and a key the command doesn't read is refused with the keys it reads, so a wrong guess changes nothing.\n\
- Commands by namespace: ";
const INSTRUCTIONS_END: &str = "\n\
- Geoprocessing: search_tools, then run_tool; the output is a new layer or a standalone table.\n\
- Read every result's notices and losses. A notice that something was ignored means the call ran without it: apply only what remains. For an assumed.* loss code, ask the user rather than guess. After a failed call, check the project state before retrying a change.\n\
- File paths: a command's path may start with ~ (the home folder) or be relative to the saved project's folder; with the project not saved yet, in other file parameters and in plugin commands, give a full path.\n\
- Reproducible work: gp.historyScript gives the geoprocessing run so far as a Python script (path writes it to a file); project.sessionScript gives every change the session made as a script.\n\
- Skills are step-by-step guides for kinds of task. search_docs finds them with the documentation; read_doc reads one as page skills/<name> (also MCP resources rustgis://skills/<name> and prompts).\n\
Open data with the layer.addData command ({\"path\": …}) and save with project.saveAs ({\"path\": \"*.rgis\"}); \
the server checks access before running operations.";

/// The commands' namespaces with how many commands each has (`edit.* 52, layer.* 91, …`), from
/// the registry, leaving out what command search leaves out.
fn namespaces(s: &Session) -> String {
    let mut counts: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    for c in s.registry.commands.iter().filter(|c| tools::searchable(s, c)) {
        let ns = c.id.split_once('.').map_or(c.id, |(ns, _)| ns);
        *counts.entry(ns).or_default() += 1;
    }
    counts.into_iter().map(|(ns, n)| format!("{ns}.* {n}")).collect::<Vec<_>>().join(", ")
}

/// Added to [`INSTRUCTIONS`] on the desktop app's relay, where the session is the user's own.
const LIVE: &str = "\nThis is the project the user has open in RustGIS, and they watch the map change as you work.\n\
- Call list_layers before acting on a project you haven't seen; name layers in your commands rather than relying on the one the user has selected.\n\
- Call view_map after any visual change and check it before you say it worked.\n\
- Each command is a step in the user's own undo history; don't undo what you didn't do.\n\
- The desktop app sets what can run without asking. When a call waits for approval, let the user answer in RustGIS.\n\
- A long geoprocessing run keeps the app busy: say what you are about to run first.";

/// The server: the session's access policy. The session itself is the caller's.
#[derive(Debug, Clone)]
pub struct Server {
    /// Whether commands may read and write files, use the network and run plugin commands.
    pub allow_access: bool,
    /// The skills offered as prompts ([`crate::skills`]).
    pub skills: Vec<crate::skills::Skill>,
    /// Whether the session is the project the user has open (the desktop app's relay), so
    /// commands that replace it stay the user's. Off for `rustgis-cli mcp`'s own session.
    pub users_project: bool,
    /// Full access, which the user turned on in the desktop app: no command is refused, the
    /// user's own automation (scripts, tasks, models, plugin commands and management) included,
    /// as from a scripting console.
    pub full_access: bool,
    /// Explicit access level for a standalone stdio server. Approvals require the desktop app.
    pub access_level: Option<AssistantAccess>,
}

impl Default for Server {
    fn default() -> Self {
        Self::new(false)
    }
}

/// A JSON-RPC error: its code and message.
type RpcError = (i64, String);

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
/// MCP's code for a resource that doesn't exist.
const RESOURCE_NOT_FOUND: i64 = -32002;

/// Binds an ingress request to its complete-message position, independently of wire ids.
/// Count batch entries before filtering; an unbatched message always uses position zero.
pub(crate) fn request_key(root: &str, position: usize) -> String {
    format!("{root}/{position}")
}

/// A relay message paused at an admitted standalone archive command. Batch positions and
/// one-use permits remain owned here; no suffix entry runs until the actual command lands.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct ArchiveBatch {
    server: Server,
    scope: Scope,
    permits: Vec<(String, Permit)>,
    request: String,
    messages: std::vec::IntoIter<Value>,
    position: usize,
    batch: bool,
    replies: Vec<Value>,
    pending: Option<(Value, tools::CommandCompletion)>,
    ahead: Option<rustgis_engine::cmd::reads::ReadAhead>,
    /// Successful explicit selections in the current uninterrupted execution segment.
    picked: bool,
}
#[cfg(not(target_arch = "wasm32"))]
pub(crate) enum ArchiveStep {
    Done(Option<String>, bool),
    Read(Box<ArchiveBatch>),
}
#[cfg(not(target_arch = "wasm32"))]
impl ArchiveBatch {
    pub(crate) fn take_read(&mut self) -> Option<rustgis_engine::cmd::reads::ReadAhead> {
        self.ahead.take()
    }
    pub(crate) fn picked(&self) -> bool {
        self.picked
    }
    /// The command's reply reports changes made from the moment it actually runs, not from its
    /// admission: the queue may run user work or other reads first.
    pub(crate) fn begin_landing(&mut self, s: &mut Session) {
        if let Some((_, completion)) = &mut self.pending {
            completion.resume(s);
        }
    }
    pub(crate) fn finish(mut self, s: &mut Session, result: Result<Value, String>) -> ArchiveStep {
        self.finish_pending(s, result);
        self.advance(s)
    }
    /// A changed project or map invalidates the suffix, not the command's actual result; so does
    /// the app closing. Complete every remaining request with `remaining` as its error, without
    /// dispatching even a read-only tool.
    pub(crate) fn cancel_remaining(mut self, s: &mut Session, result: Result<Value, String>, remaining: &str) -> ArchiveStep {
        self.finish_pending(s, result);
        for msg in self.messages.by_ref() {
            match request_identity(&msg) {
                Ok(Some((_, id))) => {
                    self.replies.push(error_value(&id, -32000, remaining));
                }
                Ok(None) => {}
                Err(reply) => self.replies.push(reply),
            }
        }
        self.done()
    }
    fn finish_pending(&mut self, s: &mut Session, result: Result<Value, String>) {
        self.picked = false;
        if let Some((id, completion)) = self.pending.take() {
            self.replies.push(archive_reply(id, completion.finish(s, result)));
        }
    }
    fn advance(mut self, s: &mut Session) -> ArchiveStep {
        while let Some(msg) = self.messages.next() {
            let request = request_key(&self.request, self.position);
            self.position += 1;
            let archive = (|| {
                let id = msg.get("id")?;
                if !matches!(id, Value::String(_) | Value::Number(_)) || msg.get("method").and_then(Value::as_str) != Some("tools/call") {
                    return None;
                }
                let (name, args) = tool_request(msg.get("params")?).ok()?;
                if name != "run_command"
                    || !matches!(
                        args.get("command").and_then(Value::as_str).map(str::trim),
                        Some(
                            "identify"
                                | "raster.spectral"
                                | "edit.addFeature"
                                | "edit.addPoint"
                                | "edit.traverse"
                                | "edit.paste"
                                | "edit.addBox"
                                | "edit.addCircle"
                                | "map.reloadTiles"
                                | "map.repairTiles"
                                | "ee.add"
                                | "ee.composite"
                                | "ee.renew"
                                | "table.statistics"
                                | "info.chart"
                                | "data.similar"
                                | "topology.validate"
                                | "edit.previewShapeConversion"
                                | "raster.imageGrid"
                                | "raster.scaled"
                                | "layer.sizeBy"
                                | "analysis.route"
                                | "analysis.simulate"
                                | "labels.convert"
                                | "labels.report"
                                | "style.apply"
                                | "layer.pasteSymbology"
                                | "edit.calculateGeometry"
                                | "info.fileLayers"
                        )
                    )
                {
                    return None;
                }
                // Classify on the parameters as the command reads them (JSON text decoded), as the
                // Assistant does (`tools::target`); ones that don't decode take the ordinary path.
                let params = rustgis_engine::params_envelope(args.get("params")).ok()?;
                if args.get("command").and_then(Value::as_str).map(str::trim) == Some("raster.spectral")
                    && !rustgis_engine::cmd::imagery::spectral_reads_in_place(s, &params)
                {
                    return None;
                }
                if args.get("command").and_then(Value::as_str).map(str::trim).is_some_and(|c| {
                    rustgis_engine::cmd::surface::COMMANDS.contains(&c) && !rustgis_engine::cmd::surface::reads_in_place(s, c, &params)
                }) {
                    return None;
                }
                if args.get("command").and_then(Value::as_str).map(str::trim).is_some_and(|c| {
                    rustgis_engine::cmd::design::AREA_COMMANDS.contains(&c)
                        && (cfg!(target_arch = "wasm32") || !rustgis_engine::cmd::design::measures_ambiguous_areas(s, c, &params))
                }) {
                    return None;
                }
                // A switch of a raster's units waits only when it reads the raster again.
                if args.get("command").and_then(Value::as_str).map(str::trim) == Some("raster.scaled")
                    && !rustgis_engine::cmd::raster::reads_units(s, &params)
                {
                    return None;
                }
                // Only an ArcGIS package is listed on a read thread (#4650), as the Assistant lists it.
                if args.get("command").and_then(Value::as_str).map(str::trim) == Some("info.fileLayers")
                    && !rustgis_engine::cmd::layer::lists_package_ahead(&params)
                {
                    return None;
                }
                Some((id.clone(), ToolCall { id: request.clone(), name: name.into(), args }))
            })();
            if let Some((id, call)) = archive {
                let permit = self.permits.iter().position(|(key, _)| key == &request).map(|i| self.permits.remove(i).1);
                let mut completion = tools::CommandCompletion::capture(s);
                let admitted = tools::policy_call(&call)
                    .and_then(|call| call.ok_or_else(|| "missing archive adapter".to_string()))
                    .and_then(|call| s.start_scoped_archive_read(self.scope.clone(), &call, permit));
                match admitted {
                    Ok(ahead) => {
                        completion.prepared(s);
                        self.pending = Some((id, completion));
                        self.ahead = Some(ahead);
                        return ArchiveStep::Read(Box::new(self));
                    }
                    Err(error) => self.replies.push(archive_reply(id, completion.finish(s, Err(error)))),
                }
            } else if let Some(reply) = self.server.handle_value(s, &msg, &self.scope, &mut self.permits, &request) {
                if reply.get("error").is_none() && reply.pointer("/result/isError") == Some(&Value::Bool(false)) {
                    self.picked |= msg.get("params").is_some_and(|params| {
                        let Some(name) = params.get("name").and_then(Value::as_str) else { return false };
                        params.get("arguments").is_some_and(|args| tools::selects_layer(name, args))
                    });
                }
                self.replies.push(reply);
            }
        }
        self.done()
    }
    fn done(mut self) -> ArchiveStep {
        let reply = if self.replies.is_empty() {
            None
        } else if self.batch {
            Some(Value::Array(self.replies).to_string())
        } else {
            self.replies.pop().map(|reply| reply.to_string())
        };
        ArchiveStep::Done(reply, self.picked)
    }
}
#[cfg(not(target_arch = "wasm32"))]
fn archive_reply(id: Value, result: Result<String, String>) -> Value {
    let result = match result {
        Ok(text) => json!({"content": [{"type": "text", "text": text}], "isError": false}),
        Err(error) => failed(&error.into(), false),
    };
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

/// A failed call's result: the error as text, and its parts for a program. A script's error is JSON
/// already: they go beside what it holds.
pub(crate) fn failed(error: &CmdError, script_answer: bool) -> Value {
    let parts = match serde_json::from_str(error) {
        Ok(Value::Object(mut answer)) if script_answer => {
            answer.extend(error.details());
            answer.into()
        }
        _ => error.to_json(),
    };
    json!({"content": [{"type": "text", "text": error.message()}], "isError": true, "structuredContent": parts})
}

impl Server {
    /// A server with the built-in skills. `rustgis-cli mcp` and the desktop's relay replace them
    /// with the skills switched on (`skills::installed`): the user's, the plugins' and shared ones.
    pub fn new(allow_access: bool) -> Self {
        Self { allow_access, skills: crate::skills::built_in(), users_project: false, full_access: false, access_level: None }
    }

    /// Handles one message (a line of JSON): the reply to send, or `None` for a notification or
    /// a response.
    pub fn handle(&self, s: &mut Session, message: &str) -> Option<String> {
        self.handle_scoped(s, message, self.scope(s), Vec::new(), "")
    }
    #[cfg(not(target_arch = "wasm32"))]
    /// Desktop relay ingress; direct archive and column-statistics commands pause. Scripts and other transports
    /// retain their synchronous contract, and malformed messages keep normal JSON-RPC handling.
    pub(crate) fn start_archive_batch(
        self,
        s: &mut Session,
        message: &str,
        scope: Scope,
        permits: Vec<(String, Permit)>,
        request: &str,
    ) -> ArchiveStep {
        let parsed = serde_json::from_str::<Value>(message);
        let (messages, batch) = match parsed {
            Ok(Value::Array(batch)) if !batch.is_empty() && batch.len() <= MAX_BATCH => (batch, true),
            Ok(msg) if !msg.is_array() => (vec![msg], false),
            _ => return ArchiveStep::Done(self.handle_scoped(s, message, scope, permits, request), false),
        };
        ArchiveBatch {
            server: self,
            scope,
            permits,
            request: request.into(),
            messages: messages.into_iter(),
            position: 0,
            batch,
            replies: Vec::new(),
            pending: None,
            ahead: None,
            picked: false,
        }
        .advance(s)
    }
    /// Named relay/file-bridge ingress; permits are engine plans stored when approval was shown.
    pub(crate) fn handle_scoped(
        &self,
        s: &mut Session,
        message: &str,
        scope: Scope,
        mut permits: Vec<(String, Permit)>,
        request: &str,
    ) -> Option<String> {
        let msg: Value = match serde_json::from_str(message) {
            Ok(v) => v,
            Err(e) => return Some(error(&Value::Null, PARSE_ERROR, &format!("not JSON: {e}"))),
        };
        let reply = match &msg {
            // A batch (protocol 2025-03-26): one reply per request, none when all are notifications.
            Value::Array(batch) if batch.is_empty() => error_value(&Value::Null, INVALID_REQUEST, "empty batch"),
            // Each reply is held until the batch is done, and a map image can be megabytes.
            Value::Array(batch) if batch.len() > MAX_BATCH => {
                error_value(&Value::Null, INVALID_REQUEST, &format!("a batch holds at most {MAX_BATCH} messages"))
            }
            Value::Array(batch) => {
                let replies: Vec<Value> = batch
                    .iter()
                    .enumerate()
                    .filter_map(|(position, m)| self.handle_value(s, m, &scope, &mut permits, &request_key(request, position)))
                    .collect();
                if replies.is_empty() {
                    return None;
                }
                Value::Array(replies)
            }
            _ => self.handle_value(s, &msg, &scope, &mut permits, &request_key(request, 0))?,
        };
        Some(reply.to_string())
    }

    /// Applies per-entry JSON-RPC identity/notification rules before tool dispatch.
    fn handle_value(
        &self,
        s: &mut Session,
        msg: &Value,
        scope: &Scope,
        permits: &mut Vec<(String, Permit)>,
        request: &str,
    ) -> Option<Value> {
        let (method, id) = match request_identity(msg) {
            Ok(Some(request)) => request,
            Ok(None) => return None,
            Err(reply) => return Some(reply),
        };
        let params = msg.get("params").cloned().unwrap_or(Value::Null);
        Some(match self.call(s, method, &params, scope, permits, request) {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err((code, message)) => error_value(&id, code, &message),
        })
    }

    fn call(
        &self,
        s: &mut Session,
        method: &str,
        params: &Value,
        scope: &Scope,
        permits: &mut Vec<(String, Permit)>,
        request: &str,
    ) -> Result<Value, RpcError> {
        match method {
            "initialize" => Ok(initialize(params, &self.instructions(s))),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({"tools": tool_list()})),
            "tools/call" => {
                let (name, args) = tool_request(params)?;
                let permit = permits.iter().position(|(id, _)| id == request).map(|i| permits.remove(i).1);
                Ok(self.call_tool(s, name, args, scope.clone(), permit, request))
            }
            "resources/list" => Ok(json!({"resources": self.resource_list()})),
            "resources/templates/list" => Ok(json!({"resourceTemplates": []})),
            "resources/read" => {
                let uri = params.get("uri").and_then(Value::as_str).ok_or((INVALID_PARAMS, "uri is required".to_string()))?;
                // A skill's body, or a documentation page.
                let text = match uri.strip_prefix("rustgis://skills/") {
                    Some(name) => self.skills.iter().find(|s| s.name == name).map(|s| s.body.clone()),
                    None => uri.strip_prefix("rustgis://docs/").and_then(docs::page).map(|p| p.text.to_string()),
                }
                .ok_or((RESOURCE_NOT_FOUND, format!("no resource '{uri}'")))?;
                Ok(json!({"contents": [{"uri": uri, "mimeType": "text/markdown", "text": text}]}))
            }
            // Skills, as prompts: a client offers them to its user, or reads them for its model.
            "prompts/list" => Ok(
                json!({"prompts": self.skills.iter().map(|s| json!({"name": s.name, "description": s.description})).collect::<Vec<_>>()}),
            ),
            "prompts/get" => {
                let name = params.get("name").and_then(Value::as_str).ok_or((INVALID_PARAMS, "name is required".to_string()))?;
                let skill = self.skills.iter().find(|s| s.name == name).ok_or((INVALID_PARAMS, format!("no prompt '{name}'")))?;
                Ok(
                    json!({"description": skill.description, "messages": [{"role": "user", "content": {"type": "text", "text": skill.body}}]}),
                )
            }
            _ => Err((METHOD_NOT_FOUND, format!("unknown method '{method}'"))),
        }
    }

    /// Runs a tool; failures are results the model reads (`isError`), not protocol errors.
    fn call_tool(&self, s: &mut Session, name: &str, args: Value, scope: Scope, permit: Option<Permit>, request: &str) -> Value {
        let call = ToolCall { id: request.into(), name: name.into(), args: args.clone() };
        let result = match name {
            "view_map" => {
                return match tools::view_map(s, &call, scope, permit) {
                    Ok((caption, image)) => json!({
                        "content": [
                            {"type": "image", "data": image.base64(), "mimeType": "image/png"},
                            {"type": "text", "text": caption},
                        ],
                        "isError": false,
                    }),
                    Err(e) => failed(&e.into(), false),
                };
            }
            "snapshot" => {
                let admitted = (|| {
                    let engine = tools::policy_call(&call)?.ok_or("missing snapshot adapter")?;
                    let owned = s.defer(scope.clone(), &engine, permit)?;
                    s.finish_deferred(owned, |s| self.snapshot(s, &args, &scope))?
                })();
                return admitted.unwrap_or_else(|e: String| failed(&e.into(), false));
            }
            "search_docs" | "read_doc" if permit.is_none() => tools::run_docs(s, &call, scope, &self.skills),
            _ => tools::run(s, &call, scope, permit),
        };
        match result {
            Ok(t) => json!({"content": [{"type": "text", "text": t}], "isError": false}),
            Err(e) => failed(&e, name == "run"),
        }
    }

    /// `snapshot` drawn offscreen: the server can't see the app's window, so a `screen` snapshot
    /// is drawn too, with a note. The desktop relay captures the window itself
    /// ([`crate::relay`]) and comes here only when the map isn't on screen.
    fn snapshot(&self, s: &mut Session, a: &Value, scope: &Scope) -> Result<Value, String> {
        let note = match a.get("mode").and_then(Value::as_str) {
            Some("screen") if self.users_project => Some(
                "the map isn't on screen in RustGIS (a layout or the catalog is shown, or the window is hidden), so it was drawn offscreen",
            ),
            Some("screen") => {
                Some("screen capture works only through the desktop app's MCP relay (rustgis-cli mcp --attach); drawn offscreen")
            }
            _ => None,
        };
        render_snapshot_checked(s, a, note, scope)
    }

    /// What the model is told about the server when it connects.
    pub fn instructions(&self, s: &Session) -> String {
        let base = format!("{INSTRUCTIONS}{}{INSTRUCTIONS_END}", namespaces(s));
        if self.users_project {
            format!("{base}{LIVE}")
        } else if let Some(level) = self.access_level {
            let mut text = format!(
                "{base}\nThis server uses the access level selected at startup. It refuses operations that need interactive approval."
            );
            // Project folder access needs full paths to name files in its folder.
            if level == AssistantAccess::ProjectFolder
                && let Ok(folder) = s.assistant_project_folder()
            {
                text.push_str(&format!(
                    " Adding data from files in {} and exporting to new files there run; give full paths. Overwriting, hidden files and files elsewhere are refused.",
                    json!(folder.to_string_lossy())
                ));
            }
            text
        } else {
            base
        }
    }

    /// Captures this server's named ingress; nested work inherits it through Session::run.
    fn scope(&self, s: &Session) -> Scope {
        let access = if let Some(level) = self.access_level {
            AgentAccess::Level(level)
        } else if self.full_access {
            AgentAccess::Full
        } else if self.allow_access {
            if self.users_project { AgentAccess::Allow } else { AgentAccess::CliYes }
        } else {
            AgentAccess::Refuse
        };
        Scope::agent(access, self.users_project, "stdio", s.actor.clone(), Arc::new(FixedLive))
    }

    /// The documentation pages and the skills, as resources a client can read for its model.
    fn resource_list(&self) -> Vec<Value> {
        let docs = docs::PAGES.iter().map(|p| {
            json!({
                "uri": format!("rustgis://docs/{}", p.path),
                "name": p.path,
                "title": p.title(),
                "description": format!("RustGIS documentation: {} ({})", p.title(), p.url()),
                "mimeType": "text/markdown",
            })
        });
        let skills = self.skills.iter().map(|s| {
            json!({
                "uri": format!("rustgis://skills/{}", s.name),
                "name": format!("skills/{}", s.name),
                "title": s.name,
                "description": format!("RustGIS skill: {}", s.description),
                "mimeType": "text/markdown",
            })
        });
        docs.chain(skills).collect()
    }
}

/// Validates the same tool envelope for execution and reviewed batch extraction.
pub(crate) fn tool_request(params: &Value) -> Result<(&str, Value), RpcError> {
    let name = params.get("name").and_then(Value::as_str).ok_or((INVALID_PARAMS, "name is required".to_string()))?;
    let args = match params.get("arguments") {
        None | Some(Value::Null) => json!({}),
        Some(v @ Value::Object(_)) => v.clone(),
        Some(_) => return Err((INVALID_PARAMS, "arguments must be an object".into())),
    };
    if !TOOL_NAMES.contains(&name) && !tools::defs().iter().any(|d| d.name == name) {
        return Err((INVALID_PARAMS, format!("unknown tool '{name}'")));
    }
    Ok((name, args))
}

fn initialize(params: &Value, instructions: &str) -> Value {
    // Speak the client's version when we know it, else our newest.
    let asked = params.get("protocolVersion").and_then(Value::as_str).unwrap_or("");
    let version = VERSIONS.iter().find(|v| **v == asked).copied().unwrap_or(VERSIONS[0]);
    json!({
        "protocolVersion": version,
        "capabilities": {"tools": {"listChanged": false}, "resources": {"listChanged": false}, "prompts": {"listChanged": false}},
        "serverInfo": {"name": "rustgis", "title": "RustGIS", "version": env!("CARGO_PKG_VERSION")},
        "instructions": instructions,
    })
}

/// The tool this server adds to the assistant's.
const TOOL_NAMES: &[&str] = &["snapshot"];

/// The tools a client that loads tool definitions only when needed (Claude Code) should load at
/// the start, through `_meta`: without them an agent spends calls loading RustGIS's own tools.
/// Other clients ignore `_meta`.
const ALWAYS_LOAD: &[&str] = &["run_command", "run", "search_commands", "list_layers", "view_map"];

/// Tools that only look: list, search, read, view. A snapshot can be saved over a file.
fn read_only(name: &str) -> bool {
    !matches!(name, "run_command" | "run_tool" | "run" | "snapshot")
}

/// The tools `tools/list` offers: the assistant's, with MCP's own wording where the server's
/// rules differ, and MCP's own tool (`snapshot`).
fn tool_list() -> Vec<Value> {
    let mut out: Vec<Value> = tools::defs()
        .into_iter()
        .map(|d| {
            let description = match d.name {
                "run_command" => "Run a RustGIS command by id with JSON parameters, e.g. {\"command\": \"layer.zoomTo\", \"params\": {\"layer\": \"Cities\"}} (search_commands finds ids and their keys). Each run that changes the project is one undo step (edit.undo undoes it). Use project.needsAttention to find what needs attention in the project (missing or unreadable layer sources, and layers whose features Check Geometry flagged as invalid this session, one row per layer with a count), with what to do and the actions that fix it; attention.features lists a row's flagged features a page at a time, each with actions that take that one feature by its row, id and fingerprint; attention.exclude says features (by fingerprint) or a whole layer need no attention, with a required reason the user gave, saved with the project and undoable; attention.include takes that back and attention.exclusions lists them. File and network commands follow the desktop access level and approval prompts, or the standalone server's --access level (or legacy --yes grant). A notice that reports lost data with a loss code is also in the result's losses, as {code, kind, text, action}; for an assumed.* code, ask the user rather than guess. A call with a key the command doesn't read is refused and changes nothing; its error names the key and lists the command's parameters.".to_string(),
                "read_doc" => {
                    let pages: Vec<&str> = docs::PAGES.iter().map(|p| p.path).collect();
                    format!("Read a RustGIS documentation page or section as Markdown, or a skill (a step-by-step guide) as page skills/<name>. Use next_offset to continue budgeted results. Pages: {}.", pages.join(", "))
                }
                "search_docs" => "Search the RustGIS documentation (user guide, command line, plugins, installation…) and the skills (step-by-step guides, pages skills/<name>) by words. Returns the best matching sections: page, section, address and a snippet; read_doc reads one.".to_string(),
                _ => d.description.to_string(),
            };
            let mut tool = json!({"name": d.name, "description": description, "inputSchema": d.schema, "annotations": annotations(d.name)});
            if ALWAYS_LOAD.contains(&d.name) {
                tool["_meta"] = json!({"anthropic/alwaysLoad": true});
            }
            tool
        })
        .collect();
    out.push(json!({
        "name": "snapshot",
        "description": "The map as a PNG image with JSON metadata (mode, size, lon/lat extent, centre, scale, projection, render_settled). mode \"screen\" is exactly what the user sees in the RustGIS window, after waiting up to wait_s for drawing and tiles to finish (desktop app relay only); \"render\" draws the same layers, view and styling offscreen at max_width, which works while the window is hidden; \"auto\" (default) captures the screen when the map is on it. save_path writes the PNG to a file and follows the desktop access level and approval prompts, or the standalone server's --access level (or legacy --yes grant).",
        "inputSchema": {
            "type": "object",
            "properties": {
                "mode": {"type": "string", "enum": ["auto", "screen", "render"]},
                "max_width": {"type": "integer", "description": "render: pixels wide (64 to 2048, default 1024); the height follows the view's shape"},
                "wait_s": {"type": "number", "description": "screen: the longest to wait for the map to finish drawing (0 to 30, default 5)"},
                "overlays": {"type": "boolean", "description": "screen: show the map's controls, scale bar, north arrow and sketches (default true); render never draws them"},
                "save_path": {"type": "string", "description": "Also write the PNG here"}
            }
        },
        "annotations": annotations("snapshot"),
    }));
    out
}

fn annotations(name: &str) -> Value {
    let ro = read_only(name);
    // Commands can delete features, overwrite files and replace the project.
    json!({"readOnlyHint": ro, "destructiveHint": !ro, "idempotentHint": ro, "openWorldHint": !ro})
}

/// How long a screen snapshot may wait for drawing to finish (`wait_s`, clamped).
pub fn snapshot_wait(a: &Value) -> f64 {
    a.get("wait_s").and_then(Value::as_f64).filter(|v| v.is_finite()).unwrap_or(SNAPSHOT_WAIT).clamp(0.0, MAX_SNAPSHOT_WAIT)
}

/// A `snapshot` drawn offscreen at `max_width` in the view's shape, with `note` saying why when it
/// was asked of the screen.
pub(crate) fn render_snapshot_checked(s: &mut Session, a: &Value, note: Option<&str>, scope: &Scope) -> Result<Value, String> {
    let asked = a.get("max_width").and_then(Value::as_f64).filter(|v| v.is_finite()).unwrap_or(1024.0).clamp(64.0, tools::MAX_VIEW);
    // The view's shape, so the image shows what the window does: a very tall view is narrowed
    // to fit rather than squashed.
    let (vw, vh) = s.view_size;
    let shape = if vw >= 1.0 && vh >= 1.0 { vh / vw } else { 0.625 };
    let width = asked.min(tools::MAX_VIEW / shape.max(f64::MIN_POSITIVE)).max(64.0);
    let height = (width * shape).clamp(64.0, tools::MAX_VIEW);
    let png = rustgis_engine::cmd::share::map_png(s, Some(width), Some(height), None)?;
    // Tiles still on their way are missing from it.
    let settled = rustgis_engine::render::rustgis_tiles::cache::in_flight() == 0;
    snapshot_result_checked(s, &png, "render", settled, a, note, scope)
}

/// A `snapshot` result, formatted inside its already resumed initiating scope: the image, and the
/// view it shows as JSON. `mode` is how it was made (`screen` or `render`) and `settled` whether
/// drawing had finished. Saves the PNG to `save_path` when the arguments name one, checking the
/// scope still allows writing files at that moment.
pub(crate) fn snapshot_result_checked(
    s: &mut Session,
    png: &[u8],
    mode: &str,
    settled: bool,
    a: &Value,
    note: Option<&str>,
    scope: &Scope,
) -> Result<Value, String> {
    use base64::Engine;
    scope.check_live(Effects::NONE)?;
    let saved = match rustgis_engine::policy::snapshot_save_path(a) {
        Some(path) => {
            scope.check_live(Effects::NONE.with(rustgis_engine::policy::Effect::Files))?;
            // Checked again as it is written, under its admission's guard (#4005).
            rustgis_engine::data::io::write_atomic(std::path::Path::new(path), png)
                .map_err(|e| format!("could not save the snapshot to '{path}': {e}"))?;
            Some(path)
        }
        None => None,
    };
    // The PNG's own size, from its header.
    let dim = |at: usize| png.get(at..at + 4).and_then(|b| <[u8; 4]>::try_from(b).ok()).map(u32::from_be_bytes);
    let info = s.run("info.project", &json!({"includeFields":false}))?;
    let meta = json!({
        "mode": mode,
        "width": dim(16),
        "height": dim(20),
        "extent": info.get("extent"),
        "center": info.get("center"),
        "scale": info.get("scale"),
        "projection": info.get("projection"),
        "render_settled": settled,
        "saved": saved,
        "note": note,
    });
    Ok(json!({
        "content": [
            {"type": "image", "data": base64::engine::general_purpose::STANDARD.encode(png), "mimeType": "image/png"},
            {"type": "text", "text": meta.to_string()},
        ],
        "isError": false,
    }))
}

/// Whether the server answers this message: a request (an id, not a response to one) or an
/// unparseable line. A transport that waits for the server's reply — the relay client — needs
/// this to know a notification gets none.
pub fn expects_reply(message: &str) -> bool {
    // A non-object is an INVALID_REQUEST the server answers (`handle_value`), so it expects a
    // reply too; an object answers when it has an id and is neither a result nor an error.
    let replies = |m: &Value| match m.as_object() {
        None => true,
        Some(o) => o.contains_key("id") && !o.contains_key("result") && !o.contains_key("error"),
    };
    match serde_json::from_str::<Value>(message) {
        Ok(Value::Array(batch)) => batch.is_empty() || batch.iter().any(replies),
        Ok(v) => replies(&v),
        // Not JSON: the server answers with a parse error.
        Err(_) => true,
    }
}

/// Applies JSON-RPC identity rules without executing a request.
fn request_identity(msg: &Value) -> Result<Option<(&str, Value)>, Value> {
    let Some(obj) = msg.as_object() else {
        return Err(error_value(&Value::Null, INVALID_REQUEST, "expected a JSON-RPC object"));
    };
    let id = obj.get("id").cloned();
    let Some(method) = obj.get("method").and_then(Value::as_str) else {
        // A response to a request of ours (we send none), or junk.
        return match id.filter(|_| !obj.contains_key("result") && !obj.contains_key("error")) {
            Some(id) => Err(error_value(&id, INVALID_REQUEST, "expected a method")),
            None => Ok(None),
        };
    };
    // Notifications (no id) get no reply.
    let Some(id) = id else { return Ok(None) };
    if !matches!(id, Value::String(_) | Value::Number(_)) {
        return Err(error_value(&Value::Null, INVALID_REQUEST, "id must be a string or a number"));
    }
    Ok(Some((method, id)))
}

/// Projects generated RPC error text while retaining the exact correlation id and code.
fn error_value(id: &Value, code: i64, message: &str) -> Value {
    let message = rustgis_engine::sources::scrub_s3_wrappers(&rustgis_engine::render::rustgis_tiles::logins::scrub_error(message));
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn error(id: &Value, code: i64, message: &str) -> String {
    error_value(id, code, message).to_string()
}

struct FixedLive;
impl rustgis_engine::policy::Revocation for FixedLive {
    fn allows(&self, _: Effects) -> bool {
        true
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod identify_tests {
    use super::*;

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn mcp_spectral_points_and_zones_wait_for_source_values() {
        for zone in [false, true] {
            use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster, cogwrite};
            let full = Raster::new(
                "scene",
                1,
                1,
                vec![vec![19.25], vec![42.5], vec![91.75]],
                GeoTransform { origin_x: 10., origin_y: 46., pixel_width: 1., pixel_height: -1. },
                Crs::LonLat,
                None,
                ColorHint::Rgb { alpha: false },
                "Float32",
            )
            .unwrap();
            let file = tempfile::Builder::new().suffix(".tif").tempfile().unwrap();
            std::fs::write(file.path(), cogwrite::write(&full, 0).unwrap()).unwrap();
            let mut held = full.clone();
            held.set_embedded_source_revision(rustgis_engine::data::raster::FileRevision::of(file.path()).unwrap());
            for band in &mut held.bands {
                band.data.fill(7.);
            }
            let mut layer = rustgis_engine::map::raster::RasterLayer::from_path(held, file.path().display().to_string());
            layer.in_place = true;
            let mut s = Session::new(rustgis_engine::Project::default());
            s.map_mut().add_raster("scene", layer);
            let mut polygon = rustgis_engine::data::Dataset::new("zone", rustgis_engine::data::GeometryType::Polygon, vec![]);
            let ring = [(10., 45.), (11., 45.), (11., 46.), (10., 46.), (10., 45.)]
                .into_iter()
                .map(|(x, y)| rustgis_engine::geom::Coord::new(x, y))
                .collect();
            polygon.push(Some(rustgis_engine::data::Geometry::Polygon(vec![vec![ring]])), vec![]);
            s.map_mut().add_dataset(polygon);
            let params = if zone { json!({"layer":"scene","zone":"zone"}) } else { json!({"layer":"scene","points":[[10.5,45.5]]}) };
            let mut server = Server::new(true);
            server.full_access = true;
            let scope = server.scope(&s);
            let message = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
                "name":"run_command","arguments":{"command":"raster.spectral","params":params}
            }})
            .to_string();
            let ArchiveStep::Read(mut batch) = server.start_archive_batch(&mut s, &message, scope, vec![], "spectral") else {
                panic!("spectral source read must wait")
            };
            let read = batch.take_read().unwrap().run(&rustgis_engine::analysis::control::Control::new()).unwrap();
            batch.begin_landing(&mut s);
            let result = rustgis_engine::cmd::reads::read_land(&mut s, read);
            let ArchiveStep::Done(Some(reply), _) = batch.finish(&mut s, result) else { panic!("missing spectral reply") };
            let reply: Value = serde_json::from_str(&reply).unwrap();
            assert_eq!(reply["result"]["isError"], false, "{reply}");
            let text = reply["result"]["content"][0]["text"].as_str().unwrap();
            assert!(text.contains("19.25") && text.contains("42.5") && text.contains("91.75"), "{text}");
            assert!(!text.contains("pending"));
        }
    }

    /// `raster.scaled` reads the whole raster again (#3954): an MCP call waits for that read, made
    /// off the window's thread.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn mcp_switching_raster_units_waits_for_its_read() {
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("aeti.tif");
        let gt = GeoTransform { origin_x: 10., origin_y: 46., pixel_width: 1., pixel_height: -1. };
        let raster = Raster::new("aeti", 1, 1, vec![vec![28.]], gt, Crs::LonLat, None, ColorHint::Gray, "Int16").unwrap();
        std::fs::write(&path, geotiff::write(&raster, 0).unwrap()).unwrap();
        let sidecar = r#"<PAMDataset><PAMRasterBand band="1"><Scale>0.1</Scale></PAMRasterBand></PAMDataset>"#;
        std::fs::write(dir.path().join("aeti.tif.aux.xml"), sidecar).unwrap();
        let mut s = Session::new(rustgis_engine::Project::default());
        s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
        let shown = |s: &Session| s.map().layers[0].raster.as_ref().unwrap().preview_ok("test fixture").unwrap().in_physical_units;
        let mut server = Server::new(true);
        server.full_access = true;
        let scope = server.scope(&s);
        let message = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
            "name":"run_command","arguments":{"command":"raster.scaled","params":{"layer":"aeti"}}
        }})
        .to_string();
        let ArchiveStep::Read(mut batch) = server.start_archive_batch(&mut s, &message, scope, vec![], "units") else {
            panic!("the raster read must wait")
        };
        assert!(shown(&s));
        let read = batch.take_read().unwrap().run(&rustgis_engine::analysis::control::Control::new()).unwrap();
        batch.begin_landing(&mut s);
        let result = rustgis_engine::cmd::reads::read_land(&mut s, read);
        let ArchiveStep::Done(Some(reply), _) = batch.finish(&mut s, result) else { panic!("missing reply") };
        let reply: Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        assert!(!shown(&s));
    }

    /// A `raster.scaled` refused before it reads is answered at once, saying of the failure what
    /// one run as it is called says (#3954).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn mcp_a_raster_switch_refused_before_it_reads_keeps_its_structured_failure() {
        let server = {
            let mut server = Server::new(true);
            server.full_access = true;
            server
        };
        for params in [json!({"layer": "nowhere"}), json!({"layer": "Cities"}), json!({"layer": "Cities", "scaled": "maybe"})] {
            let message = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
                "name":"run_command","arguments":{"command":"raster.scaled","params":params}
            }})
            .to_string();
            let answered = |background: bool| {
                let mut s = Session::new(rustgis_engine::Project::default());
                s.run("project.sample", &json!({})).unwrap();
                let reply = if background {
                    let scope = server.scope(&s);
                    let ArchiveStep::Done(reply, _) = server.clone().start_archive_batch(&mut s, &message, scope, vec![], "units") else {
                        panic!("there is nothing to wait for")
                    };
                    reply
                } else {
                    server.handle(&mut s, &message)
                };
                let reply: Value = serde_json::from_str(&reply.unwrap()).unwrap();
                assert_eq!(reply["result"]["isError"], true, "{reply}");
                reply["result"]["structuredContent"].clone()
            };
            let called = answered(false);
            assert!(called["outcome"].is_string(), "{called}");
            assert_eq!(answered(true), called, "{params}");
        }
    }

    /// A table edit is not read as a surface read, whether its parameters come as an object or as
    /// JSON text, nor a surface command whose id has spaces around it.
    #[test]
    fn mcp_table_edits_do_not_start_a_surface_read() {
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let raster = Raster::new(
            "pixel",
            1,
            1,
            vec![vec![7.]],
            GeoTransform { origin_x: 10., origin_y: 46., pixel_width: 1., pixel_height: -1. },
            Crs::LonLat,
            None,
            ColorHint::Gray,
            "Float32",
        )
        .unwrap();
        for (command, encoded) in [("edit.addFeature", false), ("edit.addFeature", true), (" edit.addFeature ", true)] {
            let mut s = Session::new(rustgis_engine::Project::default());
            let mut layer = rustgis_engine::map::raster::RasterLayer::from_path(raster.clone(), "/nonexistent-rustgis-point/pixel.tif");
            layer.in_place = true;
            s.map_mut().add_raster("pixel", layer);
            s.project.add_table(rustgis_engine::data::Dataset::new("T", rustgis_engine::data::GeometryType::None, Vec::new()));
            s.run("edit.elevation", &json!({"mode":"surface","surface":"pixel"})).unwrap();
            let params = json!({"table":"T"});
            let params = if encoded { Value::String(params.to_string()) } else { params };
            let mut server = Server::new(true);
            server.full_access = true;
            let scope = server.scope(&s);
            let message = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
                "name":"run_command","arguments":{"command":command,"params":params}
            }})
            .to_string();
            let step = server.start_archive_batch(&mut s, &message, scope, vec![], "table");
            assert!(matches!(step, ArchiveStep::Done(..)), "{command:?} encoded={encoded} was classified as a surface read");
        }
    }

    #[test]
    fn mcp_identify_preserves_preparation_notices_and_excludes_wait_notices() {
        let mut s = Session::new(rustgis_engine::Project::default());
        let mut wms = rustgis_engine::map::tiles::TileLayer::new(
            "refused WMS",
            rustgis_engine::map::tiles::TileKind::Raster,
            "https://point-reader.example/wms",
        );
        wms.feature_info = Some(rustgis_engine::data::ogc::FeatureInfo {
            url: "http://127.0.0.1:9/wms".into(),
            layer: "refused".into(),
            formats: vec!["application/json".into()].into(),
            ..Default::default()
        });
        wms.feature_info_public = true;
        s.map_mut().tiles.push(wms);
        let mut server = Server::new(true);
        server.full_access = true;
        let scope = server.scope(&s);
        let mark = s.notice_mark();
        let message = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
            "name":"run_command","arguments":{"command":"identify","params":{"lon":10.5,"lat":45.5,"mode":"visible"}}
        }})
        .to_string();
        let ArchiveStep::Read(mut batch) = server.start_archive_batch(&mut s, &message, scope, vec![], "test") else {
            panic!("Identify must pause for its admitted read");
        };
        let notices = s.notices_since(mark);
        assert_eq!(notices.len(), 1, "one WMS reach refusal");
        let refusal = notices[0].text.clone();
        assert!(refusal.contains("refused WMS"), "{refusal}");
        s.notify("unrelated while reading", false);
        let read = batch.take_read().unwrap().run(&rustgis_engine::analysis::control::Control::new()).unwrap();
        batch.begin_landing(&mut s);
        let result = rustgis_engine::cmd::reads::read_land(&mut s, read);
        let ArchiveStep::Done(Some(reply), _) = batch.finish(&mut s, result) else { panic!("missing reply") };
        let reply: Value = serde_json::from_str(&reply).unwrap();
        let text = reply["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains(&refusal), "{text}");
        assert!(!text.contains("unrelated while reading"), "{text}");
        assert_eq!(text.matches(&refusal).count(), 1);
    }
}
