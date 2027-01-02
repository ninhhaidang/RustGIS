//! Browser file selection filters and checks shared by the picker and drop handlers.

use std::collections::HashSet;

use rustgis_engine::{
    cmd::raster::MAX_BROWSER_UPLOAD_BYTES,
    data::{formats, io::file_too_large},
};
use rustgis_ui_egui::{GEOLIBRE_EXTS, ITEM_EXTS, PROJECT_EXTS};

/// The Add Data upload refusal, based on browser file metadata before reading any bytes.
/// Larger GeoTIFFs use the partial reader and are capped on the bytes they read.
fn upload_size_error(mark: &str, name: &str, size: f64) -> Option<String> {
    use rustgis_ui_egui::{DELIMITED_REQUEST_PICK, DXF_PICK, SHAPEFILE_PICK};

    if size <= MAX_BROWSER_UPLOAD_BYTES as f64 {
        return None;
    }
    let data = match mark {
        "" => rustgis_ui_egui::adds_layers(name),
        SHAPEFILE_PICK => true,
        _ => mark.starts_with(DXF_PICK) || mark.starts_with(DELIMITED_REQUEST_PICK),
    };
    (data && !slices_geotiff(name, size)).then(|| file_too_large(name, size as u64, MAX_BROWSER_UPLOAD_BYTES as u64))
}

/// Flags uploads to refuse before any bytes are read. If one loose Shapefile part exceeds
/// the limit, all its picked companions stay out of the batch so they can't open separately.
pub(crate) fn refused_uploads(mark: &str, files: &[(String, f64)], markers: &HashSet<String>) -> (Vec<bool>, Vec<String>) {
    use rustgis_ui_egui::SHAPEFILE_PICK;

    let names: Vec<_> = files.iter().map(|(name, _)| name.to_ascii_lowercase()).collect();
    let shapes: HashSet<_> = names.iter().filter_map(|name| name.strip_suffix(".shp")).collect();
    let companions = formats::by_extension("shp").map_or(&[][..], |format| format.companions);
    let group = |name: &str| {
        let (stem, ext) = name.rsplit_once('.')?;
        shapes.get(stem).copied().filter(|_| matches!(mark, "" | SHAPEFILE_PICK) && (ext == "shp" || companions.contains(&ext)))
    };
    let mut refused_shapes = HashSet::new();
    let mut errors = Vec::new();
    let mut refused: Vec<_> = files
        .iter()
        .zip(&names)
        .map(|((name, size), lower)| {
            let stem = group(lower);
            let purpose = if stem.is_some() { SHAPEFILE_PICK } else { mark };
            if !markers.contains(lower)
                && let Some(error) = upload_size_error(purpose, name, *size)
            {
                refused_shapes.extend(stem);
                errors.push(error);
                true
            } else {
                false
            }
        })
        .collect();
    for (refused, name) in refused.iter_mut().zip(&names) {
        // A refused Shapefile takes its unread parts too: their own sizes refuse nothing.
        *refused |= group(name).or_else(|| formats::unread_shapefile_part(name)).is_some_and(|stem| refused_shapes.contains(stem));
    }
    (refused, errors)
}

/// Whether a picked or dropped GeoTIFF uses the partial reader.
pub(crate) fn slices_geotiff(name: &str, size: f64) -> bool {
    let lower = name.to_ascii_lowercase();
    (lower.ends_with(".tif") || lower.ends_with(".tiff")) && size > MAX_BROWSER_UPLOAD_BYTES as f64
}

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

/// The extensions the browser's Add Data dialog offers: the formats read, a Shapefile's loose parts,
/// styles, geotagged photos, tile packages, rasters and elevation models.
pub(crate) fn data_extensions() -> Vec<&'static str> {
    use rustgis_engine::data::{formats::by_extension, io::READ_EXTENSIONS, raster::ELEVATION_EXTENSIONS};

    // Loose Shapefiles can be picked together with their companion files.
    let parts =
        by_extension("shp").into_iter().flat_map(|format| format.companions.iter().copied()).filter(|ext| !READ_EXTENSIONS.contains(ext));
    READ_EXTENSIONS
        .iter()
        .copied()
        .chain(parts)
        // Styles picked beside their data, geotagged photos, tile packages and rasters.
        .chain(["qml", "jpg", "jpeg", "mbtiles", "tif", "tiff", "asc", "grb", "grib", "grb2", "grib2", "hdf"])
        .chain(ELEVATION_EXTENSIONS)
        .collect()
}

/// A Shapefile's parts, picked together or zipped.
pub(crate) const SHAPEFILE_EXTS: &[&str] = &["shp", "dbf", "shx", "prj", "cpg", "cst", "zip"];
pub(crate) const SHORTCUT_EXTS: &[&str] = &["json", "rgisshortcuts"];
pub(crate) const SCRIPT_EXTS: &[&str] = &["txt"];
/// Whether the request a file's `mark` belongs to is answered with an empty answer when it ends with no file (cancelled,
/// too large or unreadable): the requests that carry an id (an Import DXF dialog, a marker's «Image…», Add Delimited Text,
/// a Georeference Load Points…) wait for it to stop waiting, and keep what they hold for it until then.
pub(crate) fn answers_empty(mark: &str) -> bool {
    [rustgis_ui_egui::DXF_PICK, rustgis_ui_egui::MARKER_PICK, rustgis_ui_egui::DELIMITED_REQUEST_PICK, rustgis_ui_egui::GCP_PICK]
        .iter()
        .any(|kind| mark.starts_with(kind))
}

