//! Exports read by a program that isn't RustGIS: reading a file back with the reader that goes with
//! its writer can't show a name or a value only RustGIS finds. [`READ_BY`] names every extension
//! RustGIS writes, and [`held`] says what its format, or the program, changes.
use super::*;
use crate::{Coord, Field, FieldType, Geometry};
use serde_json::{Value as Json, json};
use std::process::Command;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Program {
    Gdal,
    /// For GeoParquet, which the packaged GDAL doesn't read.
    DuckDb,
}
use Program::*;

const READ_BY: &[(&str, Program)] = &[
    ("geojson", Gdal),
    ("json", Gdal),
    ("csv", Gdal),
    ("shp", Gdal),
    ("zip", Gdal),
    ("kml", Gdal),
    ("kmz", Gdal),
    ("gpx", Gdal),
    ("gpkg", Gdal),
    ("fgb", Gdal),
    ("xlsx", Gdal),
    ("parquet", DuckDb),
    ("geoparquet", DuckDb),
];

/// A column and its values in the layer's two rows. `name` tells the rows apart.
type Column = (&'static str, FieldType, [Json; 2]);

/// Names other formats and programs change, and values they could mistake for something else.
fn columns() -> Vec<Column> {
    use FieldType::*;
    vec![
        ("name", Text, [json!("N1"), json!("N2")]),
        ("description", Text, [json!("D1"), json!("<b>&amp;</b>")]),
        ("id", Text, [json!("x1"), json!("x2")]),
        ("two words", Text, [json!("a b"), json!("c d")]),
        ("dotted.name", Text, [json!("d1"), json!(null)]),
        ("Shape.STArea()", Text, [json!("5 ha"), json!("6 ha")]),
        ("Größe", Text, [json!("Zürich"), json!("東京")]),
        ("1st", Text, [json!("n1"), json!("n2")]),
        ("long_name_first", Text, [json!("l1"), json!("l2")]),
        ("long_name_second", Text, [json!("m1"), json!("m2")]),
        ("digits", Text, [json!("007"), json!("1e3")]),
        ("quoted", Text, [json!("say \"hi\", 'you'"), json!("one\ntwo")]),
        ("padded", Text, [json!(" both "), json!("")]),
        ("whole", Integer, [json!(42), json!(-7)]),
        ("big", Integer, [json!(9007199254740993i64), json!(-9007199254740993i64)]),
        ("ratio", Double, [json!(0.1), json!(-1234567.891)]),
        ("open", Boolean, [json!(true), json!(false)]),
        ("unsure", Boolean, [json!(null), json!(true)]),
        ("day", Date, [json!("2026-02-28"), json!("1969-12-31")]),
        ("seen", DateTime, [json!("2026-02-28T13:45:06"), json!("1969-12-31T23:59:59")]),
        ("never", Text, [json!(null), json!(null)]),
        ("later", Text, [json!(null), json!("late")]),
    ]
}

const PLACES: [[f64; 2]; 2] = [[8.5, 47.25], [-9.5, -48.25]];

fn layer() -> Dataset {
    let columns = columns();
    let fields = columns.iter().map(|(name, ty, _)| Field::new(*name, *ty)).collect();
    let mut ds = Dataset::new("places", GeometryType::Point, fields);
    for (row, [x, y]) in PLACES.into_iter().enumerate() {
        let value = |(_, ty, values): &Column| match (&values[row], ty) {
            (Json::Null, _) => Value::Null,
            (Json::Bool(b), _) => Value::Bool(*b),
            (Json::String(s), FieldType::Date) => Value::Date(crate::Date::parse(s).unwrap()),
            (Json::String(s), FieldType::DateTime) => Value::DateTime(crate::DateTime::parse(s).unwrap()),
            (Json::String(s), _) => Value::Text(s.clone()),
            (n, FieldType::Integer) => Value::Int(n.as_i64().unwrap()),
            (n, _) => Value::Float(n.as_f64().unwrap()),
        };
        ds.push_next(Some(Geometry::Point(Coord::new(x, y))), columns.iter().map(value).collect());
    }
    ds
}

/// The name and value a column and value of the layer have once read: what the format can't hold,
/// which the export or the guide says, and what the program reading it changes itself. `None` for a
/// column the format has no place for.
fn held(ext: &str, name: &str, value: &Json) -> Option<(String, Json)> {
    let text = || match value {
        Json::Null | Json::String(_) => value.clone(),
        Json::Bool(b) => json!(if *b { "True" } else { "False" }),
        other => json!(other.to_string()),
    };
    Some(match ext {
        // Every value is text, and an empty one is nothing.
        "csv" => (name.into(), if value.is_null() { json!("") } else { text() }),
        // dBase: names of 10 bytes, whole numbers of 15 digits, and text without spaces at its end
        // (GDAL also leaves out those at its start, which the file holds).
        "shp" | "zip" => {
            let short = match name {
                "description" => "descriptio",
                "dotted.name" => "dotted.nam",
                "Shape.STArea()" => "Shape.STAr",
                "long_name_first" => "long_name_",
                "long_name_second" => "long_nam_1",
                same => same,
            };
            let value = match value.as_str().map(str::trim) {
                _ if name == "big" => Json::Null,
                Some("") => Json::Null,
                Some(s) => json!(s),
                None => value.clone(),
            };
            (short.into(), value)
        }
        // Every value is text. GDAL calls a placemark's name `Name`, and writes `_` for each byte of a
        // name that isn't an ASCII letter or digit.
        "kml" | "kmz" if name == "name" => ("Name".into(), text()),
        "kml" | "kmz" => (name.bytes().map(|b| if b.is_ascii_alphanumeric() { b as char } else { '_' }).collect(), text()),
        "gpx" if name != "name" => return None,
        // It has no type for a day, only for a moment.
        "fgb" if name == "day" => (name.into(), json!(format!("{}T00:00:00", value.as_str().unwrap()))),
        // Whole numbers over 15 digits are text, and GDAL leaves an empty text cell unset.
        "xlsx" => match value {
            Json::Number(n) if n.as_i64().is_some_and(|i| i.unsigned_abs() > 999_999_999_999_999) => (name.into(), json!(n.to_string())),
            Json::String(s) if s.is_empty() => (name.into(), Json::Null),
            _ => (name.into(), value.clone()),
        },
        _ => (name.into(), value.clone()),
    })
}

/// Systems a file can name, where shapes go in each, and that place in the system as PROJ gives it:
/// metres; metres with the northing first in EPSG's definition; feet; and the web maps'.
const SYSTEMS: [(Crs, [f64; 2], [f64; 2]); 4] = [
    (Crs::Epsg(32632), [8.5, 47.25], [462164.9226, 5233067.541]),
    (Crs::Epsg(3035), [8.5, 47.25], [4207370.7557, 2682974.3466]),
    (Crs::Epsg(2263), [-74.5, 40.25], [844674.5534, 30758.3565]),
    (Crs::WebMercator, [8.5, 47.25], [946215.6717, 5982976.333]),
];

/// Layers of two shapes each, `N1` and `N2`, from the place `at`: shapes of several parts, with holes,
/// and with a part inside a hole.
fn shapes([x, y]: [f64; 2]) -> [(GeometryType, [Geometry; 2]); 3] {
    let path = |of: &[[f64; 2]]| of.iter().map(|[dx, dy]| Coord::new(x + dx, y + dy)).collect::<Vec<_>>();
    let square = |dx: f64, dy: f64, side: f64| path(&[[dx, dy], [dx + side, dy], [dx + side, dy + side], [dx, dy + side], [dx, dy]]);
    let hole = |dx: f64, dy: f64, side: f64| square(dx, dy, side).into_iter().rev().collect::<Vec<_>>();
    [
        (GeometryType::Point, [Geometry::MultiPoint(path(&[[0.0, 0.0], [1.0, 1.0]])), Geometry::Point(Coord::new(x + 2.0, y))]),
        (
            GeometryType::Polyline,
            [
                Geometry::Line(vec![path(&[[0.0, 0.0], [0.5, 0.25], [1.0, 0.0]])]),
                Geometry::Line(vec![path(&[[0.0, 1.0], [0.5, 1.25]]), path(&[[1.0, 1.0], [1.5, 1.5], [1.0, 2.0]])]),
            ],
        ),
        (
            GeometryType::Polygon,
            [
                Geometry::Polygon(vec![vec![square(0.0, 0.0, 1.0), hole(0.25, 0.25, 0.25), hole(0.625, 0.25, 0.25)]]),
                Geometry::Polygon(vec![
                    vec![square(2.0, 0.0, 1.0), hole(2.25, 0.25, 0.5)],
                    vec![square(2.375, 0.375, 0.25)],
                    vec![square(4.0, 0.0, 1.0)],
                ]),
            ],
        ),
    ]
}

/// What a shape is, and its parts in millionths of a degree, as polygons of rings, whatever a
/// program wraps them in. A ring starts anywhere and goes either way round, so each is put in one
/// order.
type Parts = (GeometryType, Vec<Vec<Vec<[i64; 2]>>>);

fn parts(kind: GeometryType, polygons: Vec<Vec<Vec<Coord>>>) -> Parts {
    let ring = |ring: Vec<Coord>| {
        let mut ring: Vec<_> = ring.iter().map(|c| [c.x, c.y].map(|v| (v * 1e6).round() as i64)).collect();
        if ring.len() > 3 && ring.first() == ring.last() {
            ring.pop();
            let first = (0..ring.len()).min_by_key(|&i| ring[i]).unwrap();
            ring.rotate_left(first);
            if ring[1] > ring[ring.len() - 1] {
                ring[1..].reverse();
            }
        }
        ring
    };
    (kind, polygons.into_iter().map(|rings| rings.into_iter().map(ring).collect()).collect())
}

/// The parts of a layer's shape a format holds, or `None` where it has no place for the shape, which
/// the export says.
fn held_shape(ext: &str, shape: &Geometry) -> Option<Parts> {
    use GeometryType::{Point, Polygon, Polyline};
    let (kind, polygons) = match (ext, shape) {
        // Only points have a place in a CSV.
        ("csv", _) => return None,
        // A sheet holds attributes only.
        ("xlsx", _) => return None,
        // A polygon's outlines are a track, without its holes.
        ("gpx", Geometry::Polygon(polygons)) => (Polyline, vec![polygons.iter().map(|rings| rings[0].clone()).collect()]),
        (_, Geometry::Point(c)) => (Point, vec![vec![vec![*c]]]),
        (_, Geometry::MultiPoint(points)) => (Point, vec![vec![points.clone()]]),
        (_, Geometry::Line(lines)) => (Polyline, vec![lines.clone()]),
        (_, Geometry::Polygon(polygons)) => (Polygon, polygons.clone()),
    };
    Some(parts(kind, polygons))
}

/// The parts of a shape read as GeoJSON.
fn read_parts(shape: &Json) -> Option<Parts> {
    let mut nested = shape["coordinates"].clone();
    let (kind, lists) = match shape["type"].as_str()? {
        "Point" => (GeometryType::Point, 3),
        "MultiPoint" => (GeometryType::Point, 2),
        "LineString" => (GeometryType::Polyline, 2),
        "MultiLineString" => (GeometryType::Polyline, 1),
        "Polygon" => (GeometryType::Polygon, 1),
        "MultiPolygon" => (GeometryType::Polygon, 0),
        _ => return None,
    };
    for _ in 0..lists {
        nested = json!([nested]);
    }
    let polygons: Vec<Vec<Vec<[f64; 2]>>> = serde_json::from_value(nested).ok()?;
    let coords = |ring: Vec<[f64; 2]>| ring.into_iter().map(|[x, y]| Coord::new(x, y)).collect();
    Some(parts(kind, polygons.into_iter().map(|rings| rings.into_iter().map(coords).collect()).collect()))
}

/// The GeoJSON of a shape DuckDB gives as text in `crs`, in longitude/latitude.
fn from_wkt(wkt: &str, crs: Crs) -> Json {
    let (kind, rest) = wkt.split_once(' ').unwrap();
    let place = |pair: &str| {
        let bare = pair.trim_matches(['(', ')', ' ']);
        let (x, y) = bare.split_once(' ').unwrap();
        let at = crs.transformer().unwrap().to_lonlat(Coord::new(x.parse().unwrap(), y.parse().unwrap())).unwrap();
        pair.trim_start().replace(bare, &format!("[{},{}]", at.x, at.y)).replace('(', "[").replace(')', "]")
    };
    let lists: Json = serde_json::from_str(&rest.split(',').map(place).collect::<Vec<_>>().join(",")).unwrap();
    let kind = ["Point", "MultiPoint", "LineString", "MultiLineString", "Polygon", "MultiPolygon"]
        .into_iter()
        .find(|k| k.eq_ignore_ascii_case(kind));
    json!({"type": kind, "coordinates": if kind == Some("Point") { &lists[0] } else { &lists }})
}

/// The column that tells rows apart, as `ext` holds it.
fn name_key(ext: &str) -> String {
    held(ext, "name", &json!("")).unwrap().0
}

/// The columns and rows (values by column, and the shape as GeoJSON in longitude/latitude) `program`
/// reads from `path`, which must say it is in `crs`.
fn read(program: Program, path: &Path, crs: Crs) -> (Vec<String>, Vec<(Json, Json)>) {
    let run = |command: &mut Command| -> Json {
        let out = command.output().unwrap();
        assert!(out.status.success(), "{}: {}", path.display(), String::from_utf8_lossy(&out.stderr));
        serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    };
    let names = |of: &Json| of.as_object().unwrap().keys().cloned().collect();
    match program {
        Gdal => {
            let zip = path.extension().is_some_and(|e| e == "zip");
            let path = if zip { format!("/vsizip/{}", path.display()) } else { path.display().to_string() };
            let gdal = |name: &str| Command::new(crate::source::gdal::program(name).unwrap());
            let rows = |features: &Json| -> Vec<_> {
                features.as_array().unwrap().iter().map(|f| (f["properties"].clone(), f["geometry"].clone())).collect()
            };
            if crs != Crs::LonLat {
                // GDAL takes the shapes out of the system the file names, and fails when it names none.
                let read = run(gdal("ogr2ogr").args(["-f", "GeoJSON", "-t_srs", "EPSG:4326", "/vsistdout/", &path]));
                return (names(&read["features"][0]["properties"]), rows(&read["features"]));
            }
            // A sheet's first row names its columns; GDAL takes a row of text for a record otherwise.
            let read = run(gdal("ogrinfo").args(["--config", "OGR_XLSX_HEADERS", "FORCE", "-json", "-features", "-ro", &path]));
            // A GPX has a layer for each of its kinds, and all but one are empty or that one's points.
            let layer = read["layers"].as_array().unwrap().iter().find(|l| l["featureCount"] != 0).unwrap();
            let columns = layer["fields"].as_array().unwrap().iter().map(|f| f["name"].as_str().unwrap().to_string()).collect();
            (columns, rows(&layer["features"]))
        }
        DuckDb => {
            let file = path.display().to_string().replace('\'', "''");
            let sql = format!("SELECT *, typeof(geometry) AS geometry_type FROM read_parquet('{file}')");
            let read = run(Command::new(crate::source::duckdb::program().unwrap()).args(["-json", "-c", &sql]));
            let rows = read.as_array().unwrap();
            let named = rows[0]["geometry_type"].as_str().unwrap();
            let system = match crs {
                Crs::LonLat => "OGC:CRS84".to_string(),
                // The definition written out, with its code.
                _ => format!("\"id\":{{\"authority\":\"EPSG\",\"code\":{}}}", crs.epsg()),
            };
            assert!(named.contains(&system), "{}: {named}", path.display());
            let shape = |row: &Json| {
                let wkt = row["geometry"].as_str().unwrap();
                // Readers skip rows by their box, so it must fit the shape.
                let numbers: Vec<f64> = wkt.split(['(', ')', ',', ' ']).filter_map(|n| n.parse().ok()).collect();
                let along = |axis| numbers.iter().skip(axis).step_by(2).copied();
                let [no_min, no_max] = [f64::INFINITY, f64::NEG_INFINITY];
                let (xmin, ymin) = (along(0).fold(no_min, f64::min), along(1).fold(no_min, f64::min));
                let (xmax, ymax) = (along(0).fold(no_max, f64::max), along(1).fold(no_max, f64::max));
                let bbox = json!({"xmin": xmin, "ymin": ymin, "xmax": xmax, "ymax": ymax});
                assert_eq!(row["bbox"], bbox, "{}: the box of {wkt}", path.display());
                from_wkt(wkt, crs)
            };
            (names(&rows[0]), rows.iter().map(|row| (row.clone(), shape(row))).collect())
        }
    }
}

/// Writes `ds` in the format `ext`, whole and in chunks, in a new folder of `dir`.
fn export(ds: &Dataset, ext: &str, crs: Crs, dir: &Path) -> Vec<std::path::PathBuf> {
    let dir = tempfile::tempdir_in(dir).unwrap().keep();
    let whole = dir.join(format!("whole.{ext}"));
    crate::io::write_path_in(ds, &whole, crs).unwrap();
    let mut files = vec![whole];
    if streams(ext) {
        let chunks = dir.join(format!("chunks.{ext}"));
        write_chunks_in(&DatasetChunkSource::new(ds), ds, &chunks, crs, 1).unwrap();
        files.push(chunks);
    }
    files
}

fn read_by(program: Program) -> impl Iterator<Item = &'static str> {
    READ_BY.iter().filter(move |(_, by)| *by == program).map(|(ext, _)| *ext)
}

