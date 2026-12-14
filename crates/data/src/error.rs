//! Stable codes for ordinary failures. Codes are assigned where the failure is known,
//! never inferred from diagnostic wording. String-returning APIs retain a leading `[code]`.

/// An ordinary failure, distinct from a successful operation that loses data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ErrorCode {
    UnknownCommand,
    LayerNotFound,
    NoActiveLayer,
}

/// The same explanation is available offline and in the guide.
pub struct ErrorSpec {
    pub id: &'static str,
    pub meaning: &'static str,
    pub action: &'static str,
}

impl ErrorCode {
    pub const ALL: &'static [Self] = &[Self::UnknownCommand, Self::LayerNotFound, Self::NoActiveLayer];

    pub const fn spec(self) -> ErrorSpec {
        match self {
            Self::UnknownCommand => ErrorSpec {
                id: "error.unknown-command",
                meaning: "The command identifier is not registered in this RustGIS session.",
                action: "Check the identifier with rustgis-cli commands.",
            },
            Self::LayerNotFound => ErrorSpec {
                id: "error.layer-not-found",
                meaning: "The requested layer is not in the current map.",
                action: "Check the layer name or id in the current map. Reopen the source or select a layer that still exists.",
            },
            Self::NoActiveLayer => ErrorSpec {
                id: "error.no-active-layer",
                meaning: "The command needs a layer, but no existing layer is selected.",
                action: "Select a layer in the Layers pane, or give the command a layer name or id.",
            },
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|code| code.spec().id == id)
    }

    pub fn doc_url(self) -> String {
        format!("https://rustgis.app/user-guide/error-codes/#{}", self.spec().id)
    }

    /// Preserve the diagnostic detail in APIs that currently return strings.
    pub fn message(self, detail: impl std::fmt::Display) -> String {
        format!("[{}] {detail}", self.spec().id)
    }

    /// Read only an explicit leading code, never words or user input inside a diagnostic.
    pub fn from_message(message: &str) -> Option<Self> {
        let (id, _) = message.strip_prefix('[')?.split_once("] ")?;
        Self::from_id(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_codes_have_matching_guide_entries() {
        let guide = include_str!("../../../docs/user-guide/error-codes.md").replace("\r\n", "\n");
        let mut ids = std::collections::HashSet::new();
        for code in ErrorCode::ALL {
            let spec = code.spec();
            assert!(ids.insert(spec.id), "duplicate error identifier: {}", spec.id);
            let heading = format!("### `{0}` {{ #{0} }}", spec.id);
            let entry = guide.split(&heading).nth(1).unwrap().split("\n### ").next().unwrap();
            assert!(entry.contains(spec.meaning));
            assert!(entry.contains(&format!("**What to do:** {}", spec.action)));
            assert_eq!(ErrorCode::from_id(spec.id), Some(*code));
            assert_eq!(ErrorCode::from_message(&code.message("details")), Some(*code));
            assert!(code.doc_url().ends_with(&format!("#{}", spec.id)));
        }
        for heading in guide.lines().filter_map(|line| line.strip_prefix("### `")) {
            let id = heading.split('`').next().unwrap();
            assert!(ErrorCode::from_id(id).is_some(), "guide lists unknown error code {id}");
        }
        assert_eq!(ErrorCode::from_message("no layer named '[error.no-active-layer] x'"), None);
        assert_eq!(ErrorCode::from_message("[error.unknown] details"), None);
    }
}
