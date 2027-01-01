//! Never silent (AGENTS.md), for reading, declared: for five readers, what their formats can hold
//! that reading loses, the loss code it says, and the case in `never_silent_reading.rs` that shows
//! it. They are the five with the most loss fixes since November 2026: Shapefile, File
//! Geodatabase, GeoParquet, GeoPackage and GML.
//!
//! The test fails when a row names no case, or a case for these readers no row; when a case doesn't
//! give its row's code, or a row that says a value is kept shows it changed; and when a code the
//! reader's code can report has no row. Rows without a case yet say why, and [`UNCHECKED`] counts
//! them: adding a case takes a row off it, so the count only goes down unless a row is added.
//! Cases GDAL writes (`reading_loss_gdal.rs`) are read in `the_rows_gdal_writes_cases_for_are_checked`,
//! only where GDAL runs (CI's GDAL step requires it); here their rows are checked to name them.
//!
//! The codes a reader can report are the `LossCode::` names in its code ([`SOURCES`]): the files
//! only its read path uses, whole, and the functions of shared files it calls. A new loss said in
//! those needs a row; one said in a shared function not listed here goes unseen until it is.
use super::never_silent_reading::{Case, Expect, cases, check, raised, read, read_keeping, rows};
use super::read_routes::crash_text;
use super::reading_loss_gdal;
use rustgis_engine::data::loss::LossCode::{self, *};
use std::borrow::Cow;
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

/// The cases that show a row, or why none does yet.
enum Check {
    /// In `never_silent_reading.rs`.
    Cases(&'static [&'static str]),
    /// Written by GDAL (`reading_loss_gdal.rs`): checked only where it runs, as CI's GDAL step does.
    Gdal(&'static [&'static str]),
    Unchecked(&'static str),
}
use Check::{Cases, Gdal, Unchecked};

/// Rows still without a case.
const UNCHECKED: usize = 19;

/// Why rows have no case yet.
const PARQUET: &str = "needs a binary fixture: RustGIS doesn't write it, and the GDAL CI installs has no Parquet driver";
const INVALID: &str = "needs a binary fixture: GDAL writes only values it can read";
const LARGE: &str = "needs a fixture past the limit";
const ZIP_LAYERS: &str = "a case would pass the 32 layers a ZIP reads, so `read_routes.rs` would fail it";
const AREA: &str = "only a read of an area loses it, and `layer.addData` reads the whole file";
const CASE: &str = "needs a file system that tells upper from lower case, which Windows' and macOS's don't";
const BUDGET: &str = "the whole-read budget is a setting a case doesn't lower; `io.rs`'s tests give it a budget";