/// Exports lines, polygons and multipoints in each format `program` reads, and polygons in each of
/// [`SYSTEMS`] where the format names one, and gives the shapes that aren't where they were.
fn moved(program: Program) -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    let mut wrong = Vec::new();
    // `from_wkt` converts with the writer's own transformer: check that against PROJ.
    for (crs, [lon, lat], [x, y]) in SYSTEMS {
        let at = crs.transformer().unwrap().from_lonlat(Coord::new(lon, lat)).unwrap();
        if (at.x - x).abs() > 0.001 || (at.y - y).abs() > 0.001 {
            wrong.push(format!("{crs:?} puts {lon}, {lat} at {at:?}"));
        }
    }
    for ext in read_by(program) {
        let names_system = crate::formats::by_extension(ext).and_then(|f| f.write.as_ref()).unwrap().crs.records_system();
        let lonlat = shapes([8.5, 47.25]).map(|layer| (Crs::LonLat, layer));
        let projected = SYSTEMS.into_iter().filter(|_| names_system).map(|(crs, at, _)| {
            let [_, _, polygons] = shapes(at);
            (crs, polygons)
        });
        for (crs, (kind, shapes)) in lonlat.into_iter().chain(projected) {
            let mut ds = Dataset::new("shapes", kind, vec![Field::new("name", FieldType::Text)]);
            for (shape, name) in shapes.iter().zip(["N1", "N2"]) {
                ds.push_next(Some(shape.clone()), vec![Value::Text(name.into())]);
            }
            for file in export(&ds, ext, crs, dir.path()) {
                let (_, rows) = read(program, &file, crs);
                // Each point of a multipoint is a waypoint of its own in a GPX.
                let expected = if ext == "gpx" && kind == GeometryType::Point { 3 } else { 2 };
                if rows.len() != expected {
                    wrong.push(format!("{ext}, {kind:?} in {crs:?}: {} rows", rows.len()));
                }
                let key = name_key(ext);
                for (shape, name) in shapes.iter().zip(["N1", "N2"]) {
                    let Some(expected) = held_shape(ext, shape) else { continue };
                    let got: Vec<_> = rows.iter().filter(|(values, _)| values[&key] == name).map(|(_, shape)| shape).collect();
                    let read = got.iter().map(|shape| read_parts(shape)).reduce(|all, next| {
                        let (mut all, next) = (all?, next?);
                        all.1[0][0].extend(&next.1[0][0]);
                        (all.0 == next.0).then_some(all)
                    });
                    if read.flatten() != Some(expected) {
                        let file = file.file_name().unwrap().to_string_lossy();
                        wrong.push(format!("{file}, {kind:?} in {crs:?}: {name} is {got:?}, not {shape:?}"));
                    }
                }
            }
        }
    }
    wrong
}

