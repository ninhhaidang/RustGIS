//! An index emptied after configuring a map series must not produce a zero-page PDF (#3100).

use super::write_notices::Files;
use crate::{Project, Session};
use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as Cell};
use serde_json::{Value, json};

fn series() -> Session {
    let mut s = Session::new(Project::default());
    let mut index = Dataset::new("Index", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
    index.crs = rustgis_data::raster::Crs::from_epsg(4326);
    for (west, name) in [(0.0, "West"), (10.0, "East")] {
        index.push(
            Some(Geometry::Polygon(vec![vec![vec![
                Coord::new(west, 0.0),
                Coord::new(west + 1.0, 0.0),
                Coord::new(west + 1.0, 1.0),
                Coord::new(west, 1.0),
                Coord::new(west, 0.0),
            ]]])),
            vec![Cell::Text(name.into())],
        );
    }
    s.map_mut().add_dataset(index);
    s.run("edit.enable", &json!({"on": true})).unwrap();
    s.run("layout.new", &json!({"width": 80, "height": 60, "template": "map"})).unwrap();
    s.run("layout.series", &json!({"layer": "Index", "nameField": "name"})).unwrap();
    s
}

fn empty_index(s: &mut Session) {
    s.run("select.all", &json!({"layer": "Index"})).unwrap();
    s.run("edit.delete", &Value::Null).unwrap();
    assert!(s.map().layer_by_name("Index").unwrap().dataset.features.is_empty());
}

fn refused(result: Result<Vec<u8>, String>) {
    let error = match result {
        Err(error) => error,
        Ok(bytes) => panic!("an empty map series produced a {}-byte PDF instead of refusing it", bytes.len()),
    };
    assert!(error.contains("index layer has no features"), "{error}");
    assert!(error.contains("allPages: false"), "the refusal explains how to export one page: {error}");
}

fn pdf_pages(bytes: Vec<u8>, pages: usize) {
    let count = format!("/Count {pages} ");
    assert!(bytes.windows(count.len()).any(|b| b == count.as_bytes()), "expected {pages} PDF pages");
    // A page-tree count alone does not prove the file opens: read its last page too.
    rustgis_data::raster::pdf::read_bytes("series.pdf", bytes, Some(&pages.to_string()), true).unwrap();
}

#[test]
fn an_empty_series_is_refused_by_the_shared_pdf_writer() {
    let mut s = series();
    empty_index(&mut s);
    let before = serde_json::to_value(&s.project).unwrap();
    refused(crate::cmd::layout::layout_bytes(&mut s, 0, true, 36.0, true));
    assert_eq!(serde_json::to_value(&s.project).unwrap(), before, "a refused export keeps the project unchanged");
}

#[test]
fn an_empty_series_creates_no_pdf_and_preserves_an_existing_file() {
    let files = Files::new();
    let mut s = series();
    empty_index(&mut s);
    for existing in [false, true] {
        let path = files.path().join(if existing { "existing.pdf" } else { "new.pdf" });
        if existing {
            std::fs::write(&path, b"keep this existing file").unwrap();
        }
        // The default exports the whole series; explicit true must refuse it too.
        for all in [None, Some(true)] {
            let mut params = json!({"path": path, "dpi": 36});
            if let Some(all) = all {
                params["allPages"] = json!(all);
            }
            let result = s.run("layout.export", &params);
            assert!(result.is_err(), "empty series export reported success: {result:?}");
            assert!(result.unwrap_err().contains("index layer has no features"));
            if existing {
                assert_eq!(std::fs::read(&path).unwrap(), b"keep this existing file");
            } else {
                assert!(!path.exists(), "a refused export must not create a file");
            }
        }
    }
}

#[test]
fn an_empty_series_is_refused_by_the_background_export_worker() {
    use crate::cmd::exports::{export_land, export_start};

    let files = Files::new();
    let path = files.path().join("background.pdf");
    let mut s = series();
    empty_index(&mut s);
    let work = export_start(&mut s, "layout.export", &json!({"path": path, "dpi": 36})).unwrap();
    let started = work.started();
    let done = work.run(&crate::analysis::control::Control::new());
    let error = export_land(&mut s, started, done).unwrap_err();
    assert!(error.contains("index layer has no features"), "{error}");
    assert!(!path.exists(), "a failed background export must not create a PDF");
}

#[test]
fn an_empty_series_queues_no_browser_download() {
    let mut s = series();
    empty_index(&mut s);
    s.queue_gp_files = true;
    let result = s.run("layout.export", &json!({"path": "series.pdf", "dpi": 36}));
    assert!(result.is_err(), "empty series export reported success: {result:?}");
    assert!(result.unwrap_err().contains("index layer has no features"));
    assert!(s.take_gp_files().is_empty(), "a refused export must not offer a download");
}

#[test]
fn an_empty_series_still_exports_its_current_page() {
    let files = Files::new();
    let mut s = series();
    empty_index(&mut s);
    pdf_pages(crate::cmd::layout::layout_bytes(&mut s, 0, true, 36.0, false).unwrap(), 1);
    for (file, all) in [("page.pdf", false), ("page.png", true), ("page.svg", true)] {
        let path = files.path().join(file);
        s.run("layout.export", &json!({"path": path, "dpi": 36, "allPages": all})).unwrap();
        let bytes = std::fs::read(path).unwrap();
        match file {
            "page.pdf" => pdf_pages(bytes, 1),
            "page.png" => assert!(bytes.starts_with(b"\x89PNG")),
            _ => assert!(String::from_utf8(bytes).unwrap().contains("<svg")),
        }
    }
}

#[test]
fn undo_restores_the_series_after_a_refused_export() {
    let files = Files::new();
    let mut s = series();
    empty_index(&mut s);
    let error = s.run("layout.export", &json!({"path": files.path().join("empty.pdf"), "dpi": 36})).unwrap_err();
    assert!(error.contains("index layer has no features"), "{error}");
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.map().layer_by_name("Index").unwrap().dataset.features.len(), 2);
    let before = serde_json::to_value(&s.project.layouts[0]).unwrap();
    pdf_pages(crate::cmd::layout::layout_bytes(&mut s, 0, true, 36.0, true).unwrap(), 2);
    assert_eq!(serde_json::to_value(&s.project.layouts[0]).unwrap(), before, "the series' current page is restored");
}