/// (reader, what its format can hold, what reading does, the cases that show it).
#[rustfmt::skip]
const TABLE: &[(&str, &str, Does, Check)] = &[
    ("Shapefile", "heights or measures", Keeps, Cases(&[
        "Shapefile: a point height",
        "Shapefile: a point measure",
        "Shapefile: line heights without measures",
        "Shapefile: line heights and measures",
    ])),
    ("Shapefile", "infinite heights or measures", Loses(DroppedZm), Gdal(&["Shapefile: an infinite height"])),
    ("Shapefile", "text that isn't valid in the code page it is read with", Loses(ChangedEncoding), Cases(&["Shapefile: text in a code page it doesn't name"])),
    ("Shapefile", "field names that aren't valid in that code page", Loses(ChangedEncoding), Gdal(&["Shapefile: a field name that isn't valid in its code page"])),
    ("Shapefile", "a .cpg or code page RustGIS doesn't read", Loses(AssumedEncoding), Gdal(&["Shapefile: a .cpg RustGIS doesn't read"])),
    ("Shapefile", "dates that aren't dates", Loses(DroppedValue), Gdal(&["Shapefile: a date that isn't one"])),
    ("Shapefile", "short declared DBF row lengths", Loses(ChangedRepaired), Cases(&["Shapefile: a short declared row length"])),
    ("Shapefile", "wide numbers that lose digits", Loses(ChangedRounded), Cases(&["Shapefile: a rounded ID"])),
    ("Shapefile", "numbers that aren't finite", Loses(DroppedValue), Gdal(&["Shapefile: a number that isn't finite"])),
    ("Shapefile", "text in a number field that isn't a number", Loses(DroppedValue), Gdal(&["Shapefile: text in a number field that isn't a number"])),
    ("Shapefile", "text written as Null", Loses(AssumedNullMarker), Gdal(&["Shapefile: text written as Null"])),
    ("Shapefile", "shapes that can't be read", Loses(DroppedFeature), Gdal(&["Shapefile: a shape that can't be read"])),
    ("Shapefile", "shapes past the .dbf's records, or records past the shapes", Loses(DroppedFeature), Gdal(&["Shapefile: more shapes than the .dbf has records"])),
    ("Shapefile", "coordinates that aren't numbers", Loses(DroppedGeometry), Gdal(&["Shapefile: a coordinate that isn't a number"])),
    ("Shapefile", "such shapes in a read of a box", Loses(DroppedFeature), Unchecked(AREA)),
    ("Shapefile", "a .prj RustGIS can't read, or none, with coordinates that aren't longitude/latitude", Loses(AssumedCrs), Gdal(&["Shapefile: projected coordinates without a .prj"])),
    ("Shapefile", "a companion file under two spellings", Loses(DroppedShapefileCompanion), Unchecked(CASE)),
    ("Shapefile", "shapes with no place in longitude/latitude", Loses(DroppedGeometry), Gdal(&["Shapefile: a shape with no place in longitude/latitude"])),
    ("Shapefile", "a .shx that can't be followed, so shapes are paired with rows in file order", Loses(AssumedShapefileOrder), Gdal(&["Shapefile: a .shx that isn't one"])),
    ("Shapefile", "memo and binary columns", Loses(DroppedColumn), Cases(&["Shapefile: a memo column"])),
    ("Shapefile", "a layer of a zip past the whole-read budget, beside layers that are read", Loses(DroppedOverLimit), Unchecked(BUDGET)),
    ("Shapefile", "a member of a zip that can't be read, such as a .mid without its .mif, beside layers that are read", Loses(DroppedFeature), Cases(&["Shapefile: a zip member that can't be read"])),
    ("Shapefile", "layers of a zip past the 32-layer limit", Loses(DroppedOverLimit), Cases(&["Shapefile: a zip past the 32-layer limit"])),
    ("FileGDB", "heights or measures", Keeps, Cases(&["FileGDB: a height"])),
    ("FileGDB", "the measures of multipatches, and heights or measures that can't be read", Loses(DroppedZm), Unchecked(INVALID)),
    ("FileGDB", "polygon rings with no area", Loses(DroppedRing), Gdal(&["FileGDB: a ring with no area"])),
    ("FileGDB", "curved segments", Loses(ApproximatedCurve), Gdal(&["FileGDB: a curved segment"])),
    ("FileGDB", "multipatches", Loses(ApproximatedMultipatch), Gdal(&["FileGDB: a multipatch"])),
    ("FileGDB", "multipatches without a footprint, and geometry that can't be read", Loses(DroppedGeometry), Gdal(&["FileGDB: a multipatch without a footprint"])),
    ("FileGDB", "area and length fields", Loses(DroppedShapeMeasure), Gdal(&["FileGDB: area and length fields"])),
    ("FileGDB", "more than 512 tables", Loses(DroppedOverLimit), Unchecked(LARGE)),
    ("FileGDB", "text that can't be decoded", Loses(ChangedEncoding), Unchecked(INVALID)),
    ("FileGDB", "a coordinate system RustGIS can't read", Loses(AssumedCrs), Gdal(&["FileGDB: a coordinate system RustGIS can't read"])),
    ("FileGDB", "fields of types RustGIS doesn't read", Loses(DroppedColumn), Gdal(&["FileGDB: a field of a type RustGIS doesn't read"])),
    ("FileGDB", "dates that can't be read", Loses(DroppedValue), Unchecked(INVALID)),
    ("FileGDB", "date-times past the microsecond", Loses(ChangedRounded), Unchecked(INVALID)),
    ("FileGDB", "a vertical coordinate system", Loses(DroppedVerticalCrs), Gdal(&["FileGDB: a vertical coordinate system"])),
    ("FileGDB", "features with no place in longitude/latitude", Loses(DroppedGeometry), Gdal(&["FileGDB: a feature with no place in longitude/latitude"])),
    ("GeoParquet", "heights or measures", Keeps, Cases(&["GeoParquet: a height"])),
    ("GeoParquet", "infinite heights or measures", Loses(DroppedZm), Cases(&["GeoParquet: an infinite height"])),
    ("GeoParquet", "edges that follow the Earth's curve", Loses(ApproximatedCurve), Unchecked(PARQUET)),
    ("GeoParquet", "a vertical coordinate system RustGIS can't read", Loses(DroppedVerticalCrs), Cases(&["GeoParquet: a vertical system it can't read"])),
    ("GeoParquet", "a coordinate epoch", Loses(DroppedEpoch), Unchecked(PARQUET)),
    ("GeoParquet", "a coordinate system RustGIS can't read, or none known", Loses(AssumedCrs), Unchecked(PARQUET)),
    ("GeoParquet", "decimals past 2^53", Loses(ChangedRounded), Unchecked(PARQUET)),
    ("GeoParquet", "columns of types RustGIS doesn't read", Loses(DroppedColumn), Unchecked(PARQUET)),
    ("GeoParquet", "geometry collections of several kinds", Loses(DroppedGeometry), Unchecked(PARQUET)),
    ("GeoParquet", "features without a location, in a read of an area", Loses(DroppedFeature), Unchecked(AREA)),
    ("GeoParquet", "dates that can't be read", Loses(DroppedValue), Unchecked(PARQUET)),
    ("GeoParquet", "date-times past the microsecond", Loses(ChangedRounded), Unchecked(PARQUET)),
    ("GeoParquet", "geometry in GeoArrow's native encodings, or Brotli compression", Refuses, Unchecked(PARQUET)),
    ("GeoParquet", "rows without geometry", Keeps, Cases(&["GeoParquet: a row without geometry"])),
    ("GeoPackage", "heights or measures", Keeps, Cases(&["GeoPackage: a height"])),
    ("GeoPackage", "infinite heights or measures", Loses(DroppedZm), Gdal(&["GeoPackage: an infinite height"])),
    ("GeoPackage", "curves", Loses(ApproximatedCurve), Gdal(&["GeoPackage: a curve"])),
    ("GeoPackage", "parts of geometries that can't be read, such as a line of one point", Loses(DroppedGeometry), Gdal(&["GeoPackage: a part that can't be read"])),
    ("GeoPackage", "a coordinate epoch", Loses(DroppedEpoch), Gdal(&["GeoPackage: a coordinate epoch"])),
    ("GeoPackage", "a coordinate system RustGIS can't use", Loses(AssumedCrs), Gdal(&["GeoPackage: a coordinate system RustGIS can't use"])),
    (
        "GeoPackage",
        "the undefined Cartesian system (srs_id -1), whose unit it doesn't give",
        Loses(AssumedEngineeringCrs),
        Cases(&["GeoPackage: the undefined Cartesian system"]),
    ),
    ("GeoPackage", "feature views that can't be read", Loses(DroppedFeature), Cases(&["GeoPackage: a feature view that can't be read"])),
    (
        "GeoPackage",
        "attribute tables and views that can't be read",
        Loses(DroppedFeature),
        Cases(&["GeoPackage: an attribute view that can't be read"]),
    ),
    ("GeoPackage", "BLOB columns", Loses(DroppedColumn), Gdal(&["GeoPackage: a BLOB column"])),
    ("GeoPackage", "generated columns", Loses(DroppedColumn), Cases(&["GeoPackage: a generated column"])),
    ("GeoPackage", "dates that aren't dates", Loses(DroppedValue), Gdal(&["GeoPackage: a date that isn't one"])),
    ("GeoPackage", "date-times past the microsecond", Loses(ChangedRounded), Gdal(&["GeoPackage: a date-time past the microsecond"])),
    ("GeoPackage", "text that isn't UTF-8", Loses(ChangedEncoding), Gdal(&["GeoPackage: text that isn't UTF-8"])),
    ("GeoPackage", "rows without geometry", Keeps, Cases(&["GeoPackage: a row without geometry"])),
    ("GML", "heights and measures", Keeps, Cases(&["GML: a height", "GML: a measure"])),
    ("GML", "heights or measures that cannot be kept", Loses(DroppedZm), Cases(&[
        "GML: an infinite height",
        "GML: an unreadable coord height",
        "GML: an unreadable pos height",
        "GML: an unreadable coordinates height",
        "GML: an envelope with heights",
        "GML: an envelope with an infinite height",
    ])),
    ("GML", "curve segments", Loses(ApproximatedCurve), Cases(&["GML: an arc"])),
    ("GML", "curves given by a centre point", Loses(ApproximatedCurve), Cases(&["GML: a curve given by a centre point"])),
    ("GML", "geometry that can't be read", Loses(DroppedGeometry), Cases(&["GML: an unreadable geometry", "GML: an unsupported position dimension"])),
    ("GML", "rings or surface patches with too few points or of a kind not read", Loses(DroppedRing), Cases(&["GML: a hole of two points"])),
    ("GML", "parts of multi-geometries that can't be read", Loses(DroppedGeometry), Cases(&["GML: a part of a multi-geometry that can't be read"])),
    ("GML", "repeated properties", Loses(DroppedValue), Cases(&["GML: a repeated property"])),
    ("GML", "nested records and other GML values as properties", Loses(DroppedValue), Cases(&["GML: a nested record"])),
    ("GML", "application members beside standard ones", Loses(DroppedValue), Cases(&["GML: an application member beside standard ones"])),
    ("GML", "more than 500 property names", Loses(DroppedOverLimit), Cases(&["GML: more than 500 property names"])),
    ("GML", "more than 64 feature types", Loses(DroppedOverLimit), Unchecked(ZIP_LAYERS)),
    ("GML", "a coordinate system RustGIS doesn't know", Loses(AssumedCrs), Cases(&["GML: a coordinate system RustGIS doesn't know"])),
    ("GML", "a vertical coordinate system RustGIS can't read", Loses(DroppedVerticalCrs), Cases(&["GML: a vertical system it can't read"])),
    ("GML", "heights in different vertical systems", Loses(DroppedVerticalCrs), Cases(&["GML: heights in different vertical systems"])),
    ("GML", "no srsName, with coordinates that aren't longitude/latitude", Loses(AssumedCrs), Cases(&["GML: no srsName, with coordinates that aren't longitude/latitude"])),
    ("GML", "text written as Null", Loses(AssumedNullMarker), Cases(&["GML: text written as Null"])),
    ("GML", "features with no place in longitude/latitude", Loses(DroppedGeometry), Cases(&["GML: a feature with no place in longitude/latitude"])),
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
    ("Shapefile", data_src!("source/shp_decode.rs"), &[]),
    ("Shapefile", data_src!("source/shp/index.rs"), &[]),
    ("Shapefile", data_src!("dbf.rs"), &[]),
    ("Shapefile", data_src!("io.rs"), &["read_shapefile_readers_with_encoding", "read_zip_source_with", "shapefile_crs", "kept_unplaced_note", "nonfinite_note"]),
    ("Shapefile", data_src!("source/mod.rs"), &["rounded_note", "columns_note", "unread_dates_note", "null_text_note", "not_utf8_note"]),
    ("Shapefile", data_src!("sidecar.rs"), &["duplicates_read_note", "record_order_note"]),
    ("Shapefile", data_src!("loss.rs"), &["count_infinite_zm"]),
    ("FileGDB", data_src!("filegdb.rs"), &[]),
    ("FileGDB", data_src!("lib.rs"), &["drop_zm"]),
    ("FileGDB", data_src!("source/mod.rs"), &["columns_note", "unread_dates_note", "rounded_note"]),
    ("FileGDB", data_src!("io.rs"), &["kept_unplaced_note"]),
    ("FileGDB", data_src!("raster/wkt.rs"), &["vertical_dropped"]),
    ("GeoParquet", data_src!("source/parquet/declared.rs"), &[]),
    ("GeoParquet", data_src!("source/parquet.rs"), &["new_chosen", "rounded_decimals_note"]),
    ("GeoParquet", data_src!("source/mod.rs"), &["columns_note", "part_kept_note", "unlocated_area_note", "epsg_system", "from_crs", "unread_dates_note", "rounded_note"]),
    ("GeoParquet", data_src!("source/split.rs"), &["lost_note"]),
    ("GeoParquet", data_src!("loss.rs"), &["count_infinite_zm"]),
    ("GeoPackage", data_src!("source/gpkg.rs"), &[]),
    ("GeoPackage", data_src!("source/gpkg_mem.rs"), &[]),
    ("GeoPackage", data_src!("source/mod.rs"), &["gpkg_reproject", "part_kept_note", "columns_note", "unread_dates_note", "rounded_note", "not_utf8_note"]),
    ("GeoPackage", data_src!("source/split.rs"), &["lost_note"]),
    ("GeoPackage", data_src!("loss.rs"), &["count_infinite_zm", "count_curves"]),
    ("GML", data_src!("gml.rs"), &[]),
    ("GML", data_src!("source/mod.rs"), &["null_text_note"]),
    ("GML", data_src!("io.rs"), &["kept_unplaced_note"]),
];

