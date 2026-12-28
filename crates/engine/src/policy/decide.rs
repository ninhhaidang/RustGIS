use super::{
    Effect, Effects,
    plan::{Node, Op},
    scope::{AgentAccess, AssistantAccess, Kind, Scope},
};
use crate::Session;
use rustgis_plugins::manifest::Permission;
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Decision {
    Allow,
    Remember,
    Ask,
    Deny,
}
/// Lazily resolves protected roots once for all nodes checked in this decision.
#[derive(Default)]
pub(super) struct DecisionContext {
    #[cfg(not(target_arch = "wasm32"))]
    protected_roots: std::cell::OnceCell<Option<Vec<std::path::PathBuf>>>,
    /// The files each node [`Self::held`] checked, and what it found of the one the call names
    /// ([`open_guard`]).
    #[cfg(not(target_arch = "wasm32"))]
    seen: std::cell::RefCell<Vec<(Vec<std::path::PathBuf>, Named)>>,
    /// The files Project folder access let through because they stay in this folder
    /// ([`super::folder::stays_inside`]): their guard keeps them there as they are opened.
    #[cfg(not(target_arch = "wasm32"))]
    inside: std::cell::RefCell<Vec<(Vec<std::path::PathBuf>, std::path::PathBuf)>>,
}

/// What a check of a node's files found, for the guard they are opened under.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Copy, PartialEq)]
enum Named {
    /// The file the call names isn't in, or linked into, a protected root, whether or not all the
    /// others could be listed.
    Outside,
    /// It is in one, or can't be resolved: only the user's approval runs it, for that file. One
    /// that couldn't be resolved is then refused as it is opened.
    InRoot,
    /// The roots aren't known, or the call names no one file.
    Unknown,
}

impl DecisionContext {
    /// What holds a file operation back at Full access ([`super::protected_files::held_place`]).
    fn held<'n>(&self, _node: &'n Node) -> Held<'n> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let held = super::protected_files::held_place(_node, &self.protected_roots);
            // A file found with the one the call names (a Shapefile's part, the style beside it)
            // in a protected root keeps the guard, which refuses it as it is opened. When the
            // named file is itself in one (or can't be resolved), it decides alone: only the user's
            // approval runs it, and the guard lets through that file and its own parts (#5119).
            let named = match held {
                Held::No | Held::Unlisted(_) | Held::Protected { with: true, .. } | Held::Unresolved { with: true, .. } => Named::Outside,
                Held::Protected { with: false, .. } | Held::Unresolved { with: false, .. } if _node.file_given.is_some() => Named::InRoot,
                Held::Protected { .. } | Held::Unresolved { .. } | Held::UnknownRoots => Named::Unknown,
            };
            self.seen.borrow_mut().push((super::protected_files::bound(_node), named));
            held
        }
        #[cfg(target_arch = "wasm32")]
        Held::No
    }

    /// Checks `node`'s files only for the guard a run the user approves opens them under
    /// ([`open_guard`] reads what was checked): the decision doesn't depend on what it finds, but
    /// dropping the call leaves an approved run's files unguarded (#4128).
    fn check_for_guard(&self, node: &Node) {
        self.held(node);
    }
}

