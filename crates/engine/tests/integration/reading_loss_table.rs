//! Never silent (AGENTS.md), for reading, declared: for five readers, what their formats can hold
//! that reading loses, the loss code it says, and the case in `never_silent_reading.rs` that shows
//! it. They are the five with the most loss fixes since November 2026: Shapefile, File
//! Geodatabase, GeoParquet, GeoPackage and GML.
//!
//! The test fails when a row names no case, or a case for these readers no row; when a case doesn't
//! give its row's code, or a row that says a value is kept shows it changed; and when a code the
//! reader's code can report has no row. Rows without a case yet say why, and [`UNCHECKED`] counts
//! them: adding a case takes a row off it, so the count only goes down unless a row is added.
//!
//! The codes a reader can report are the `LossCode::` names in its code ([`SOURCES`]): the files
//! only its read path uses, whole, and the functions of shared files it calls. A new loss said in
//! those needs a row; one said in a shared function not listed here goes unseen until it is.
use super::never_silent_reading::{Expect, cases, read, rows};
use rustgis_engine::data::loss::LossCode::{self, *};
use rustgis_engine::{Project, Session};
use std::collections::BTreeSet;

/// What reading does with something a format holds.
#[derive(Clone, Copy, PartialEq)]
enum Does {
    /// Drops, changes, approximates or assumes it, and says so with this code.
    Loses(LossCode),
    /// Refuses the file, saying why.
    Refuses,
    /// Keeps it as the file has it.
    Keeps,
}
use Does::{Keeps, Loses, Refuses};

/// The cases in `never_silent_reading.rs` that show a row, or why none does yet.
enum Check {
    Cases(&'static [&'static str]),
    Unchecked(&'static str),
}
use Check::{Cases, Unchecked};

/// Rows still without a case.
const UNCHECKED: usize = 50;

/// Why rows have no case yet.
const BINARY: &str = "needs a binary fixture RustGIS can't write";
const LARGE: &str = "needs a fixture past the limit";
const NONE_YET: &str = "no case yet";

