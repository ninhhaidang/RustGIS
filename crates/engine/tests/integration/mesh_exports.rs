//! Mesh, STL, OBJ, and web scene exports.

use crate::common::mesh_fixture::{mesh_feature, mesh_session, mixed_mesh_session, stl_triangles};
use serde_json::{Value, json};

#[test]
fn export_3d_height_field_parameter_type_is_checked() {
    for bad in [json!(5), json!(true)] {
        let mut s = mixed_mesh_session();
        assert_eq!(
            rustgis_engine::cmd::items::item_bytes(&mut s, "obj", &json!({"heightField": bad})).unwrap_err(),
            format!("[error.invalid-parameter] heightField must be text, not {bad}")
        );
    }
    let mut s = mixed_mesh_session();
    assert!(rustgis_engine::cmd::items::item_bytes(&mut s, "obj", &json!({"heightField": Value::Null})).is_ok());
}

#[test]
fn obj_export_is_unchanged() {
    let mut s = mixed_mesh_session();
    let (name, bytes) = rustgis_engine::cmd::items::item_bytes(&mut s, "obj", &json!({"heightField": "h"})).unwrap();
    assert_eq!(name, "Mesh.obj");
    // Written by the exporter before the mesh builder was shared with STL.
    let golden = concat!(
        "# Mesh exported by RustGIS\n",
        "o Mesh\n",
        "v 0.00 0.00 -0.00\n",
        "v 1113.19 0.00 -0.00\n",
        "v 1113.19 0.00 -1113.19\n",
        "v 0.00 0.00 -1113.19\n",
        "v 222.64 0.00 -222.64\n",
        "v 222.64 0.00 -445.28\n",
        "v 445.28 0.00 -445.28\n",
        "v 445.28 0.00 -222.64\n",
        "v 0.00 30.00 -0.00\n",
        "v 1113.19 30.00 -0.00\n",
        "v 1113.19 30.00 -1113.19\n",
        "v 0.00 30.00 -1113.19\n",
        "v 222.64 30.00 -222.64\n",
        "v 222.64 30.00 -445.28\n",
        "v 445.28 30.00 -445.28\n",
        "v 445.28 30.00 -222.64\n",
        "f 1 2 10 9\n",
        "f 2 3 11 10\n",
        "f 3 4 12 11\n",
        "f 4 1 9 12\n",
        "f 5 6 14 13\n",
        "f 6 7 15 14\n",
        "f 7 8 16 15\n",
        "f 8 5 13 16\n",
        "f 9 16 13\n",
        "f 5 8 1\n",
        "f 12 9 13\n",
        "f 5 1 4\n",
        "f 12 13 14\n",
        "f 6 5 4\n",
        "f 12 14 15\n",
        "f 7 6 4\n",
        "f 16 9 10\n",
        "f 2 1 8\n",
        "f 15 16 10\n",
        "f 2 8 7\n",
        "f 12 15 10\n",
        "f 2 7 4\n",
        "f 10 11 12\n",
        "f 4 3 2\n",
        "v 2226.39 0.00 -0.00\n",
        "v 2226.39 0.00 -1113.19\n",
        "v 3339.58 0.00 -1113.19\n",
        "v 3339.58 0.00 -0.00\n",
        "v 2226.39 10.00 -0.00\n",
        "v 2226.39 10.00 -1113.19\n",
        "v 3339.58 10.00 -1113.19\n",
        "v 3339.58 10.00 -0.00\n",
        "f 17 18 22 21\n",
        "f 18 19 23 22\n",
        "f 19 20 24 23\n",
        "f 20 17 21 24\n",
        "f 21 24 23\n",
        "f 19 20 17\n",
        "f 23 22 21\n",
        "f 17 18 19\n",
        "v 0.00 5.00 -2226.39\n",
        "v 1113.19 5.00 -2226.39\n",
        "l 25 26\n",
        "v 3338.58 0 -2227.39\n",
        "v 3340.58 0 -2227.39\n",
        "v 3340.58 0 -2225.39\n",
        "v 3338.58 0 -2225.39\n",
        "v 3338.58 20.00 -2227.39\n",
        "v 3340.58 20.00 -2227.39\n",
        "v 3340.58 20.00 -2225.39\n",
        "v 3338.58 20.00 -2225.39\n",
        "f 27 28 32 31\n",
        "f 28 29 33 32\n",
        "f 29 30 34 33\n",
        "f 30 27 31 34\n",
        "f 31 32 33 34\n",
        "f 30 29 28 27\n",
        "v 4451.78 0 -2227.39\n",
        "v 4453.78 0 -2227.39\n",
        "v 4453.78 0 -2225.39\n",
        "v 4451.78 0 -2225.39\n",
        "v 4451.78 20.00 -2227.39\n",
        "v 4453.78 20.00 -2227.39\n",
        "v 4453.78 20.00 -2225.39\n",
        "v 4451.78 20.00 -2225.39\n",
        "f 35 36 40 39\n",
        "f 36 37 41 40\n",
        "f 37 38 42 41\n",
        "f 38 35 39 42\n",
        "f 39 40 41 42\n",
        "f 38 37 36 35\n",
    );
    assert_eq!(String::from_utf8(bytes).unwrap(), golden);
}

