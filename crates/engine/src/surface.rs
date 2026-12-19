//! The command surface: every registered command id with the parameters it names, kept in
//! [`PATH`] so a removed or renamed command or parameter is a deliberate change in a pull request.
//! The command line, Python, the Assistant and MCP, saved scripts and plugins call commands by id
//! and by parameter key, and a change there breaks them without a compile error.
//!
//! The registry is checked against the file by `command_surface_matches_the_snapshot` (an engine
//! test, so it runs in `cargo xtask ci`); `cargo xtask commands` rewrites the file.

use crate::{CommandSpec, Quotes, param_entries};

/// Where the snapshot is kept, from the repository's root.
pub const PATH: &str = "crates/engine/command-surface.txt";

/// The snapshot of `commands`: one line per command, sorted by id, `id key key? …`. A key ends in
/// `?` when it may be left out. The declared types are left out: they are prose (`power?: 2`,
/// `"name": the layer's name`), so rewording a description would change the file. Neither is the
/// help text. A command that takes no parameters, or describes them without keys, is its id alone.
pub fn text(commands: &[CommandSpec]) -> String {
    let mut lines: Vec<String> = commands.iter().map(line).collect();
    lines.sort();
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// One command's line of the snapshot: every key the parameter object names, as `param_keys`
/// reads them, so `"lon" | "x": degrees` records both.
fn line(c: &CommandSpec) -> String {
    let keys = keys(c);
    if keys.is_empty() { c.id.to_string() } else { format!("{} {keys}", c.id) }
}

/// The keys a command's parameters name, as its line of the snapshot gives them (`layer? name`):
/// the compact signature that command search shows, without the declared types or help.
pub fn keys(c: &CommandSpec) -> String {
    let mut out = String::new();
    param_entries(inputs(c.params), |key, optional| {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(key);
        if optional {
            out.push('?');
        }
    });
    out
}

/// A command's parameter keys in brief, `{layer? frame?}`, for the "did you mean" of an unknown
/// command; empty for a command that takes none.
fn brief_keys(c: &CommandSpec) -> String {
    let keys = keys(c);
    if keys.is_empty() { keys } else { format!("{{{keys}}}") }
}

impl crate::Session {
    /// The error for a command id that no command has: the id (clipped as the log clips it) and
    /// up to three registered commands closest to it, the first with its parameter keys. Internal
    /// plumbing and the commands of an extension that is off aren't suggested, as in command
    /// search. The suggestions are text only: nothing runs in place of the id asked for.
    pub(crate) fn unknown_command(&self, id: &str) -> String {
        rustgis_data::error::ErrorCode::UnknownCommand.message(format!(
            "unknown command '{}'{}",
            crate::project_log::log_identifier(id),
            self.command_suggestions(id)
        ))
    }

    /// The "; did you mean …?" ending for an unknown command id, or nothing when no command is
    /// close ([`unknown_command`](Self::unknown_command)).
    pub(crate) fn command_suggestions(&self, id: &str) -> String {
        let candidates = self
            .registry
            .commands
            .iter()
            .filter(|c| !matches!(c.id, "gp.finish" | "info.commands"))
            .filter(|c| self.extensions().blocks(c.id).is_none())
            .map(|c| (c.id, c.label));
        let ids = rustgis_data::suggest::closest(id, candidates, rustgis_data::suggest::MAX);
        let first = ids.first().and_then(|top| self.registry.get(top)).map(brief_keys).unwrap_or_default();
        rustgis_data::suggest::did_you_mean(&ids, &first)
    }
}

/// The parameter object at the start of a description, up to its closing brace: the result that
/// some descriptions give after it (`{"layer"?: name} → {"kind": …}`) is not parameters. A
/// description that isn't an object is returned as it is.
fn inputs(desc: &str) -> &str {
    if !desc.trim_start().starts_with('{') {
        return desc;
    }
    let (mut depth, mut quotes) = (0usize, Quotes::default());
    for (at, c) in desc.char_indices() {
        if !quotes.read(c) {
            continue;
        }
        match c {
            '{' => depth += 1,
            '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return desc.get(..=at).unwrap_or(desc);
                }
            }
            _ => {}
        }
    }
    desc
}