/// The guard a run of `node` opens its files under (#4005): its files and the protected roots the
/// decision in `context` checked them against, at an access level or for a relay that reviews each
/// step (#4128), when none was in, or linked into, one of them (all of them, or those it could
/// list). Taken from that decision,
/// not a second look, so a file swapped after it is still guarded. A step the user approved while
/// that was so keeps the guard its review fixed (`approved`, [`Node::guard_opens`]), with the
/// roots as they are now when they can be listed. `None` when the decision didn't check them. The
/// file the call names, found in a root or not resolved, runs only by the user's approval, which
/// covers it where it led then, and its own parts
/// ([`rustgis_data::open_guard::Guard::approving`]); any other file in a root is refused as an
/// approved run opens it. Files Project folder access let through are also kept to its folder
/// ([`rustgis_data::open_guard::Guard::inside`]).
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn open_guard(
    context: &DecisionContext,
    scope: &Scope,
    node: &Node,
    approved: Option<rustgis_data::open_guard::Guard>,
) -> Option<rustgis_data::open_guard::Guard> {
    let files = super::protected_files::bound(node);
    let seen = context.seen.borrow();
    let looks: Vec<Named> = seen.iter().filter(|(checked, _)| *checked == files).map(|(_, named)| *named).collect();
    let known = !looks.is_empty() && !looks.contains(&Named::Unknown);
    // Only what its review found is approved: a file led into a root since then isn't.
    let named = node.file_given.as_deref().filter(|_| approved.is_none() && looks.iter().all(|look| *look == Named::InRoot));
    let inside = context
        .inside
        .borrow()
        .iter()
        .find(|(checked, _)| *checked == files)
        .map(|(_, folder)| folder.clone())
        .or_else(|| approved.as_ref().and_then(|guard| guard.inside_folder().map(std::path::Path::to_path_buf)));
    match context.protected_roots.get() {
        Some(Some(roots)) if known || approved.is_some() => {
            let guard = rustgis_data::open_guard::Guard::new(roots.clone(), &files, way_out(&scope.kind).0);
            let guard = match (&approved, named) {
                (Some(approved), _) => guard.approving_as(approved),
                (None, Some(named)) => {
                    let listed = node.file_places.iter().flatten().cloned();
                    let (parts, others): (Vec<_>, Vec<_>) = listed.partition(|_| !node.file_written);
                    guard.approving(named, &parts, &others.into_iter().chain(node.file_read.clone()).collect::<Vec<_>>())
                }
                (None, None) => guard,
            };
            Some(match inside {
                Some(folder) => guard.inside(folder),
                None => guard,
            })
        }
        _ => approved,
    }
}

/// What holds a file operation back at Full access.
// The browser binds no files, so there only `No` is made ([`DecisionContext::held`]).
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Held<'a> {
    No,
    /// The files it reads or writes can't all be listed before it runs, for this reason.
    Unlisted(&'a crate::cmd::Unlisted),
    /// The app's own folders couldn't be listed.
    UnknownRoots,
    /// `path`, or with `with` a file read or written with it, is in, or links into, the app's
    /// settings, data or plugin folders.
    Protected {
        path: &'a std::path::Path,
        with: bool,
    },
    /// The same, for a file that couldn't be resolved to tell.
    Unresolved {
        path: &'a std::path::Path,
        with: bool,
    },
}

/// Which check made a step ask: its refusal states this reason and no other ([`unasked`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Why<'n> {
    Runs,
    /// This caller's access level asks for the effect; a higher one may run it.
    Level(Effect),
    /// The effect asks at this caller's level and at Full access.
    Always(Effect),
    /// It uses saved connections, sign-ins or keys.
    Connection,
    /// It writes the command log or saved sources, or runs SQL.
    LogOrSql,
    /// It saves words as the user's own ([`users_word`]).
    UsersWord,
    /// Its files ([`Held`]).
    Files(Held<'n>),
    /// The caller may not run it at all ([`refusal`]).
    Denied,
}
type Verdict<'n> = (Decision, Why<'n>);
/// The strictest verdict; the first of equals keeps its reason.
fn strictest<'n>(verdicts: impl Iterator<Item = Verdict<'n>>) -> Verdict<'n> {
    verdicts.fold((Decision::Allow, Why::Runs), |worst, v| if v.0 > worst.0 { v } else { worst })
}

