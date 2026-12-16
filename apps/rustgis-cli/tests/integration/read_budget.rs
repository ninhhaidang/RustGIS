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