fn square(x0: f64, clockwise: bool) -> Value {
    let mut ring = vec![[x0, 0.0], [x0 + 0.01, 0.0], [x0 + 0.01, 0.01], [x0, 0.01], [x0, 0.0]];
    if clockwise {
        ring.reverse();
    }
    json!({"type": "Polygon", "coordinates": [ring]})
}

#[test]
fn stl_export_has_the_binary_layout_and_closed_outward_solids() {
    // One extruded square, wound either way: 4 walls x 2 + 2 caps x 2 triangles.
    for clockwise in [false, true] {
        let mut s = mesh_session(json!([mesh_feature(square(0.0, clockwise), 30.0)]));
        let (name, bytes) = rustgis_engine::cmd::items::item_bytes(&mut s, "stl", &json!({"heightField": "h"})).unwrap();
        assert_eq!(name, "Mesh.stl");
        assert!(!bytes.starts_with(b"solid"));
        let tris = stl_triangles(&bytes);
        assert_eq!(tris.len(), 12);
        assert_eq!(bytes.len(), 84 + 50 * 12);
        // Centre of the solid: (556.6, 556.6, 15) in east, north, up metres.
        let centre = [1113.19_f32 / 2.0, 1113.19 / 2.0, 15.0];
        // Z is up, and every vertex is in the all-positive octant.
        assert!(tris.iter().all(|(_, v)| v.iter().flatten().all(|x| *x >= 0.0)), "positive octant");
        let mut area_sum = [0.0_f64; 3];
        for (n, v) in &tris {
            let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
            assert!((len - 1.0).abs() < 1e-4, "unit normal {n:?}");
            // The stored normal agrees with the winding, and points away from the centre.
            let (a, b, c) = (v[0].map(f64::from), v[1].map(f64::from), v[2].map(f64::from));
            let (u, w) = ([b[0] - a[0], b[1] - a[1], b[2] - a[2]], [c[0] - a[0], c[1] - a[1], c[2] - a[2]]);
            let cross = [u[1] * w[2] - u[2] * w[1], u[2] * w[0] - u[0] * w[2], u[0] * w[1] - u[1] * w[0]];
            let dot: f64 = (0..3).map(|k| cross[k] * f64::from(n[k])).sum();
            assert!(dot > 0.0, "normal follows the winding");
            let mid: [f64; 3] = std::array::from_fn(|k| (a[k] + b[k] + c[k]) / 3.0 - f64::from(centre[k]));
            let out: f64 = (0..3).map(|k| mid[k] * f64::from(n[k])).sum();
            assert!(out > 0.0, "normal points outward, clockwise={clockwise}: {n:?}");
            for k in 0..3 {
                area_sum[k] += cross[k] / 2.0;
            }
        }
        // A closed surface's area vectors cancel.
        assert!(area_sum.iter().all(|x| x.abs() < 1.0), "closed solid: {area_sum:?}");
    }
}

