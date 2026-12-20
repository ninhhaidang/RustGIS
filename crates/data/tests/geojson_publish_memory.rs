//! The memory Publish to Source takes for a GeoJSON file: a feature at a time, never the whole
//! collection as JSON values, which took 27 times this file and 33 times a 339 MB one (#4678). A
//! test binary of its own, as the peak it reads is the whole process's.
#![cfg(target_os = "linux")]

use rustgis_data::Value;
use rustgis_data::sync::{FileSync, Synced};
use std::fmt::Write as _;

/// Features in the generated file, and the vertices of each one's ring.
const FEATURES: usize = 10_000;
const VERTICES: usize = 20;

/// The most memory this process has held since the peak was last reset, in bytes.
fn peak_bytes() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find_map(|l| l.strip_prefix("VmHWM:")).unwrap();
    line.trim().trim_end_matches("kB").trim().parse::<u64>().unwrap() * 1024
}

/// How far `run` takes the peak past what is held as it starts; `None` (`run` still run) where
/// the peak can't be set back, a host whose `/proc` is read-only (some containers).
fn growth(run: impl FnOnce()) -> Option<u64> {
    if let Err(e) = std::fs::write("/proc/self/clear_refs", "5") {
        // On CI the peak is measured, never skipped.
        assert!(std::env::var_os("CI").is_none(), "the peak can't be set back on CI ({e})");
        eprintln!("the peak can't be set back on this host ({e}), so it isn't measured");
        run();
        return None;
    }
    let before = peak_bytes();
    run();
    Some(peak_bytes().saturating_sub(before))
}

/// A FeatureCollection of [`FEATURES`] parcels: a ring of [`VERTICES`] and eight properties
/// each, text, whole numbers and decimals.
fn parcels() -> String {
    let mut text = String::from(r#"{"type":"FeatureCollection","name":"parcels","features":["#);
    for i in 0..FEATURES {
        if i > 0 {
            text.push(',');
        }
        let (x, y) = (-93.3 + (i % 100) as f64 * 0.001, 44.9 + (i / 100) as f64 * 0.001);
        let _ = write!(
            text,
            r#"{{"type":"Feature","properties":{{"pin":"P{i:08}","owner":"Owner {i}","street":"{} Main St","units":{},"value":{},"area":{}.25,"year":{},"zone":"R{}"}},"geometry":{{"type":"Polygon","coordinates":[["#,
            i % 9000,
            i % 7,
            i * 13,
            i % 5000,
            1900 + i % 120,
            i % 4
        );
        for k in 0..VERTICES {
            let angle = k as f64 / VERTICES as f64 * std::f64::consts::TAU;
            let _ = write!(text, "[{},{}],", x + 0.0004 * angle.cos(), y + 0.0004 * angle.sin());
        }
        let _ = write!(text, "[{},{}]]]}}}}", x + 0.0004, y);
    }
    text.push_str("]}");
    text
}

/// Publishing one edit to a GeoJSON file holds a few times the file beside the layer, not a
/// tree of JSON values for the whole collection, once for the original, once for the edits and
/// once for the check: those took 27 times the file. Where the peak can't be set back ([`growth`]),
/// the publish is still checked but its memory isn't, and the test passes unmeasured, except on CI,
/// where it fails.
#[test]
fn a_geojson_publish_holds_a_few_times_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("parcels.geojson");
    let text = parcels();
    std::fs::write(&path, &text).unwrap();
    let file = text.len() as u64;
    drop(text);
    let mut ds = rustgis_data::io::read_path(&path).unwrap().0;
    let synced = Synced::record(FileSync::read(&path).unwrap(), &ds).unwrap();
    let owner = ds.field_index("owner").unwrap();
    ds.features.set_value(0, owner, Value::Text("Someone else".into()));
    let mut published = None;
    let grew = growth(|| published = Some(rustgis_data::publish::geojson(&ds, &path, &synced).unwrap()));
    let published = published.unwrap();
    assert!(published.notes.is_empty());
    assert_eq!(published.read.value(0, owner).to_string(), "Someone else");
    assert!(std::fs::read_to_string(&path).unwrap().contains(r#""owner":"Someone else""#));
    if let Some(grew) = grew {
        // The file's text, the text written, the layer as each reads and the reader's working
        // memory; one whole tree of JSON values alone takes more than this (27 times the file
        // before, for three of them).
        assert!(grew < 8 * file, "the peak grew {} MiB, {:.1} times the file of {} MiB", grew >> 20, grew as f64 / file as f64, file >> 20);
    }
}
