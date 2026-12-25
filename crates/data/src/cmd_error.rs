//! What a failed command says: its message, and beside it what it was about and what it left.

use crate::error::{ErrorCode, Fail};
use crate::subject::Subject;

/// What a failed command left behind, stated only when it is known.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Outcome {
    /// The project is as it was, and the command reaches nothing else (no file, service or setting).
    Unchanged,
    /// The project is as it was. A file, service or setting the command reaches may not be.
    ProjectUnchanged,
    /// What the command was asked to add (a file, an address, a service's layer) wasn't added:
    /// its read or download failed before anything was put in the project. The project may have
    /// changed meanwhile by other hands, so nothing more is claimed. Said only where the window
    /// lands work it started in the background, never by `Session::run_detailed`.
    NotAdded,
    /// Not known: nothing is claimed.
    #[default]
    NotStated,
}

impl Outcome {
    /// Its stable id, none when nothing is known.
    pub const fn id(self) -> Option<&'static str> {
        match self {
            Self::Unchanged => Some("unchanged"),
            Self::ProjectUnchanged => Some("projectUnchanged"),
            Self::NotAdded => Some("notAdded"),
            Self::NotStated => None,
        }
    }
}

/// What is known of a failed command beside its message, kept with the notice and the history
/// entry that say it, so a front end can say what the failure left and offer what fixes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failed {
    pub outcome: Outcome,
    pub subject: Option<Subject>,
    /// The identity of the map the command ran in: layer ids and map-scoped fixes are its own.
    pub map: Option<u64>,
    /// The in-memory incarnation of the subject layer, so removing it and adding another layer
    /// that reuses its id slot doesn't match the replacement.
    pub layer_instance: Option<u64>,
    /// The tool it ran, by its English name (translated where shown): a tool's run says "Buffer"
    /// rather than the command that ran it.
    pub tool: Option<String>,
    /// The name of the file it was given (its `path`, without folders, query or fragment), so a
    /// command that failed before any layer was there can name the file it was asked to read.
    pub file: Option<String>,
    /// The command the user asked for, when the window says the failure as that command: work it
    /// started in the background may fail in a step of its own, whose run the history entry keeps.
    pub asked: Option<&'static str>,
}

impl Failed {
    /// The file name `path` gives, without its folders, and for an address without its authority,
    /// query or fragment, which can hold a login or key.
    pub fn file_of(path: &str) -> Option<String> {
        let name = if let Some((scheme, _)) = path.split_once("://")
            && !scheme.is_empty()
            && !scheme.contains(['/', '\\'])
        {
            // An address names its file in its path; its host, and any login before it, names none.
            if crate::diagnostics::ambiguous_userinfo(path) {
                return None;
            }
            let url = url::Url::parse(path).ok()?;
            if url.cannot_be_a_base() {
                return None;
            }
            let seg = url.path().rsplit('/').next().unwrap_or_default().trim();
            if seg.is_empty() || seg == "." || seg == ".." {
                return None;
            }
            crate::diagnostics::path_secrets_redacted(seg)
        } else {
            // A local path uses the host's separator (on Unix a backslash can be part of a file name).
            // Trailing separators name a folder, not a file.
            if path.ends_with('/') || (cfg!(windows) && path.ends_with('\\')) {
                return None;
            }
            // A schemeless value holding a credential (such as a libpq connection string whose
            // password contains `/`) isn't a local file path: reject it before taking its basename,
            // which would strip the key and defeat later redaction.
            if crate::diagnostics::path_holds_secret(path) {
                return None;
            }
            std::path::Path::new(path).file_name().and_then(std::ffi::OsStr::to_str)?.trim().to_string()
        };
        let name = name.trim();
        (!name.is_empty()).then(|| name.to_string())
    }
}

/// A failed command's error, as `Session::run_detailed` returns it. It reads as its message (it derefs to
/// `str` and converts to `String`), so code that shows, searches or wraps the text needs no more.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CmdError(Box<Parts>);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Parts {
    failure: Fail<'static>,
    subject: Option<Subject>,
    outcome: Outcome,
}