/// The differences between two snapshots, one message per command that was removed, added or
/// whose parameters changed (empty when they agree).
pub fn differences(saved: &str, current: &str) -> Vec<String> {
    let id = |line: &str| line.split(' ').next().unwrap_or("").to_string();
    let by_id = |text: &str| text.lines().map(|l| (id(l), l.to_string())).collect::<std::collections::BTreeMap<_, _>>();
    let (saved, current) = (by_id(saved), by_id(current));
    let mut out = Vec::new();
    for (id, line) in &saved {
        match current.get(id) {
            None => out.push(format!("removed: {line}")),
            Some(now) if now != line => out.push(format!("changed: was `{line}`, now `{now}`")),
            Some(_) => {}
        }
    }
    out.extend(current.iter().filter(|(id, _)| !saved.contains_key(*id)).map(|(_, line)| format!("added: {line}")));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_data::error::ErrorCode;
    use serde_json::json;

    /// Ids that agents invented in a benchmark run get the real ones in the error, the first with
    /// its parameter keys; the error keeps its code and nothing else runs.
    #[test]
    fn unknown_commands_suggest_the_closest_ids() {
        let mut s = crate::Session::new(crate::Project::default());
        let err = s.run("map.zoomToLayer", &json!({"layer": "Cities"})).unwrap_err();
        assert_eq!(ErrorCode::from_message(&err), Some(ErrorCode::UnknownCommand), "{err}");
        assert!(err.contains("unknown command 'map.zoomToLayer'; did you mean layer.zoomTo {layer?}, "), "{err}");
        for (invented, real) in [("tool.run", "gp.run"), ("layout.delete", "layout.remove"), ("layer.zomTo", "layer.zoomTo")] {
            let err = s.run(invented, &json!({})).unwrap_err();
            assert!(err.contains(&format!("did you mean {real}")), "{invented}: {err}");
        }
        assert!(!s.can_undo(), "a suggestion never runs");
        let err = s.run("qqqq", &json!({})).unwrap_err();
        assert!(err.ends_with("unknown command 'qqqq'"), "nothing close, nothing suggested: {err}");
        // A script's line says the same.
        let err = s.run("script.run", &json!({"script": "map.zoomToLayer {}"})).unwrap_err();
        assert!(err.contains("line 1: unknown command 'map.zoomToLayer'; did you mean layer.zoomTo"), "{err}");
    }

    /// A command of an extension that is off isn't suggested, as command search leaves it out.
    #[test]
    fn suggestions_leave_out_commands_of_an_extension_that_is_off() {
        let mut s = crate::Session::new(crate::Project::default());
        s.run("extension.disable", &json!({"id": "imagery"})).unwrap();
        let off = s.run("imagery.workspac", &json!({})).unwrap_err();
        assert!(!off.contains("imagery.workspace"), "{off}");
        s.run("extension.enable", &json!({"id": "imagery"})).unwrap();
        let on = s.run("imagery.workspac", &json!({})).unwrap_err();
        assert!(on.contains("did you mean imagery.workspace"), "{on}");
    }

    #[test]
    fn unknown_tools_suggest_the_closest_published_tools() {
        let mut s = crate::Session::new(crate::Project::default());
        let err = s.run("gp.run", &json!({"tool": "bufer", "params": {}})).unwrap_err();
        assert_eq!(ErrorCode::from_message(&err), Some(ErrorCode::UnknownTool), "{err}");
        assert!(err.contains("no tool 'bufer' is published; did you mean buffer"), "{err}");
    }

    /// A removed, renamed or reshaped command or parameter fails here, so it is a decision in the
    /// pull request that makes it: the command line, Python, MCP, saved scripts and plugins call
    /// commands by id and key. An added command fails too, so the file never goes stale.
    #[test]
    fn command_surface_matches_the_snapshot() {
        let commands = crate::cmd::all();
        let mut seen = std::collections::HashSet::new();
        let twice: Vec<_> = commands.iter().filter(|c| !seen.insert(c.id)).map(|c| c.id).collect();
        assert!(twice.is_empty(), "registered twice: {twice:?}");
        // A Windows checkout may turn the file's line endings into CRLF; the snapshot is LF.
        let saved = include_str!("../command-surface.txt").replace("\r\n", "\n");
        let current = text(&commands);
        let saved = saved.as_str();
        let diff = differences(saved, &current);
        // Equal ids and keys but another text: a repeated id, or lines out of order.
        assert!(
            saved == current,
            "the registered commands differ from {PATH}:\n{}\nIf that is intended, run `cargo xtask commands` and commit the file (a removal or \
             rename breaks scripts, the command line and plugins that call it)",
            if diff.is_empty() { "the same ids and keys, but a repeated id or another order".to_string() } else { diff.join("\n") }
        );
    }

    /// A key written as an alternative (`"lon" | "x": degrees`) is in the snapshot like any other,
    /// and the result a description gives after its parameters is not.
    #[test]
    fn the_snapshot_lists_the_parameters_only() {
        let line_of = |params: &'static str| line(&crate::CommandSpec::new("a.go", "Go", "", |_, _| Ok(Default::default())).params(params));
        assert_eq!(line_of(r#"{"lon" | "x": degrees, "n"?: number}"#), "a.go lon x n?");
        assert_eq!(line_of(r#"{"a"?: "x {y}" (a note)} → {"b": y, "c": {"d"}}"#), "a.go a?");
        assert_eq!(line_of("a GeoJSON text"), "a.go");
    }

    /// The differences name what moved: a command gone, a key gone, a key made required and a command new.
    #[test]
    fn differences_name_each_change() {
        let saved = "a.gone x\na.keep x y?\na.keys x y\na.required x y?\n";
        let now = "a.keep x y?\na.keys x\na.new\na.required x y\n";
        assert_eq!(
            differences(saved, now),
            [
                "removed: a.gone x",
                "changed: was `a.keys x y`, now `a.keys x`",
                "changed: was `a.required x y?`, now `a.required x y`",
                "added: a.new"
            ]
        );
        assert!(differences(saved, saved).is_empty());
    }
}