/// The values a case of a row that keeps something must read back.
const KEPT: &[(&str, fn() -> rustgis_engine::data::Dataset)] = &[
    ("Shapefile: a point height", || shapefile_row(&[(1.0, 2.0)], Some(&[3.0]), None)),
    ("Shapefile: a point measure", || shapefile_row(&[(1.0, 2.0)], None, Some(&[7.0]))),
    ("Shapefile: line heights without measures", || shapefile_row(&[(1.0, 2.0), (3.0, 4.0)], Some(&[5.0, 9.0]), None)),
    ("Shapefile: line heights and measures", || shapefile_row(&[(1.0, 2.0), (3.0, 4.0)], Some(&[5.0, 9.0]), Some(&[7.0, 11.0]))),
    ("FileGDB: a height", || {
        let mut ds = shapefile_row(&[(1.0, 2.0)], Some(&[3.0]), None);
        ds.fields[0].name = "OBJECTID".into();
        ds
    }),
    ("GML: a height", || gml_line(None)),
    ("GML: a measure", || gml_line(Some(vec![7.0, 8.0]))),
    ("GeoPackage: a height", raised),
    ("GeoPackage: a row without geometry", || rows(true)),
    ("GeoParquet: a height", raised),
    ("GeoParquet: a row without geometry", || rows(true)),
];

