//! Files another program wrote, published to and read by that program again. Publishing proves its
//! own work with our reader, which can't show what only RustGIS finds: here the other program also
//! writes the file as the edits should leave it, and must read the published one as the same.
use super::{Published, geojson, geoparquet, shapefile};
use crate::source::{duckdb, gdal};
use crate::sync::{FileSync, Synced};
use crate::{Dataset, Feature, Result};
use serde_json::Value as Json;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The rows before the edits: one that stays as it is, one whose every value and shape changes, one
/// that is deleted, and one of nothing but its name.
const BEFORE: [&str; 4] = [
    r#"N1,Zürich,007," 1e3",42,0.1,1,2026-02-28,2026-02-28T13:45:06"#,
    r#"N2,"say ""hi"", 'you'",,b,-7,-1234567.891,0,,1969-12-31T23:59:59"#,
    "N3,gone,c,c,3,3.5,1,2026-03-03,2026-03-03T03:03:03",
    "N4,,,,,,,,",
];
/// The rows after them, the last one new.
const AFTER: [&str; 4] = [
    BEFORE[0],
    r#"N2,"Größe <b>&amp;</b>",1e3,,123456789,0.30000000000000004,1,1969-12-31,"#,
    BEFORE[3],
    r#"N5,"it's ""new""",008,d,-1,-0.25,0,2027-01-01,2027-01-01T00:00:01"#,
];

/// Each row's shape in a layer of points, multipoints, lines or polygons, with several parts, holes
/// and a part inside a hole, `x` and `y` from its place.
const SHAPES: [fn(&str, &dyn Fn(f64, f64) -> String) -> String; 4] = [
    |row, at| match row {
        "N1" => format!("POINT({})", at(0.0, 0.0)),
        "N2" => format!("POINT({})", at(1.0, 0.5)),
        _ => format!("POINT({})", at(2.0, 0.25)),
    },
    |row, at| match row {
        "N1" => format!("MULTIPOINT({},{})", at(0.0, 0.0), at(1.0, 1.0)),
        _ => format!("MULTIPOINT({},{},{})", at(2.0, 0.0), at(2.5, 0.5), at(1.0, 0.25)),
    },
    |row, at| match row {
        "N1" => format!("LINESTRING({},{},{})", at(0.0, 0.0), at(0.5, 0.25), at(1.0, 0.0)),
        _ => format!("MULTILINESTRING(({},{}),({},{},{}))", at(0.0, 1.0), at(0.5, 1.25), at(1.0, 1.0), at(1.5, 1.5), at(1.0, 2.0)),
    },
    |row, at| {
        // Outlines clockwise and holes the other way, as a Shapefile has them.
        let ring = |x: f64, y: f64, side: f64, hole: bool| {
            let (a, b) = if hole { (at(x + side, y), at(x, y + side)) } else { (at(x, y + side), at(x + side, y)) };
            format!("({0},{a},{1},{b},{0})", at(x, y), at(x + side, y + side))
        };
        let outline = ring(0.0, 0.0, 1.0, false);
        match row {
            "N1" => format!("POLYGON({outline},{},{})", ring(0.125, 0.25, 0.25, true), ring(0.625, 0.25, 0.25, true)),
            _ => format!(
                "MULTIPOLYGON(({outline},{}),({}),({}))",
                ring(0.25, 0.25, 0.5, true),
                ring(0.375, 0.375, 0.25, false),
                ring(4.0, 0.0, 1.0, false)
            ),
        }
    },
];

/// Systems, and a place in each: degrees, and metres; and whether the shapes there have heights.
const SYSTEMS: [(&str, [f64; 2], bool); 3] =
    [("EPSG:4326", [8.5, 47.25], false), ("EPSG:32632", [462164.25, 5233067.5], false), ("EPSG:32632", [462164.25, 5233067.5], true)];