/// A point at the layer's corner becomes a cube reaching past it: the model still starts at zero.
#[test]
fn stl_point_cubes_stay_in_the_positive_octant() {
    let pts = [[0.0, 0.0], [0.01, 0.01]].map(|c| mesh_feature(json!({"type": "Point", "coordinates": c}), 30.0));
    let mut s = mesh_session(json!(pts));
    let (_, bytes) = rustgis_engine::cmd::items::item_bytes(&mut s, "stl", &json!({"heightField": "h"})).unwrap();
    let tris = stl_triangles(&bytes);
    assert_eq!(tris.len(), 24, "two cubes");
    let low = |k: usize| tris.iter().flat_map(|(_, v)| v.iter().map(move |p| p[k])).fold(f32::INFINITY, f32::min);
    assert_eq!((low(0), low(1), low(2)), (0.0, 0.0, 0.0));
}

#[test]
fn stl_leaves_out_lines_and_skips_flat_triangles_and_says_so() {
    // A side of 2^-24 degrees.
    const E: f64 = 1.0 / 16_777_216.0;
    let mut s = mesh_session(json!([
        mesh_feature(square(0.0, false), 0.0),
        mesh_feature(json!({"type": "LineString", "coordinates": [[0.0, 0.02], [0.01, 0.02]]}), 5.0),
        mesh_feature(json!({"type": "Point", "coordinates": [0.03, 0.02]}), 20.0),
        mesh_feature(json!({"type": "Point", "coordinates": [0.05, 0.02]}), 0.0),
        // Flat, and with no area to lose (two vertices, and three on one line): not counted among
        // those left out.
        mesh_feature(json!({"type": "Polygon", "coordinates": [[[0.08, 0.0], [0.09, 0.0], [0.08, 0.0]]]}), 0.0),
        mesh_feature(json!({"type": "Polygon", "coordinates": [[[0.08, 0.03], [0.09, 0.03], [0.1, 0.03], [0.08, 0.03]]]}), 0.0),
        mesh_feature(json!({"type": "Polygon", "coordinates": [[[0.0, 0.05], [0.01, 0.08], [0.02, 0.11], [0.0, 0.05]]]}), 0.0),
        mesh_feature(
            json!({"type": "Polygon", "coordinates": [[[0.06, 0.0], [0.07, 0.0], [0.070_000_000_01, 0.0], [0.07, 0.01], [0.06, 0.01], [0.06, 0.0]]]}),
            30.0
        ),
        // Flat, with a tiny area far from the origin: counted among those left out. This pins the
        // area taken from the ring's first vertex; taken from the origin, the rounding of terms
        // near 128 × 64 would swamp an area of 2^-48 and leave it uncounted.
        mesh_feature(
            json!({"type": "Polygon", "coordinates": [[[128.0, 64.0], [128.0 + E, 64.0], [128.0 + E, 64.0 + E], [128.0, 64.0 + E], [128.0, 64.0]]]}),
            0.0
        ),
    ]));
    let (_, bytes) = rustgis_engine::cmd::items::item_bytes(&mut s, "stl", &json!({"heightField": "h"})).unwrap();
    // The flat squares and the flat point are left out, not written as two coincident caps; the
    // point of 20 m makes a cube of 12, and the square's 1 µm edge, one point in 32-bit floats,
    // gives zero-area triangles (4 of its 16) that are skipped.
    let tris = stl_triangles(&bytes);
    assert_eq!(tris.len(), 12 + 12);
    let said = |part: &str| s.notices.iter().any(|n| n.text.contains(part));
    let lost =
        |part: &str| s.notices.iter().any(|n| n.text.contains(part) && n.loss() == Some(rustgis_data::loss::LossCode::DroppedFeature));
    assert!(lost("Left out 3 polygon(s) and point(s) of zero height"));
    assert!(lost("left out 1 polyline"));
    assert!(said("zero-area"));
    assert!(said("no units"));
    // A layer of squares gives neither the line nor the zero-area notices.
    let mut clean = mesh_session(json!([mesh_feature(square(0.0, false), 30.0)]));
    rustgis_engine::cmd::items::item_bytes(&mut clean, "stl", &json!({"heightField": "h"})).unwrap();
    assert!(!clean.notices.iter().any(|n| n.text.contains("polyline") || n.text.contains("zero-area") || n.text.contains("zero height")));
    // OBJ keeps its polylines and says nothing about STL.
    let (_, obj) = rustgis_engine::cmd::items::item_bytes(&mut s, "obj", &json!({"heightField": "h"})).unwrap();
    assert!(String::from_utf8(obj).unwrap().contains("\nl "));
}

