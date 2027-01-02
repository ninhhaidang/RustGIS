//! Exports of the selected features alone: `share.exportLayer`'s `selectedOnly` and the Export
//! Features tool's (#5686), and `pg.exportLayer`'s (#4886).

use super::common::new_session;
use super::export_files_fixture::Files;
use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as Cell};
use serde_json::{Value, json};

use rustgis_engine::{Project, Session};

/// Five points numbered 0 to 4 by their `n`.
fn five() -> (Session, u32) {
    let mut s = new_session(Project::default());
    let mut ds = Dataset::new("Five", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
    for n in 0..5 {
        ds.push(Some(Geometry::Point(rustgis_data::Coord::new(n as f64, 1.0))), vec![Cell::Int(n)]);
    }
    let id = s.map_mut().add_dataset(ds);
    (s, id)
}

/// The `n` of each row of the file at `path`.
fn numbers(path: &std::path::Path) -> Vec<i64> {
    let mut s = new_session(Project::default());
    let id = s.run("layer.addData", &json!({"path": path})).unwrap()["layer"].as_u64().unwrap() as u32;
    layer_numbers(&s, id)
}

fn layer_numbers(s: &Session, id: u32) -> Vec<i64> {
    let ds = &s.map().layer(id).unwrap().dataset;
    let field = ds.field_index("n").unwrap();
    (0..ds.features.len())
        .map(|row| match ds.value(row, field).to_value() {
            Cell::Int(n) => n,
            other => panic!("{other:?}"),
        })
        .collect()
}

/// Of the selected features, those the definition query keeps are written, whether the layer is
/// held or read in place, and nothing else: no selection and one the query hides are refused.
#[test]
fn an_export_of_the_selected_features_never_writes_the_others() {
    let dir = Files::new();
    let (mut s, held) = five();
    let seed = dir.path().join("five.fgb");
    s.run("share.exportLayer", &json!({"layer": held, "path": seed})).unwrap();
    let in_place = s.run("layer.addData", &json!({"path": seed, "stream": true})).unwrap()["layer"].as_u64().unwrap() as u32;
    // The view holds part of the source, so a row's place in it isn't its place in the file.
    let l = s.map_mut().layer_mut(in_place).unwrap();
    assert!(l.is_streamed());
    let number = l.dataset.field_index("n").unwrap();
    let mut seen: Vec<_> = l.load_all().unwrap().features.rows().map(|f| f.to_feature()).collect();
    seen.retain(|f| matches!(f.attrs[number], Cell::Int(n) if n >= 2));
    seen.sort_by_key(|f| std::cmp::Reverse(f.id));
    l.dataset.features = seen.into();
    for (name, id) in [("held", held), ("in place", in_place)] {
        let row = |s: &Session, n: i64| layer_numbers(s, id).iter().position(|have| *have == n).unwrap();
        for ext in ["geojson", "fgb", "gpkg", "parquet", "csv", "shp"] {
            let run = |s: &mut Session, file: &str, only: Value| {
                let path = dir.path().join(format!("{name} {file}.{ext}"));
                let mark = s.notice_mark();
                let out = s.run("share.exportLayer", &json!({"layer": id, "path": path, "selectedOnly": only}));
                let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
                // A FlatGeobuf orders its features by place.
                let written = out.map(|_| {
                    let mut written = numbers(&path);
                    written.sort_unstable();
                    written
                });
                (written, said.join("\n"), path)
            };
            let what = format!("{name} {ext}");
            s.map_mut().layer_mut(id).unwrap().definition_query = None;
            s.map_mut().layer_mut(id).unwrap().selection.clear();
            let (none, _, path) = run(&mut s, "none", json!(true));
            assert!(none.unwrap_err().contains("no features are selected"), "{what}");
            assert!(!path.exists(), "{what}");

            let selection = vec![row(&s, 2), row(&s, 4)];
            s.map_mut().layer_mut(id).unwrap().selection = selection;
            let (some, said, _) = run(&mut s, "some", json!(true));
            assert_eq!(some.unwrap(), [2, 4], "{what}");
            assert!(!said.contains("was not used"), "{what}: {said}");
            let (all, said, _) = run(&mut s, "all", Value::Null);
            assert_eq!(all.unwrap(), [0, 1, 2, 3, 4], "{what}");
            assert!(said.contains("(2 selected) was not used"), "{what}: {said}");

            s.map_mut().layer_mut(id).unwrap().definition_query = Some("n >= 3".into());
            let (kept, said, _) = run(&mut s, "kept", json!("true"));
            assert_eq!(kept.unwrap(), [4], "{what}");
            assert!(said.contains("left out 1 of the selected features"), "{what}: {said}");
            s.map_mut().layer_mut(id).unwrap().definition_query = Some("n = 3".into());
            let (hidden, _, path) = run(&mut s, "hidden", json!(true));
            assert!(hidden.unwrap_err().contains("leaves out every selected feature"), "{what}");
            assert!(!path.exists(), "{what}");
            let (word, _, _) = run(&mut s, "word", json!("some"));
            assert!(word.unwrap_err().contains("selectedOnly must be true or false"), "{what}");
        }
    }
}

/// The Export Features tool copies a layer's selection unless told not to; then what the
/// definition query keeps. A standalone table's rows go the same way.
#[test]
fn the_export_features_tool_can_set_the_selection_aside() {
    let (mut s, id) = five();
    let run = |s: &mut Session, input: Value, only: Option<bool>| {
        let mut params = json!({"input": input, "output": "Out"});
        if let Some(only) = only {
            params["selectedOnly"] = json!(only);
        }
        s.run("gp.run", &json!({"tool": "exportFeatures", "params": params})).map(|_| {
            let l = s.map().layers.iter().map(|l| l.id).max();
            layer_numbers(s, l.unwrap())
        })
    };
    s.map_mut().layer_mut(id).unwrap().definition_query = Some("n >= 1".into());
    assert_eq!(run(&mut s, json!("Five"), None).unwrap(), [1, 2, 3, 4]);
    s.map_mut().layer_mut(id).unwrap().selection = vec![0, 3];
    for (only, rows) in [(None, vec![3]), (Some(true), vec![3]), (Some(false), vec![1, 2, 3, 4])] {
        assert_eq!(run(&mut s, json!("Five"), only).unwrap(), rows, "{only:?}");
        assert_eq!(s.map().layer(id).unwrap().selection, [0, 3], "the layer keeps its selection");
    }
    s.map_mut().layer_mut(id).unwrap().selection = vec![0];
    assert!(run(&mut s, json!("Five"), None).unwrap_err().contains("hides every feature"));

    let mut rows = Dataset::new("Rows", GeometryType::None, vec![Field::new("n", FieldType::Integer)]);
    for n in 0..4 {
        rows.push(None, vec![Cell::Int(n)]);
    }
    let mut table = rustgis_engine::project::Table::new(7, rows);
    table.selection = vec![1, 2];
    table.definition_query = Some("n >= 2".into());
    s.project.tables.push(table);
    for input in [json!("Rows"), json!(7)] {
        for (only, count) in [(None, 1), (Some(true), 1), (Some(false), 2)] {
            let mut params = json!({"input": input, "output": "Copied"});
            if let Some(only) = only {
                params["selectedOnly"] = json!(only);
            }
            s.run("gp.run", &json!({"tool": "exportFeatures", "params": params})).unwrap();
            let copied = s.map().layers.iter().max_by_key(|l| l.id).unwrap();
            assert!(copied.name.starts_with("Copied"), "{}", copied.name);
            assert_eq!(copied.dataset.features.len(), count, "{input} {only:?}");
        }
    }
}

/// A keyless in-place source (`numbers_rows() == true`) numbers rows per query (including after
/// spatial view filtering or a definition query), so view feature ids do not match an unnarrowed
/// full-source traversal. Selected-only export refuses instead of writing the wrong feature, while
/// all-features export still succeeds with the expected feature identities.
#[test]
fn keyless_in_place_selected_export_is_refused() {
    use rustgis_data::source::{Applied, Batch, FeatureSource, Narrowed, Request, SourceInfo};

    let dir = Files::new();
    let make_ds = |keep: &dyn Fn(i64) -> bool| {
        let mut ds = Dataset::new("Numbered", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
        for n in (0..4).filter(|n| keep(*n)) {
            ds.push(Some(Geometry::Point(rustgis_data::Coord::new(n as f64, 1.0))), vec![Cell::Int(n)]);
        }
        ds
    };
    let rows_matching = |keep: &dyn Fn(i64) -> bool| -> Box<dyn FeatureSource> {
        let ds = make_ds(keep);
        rustgis_data::source::open_bytes("numbered.fgb", rustgis_data::io::write_bytes(&ds, "fgb").unwrap().0, None).unwrap()
    };
    let seed = dir.path().join("numbered.fgb");
    rustgis_data::io::write_path(&make_ds(&|_| true), &seed).unwrap();

    struct Numbered(Box<dyn FeatureSource>);
    impl FeatureSource for Numbered {
        fn info(&self) -> &SourceInfo {
            self.0.info()
        }
        fn read(&self, req: &Request) -> rustgis_data::Result<Batch> {
            self.0.read(req)
        }
        fn narrowed(&self, query: &rustgis_data::query::Expr, _: &[Field]) -> Option<Narrowed> {
            let rustgis_data::query::Expr::Cmp { lit: Cell::Int(min), .. } = *query else { return None };
            let mut sub = Dataset::new("Numbered", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
            for n in (0..4).filter(|n| *n >= min) {
                sub.push(Some(Geometry::Point(rustgis_data::Coord::new(n as f64, 1.0))), vec![Cell::Int(n)]);
            }
            let src =
                rustgis_data::source::open_bytes("numbered.fgb", rustgis_data::io::write_bytes(&sub, "fgb").unwrap().0, None).unwrap();
            Some(Narrowed { source: src, applied: Applied::Exactly })
        }
        fn numbers_rows(&self) -> bool {
            true
        }
    }

    let mut s = new_session(Project::default());
    let src = rustgis_map::source::SourceLayer::from_path(seed.display().to_string(), None, Box::new(Numbered(rows_matching(&|_| true))));
    let id = s.map_mut().add_streamed("Numbered", src);
    let v = view_of(&mut s, rustgis_geom::Extent::new(-1.0, -1.0, 5.0, 2.0));

    // Both with a definition query and without one (spatial view filtering can also renumber rows),
    // selected-only export refuses rather than matching renumbered ids against the full source.
    for (tag, query, expected_all) in [("query", Some("n >= 1"), vec![1, 2, 3]), ("plain", None, vec![0, 1, 2, 3])] {
        s.map_mut().layer_mut(id).unwrap().definition_query = query.map(String::from);
        rustgis_engine::render::render_png(s.map_mut(), &v).unwrap();
        let row_two = layer_numbers(&s, id).iter().position(|n| *n == 2).unwrap();
        s.map_mut().layer_mut(id).unwrap().selection = vec![row_two];

        let refused_path = dir.path().join(format!("refused-{tag}.geojson"));
        let err = s.run("share.exportLayer", &json!({"layer": id, "path": refused_path, "selectedOnly": true})).unwrap_err();
        assert!(err.contains("keyless source numbers rows per query"), "{tag}: {err}");
        assert!(!refused_path.exists(), "{tag}");

        let all_path = dir.path().join(format!("all-{tag}.geojson"));
        s.run("share.exportLayer", &json!({"layer": id, "path": all_path, "selectedOnly": false})).unwrap();
        let mut got = numbers(&all_path);
        got.sort_unstable();
        assert_eq!(got, expected_all, "{tag}");
    }
}

/// A view of a lon/lat box, 800 × 600 points.
fn view_of(s: &mut Session, e: rustgis_geom::Extent) -> rustgis_render::View {
    s.view_size = (800.0, 600.0);
    s.zoom_to(&e);
    rustgis_render::View { width: 800.0, height: 600.0, pixels_per_point: 1.0, camera: s.map().camera, sky: false }
}

/// To a PostGIS table (#4886): `selectedOnly` with nothing selected, or that isn't a yes or no, is
/// refused before the database is reached (nothing listens at this address).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn exporting_the_selection_to_postgis_needs_one() {
    let (mut s, id) = five();
    s.postgis = Some("host=127.0.0.1 port=1 dbname=gis".into());
    let mut refused =
        |only: Value| s.run("pg.exportLayer", &json!({"layer": id, "table": "points_copy", "selectedOnly": only})).unwrap_err();
    let e = refused(json!(true));
    assert!(e.contains("no features are selected"), "{e}");
    let e = refused(json!("maybe"));
    assert!(e.contains("selectedOnly must be true or false"), "{e}");
}