fn gml_line(m: Option<Vec<f64>>) -> rustgis_engine::data::Dataset {
    use rustgis_engine::data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Shape, Value, Zm};
    let fields = ["gml_id", "name"].map(|n| Field::new(n, FieldType::Text)).to_vec();
    let mut ds = Dataset::new("a", GeometryType::Polyline, fields);
    let geometry = Geometry::Line(vec![vec![Coord::new(10.0, 48.0), Coord::new(11.0, 49.0)]]);
    let zm = Zm::new(Some(vec![5.0, 6.0]), m).unwrap();
    ds.push_next_shape(Some(Shape::with_zm(geometry, zm).unwrap()), vec![Value::Text("r.1".into()), Value::Text("Main".into())]);
    ds
}

/// The one row of a Shapefile case: a point, or a line of two, its heights and measures, and its `ID`.
fn shapefile_row(at: &[(f64, f64)], z: Option<&[f64]>, m: Option<&[f64]>) -> rustgis_engine::data::Dataset {
    use rustgis_engine::data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Shape, Value, Zm, ZmDrops};
    let (kind, geometry) = match at {
        [(x, y)] => (GeometryType::Point, Geometry::Point(Coord::new(*x, *y))),
        _ => (GeometryType::Polyline, Geometry::Line(vec![at.iter().map(|(x, y)| Coord::new(*x, *y)).collect()])),
    };
    let mut ds = Dataset::new("a", kind, vec![Field::new("ID", FieldType::Integer)]);
    ds.push(Some(geometry.clone()), vec![Value::Int(1)]);
    let zm = Zm::new(z.map(<[f64]>::to_vec), m.map(<[f64]>::to_vec)).unwrap();
    ds.features.set_shape(0, Some(Shape::with_zm(geometry, zm).unwrap()), &mut ZmDrops::default());
    ds
}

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
            // `LossCode::ALL` lists the codes; it isn't one.
            (name.starts_with(|c: char| c.is_ascii_uppercase()) && name != "ALL").then(|| name.to_string())
        })
        .collect()
}