/// (reader, what its format can hold, what reading does, the cases that show it).
#[rustfmt::skip]
const TABLE: &[(&str, &str, Does, Check)] = &[
    ("Shapefile", "heights or measures", Loses(DroppedZm), Cases(&[
        "Shapefile: a point height",
        "Shapefile: a point measure",
        "Shapefile: line heights without measures",
        "Shapefile: line heights and measures",
    ])),
    ("Shapefile", "text that isn't valid in the code page it is read with", Loses(ChangedEncoding), Cases(&["Shapefile: text in a code page it doesn't name"])),
    ("Shapefile", "field names that aren't valid in that code page", Loses(ChangedEncoding), Unchecked(NONE_YET)),
    ("Shapefile", "a .cpg or code page RustGIS doesn't read", Loses(AssumedEncoding), Unchecked(NONE_YET)),
    ("Shapefile", "dates that aren't dates", Loses(DroppedValue), Unchecked(NONE_YET)),
    ("Shapefile", "numbers that aren't finite", Loses(DroppedValue), Unchecked(NONE_YET)),
    ("Shapefile", "text written as Null", Loses(AssumedNullMarker), Unchecked(NONE_YET)),
    ("Shapefile", "shapes that can't be read", Loses(DroppedFeature), Unchecked(NONE_YET)),
    ("Shapefile", "shapes past the .dbf's records, or records past the shapes", Loses(DroppedFeature), Unchecked(NONE_YET)),
    ("Shapefile", "coordinates that aren't numbers", Loses(DroppedGeometry), Unchecked(NONE_YET)),
    ("Shapefile", "such shapes in a read of a box", Loses(DroppedFeature), Unchecked(NONE_YET)),
    ("Shapefile", "a .prj RustGIS can't read, or none, with coordinates that aren't longitude/latitude", Loses(AssumedCrs), Unchecked(NONE_YET)),
    ("Shapefile", "a companion file under two spellings", Loses(DroppedShapefileCompanion), Unchecked(NONE_YET)),
    ("Shapefile", "shapes with no place in longitude/latitude", Loses(DroppedGeometry), Unchecked(NONE_YET)),
    ("FileGDB", "heights or measures", Loses(DroppedZm), Cases(&["FileGDB: a height"])),
    ("FileGDB", "curved segments", Loses(ApproximatedCurve), Unchecked(BINARY)),
    ("FileGDB", "multipatches", Loses(ApproximatedMultipatch), Unchecked(BINARY)),
    ("FileGDB", "multipatches without a footprint, and geometry that can't be read", Loses(DroppedGeometry), Unchecked(BINARY)),
    ("FileGDB", "area and length fields", Loses(DroppedShapeMeasure), Unchecked(BINARY)),
    ("FileGDB", "more than 512 tables", Loses(DroppedOverLimit), Unchecked(LARGE)),
    ("FileGDB", "text that can't be decoded", Loses(ChangedEncoding), Unchecked(BINARY)),
    ("FileGDB", "a coordinate system RustGIS can't read", Loses(AssumedCrs), Unchecked(BINARY)),
    ("FileGDB", "fields of types RustGIS doesn't read", Loses(DroppedColumn), Unchecked(BINARY)),
    ("FileGDB", "dates that can't be read", Loses(DroppedValue), Unchecked(BINARY)),
    ("FileGDB", "date-times past the microsecond", Loses(ChangedRounded), Unchecked(BINARY)),
    ("FileGDB", "a vertical coordinate system", Loses(DroppedVerticalCrs), Unchecked(BINARY)),
    ("FileGDB", "features with no place in longitude/latitude", Loses(DroppedGeometry), Unchecked(BINARY)),
    ("GeoParquet", "heights or measures", Loses(DroppedZm), Cases(&["GeoParquet: a height"])),
    ("GeoParquet", "edges that follow the Earth's curve", Loses(ApproximatedCurve), Unchecked(BINARY)),
    ("GeoParquet", "a coordinate epoch", Loses(DroppedEpoch), Unchecked(BINARY)),
    ("GeoParquet", "a coordinate system RustGIS can't read, or none known", Loses(AssumedCrs), Unchecked(BINARY)),
    ("GeoParquet", "decimals past 2^53", Loses(ChangedRounded), Unchecked(BINARY)),
    ("GeoParquet", "columns of types RustGIS doesn't read", Loses(DroppedColumn), Unchecked(BINARY)),
    ("GeoParquet", "geometry collections of several kinds", Loses(DroppedGeometry), Unchecked(BINARY)),
    ("GeoParquet", "features without a location, in a read of an area", Loses(DroppedFeature), Unchecked(NONE_YET)),
    ("GeoParquet", "dates that can't be read", Loses(DroppedValue), Unchecked(BINARY)),
    ("GeoParquet", "date-times past the microsecond", Loses(ChangedRounded), Unchecked(BINARY)),
    ("GeoParquet", "geometry in GeoArrow's native encodings, or Brotli compression", Refuses, Unchecked(BINARY)),
    ("GeoParquet", "rows without geometry", Keeps, Cases(&["GeoParquet: a row without geometry"])),
    ("GeoPackage", "heights or measures", Loses(DroppedZm), Cases(&["GeoPackage: a height"])),
    ("GeoPackage", "geometry collections of several kinds", Loses(DroppedGeometry), Unchecked(NONE_YET)),
    ("GeoPackage", "a coordinate epoch", Loses(DroppedEpoch), Unchecked(NONE_YET)),
    ("GeoPackage", "a coordinate system RustGIS can't use", Loses(AssumedCrs), Unchecked(NONE_YET)),
    ("GeoPackage", "BLOB columns", Loses(DroppedColumn), Unchecked(NONE_YET)),
    ("GeoPackage", "dates that aren't dates", Loses(DroppedValue), Unchecked(NONE_YET)),
    ("GeoPackage", "date-times past the microsecond, whole numbers past 2^53", Loses(ChangedRounded), Unchecked(NONE_YET)),
    ("GeoPackage", "text that isn't UTF-8", Loses(ChangedEncoding), Unchecked(NONE_YET)),
    ("GeoPackage", "rows without geometry", Keeps, Cases(&["GeoPackage: a row without geometry"])),
    ("GML", "heights or measures", Loses(DroppedZm), Cases(&["GML: a height", "GML: a measure"])),
    ("GML", "curve segments", Loses(ApproximatedCurve), Cases(&["GML: an arc"])),
    ("GML", "curves given by a centre point", Loses(ApproximatedCurve), Unchecked(NONE_YET)),
    ("GML", "geometry that can't be read", Loses(DroppedGeometry), Cases(&["GML: an unreadable geometry"])),
    ("GML", "rings or surface patches with too few points or of a kind not read", Loses(DroppedRing), Cases(&["GML: a hole of two points"])),
    ("GML", "parts of multi-geometries that can't be read", Loses(DroppedGeometry), Unchecked(NONE_YET)),
    ("GML", "repeated properties", Loses(DroppedValue), Cases(&["GML: a repeated property"])),
    ("GML", "nested records and other GML values as properties", Loses(DroppedValue), Unchecked(NONE_YET)),
    ("GML", "application members beside standard ones", Loses(DroppedValue), Unchecked(NONE_YET)),
    ("GML", "more than 500 property names", Loses(DroppedOverLimit), Unchecked(LARGE)),
    ("GML", "more than 64 feature types", Loses(DroppedOverLimit), Unchecked(LARGE)),
    ("GML", "a coordinate system RustGIS doesn't know", Loses(AssumedCrs), Cases(&["GML: a coordinate system RustGIS doesn't know"])),
    ("GML", "no srsName, with coordinates that aren't longitude/latitude", Loses(AssumedCrs), Unchecked(NONE_YET)),
    ("GML", "text written as Null", Loses(AssumedNullMarker), Unchecked(NONE_YET)),
    ("GML", "features with no place in longitude/latitude", Loses(DroppedGeometry), Unchecked(NONE_YET)),
];

