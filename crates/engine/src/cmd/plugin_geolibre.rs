//! A plugin command's `gp.run` of a GeoLibre tool in the web app (#3890), whose runner answers on
//! a later turn: the call checks the tool's parameters and stages its input files as the Tools pane
//! does ([`external_start`]), then answers `{"pending": true}` and leaves the run to the app, as a
//! download the command leaves to the app does (#1202). Whatever the command did is undone
//! quietly. The app takes the run ([`Session::next_geolibre_run`]), starts the runner with it as
//! the Tools pane does, showing it with Cancel in the status bar, and hands back the runner's
//! answer ([`Session::geolibre_run_landed`]), which is applied as `gp.finish` applies the pane's:
//! its layers added, with an undo step and a history entry. The command then runs again from the
//! start, and that run's `gp.run`, with the same tool and parameters, answers what applying it
//! answered, or the runner's error.
//!
//! Several in one call run one after another: the call's first run is left to the app, and a
//! later one answers `{"pending": true}` without starting, to be left when the command runs again.
//! The same call made again, in the same run or while its run is under way, is that run, not
//! another. Cancel answers the command's run again with the cancelled error; a run the runner has
//! started still finishes, and its answer is dropped. The Tools pane's and plugins' waiting runs
//! share the copied-input byte limit enforced by [`external_start`] and the same count limit.
//!
//! Until the user has loaded the GeoLibre tools in the Tools pane no GeoLibre tool is listed, and
//! the call is refused at once, saying to load them: the call never loads the tool list itself.
//! Only a plugin's command the app runs ([`Session::run_leaving_downloads`]) in the web app leaves
//! its run: on the desktop `gp.run` runs the tool while the call waits, as before. The assistant's
//! `gp.run` in the web app is started apart ([`Session::start_scoped_geolibre_run`]): its call
//! waits for the run as for a read, and answers what applying it answered
//! ([`Session::geolibre_call_landed`]), or the cancelled error.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Value, json};

use crate::cmd::gp::{ExternalOutput, ExternalRun, MAX_ASYNC_RUNS, external_complete, external_start, geolibre_tools};
use crate::{CmdResult, Session};

/// The key a run's request names its tool by (`{"geolibre": "geolibre:slope", "params": …}`),
/// which no download's request has with no address.
const RUN: &str = "geolibre";

/// The suite the GeoLibre tools are published by.
const SOURCE: &str = "geolibre";

/// The prefix of the GeoLibre tools' ids.
const PREFIX: &str = "geolibre:";

/// The map, layers and tables that existed before a plugin command's call ran: any layer or table
/// created during the call is rolled back when the call suspends for a GeoLibre run, so
/// [`external_complete`] would refuse it after the runner finishes.
#[derive(Clone, Default)]
pub(crate) struct CallBaseline {
    map: u64,
    layers: Vec<(u64, u32, u64)>,
    tables: Vec<u32>,
}

impl CallBaseline {
    pub(crate) fn of(s: &Session) -> Self {
        Self {
            map: s.map().instance_id(),
            layers: s.project.maps.iter().flat_map(|m| m.layers.iter().map(|l| (m.instance_id(), l.id, l.instance_id()))).collect(),
            tables: s.project.tables.iter().map(|t| t.id).collect(),
        }
    }
}

/// A GeoLibre run a plugin command left to the app, queued for it. Its staged files are shared
/// ([`ExternalRun::files`]), so copies of the queue hold no second copy of them.
#[derive(Clone)]
pub struct LeftRun {
    /// Its request's number.
    pub request: u64,
    /// The run to start, as the Tools pane starts one.
    pub run: ExternalRun,
    /// The tool's name.
    pub name: String,
    /// The plugin command waiting for it.
    pub command: String,
}

impl LeftRun {
    /// The run to hand to the runner, and what the app keeps of it while it runs.
    pub fn start(self) -> (ExternalRun, Running) {
        let running =
            Running { request: self.request, id: self.run.id, name: self.name, command: self.command, cancelled: self.run.cancel_handle() };
        (self.run, running)
    }

    /// Drops the unstarted run (and its handle to the staged input files), returning its
    /// [`Running`] record so the session can forget or cancel the call.
    pub fn discard(self) -> Running {
        self.start().1
    }
}