/// How the case `c` fails its row, which says reading `does` this.
fn check_row(dir: &std::path::Path, row: &str, does: Does, c: &Case) -> Vec<String> {
    let mut failures = Vec::new();
    let clean = match read(dir, c.file, &c.clean, &c.beside[0]) {
        Ok(Ok((said, true))) => said,
        other => return vec![format!("{row}: the clean file didn't read: {other:?}")],
    };
    let mut kept = None;
    let second = read_keeping(dir, c.file, &c.lossy, &c.beside[1], &mut kept);
    match (does, second) {
        (Loses(code), Ok(Ok((said, true)))) => {
            if !said.iter().any(|(text, loss)| *loss == Some(code) && !clean.iter().any(|(t, _)| t == text)) {
                failures.push(format!("{row}: no new notice with {code:?}; said {said:?}"));
            }
        }
        // A refusal says why; a reader that failed or stopped unexpectedly is a bug, as in
        // `never_silent_reading.rs`.
        (Refuses, Ok(Err(e))) if !e.trim().is_empty() && !crash_text(&e) => {}
        (Keeps, Ok(Ok((said, true)))) => {
            let new: Vec<_> = said.iter().filter(|n| !clean.contains(n)).collect();
            if c.expect != Expect::Kept || !new.is_empty() {
                failures.push(format!("{row}: a value kept is said as a loss, or the case isn't Kept; new: {new:?}"));
            }
            match (KEPT.iter().find(|(n, _)| *n == c.name), kept) {
                (Some((_, value)), Some(ds)) => {
                    let want = value();
                    let fields = |ds: &rustgis_engine::data::Dataset| ds.fields.iter().map(|f| f.name.clone()).collect::<Vec<_>>();
                    let held = |ds: &rustgis_engine::data::Dataset| {
                        ds.features
                            .rows()
                            .map(|r| (r.zm().map(Cow::into_owned), r.to_feature().into_parts()))
                            .map(|(zm, (_, g, a))| (g, zm, a))
                            .collect::<Vec<_>>()
                    };
                    if fields(&ds) != fields(&want) || held(&ds) != held(&want) {
                        failures.push(format!("{row}: said kept, but read back changed: {:?}", held(&ds)));
                    }
                }
                (None, _) => failures.push(format!("{row}: the value kept isn't in KEPT")),
                (_, None) => failures.push(format!("{row}: reading didn't add exactly one layer")),
            }
        }
        (_, other) => failures.push(format!(
            "{row}: reading differed from the row: {other:?}. Fix the reader or update the case and row to match the intended behavior"
        )),
    }
    failures
}