/// The one permission table. A new effect requires an explicit disposition here.
pub(super) fn decide(s: &Session, scope: &Scope, node: &Node, context: &DecisionContext) -> Result<Decision, String> {
    verdict(s, scope, node, context).map(|(d, _)| d)
}
/// [`decide`]'s decision with the reason for it.
fn verdict<'n>(s: &Session, scope: &Scope, node: &'n Node, context: &DecisionContext) -> Result<Verdict<'n>, String> {
    // Base access refusal supplies actionable guidance even for an attached read-only caller.
    // An admitted operation still checks live settings and its captured load before any work.
    let v = kind(s, &scope.kind, node, context);
    if v.0 == Decision::Deny {
        return Err(rustgis_data::error::ErrorCode::OperationNotPermitted.message(refusal(s, &scope.kind, node)));
    }
    scope.check(node.effects)?;
    node.current()?;
    Ok(v)
}
/// Applies one table to the current principal and its narrowing intersections.
fn kind<'n>(s: &Session, k: &Kind, node: &'n Node, context: &DecisionContext) -> Verdict<'n> {
    use Decision::*;
    use Effect::*;
    let (runs, denied) = ((Allow, Why::Runs), (Deny, Why::Denied));
    match k {
        Kind::User => runs,
        Kind::Peer => {
            if node.effects.contains(Replaces) && !node.effects.contains(Files) {
                runs
            } else {
                denied
            }
        }
        Kind::Assistant(access) => {
            let level = at_level(s, *access, node, context, false);
            if users_word(node.id()) { strictest([level, (Ask, Why::UsersWord)].into_iter()) } else { level }
        }
        Kind::Agent { access: AgentAccess::Level(access), users_project, actor } => {
            if node.effects.contains(History) && !owns_history(s, node, *users_project, actor.as_deref()) {
                denied
            } else {
                at_level(s, *access, node, context, !users_project)
            }
        }
        Kind::Agent { access: AgentAccess::Full, .. } => runs,
        Kind::Agent { access, users_project, actor } => strictest(node.effects.iter().map(|e| match e {
            Edits => runs,
            Files | Network | Plugin => match access {
                AgentAccess::Refuse => denied,
                AgentAccess::Review => {
                    // Its files are still checked, so a run the user approves opens them under
                    // the guard (#4128).
                    if e == Files {
                        context.check_for_guard(node);
                    }
                    (Ask, Why::Level(e))
                }
                AgentAccess::CliYes if full_access_asks(node.id(), !users_project) => (Ask, Why::LogOrSql),
                AgentAccess::CliYes if e == Files => match context.held(node) {
                    Held::No => runs,
                    held => (Ask, Why::Files(held)),
                },
                AgentAccess::Allow | AgentAccess::CliYes | AgentAccess::Full => runs,
                AgentAccess::Level(level) => at_level(s, *level, node, context, !users_project),
            },
            Automation | Reserved | Unreviewed => denied,
            Replaces if *users_project => denied,
            Replaces => runs,
            History if owns_history(s, node, *users_project, actor.as_deref()) => runs,
            History => denied,
        })),
        Kind::Item { within, .. } => {
            let own = node.effects.iter().any(|e| !matches!(e, Edits | History))
                || match &node.op {
                    Op::Tool(pin) => super::effects::imported("gp.run", &serde_json::json!({"tool":pin.spec().id,"params":node.params})),
                    _ => super::effects::imported(node.id(), &node.params),
                };
            if own { denied } else { kind(s, within, node, context) }
        }
        Kind::Plugin { pin, within } => {
            if is_plugin_blocked_database_command(node.id()) {
                return denied;
            }
            let m = &pin.0.manifest;
            let own = node.effects.iter().all(|e| match e {
                Edits => m.has(Permission::Edit),
                Files => {
                    m.has(Permission::Files)
                        || s.registry.get(node.id()).and_then(|spec| spec.stays_in_project).is_some_and(|stays| stays(s, &node.params))
                }
                Network => m.has(Permission::Network),
                Plugin => matches!(&node.op, Op::Tool(t) if t.plugin().is_some_and(|p| p.0.manifest.id == m.id)) && m.has(Permission::Edit),
                Automation | Reserved | Replaces | History | Unreviewed => false,
            });
            if !own {
                return denied;
            }
            // Approval of this plugin admits its manifest's host requests. Item restrictions
            // remain an intersection; the outer caller cannot grant an imported item authority.
            /// Retains imported-item restrictions inside an approved plugin manifest.
            fn item<'n>(s: &Session, k: &Kind, n: &'n Node, context: &DecisionContext) -> Verdict<'n> {
                match k {
                    Kind::Item { .. } => kind(s, k, n, context),
                    Kind::Plugin { within, .. } => item(s, within, n, context),
                    // Not in the plan the user approved, so no card showed the words it saves.
                    Kind::Assistant(_) if users_word(n.id()) => (Decision::Ask, Why::UsersWord),
                    _ => (Decision::Allow, Why::Runs),
                }
            }
            item(s, within, node, context)
        }
    }
}

/// Agents take back only their own top step in a shared project.
fn owns_history(s: &Session, node: &Node, users_project: bool, actor: Option<&str>) -> bool {
    if users_project && actor.is_none() {
        return false;
    }
    let top = if node.id() == "edit.undo" { s.undo_actor() } else { s.redo_actor() };
    actor.is_none_or(|me| top.is_none_or(|by| by == Some(me)))
}