pub(crate) const GCP_POINTS_EXTS: &[&str] = rustgis_ui_egui::GCP_FILE_EXTENSIONS;
pub(crate) const ARCGIS_PROJECT_EXTS: &[&str] = &["lyrx", "mapx"];
pub(crate) const QGIS_PROJECT_EXTS: &[&str] = &["qgs", "qgz"];
pub(crate) const RAMP_EXTS: &[&str] = &["rgisramp", "xml", "qml", "txt", "clr", "cpt"];
pub(crate) const LAYOUT_EXTS: &[&str] = &["rgislayout"];
pub(crate) const SETUP_EXTS: &[&str] = &["rgissetup"];
pub(crate) const PLUGIN_EXTS: &[&str] = &["rgplugin"];
pub(crate) const DELIMITED_EXTS: &[&str] = &["csv", "tsv", "txt", "dat", "gz", "xlsx", "xlsm", "xlsb", "xls", "ods"];
pub(crate) const DXF_EXTS: &[&str] = &["dxf"];
pub(crate) const PICTURE_EXTS: &[&str] = &["png", "jpg", "jpeg"];

/// The fixed extension list of a picker's dialog, by the word `host::host_purpose` gives its
/// purpose: what the browser's dialog and the host page's own picker are both given, so the two
/// can't differ. `None` for those with another source (`data`, `toolfile`, `filter_extensions`).
pub(crate) fn fixed_extensions(word: &str) -> Option<&'static [&'static str]> {
    match word {
        "shapefile" => Some(SHAPEFILE_EXTS),
        "shortcuts" => Some(SHORTCUT_EXTS),
        "script" => Some(SCRIPT_EXTS),
        "georefPoints" => Some(GCP_POINTS_EXTS),
        "arcgisProject" => Some(ARCGIS_PROJECT_EXTS),
        "qgisProject" => Some(QGIS_PROJECT_EXTS),
        "ramp" => Some(RAMP_EXTS),
        "layout" => Some(LAYOUT_EXTS),
        "setup" => Some(SETUP_EXTS),
        "plugin" => Some(PLUGIN_EXTS),
        "text" => Some(DELIMITED_EXTS),
        "dxf" => Some(DXF_EXTS),
        "picture" => Some(PICTURE_EXTS),
        "assistantPicture" => Some(rustgis_ui_egui::rustgis_assistant::attach::EXTENSIONS),
        "marker" => Some(rustgis_ui_egui::MARKER_EXTENSIONS),
        _ => None,
    }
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

    /// The requests that carry an id are answered empty when they end with no file, so what they keep for it is let go
    /// (a Load Points… request that isn't answered stays in the pane until later ones push it out); the others aren't.
    #[test]
    fn the_requests_with_an_id_are_answered_empty() {
        for kind in
            [rustgis_ui_egui::DXF_PICK, rustgis_ui_egui::MARKER_PICK, rustgis_ui_egui::DELIMITED_REQUEST_PICK, rustgis_ui_egui::GCP_PICK]
        {
            assert!(answers_empty(&format!("{kind}7:")), "{kind:?}");
        }
        for kind in [rustgis_ui_egui::SCRIPT_PICK, rustgis_ui_egui::SHORTCUT_PICK, rustgis_ui_egui::SHAPEFILE_PICK, ""] {
            assert!(!answers_empty(kind), "{kind:?}");
        }
    }

    #[test]
    fn data_upload_limit_allows_the_boundary_and_refuses_the_next_byte() {
        let limit = MAX_BROWSER_UPLOAD_BYTES as f64;
        assert_eq!(upload_size_error("", "buildings.gpkg", limit), None);
        let expected = "buildings.gpkg is too large to open (257 MiB; limit 256 MiB). Split the data into smaller files and import each one separately.";
        assert_eq!(upload_size_error("", "buildings.gpkg", limit + 1.0).as_deref(), Some(expected));
        assert_eq!(upload_size_error("", "overview.TIFF", limit + 1.0), None);
        assert_eq!(upload_size_error("", "project.rgis", limit + 1.0), None);
    }

    #[test]
    fn refusing_oversized_shapefile_parts_keeps_other_uploads() {
        let mixed = [
            ("roads.shp".into(), MAX_BROWSER_UPLOAD_BYTES as f64 + 1.0),
            ("ROADS.dbf".into(), 68.0),
            ("roads.prj".into(), 24.0),
            ("roads.csv".into(), 24.0),
            ("other.dbf".into(), 68.0),
            ("Roads.sbn".into(), 24.0),
            ("roads.shp.xml".into(), 24.0),
            ("other.sbn".into(), 24.0),
        ];
        for mark in ["", rustgis_ui_egui::SHAPEFILE_PICK] {
            let (refused, errors) = refused_uploads(mark, &mixed, &HashSet::new());
            assert_eq!(refused, [true, true, true, false, false, true, true, false]);
            assert_eq!(errors, [file_too_large("roads.shp", MAX_BROWSER_UPLOAD_BYTES as u64 + 1, MAX_BROWSER_UPLOAD_BYTES as u64)]);
        }
    }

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