/// A run from [`LeftRun::start`] under way on the runner: what the app keeps of it, to hand back
/// its answer ([`Session::geolibre_run_landed`]) or cancel it ([`Session::geolibre_run_cancelled`]).
#[derive(Clone)]
pub struct Running {
    /// Its request's number.
    pub request: u64,
    /// The run's id.
    pub id: u64,
    /// The tool's name.
    pub name: String,
    /// The plugin command waiting for it.
    pub command: String,
    /// The run's Cancel ([`ExternalRun::still`] reads it).
    cancelled: Arc<AtomicBool>,
}

/// Whether a request asks for a GeoLibre run, rather than for a download (which has an address).
pub(crate) fn is_run(q: &Value) -> bool {
    q.get("url").is_none() && q.get(RUN).is_some_and(Value::is_string)
}

/// The tool a run's request asks for.
pub(super) fn tool_of(q: &Value) -> Value {
    q.get(RUN).cloned().unwrap_or(Value::Null)
}

/// Whether this session leaves the GeoLibre runs of plugin commands to the app: the web app's,
/// whose runner answers on a later turn (and a test's that says so).
pub(super) fn leaves_runs(_s: &Session) -> bool {
    #[cfg(any(test, all(feature = "testing", debug_assertions)))]
    {
        _s.geolibre_runs_left || cfg!(target_arch = "wasm32")
    }
    #[cfg(not(any(test, all(feature = "testing", debug_assertions))))]
    {
        cfg!(target_arch = "wasm32")
    }
}

/// Whether a `gp.run` of a GeoLibre tool made now leaves its run to the app: in a plugin's call
/// the app runs, where the runner answers on a later turn.
fn leaves(s: &Session) -> bool {
    leaves_runs(s) && s.leave_downloads && s.call_requests.is_some()
}

/// The GeoLibre tool `tool` names, as `gp.run` resolves it (by id in any case, or by name).
/// `None` for another tool, or none.
fn geolibre_tool(tool: &str) -> Option<rustgis_analysis::ResolvedTool> {
    let resolved = rustgis_analysis::resolve(tool)?;
    (resolved.source() == Some(SOURCE)).then_some(resolved)
}

/// `gp.run` of `tool` with `params` when its run is left to the app: what the run gave, in the
/// command's run again; else `{"pending": true}`. `None` when it runs here.
pub(crate) fn left(s: &mut Session, tool: &str, params: &Value) -> Option<CmdResult> {
    if !leaves(s) {
        return None;
    }
    let resolved = geolibre_tool(tool)?;
    Some(s.left_geolibre_run(tool, resolved, params))
}

/// Why command `id` with `p` names no tool, when it is a `gp.run` of a GeoLibre tool whose run
/// would be left to the app and the user hasn't loaded the GeoLibre tools: none is listed then.
/// Matches only the `geolibre:` tool id prefix (display names can only be resolved once the tool
/// list is loaded). Nothing is left to run, and the tools aren't loaded for it.
pub(crate) fn unloaded(s: &Session, id: &str, p: &Value) -> Option<String> {
    unloaded_when(leaves(s), id, p)
}

/// [`unloaded`] for a call reviewed before it runs in the web app (the assistant's, #3890), whose
/// run would be left to the app too ([`runs_in_app`]).
pub(crate) fn unloaded_in_app(s: &Session, id: &str, p: &Value) -> Option<String> {
    unloaded_when(leaves_runs(s), id, p)
}

fn unloaded_when(leaving: bool, id: &str, p: &Value) -> Option<String> {
    let tool = p.get("tool").and_then(Value::as_str).filter(|_| id == "gp.run")?;
    let geolibre = tool.get(..PREFIX.len()).is_some_and(|start| start.eq_ignore_ascii_case(PREFIX));
    (leaving && geolibre && geolibre_tools().is_empty())
        .then(|| format!("{tool}: load the GeoLibre tools in the Tools pane first (about 25 MB), then run the command again"))
}

