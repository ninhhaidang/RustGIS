//! What a failed command says: its message, and beside it what it was about and what it left.

use crate::error::ErrorCode;
use crate::subject::Subject;

/// What a failed command left behind, stated only when it is known.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Outcome {
    /// The project is as it was, and the command reaches nothing else (no file, service or setting).
    Unchanged,
    /// The project is as it was. A file, service or setting the command reaches may not be.
    ProjectUnchanged,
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
}

/// A failed command's error, as `Session::run_detailed` returns it. It reads as its message (it derefs to
/// `str` and converts to `String`), so code that shows, searches or wraps the text needs no more.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CmdError(Box<Parts>);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Parts {
    message: String,
    code: Option<ErrorCode>,
    subject: Option<Subject>,
    outcome: Outcome,
}

impl CmdError {
    /// Its code is the one `message` starts with.
    pub fn new(message: impl Into<String>, subject: Option<Subject>, outcome: Outcome) -> Self {
        let message = message.into();
        Self(Box::new(Parts { code: ErrorCode::from_message(&message), message, subject, outcome }))
    }
    pub fn message(&self) -> &str {
        &self.0.message
    }
    pub fn code(&self) -> Option<ErrorCode> {
        self.0.code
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
        self.0.message = f(std::mem::take(&mut self.0.message));
        self
    }
    /// Its parts for a program: `message`, and `code`, `subject` and `outcome` when known.
    pub fn to_json(&self) -> serde_json::Value {
        let mut parts = self.details();
        parts.insert("message".into(), self.0.message.as_str().into());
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
impl From<CmdError> for String {
    fn from(error: CmdError) -> Self {
        error.0.message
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