/// The same dispositions apply wherever the user chooses an access level.
fn at_level<'n>(s: &Session, access: AssistantAccess, node: &'n Node, context: &DecisionContext, private_project: bool) -> Verdict<'n> {
    use Decision::*;
    use Effect::*;
    let full = access == AssistantAccess::Full;
    #[cfg(not(target_arch = "wasm32"))]
    let folder =
        (access == AssistantAccess::ProjectFolder && node.effects.contains(Files)).then(|| s.assistant_project_folder().ok()).flatten();
    #[cfg(target_arch = "wasm32")]
    let folder: Option<std::path::PathBuf> = None;
    let in_folder = folder.as_deref().is_some_and(|folder| super::folder::stays_inside(s, node, folder));
    #[cfg(not(target_arch = "wasm32"))]
    if in_folder && let Some(folder) = &folder {
        context.inside.borrow_mut().push((super::protected_files::bound(node), folder.clone()));
    }
    let by_effect = strictest(node.effects.iter().map(|e| match e {
        Edits | History => (Allow, Why::Runs),
        Files if in_folder => (Allow, Why::Runs),
        Files | Network | Plugin | Automation if full && !full_access_asks(node.id(), private_project) => (Allow, Why::Runs),
        Files | Network if full => (Ask, Why::LogOrSql),
        Reserved if full && full_access_runs(node.id()) => (Allow, Why::Runs),
        Files | Network => (Remember, Why::Level(e)),
        Replaces if private_project => (Allow, Why::Runs),
        Plugin | Automation if !full => (Ask, Why::Level(e)),
        Reserved if full_access_runs(node.id()) => (Ask, Why::Level(e)),
        Plugin | Automation | Reserved | Replaces => (Ask, Why::Always(e)),
        Unreviewed => (Deny, Why::Denied),
    }));
    if (full || folder.is_some()) && node.id().starts_with("connection.") && !node.effects.contains(Unreviewed) {
        return (Ask, Why::Connection);
    }
    // A step that asks at every level says that, not what else holds it back.
    if matches!(by_effect.1, Why::Always(_) | Why::Denied) {
        return by_effect;
    }
    if (full || folder.is_some()) && node.effects.contains(Files) && !node.effects.contains(Unreviewed) {
        if full_access_asks(node.id(), private_project) {
            // Its files are still checked, so a run the user approves keeps the guard on them (#4005).
            context.check_for_guard(node);
            return (Ask, Why::LogOrSql);
        }
        // Only Full access is told which file: below it every file it reads or writes may ask.
        match context.held(node) {
            Held::No => {}
            held if full => return (Ask, Why::Files(held)),
            _ => return (Ask, Why::Level(Files)),
        }
    } else if node.effects.contains(Files) && !node.effects.contains(Unreviewed) {
        // At Ask access, and at Project folder access with no project folder to use, every file
        // asks, so its decision doesn't hang on them. They are still checked, so a run the user approves,
        // or one remembered, opens them under the guard (#4128).
        context.check_for_guard(node);
    }
    by_effect
}

/// Names the strongest external effect for an approval/refusal.
pub(super) fn reason(effects: Effects) -> &'static str {
    use Effect::*;
    if effects.contains(Unreviewed) {
        "it uses an unreviewed external runner or plugin"
    } else if effects.contains(Plugin) {
        "it runs a plugin's code; approve each run"
    } else if effects.contains(Replaces) {
        "it replaces the open project"
    } else if effects.contains(Automation) || effects.contains(Reserved) {
        "it is reserved to you (plugins, scripts, tasks, models and the GeoLibre runner)"
    } else if effects.contains(Files) && effects.contains(Network) {
        "it reads files and connects to addresses on the internet"
    } else if effects.contains(Files) {
        "it reads or writes files on this computer"
    } else if effects.contains(Network) {
        "it connects to an address on the internet"
    } else {
        "this operation needs your approval"
    }
}
/// Why an operation that asks was not run where nothing can ask for approval (the standalone MCP
/// server, a run with no approval to consume): the step that asks, the check that held it back
/// ([`Why`]), and what lets it run (#3985).
pub(super) fn unasked(s: &Session, scope: &Scope, root: &Node, context: &DecisionContext) -> String {
    /// The deepest step of `n` that doesn't run as it is: a script's or a task's line, not the script.
    fn asking<'a>(s: &Session, scope: &Scope, n: &'a Node, context: &DecisionContext) -> Option<&'a Node> {
        n.children
            .iter()
            .find_map(|c| asking(s, scope, c, context))
            .or_else(|| (decide(s, scope, n, context).ok() != Some(Decision::Allow)).then_some(n))
    }
    let node = asking(s, scope, root, context).unwrap_or(root);
    let (decision, why) = match verdict(s, scope, node, context) {
        Ok(verdict) => verdict,
        Err(refused) => return refused,
    };
    // A save refused as named fails at every level: its reason, not a higher level, is the way out.
    // Only a save's: its own input errors (no destination, no path, a name a project can't take)
    // don't depend on the disk, where another resolver's error might tell this caller about a file.
    let save = matches!(node.id(), "project.save" | "project.saveAs");
    let why = match (why, &node.unlisted) {
        (Why::Level(_), refused @ crate::cmd::Unlisted::Refused(_)) if save => Why::Files(Held::Unlisted(refused)),
        (why, _) => why,
    };
    let way_out = way_out(&scope.kind);
    let line = node.line.map(|line| format!("line {line}: ")).unwrap_or_default();
    let refusal = rustgis_data::error::ErrorCode::with_context(&why_text(why, way_out), format!("{line}'{}' was not run", node.id()));
    let refusal = format!("{refusal}. This call can't ask for your approval");
    if matches!(decision, Decision::Ask | Decision::Remember)
        && !matches!(why, Why::Files(Held::Unlisted(crate::cmd::Unlisted::Refused(_))))
    {
        rustgis_data::error::ErrorCode::ApprovalRequired.message(refusal)
    } else {
        refusal
    }
}

