//! `map.exportBlock`'s `"cell"` (#3895): the ground laid out at a spacing in metres, each vertex the
//! mean of the elevation over its cell.

use super::common::block_fixture::{BOX, CELL, block_over, dem, ground, lost, mesh, out, read_glb, said};
use rustgis_data::loss::LossCode;
use serde_json::json;

#[test]
fn the_ground_is_laid_out_at_the_spacing_asked_at_the_dems_heights() {
    let height = |c: u32, r: u32| (c * 7 % 31) as f32 * 10.0 + (r * 5 % 17) as f32;
    let mut s = block_over(&dem("spacing", height), BOX, 500.0);
    let (at, answer) = ground(&mut s, "spacing.glb", json!({"cell": CELL}));
    assert_eq!(answer["grid"], json!([100, 100]));
    assert!((answer["cell"].as_f64().unwrap() - CELL).abs() < 0.01, "{answer}");
    assert_eq!(at.len(), 101 * 101);
    for (i, p) in at.iter().enumerate() {
        let (c, r) = (20 + i as u32 % 101, 20 + i as u32 / 101);
        assert!((p[1] - height(c, r)).abs() < 0.01, "column {c}, row {r}: {} vs {}", p[1], height(c, r));
    }
    // A spacing that doesn't divide the box is fitted to it, and the answer says to what.
    let (at, answer) = ground(&mut s, "fitted.glb", json!({"cell": 70}));
    assert_eq!((answer["grid"].clone(), at.len()), (json!([43, 43]), 44 * 44));
    assert!((answer["cell"].as_f64().unwrap() - 3000.0 / 43.0).abs() < 0.01, "{answer}");
}

#[test]
fn a_coarser_spacing_averages_the_dem_over_each_cell() {
    // Column and row 60 are the eleventh vertex's each way, 120 m apart.
    let spike = |c: u32, r: u32| if (c, r) == (60, 60) { 260.0 } else { 100.0 };
    let mut s = block_over(&dem("spike", spike), BOX, 50.0);
    let (at, answer) = ground(&mut s, "spike.glb", json!({"cell": 4.0 * CELL}));
    assert_eq!(answer["grid"], json!([25, 25]));
    for (i, p) in at.iter().enumerate() {
        // The spike is one cell of the vertex's sixteen.
        let want = if i == 10 * 26 + 10 { 110.0 } else { 100.0 };
        assert!((p[1] - want).abs() < 0.01, "vertex {i}: {} vs {want}", p[1]);
    }
}

#[test]
fn cells_with_no_height_are_left_out_of_the_mean() {
    // No height in columns 40 to 59: a vertex 120 m wide at their edge has some cells with one.
    let gap = |c: u32, _: u32| if (40..60).contains(&c) { -9999.0 } else { 100.0 };
    let mut s = block_over(&dem("gap", gap), BOX, 50.0);
    let mark = s.notice_mark();
    let (at, _) = ground(&mut s, "gap.glb", json!({"cell": 4.0 * CELL}));
    for (i, p) in at.iter().enumerate() {
        let column = 20 + 4 * (i % 26);
        let want = if (43..57).contains(&column) { 0.0 } else { 100.0 };
        assert_eq!(p[1], want, "column {column}");
    }
    assert_eq!(said(&s, mark, "have no height and stand at 0"), 1, "{:?}", s.notices_since(mark));
    assert_eq!(lost(&s, mark, LossCode::ApproximatedBlockGround), 1);
}

#[test]
fn the_walls_still_meet_the_ground_and_the_base_stays_below_it() {
    // A pit one cell wide, between the 64 points a side the base is read at.
    let pit = |c: u32, r: u32| if (c, r) == (41, 41) { 100.0 } else { 300.0 + (c % 5) as f32 };
    let mut s = block_over(&dem("pit", pit), BOX, 10.0);
    s.run("map.exportBlock", &json!({"path": out("pit.glb"), "texture": 256, "cell": CELL})).unwrap();
    let (doc, bin) = read_glb(&std::fs::read(out("pit.glb")).unwrap());
    let (ground, _) = mesh(&doc, &bin, 0);
    let (walls, tris) = mesh(&doc, &bin, 1);
    let floor = mesh(&doc, &bin, 2).0[0][1];
    let lowest = ground.iter().map(|p| p[1]).fold(f32::MAX, f32::min);
    assert!((lowest - 100.0).abs() < 0.01 && (lowest - floor - 10.0).abs() < 0.01, "lowest {lowest}, base {floor}");
    assert_eq!(tris, 2 * 400);
    let edge: std::collections::HashSet<[u32; 3]> = ground.iter().map(|p| p.map(f32::to_bits)).collect();
    assert!(walls.iter().filter(|p| p[1] != floor).all(|p| edge.contains(&p.map(f32::to_bits))));
}

