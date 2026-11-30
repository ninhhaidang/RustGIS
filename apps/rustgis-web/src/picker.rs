//! Browser file-picker extension filters, shared with `ui-egui` so desktop and browser filters
//! cannot drift.

use rustgis_ui_egui::{GEOLIBRE_EXTS, ITEM_EXTS, PROJECT_EXTS};

/// Names whose CST contents can be replaced by a presence marker during a data pick.
pub(crate) fn cst_markers(names: impl Iterator<Item = String>) -> std::collections::HashSet<String> {
    let names: std::collections::HashSet<_> = names.map(|name| name.to_ascii_lowercase()).collect();
    names.iter().filter(|name| name.strip_suffix(".cst").is_some_and(|stem| names.contains(&format!("{stem}.dbf")))).cloned().collect()
}

/// Discards synthetic markers whose DBF failed to read; original picker payloads stay intact.
pub(crate) fn discard_failed_cst_markers(read: &mut Vec<(String, Vec<u8>)>, markers: &std::collections::HashSet<String>) {
    let usable = cst_markers(read.iter().map(|(name, _)| name.clone()));
    read.retain(|(name, _)| {
        let lower = name.to_ascii_lowercase();
        !markers.contains(&lower) || usable.contains(&lower)
    });
}

/// Returns the static extension filter list for a named picker `purpose`, when it uses one.
pub(crate) fn filter_extensions(purpose: &str) -> Option<&'static [&'static str]> {
    match purpose {
        "project" => Some(PROJECT_EXTS),
        "item" => Some(ITEM_EXTS),
        // The GeoLibre import offers what the desktop does: GeoLibre projects only.
        "geolibre" => Some(GEOLIBRE_EXTS),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_dbf_reads_retire_only_their_synthetic_cst_markers() {
        let markers = ["roads.cst".to_string()].into_iter().collect();
        let mut read = vec![("roads.CST".into(), vec![]), ("empty.cst".into(), vec![]), ("notes.cst".into(), b"keep".to_vec())];
        discard_failed_cst_markers(&mut read, &markers);
        assert_eq!(read, vec![("empty.cst".into(), vec![]), ("notes.cst".into(), b"keep".to_vec())]);
        let mut read = vec![("roads.DBF".into(), b"table".to_vec()), ("roads.CST".into(), vec![])];
        discard_failed_cst_markers(&mut read, &markers);
        assert_eq!(read.len(), 2);
    }

    /// Unrelated CST files keep their payload; matched DBF companions need only their names.
    #[test]
    fn cst_markers_require_a_matching_table() {
        let names = ["roads.SHP", "ROADS.dbf", "Roads.CsT", "notes.cst", "lone.shp", "lone.cst", "table.DBF", "table.cst"];
        let markers = cst_markers(names.into_iter().map(str::to_string));
        assert_eq!(markers, ["roads.cst".to_string(), "table.cst".to_string()].into_iter().collect());
        assert!(cst_markers(["notes.cst".to_string()].into_iter()).is_empty());
    }

    /// The browser picker re-exports `ui-egui`'s canonical project and item extension slices.
    #[test]
    fn browser_picker_extensions_match_ui_egui_lists() {
        assert_eq!(filter_extensions("project"), Some(rustgis_ui_egui::PROJECT_EXTS));
        assert_eq!(filter_extensions("item"), Some(rustgis_ui_egui::ITEM_EXTS));
        assert_eq!(filter_extensions("geolibre"), Some(rustgis_ui_egui::GEOLIBRE_EXTS));
        assert_eq!(filter_extensions("unknown"), None);
    }
}