/// Whether the assistant's call of command `id` with `p` is a `gp.run` of a GeoLibre tool whose
/// run is left to the web app's runner (#3890): the call then waits for it, as for a read
/// ([`Session::start_scoped_geolibre_run`]), and answers what applying it answered.
pub fn runs_in_app(s: &Session, id: &str, p: &Value) -> bool {
    id == "gp.run" && leaves_runs(s) && p.get("tool").and_then(Value::as_str).and_then(geolibre_tool).is_some()
}

/// Starts admitted `gp.run` `p` for a caller that waits for its run (the assistant's), refused
/// when [`MAX_ASYNC_RUNS`] runs are waiting already, as a plugin's is. Its request is numbered 0:
/// no plugin's request waits for it (theirs count from 1).
pub(crate) fn start_for_call(s: &mut Session, p: &Value) -> Result<LeftRun, String> {
    let tool = p.get("tool").and_then(Value::as_str).unwrap_or_default();
    let params = p.get("params").cloned().unwrap_or(json!({}));
    let name = geolibre_tool(tool).ok_or_else(|| format!("no GeoLibre tool '{tool}'"))?.spec().name.to_string();
    if started(s) >= MAX_ASYNC_RUNS {
        return Err(format!("{name}: {MAX_ASYNC_RUNS} GeoLibre runs are waiting already; run the command again once they have finished"));
    }
    let run = external_start(s, tool, &params)?;
    Ok(LeftRun { request: 0, run, name, command: "gp.run".into() })
}

/// Forgets started run `id`, which no command waits for: it holds its staged input files.
fn drop_started(s: &mut Session, id: u64) {
    #[cfg(feature = "geolibre")]
    s.started.retain(|(n, ..)| *n != id);
    #[cfg(not(feature = "geolibre"))]
    let _ = (s, id);
}

/// How many runs are started and not yet complete, the Tools pane's included.
fn started(s: &Session) -> usize {
    #[cfg(feature = "geolibre")]
    {
        s.started.len()
    }
    #[cfg(not(feature = "geolibre"))]
    {
        let _ = s;
        0
    }
}

impl Session {
    fn left_geolibre_run(&mut self, tool: &str, resolved: rustgis_analysis::ResolvedTool, params: &Value) -> CmdResult {
        let spec = resolved.spec();
        let (id, name) = (spec.id, spec.name);
        // By the tool's id, however the call named it.
        let asked = json!({RUN: id, "params": params});
        if let Some((answer, _)) = self.rerun_answer(&asked) {
            return answer;
        }
        // Asked for already in this call, or by a run before it for the same caller: that run, not
        // another (as a summary's read is, `left_summary`).
        let caller = self.continuation().ok();
        let owns = |n: u64| {
            caller.as_ref().is_some_and(|c| {
                self.url_waits.owner(n).is_some_and(|owner| self.same_url_caller(owner, c) && self.check_continuation(owner).is_ok())
            })
        };
        let now = self.call_requests.as_deref().unwrap_or_default();
        let known = now
            .iter()
            .find(|(_, q)| super::fetch::same_request(q, &asked))
            .map(|(n, _)| *n)
            .or_else(|| self.url_waits.in_flight(&asked, owns));
        let number = match known {
            Some(n) => n,
            // One run at a time for a call: this one is left when the command runs again.
            None if now.iter().any(|(_, q)| is_run(q)) => return Ok(json!({"pending": true})),
            None => {
                self.check_geolibre_baseline(resolved, params)?;
                if started(self) >= MAX_ASYNC_RUNS {
                    return Err(format!(
                        "{name}: {MAX_ASYNC_RUNS} GeoLibre runs are waiting already; run the command again once they have finished"
                    ));
                }
                let run = external_start(self, tool, params)?;
                self.next_request += 1;
                let n = self.next_request;
                self.call_geolibre_runs.push((n, run, name.to_string()));
                n
            }
        };
        if let Some(asked_now) = self.call_requests.as_mut()
            && !asked_now.iter().any(|(n, _)| *n == number)
        {
            asked_now.push((number, asked));
        }
        Ok(json!({"pending": true}))
    }

    /// Queues `runs`, which plugin command `command`'s call left, for the app: those its kept run
    /// waits for. The others (the call failed, or wasn't kept) are forgotten.
    pub(super) fn leave_geolibre_runs(&mut self, runs: Vec<(u64, ExternalRun, String)>, command: &str) {
        for (request, run, name) in runs {
            if self.url_waits.waits_for(request) {
                self.url_waits.runs.push(LeftRun { request, run, name, command: command.to_string() });
            } else {
                drop_started(self, run.id);
            }
        }
    }