/// Exports the layer in each format `program` reads, whole and in chunks, and gives what it finds
/// missing or changed besides what [`held`] allows.
fn differences(program: Program) -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    let (ds, columns) = (layer(), columns());
    let mut wrong = Vec::new();
    for ext in read_by(program) {
        for file in export(&ds, ext, Crs::LonLat, dir.path()) {
            let said = file.file_name().unwrap().to_string_lossy().into_owned();
            let (found, rows) = read(program, &file, Crs::LonLat);
            if rows.len() != PLACES.len() {
                wrong.push(format!("{said}: {} rows", rows.len()));
            }
            let key = name_key(ext);
            for (at, [x, y]) in PLACES.into_iter().enumerate() {
                let row = json!(format!("N{}", at + 1));
                let Some((values, shape)) = rows.iter().find(|(values, _)| values[&key] == row) else {
                    wrong.push(format!("{said}: no row {row}"));
                    continue;
                };
                // GDAL gives a CSV's place as the two columns it is written in.
                let column = |name: &str| -> Option<f64> { values[name].as_str()?.parse().ok() };
                let place = if ext == "csv" { json!([column("longitude"), column("latitude")]) } else { shape["coordinates"].clone() };
                if ext != "xlsx" && place != json!([x, y]) && place != json!([[x, y]]) {
                    wrong.push(format!("{said}: {row} is at {place}"));
                }
                for (name, ty, layer) in &columns {
                    let Some((name, expected)) = held(ext, name, &layer[at]) else { continue };
                    if !found.contains(&name) {
                        wrong.push(format!("{said}: no column '{name}'"));
                        continue;
                    }
                    // Each program writes dates its own way: compare their digits.
                    let same = |v: &Json| match (ty, v) {
                        (FieldType::Date | FieldType::DateTime, Json::String(s)) => {
                            json!(s.chars().filter(char::is_ascii_digit).take(14).collect::<String>())
                        }
                        _ => v.clone(),
                    };
                    let got = same(&values[&name]);
                    if got != same(&expected) {
                        wrong.push(format!("{said}: '{name}' of {row} is {got}, not {expected}"));
                    }
                }
            }
        }
    }
    wrong
}

