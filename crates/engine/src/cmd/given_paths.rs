//! A command's file parameters as given (#3390): a leading `~` is the home folder, and a relative
//! path is read from the saved project's folder. The access check binds the resolved path, and the
//! command runs on it, so an answer that gives the path gives the full one.
//!
//! With the project not saved yet, an agent's relative path (the assistant's, an MCP client's) is
//! refused: its working folder is one the user doesn't see. The user's own (the app, the Script
//! pane, `rustgis-cli run`, Python) is used as given, from the working folder, as before.

use crate::Session;
use serde_json::Value;
use std::borrow::Cow;
use std::path::{Path, PathBuf};

/// The parameters of command `id` that name a file or folder on this computer to read or write.
/// Elsewhere `path` names something else: a prefix in a remote bucket (`sourcecoop.list`), or a
/// program that may be looked up on `PATH` (`gp.setGeolibre`). Other keys that name files (a
/// database's `database`, `layer.addPhotos`'s `folder`, a mosaic's `inputs`, a tool's `output`)
/// are left as given for now, from the working folder: the docs and the MCP instructions ask for
/// them in full.
fn file_keys(id: &str) -> &'static [&'static str] {
    match id {
        // `dir` is the folder an import's relative data paths start from.
        "project.importArcgisPro" | "project.importQgis" | "project.importGeolibre" => &["path", "dir"],
        "sourcecoop.list" | "gp.setGeolibre" => &[],
        "layout.publication" => &["path", "coverage"],
        _ => &["path"],
    }
}

/// What a command's help says of its `path` ([`Session::command_help`]).
pub const PATH_HELP: &str = "path: a leading ~ is the home folder, and a relative path is read from the saved project's folder (with the project not saved yet, give a full path).";

/// The user's home folder: `HOME`, else `USERPROFILE`.
pub(crate) fn home_folder() -> Option<PathBuf> {
    ["HOME", "USERPROFILE"].into_iter().filter_map(std::env::var_os).find(|home| !home.is_empty()).map(PathBuf::from)
}

/// The part after a leading `~` that stands for the home folder (`~`, `~/…`, and on Windows
/// `~\…`), or `None`: `~user/…` names another user's folder and is left as given.
fn below_home(text: &str) -> Option<&str> {
    let rest = text.strip_prefix('~')?;
    if rest.is_empty() {
        return Some("");
    }
    rest.strip_prefix('/').or_else(|| if cfg!(windows) { rest.strip_prefix('\\') } else { None })
}

/// Whether `text` is a relative local path: not a full one, an address, a database or `~…`.
fn relative(text: &str) -> bool {
    !text.starts_with('~') && rustgis_map::paths::is_project_relative(text)
}

/// A path typed in a shell (a front end's command-line argument), made full from the working
/// folder it was typed in, so a project opened before it doesn't change where it is read from;
/// anything else as given. Desktop only: the browser has no such folder.
pub fn from_working_folder(text: &str) -> String {
    // Trimmed, as the command trims it, so ` out.png` is still read from the working folder.
    let trimmed = text.trim();
    if cfg!(target_arch = "wasm32") || !relative(trimmed) {
        return text.to_string();
    }
    std::path::absolute(trimmed).map_or_else(|_| text.to_string(), |full| full.to_string_lossy().into_owned())
}

/// The file a user's command will use for `text` typed in a shell, before the command runs: `~`
/// is the home folder, a relative path is in the working folder; anything else as given.
pub fn in_shell(text: &str) -> String {
    match below_home(text.trim()).zip(home_folder()) {
        Some((rest, home)) if !cfg!(target_arch = "wasm32") => {
            (if rest.is_empty() { home } else { home.join(rest) }).to_string_lossy().into_owned()
        }
        _ => from_working_folder(text),
    }
}

impl Session {
    /// Whether command `id`'s file parameters are resolved ([`Self::given_paths`]): not where files
    /// are downloaded (the browser), nor for a plugin's command.
    fn resolves_paths(&self, id: &str) -> bool {
        !(cfg!(target_arch = "wasm32") || self.downloads_files() || id.starts_with(rustgis_plugins::PREFIX))
    }