    /// Refuses inputs created in the current plugin call before [`external_start`] stages them:
    /// suspending the call rolls those inputs back, so [`external_complete`] would fail after
    /// running the tool (or a file-typed input would stage a layer that disappears on rollback).
    fn check_geolibre_baseline(&self, resolved: rustgis_analysis::ResolvedTool, params: &Value) -> Result<(), String> {
        let Some(baseline) = &self.call_geolibre_baseline else { return Ok(()) };
        let spec = resolved.spec();
        let name = spec.name;
        if self.map().instance_id() != baseline.map {
            return Err(format!(
                "{name}: the active map changed in this plugin command; run the GeoLibre tool on a map that existed before the command"
            ));
        }
        let Some((layers, tables)) = self.current_tool_targets() else {
            return Err(format!("{name}: could not verify the GeoLibre tool's input targets for this plugin command"));
        };
        let refuse_layer = |layer: &str| {
            format!(
                "{name}: layer '{layer}' was created in this plugin command and won't exist while the GeoLibre tool runs; create it in a separate command first"
            )
        };
        let refuse_table = |table: &str| {
            format!(
                "{name}: table '{table}' was created in this plugin command and won't exist while the GeoLibre tool runs; create it in a separate command first"
            )
        };
        for (map, id, instance) in layers {
            if !baseline.layers.contains(&(map, id, instance)) {
                let layer = self
                    .project
                    .maps
                    .iter()
                    .find(|m| m.instance_id() == map)
                    .and_then(|m| m.layer(id))
                    .map_or("input layer", |l| l.name.as_str());
                return Err(refuse_layer(layer));
            }
        }
        for id in tables {
            if !baseline.tables.contains(&id) {
                let table = self.project.tables.iter().find(|t| t.id == id).map_or("input table", |t| t.name.as_str());
                return Err(refuse_table(table));
            }
        }
        // Policy target binding excludes `data_kind: "file"` inputs (`ParamKind::Path`/`Text`),
        // which GeoLibre still stages when they name a map layer or table. Check every name
        // `staged_names` will stage against the pre-call baseline as well.
        #[cfg(feature = "geolibre")]
        {
            let resolved_params = resolved.resolve_params(params)?;
            let map_id = self.map().instance_id();
            for input in rustgis_geolibre::staged_names(spec, &resolved_params)? {
                if let Some(layer) = self.map().layer_by_name(input) {
                    if !baseline.layers.contains(&(map_id, layer.id, layer.instance_id())) {
                        return Err(refuse_layer(&layer.name));
                    }
                } else if let Some(table) = self.project.tables.iter().find(|t| t.name.eq_ignore_ascii_case(input))
                    && !baseline.tables.contains(&table.id)
                {
                    return Err(refuse_table(&table.name));
                }
            }
        }
        #[cfg(not(feature = "geolibre"))]
        let _ = params;
        Ok(())
    }

    /// Tests: leaves a run of `tool` with `params` to the app as plugin command `command`'s kept
    /// call would, including [`external_start`]'s shared copied-input byte limit.
    #[cfg(all(test, feature = "geolibre", not(target_arch = "wasm32")))]
    pub(crate) fn leave_test_geolibre_run(&mut self, tool: &str, params: &Value, command: &str) -> Result<(), String> {
        let spec = geolibre_tool(tool).ok_or("not a GeoLibre tool")?.spec();
        let (id, name) = (spec.id, spec.name);
        let run = external_start(self, tool, params)?;
        self.next_request += 1;
        let n = self.next_request;
        self.url_waits.wait(n, json!({RUN: id, "params": params}));
        self.leave_geolibre_runs(vec![(n, run, name.to_string())], command);
        Ok(())
    }