/// A source file of `rustgis-data`, by its path under `crates/data/src`, and its text.
macro_rules! data_src {
    ($path:literal) => {
        ($path, include_str!(concat!("../../../data/src/", $path)))
    };
}

/// Where each reader says its losses: (reader, files, the functions named, or every function when
/// none is named). Files only a read path uses are read whole; shared ones by the functions it calls.
#[rustfmt::skip]
const SOURCES: &[(&str, (&str, &str), &[&str])] = &[
    ("Shapefile", data_src!("source/shp.rs"), &[]),
    ("Shapefile", data_src!("dbf.rs"), &[]),
    ("Shapefile", data_src!("io.rs"), &["read_shapefile_parts_with_encoding", "shapefile_crs", "kept_unplaced_note", "nonfinite_note"]),
    ("Shapefile", data_src!("lib.rs"), &["drop_zm"]),
    ("Shapefile", data_src!("source/mod.rs"), &["drop_zm", "unread_dates_note", "null_text_note", "not_utf8_note"]),
    ("Shapefile", data_src!("sidecar.rs"), &["duplicates_read_note"]),
    ("FileGDB", data_src!("filegdb.rs"), &[]),
    ("FileGDB", data_src!("lib.rs"), &["drop_zm"]),
    ("FileGDB", data_src!("source/mod.rs"), &["columns_note", "unread_dates_note", "rounded_note"]),
    ("FileGDB", data_src!("io.rs"), &["kept_unplaced_note"]),
    ("FileGDB", data_src!("raster/wkt.rs"), &["vertical_note"]),
    ("GeoParquet", data_src!("source/parquet/declared.rs"), &[]),
    ("GeoParquet", data_src!("source/parquet.rs"), &["new", "rounded_decimals_note"]),
    ("GeoParquet", data_src!("source/mod.rs"), &["drop_zm", "columns_note", "part_kept_note", "unlocated_area_note", "from_epsg", "from_crs", "unread_dates_note", "rounded_note"]),
    ("GeoParquet", data_src!("source/split.rs"), &["lost_note"]),
    ("GeoPackage", data_src!("source/gpkg_mem.rs"), &[]),
    ("GeoPackage", data_src!("source/mod.rs"), &["drop_zm", "gpkg_reproject", "part_kept_note", "columns_note", "unread_dates_note", "rounded_note", "not_utf8_note"]),
    ("GeoPackage", data_src!("source/split.rs"), &["lost_note"]),
    ("GML", data_src!("gml.rs"), &[]),
    ("GML", data_src!("source/mod.rs"), &["null_text_note"]),
    ("GML", data_src!("io.rs"), &["kept_unplaced_note"]),
];

/// The values a case of a row that keeps something must read back.
const KEPT: &[(&str, fn() -> rustgis_engine::data::Dataset)] =
    &[("GeoPackage: a row without geometry", || rows(true)), ("GeoParquet: a row without geometry", || rows(true))];

