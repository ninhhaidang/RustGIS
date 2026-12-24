//! The memory a tool takes making a wide output: its rows go into the output layer as they are
//! made, each part packed as it fills, never held whole as rows first. A test binary of its own, as
//! the peak it reads is the whole process's.
#![cfg(target_os = "linux")]

use rustgis_analysis::Inputs;
use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value};

/// The vertices of the one line, each of which becomes a point with the line's values.
const VERTICES: usize = 40_000;
/// The line's text fields, and the bytes of each.
const FIELDS: usize = 16;
const TEXT: usize = 100;

/// The most memory this process has held since the peak was last reset, in bytes.
fn peak_bytes() -> usize {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find_map(|l| l.strip_prefix("VmHWM:")).unwrap();
    line.trim().trim_end_matches("kB").trim().parse::<usize>().unwrap() * 1024
}

struct One(Dataset);

impl Inputs for One {
    fn dataset(&self, name: &str) -> Option<&Dataset> {
        (name == "input").then_some(&self.0)
    }
    fn selection(&self, _: &str) -> &[usize] {
        &[]
    }
}

#[test]
fn a_wide_output_is_never_held_as_rows_whole() {
    let fields = (0..FIELDS).map(|k| Field::new(format!("f{k}"), FieldType::Text)).collect();
    let mut ds = Dataset::new("input", GeometryType::Polyline, fields);
    let line = (0..VERTICES).map(|i| Coord::new(i as f64 * 1e-5, (i % 2) as f64 * 1e-5)).collect();
    ds.push(Some(Geometry::Line(vec![line])), (0..FIELDS).map(|k| Value::Text(format!("{k:x>TEXT$}"))).collect());
    let inputs = One(ds);
    // Linux sets the peak back to what is held now.
    if let Err(e) = std::fs::write("/proc/self/clear_refs", "5") {
        // On CI the peak is measured, never skipped.
        assert!(std::env::var_os("CI").is_none(), "the peak can't be set back on CI ({e})");
        eprintln!("the peak can't be set back on this host ({e}), so it isn't measured");
        return;
    }
    let before = peak_bytes();
    let result = rustgis_analysis::run("featureVerticesToPoints", &inputs, &serde_json::json!({"input": "input"})).unwrap();
    let grew = peak_bytes().saturating_sub(before);
    let rustgis_analysis::Output::Layer(points) = result.output else { panic!("a layer") };
    assert_eq!(points.features.len(), VERTICES);
    // The points as rows: a value and its text for each field of each.
    let rows = VERTICES * FIELDS * (size_of::<Value>() + TEXT);
    eprintln!("the peak grew {} KiB; the points as rows hold {} KiB", grew >> 10, rows >> 10);
    assert!(grew < rows / 3, "the peak grew {} MiB, the points as rows {} MiB", grew >> 20, rows >> 20);
}