    /// Forgets the started runs of the GeoLibre runs queued now that `kept` (the waits a failed
    /// command restores) doesn't have: nothing will take them, and they would count toward
    /// [`MAX_ASYNC_RUNS`]. Their staged files stop counting when their last runner copy goes.
    pub(crate) fn drop_geolibre_runs_beside(&mut self, kept: &super::fetch::UrlWaits) {
        let lost: Vec<u64> =
            self.url_waits.runs.iter().filter(|r| !kept.runs.iter().any(|k| k.request == r.request)).map(|r| r.run.id).collect();
        for id in lost {
            drop_started(self, id);
        }
    }

    /// Drops the GeoLibre run queued as request `n`, which the app hasn't taken: whether there was one.
    pub(super) fn drop_queued_geolibre_run(&mut self, n: u64) -> bool {
        let Some(i) = self.url_waits.runs.iter().position(|r| r.request == n) else { return false };
        let left = self.url_waits.runs.remove(i);
        drop_started(self, left.run.id);
        true
    }

    /// The next GeoLibre run plugin commands left to the app, for it to start on the browser's
    /// runner as the Tools pane starts one ([`LeftRun::start`]), and hand its answer to
    /// [`Session::geolibre_run_landed`] (or cancel it with [`Session::geolibre_run_cancelled`]).
    pub fn next_geolibre_run(&mut self) -> Option<LeftRun> {
        while !self.url_waits.runs.is_empty() {
            let left = self.url_waits.runs.remove(0);
            if self.url_waits.waits_for(left.request) {
                return Some(left);
            }
            drop_started(self, left.run.id);
        }
        None
    }

    /// The runner's answer to `running`: applied as `gp.finish` applies a Tools pane run (its
    /// layers added, with an undo step and a history entry), and what that answered kept for its
    /// command, which then runs again. A run its command no longer waits for is said and not
    /// applied.
    pub fn geolibre_run_landed(&mut self, running: &Running, out: ExternalOutput) {
        if let Some(err) = self.url_waits.owner(running.request).and_then(|c| self.check_delivery_owner(c).err()) {
            self.notify(format!("{}: {err}", running.name), true);
            return;
        }
        if !self.url_waits.waits_for(running.request) {
            drop_started(self, running.id);
            self.url_waits.refused(running.request);
            self.notify(
                format!("{}: it finished after its plugin command stopped waiting, so its result wasn't added", running.name),
                true,
            );
            return;
        }
        let answer = external_complete(self, running.id, out).and_then(|()| self.finish_gp(running.id));
        let added = super::fetch::Added::of(self.map(), &answer);
        self.url_waits.land(running.request, answer, added);
    }

    /// Cancels `running`: its command runs again with the cancelled error as the answer, and
    /// nothing is applied. A runner that started it still finishes it; its answer is to be dropped.
    pub fn geolibre_run_cancelled(&mut self, running: &Running) {
        self.drop_geolibre_call(running);
        if self.url_waits.waits_for(running.request) {
            let error = rustgis_data::error::ErrorCode::OperationCancelled.message(format!("{} was cancelled", running.name));
            self.url_waits.land(running.request, Err(error), super::fetch::Added::default());
        } else {
            self.url_waits.refused(running.request);
        }
    }

    /// The runner's answer to `running`, a run the assistant's call left to the app
    /// ([`Session::start_scoped_geolibre_run`]): applied as `gp.finish` applies a Tools pane run
    /// (its layers added, with an undo step and a history entry). What that answered is the call's.
    pub fn geolibre_call_landed(&mut self, running: &Running, out: ExternalOutput) -> CmdResult {
        external_complete(self, running.id, out).and_then(|()| self.finish_gp(running.id))
    }

    /// Cancels `running`, a run the assistant's call left to the app: nothing is applied, and the
    /// call answers the cancelled error given. A runner that started it still finishes it; its
    /// answer is to be dropped.
    pub fn geolibre_call_cancelled(&mut self, running: &Running) -> String {
        self.drop_geolibre_call(running);
        rustgis_data::error::ErrorCode::OperationCancelled.message(format!("{} was cancelled", running.name))
    }

    /// Forgets `running`, which nothing waits for any more (its caller stopped): its staged input
    /// files go, and a runner that hasn't started it doesn't.
    pub fn drop_geolibre_call(&mut self, running: &Running) {
        running.cancelled.store(true, Ordering::Relaxed);
        drop_started(self, running.id);
    }
}