#[test]
fn stl_solids_below_their_base_still_face_outward() {
    // A negative field extrudes downward: the square and the point's cube must stay outward.
    for geometry in [square(0.0, false), square(0.0, true), json!({"type": "Point", "coordinates": [0.0, 0.0]})] {
        let mut s = mesh_session(json!([mesh_feature(geometry, -30.0)]));
        let (_, bytes) = rustgis_engine::cmd::items::item_bytes(&mut s, "stl", &json!({"heightField": "h"})).unwrap();
        let tris = stl_triangles(&bytes);
        // Both shapes are convex, so the mean of the corners is inside.
        let corners: Vec<[f64; 3]> = tris.iter().flat_map(|(_, v)| v.iter().map(|p| p.map(f64::from))).collect();
        let centre: [f64; 3] = std::array::from_fn(|k| corners.iter().map(|p| p[k]).sum::<f64>() / corners.len() as f64);
        assert!(centre[2] < 0.0);
        for (n, v) in &tris {
            let (a, b, c) = (v[0].map(f64::from), v[1].map(f64::from), v[2].map(f64::from));
            let (u, w) = ([b[0] - a[0], b[1] - a[1], b[2] - a[2]], [c[0] - a[0], c[1] - a[1], c[2] - a[2]]);
            let cross = [u[1] * w[2] - u[2] * w[1], u[2] * w[0] - u[0] * w[2], u[0] * w[1] - u[1] * w[0]];
            let winding: f64 = (0..3).map(|k| cross[k] * f64::from(n[k])).sum();
            assert!(winding > 0.0, "normal follows the winding");
            let out: f64 = (0..3).map(|k| ((a[k] + b[k] + c[k]) / 3.0 - centre[k]) * f64::from(n[k])).sum();
            assert!(out > 0.0, "normal points outward: {n:?}");
        }
    }
}

#[test]
fn stl_refuses_coordinates_beyond_f32_and_all_flat_layers() {
    let mut s = mesh_session(json!([mesh_feature(square(0.0, false), 1e39)]));
    let e = rustgis_engine::cmd::items::item_bytes(&mut s, "stl", &json!({"heightField": "h"})).unwrap_err();
    assert!(e.contains("too large for a 32-bit"), "{e}");
    // A layer whose triangles are all flat says so, not "no polygons".
    let mut flat = mesh_session(json!([mesh_feature(
        json!({"type": "Polygon", "coordinates": [[[0.0, 0.0], [0.01, 0.0], [0.02, 0.0], [0.0, 0.0]]]}),
        0.0
    )]));
    let e = rustgis_engine::cmd::items::item_bytes(&mut flat, "stl", &json!({"heightField": "h"})).unwrap_err();
    assert!(e.contains("zero height"), "{e}");
    // So does one of zero-height solids, which STL can't hold as flat sheets; OBJ still writes them.
    let mut sheets = mesh_session(json!([mesh_feature(square(0.0, false), 0.0)]));
    let e = rustgis_engine::cmd::items::item_bytes(&mut sheets, "stl", &json!({"heightField": "h"})).unwrap_err();
    assert!(e.contains("zero height"), "{e}");
    assert!(rustgis_engine::cmd::items::item_bytes(&mut sheets, "obj", &json!({"heightField": "h"})).is_ok());
}

#[test]
fn stl_of_lines_only_says_why_there_is_nothing() {
    let mut s = mesh_session(json!([mesh_feature(json!({"type": "LineString", "coordinates": [[0.0, 0.0], [0.01, 0.0]]}), 5.0)]));
    let e = rustgis_engine::cmd::items::item_bytes(&mut s, "stl", &json!({"heightField": "h"})).unwrap_err();
    assert!(e.contains("not lines"), "{e}");
    assert!(rustgis_engine::cmd::items::item_bytes(&mut s, "obj", &json!({"heightField": "h"})).is_ok());
}

