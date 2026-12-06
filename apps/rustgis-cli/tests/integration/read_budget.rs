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