fn run(command: &mut Command) -> String {
    let out = command.output().unwrap();
    assert!(out.status.success(), "{command:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

/// Writes `rows` as a CSV both programs read, each row's shape `shapes`' at `place`, those edited
/// and added a little further on, and none for the row of nothing but a name unless `all`. With
/// `heights`, each vertex has one of its own, 0 and ones below it among them.
fn csv(path: &Path, rows: [&str; 4], shapes: usize, (place, heights): ([f64; 2], bool), all: bool) {
    let edited = rows == AFTER;
    let mut text = "name,text,digits,two words,whole,ratio,open,day,seen,shape\n".to_string();
    for row in rows {
        let name = &row[..2];
        let shift = if edited && ["N2", "N5"].contains(&name) { 0.25 } else { 0.0 };
        let at = |dx: f64, dy: f64| {
            let height = if heights { format!(" {}", 4.0 * dx - 16.0 * dy + shift) } else { String::new() };
            format!("{} {}{height}", place[0] + dx + shift, place[1] + dy - shift)
        };
        let shape = if name == "N4" && !all { String::new() } else { format!("\"{}\"", SHAPES[shapes](name, &at)) };
        let shape = if heights { shape.replacen('(', " Z (", 1) } else { shape };
        text += &format!("{row},{shape}\n");
    }
    std::fs::write(path, text).unwrap();
    std::fs::write(path.with_extension("csvt"), "String,String,String,String,Integer,Real,Integer(Boolean),Date,DateTime,String").unwrap();
}

/// A file for a program to write, from a CSV, in a system.
type Job = (PathBuf, PathBuf, &'static str);

fn gdal_writes(jobs: &[Job]) {
    for (csv, to, system) in jobs {
        let mut command = Command::new(gdal::program("ogr2ogr").unwrap());
        if to.extension().unwrap() == "shp" {
            command.args(["-f", "ESRI Shapefile", "-lco", "ENCODING=UTF-8"]);
        } else {
            command.args(["-f", "GeoJSON"]);
        }
        command.args(["-a_srs", system, "-nln", "sites"]);
        command.args(["-oo", "GEOM_POSSIBLE_NAMES=shape", "-oo", "KEEP_GEOM_COLUMNS=NO", "-oo", "EMPTY_STRING_AS_NULL=YES"]);
        // Through SQL, a GeoJSON has each empty value as a null rather than leaving its property out.
        run(command.args(["-dialect", "sqlite", "-sql", "SELECT * FROM csv"]).arg(to).arg(csv));
    }
}

/// All GDAL reads of each file: its fields with their widths, system, extent, and rows in order.
fn gdal_reads(files: &[PathBuf]) -> Vec<Json> {
    let read = |file: &PathBuf| {
        let read = run(Command::new(gdal::program("ogrinfo").unwrap()).args(["-json", "-features", "-ro"]).arg(file));
        let mut layer = serde_json::from_str::<Json>(&read).unwrap()["layers"][0].take();
        // The day a table was written.
        if let Some(metadata) = layer["metadata"][""].as_object_mut() {
            metadata.remove("DBF_DATE_LAST_UPDATE");
        }
        layer
    };
    files.iter().map(read).collect()
}

/// `path` for a SQL string.
fn quoted(path: &Path) -> String {
    path.display().to_string().replace('\'', "''")
}

/// Runs all of `sql` at once, as DuckDB takes longer to start than to do it.
fn duckdb_runs(sql: &[String]) -> String {
    run(Command::new(duckdb::program().unwrap()).args(["-json", "-c", &format!("LOAD spatial; {}", sql.join("; "))]))
}

/// Writes GeoParquet 1 and 2 files, one of them with every shape in the type for several parts.
fn duckdb_writes(jobs: &[Job], version: &str) {
    let write = |(csv, to, system): &Job| {
        let shape = if (version == "V1") == (*system == "EPSG:4326") { "shape::GEOMETRY" } else { "ST_Multi(shape::GEOMETRY)" };
        let system = if *system == "EPSG:4326" { "OGC:CRS84" } else { system };
        format!(
            "COPY (SELECT * EXCLUDE shape, ({shape})::GEOMETRY('{system}') AS geometry FROM read_csv('{}', \
             types={{'digits': 'VARCHAR', 'whole': 'INTEGER', 'open': 'BOOLEAN'}})) TO '{}' (FORMAT parquet, GEOPARQUET_VERSION '{version}')",
            quoted(csv),
            quoted(to)
        )
    };
    duckdb_runs(&jobs.iter().map(write).collect::<Vec<_>>());
}

/// All DuckDB reads of each file: its columns' types, rows in order, metadata, and what each column
/// says of its values, which a reader skips rows by.
fn duckdb_reads(files: &[PathBuf]) -> Vec<Json> {
    let sql = |file: &PathBuf| {
        let file = quoted(file);
        [
            format!("SELECT column_name, column_type FROM (DESCRIBE FROM '{file}')"),
            format!("FROM '{file}'"),
            format!("SELECT decode(key) AS key, decode(value) AS value FROM parquet_kv_metadata('{file}')"),
            // The least and greatest of a shape's bytes, which DuckDB doesn't write, say nothing of it.
            format!(
                "SELECT row_group_id, path_in_schema, type, compression, num_values, stats_null_count, geo_bbox, geo_types, \
                 CASE WHEN path_in_schema <> 'geometry' THEN [stats_min_value, stats_max_value] END AS range FROM parquet_metadata('{file}')"
            ),
        ]
    };
    let read = duckdb_runs(&files.iter().flat_map(sql).collect::<Vec<_>>());
    let mut tables: Vec<Json> = serde_json::Deserializer::from_str(&read).into_iter().map(|t| t.unwrap()).collect();
    assert_eq!(tables.len(), 4 * files.len());
    for table in tables.iter_mut().skip(2).step_by(4) {
        let mut geo: Json = serde_json::from_str(table[0]["value"].as_str().unwrap()).unwrap();
        // In any order.
        let types = geo["columns"]["geometry"]["geometry_types"].as_array_mut().unwrap();
        types.sort_unstable_by_key(Json::to_string);
        table[0]["value"] = geo;
    }
    tables.chunks(4).map(|t| Json::Array(t.to_vec())).collect()
}

/// Each place `got` and `expected` differ.
fn differences(at: &str, got: &Json, expected: &Json, wrong: &mut Vec<String>) {
    match (got, expected) {
        (Json::Object(a), Json::Object(b)) if a.keys().eq(b.keys()) => {
            a.iter().for_each(|(k, v)| differences(&format!("{at}.{k}"), v, &b[k], wrong))
        }
        (Json::Array(a), Json::Array(b)) if a.len() == b.len() => {
            a.iter().zip(b).enumerate().for_each(|(i, (a, b))| differences(&format!("{at}[{i}]"), a, b, wrong));
        }
        _ if got != expected => wrong.push(format!("{at} is {got}, not {expected}")),
        _ => {}
    }
}

/// Publishes the edits to `file`, as `write` leaves it from the rows before them, in every kind of
/// shape and system, and gives what `read` finds otherwise than in the file `write` leaves from the
/// rows after them.
fn published(
    file: &str,
    publish: fn(&Dataset, &Path, &Synced) -> Result<Published>,
    write: impl Fn(&[Job]),
    read: fn(&[PathBuf]) -> Vec<Json>,
) -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    let mut jobs = Vec::new();
    for (system, place, heights) in SYSTEMS {
        // Publishing to the other two still refuses heights (#726).
        if heights && !file.ends_with(".geojson") {
            continue;
        }
        for shapes in 0..SHAPES.len() {
            for (when, rows) in [("before", BEFORE), ("after", AFTER)] {
                let dir = dir.path().join(format!("{}{}-{shapes}-{when}", &system[5..], if heights { "-z" } else { "" }));
                std::fs::create_dir(&dir).unwrap();
                let from = dir.join("csv.csv");
                // A record without a shape can't be published to a Shapefile.
                csv(&from, rows, shapes, (place, heights), file.ends_with(".shp"));
                jobs.push((from, dir.join(file), system));
            }
        }
    }
    write(&jobs);
    for pair in jobs.chunks(2) {
        let (path, expected) = (&pair[0].1, &pair[1].1);
        let ((mut ds, _), files) = FileSync::around(path, || crate::io::read_path(path).unwrap()).unwrap();
        let sync = Synced::record(files.unwrap(), &ds).unwrap();
        // The edits, each row keeping its id.
        let edited = crate::io::read_path(expected).unwrap().0;
        let rows = edited.features.iter().zip([1, 2, 4, 5]);
        let rows = rows.map(|(f, id)| Feature { id, ..f.clone() });
        ds.features = rows.collect::<Vec<_>>().into();
        let heights = path.parent().unwrap().display().to_string().contains("-z-");
        assert!(ds.features.rows().all(|r| r.zm().is_some() == (heights && r.has_geometry())), "{}", path.display());
        let said = publish(&ds, path, &sync).unwrap_or_else(|e| panic!("{e}")).notes;
        assert!(said.is_empty(), "{}: {said:?}", path.display());
    }
    let mut wrong = Vec::new();
    let read = read(&jobs.iter().map(|(_, to, _)| to.clone()).collect::<Vec<_>>());
    for ((_, path, _), pair) in jobs.iter().step_by(2).zip(read.chunks(2)) {
        differences(&path.strip_prefix(dir.path()).unwrap().display().to_string(), &pair[0], &pair[1], &mut wrong);
    }
    wrong
}

#[test]
fn gdal_reads_a_published_shapefile_as_the_one_it_would_write() {
    if !gdal::test_runs().unwrap() {
        return;
    }
    let wrong = published("sites.shp", shapefile, gdal_writes, gdal_reads);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn gdal_reads_a_published_geojson_as_the_one_it_would_write() {
    if !gdal::test_runs().unwrap() {
        return;
    }
    let wrong = published("sites.geojson", geojson, gdal_writes, gdal_reads);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn duckdb_reads_a_published_geoparquet_as_the_one_it_would_write() {
    if !duckdb::test_runs().unwrap() {
        return;
    }
    let mut wrong = Vec::new();
    for version in ["V1", "V2"] {
        wrong.extend(published("sites.parquet", geoparquet, |jobs| duckdb_writes(jobs, version), duckdb_reads));
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