/// A file's code without its test modules written in it (`#[cfg(test)] mod … {` to the `}` that
/// closes it).
fn outside_tests(text: &str) -> String {
    let mut out = String::new();
    let mut in_tests = false;
    let mut lines = text.split_inclusive('\n').peekable();
    while let Some(line) = lines.next() {
        if in_tests {
            in_tests = line.trim_end() != "}";
        } else if line.trim_end() == "#[cfg(test)]"
            && lines.peek().is_some_and(|next| {
                ["mod ", "pub mod ", "pub(crate) mod "].iter().any(|m| next.starts_with(m)) && next.trim_end().ends_with('{')
            })
        {
            lines.next();
            in_tests = true;
        } else {
            out.push_str(line);
        }
    }
    out
}

/// Each function called `name` in `text`, from its `fn` line to the `}` at that line's indent.
fn functions<'a>(text: &'a str, name: &str) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut start: Option<(usize, usize)> = None;
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let body = line.trim_end();
        if let Some((from, indent)) = start {
            if body.len() == indent + 1 && body.ends_with('}') && body[..indent].trim().is_empty() {
                out.push(&text[from..at + line.len()]);
                start = None;
            }
        } else {
            let code = body.trim_start();
            let indent = body.len() - code.len();
            let mut header = code;
            for prefix in ["pub(crate) ", "pub(super) ", "pub ", "const ", "async "] {
                header = header.strip_prefix(prefix).unwrap_or(header);
            }
            let named = header.strip_prefix("fn ").and_then(|h| h.strip_prefix(name)).is_some_and(|h| h.starts_with(['(', '<']));
            if named && body.ends_with('}') {
                out.push(line);
            } else if named {
                start = Some((at, indent));
            }
        }
        at += line.len();
    }
    out
}

/// The loss codes named in `text`, by their identifiers.
fn codes_in(text: &str) -> BTreeSet<String> {
    text.match_indices("LossCode::")
        .filter_map(|(i, m)| {
            let rest = &text[i + m.len()..];
            let name = &rest[..rest.find(|c: char| !c.is_ascii_alphanumeric()).unwrap_or(rest.len())];
            name.starts_with(|c: char| c.is_ascii_uppercase()).then(|| name.to_string())
        })
        .collect()
}

/// The layer `layer.addData` adds from a case's second file.
fn read_second(dir: &std::path::Path, c: &super::never_silent_reading::Case) -> Result<rustgis_engine::data::Dataset, String> {
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    for (name, bytes) in &c.beside[1] {
        std::fs::write(dir.join(name), bytes).map_err(|e| e.to_string())?;
    }
    let path = dir.join(c.file);
    std::fs::write(&path, &c.lossy).map_err(|e| e.to_string())?;
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &serde_json::json!({"path": path}))?;
    match s.map().layers.as_slice() {
        [layer] => Ok(layer.dataset.clone()),
        layers => Err(format!("{} layers added", layers.len())),
    }
}

