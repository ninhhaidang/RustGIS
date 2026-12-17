use rustgis_engine::data::{Dataset, Field, FieldType, Geometry, GeometryType, Value, io};
use rustgis_engine::geom::Coord;
use serde_json::json;

use super::{TempDir, command};

#[test]
fn the_read_budget_option_reaches_whole_chunked_reads() {
    let dir = TempDir::new("read-budget");
    // The text alone is 1,000,000 or 1,050,000 bytes. The first layer's retained rows
    // and attribute cells still fit in 1 MiB, while the second is just past the budget.
    for (name, text_bytes, succeeds) in [("small", 20_000, true), ("large", 21_000, false)] {
        let mut data = Dataset::new(name, GeometryType::Point, vec![Field::new("text", FieldType::Text)]);
        for i in 0..50 {
            data.push_next(Some(Geometry::Point(Coord::new(f64::from(i), 0.0))), vec![Value::Text("x".repeat(text_bytes))]);
        }
        let path = dir.0.join(format!("{name}.fgb"));
        io::write_path(&data, &path).unwrap();
        let add = format!("layer.addData={}", json!({"path": path, "stream": true, "name": name}));
        let load = format!("layer.loadAll={}", json!({"layer": name}));
        let load_with = |cap: &str| {
            command(&dir, &["run", "--no-plugins", "--worldview", "default", "--read-budget-mib", cap, "--cmd", &add, "--cmd", &load])
                .output()
                .unwrap()
        };
        let out = load_with("1");
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.success(), succeeds, "{name}: {err}");
        if succeeds {
            assert!(String::from_utf8_lossy(&out.stdout).contains(r#""features": 50"#));
        } else {
            assert!(err.contains("whole-read budget is 1 MiB") && err.contains("Clip or filter it first"), "{err}");
            assert!(err.contains("--read-budget-mib"), "{err}");
            let out = load_with("2");
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        }
    }
}

#[test]
fn an_indexed_geopackage_clip_reports_an_area_over_the_read_budget() {
    let dir = TempDir::new("gpkg-clip-budget");
    // Each feature alone is more than a 1 MiB budget leaves for one piece of the area.
    let mut data = Dataset::new("points", GeometryType::Point, vec![Field::new("text", FieldType::Text)]);
    for x in [0, 20, 49] {
        data.push_next(Some(Geometry::Point(Coord::new(f64::from(x), 0.0))), vec![Value::Text("x".repeat(700_000))]);
    }
    let input = dir.0.join("points.gpkg");
    io::write_path(&data, &input).unwrap();

    let mut mask = Dataset::new("mask", GeometryType::Polygon, vec![]);
    let ring = [(-1.0, -1.0), (30.0, -1.0), (30.0, 1.0), (-1.0, 1.0), (-1.0, -1.0)].map(|(x, y)| Coord::new(x, y));
    mask.push_next(Some(Geometry::Polygon(vec![vec![ring.to_vec()]])), vec![]);
    let mask_path = dir.0.join("mask.geojson");
    io::write_path(&mask, &mask_path).unwrap();

    let add = format!("layer.addData={}", json!({"path": input, "stream": true, "name": "points"}));
    let mask = format!("layer.addData={}", json!({"path": mask_path, "name": "mask"}));
    let run = format!("gp.run={}", json!({"tool": "clip", "params": {"input": "points", "clip": "mask"}}));
    let args = ["run", "--no-plugins", "--worldview", "default", "--read-budget-mib", "1", "--cmd", &add, "--cmd", &mask, "--cmd", &run];
    let out = command(&dir, &args).output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "the area exceeded the read budget");
    assert!(err.contains("the requested area exceeds the read budget; use a smaller clip area"), "{err}");
}

