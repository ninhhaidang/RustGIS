//! The object a row that needs attention, or a diagnostic, refers to.

/// Stable references within the command's project and map.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Subject {
    Layer { id: u32 },
}