    /// `spec`'s parameter description as the command lists give it (`info.commands`,
    /// `search_commands`): when its `path` is resolved here, followed by [`PATH_HELP`]. Searches
    /// score the description alone, so the sentence doesn't make every such command match.
    pub fn command_help(&self, spec: &crate::CommandSpec) -> Cow<'static, str> {
        if self.resolves_paths(spec.id) && file_keys(spec.id).contains(&"path") && spec.param_keys().is_some_and(|k| k.contains(&"path")) {
            return Cow::Owned(format!("{}; {PATH_HELP}", spec.params));
        }
        Cow::Borrowed(spec.params)
    }

    /// For a front end that looks at a file before the command runs (a scan, a watched file):
    /// [`Self::given_paths`] for the current caller, or `params` as given where that is refused
    /// (the command's own run then says why).
    pub fn command_paths<'a>(&self, id: &str, params: &'a Value) -> Cow<'a, Value> {
        self.given_paths(self.policy_agent(), id, params).unwrap_or(Cow::Borrowed(params))
    }

    /// `params` with the file parameters of command `id` as the command will read them, resolved
    /// ([`resolve_given`]) for a caller that is an `agent` or not. As given where files are
    /// downloaded (the browser), which keeps only a path's file name, and for a plugin's command,
    /// whose parameters RustGIS doesn't know.
    pub(crate) fn given_paths<'a>(&self, agent: bool, id: &str, params: &'a Value) -> Result<Cow<'a, Value>, String> {
        if !self.resolves_paths(id) {
            return Ok(Cow::Borrowed(params));
        }
        let mut resolved: Option<Value> = None;
        for key in file_keys(id) {
            // Commands trim their paths, so ` out.png` is the relative `out.png`.
            let Some(text) = params.get(*key).and_then(Value::as_str).map(str::trim) else { continue };
            // Saving is how the project gets a folder, so an agent's save needs the full path itself.
            if agent && self.path.is_none() && id.starts_with("project.save") && relative(text) {
                return Err(format!("{text} is relative and the project isn't saved yet: give the full path to save it to."));
            }
            if let Some(full) = resolve_given(text, self.path.as_deref(), agent, home_folder)? {
                resolved.get_or_insert_with(|| params.clone())[*key] = Value::String(full);
            }
        }
        Ok(resolved.map_or(Cow::Borrowed(params), Cow::Owned))
    }
}

/// The full path `text` names, or `None` when it is used as given (a full path, an address, a
/// database, `~user/…`). `~` is the home folder; a relative path is read from the folder of
/// `project`, the saved project's file. With no saved project it is used as given, or refused for
/// an `agent`.
fn resolve_given(
    text: &str,
    project: Option<&Path>,
    agent: bool,
    home: impl FnOnce() -> Option<PathBuf>,
) -> Result<Option<String>, String> {
    if let Some(rest) = below_home(text) {
        let home = home().ok_or_else(|| format!("{text} starts with ~, the home folder, which isn't known here: give a full path"))?;
        let full = if rest.is_empty() { home } else { home.join(rest) };
        return Ok(Some(full.to_string_lossy().into_owned()));
    }
    // `C:out.png` is relative to drive C's working folder, which no project folder fixes.
    if agent && rustgis_map::qgis::is_drive_relative(text) {
        return Err(format!("{text} is relative to a drive's working folder: give a full path"));
    }
    // `~user/…` (another user's folder) or `~x.png` would be read from the working folder.
    if agent && text.starts_with('~') {
        return Err(format!("{text} isn't a full path: give one, or start it with ~/ for the home folder"));
    }
    if !relative(text) {
        return Ok(None);
    }
    let Some(folder) = project.and_then(Path::parent).and_then(|folder| std::path::absolute(folder).ok()) else {
        if agent {
            return Err(format!(
                "{text} is relative and the project isn't saved yet: give a full path, or save the project first (relative paths are read from its folder)."
            ));
        }
        return Ok(None);
    };
    let folder = folder.to_string_lossy();
    // Lexically, as a saved project's own data paths are; a folder that isn't a drive or `/` path
    // (a network share) is joined as it is.
    Ok(Some(
        rustgis_map::paths::resolve(&folder, text).unwrap_or_else(|| PathBuf::from(&*folder).join(text).to_string_lossy().into_owned()),
    ))
}

