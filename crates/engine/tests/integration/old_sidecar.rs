//! The commands that write a raster layer's GeoTIFF to a `path` don't write it under an old
//! `.aux.xml` sidecar (#6402).

use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
use rustgis_engine::{Project, Session};
use serde_json::{Value, json};

const TRANSFORM: &str = "<PAMDataset><GeoTransform>0, 1, 0, 0, 0, -1</GeoTransform></PAMDataset>";
const STATISTICS: &str =
    r#"<PAMDataset><PAMRasterBand band="1"><Metadata><MDI key="STATISTICS_MINIMUM">1</MDI></Metadata></PAMRasterBand></PAMDataset>"#;

/// A session with the raster "scan" (4 × 4 cells of a degree) and the polygon layer "area" over it.
fn session(dir: &std::path::Path) -> Session {
    let source = dir.join("scan.tif");
    let gt = GeoTransform { origin_x: 0.0, origin_y: 4.0, pixel_width: 1.0, pixel_height: -1.0 };
    let r = Raster::new("scan", 4, 4, vec![vec![1.0; 16]], gt, Crs::LonLat, None, ColorHint::Gray, "UInt8").unwrap();
    std::fs::write(&source, geotiff::write(&r, 0).unwrap()).unwrap();
    let mut s = crate::common::new_session(Project::default());
    s.run("layer.addData", &json!({"path": source})).unwrap();
    let area = json!({"type": "Polygon", "coordinates": [[[0, 0], [4, 0], [4, 4], [0, 4], [0, 0]]]}).to_string();
    s.run("layer.addDataText", &json!({"fileName": "area.geojson", "text": area})).unwrap();
    s
}

/// Each command that writes its result's file, and what it is asked besides the path.
fn commands() -> Vec<(&'static str, Value)> {
    let fit = |cog: bool| json!({"layer": "scan", "transform": "affine", "points": [[0, 0, 10, 50], [4, 0, 14, 50], [0, 4, 10, 46]], "name": "made", "cog": cog});
    vec![
        ("raster.georeference", fit(true)),
        ("raster.georeference", fit(false)),
        ("raster.project", json!({"layer": "scan", "crs": 3857, "cellSize": 50_000, "name": "made"})),
        ("raster.rasterize", json!({"layer": "area", "value": 7, "crs": 3857, "cellSize": 50_000, "name": "made"})),
        ("raster.mosaic", json!({"inputs": ["scan", "scan"], "name": "made"})),
    ]
}

#[test]
fn a_raster_is_not_written_to_a_path_with_an_old_sidecar() {
    let dir = crate::common::credit_fixture::Dir::new("old-sidecar");
    let out = dir.0.join("out.tif");
    let mut s = session(&dir.0);
    for (command, mut asked) in commands() {
        asked["path"] = json!(out);
        for (name, text) in [("out.tif.aux.xml", TRANSFORM), ("out.aux.xml", TRANSFORM), ("out.tif.aux.xml", STATISTICS)] {
            let sidecar = dir.0.join(name);
            std::fs::write(&sidecar, text).unwrap();
            std::fs::write(&out, b"before").unwrap();
            let error = s.run(command, &asked).unwrap_err().to_string();
            // Found before the work, not as its file lands ("appeared during writing").
            assert!(error.contains("an .aux.xml sidecar beside it would override the new file"), "{command}, {name}: {error}");
            assert_eq!(std::fs::read(&out).unwrap(), b"before", "{command}, {name}");
            assert_eq!(std::fs::read_to_string(&sidecar).unwrap(), text);
            assert!(s.map().layer_by_name("made").is_none(), "{command}, {name}");
            std::fs::remove_file(&sidecar).unwrap();
        }
        // With none there, the same request writes over the file.
        s.run(command, &asked).unwrap_or_else(|e| panic!("{command}: {e}"));
        assert_ne!(std::fs::read(&out).unwrap(), b"before", "{command}");
        s.run("layer.remove", &json!({"layer": "made"})).unwrap();
    }
}

/// A link's file is the one written over: its own sidecar counts too.
#[cfg(unix)]
#[test]
fn a_raster_is_not_written_through_a_link_to_a_file_with_an_old_sidecar() {
    let dir = crate::common::credit_fixture::Dir::new("old-sidecar-link");
    let (file, link) = (dir.0.join("file.tif"), dir.0.join("link.tif"));
    std::fs::write(dir.0.join("file.tif.aux.xml"), TRANSFORM).unwrap();
    std::os::unix::fs::symlink(&file, &link).unwrap();
    let mut s = session(&dir.0);
    for (command, mut asked) in commands() {
        asked["path"] = json!(link);
        // The link's file there, and gone: a write would make it again.
        for there in [true, false] {
            if there {
                std::fs::write(&file, b"before").unwrap();
            } else {
                std::fs::remove_file(&file).unwrap();
            }
            let error = s.run(command, &asked).unwrap_err().to_string();
            assert!(error.contains("file.tif: an .aux.xml sidecar beside it"), "{command}, {there}: {error}");
            assert_eq!(std::fs::read(&file).ok(), there.then(|| b"before".to_vec()), "{command}");
        }
    }
}
