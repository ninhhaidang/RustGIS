//! An export says which numbers its columns can't hold: whole numbers past 2^53 in a decimal field
//! are rounded, and a fraction in a whole-number field of a FlatGeobuf is left empty. Said for a
//! layer held in memory and for one read in place, and not for numbers the file holds.
use rustgis_engine::{
    Project,
    data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value, io, loss::LossCode},
};
use serde_json::json;
use std::path::{Path, PathBuf};

/// A Shapefile with one 18-character, zero-decimal column of dBASE type `kind`, holding `cells`.
fn ids(dir: &Path, name: &str, kind: u8, cells: &[&str]) -> PathBuf {
    let mut ds = Dataset::new(name, GeometryType::Point, vec![Field::new("id", FieldType::Integer)]);
    for i in 0..cells.len() {
        ds.push(Some(Geometry::Point(Coord::new(i as f64, 1.0))), vec![Value::Int(0)]);
    }
    for (ext, mut bytes) in io::shapefile_parts(&ds).unwrap().0 {
        if ext == "dbf" {
            let u16_at = |at: usize| usize::from(u16::from_le_bytes([bytes[at], bytes[at + 1]]));
            let (header, row) = (u16_at(8), u16_at(10));
            assert_eq!(row, 19);
            bytes[32 + 11] = kind;
            for (i, cell) in cells.iter().enumerate() {
                let at = header + i * row + 1;
                bytes[at..at + 18].copy_from_slice(format!("{cell:>18}").as_bytes());
            }
        }
        std::fs::write(dir.join(format!("{name}.{ext}")), bytes).unwrap();
    }
    dir.join(format!("{name}.shp"))
}

/// The coded notices about numbers that exporting `shp` as `ext` gives.
fn said(dir: &Path, shp: &Path, stream: bool, ext: &str) -> Vec<(LossCode, String)> {
    let mut s = super::common::new_session(Project::default());
    let id = s.run("layer.addData", &json!({"path": shp, "stream": stream})).unwrap()["layer"].as_u64().unwrap();
    let mark = s.notice_mark();
    let name = shp.file_stem().unwrap().to_string_lossy();
    s.run("share.exportLayer", &json!({"layer": id, "path": dir.join(format!("{name}-{stream}.{ext}"))})).unwrap();
    let about = |c: &LossCode| matches!(c, LossCode::ChangedRounded | LossCode::DroppedValue);
    s.notices_since(mark).iter().filter_map(|n| n.loss().filter(about).map(|c| (c, n.text.clone()))).collect()
}

#[test]
fn an_export_says_which_numbers_its_columns_cannot_hold() {
    let dir = std::env::temp_dir().join(format!("rustgis-number-export-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let d = dir.as_path();
    let big = ids(d, "big", b'F', &["9007199254740993", "9007199254740995", "1.5"]);
    let held = ids(d, "held", b'F', &["9007199254740992", "12", "1.5"]);
    let whole = ids(d, "whole", b'N', &["9007199254740993", "12", "1.5"]);
    for stream in [false, true] {
        for ext in ["gpkg", "parquet", "fgb"] {
            let notes = said(d, &big, stream, ext);
            assert_eq!(notes.len(), 1, "{ext} {stream}: {notes:?}");
            assert_eq!(notes[0].0, LossCode::ChangedRounded);
            assert!(notes[0].1.contains("2 numbers were rounded") && notes[0].1.contains("'id'"), "{notes:?}");
            assert_eq!(said(d, &held, stream, ext), [], "{ext} {stream}");
        }
        assert_eq!(said(d, &big, stream, "geojson"), [], "text keeps the digits");
    }
    // Read in place, the column is a whole-number one by its header, so only its fraction is lost.
    let notes = said(d, &whole, true, "fgb");
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(notes[0].0, LossCode::DroppedValue);
    assert!(notes[0].1.contains("1 value couldn't be written as its column's type"), "{notes:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn flatgeobuf_counts_only_numbers_on_written_rows() {
    use rustgis_engine::data::raster::Crs;
    let dir = super::common::temp_dir::Dir::new("placed-numbers");
    let mut ds =
        Dataset::new("points", GeometryType::Point, vec![Field::new("id", FieldType::Double), Field::new("count", FieldType::Integer)]);
    ds.held_in = Crs::Epsg(32631);
    ds.push(Some(Geometry::Point(Coord::new(451_000.0, 5_411_000.0))), vec![Value::Int(1), Value::Int(2)]);
    ds.push(Some(Geometry::Point(Coord::new(1e9, 5_411_500.0))), vec![Value::Int(9_007_199_254_740_993), Value::Float(1.5)]);
    let mut s = super::common::new_session(Project::default());
    let id = s.map_mut().add_dataset(ds);
    let path = dir.0.join("placed.fgb");
    let mark = s.notice_mark();
    s.run("share.exportLayer", &json!({"layer":id,"path":path,"crs":"EPSG:4326"})).unwrap();
    assert_eq!(io::read_path(&path).unwrap().0.features.len(), 1);
    let losses: Vec<_> = s.notices_since(mark).iter().filter_map(|n| n.loss()).collect();
    assert!(losses.contains(&LossCode::DroppedFeature) && losses.contains(&LossCode::DroppedGeometry), "{losses:?}");
    assert!(!losses.contains(&LossCode::ChangedRounded) && !losses.contains(&LossCode::DroppedValue), "{losses:?}");
}

#[test]
fn flatgeobuf_explicit_nulls_are_not_dropped_values() {
    let dir = super::common::temp_dir::Dir::new("null-numbers");
    let mut ds =
        Dataset::new("points", GeometryType::Point, vec![Field::new("id", FieldType::Double), Field::new("count", FieldType::Integer)]);
    ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Value::Text(String::new()), Value::Text("<null>".into())]);
    let mut s = super::common::new_session(Project::default());
    let id = s.map_mut().add_dataset(ds);
    let mark = s.notice_mark();
    s.run("share.exportLayer", &json!({"layer":id,"path":dir.0.join("nulls.fgb")})).unwrap();
    assert!(!s.notices_since(mark).iter().any(|n| n.loss() == Some(LossCode::DroppedValue)));
}