#[test]
fn a_lake_keeps_its_level_at_any_spacing() {
    let mut s = block_over(&dem("lake", |c, _| 100.0 + c as f32), BOX, 50.0);
    // A lake over columns 50 to 80 of the DEM, its level given.
    let lonlat = |x: f64, y: f64| {
        let at = rustgis_geom::merc_to_lonlat(rustgis_geom::Coord::new(x, y));
        [at.x, at.y]
    };
    let (x0, x1) = (50.0 * CELL, 80.0 * CELL);
    let ring = [lonlat(x0, 1500.0), lonlat(x1, 1500.0), lonlat(x1, 3000.0), lonlat(x0, 3000.0), lonlat(x0, 1500.0)];
    let gj = json!({"type": "FeatureCollection", "features": [
        {"type": "Feature", "properties": {"level": 90}, "geometry": {"type": "Polygon", "coordinates": [ring]}}]});
    let path = std::path::PathBuf::from(out(&format!("lake-{}.geojson", std::process::id())));
    std::fs::write(&path, gj.to_string()).unwrap();
    s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    let lake = path.file_stem().unwrap().to_string_lossy().into_owned();
    s.run(
        "map.terrain",
        &json!({"layer": "dem", "exaggeration": 1, "water": {"layer": lake, "level": "level"},
        "block": {"extent": BOX, "depth": 50}}),
    )
    .unwrap();
    let (at, answer) = ground(&mut s, "cell-lake.glb", json!({"cell": 2.0 * CELL}));
    assert_eq!(answer["grid"], json!([50, 50]));
    let (mut wet, mut dry) = (0, 0);
    for p in &at {
        let (x, y) = (f64::from(p[0]) + BOX[0], BOX[1] - f64::from(p[2]));
        if x > x0 + 1.0 && x < x1 - 1.0 && y > 1501.0 && y < 2999.0 {
            assert_eq!(p[1], 90.0, "in the lake at {x}, {y}");
            wet += 1;
        } else if x < x0 - 1.0 || x > x1 + 1.0 {
            assert!((f64::from(p[1]) - (100.0 + x / CELL - 0.5)).abs() < 0.01, "on the ground at {x}, {y}: {}", p[1]);
            dry += 1;
        }
    }
    assert!(wet > 100 && dry > 100, "{wet} wet, {dry} dry");
}

#[test]
fn a_wrong_spacing_is_refused() {
    let mut s = block_over(&dem("wrong", |_, _| 1.0), BOX, 50.0);
    for bad in [json!(0), json!(-30), json!("fine"), json!([30])] {
        let e = s.run("map.exportBlock", &json!({"path": out("wrong.glb"), "cell": bad})).unwrap_err();
        assert!(e.contains("cell is the ground's spacing in metres"), "{bad}: {e}");
    }
}

/// A box much larger than its DEM: the vertices over it are its means, the others have no height.
#[test]
fn a_dem_smaller_than_the_box_gives_its_own_ground_only() {
    let mut s = block_over(&dem("small", |_, _| 100.0), [-150_000.0, -150_000.0, 150_000.0, 150_000.0], 50.0);
    let (at, answer) = ground(&mut s, "small.glb", json!({"cell": 3000}));
    assert_eq!(answer["grid"], json!([100, 100]));
    // The DEM is 4.5 km a side, its south-west corner at the box's middle: only the vertices 0 and
    // 3000 m east and north of it have any of the DEM within half a cell.
    for p in &at {
        let (x, y) = (f64::from(p[0]) - 150_000.0, -f64::from(p[2]) - 150_000.0);
        let over = |v: f64| (-1.0..3001.0).contains(&v);
        assert_eq!(p[1], if over(x) && over(y) { 100.0 } else { 0.0 }, "at {x}, {y}");
    }
}

/// A cell many times the DEM's size still gets the mean of the DEM in it.
#[test]
fn a_cell_much_larger_than_the_dem_keeps_the_dems_height() {
    let mut s = block_over(&dem("speck", |_, _| 100.0), [-15_000.0, -15_000.0, 15_000.0, 15_000.0], 50.0);
    let (at, answer) = ground(&mut s, "speck.glb", json!({"cell": 30_000}));
    assert_eq!(answer["grid"], json!([1, 1]));
    // The DEM lies in the north-east vertex's cell, row by row from the north-west corner.
    assert_eq!(at.iter().map(|p| p[1]).collect::<Vec<_>>(), [0.0, 100.0, 0.0, 0.0]);
}