#[test]
fn stl_fans_a_cap_past_the_triangulator_limit_and_says_so() {
    // A circle of 5001 vertices is past the triangulator's limit, so its cap is fanned. It has a hole too.
    let mut ring: Vec<[f64; 2]> = (0..5001)
        .map(|i| {
            let a = i as f64 * std::f64::consts::TAU / 5001.0;
            [0.01 * a.cos(), 0.01 * a.sin()]
        })
        .collect();
    let first = ring[0];
    ring.push(first);
    let hole = json!([[0.001, -0.001], [0.002, -0.001], [0.002, 0.001], [0.001, 0.001], [0.001, -0.001]]);
    let mut s = mesh_session(json!([mesh_feature(json!({"type": "Polygon", "coordinates": [ring, hole]}), 30.0)]));
    let (_, bytes) = rustgis_engine::cmd::items::item_bytes(&mut s, "stl", &json!({"heightField": "h"})).unwrap();
    assert!(!stl_triangles(&bytes).is_empty());
    let said = |part: &str| s.notices.iter().any(|n| n.text.contains(part));
    assert!(said("1 polygon cap(s) couldn't be triangulated"));
    assert!(said("holes may be filled"));
}

/// A polygon the triangulator can only finish as a fan: a hole sharing the outer ring's whole left
/// side (the geom crate's `a_ring_left_with_no_ear_is_finished_as_a_fan_and_says_so`), in degrees.
fn fan_polygon() -> Value {
    json!({"type": "Polygon", "coordinates": [
        [[0.0, 0.0], [0.04, 0.0], [0.04, 0.04], [0.0, 0.04], [0.0, 0.0]],
        [[0.0, 0.0], [0.03, 0.02], [0.0, 0.04], [0.0, 0.0]]]})
}

#[test]
fn three_d_exports_count_internal_fans_with_the_others_and_clean_caps_say_nothing() {
    for kind in ["obj", "stl"] {
        // A cap the triangulator can only finish as a fan is reported like one it gave up on.
        let mut s = mesh_session(json!([mesh_feature(fan_polygon(), 30.0), mesh_feature(square(0.0, false), 30.0)]));
        rustgis_engine::cmd::items::item_bytes(&mut s, kind, &json!({"heightField": "h"})).unwrap();
        let said = |part: &str| s.notices.iter().any(|n| n.text.contains(part));
        assert!(said("1 polygon cap(s) couldn't be triangulated"), "{kind}: {:?}", s.notices);
        // Clean caps give no such notice.
        let mut clean = mesh_session(json!([mesh_feature(square(0.0, false), 30.0)]));
        rustgis_engine::cmd::items::item_bytes(&mut clean, kind, &json!({"heightField": "h"})).unwrap();
        assert!(!clean.notices.iter().any(|n| n.text.contains("couldn't be triangulated")), "{kind}: {:?}", clean.notices);
    }
}