#[test]
fn every_format_written_is_read_by_another_program() {
    let written = crate::formats::FORMATS.iter().filter(|f| f.write.is_some()).flat_map(|f| f.extensions);
    let unread: Vec<_> = written.filter(|ext| !READ_BY.iter().any(|(e, _)| e == *ext)).collect();
    assert!(unread.is_empty(), "add {unread:?} to READ_BY, with what the format can't hold in `held`");
}

#[test]
fn gdal_reads_every_column_and_value_of_our_exports() {
    if !crate::source::gdal::test_runs().unwrap() {
        return;
    }
    let wrong = differences(Gdal);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn duckdb_reads_every_column_and_value_of_our_exports() {
    if !crate::source::duckdb::test_runs().unwrap() {
        return;
    }
    let wrong = differences(DuckDb);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn gdal_reads_every_shape_of_our_exports_in_place() {
    if !crate::source::gdal::test_runs().unwrap() {
        return;
    }
    let wrong = moved(Gdal);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn duckdb_reads_every_shape_of_our_exports_in_place() {
    if !crate::source::duckdb::test_runs().unwrap() {
        return;
    }
    let wrong = moved(DuckDb);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// GDAL takes a table's whole-number `fid` field as its key, with each row's value; one that can't be
/// the key is a field beside the new one (#6293).
#[test]
fn gdal_reads_the_key_of_our_geopackage_tables() {
    if !crate::source::gdal::test_runs().unwrap() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    for (keys, key, fields) in [([9, -2], "fid", vec!["name"]), ([7, 7], "fid_1", vec!["name", "fid"])] {
        let mut ds =
            Dataset::new("owners", GeometryType::None, vec![Field::new("name", FieldType::Text), Field::new("fid", FieldType::Integer)]);
        for (name, fid) in ["Ann", "Bo"].into_iter().zip(keys) {
            ds.push_next(None, vec![Value::Text(name.into()), Value::Int(fid)]);
        }
        let path = dir.path().join(format!("{key}.gpkg"));
        crate::io::write_path(&ds, &path).unwrap();
        let out =
            Command::new(crate::source::gdal::program("ogrinfo").unwrap()).args(["-json", "-features", "-ro"]).arg(&path).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let read: Json = serde_json::from_slice(&out.stdout).unwrap();
        let layer = &read["layers"][0];
        assert_eq!(layer["fidColumnName"], key);
        assert_eq!(layer["fields"].as_array().unwrap().iter().map(|f| f["name"].as_str().unwrap()).collect::<Vec<_>>(), fields);
        let mut rows: Vec<_> = layer["features"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| {
                let fid = if key == "fid" { &f["fid"] } else { &f["properties"]["fid"] };
                (f["properties"]["name"].as_str().unwrap().to_string(), fid.as_i64().unwrap())
            })
            .collect();
        rows.sort();
        assert_eq!(rows, [("Ann".to_string(), keys[0]), ("Bo".to_string(), keys[1])]);
    }
}

/// GDAL finds each height of a GeoJSON at its own vertex: of several parts, of a hole, of 0 and of
/// vertices at one place. A vertex without a height is written with two numbers and keeps its
/// place; GDAL has no way to say one of a line's heights is missing, and reads 0 there.
#[test]
fn gdal_reads_the_heights_of_our_geojson() {
    if !crate::source::gdal::test_runs().unwrap() {
        return;
    }
    let c = Coord::new;
    let square = |at: f64, side: f64| vec![c(at, at), c(at + side, at), c(at + side, at + side), c(at, at)];
    let lines = Geometry::Line(vec![vec![c(1.0, 1.0), c(1.0, 1.0)], vec![c(2.0, 2.0), c(3.0, 2.0), c(4.0, 2.0)]]);
    let areas = Geometry::Polygon(vec![vec![square(0.0, 9.0), square(4.0, 1.0)], vec![square(20.0, 5.0)]]);
    let layers = [
        (GeometryType::Point, Geometry::Point(c(1.0, 2.0)), vec![-7.5]),
        (GeometryType::Polyline, lines.clone(), vec![0.0, 12.5, 3.0, 4.0, 5.0]),
        (GeometryType::Polyline, lines, vec![0.0, 12.5, 3.0, f64::NAN, 5.0]),
        (GeometryType::Polygon, areas, (0..12).map(f64::from).collect()),
    ];
    let dir = tempfile::tempdir().unwrap();
    for (kind, geometry, heights) in layers {
        let mut places = Vec::new();
        geometry.for_each_coord(|c| places.push([c.x, c.y]));
        let expected: Vec<_> = places.iter().zip(&heights).map(|([x, y], z)| [*x, *y, if z.is_nan() { 0.0 } else { *z }]).collect();
        let mut ds = Dataset::new("heights", kind, vec![]);
        ds.push_next(Some(geometry.clone()), vec![]);
        let shape = crate::Shape::with_zm(geometry, crate::Zm::new(Some(heights), None).unwrap()).unwrap();
        ds.features.set_shape(0, Some(shape), &mut crate::ZmDrops::default());
        for ext in ["geojson", "json"] {
            for file in export(&ds, ext, Crs::LonLat, dir.path()) {
                let ogr2ogr = crate::source::gdal::program("ogr2ogr").unwrap();
                let out = Command::new(ogr2ogr).args(["-f", "CSV", "-lco", "GEOMETRY=AS_WKT", "/vsistdout/"]).arg(&file).output().unwrap();
                let text = String::from_utf8_lossy(&out.stdout);
                assert!(out.status.success(), "{}: {}", file.display(), String::from_utf8_lossy(&out.stderr));
                assert!(text.contains(" Z ("), "{}: {text}", file.display());
                let numbers: Vec<f64> = text.split(['(', ')', ',', ' ', '"', '\n']).filter_map(|n| n.parse().ok()).collect();
                assert_eq!(numbers.as_chunks::<3>().0, expected, "{}: {text}", file.display());
            }
        }
    }
}

/// Heights written to a GeoParquet, and measures to one of 2.0, are what DuckDB reads, and what DuckDB
/// writes of them we read back the same.
#[test]
fn duckdb_reads_and_writes_the_heights_of_our_geoparquet() {
    use crate::source::parquet::{GeoParquetVersion, ParquetLayout};
    if !crate::source::duckdb::test_runs().unwrap() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut ds = Dataset::new("points", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
    let point = |x: f64| Geometry::Point(Coord::new(x, 1.0));
    ds.push_next(Some(point(5.0)), vec![Value::Text("flat".into())]);
    ds.push_next(Some(point(1.0)), vec![Value::Text("raised".into())]);
    let zm = crate::Zm::new(Some(vec![-7.5]), Some(vec![20.0])).unwrap();
    let heights = crate::Zm::new(Some(vec![-7.5]), None).unwrap();
    ds.features.set_shape(1, Some(crate::Shape::with_zm(point(1.0), zm.clone()).unwrap()), &mut crate::ZmDrops::default());
    let run = |sql: String| {
        let out = Command::new(crate::source::duckdb::program().unwrap()).args(["-json", "-c", &format!("LOAD spatial; {sql}")]).output();
        let out = out.unwrap();
        assert!(out.status.success(), "{sql}: {}", String::from_utf8_lossy(&out.stderr));
        out.stdout
    };
    for (version, holds, m) in [(GeoParquetVersion::V1_1, heights, Json::Null), (GeoParquetVersion::V2_0, zm, json!(20.0))] {
        let layout = ParquetLayout { version, spatial_order: Some(false), ..Default::default() };
        let (ours, theirs) = (dir.path().join("ours.parquet"), dir.path().join("theirs.parquet"));
        crate::io::write_path_placed(&ds, &ours, Crs::LonLat, &GpkgTable::default(), layout).unwrap();
        let from = ours.display().to_string().replace('\'', "''");
        let to = theirs.display().to_string().replace('\'', "''");
        let read = run(format!("SELECT name, ST_X(geometry) AS x, ST_Z(geometry) AS z, ST_M(geometry) AS m FROM read_parquet('{from}')"));
        let read: Json = serde_json::from_slice(&read).unwrap();
        assert_eq!(read[0], json!({"name": "flat", "x": 5.0, "z": null, "m": null}), "{version:?}");
        assert_eq!(read[1], json!({"name": "raised", "x": 1.0, "z": -7.5, "m": m}), "{version:?}");
        run(format!("COPY (SELECT name, geometry FROM read_parquet('{from}')) TO '{to}' (FORMAT parquet)"));
        let (back, _) = crate::io::read_path(&theirs).unwrap();
        assert_eq!(
            back.features.rows().map(|r| r.zm().map(std::borrow::Cow::into_owned)).collect::<Vec<_>>(),
            [None, Some(holds)],
            "{version:?}"
        );
        std::fs::remove_file(theirs).unwrap();
    }
}

/// Heights and measures written by us are what GDAL reads, a feature without any keeps its place, and
/// what GDAL writes of them we read back the same.
#[test]
fn gdal_reads_and_writes_the_heights_and_measures_of_our_exports() {
    if !crate::source::gdal::test_runs().unwrap() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut ds = Dataset::new("lines", GeometryType::Polyline, vec![Field::new("name", FieldType::Text)]);
    let line = |x: f64| Geometry::Line(vec![vec![Coord::new(x, 1.0), Coord::new(x + 1.0, 2.0)]]);
    ds.push_next(Some(line(5.0)), vec![Value::Text("flat".into())]);
    ds.push_next(Some(line(1.0)), vec![Value::Text("raised".into())]);
    let zm = crate::Zm::new(Some(vec![0.0, -7.5]), Some(vec![10.0, 20.0])).unwrap();
    ds.features.set_shape(1, Some(crate::Shape::with_zm(line(1.0), zm.clone()).unwrap()), &mut crate::ZmDrops::default());
    let ogr2ogr = |args: &[&str]| {
        let out = Command::new(crate::source::gdal::program("ogr2ogr").unwrap()).args(args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    };
    for ext in ["gpkg", "fgb", "shp"] {
        for file in export(&ds, ext, Crs::LonLat, dir.path()) {
            let path = file.display().to_string();
            // By default GDAL takes a Shapefile's measures only when its first shape has one.
            let all: &[&str] = if ext == "shp" { &["-oo", "ADJUST_GEOM_TYPE=ALL_SHAPES"] } else { &[] };
            let text = ogr2ogr(&[&["-f", "CSV", "/vsistdout/", &path, "-lco", "GEOMETRY=AS_WKT"], all].concat());
            assert!(text.contains(" ZM (") && text.contains("(1 1 0 10,2 2 -7.5 20)"), "{path}: {text}");
            // A file of one shape of coordinate says what a row lacks as missing, not as 0.
            match ext {
                "gpkg" => assert!(text.contains("LINESTRING ((5 1,6 2))"), "{path}: {text}"),
                "fgb" => assert!(text.contains("LINESTRING ZM ((5 1 nan nan,6 2 nan nan))"), "{path}: {text}"),
                _ => assert!(text.contains("5 1 nan") && text.contains("6 2 nan"), "{path}: {text}"),
            }
            for back in ["gpkg", "fgb", "shp"] {
                let theirs = file.with_extension(format!("theirs.{back}"));
                let _ = std::fs::remove_file(&theirs);
                // A FlatGeobuf file has one shape of coordinate, so GDAL is told which.
                // Nor does GDAL (3.12) write a Shapefile of a height that is missing, which a file with
                // one shape for all gives the feature without any.
                let how: &[&str] = match back {
                    "fgb" => &["-dim", "XYZM"],
                    "shp" => &["-where", "name = 'raised'"],
                    _ => &[],
                };
                ogr2ogr(&[&[theirs.display().to_string().as_str(), &path], how, all].concat());
                let (read, _) = crate::io::read_path(&theirs).unwrap();
                let found = read.features.rows().find(|r| r.value(0).to_value() == Value::Text("raised".into())).unwrap();
                assert_eq!(found.zm().as_deref(), Some(&zm), "{}", theirs.display());
            }
        }
    }
}

/// A point with a height in the vertical system `vertical`, held in longitude/latitude.
fn raised(vertical: Option<u32>) -> Dataset {
    let at = Geometry::Point(Coord::new(5.387, 52.155));
    let mut ds = Dataset::new("raised", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
    ds.push_next(Some(at.clone()), vec![Value::Text("N1".into())]);
    let shape = crate::Shape::with_zm(at, crate::Zm::new(Some(vec![7.5]), None).unwrap()).unwrap();
    ds.features.set_shape(0, Some(shape), &mut crate::ZmDrops::default());
    ds.crs_block = vertical.map(|code| crate::crs_block::CrsBlock::of_epsg(code).unwrap());
    ds
}

/// The systems heights are written in: the vertical one, the horizontal one exported to, and EPSG's
/// compound code for the two, when it has one.
const VERTICAL: [(u32, Crs, Option<u16>); 5] = [
    (5709, Crs::Epsg(28992), Some(7415)),
    (3855, Crs::LonLat, Some(9518)),
    (5709, Crs::LonLat, None),
    // In feet.
    (6360, Crs::Epsg(26915), None),
    (5703, Crs::WebMercator, None),
];

/// A layer's heights are written with their vertical system, whole, in chunks and into a GeoPackage
/// there is, by EPSG's compound code when it has one, and read back in it at the same place (#726).
/// Nothing is said, as nothing is lost.
#[test]
fn an_export_is_read_back_in_the_vertical_system_of_its_heights() {
    use crate::source::parquet::{GeoParquetVersion, ParquetLayout};
    let dir = tempfile::tempdir().unwrap();
    for (vertical, crs, code) in VERTICAL {
        let ds = raised(Some(vertical));
        // A datum shift is taken at the height: 0.1 mm at 7.5 m from WGS 84 to RD New (PROJ 9.9.1).
        let mut there = ds.clone();
        there.hold_in(crs).unwrap();
        let Some(&Geometry::Point(at)) = there.features.geometry(0).as_deref() else { panic!("{crs:?}") };
        let mut files: Vec<_> = ["gpkg", "fgb", "parquet"].into_iter().flat_map(|ext| export(&ds, ext, crs, dir.path())).collect();
        let native = dir.path().join(format!("native-{vertical}-{}.parquet", crs.epsg()));
        let layout = ParquetLayout { version: GeoParquetVersion::V2_0, ..Default::default() };
        crate::io::write_path_placed(&ds, &native, crs, &GpkgTable::default(), layout).unwrap();
        files.push(native);
        // Beside a table in the horizontal system alone, twice: the second finds the first's entry.
        let shared = dir.path().join(format!("shared-{vertical}-{}.gpkg", crs.epsg()));
        crate::io::write_path_in(&raised(None), &shared, crs).unwrap();
        for name in ["one", "two"] {
            let table = GpkgTable { mode: crate::io::GpkgMode::AddTable, name: Some(name.into()) };
            let (written, _) = crate::io::write_path_placed(&ds, &shared, crs, &table, ParquetLayout::default()).unwrap();
            let said = written.notes.iter().any(|n| n.loss == Some(crate::loss::LossCode::DroppedVerticalCrs));
            assert!(!said, "{:?}", written.notes);
        }
        let conn = rusqlite::Connection::open(&shared).unwrap();
        let ids: Vec<i64> = ["raised", "one", "two"]
            .map(|t| conn.query_row("SELECT srs_id FROM gpkg_contents WHERE table_name = ?1", [t], |r| r.get(0)).unwrap())
            .into();
        assert!(ids[0] != ids[1] && ids[1] == ids[2], "{ids:?}");
        assert!(code.is_none_or(|code| ids[1] == i64::from(code)), "{ids:?}");
        let tables = ["raised", "one"].map(|t| (shared.clone(), Some(t)));
        for (file, table) in files.into_iter().map(|f| (f, None)).chain(tables) {
            let what = format!("{vertical} {crs:?} {} {table:?}", file.display());
            let src = crate::source::open_path(&file, table).unwrap();
            let (read, _) = crate::source::materialize(src.as_ref()).unwrap();
            let assumed: Vec<_> = src.info().notes.iter().filter(|n| n.loss.is_some()).collect();
            assert!(assumed.is_empty(), "{what}: {assumed:?}");
            let block = read.crs_block.as_ref().unwrap();
            if table == Some("raised") {
                assert!(block.is_unknown(), "{what}: {block:?}");
                continue;
            }
            assert!(block.same_system(ds.crs_block.as_ref().unwrap()), "{what}: {block:?}");
            assert_eq!(read.crs.map_or(4326, |c| c.epsg()), code.unwrap_or(crs.epsg()), "{what}");
            let row = read.features.rows().next().unwrap();
            assert_eq!(row.zm().as_deref().and_then(|zm| zm.z()), Some([7.5].as_slice()), "{what}");
            // As it is held: in the file's system or in degrees.
            let Some(shape) = row.geometry() else { panic!("{what}") };
            let Geometry::Point(p) = &*shape else { panic!("{what}") };
            let (want, by) = if read.held_in == Crs::LonLat { (Coord::new(5.387, 52.155), 1e-9) } else { (at, 1e-6) };
            assert!((p.x - want.x).abs() < by && (p.y - want.y).abs() < by, "{what}: {p:?}, not {want:?} (held in {:?})", read.held_in);
        }
    }
}

/// Heights above the ellipsoid are written above that of the file's datum, whole and in chunks: 600 m
/// above WGS 84's at Bern are 550.377863 m above LV95's (PROJ 9.9.1, `raster::heights`).
#[test]
fn an_export_writes_heights_above_the_files_own_ellipsoid() {
    let dir = tempfile::tempdir().unwrap();
    let mut ds = raised(None);
    let bern = Geometry::Point(Coord::new(7.438_632_495, 46.951_082_877));
    let shape = crate::Shape::with_zm(bern, crate::Zm::new(Some(vec![600.0]), None).unwrap()).unwrap();
    ds.features.set_shape(0, Some(shape), &mut crate::ZmDrops::default());
    ds.crs_block = Some(crate::crs_block::CrsBlock::ellipsoidal());
    let mut files: Vec<_> = ["gpkg", "fgb", "parquet"].into_iter().flat_map(|ext| export(&ds, ext, Crs::Epsg(2056), dir.path())).collect();
    // A Shapefile of lines converts each row as it writes it.
    let ends = Geometry::Line(vec![vec![Coord::new(7.438_632_495, 46.951_082_877), Coord::new(7.439, 46.951)]]);
    let shape = crate::Shape::with_zm(ends.clone(), crate::Zm::new(Some(vec![600.0, 600.0]), None).unwrap()).unwrap();
    let mut lines = Dataset::new("raised", GeometryType::Polyline, vec![Field::new("name", FieldType::Text)]);
    lines.crs_block.clone_from(&ds.crs_block);
    lines.push_next(Some(ends), vec![Value::Text("N1".into())]);
    lines.features.set_shape(0, Some(shape), &mut crate::ZmDrops::default());
    let shp = dir.path().join("lines.shp");
    crate::io::write_path_in(&lines, &shp, Crs::Epsg(2056)).unwrap();
    files.push(shp);
    for file in files {
        let src = crate::source::open_path(&file, None).unwrap();
        let (read, _) = crate::source::materialize(src.as_ref()).unwrap();
        let z = read.features.zm(0).as_deref().and_then(crate::Zm::z).unwrap()[0];
        assert!((z - 550.377863).abs() < 1e-5, "{}: {z}", file.display());
        // And as another program reads it.
        let path = file.display().to_string();
        let parquet = path.ends_with(".parquet");
        let text = if parquet && crate::source::duckdb::test_runs().unwrap() {
            let sql = format!("LOAD spatial; SELECT ST_Z(geometry) AS z FROM read_parquet('{}')", path.replace('\'', "''"));
            Command::new(crate::source::duckdb::program().unwrap()).args(["-json", "-c", &sql]).output().unwrap()
        } else if !parquet && crate::source::gdal::test_runs().unwrap() {
            let args = ["-f", "CSV", "/vsistdout/", &path, "-lco", "GEOMETRY=AS_WKT"];
            Command::new(crate::source::gdal::program("ogr2ogr").unwrap()).args(args).output().unwrap()
        } else {
            continue;
        };
        let said = String::from_utf8_lossy(&text.stdout);
        assert!(text.status.success() && said.contains("550.37786"), "{path}: {said} {}", String::from_utf8_lossy(&text.stderr));
    }
}

/// A file in a geographic 3D system (`EPSG:4979`) is read with its heights above the ellipsoid, whole
/// and in place, and they are converted with a datum: 600 m above WGS 84's at Bern are 550.377863 m
/// above LV95's (PROJ 9.9.1, `raster::heights`).
#[test]
fn a_file_in_a_3d_system_is_read_with_heights_above_the_ellipsoid() {
    let dir = tempfile::tempdir().unwrap();
    let mut ds = raised(None);
    let bern = Geometry::Point(Coord::new(7.438_632_495, 46.951_082_877));
    let shape = crate::Shape::with_zm(bern, crate::Zm::new(Some(vec![600.0]), None).unwrap()).unwrap();
    ds.features.set_shape(0, Some(shape), &mut crate::ZmDrops::default());
    let ellipsoidal = Some(crate::crs_block::CrsBlock::ellipsoidal());
    ds.crs_block.clone_from(&ellipsoidal);
    for ext in ["gpkg", "fgb", "parquet", "shp"] {
        let file = dir.path().join(format!("gps.{ext}"));
        crate::io::write_path_in(&ds, &file, Crs::Epsg(4979)).unwrap();
        let src = crate::source::open_path(&file, None).unwrap();
        assert_eq!(src.info().crs_block, ellipsoidal, "{ext}");
        for (mut read, report) in [crate::source::materialize(src.as_ref()).unwrap(), crate::io::read_path(&file).unwrap()] {
            assert!(report.messages.iter().all(|n| n.loss.is_none()), "{ext}: {:?}", report.messages);
            assert_eq!(read.crs_block, ellipsoidal, "{ext}");
            read.hold_in(Crs::Epsg(2056)).unwrap();
            let z = read.features.zm(0).as_deref().and_then(crate::Zm::z).unwrap()[0];
            assert!((z - 550.377863).abs() < 1e-5, "{ext}: {z}");
        }
    }
}

/// Heights in an unknown vertical system, and a layer without one, name none in the file.
#[test]
fn an_export_names_no_vertical_system_it_does_not_know() {
    let dir = tempfile::tempdir().unwrap();
    let mut unknown = raised(None);
    unknown.crs_block = Some(crate::crs_block::CrsBlock::unknown());
    for ds in [unknown, raised(None)] {
        for file in ["gpkg", "fgb", "parquet"].into_iter().flat_map(|ext| export(&ds, ext, Crs::Epsg(28992), dir.path())) {
            let src = crate::source::open_path(&file, None).unwrap();
            assert_eq!(
                (src.info().coordinate_system(), src.info().crs_block.clone()),
                (Some(Crs::Epsg(28992)), None),
                "{}",
                file.display()
            );
        }
    }
}

/// The horizontal system named by the default export notice isn't necessarily the file's whole
/// system: a layer's own vertical system can be written beside it (#6095).
#[test]
fn a_default_export_keeps_the_layers_height_reference_beside_the_projects_horizontal_system() {
    use crate::crs_block::CrsBlock;
    let dir = tempfile::tempdir().unwrap();
    let mut gps = raised(None);
    gps.crs_block = Some(CrsBlock::ellipsoidal());
    for (ds, project, horizontal) in [
        (raised(Some(5703)), 7415, Crs::Epsg(28992)),
        (raised(Some(5709)), 4979, Crs::LonLat),
        (raised(None), 4979, Crs::LonLat),
        (gps, 4979, Crs::Epsg(4979)),
    ] {
        for ext in ["gpkg", "fgb", "parquet"] {
            let (crs, note) = crate::io::default_export_in(&ds, &format!("point.{ext}"), Some(Crs::Epsg(project)));
            if crs != Crs::Epsg(project) {
                assert!(note.unwrap().contains(&format!("x and y written in {}", horizontal.label())));
            }
            for file in export(&ds, ext, crs, dir.path()) {
                let src = crate::source::open_path(&file, None).unwrap();
                let (read, _) = crate::source::materialize(src.as_ref()).unwrap();
                assert_eq!(read.crs.unwrap_or(Crs::LonLat), horizontal, "{}", file.display());
                let expected = ds.crs_block.clone().unwrap_or_else(CrsBlock::unknown);
                assert!(read.crs_block.as_ref().unwrap().same_system(&expected), "{}: {:?}", file.display(), read.crs_block);
                assert_eq!(read.features.zm(0).unwrap().z(), Some([7.5].as_slice()), "{}", file.display());
            }
        }
    }
}

/// GDAL finds the vertical system of our exports' heights beside the horizontal one, and what it
/// writes of them we read in it.
#[test]
fn gdal_reads_and_writes_the_vertical_system_of_our_exports() {
    if !crate::source::gdal::test_runs().unwrap() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    for (vertical, crs, epsg) in VERTICAL {
        let ds = raised(Some(vertical));
        let block = ds.crs_block.as_ref().unwrap();
        for file in ["gpkg", "fgb"].into_iter().flat_map(|ext| export(&ds, ext, crs, dir.path())) {
            let what = format!("{vertical} {crs:?} {}", file.display());
            let run = |program: &str, args: &[&std::ffi::OsStr]| {
                let out = Command::new(crate::source::gdal::program(program).unwrap()).args(args).output().unwrap();
                assert!(out.status.success(), "{what}: {}", String::from_utf8_lossy(&out.stderr));
                out.stdout
            };
            let info: Json = serde_json::from_slice(&run("ogrinfo", &["-json".as_ref(), "-ro".as_ref(), file.as_os_str()])).unwrap();
            let system = &info["layers"][0]["geometryFields"][0]["coordinateSystem"]["projjson"];
            assert_eq!(system["type"], "CompoundCRS", "{what}: {system}");
            // GDAL gives the parts of a system it knows by code no codes of their own.
            let (part, code) = (&system["components"][0], crs.epsg());
            assert!(part["id"]["code"] == json!(code) || epsg.is_some_and(|epsg| system["id"]["code"] == json!(epsg)), "{what}: {system}");
            let found = crate::crs_block::CrsBlock::of_projjson(system).unwrap().unwrap();
            assert_eq!(found.name(), block.name(), "{what}: {system}");
            let theirs = file.with_extension("theirs.gpkg");
            run("ogr2ogr", &[theirs.as_os_str(), file.as_os_str()]);
            let (read, _) = crate::io::read_path(&theirs).unwrap();
            assert!(read.crs_block.as_ref().unwrap().same_system(block), "{what}: {:?}", read.crs_block);
        }
    }
}

/// DuckDB reads the vertical system of our GeoParquet exports beside the horizontal one, in 1.1 and
/// 2.0, and what it writes of them we read back in it.
#[test]
fn duckdb_reads_and_writes_the_vertical_system_of_our_geoparquet() {
    use crate::source::parquet::{GeoParquetVersion, ParquetLayout};
    if !crate::source::duckdb::test_runs().unwrap() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let run = |sql: String| {
        let out = Command::new(crate::source::duckdb::program().unwrap()).args(["-json", "-c", &format!("LOAD spatial; {sql}")]).output();
        let out = out.unwrap();
        assert!(out.status.success(), "{sql}: {}", String::from_utf8_lossy(&out.stderr));
        out.stdout
    };
    for (vertical, crs, epsg) in VERTICAL {
        let ds = raised(Some(vertical));
        let block = ds.crs_block.as_ref().unwrap();
        for version in [GeoParquetVersion::V1_1, GeoParquetVersion::V2_0] {
            let layout = ParquetLayout { version, ..Default::default() };
            let ours = dir.path().join(format!("{vertical}-{}-{version:?}.parquet", crs.epsg()));
            let theirs = dir.path().join(format!("{vertical}-{}-{version:?}.theirs.parquet", crs.epsg()));
            crate::io::write_path_placed(&ds, &ours, crs, &GpkgTable::default(), layout).unwrap();
            let what = format!("{vertical} {crs:?} {version:?}");
            let from = ours.display().to_string().replace('\'', "''");
            let to = theirs.display().to_string().replace('\'', "''");
            let rows: Json = serde_json::from_slice(&run(format!(
                "SELECT typeof(geometry) AS geometry_type, ST_Z(geometry) AS z FROM read_parquet('{from}')"
            )))
            .unwrap();
            assert_eq!(rows[0]["z"], json!(7.5), "{what}: {rows}");
            let named = rows[0]["geometry_type"].as_str().unwrap();
            let raw = named
                .strip_prefix("GEOMETRY('")
                .and_then(|s| s.strip_suffix("')"))
                .unwrap_or_else(|| panic!("{what}: unexpected DuckDB geometry type {named}"))
                .replace("''", "'");
            // DuckDB names a system it has a code for by the code alone.
            if let Some(epsg) = epsg {
                assert_eq!(raw, format!("EPSG:{epsg}"), "{what}");
            } else {
                let system: Json = serde_json::from_str(&raw).unwrap_or_else(|e| panic!("{what}: {e}: {raw}"));
                let horizontal = &system["components"][0]["id"]["code"];
                assert_eq!((&system["type"], horizontal), (&json!("CompoundCRS"), &json!(crs.epsg())), "{what}: {system}");
                let found = crate::crs_block::CrsBlock::of_projjson(&system).unwrap().unwrap();
                assert!(found.same_system(block), "{what}: {system}");
            }
            run(format!("COPY (SELECT name, geometry FROM read_parquet('{from}')) TO '{to}' (FORMAT parquet)"));
            let (read, _) = crate::io::read_path(&theirs).unwrap();
            assert!(read.crs_block.as_ref().unwrap().same_system(block), "{what}: {:?}", read.crs_block);
        }
    }
}

/// A file made by GDAL, which gives a system as WKT2 too, takes a table in a compound one, in an
/// entry of its own: one whose WKT2 says something else isn't it.
#[test]
fn a_compound_system_is_added_to_a_geopackage_with_wkt2_definitions() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.gpkg");
    let ds = raised(Some(5709));
    crate::io::write_path_in(&raised(None), &path, Crs::LonLat).unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    let text = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, String>(0)).unwrap();
    // As GDAL declares it, without a default.
    let table = text("SELECT sql FROM sqlite_master WHERE name = 'gpkg_spatial_ref_sys'");
    let columns = table.trim_end().strip_suffix(')').unwrap().replacen("gpkg_spatial_ref_sys", "srs", 1);
    conn.execute_batch(&format!(
        "{columns}, definition_12_063 TEXT NOT NULL); INSERT INTO srs SELECT *, 'undefined' FROM gpkg_spatial_ref_sys;
         PRAGMA foreign_keys = OFF; PRAGMA legacy_alter_table = ON; DROP TABLE gpkg_spatial_ref_sys; ALTER TABLE srs RENAME TO gpkg_spatial_ref_sys;"
    ))
    .unwrap();
    drop(conn);
    for (name, entries) in [("one", 1), ("two", 1), ("three", 2)] {
        if name == "three" {
            // The entry the two share now says as WKT2 that it gives no heights.
            let flat = r#"GEOGCRS["WGS 84",DATUM["World Geodetic System 1984",ELLIPSOID["WGS 84",6378137,298.257223563]],CS[ellipsoidal,2],AXIS["latitude",north],AXIS["longitude",east],ANGLEUNIT["degree",0.0174532925199433]]"#;
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute("UPDATE gpkg_spatial_ref_sys SET definition_12_063 = ?1 WHERE definition LIKE 'COMPD_CS%'", [flat]).unwrap();
        }
        let table = GpkgTable { mode: crate::io::GpkgMode::AddTable, name: Some(name.into()) };
        crate::io::write_path_placed(&ds, &path, Crs::LonLat, &table, Default::default()).unwrap();
        let src = crate::source::open_path(&path, Some(name)).unwrap();
        let block = src.info().crs_block.clone();
        assert!(block.as_ref().is_some_and(|b| b.same_system(ds.crs_block.as_ref().unwrap())), "{name}: {block:?}");
        let conn = rusqlite::Connection::open(&path).unwrap();
        let count = "SELECT count(*) FROM gpkg_spatial_ref_sys WHERE definition LIKE 'COMPD_CS%'";
        assert_eq!(conn.query_row(count, [], |r| r.get::<_, i64>(0)).unwrap(), entries, "{name}");
    }
}

#[test]
fn xml_export_heights_read_by_gdal() {
    use crate::{Shape, Zm, ZmDrops};
    if !crate::source::gdal::test_runs().unwrap() {
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let mut ds = Dataset::new("elevation", GeometryType::Polyline, vec![]);
    let line = Geometry::Line(vec![vec![Coord::new(10.0, 48.0), Coord::new(11.0, 49.0), Coord::new(12.0, 50.0)]]);
    ds.push(Some(line.clone()), vec![]);
    let shape = Shape::with_zm(line, Zm::new(Some(vec![-5.0, f64::NAN, 2.0]), None).unwrap()).unwrap();
    ds.features.set_shape(0, Some(shape), &mut ZmDrops::default());

    for path in export(&ds, "kml", Crs::LonLat, dir.path()) {
        let (_, rows) = read(Gdal, &path, Crs::LonLat);
        let coords = &rows[0].1["coordinates"];
        assert_eq!(coords[0], json!([10.0, 48.0, -5.0]));
        assert_eq!(coords[2], json!([12.0, 50.0, 2.0]));
    }
    for path in export(&ds, "gpx", Crs::LonLat, dir.path()) {
        let ext = Command::new(crate::source::gdal::program("ogrinfo").unwrap())
            .args(["-json", "-features", "-ro"])
            .arg(&path)
            .arg("track_points")
            .output()
            .unwrap();
        assert!(ext.status.success(), "{}", String::from_utf8_lossy(&ext.stderr));
        let report: Json = serde_json::from_slice(&ext.stdout).unwrap();
        let points = report["layers"][0]["features"].as_array().unwrap();
        let elevations: Vec<_> = points.iter().map(|point| point["properties"]["ele"].clone()).collect();
        assert_eq!(elevations, [json!(-5.0), Json::Null, json!(2.0)]);
    }
}
