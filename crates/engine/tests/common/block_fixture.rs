//! Blocks over made-up DEMs, and the models `map.exportBlock` writes of them, read back.

use super::{Session, world};
use rustgis_data::loss::LossCode;
use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
use serde_json::{Value, json};

pub fn out(name: &str) -> String {
    let dir = std::env::temp_dir().join("rustgis-block-model");
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name).to_string_lossy().into_owned()
}

/// A GLB's JSON and binary chunk, its header and chunk lengths checked.
pub fn read_glb(bytes: &[u8]) -> (Value, Vec<u8>) {
    let u32_at = |i: usize| u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap()) as usize;
    assert_eq!(&bytes[0..4], b"glTF");
    assert_eq!(u32_at(4), 2);
    assert_eq!(u32_at(8), bytes.len(), "the header's length is the file's");
    let json_len = u32_at(12);
    assert_eq!(&bytes[16..20], b"JSON");
    assert!(json_len.is_multiple_of(4));
    let doc: Value = serde_json::from_slice(&bytes[20..20 + json_len]).unwrap();
    let bin_at = 20 + json_len;
    let bin_len = u32_at(bin_at);
    assert_eq!(&bytes[bin_at + 4..bin_at + 8], b"BIN\0");
    assert_eq!(bin_at + 8 + bin_len, bytes.len());
    (doc, bytes[bin_at + 8..].to_vec())
}

/// Accessor `i`'s floats (positions, normals, texture coordinates), its view checked to lie in
/// the buffer.
pub fn floats(doc: &Value, bin: &[u8], i: u64) -> Vec<f32> {
    let a = &doc["accessors"][i as usize];
    let v = &doc["bufferViews"][a["bufferView"].as_u64().unwrap() as usize];
    let (off, len) = (v["byteOffset"].as_u64().unwrap() as usize, v["byteLength"].as_u64().unwrap() as usize);
    assert!(off.is_multiple_of(4) && off + len <= bin.len());
    let width = match a["type"].as_str().unwrap() {
        "VEC3" => 3,
        "VEC2" => 2,
        _ => 1,
    };
    assert_eq!(len, a["count"].as_u64().unwrap() as usize * width * 4);
    bin[off..off + len].chunks(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect()
}

/// Mesh `m`'s positions (x, y, z) and triangle count.
pub fn mesh(doc: &Value, bin: &[u8], m: usize) -> (Vec<[f32; 3]>, usize) {
    let prim = &doc["meshes"][m]["primitives"][0];
    let pos = floats(doc, bin, prim["attributes"]["POSITION"].as_u64().unwrap());
    let a = &doc["accessors"][prim["attributes"]["POSITION"].as_u64().unwrap() as usize];
    let pts: Vec<[f32; 3]> = pos.chunks(3).map(|c| [c[0], c[1], c[2]]).collect();
    // The bounds glTF requires of positions are the positions' own.
    for c in 0..3 {
        let lo = pts.iter().map(|p| p[c]).fold(f32::MAX, f32::min);
        let hi = pts.iter().map(|p| p[c]).fold(f32::MIN, f32::max);
        assert_eq!((a["min"][c].as_f64().unwrap() as f32, a["max"][c].as_f64().unwrap() as f32), (lo, hi));
    }
    let idx = &doc["accessors"][prim["indices"].as_u64().unwrap() as usize];
    let count = idx["count"].as_u64().unwrap() as usize;
    assert_eq!(count % 3, 0);
    (pts, count / 3)
}

/// The cells a side of [`dem`]'s rasters, and their size in metres.
pub const N: u32 = 150;
pub const CELL: f64 = 30.0;
/// A box 3 km a side with its corners on the centres of [`dem`]'s cells: columns and rows 20 to 120.
pub const BOX: [f64; 4] = [615.0, 885.0, 3615.0, 3885.0];

/// A 30 m DEM at the equator, where a Web Mercator unit is a metre: `height` of each column and row.
pub fn dem(name: &str, height: impl Fn(u32, u32) -> f32) -> String {
    let gt = GeoTransform { origin_x: 0.0, origin_y: f64::from(N) * CELL, pixel_width: CELL, pixel_height: -CELL };
    written(name, (N, N), gt, Crs::WebMercator, height)
}

pub fn written(name: &str, (w, h): (u32, u32), gt: GeoTransform, crs: Crs, height: impl Fn(u32, u32) -> f32) -> String {
    let values = (0..w * h).map(|i| height(i % w, i / w)).collect();
    let r = Raster::new("dem", w, h, vec![values], gt, crs, Some(-9999.0), ColorHint::Gray, "Float32").unwrap();
    let dir = std::path::PathBuf::from(out(&format!("{name}-{}", std::process::id())));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("dem.tif");
    rustgis_data::raster::cogwrite::write_file(&r, 0, &path).unwrap();
    path.display().to_string()
}

/// A map with the DEM at `path` as its terrain, not exaggerated, and a block over `extent` based
/// `depth` metres down.
pub fn block_over(path: &str, extent: [f64; 4], depth: f64) -> Session {
    let mut s = world();
    s.run("layer.addData", &json!({"path": path})).unwrap();
    s.run("map.terrain", &json!({"layer": "dem", "exaggeration": 1, "block": {"extent": extent, "depth": depth}})).unwrap();
    s
}

/// The ground's vertices of the block exported with `params`, and what the command answered.
pub fn ground(s: &mut Session, name: &str, mut params: Value) -> (Vec<[f32; 3]>, Value) {
    params["path"] = json!(out(name));
    params["texture"] = json!(256);
    let answer = s.run("map.exportBlock", &params).unwrap();
    let (doc, bin) = read_glb(&std::fs::read(out(name)).unwrap());
    (mesh(&doc, &bin, 0).0, answer)
}

/// The notices given since `mark` that hold `text`.
pub fn said(s: &Session, mark: u64, text: &str) -> usize {
    s.notices_since(mark).iter().filter(|n| n.text.contains(text)).count()
}

/// How many notices since `mark` report the loss `code`.
pub fn lost(s: &Session, mark: u64, code: LossCode) -> usize {
    s.notices_since(mark).iter().filter(|n| n.loss() == Some(code)).count()
}
