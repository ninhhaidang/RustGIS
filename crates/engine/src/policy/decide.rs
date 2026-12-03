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
}

impl DecisionContext {
    fn file_access_needs_approval(&self, _node: &Node) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        {
            super::protected_files::uses_protected_files(_node, &self.protected_roots)
        }
        #[cfg(target_arch = "wasm32")]
        false
    }
}

/// The one permission table. A new effect requires an explicit disposition here.
pub(super) fn decide(s: &Session, scope: &Scope, node: &Node, context: &DecisionContext) -> Result<Decision, String> {
    // Base access refusal supplies actionable guidance even for an attached read-only caller.
    // An admitted operation still checks live settings and its captured load before any work.
    let d = kind(s, &scope.kind, node, context);
    if d == Decision::Deny {
        return Err(refusal(s, &scope.kind, node));
    }
    scope.check(node.effects)?;
    node.current()?;
    Ok(d)
}
/// Applies one table to the current principal and its narrowing intersections.
fn kind(s: &Session, k: &Kind, node: &Node, context: &DecisionContext) -> Decision {
    use Decision::*;
    use Effect::*;
    match k {
        Kind::User => Allow,
        Kind::Peer => {
            if node.effects.contains(Replaces) && !node.effects.contains(Files) {
                Allow
            } else {
                Deny
            }
        }
        Kind::Assistant(access) => at_level(s, *access, node, context, false),
        Kind::Agent { access: AgentAccess::Level(access), users_project, actor } => {
            if node.effects.contains(History) && !owns_history(s, node, *users_project, actor.as_deref()) {
                Deny
            } else {
                at_level(s, *access, node, context, !users_project)
            }
        }
        Kind::Agent { access: AgentAccess::Full, .. } => Allow,
        Kind::Agent { access, users_project, actor } => node
            .effects
            .iter()
            .map(|e| match e {
                Edits => Allow,
                Files | Network | Plugin => match access {
                    AgentAccess::Refuse => Deny,
                    AgentAccess::Review => Ask,
                    AgentAccess::CliYes if full_access_asks(node.id()) || e == Files && context.file_access_needs_approval(node) => Ask,
                    AgentAccess::Allow | AgentAccess::CliYes | AgentAccess::Full => Allow,
                    AgentAccess::Level(level) => at_level(s, *level, node, context, !users_project),
                },
                Automation | Reserved | Unreviewed => Deny,
                Replaces => {
                    if *users_project {
                        Deny
                    } else {
                        Allow
                    }
                }
                History if owns_history(s, node, *users_project, actor.as_deref()) => Allow,
                History => Deny,
            })
            .max()
            .unwrap_or(Allow),
        Kind::Item { within, .. } => {
            let own = node.effects.iter().any(|e| !matches!(e, Edits | History))
                || match &node.op {
                    Op::Tool(pin) => super::effects::imported("gp.run", &serde_json::json!({"tool":pin.spec().id,"params":node.params})),
                    _ => super::effects::imported(node.id(), &node.params),
                };
            if own { Deny } else { kind(s, within, node, context) }
        }
        Kind::Plugin { pin, within } => {
            if is_plugin_blocked_database_command(node.id()) {
                return Deny;
            }
            let m = &pin.0.manifest;
            let own = node.effects.iter().all(|e| match e {
                Edits => m.has(Permission::Edit),
                Files => {
                    m.has(Permission::Files)
                        || (node.id() == "raster.mosaic" && crate::cmd::imagery::mosaic_stays_in_project(s, &node.params))
                }
                Network => m.has(Permission::Network),
                Plugin => matches!(&node.op, Op::Tool(t) if t.plugin().is_some_and(|p| p.0.manifest.id == m.id)) && m.has(Permission::Edit),
                Automation | Reserved | Replaces | History | Unreviewed => false,
            });
            if !own {
                return Deny;
            }
            // Approval of this plugin admits its manifest's host requests. Item restrictions
            // remain an intersection; the outer caller cannot grant an imported item authority.
            /// Retains imported-item restrictions inside an approved plugin manifest.
            fn item(s: &Session, k: &Kind, n: &Node, context: &DecisionContext) -> Decision {
                match k {
                    Kind::Item { .. } => kind(s, k, n, context),
                    Kind::Plugin { within, .. } => item(s, within, n, context),
                    _ => Allow,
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
fn at_level(s: &Session, access: AssistantAccess, node: &Node, context: &DecisionContext, private_project: bool) -> Decision {
    use Decision::*;
    use Effect::*;
    let full = access == AssistantAccess::Full;
    #[cfg(not(target_arch = "wasm32"))]
    let folder =
        (access == AssistantAccess::ProjectFolder && node.effects.contains(Files)).then(|| s.assistant_project_folder().ok()).flatten();
    #[cfg(target_arch = "wasm32")]
    let folder: Option<std::path::PathBuf> = None;
    if (full || folder.is_some()) && node.id().starts_with("connection.") && !node.effects.contains(Unreviewed) {
        return Ask;
    }
    if (full || folder.is_some())
        && node.effects.contains(Files)
        && !node.effects.contains(Unreviewed)
        && (full_access_asks(node.id()) || context.file_access_needs_approval(node))
    {
        return Ask;
    }
    let in_folder = folder.as_deref().is_some_and(|folder| super::folder::stays_inside(s, node, folder));
    node.effects
        .iter()
        .map(|e| match e {
            Edits | History => Allow,
            Files if in_folder => Allow,
            Files | Network | Plugin | Automation if full && !full_access_asks(node.id()) => Allow,
            Files | Network if full => Ask,
            Reserved if full && full_access_runs(node.id()) => Allow,
            Files | Network => Remember,
            Replaces if private_project => Allow,
            Plugin | Automation | Reserved | Replaces => Ask,
            Unreviewed => Deny,
        })
        .max()
        .unwrap_or(Allow)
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
/// a database parameter.
fn full_access_asks(id: &str) -> bool {
    matches!(
        id,
        "project.log" | "project.exportLog" | "sources.save" | "sources.favourite" | "sources.remove" | "sql.query" | "layer.addSql"
    )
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