#[test]
fn the_reading_loss_table_is_checked() {
    let root = std::env::temp_dir().join(format!("rustgis-reading-loss-table-{}", std::process::id()));
    let dir = root.join("case");
    let all = cases(&root.join("fixtures"));
    let readers: BTreeSet<&str> = TABLE.iter().map(|row| row.0).collect();
    let mut failures = Vec::new();

    // The count of rows without a case is kept.
    let unchecked: Vec<String> = TABLE
        .iter()
        .filter_map(|(reader, holds, _, check)| match check {
            Unchecked(why) => Some(format!("{reader}, {holds}: {why}")),
            _ => None,
        })
        .collect();
    if unchecked.len() != UNCHECKED {
        failures.push(format!(
            "{} rows have no case, but UNCHECKED says {UNCHECKED}: Add cases for uncovered rows where possible, then set UNCHECKED to the remaining count:\n{}",
            unchecked.len(),
            unchecked.join("\n")
        ));
    }

    // Every case of these readers is a row's, and every row's case is there and does what the row says.
    let named = |gdal: bool| -> Vec<&str> {
        let names = TABLE.iter().filter_map(|row| match row.3 {
            Cases(names) if !gdal => Some(names),
            Gdal(names) if gdal => Some(names),
            _ => None,
        });
        names.flatten().copied().collect()
    };
    for (name, gdal) in all.iter().map(|c| (c.name, false)).chain(reading_loss_gdal::NAMES.iter().map(|n| (*n, true))) {
        let reader = name.split(':').next().unwrap_or_default();
        if readers.contains(reader) && !named(gdal).contains(&name) {
            failures.push(format!("{name}: list this case in its TABLE row under {}", if gdal { "Gdal" } else { "Cases" }));
        }
    }
    let mut gdal_rows = 0;
    for (reader, holds, does, check) in TABLE {
        let (names, gdal) = match check {
            Cases(names) => (names, false),
            Gdal(names) => (names, true),
            Unchecked(_) => continue,
        };
        if names.is_empty() {
            failures.push(format!("{reader}, {holds}: add a case, or give the reason it has none with Unchecked"));
        }
        for name in *names {
            let row = format!("{reader}, {holds} ({name})");
            if !name.starts_with(&format!("{reader}:")) {
                failures.push(format!("{row}: use a case named for this reader"));
            } else if gdal && !reading_loss_gdal::NAMES.contains(name) {
                failures.push(format!("{row}: add the case to reading_loss_gdal.rs or correct its name"));
            } else if gdal {
                gdal_rows += 1;
            } else if let Some(c) = all.iter().find(|c| c.name == *name) {
                failures.extend(check_row(&dir, &row, *does, c));
            } else {
                failures.push(format!("{row}: add the case to never_silent_reading.rs or correct its name"));
            }
        }
    }
    eprintln!("{gdal_rows} cases GDAL writes are checked by the_rows_gdal_writes_cases_for_are_checked, where GDAL runs");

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
                    failures.push(format!("{reader}: {path} has no function {name} that names a loss code; update SOURCES if the reporting function moved, or remove the entry if it no longer reports loss"));
                }
                reported.extend(codes);
            }
        }
        if reported.is_empty() {
            failures.push(format!("{reader}: update SOURCES to point to the reader code that reports the loss"));
        }
        for name in reported {
            let Some(code) = LossCode::ALL.iter().find(|c| format!("{c:?}") == name) else {
                failures.push(format!(
                    "{reader}: LossCode::{name} isn't a code: use a registered LossCode or add the new code to LossCode::ALL"
                ));
                continue;
            };
            if !TABLE.iter().any(|row| row.0 == *reader && row.2 == Loses(*code)) {
                failures.push(format!("{reader}: add a TABLE row for LossCode::{name} with a case in never_silent_reading.rs or reading_loss_gdal.rs, or explain why it has no case"));
            }
        }
    }
    let _ = std::fs::remove_dir_all(&root);
    assert!(failures.is_empty(), "{} problems with the reading loss table:\n{}", failures.len(), failures.join("\n"));
}

/// The rows whose cases GDAL writes: each case says its loss as the hand-written ones must
/// (`never_silent_reading::check`), and as its row says.
#[test]
fn the_rows_gdal_writes_cases_for_are_checked() {
    if !rustgis_engine::data::source::gdal::test_runs().unwrap() {
        eprintln!("skipped: GDAL doesn't run here, so the rows whose cases it writes aren't checked");
        return;
    }
    let root = std::env::temp_dir().join(format!("rustgis-reading-loss-gdal-{}", std::process::id()));
    let dir = root.join("case");
    let (all, mut failures) = reading_loss_gdal::cases(&root.join("fixtures"));
    for (reader, holds, does, kind) in TABLE {
        let Gdal(names) = kind else { continue };
        for c in all.iter().filter(|c| names.contains(&c.name)) {
            failures.extend(check(&dir, c));
            failures.extend(check_row(&dir, &format!("{reader}, {holds} ({})", c.name), *does, c));
        }
    }
    let _ = std::fs::remove_dir_all(&root);
    assert!(failures.is_empty(), "{} problems with the cases GDAL writes:\n{}", failures.len(), failures.join("\n"));
}