/// The way out a refusal names for this caller: what it may do itself, and its Full access. It
/// names what the caller has: a standalone server's options, or the app's settings.
fn way_out(k: &Kind) -> (&'static str, &'static str) {
    /// The principal an imported item or a plugin narrows: whose way out the refusal names.
    fn principal(k: &Kind) -> &Kind {
        match k {
            Kind::Item { within, .. } | Kind::Plugin { within, .. } => principal(within),
            other => other,
        }
    }
    match principal(k) {
        Kind::Agent { users_project: false, .. } => ("run it in the RustGIS app or with rustgis-cli run", "--access full"),
        Kind::Agent { .. } => ("run it yourself in RustGIS", "Connected agent access at Full access"),
        _ => ("run it yourself in RustGIS", "the assistant's Full access"),
    }
}

/// The words for a [`Why`], with the caller's way out: what it may do itself, and its Full access.
fn why_text(why: Why<'_>, (yourself, full_level): (&str, &str)) -> String {
    use crate::cmd::Unlisted;
    let effect = |e| reason(Effects::NONE.with(e));
    match why {
        // Full access still asks for some steps, so this doesn't promise it runs this one.
        Why::Level(e) => {
            format!("{}, and this caller's access level asks you first; {yourself}, or see whether {full_level} runs it", effect(e))
        }
        Why::Always(e) => format!("{}; {yourself}", effect(e)),
        Why::Runs | Why::Denied => format!("{}; {yourself}", reason(Effects::NONE)),
        Why::Connection => format!("it uses saved connections, sign-ins or keys, which only you manage; {yourself}"),
        Why::LogOrSql => {
            format!("it writes the command log or saved sources, or runs SQL whose files can't be listed before it runs; {yourself}")
        }
        Why::UsersWord => format!("it saves a reason as yours, which only you can give; {yourself}"),
        Why::Files(Held::Unlisted(Unlisted::Replaces(path))) => {
            format!("{} already exists and isn't the open project's file; save to a new file, or {yourself}", path.display())
        }
        Why::Files(Held::Unlisted(Unlisted::Unchecked(path))) => {
            format!("RustGIS couldn't check {} against the open project's file; save to another file, or {yourself}", path.display())
        }
        Why::Files(Held::Unlisted(Unlisted::Refused(refused))) => refused.clone(),
        Why::Files(Held::Unlisted(Unlisted::LargeFolder(dir))) => format!(
            "{} has too many entries for RustGIS to list a file's companion files (a raster's world file, .aux.xml and .prj, a Shapefile's .shx, .dbf and .prj) before it runs; move the file and its companion files to a smaller folder, or {yourself}",
            dir.display()
        ),
        Why::Files(Held::No | Held::Unlisted(Unlisted::Unknown | Unlisted::UnlistedFolder(_))) => {
            format!("RustGIS can't list every file it would read or write before it runs; {yourself}")
        }
        Why::Files(Held::UnknownRoots) => {
            format!("RustGIS couldn't list its own settings and plugin folders to check the files against; {yourself}")
        }
        // A file opened later is refused in the same words ([`open_guard`]).
        Why::Files(Held::Protected { path, with }) => rustgis_data::open_guard::protected(path, with, yourself),
        Why::Files(Held::Unresolved { path, with }) => rustgis_data::open_guard::unresolved(path, with, yourself),
    }
}