/// Rows without a location aren't in a GeoPackage's index and Clip keeps them whatever its area:
/// when they fill the read's cap, the refusal names them, not the area.
#[test]
fn an_indexed_geopackage_clip_names_rows_without_a_location_at_the_cap() {
    let dir = TempDir::new("gpkg-clip-unlocated");
    // 1 MiB caps the read's list at 32,768 keys; 33,000 rows without a location pass it, and
    // with their text the whole read is past the budget too.
    let mut data = Dataset::new("points", GeometryType::Point, vec![Field::new("text", FieldType::Text)]);
    let text = || vec![Value::Text("x".repeat(64))];
    data.push_next(Some(Geometry::Point(Coord::new(0.0, 0.0))), text());
    for _ in 1..33_000 {
        data.push_next(None, text());
    }
    data.push_next(Some(Geometry::Point(Coord::new(50.0, 0.0))), text());
    let input = dir.0.join("points.gpkg");
    io::write_path(&data, &input).unwrap();
    let mut mask = Dataset::new("mask", GeometryType::Polygon, vec![]);
    let ring = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0), (-1.0, -1.0)].map(|(x, y)| Coord::new(x, y));
    mask.push_next(Some(Geometry::Polygon(vec![vec![ring.to_vec()]])), vec![]);
    let mask_path = dir.0.join("mask.geojson");
    io::write_path(&mask, &mask_path).unwrap();
    let add = format!("layer.addData={}", json!({"path": input, "stream": true, "name": "points"}));
    let mask = format!("layer.addData={}", json!({"path": mask_path, "name": "mask"}));
    let run = format!("gp.run={}", json!({"tool": "clip", "params": {"input": "points", "clip": "mask"}}));
    let args = ["run", "--no-plugins", "--worldview", "default", "--read-budget-mib", "1", "--cmd", &add, "--cmd", &mask, "--cmd", &run];
    let out = command(&dir, &args).output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "refused");
    assert!(err.contains("rows without a location") && !err.contains("use a smaller clip area"), "{err}");
    // At 1 MiB the read budget is the cap they reach, so its setting is named, not the feature limit.
    assert!(err.contains("exceeds the read budget") && err.contains("change the read budget in"), "{err}");
    assert!(!err.contains("feature read limit"), "{err}");
}