#[test]
fn web_scene_fans_caps_it_cannot_triangulate_and_says_so() {
    let dir = std::env::temp_dir().join(format!("rustgis-scene-fans-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("scene.gltf").display().to_string();
    // One cap past the triangulator's limit (5001 vertices) and one it finishes as a fan: two caps, one notice.
    let big: Vec<[f64; 2]> = (0..5001)
        .map(|i| {
            let a = i as f64 * std::f64::consts::TAU / 5001.0;
            [0.01 * a.cos(), 0.01 * a.sin()]
        })
        .collect();
    let mut s = mesh_session(json!([
        mesh_feature(json!({"type": "Polygon", "coordinates": [big]}), 30.0),
        mesh_feature(fan_polygon(), 30.0),
        mesh_feature(square(0.0, false), 30.0),
    ]));
    s.run("share.webScene", &json!({"path": path})).unwrap();
    let said: Vec<&str> = s.notices.iter().map(|n| n.text.as_str()).filter(|t| t.contains("couldn't be triangulated")).collect();
    assert_eq!(said.len(), 1, "{:?}", s.notices);
    assert!(said[0].starts_with("2 polygon cap(s) couldn't be triangulated"), "{said:?}");
    // A clean scene says nothing about caps.
    let mut clean = mesh_session(json!([mesh_feature(square(0.0, false), 30.0)]));
    clean.run("share.webScene", &json!({"path": path})).unwrap();
    assert!(!clean.notices.iter().any(|n| n.text.contains("couldn't be triangulated")), "{:?}", clean.notices);
    // On its own (with a hole it can't use), the oversized polygon is in the scene as a fan over
    // its outer ring: 4999 triangles, and only the ring's 5001 positions (the layer isn't extruded,
    // so the cap's are all there are), all on the circle, none of the hole's.
    let hole = [[0.001, 0.001], [0.002, 0.001], [0.0015, 0.002], [0.001, 0.001]];
    let mut holed = mesh_session(json!([mesh_feature(json!({"type": "Polygon", "coordinates": [big, hole]}), 30.0)]));
    holed.run("share.webScene", &json!({"path": path})).unwrap();
    let said: Vec<&str> = holed.notices.iter().map(|n| n.text.as_str()).filter(|t| t.contains("couldn't be triangulated")).collect();
    assert!(matches!(said[..], [t] if t.starts_with("1 polygon cap(s) couldn't be triangulated")), "{:?}", holed.notices);
    let g: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let prim = &g["meshes"][0]["primitives"][0];
    let accessor = |i: &Value| &g["accessors"][i.as_u64().unwrap() as usize];
    assert_eq!(accessor(&prim["indices"])["count"], 4999 * 3);
    let at = accessor(&prim["attributes"]["POSITION"]);
    assert_eq!(at["count"], 5001);
    let uri = g["buffers"][0]["uri"].as_str().unwrap();
    let bytes = {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.decode(uri.split_once(",").unwrap().1).unwrap()
    };
    // The indices are the fan from the ring's first vertex, wound to face up (+y) for this
    // counter-clockwise ring: (0, i, i + 1).
    let ia = accessor(&prim["indices"]);
    let iv = &g["bufferViews"][ia["bufferView"].as_u64().unwrap() as usize];
    let istart = (iv["byteOffset"].as_u64().unwrap_or(0) + ia["byteOffset"].as_u64().unwrap_or(0)) as usize;
    let indices: Vec<u32> = bytes[istart..istart + 4999 * 3 * 4].chunks(4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).collect();
    let fan: Vec<u32> = (1..5000u32).flat_map(|i| [0, i, i + 1]).collect();
    assert_eq!(indices, fan);
    let view = &g["bufferViews"][at["bufferView"].as_u64().unwrap() as usize];
    let start = (view["byteOffset"].as_u64().unwrap_or(0) + at["byteOffset"].as_u64().unwrap_or(0)) as usize;
    let xz: Vec<(f64, f64)> = bytes[start..start + 5001 * 12]
        .chunks(12)
        .map(|v| {
            let f = |o: usize| f64::from(f32::from_le_bytes(v[o..o + 4].try_into().unwrap()));
            (f(0), f(8))
        })
        .collect();
    // Each position is its source vertex, in order: metres east (x) and south (z) of the map's centre.
    let c = holed.map().center_lonlat();
    let (origin, k) = (rustgis_geom::lonlat_to_merc(c), c.y.to_radians().cos().abs().max(0.01));
    for (i, (x, z)) in xz.iter().enumerate() {
        let q = rustgis_geom::lonlat_to_merc(rustgis_geom::Coord::new(big[i][0], big[i][1]));
        let (ex, ez) = ((q.x - origin.x) * k, -(q.y - origin.y) * k);
        assert!((x - ex).abs() < 0.125 && (z - ez).abs() < 0.125, "vertex {i}: ({x}, {z}), not ({ex}, {ez})");
    }
    // And every triangle faces up: its normal, (b - a) × (c - a), has a positive y.
    for t in indices.chunks(3) {
        let [a, b, c] = [t[0], t[1], t[2]].map(|n| xz[n as usize]);
        let (u, v) = ((b.0 - a.0, b.1 - a.1), (c.0 - a.0, c.1 - a.1));
        assert!(u.1 * v.0 - u.0 * v.1 > 0.0, "{t:?} faces down");
    }
    // Features too far from the centre for 32-bit positions (a polygon, a line) are left out and
    // said, not written as infinity.
    let far = json!({"type": "Polygon", "coordinates": [[[1e40, 0.0], [1e40, 0.01], [1.01e40, 0.0], [1e40, 0.0]]]});
    let far_line = json!({"type": "LineString", "coordinates": [[0.0, 0.0], [1e40, 0.0]]});
    let mut s = mesh_session(json!([mesh_feature(far, 30.0), mesh_feature(far_line, 30.0), mesh_feature(square(0.0, false), 30.0)]));
    s.run("share.webScene", &json!({"path": path})).unwrap();
    assert!(
        s.notices.iter().any(|n| n.text == "2 feature(s) left out of the scene: a coordinate is too far from the map's centre"
            && n.loss() == Some(rustgis_data::loss::LossCode::DroppedFeature)),
        "{:?}",
        s.notices
    );
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(serde_json::from_str::<Value>(&text).is_ok() && !text.contains("null"), "{text}");
    // A far ring the scene wouldn't draw anyway (two vertices) isn't counted as left out for it.
    let flat_far = json!({"type": "Polygon", "coordinates": [[[1e40, 0.0], [0.0, 0.01], [1e40, 0.0]]]});
    let mut s = mesh_session(json!([mesh_feature(flat_far, 30.0), mesh_feature(square(0.0, false), 30.0)]));
    s.run("share.webScene", &json!({"path": path})).unwrap();
    assert!(!s.notices.iter().any(|n| n.text.contains("left out of the scene")), "{:?}", s.notices);
    let _ = std::fs::remove_dir_all(dir);
}

/// The y of every position in a glTF written by `share.webScene` (its first accessor of
/// positions), in the order written.
fn gltf_heights(path: &str) -> Vec<f64> {
    let g: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let prim = &g["meshes"][0]["primitives"][0];
    let at = &g["accessors"][prim["attributes"]["POSITION"].as_u64().unwrap() as usize];
    let uri = g["buffers"][0]["uri"].as_str().unwrap();
    let bytes = {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.decode(uri.split_once(",").unwrap().1).unwrap()
    };
    let view = &g["bufferViews"][at["bufferView"].as_u64().unwrap() as usize];
    let start = (view["byteOffset"].as_u64().unwrap_or(0) + at["byteOffset"].as_u64().unwrap_or(0)) as usize;
    let count = at["count"].as_u64().unwrap() as usize;
    bytes[start..start + count * 12].chunks(12).map(|v| f64::from(f32::from_le_bytes(v[4..8].try_into().unwrap()))).collect()
}

#[test]
fn a_raised_part_stands_on_its_base_in_a_web_scene() {
    let dir = std::env::temp_dir().join(format!("rustgis-gltf-base-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("scene.gltf").display().to_string();
    let scene = |base: f64| {
        let mut s = mesh_session(json!([mesh_feature(square(0.0, false), 30.0)]));
        if let Some(l) = s.map_mut().layers.first_mut() {
            l.extrusion = Some(rustgis_map::effects::Extrusion { field: Some("h".into()), base, ..Default::default() });
        }
        s.run("share.webScene", &json!({"path": path})).unwrap();
        gltf_heights(&path)
    };
    // The cap (written first, one position per corner of the ring) sits on the walls' top; the
    // walls run from the base.
    let raised = scene(20.0);
    let (cap, walls) = raised.split_at(raised.len() - 16);
    assert!(cap.iter().all(|y| *y == 50.0), "cap at base + height: {cap:?}");
    assert_eq!(walls.iter().cloned().fold(f64::MAX, f64::min), 20.0, "wall foot at the base");
    assert_eq!(walls.iter().cloned().fold(f64::MIN, f64::max), 50.0, "wall top at base + height");
    // With no base the walls stand on the ground and the cap at the height, as before.
    let grounded = scene(0.0);
    assert_eq!(grounded.iter().cloned().fold(f64::MAX, f64::min), 0.0);
    assert_eq!(grounded.iter().cloned().fold(f64::MIN, f64::max), 30.0);
    // A base at the cap leaves no room for the height: the top stays within it.
    assert_eq!(scene(1e9).iter().cloned().fold(f64::MIN, f64::max), 1e6);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn layer_meshes_report_single_vertex_lines_and_skip_heights_of_empty_features() {
    // A one-vertex line part is left out and said; a feature without geometry draws nothing, so
    // its unusable height isn't counted as defaulted.
    let mut s = mesh_session(json!([
        mesh_feature(square(0.0, false), 30.0),
        mesh_feature(json!({"type": "LineString", "coordinates": [[0.0, 0.02]]}), 5.0),
        {"type": "Feature", "geometry": null, "properties": {"h": "tall"}},
    ]));
    for kind in ["obj", "stl"] {
        s.notices.clear();
        rustgis_engine::cmd::items::item_bytes(&mut s, kind, &json!({"heightField": "h"})).unwrap();
        let said = |part: &str| s.notices.iter().any(|n| n.text.contains(part));
        assert!(
            s.notices.iter().any(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedGeometry)
                && n.text == "Skipped 1 line part(s) with a single vertex"),
            "{kind}: {:?}",
            s.notices
        );
        assert!(!said("default height"), "{kind}");
    }
    // A layer whose only line has one vertex says why STL has nothing.
    let mut lines = mesh_session(json!([mesh_feature(json!({"type": "LineString", "coordinates": [[0.0, 0.0]]}), 5.0)]));
    let e = rustgis_engine::cmd::items::item_bytes(&mut lines, "stl", &json!({"heightField": "h"})).unwrap_err();
    assert!(e.contains("not lines"), "{e}");
}

#[test]
fn layer_meshes_say_what_they_leave_out_or_default() {
    // Count a hole of two vertices and a short polygon part. Empty rings and
    // parts contain nothing to lose. A nonnumeric height takes the default.
    let two_vertex_hole = json!({"type": "Polygon", "coordinates": [
        [[0.0, 0.0], [0.01, 0.0], [0.01, 0.01], [0.0, 0.01], [0.0, 0.0]],
        [[0.002, 0.002], [0.003, 0.003], [0.002, 0.002]], []]});
    use rustgis_data::loss::LossCode;
    let short = json!({"type": "MultiPolygon", "coordinates": [[[[0.04, 0.0], [0.05, 0.01], [0.04, 0.0]]], []]});
    let mut s = mesh_session(json!([
        mesh_feature(two_vertex_hole, 30.0),
        mesh_feature(short, 30.0),
        {"type": "Feature", "geometry": square(0.02, false), "properties": {"h": "tall"}},
    ]));
    for kind in ["obj", "stl"] {
        s.notices.clear();
        rustgis_engine::cmd::items::item_bytes(&mut s, kind, &json!({"heightField": "h"})).unwrap();
        for (prefix, code) in [
            ("Dropped 1 hole(s)", Some(LossCode::DroppedRing)),
            ("Skipped 1 polygon(s)", Some(LossCode::DroppedGeometry)),
            ("1 feature(s) without a numeric height", None),
        ] {
            assert!(s.notices.iter().any(|n| n.text.starts_with(prefix) && n.loss() == code), "{kind}: {:?}", s.notices);
        }
    }
    // Clean input says neither, for OBJ or STL.
    let mut clean = mesh_session(json!([mesh_feature(square(0.0, false), 30.0)]));
    rustgis_engine::cmd::items::item_bytes(&mut clean, "obj", &json!({"heightField": "h"})).unwrap();
    rustgis_engine::cmd::items::item_bytes(&mut clean, "stl", &json!({"heightField": "h"})).unwrap();
    assert!(clean.notices.iter().all(|n| n.loss().is_none() && !n.text.contains("default height")), "{:?}", clean.notices);
}