/// Explains denial without exposing private source or account equality data.
fn refusal(s: &Session, k: &Kind, n: &Node) -> String {
    match k {
        Kind::Item { kind, name, .. } => format!(
            "{}: this {kind} '{name}' came from a file, or was made or changed by an assistant, agent or plugin, so its steps may only edit the project; recreate the step yourself to run it",
            n.id()
        ),
        Kind::Plugin { pin, .. } => {
            let m = &pin.0.manifest;
            if is_plugin_blocked_database_command(n.id()) {
                return format!("{} cannot run '{}' (plugins can't access databases or run SQL)", m.name, n.id());
            }
            if let Op::Tool(tool) = &n.op
                && tool.plugin().is_some_and(|p| p.0.manifest.id != m.id)
            {
                return format!("{} cannot run '{}' (another plugin's code)", m.name, n.id());
            }
            let missing = if n.effects.contains(Effect::Edits) && !m.has(Permission::Edit) {
                Some("'edit' permission")
            } else if n.effects.contains(Effect::Files)
                && n.effects.contains(Effect::Network)
                && (!m.has(Permission::Files) || !m.has(Permission::Network))
            {
                Some("'files' and 'network' permissions")
            } else if n.effects.contains(Effect::Files) && !m.has(Permission::Files) {
                Some("'files' permission")
            } else if n.effects.contains(Effect::Network) && !m.has(Permission::Network) {
                Some("'network' permission")
            } else {
                None
            };
            match missing {
                Some(permission) => format!("{} needs the {permission} to run '{}'", m.name, n.id()),
                None => {
                    format!("{} cannot run '{}' (plugins can't run another plugin's code, automation or reserved actions)", m.name, n.id())
                }
            }
        }
        _ if n.effects.contains(Effect::History) => {
            let top = if n.id() == "edit.undo" { s.undo_actor() } else { s.redo_actor() };
            let whose = if top == Some(None) { "the user's" } else { "another agent's" };
            format!("an agent cannot undo or redo {whose} step; it undoes and redoes only its own top step")
        }
        _ => format!(
            "'{}' was not run: {}. This caller needs approval or --yes; these actions are reserved to the user unless this caller has full access",
            n.id(),
            reason(n.effects)
        ),
    }
}

/// File effects targeting the log or settings, or SQL whose sources cannot be inferred from
/// a database parameter. The session script reads the log too, but in an agent's own session (a
/// standalone server's, `private`) the log holds only the agent's commands: there it is an
/// ordinary file command.
fn full_access_asks(id: &str, private: bool) -> bool {
    matches!(
        id,
        "project.log" | "project.exportLog" | "sources.save" | "sources.favourite" | "sources.remove" | "sql.query" | "layer.addSql"
    ) || (id == "project.sessionScript" && !private)
}

/// Project edits that save words as the user's own: the reason features need no attention
/// (`attention.exclude`, #5245). The assistant asks before each at every access level, with the
/// words on the card, so a reason it wrote isn't saved as the user's unseen. Taking one back
/// (`attention.include`) brings the features back to Needs attention and runs as other edits do.
/// A plugin the assistant runs may not save them: what it asks for isn't known when its run is
/// approved. Connected agents and MCP clients aren't asked here: their own clients approve each tool call,
/// with its parameters.
pub(super) fn users_word(id: &str) -> bool {
    id == "attention.exclude"
}

/// The `Reserved` commands the assistant's Full access runs without asking: they work with data,
/// models and plugins already there. Every other one asks: installing, enabling or removing
/// plugins and the GeoLibre runner, sign-ins, connections and their saved credentials, S3 listings
/// that use a connection, extensions, the command log and other app settings. A new `Reserved`
/// command asks until it is listed here.
fn full_access_runs(id: &str) -> bool {
    matches!(
        id,
        "gpkg.saveEdits"
            | "pg.saveEdits"
            | "layer.addDownload"
            | "model.new"
            | "model.save"
            | "plugin.list"
            | "plugin.registry"
            | "plugin.panel"
    )
}

