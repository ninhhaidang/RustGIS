//! The memory a limited write takes of a layer held in another system than the file's: it makes
//! no converted copy of the layer before the limit refuses it. A test binary of its own, as the
//! peak it reads is the whole process's.
#![cfg(target_os = "linux")]

use rustgis_data::capped::Limit;
use rustgis_data::raster::Crs;
use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value};

/// The features of the layer, and the bytes of text each holds: text of its own in each row, so
/// the layer's parts keep it packed rather than as a dictionary of one value.
const ROWS: usize = 120_000;
const TEXT: usize = 400;
/// The room each file is held to.
const ROOM: usize = 1 << 20;

/// The most memory this process has held since the peak was last reset, in bytes.
fn peak_bytes() -> usize {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find_map(|l| l.strip_prefix("VmHWM:")).unwrap();
    line.trim().trim_end_matches("kB").trim().parse::<usize>().unwrap() * 1024
}

/// How far `run` takes the peak past what is held as it starts; `None` (`run` still run) where
/// the peak can't be set back, a host whose `/proc` is read-only or has no page monitor (some
/// containers), so a host problem doesn't read as a failure of what is measured.
fn growth(run: impl FnOnce()) -> Option<usize> {
    // Linux sets the peak back to what is held now.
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

/// The CSV notices, counted before a file is written, then each format, of which `shp`, `parquet`
/// and `fgb` need the layer whole in the other system. The `value` cases use a layer of one feature
/// whose text is as large as that whole layer: three formats, then what KML loses of it.
const CASES: [&str; 13] =
    ["notices", "geojson", "csv", "kml", "kmz", "gpx", "shp", "parquet", "fgb", "value geojson", "value csv", "value kml", "value notices"];

/// The environment variable naming the one case a process of this test measures.
const CASE: &str = "PROJECTED_DOWNLOAD_CASE";

#[test]
fn a_limited_write_in_another_system_makes_no_copy_of_the_layer() {
    if let Ok(case) = std::env::var(CASE) {
        return measure(&case);
    }
    // A process for each: memory one case frees would hide what the next takes.
    let failed: Vec<&str> = CASES
        .into_iter()
        .filter(|case| {
            let run = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "a_limited_write_in_another_system_makes_no_copy_of_the_layer", "--nocapture"])
                .env(CASE, case)
                .status()
                .unwrap();
            !run.success()
        })
        .collect();
    assert!(failed.is_empty(), "{failed:?}");
}

fn measure(case: &str) {
    let mut ds = Dataset::new("held", GeometryType::Point, vec![Field::new("note", FieldType::Text)]);
    let one = case.strip_prefix("value ");
    let (rows, text) = if one.is_some() { (1, ROWS * TEXT) } else { (ROWS, TEXT) };
    for i in 0..rows {
        let mut note = i.to_string();
        note.extend(std::iter::repeat_n('x', text.saturating_sub(note.len())));
        ds.push(Some(Geometry::Point(Coord::new(2.0 + (i % 100) as f64 * 0.01, 48.0))), vec![Value::Text(note)]);
    }
    ds.hold_in(Crs::from_epsg(32631).unwrap()).unwrap();
    let held = ds.features.held_bytes();
    assert!(held > 40 << 20, "{held}");
    let format = one.unwrap_or(case);
    let notices = format == "notices";
    let whole = matches!(case, "shp" | "parquet" | "fgb");
    let (mut said, mut passed) = (None, false);
    let grew = growth(|| {
        if notices {
            let ext = if one.is_some() { "kml" } else { "csv" };
            rustgis_data::io::export_losses_notes_in(&ds, ext, None, "t", Crs::LonLat).unwrap();
            return;
        }
        let crs = if case == "shp" { Crs::from_epsg(32632).unwrap() } else { Crs::LonLat };
        let limit = Limit::new(ROOM);
        said = rustgis_data::io::write_bytes_noted_within(&ds, format, crs, "t", Default::default(), &limit).err().map(|e| e.to_string());
        passed = limit.passed();
    });
    if let Some(grew) = grew {
        eprintln!("{case}: the peak grew {:.3} of the layer ({} KiB of {} KiB)", grew as f64 / held as f64, grew >> 10, held >> 10);
        assert!(grew < held / 4, "{case}: the peak grew {} MiB, the layer holding {} MiB", grew >> 20, held >> 20);
    }
    assert_eq!(said.is_some(), !notices, "{case}: an over-limit write is refused");
    assert_eq!(passed, !whole && !notices, "{case}: {said:?}");
    if whole {
        let e = said.unwrap_or_else(|| panic!("{case}: not refused"));
        assert!(e.contains("held: writing it in") && e.contains("Make Layer From Selected Features"), "{case}: {e}");
    }
}
