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
            let read = run(gdal("ogrinfo").args(["-json", "-features", "-ro", &path]));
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
                if place != json!([x, y]) && place != json!([[x, y]]) {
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