/// Direct database and SQL commands are excluded from plugins even when a plugin holds `files`
/// and `network` permissions: they can use the user's live PostGIS session, reach local database
/// hosts outside HTTP address checks, or run DuckDB SQL. A DuckDB or GeoPackage file's tables
/// added with `layer.addData` stay a file read under `files`: that path runs no SQL the caller
/// writes, reaches no host and uses no saved session.
fn is_plugin_blocked_database_command(id: &str) -> bool {
    matches!(
        id,
        "pg.tables"
            | "pg.addLayer"
            | "pg.discardEdits"
            | "info.databaseTables"
            | "layer.addDatabase"
            | "sql.query"
            | "sql.schema"
            | "layer.addSql"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::Unlisted;

    /// Each reason a decision can give ([`Why`]) gets words that name it, and no other reason's.
    #[test]
    fn decide_refusal_text_names_each_reason() {
        let path = std::path::Path::new("C:/data/dem.tif");
        let replaces = Unlisted::Replaces(path.into());
        let unchecked = Unlisted::Unchecked(path.into());
        let large = Unlisted::LargeFolder("C:/data".into());
        let unreadable = Unlisted::UnlistedFolder("C:/data".into());
        let refused = Unlisted::Refused("this project hasn't been saved yet; use Save As (project.saveAs with a path)".into());
        let way_out = ("run it yourself", "Full access");
        let cases: Vec<(Why<'_>, &str)> = vec![
            (
                Why::Level(Effect::Files),
                "reads or writes files on this computer, and this caller's access level asks you first; run it yourself, or see whether Full access runs it",
            ),
            (Why::Level(Effect::Network), "connects to an address on the internet, and this caller's access level asks you first"),
            (Why::Always(Effect::Reserved), "it is reserved to you"),
            (Why::Always(Effect::Replaces), "it replaces the open project; run it yourself"),
            (Why::Always(Effect::Plugin), "it runs a plugin's code"),
            (Why::Connection, "saved connections, sign-ins or keys"),
            (Why::LogOrSql, "the command log or saved sources, or runs SQL"),
            (Why::Files(Held::Unlisted(&Unlisted::Unknown)), "can't list every file it would read or write"),
            (Why::Files(Held::Unlisted(&replaces)), "dem.tif already exists and isn't the open project's file"),
            (Why::Files(Held::Unlisted(&unchecked)), "couldn't check C:/data/dem.tif against the open project's file"),
            (Why::Files(Held::Unlisted(&refused)), "this project hasn't been saved yet; use Save As (project.saveAs with a path)"),
            (Why::Files(Held::Unlisted(&unreadable)), "can't list every file it would read or write"),
            (Why::Files(Held::Unlisted(&large)), "C:/data has too many entries for RustGIS to list a file's companion files"),
            (Why::Files(Held::UnknownRoots), "couldn't list its own settings and plugin folders"),
            (Why::Files(Held::Protected { path, with: false }), "C:/data/dem.tif is in, or links into, RustGIS's own settings"),
            (Why::Files(Held::Protected { path, with: true }), "a file it reads or writes with C:/data/dem.tif is in, or links into"),
            (Why::Files(Held::Unresolved { path, with: false }), "couldn't resolve C:/data/dem.tif to check it"),
            (Why::Files(Held::Unresolved { path, with: true }), "couldn't resolve a file it reads or writes with C:/data/dem.tif"),
        ];
        let phrases = [
            "asks you first",
            "reserved to you",
            "already exists",
            "is in, or links into",
            "couldn't resolve",
            "can't list every file",
            "too many entries",
        ];
        for (why, expected) in cases {
            let text = why_text(why, way_out);
            assert!(text.contains(expected), "{why:?}: {text}");
            // No other reason's words slip in.
            for phrase in phrases.iter().filter(|phrase| !expected.contains(*phrase)) {
                assert!(!text.contains(phrase), "{why:?} also says {phrase:?}: {text}");
            }
        }
    }

    /// The guard comes from the decision's own look at the files: a folder swapped for a link into
    /// RustGIS's own folders after the decision, but before the guard is fixed, is still refused
    /// as the file is opened (#4005).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn decide_open_guard_comes_from_the_decisions_own_look_at_the_files() {
        use crate::tests::open_guard::{GEOJSON, Swap, YOURSELF, assistant};
        if crate::tests::isolate_process_test("policy::decide::tests::decide_open_guard_comes_from_the_decisions_own_look_at_the_files") {
            return;
        }
        let s = Session::new(crate::Project::default());
        let swap = Swap::fresh("decided", "roads.geojson", GEOJSON.as_bytes());
        let scope = assistant(AssistantAccess::Full);
        let node = s.call_node(&scope, &swap.add()).unwrap();
        let context = DecisionContext::default();
        assert!(decide(&s, &scope, &node, &context) == Ok(Decision::Allow), "the file is outside RustGIS's folders");
        swap.swap();
        let guard = open_guard(&context, &scope, &node, None).expect("the decision let the file through");
        let error = rustgis_data::open_guard::with_guard(Some(guard), || rustgis_data::provenance::read(&swap.file)).unwrap_err();
        assert!(error.to_string().contains(&swap.refusal(YOURSELF)), "{error}");
    }

    /// A GeoTIFF Project folder access let through keeps its files to the folder: a sidecar made
    /// after the decision as a link out of it is refused as it is opened, while the GeoTIFF
    /// itself is read. Full access's guard doesn't keep files to a folder.
    #[cfg(unix)]
    #[test]
    fn decide_project_folder_guard_keeps_files_to_the_folder() {
        use crate::tests::open_guard::{YOURSELF, assistant};
        if crate::tests::isolate_process_test("policy::decide::tests::decide_project_folder_guard_keeps_files_to_the_folder") {
            return;
        }
        let root = std::env::temp_dir().join(format!("rustgis-decide-kept-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (folder, outside) = (root.join("maps"), root.join("outside"));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        rustgis_plugins::store::set_dir(Some(root.join("plugins")));
        let data = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../map/testdata/qgis/generated/data");
        let dem = folder.join("dem.tif");
        std::fs::copy(data.join("dem.tif"), &dem).unwrap();
        std::fs::write(outside.join("notes.xml"), "<PAMDataset/>").unwrap();
        let mut s = Session::new(crate::Project::default());
        s.grant_assistant_folder(crate::policy::GrantedFolder::new(&folder).unwrap());
        let add = crate::policy::Call::command("layer.addData", serde_json::json!({"path": dem, "qgisStyle": false}));
        let aux = folder.join("dem.tif.aux.xml");
        for (level, kept) in [(AssistantAccess::ProjectFolder, true), (AssistantAccess::Full, false)] {
            let scope = assistant(level);
            let node = s.call_node(&scope, &add).unwrap();
            let context = DecisionContext::default();
            assert!(decide(&s, &scope, &node, &context) == Ok(Decision::Allow), "{level:?}");
            std::os::unix::fs::symlink(outside.join("notes.xml"), &aux).unwrap();
            let guard = open_guard(&context, &scope, &node, None).expect("the decision let the file through");
            rustgis_data::open_guard::with_guard(Some(guard), || {
                assert!(rustgis_data::provenance::read(&dem).is_ok(), "{level:?}");
                let read = rustgis_data::provenance::read(&aux);
                if kept {
                    let error = read.unwrap_err().to_string();
                    assert_eq!(error, rustgis_data::open_guard::outside(&aux, YOURSELF));
                } else {
                    assert!(read.is_ok(), "{level:?}");
                }
            });
            std::fs::remove_file(&aux).unwrap();
        }
        // Rebuilding an approved guard whose context recorded no `inside` keeps the folder rule.
        let scope = assistant(AssistantAccess::ProjectFolder);
        let node = s.call_node(&scope, &add).unwrap();
        let first = DecisionContext::default();
        assert!(decide(&s, &scope, &node, &first) == Ok(Decision::Allow));
        let approved = open_guard(&first, &scope, &node, None).expect("project folder guard");
        let fresh = DecisionContext::default();
        fresh.check_for_guard(&node);
        let rebuilt = open_guard(&fresh, &scope, &node, Some(approved)).expect("rebuilt guard");
        std::os::unix::fs::symlink(outside.join("notes.xml"), &aux).unwrap();
        rustgis_data::open_guard::with_guard(Some(rebuilt), || {
            let error = rustgis_data::provenance::read(&aux).unwrap_err().to_string();
            assert_eq!(error, rustgis_data::open_guard::outside(&aux, YOURSELF));
        });
        std::fs::remove_file(&aux).unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }
}