impl CmdError {
    /// Its code is the one `message` starts with.
    pub fn new(message: impl Into<String>, subject: Option<Subject>, outcome: Outcome) -> Self {
        Self(Box::new(Parts { failure: Fail::from_legacy(message.into()), subject, outcome }))
    }
    pub fn message(&self) -> &str {
        self.0.failure.original()
    }
    pub fn code(&self) -> Option<ErrorCode> {
        self.0.failure.code()
    }
    /// What the command was run on, when that is one thing that is still there.
    pub fn subject(&self) -> Option<&Subject> {
        self.0.subject.as_ref()
    }
    pub fn outcome(&self) -> Outcome {
        self.0.outcome
    }
    /// The message changed by `f` (a caller's context, a redaction, a script's answer), the rest kept.
    /// The code stays the one the original message gave, whatever `f` does to its text.
    pub fn map_message(mut self, f: impl FnOnce(String) -> String) -> Self {
        self.0.failure = std::mem::take(&mut self.0.failure).map_original(f);
        self
    }
    /// Its parts for a program: `message`, and `code`, `subject` and `outcome` when known.
    pub fn to_json(&self) -> serde_json::Value {
        let mut parts = self.details();
        parts.insert("message".into(), self.message().into());
        parts.into()
    }
    /// [`Self::to_json`] without the message.
    pub fn details(&self) -> serde_json::Map<String, serde_json::Value> {
        let mut parts = serde_json::Map::new();
        if let Some(code) = self.code() {
            parts.insert("code".into(), code.spec().id.into());
        }
        if let Some(subject) = self.subject() {
            parts.insert("subject".into(), serde_json::json!(subject));
        }
        if let Some(outcome) = self.outcome().id() {
            parts.insert("outcome".into(), outcome.into());
        }
        parts
    }
}

impl From<String> for CmdError {
    fn from(message: String) -> Self {
        Self::new(message, None, Outcome::NotStated)
    }
}
impl From<&str> for CmdError {
    fn from(message: &str) -> Self {
        message.to_string().into()
    }
}
impl From<CmdError> for Fail<'static> {
    fn from(error: CmdError) -> Self {
        error.0.failure
    }
}
impl From<CmdError> for String {
    fn from(error: CmdError) -> Self {
        error.0.failure.into_original()
    }
}
impl std::ops::Deref for CmdError {
    type Target = str;
    fn deref(&self) -> &str {
        self.message()
    }
}
impl std::fmt::Display for CmdError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}
impl std::error::Error for CmdError {}

#[cfg(test)]
mod tests {
    use super::Failed;

    #[test]
    fn a_file_is_named_without_its_folders_or_an_address_key() {
        assert_eq!(Failed::file_of("/data/parcels.shp").as_deref(), Some("parcels.shp"));
        #[cfg(windows)]
        {
            assert_eq!(Failed::file_of(r"C:\data\roads#2.gpkg").as_deref(), Some("roads#2.gpkg"));
            assert_eq!(Failed::file_of(r"C:\data\"), None);
            assert_eq!(Failed::file_of(r"C:\data\roads@2x.geojson").as_deref(), Some("roads@2x.geojson"));
        }
        #[cfg(not(windows))]
        {
            assert_eq!(Failed::file_of("/data/roads#2.gpkg").as_deref(), Some("roads#2.gpkg"));
            assert_eq!(Failed::file_of(r"/data/weird\name.geojson").as_deref(), Some(r"weird\name.geojson"));
        }
        assert_eq!(Failed::file_of("https://example.com/a/sites.geojson?key=secret").as_deref(), Some("sites.geojson"));
        assert_eq!(Failed::file_of("https://user:pw@example.com/a/sites.geojson?key=secret").as_deref(), Some("sites.geojson"));
        assert_eq!(Failed::file_of("https://example.com/a/sites.geojson;token=secret").as_deref(), Some("sites.geojson;token=[REDACTED]"));
        assert_eq!(Failed::file_of("https://user:pw@example.com"), None);
        assert_eq!(Failed::file_of("https://user:pw@example.com/"), None);
        assert_eq!(Failed::file_of("https://user:pw@example.com?key=a/b"), None);
        assert_eq!(Failed::file_of("https://user:pa/ss@example.com"), None);
        assert_eq!(Failed::file_of("postgresql://user:pw@db.invalid/gis").as_deref(), Some("gis"));
        assert_eq!(Failed::file_of("postgresql://user:pa/ss@db.invalid/gis"), None);
        assert_eq!(Failed::file_of("host=db user=u password=pa/ss"), None);
        assert_eq!(Failed::file_of("postgres:host=db.invalid dbname=gis password=pa/ss"), None);
        assert_eq!(Failed::file_of("user:pa/ss@db.invalid/gis"), None);
        assert_eq!(Failed::file_of("/data/password=pa/ss"), None);
        assert_eq!(Failed::file_of(r"C:\data\password=secret@host\roads.geojson"), None);
        assert_eq!(Failed::file_of(r"C:\Users\token=abc\roads.geojson"), None);
        assert_eq!(Failed::file_of(r"C:\data\password=pa\ss"), None);
        assert_eq!(Failed::file_of("C:/me@example.com/roads.geojson").as_deref(), Some("roads.geojson"));
        assert_eq!(Failed::file_of("/data/"), None);
    }
}