#[cfg(test)]
mod tests {
    use super::resolve_given;
    use std::path::{Path, PathBuf};

    fn home() -> Option<PathBuf> {
        Some(PathBuf::from(if cfg!(windows) { r"C:\Users\me" } else { "/home/me" }))
    }

    #[test]
    fn a_tilde_is_the_home_folder() {
        let home_x = home().unwrap().join("x.png").to_string_lossy().into_owned();
        for agent in [false, true] {
            assert_eq!(resolve_given("~/x.png", None, agent, home), Ok(Some(home_x.clone())));
            assert_eq!(resolve_given("~", None, agent, home), Ok(Some(home().unwrap().to_string_lossy().into_owned())));
            #[cfg(windows)]
            assert_eq!(resolve_given(r"~\x.png", None, agent, home), Ok(Some(home_x.clone())));
            // Another user's folder, and a name that only starts with ~: the user's are used as
            // given, an agent's refused (they would be read from the working folder).
            for text in ["~user/x", "~x.png"] {
                let expected = if agent {
                    Err(format!("{text} isn't a full path: give one, or start it with ~/ for the home folder"))
                } else {
                    Ok(None)
                };
                assert_eq!(resolve_given(text, None, agent, home), expected);
            }
            assert_eq!(
                resolve_given("~/x.png", None, agent, || None),
                Err("~/x.png starts with ~, the home folder, which isn't known here: give a full path".into())
            );
        }
    }

    #[test]
    fn a_relative_path_is_read_from_the_projects_folder() {
        let (project, folder, above) = if cfg!(windows) {
            (Path::new(r"C:\temp\demo\demo.rgis"), r"C:\temp\demo", r"C:\temp")
        } else {
            (Path::new("/temp/demo/demo.rgis"), "/temp/demo", "/temp")
        };
        let sep = std::path::MAIN_SEPARATOR;
        for agent in [false, true] {
            assert_eq!(resolve_given("t1.png", Some(project), agent, home), Ok(Some(format!("{folder}{sep}t1.png"))));
            assert_eq!(resolve_given("out/t1.png", Some(project), agent, home), Ok(Some(format!("{folder}{sep}out{sep}t1.png"))));
            // `..` is resolved, so the access check sees the folder it names.
            assert_eq!(resolve_given("../t1.png", Some(project), agent, home), Ok(Some(format!("{above}{sep}t1.png"))));
        }
        // With no saved project, an agent is refused; the user's path is used as given.
        assert_eq!(
            resolve_given("t1.png", None, true, home),
            Err("t1.png is relative and the project isn't saved yet: give a full path, or save the project first (relative paths are read from its folder).".into())
        );
        assert_eq!(resolve_given("t1.png", None, false, home), Ok(None));
        // A drive's own working folder is refused for an agent, saved project or not.
        for project in [None, Some(project)] {
            assert_eq!(
                resolve_given("C:t1.png", project, true, home),
                Err("C:t1.png is relative to a drive's working folder: give a full path".into())
            );
            assert_eq!(resolve_given("C:t1.png", project, false, home), Ok(None));
        }
    }

    #[test]
    fn a_full_path_or_an_address_is_used_as_given() {
        let project = Some(Path::new("/temp/demo/demo.rgis"));
        for text in [
            "/data/x.png",
            r"C:\data\x.png",
            "C:/data/x.png",
            "https://example.com/x.tif",
            "s3://b/x.tif",
            "PG:dbname=x",
            "file:///x.png",
            "",
        ] {
            for agent in [false, true] {
                assert_eq!(resolve_given(text, project, agent, home), Ok(None), "{text}");
                assert_eq!(resolve_given(text, None, agent, home), Ok(None), "{text}");
            }
            assert_eq!(super::from_working_folder(text), text);
        }
    }
}