#[test]
fn a_set_read_budget_is_given_up_to_the_room_and_a_lower_one_is_said() {
    let dir = TempDir::new("read-budget-room");
    // On a 2 GiB computer Automatic plans for a quarter, 512 MiB; a set cap gets up to three
    // quarters, 1,536 MiB, less what RustGIS holds.
    let run = |cap: &str| {
        command(&dir, &["run", "--no-plugins", "--worldview", "default", "--read-budget-mib", cap, "--cmd", "gp.readBudget"])
            .env("RUSTGIS_MEMORY_BYTES", (2u64 << 30).to_string())
            .output()
            .unwrap()
    };
    let lowered = "more than this computer can give now";
    let out = run("1024");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stdout).contains(&format!(r#""bytes": {}"#, 1u64 << 30)), "the whole cap, past the quarter");
    assert!(!String::from_utf8_lossy(&out.stderr).contains(lowered));
    let out = run("4096");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{err}");
    assert!(err.contains("cap of 4096 MiB") && err.matches(lowered).count() == 1, "said once: {err}");
}

#[test]
fn a_refused_clip_says_what_would_let_it_read_only_the_area() {
    let dir = TempDir::new("read-budget-clip");
    let mut mask = Dataset::new("mask", GeometryType::Polygon, Vec::new());
    let ring = [(-1.0, -1.0), (30.0, -1.0), (30.0, 1.0), (-1.0, 1.0), (-1.0, -1.0)].map(|(x, y)| Coord::new(x, y));
    mask.push_next(Some(Geometry::Polygon(vec![vec![ring.to_vec()]])), Vec::new());
    let mask_path = dir.0.join("mask.geojson");
    io::write_path(&mask, &mask_path).unwrap();
    // 2 MB of text: past a 1 MiB budget whole, and too much for the area read too.
    let mut data = Dataset::new("big", GeometryType::Point, vec![Field::new("text", FieldType::Text)]);
    for i in 0..50 {
        data.push_next(Some(Geometry::Point(Coord::new(f64::from(i), 0.0))), vec![Value::Text("x".repeat(40_000))]);
    }
    let clip = |ext: &str| {
        let path = dir.0.join(format!("big.{ext}"));
        io::write_path(&data, &path).unwrap();
        let add = format!("layer.addData={}", json!({"path": path, "stream": true, "name": "big"}));
        let mask = format!("layer.addData={}", json!({"path": mask_path, "name": "mask"}));
        let run = format!("gp.run={}", json!({"tool": "clip", "params": {"input": "big", "clip": "mask"}}));
        let args =
            ["run", "--no-plugins", "--worldview", "default", "--read-budget-mib", "1", "--cmd", &add, "--cmd", &mask, "--cmd", &run];
        let out = command(&dir, &args).output().unwrap();
        assert!(!out.status.success(), "{ext}: refused");
        String::from_utf8_lossy(&out.stderr).into_owned()
    };
    // A format Clip can't read an area of: the whole read's refusal names the one it can.
    let err = clip("fgb");
    assert!(err.contains("whole-read budget is 1 MiB") && err.contains("save the layer as GeoParquet"), "{err}");
    assert!(!err.contains("Clip or filter it first"), "{err}");
    // GeoParquet: the area read's own refusal, not the whole read's. The read budget limits what
    // its row group may decode, so the refusal names where the budget is changed.
    let err = clip("parquet");
    assert!(err.contains("the requested area exceeds the read budget; use a smaller clip area"), "{err}");
    assert!(err.contains("change the read budget in") && !err.contains("whole-read budget"), "{err}");
}

/// Clip reads an indexed GeoPackage's area a piece at a time, so an area past the read budget is
/// clipped when what it keeps fits; what it keeps past the budget is refused, saying how to keep
/// less.
#[test]
fn a_clip_read_in_pieces_keeps_within_the_read_budget() {
    let dir = TempDir::new("gpkg-clip-pieces");
    // 6,000 points of 400 bytes of text along a line, 1.2 MB of them in either mask's box: past
    // a 1 MiB budget read whole.
    let mut data = Dataset::new("points", GeometryType::Point, vec![Field::new("text", FieldType::Text)]);
    for i in 0..6_000 {
        data.push_next(Some(Geometry::Point(Coord::new(f64::from(i) / 100.0, -0.9))), vec![Value::Text("x".repeat(400))]);
    }
    let input = dir.0.join("points.gpkg");
    io::write_path(&data, &input).unwrap();
    let clip = |ring: [(f64, f64); 4]| {
        let mut mask = Dataset::new("mask", GeometryType::Polygon, vec![]);
        let ring: Vec<Coord> = ring.into_iter().map(|(x, y)| Coord::new(x, y)).collect();
        mask.push_next(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
        let mask_path = dir.0.join("mask.geojson");
        io::write_path(&mask, &mask_path).unwrap();
        let add = format!("layer.addData={}", json!({"path": input, "stream": true, "name": "points"}));
        let mask = format!("layer.addData={}", json!({"path": mask_path, "name": "mask"}));
        let run = format!("gp.run={}", json!({"tool": "clip", "params": {"input": "points", "clip": "mask"}}));
        let args =
            ["run", "--no-plugins", "--worldview", "default", "--read-budget-mib", "1", "--cmd", &add, "--cmd", &mask, "--cmd", &run];
        command(&dir, &args).output().unwrap()
    };
    // A triangle whose box holds half the points and whose area holds 56 of them.
    let out = clip([(-1.0, -1.0), (30.0, 1.0), (-1.0, 1.0), (-1.0, -1.0)]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{err}");
    assert!(err.contains("Clip: 56 features kept"), "{err}");
    // A triangle that keeps the rest of the box's: refused.
    let out = clip([(-1.0, -1.0), (30.0, -1.0), (30.0, 1.0), (-1.0, -1.0)]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "refused");
    assert!(err.contains("Clip: the features kept of 'points' hold more than the 1 MiB read budget; use a smaller clip area"), "{err}");
}