#[test]
fn the_reading_loss_table_is_checked() {
    let root = std::env::temp_dir().join(format!("rustgis-reading-loss-table-{}", std::process::id()));
    let dir = root.join("case");
    let all = cases(&root.join("fixtures"));
    let readers: BTreeSet<&str> = TABLE.iter().map(|row| row.0).collect();
    let mut failures = Vec::new();

    // A row without a case says why, and the count of them is kept.
    let unchecked = TABLE.iter().filter(|row| matches!(row.3, Unchecked(_))).count();
    for (reader, holds, _, check) in TABLE {
        if let Unchecked(why) = check
            && why.is_empty()
        {
            failures.push(format!("{reader}, {holds}: say why it has no case"));
        }
    }
    if unchecked != UNCHECKED {
        failures.push(format!("{unchecked} rows have no case, but UNCHECKED says {UNCHECKED}: set it to the count"));
    }

    // Every case of these readers is a row's, and every row's case is there and does what the row says.
    let named: Vec<&str> =
        TABLE.iter().filter_map(|row| if let Cases(names) = row.3 { Some(names.iter().copied()) } else { None }).flatten().collect();
    for c in &all {
        let reader = c.name.split(':').next().unwrap_or_default();
        if readers.contains(reader) && !named.contains(&c.name) {
            failures.push(format!("{}: no row names this case", c.name));
        }
    }
    for (reader, holds, does, check) in TABLE {
        let Cases(names) = check else { continue };
        if names.is_empty() {
            failures.push(format!("{reader}, {holds}: no case; say why with Unchecked"));
        }
        for name in *names {
            let row = format!("{reader}, {holds} ({name})");
            let Some(c) = all.iter().find(|c| c.name == *name && c.name.starts_with(&format!("{reader}:"))) else {
                failures.push(format!("{row}: no such case for this reader in never_silent_reading.rs"));
                continue;
            };
            let clean = match read(&dir, c.file, &c.clean, &c.beside[0]) {
                Ok(Ok((said, true))) => said,
                other => {
                    failures.push(format!("{row}: the clean file didn't read: {other:?}"));
                    continue;
                }
            };
            let second = read(&dir, c.file, &c.lossy, &c.beside[1]);
            match (does, second) {
                (Loses(code), Ok(Ok((said, true)))) => {
                    if !said.iter().any(|(text, loss)| *loss == Some(*code) && !clean.iter().any(|(t, _)| t == text)) {
                        failures.push(format!("{row}: no new notice with {code:?}; said {said:?}"));
                    }
                }
                // A refusal says why; a reader that failed or stopped unexpectedly is a bug, as in
                // `never_silent_reading.rs`.
                (Refuses, Ok(Err(e))) if !e.contains("failed unexpectedly") && !e.contains("stopped unexpectedly") => {}
                (Keeps, Ok(Ok((said, true)))) => {
                    let new: Vec<_> = said.iter().filter(|n| !clean.contains(n)).collect();
                    if c.expect != Expect::Kept || !new.is_empty() {
                        failures.push(format!("{row}: a value kept is said as a loss, or the case isn't Kept; new: {new:?}"));
                    }
                    match (KEPT.iter().find(|(n, _)| n == name), read_second(&dir, c)) {
                        (Some((_, value)), Ok(ds)) => {
                            let want = value();
                            let fields = |ds: &rustgis_engine::data::Dataset| ds.fields.iter().map(|f| f.name.clone()).collect::<Vec<_>>();
                            let held = |ds: &rustgis_engine::data::Dataset| {
                                (0..ds.features.len())
                                    .map(|i| (ds.features[i].geometry.clone(), ds.features[i].attrs.clone()))
                                    .collect::<Vec<_>>()
                            };
                            if fields(&ds) != fields(&want) || held(&ds) != held(&want) {
                                failures.push(format!("{row}: said kept, but read back changed: {:?}", held(&ds)));
                            }
                        }
                        (None, _) => failures.push(format!("{row}: the value kept isn't in KEPT")),
                        (_, Err(e)) => failures.push(format!("{row}: {e}")),
                    }
                }
                (_, other) => failures.push(format!("{row}: reading didn't do what the row says: {other:?}")),
            }
        }
    }

    // Every code a reader's code can report has a row.
    for reader in &readers {
        let mut reported: BTreeSet<String> = BTreeSet::new();
        for (_, (path, text), fns) in SOURCES.iter().filter(|s| s.0 == *reader) {
            let code = outside_tests(text);
            if fns.is_empty() {
                reported.extend(codes_in(&code));
            }
            for name in *fns {
                let found = functions(&code, name);
                let codes: BTreeSet<String> = found.iter().flat_map(|f| codes_in(f)).collect();
                if codes.is_empty() {
                    failures.push(format!("{reader}: {path} has no function {name} that names a loss code; take it out of SOURCES"));
                }
                reported.extend(codes);
            }
        }
        if reported.is_empty() {
            failures.push(format!("{reader}: SOURCES finds no code it reports"));
        }
        for name in reported {
            let Some(code) = LossCode::ALL.iter().find(|c| format!("{c:?}") == name) else {
                failures.push(format!("{reader}: LossCode::{name} isn't a code"));
                continue;
            };
            if !TABLE.iter().any(|row| row.0 == *reader && row.2 == Loses(*code)) {
                failures.push(format!("{reader}: its code can report {name}, but no row says what it loses with it"));
            }
        }
    }
    let _ = std::fs::remove_dir_all(&root);
    assert!(failures.is_empty(), "{} problems with the reading loss table:\n{}", failures.len(), failures.join("\n"));
}
