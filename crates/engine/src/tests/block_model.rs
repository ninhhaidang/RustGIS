//! `map.exportBlock` (#2319): a block diagram written as a glTF model.

use base64::Engine as _;
use serde_json::{Value, json};

use super::{dem_b64, world};

/// The DEM's corners (10–10.04° E, 45–45.04° N) in Web Mercator, about x 1113195–1117648 and
/// y 5621521–5627821: a box inside them.
const INSIDE: [f64; 4] = [1_114_000.0, 5_622_000.0, 1_116_000.0, 5_625_000.0];

fn out(name: &str) -> String {
    let dir = std::env::temp_dir().join("rustgis-block-model");
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name).to_string_lossy().into_owned()
}

/// A session with the test DEM and a block over `INSIDE`, exaggerated twice; and the DEM's name.
pub(in crate::tests) fn blocked() -> (crate::Session, String) {
    let mut s = world();
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": dem_b64()})).unwrap();
    let dem = s.map().layers.iter().find(|l| l.is_raster()).map(|l| l.name.clone()).unwrap();
    s.run("map.terrain", &json!({"layer": dem, "exaggeration": 2, "block": {"extent": INSIDE, "depth": 50, "walls": "#806040"}})).unwrap();
    (s, dem)
}

/// A GLB's JSON and binary chunk, its header and chunk lengths checked.
fn read_glb(bytes: &[u8]) -> (Value, Vec<u8>) {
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
fn floats(doc: &Value, bin: &[u8], i: u64) -> Vec<f32> {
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
fn mesh(doc: &Value, bin: &[u8], m: usize) -> (Vec<[f32; 3]>, usize) {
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

#[test]
fn a_block_is_exported_as_a_glb_with_the_map_as_its_texture_and_walls_meeting_the_ground() {
    let (mut s, dem) = blocked();
    let path = out("block.glb");
    let v = s.run("map.exportBlock", &json!({"path": path, "texture": 512})).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    assert_eq!(v["bytes"].as_u64(), Some(bytes.len() as u64));
    let (doc, bin) = read_glb(&bytes);
    assert_eq!(doc["asset"]["version"], "2.0");
    let names: Vec<&str> = doc["meshes"].as_array().unwrap().iter().filter_map(|m| m["name"].as_str()).collect();
    assert_eq!(names, ["Ground", "Walls", "Base"]);
    // The texture: a PNG as wide as asked on the box's longer side (3000 m north–south, 2000 m
    // east–west in Web Mercator units).
    let image = &doc["bufferViews"][doc["images"][0]["bufferView"].as_u64().unwrap() as usize];
    let off = image["byteOffset"].as_u64().unwrap() as usize;
    assert_eq!(&bin[off..off + 8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(v["texture"], json!([341, 512]));
    assert_eq!(doc["materials"][0]["pbrMetallicRoughness"]["baseColorTexture"]["index"], 0);
    // The ground's corners stand at the DEM's height there, exaggerated.
    let raster = s.map().layer_by_name(&dem).and_then(|l| l.raster.as_ref()).and_then(|r| r.preview_ok("test fixture").cloned()).unwrap();
    let (ground, _) = mesh(&doc, &bin, 0);
    let (nx, ny) = (v["grid"][0].as_u64().unwrap() as usize, v["grid"][1].as_u64().unwrap() as usize);
    assert_eq!(ground.len(), (nx + 1) * (ny + 1));
    let [x0, y0, x1, y1] = INSIDE;
    for (i, j, m) in [(0, 0, (x0, y1)), (nx, 0, (x1, y1)), (0, ny, (x0, y0)), (nx, ny, (x1, y0))] {
        let want = rustgis_render::terrain::dem_height(&raster, rustgis_geom::Coord::new(m.0, m.1)).unwrap() * 2.0;
        let got = ground[j * (nx + 1) + i][1];
        assert!((f64::from(got) - want).abs() < 0.01, "corner {i}, {j}: {got} vs {want}");
    }
    // South-west corner at the origin, north toward -z, metres scaled as at the centre.
    let (sw, ne) = (ground[ny * (nx + 1)], ground[nx]);
    assert_eq!((sw[0], sw[2]), (0.0, 0.0));
    assert!(ne[0] > 1000.0 && ne[2] < -1500.0 && ne[0] < 2000.0 && ne[2] > -3000.0, "{ne:?}");
    // Every wall vertex above the base is one of the ground's: no gap between them.
    let (walls, wall_tris) = mesh(&doc, &bin, 1);
    let (base, base_tris) = mesh(&doc, &bin, 2);
    let floor = base[0][1];
    assert!(base.iter().all(|p| p[1] == floor) && base_tris == 2);
    let lowest = ground.iter().map(|p| p[1]).fold(f32::MAX, f32::min);
    assert!(((lowest - floor) - 100.0).abs() < 0.01, "the base is the depth below the lowest ground, exaggerated");
    let on_ground: std::collections::HashSet<[u32; 3]> = ground.iter().map(|p| p.map(f32::to_bits)).collect();
    let tops: Vec<&[f32; 3]> = walls.iter().filter(|p| p[1] != floor).collect();
    assert!(!tops.is_empty() && tops.iter().all(|p| on_ground.contains(&p.map(f32::to_bits))));
    assert_eq!(wall_tris, 2 * 2 * (nx + ny), "two triangles a cell along each of the four sides");
    // The walls' colour, linear as glTF takes it (#806040 in sRGB).
    let c = &doc["materials"][1]["pbrMetallicRoughness"]["baseColorFactor"];
    assert!((c[0].as_f64().unwrap() - 0.2158).abs() < 1e-3 && c[3] == 1.0, "{c}");
    // Triangles index positions that exist.
    let idx = &doc["accessors"][doc["meshes"][0]["primitives"][0]["indices"].as_u64().unwrap() as usize];
    let view = &doc["bufferViews"][idx["bufferView"].as_u64().unwrap() as usize];
    let off = view["byteOffset"].as_u64().unwrap() as usize;
    let len = view["byteLength"].as_u64().unwrap() as usize;
    assert!(bin[off..off + len].chunks(4).all(|c| (u32::from_le_bytes(c.try_into().unwrap()) as usize) < ground.len()));
}

#[test]
fn a_block_is_exported_as_gltf_with_its_buffer_embedded() {
    let (mut s, _) = blocked();
    let path = out("block.gltf");
    s.run("map.exportBlock", &json!({"path": path, "texture": 256})).unwrap();
    let doc: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let uri = doc["buffers"][0]["uri"].as_str().unwrap();
    let data =
        base64::engine::general_purpose::STANDARD.decode(uri.strip_prefix("data:application/octet-stream;base64,").unwrap()).unwrap();
    assert_eq!(doc["buffers"][0]["byteLength"].as_u64(), Some(data.len() as u64));
    let (ground, tris) = mesh(&doc, &data, 0);
    assert!(tris > 0 && !ground.is_empty());
}

#[test]
fn exporting_a_block_is_refused_without_one_and_with_wrong_settings() {
    let mut s = world();
    let e = s.run("map.exportBlock", &json!({"path": out("none.glb")})).unwrap_err();
    assert!(e.contains("no terrain"), "{e}");
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": dem_b64()})).unwrap();
    let dem = s.map().layers.iter().find(|l| l.is_raster()).map(|l| l.name.clone()).unwrap();
    s.run("map.terrain", &json!({"layer": dem})).unwrap();
    let e = s.run("map.exportBlock", &json!({"path": out("none.glb")})).unwrap_err();
    assert!(e.contains("no block diagram"), "{e}");
    s.run("map.terrain", &json!({"block": {}})).unwrap();
    assert!(s.run("map.exportBlock", &json!({})).unwrap_err().contains("path is required"));
    assert!(s.run("map.exportBlock", &json!({"path": out("block.obj")})).unwrap_err().contains(".glb"));
    for bad in [json!(100), json!(9000), json!("big")] {
        let e = s.run("map.exportBlock", &json!({"path": out("bad.glb"), "texture": bad})).unwrap_err();
        assert!(e.contains("texture"), "{bad}: {e}");
    }
    assert!(!std::path::Path::new(&out("none.glb")).exists() && !std::path::Path::new(&out("bad.glb")).exists());
}

#[test]
fn the_texture_leaves_out_the_views_weather_and_camera_effects() {
    let (mut s, _) = blocked();
    let (plain, fogged) = (out("plain.glb"), out("fogged.glb"));
    s.run("map.exportBlock", &json!({"path": plain, "texture": 256})).unwrap();
    let fx = &mut s.map_mut().view.effects;
    (fx.weather, fx.vignette, fx.grain) = (rustgis_map::view::Weather::Fog, true, true);
    s.run("map.exportBlock", &json!({"path": fogged, "texture": 256})).unwrap();
    assert_eq!(std::fs::read(&plain).unwrap(), std::fs::read(&fogged).unwrap(), "fog, vignette and grain stay out of the model");
    assert_eq!(s.map().view.effects.weather, rustgis_map::view::Weather::Fog, "the map keeps its weather");
}

#[test]
fn a_round_block_is_exported_as_its_box_with_a_notice_and_a_box_with_none() {
    let (mut s, _) = blocked();
    let round = |s: &crate::Session, mark| s.notices_since(mark).iter().filter(|n| n.text.contains("is round")).count();
    let mark = s.notice_mark();
    s.run("map.exportBlock", &json!({"path": out("box.glb"), "texture": 256})).unwrap();
    assert_eq!(round(&s, mark), 0, "{:?}", s.notices_since(mark));
    s.run("map.terrain", &json!({"block": {"extent": INSIDE, "shape": "circle"}})).unwrap();
    let mark = s.notice_mark();
    s.run("map.exportBlock", &json!({"path": out("round.glb"), "texture": 256})).unwrap();
    assert_eq!(round(&s, mark), 1, "{:?}", s.notices_since(mark));
}

#[test]
fn a_round_blocks_model_is_the_box_round_its_circle_based_below_all_of_its_ground() {
    let (mut s, _) = blocked();
    let meshes = |s: &mut crate::Session, block: Value, name: &str| {
        s.run("map.terrain", &json!({"block": block})).unwrap();
        s.run("map.exportBlock", &json!({"path": out(name), "texture": 256})).unwrap();
        let (doc, bin) = read_glb(&std::fs::read(out(name)).unwrap());
        (0..3).map(|m| mesh(&doc, &bin, m).0).collect::<Vec<_>>()
    };
    let round = meshes(&mut s, json!({"extent": INSIDE, "shape": "circle", "depth": 50}), "round_box.glb");
    // The circle's box: as wide as INSIDE, as tall, centred.
    let [x0, y0, x1, y1] = INSIDE;
    let (cy, r) = ((y0 + y1) / 2.0, (x1 - x0) / 2.0);
    let square = meshes(&mut s, json!({"extent": [x0, cy - r, x1, cy + r], "shape": "box", "depth": 50}), "square.glb");
    // The ground outside the circle is in the model, so its base is the box's, below all of it:
    // no wall runs up from the ground to a base taken from the circle's ground only.
    assert_eq!(round, square);
    let floor = round[2][0][1];
    let lowest = round[0].iter().map(|p| p[1]).fold(f32::MAX, f32::min);
    assert!(((lowest - floor) - 100.0).abs() < 0.01 && round[1].iter().all(|p| p[1] >= floor), "{lowest} {floor}");
}

/// Where unit A (west) meets unit B (east) on the walls layer of [`by_units`], in degrees east.
const CONTACT_LON: f64 = 10.016;

/// [`blocked`] with its walls coloured by a polygon layer: unit A solid red west of
/// [`CONTACT_LON`], unit B solid blue with level black hatch lines east of it; with a lake (east
/// of 10.02 E, north of 45.01 N) as the terrain's water, shown in the walls' section, when `lake`.
fn by_units(lake: bool) -> crate::Session {
    let (mut s, dem) = blocked();
    let add = |s: &mut crate::Session, file: &str, gj: Value| {
        let data = base64::engine::general_purpose::STANDARD.encode(gj.to_string().as_bytes());
        s.run("layer.addDataBytes", &json!({"fileName": file, "data": data})).unwrap();
        let stem = file.trim_end_matches(".geojson");
        s.map().layers.iter().find(|l| l.name.starts_with(stem)).map(|l| l.name.clone()).unwrap()
    };
    let rect = |x0: f64, y0: f64, x1: f64, y1: f64| json!([[[x0, y0], [x1, y0], [x1, y1], [x0, y1], [x0, y0]]]);
    let feature =
        |props: Value, ring: Value| json!({"type": "Feature", "properties": props, "geometry": {"type": "Polygon", "coordinates": ring}});
    let units = json!({"type": "FeatureCollection", "features": [
        feature(json!({"u": "A"}), rect(9.9, 44.9, CONTACT_LON, 45.1)),
        feature(json!({"u": "B"}), rect(CONTACT_LON, 44.9, 10.1, 45.1)),
    ]});
    let geo = add(&mut s, "units.geojson", units);
    s.run("layer.symbology", &json!({"layer": geo, "type": "unique", "field": "u"})).unwrap();
    s.run("layer.fillLayers", &json!({"layer": geo, "value": "A", "fills": [{"color": "#FF0000", "pattern": "solid"}]})).unwrap();
    let b_fills =
        json!([{"color": "#0000FF", "pattern": "solid"}, {"color": "#000000", "pattern": "hatch", "angle": 0, "spacing": 4, "width": 1}]);
    s.run("layer.fillLayers", &json!({"layer": geo, "value": "B", "fills": b_fills})).unwrap();
    let mut terrain = json!({"layer": dem, "block": {"walls": {"color": "#806040", "layer": geo}}});
    if lake {
        let lake = add(
            &mut s,
            "lake.geojson",
            json!({"type": "FeatureCollection", "features": [feature(json!({}), rect(10.02, 45.01, 10.1, 45.1))]}),
        );
        terrain["water"] = json!({"layer": lake});
        terrain["block"]["water"] = json!({"depth": 10});
    }
    s.run("map.terrain", &terrain).unwrap();
    s
}

/// The texture coordinates of primitive `p` of the walls (mesh 1), and its picture.
fn wall_side(doc: &Value, bin: &[u8], p: usize) -> (Vec<[f32; 2]>, rustgis_render::Pixmap) {
    let prim = &doc["meshes"][1]["primitives"][p];
    let uv = floats(doc, bin, prim["attributes"]["TEXCOORD_0"].as_u64().unwrap());
    let material = &doc["materials"][prim["material"].as_u64().unwrap() as usize];
    let texture = &doc["textures"][material["pbrMetallicRoughness"]["baseColorTexture"]["index"].as_u64().unwrap() as usize];
    let image = &doc["images"][texture["source"].as_u64().unwrap() as usize];
    assert_eq!(image["mimeType"], "image/png");
    let v = &doc["bufferViews"][image["bufferView"].as_u64().unwrap() as usize];
    let (off, len) = (v["byteOffset"].as_u64().unwrap() as usize, v["byteLength"].as_u64().unwrap() as usize);
    let picture = rustgis_render::Pixmap::decode_png(&bin[off..off + len]).unwrap();
    (uv.chunks(2).map(|c| [c[0], c[1]]).collect(), picture)
}

#[test]
fn walls_coloured_by_a_polygon_layer_get_a_picture_a_side_meeting_the_ground() {
    let mut s = by_units(false);
    let path = out("units.glb");
    let mark = s.notice_mark();
    let v = s.run("map.exportBlock", &json!({"path": path, "texture": 512})).unwrap();
    let notices: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(!notices.iter().any(|n| n.contains("plain colour") || n.contains("water") || n.contains("squeezed")), "{notices:?}");
    let (doc, bin) = read_glb(&std::fs::read(&path).unwrap());
    assert_eq!(doc["meshes"][1]["primitives"].as_array().map(Vec::len), Some(4), "a primitive a side");
    assert_eq!(doc["images"].as_array().map(Vec::len), Some(5), "the map and the four sides");
    let (ground, _) = mesh(&doc, &bin, 0);
    let on_ground: std::collections::HashSet<[u32; 3]> = ground.iter().map(|p| p.map(f32::to_bits)).collect();
    let floor = mesh(&doc, &bin, 2).0[0][1];
    let (nx, ny) = (v["grid"][0].as_u64().unwrap() as usize, v["grid"][1].as_u64().unwrap() as usize);
    let wide = ground[nx][0];
    let [x0, _, x1, _] = INSIDE;
    let contact = (rustgis_geom::lonlat_to_merc(rustgis_geom::Coord::new(CONTACT_LON, 45.0)).x - x0) / (x1 - x0);
    let (red, blue) = (|c: (u8, u8, u8)| c == (255, 0, 0), |c: (u8, u8, u8)| c == (0, 0, 255));
    let mut cells = 0;
    for (p, name) in ["South", "East", "North", "West"].iter().enumerate() {
        let prim = &doc["meshes"][1]["primitives"][p];
        assert_eq!(doc["materials"][prim["material"].as_u64().unwrap() as usize]["name"], format!("Walls {name}"));
        // Every vertex above the base is one of the ground's, bit for bit: no gap.
        let pos = floats(&doc, &bin, prim["attributes"]["POSITION"].as_u64().unwrap());
        let pts: Vec<[f32; 3]> = pos.chunks(3).map(|c| [c[0], c[1], c[2]]).collect();
        assert!(pts.iter().filter(|q| q[1] != floor).all(|q| on_ground.contains(&q.map(f32::to_bits))), "{name}");
        let idx = &doc["accessors"][prim["indices"].as_u64().unwrap() as usize];
        cells += idx["count"].as_u64().unwrap() as usize / 6;
        let (uv, picture) = wall_side(&doc, &bin, p);
        assert_eq!(uv.len(), pts.len());
        assert!(uv.iter().flatten().all(|c| (0.0..=1.0).contains(c)), "{name}: {uv:?}");
        // The feet along the last row, the side's highest ground along the first.
        assert!(uv.iter().zip(&pts).all(|(t, q)| (q[1] == floor) == (t[1] == 1.0)), "{name}");
        assert!(uv.iter().any(|t| t[1] == 0.0), "{name}");
        // Seen from outside, left to right: the south side west to east, the north east to west.
        for (t, q) in uv.iter().zip(&pts) {
            let x = q[0] / wide;
            match p {
                0 => assert!((t[0] - x).abs() < 1e-5, "{name}: {t:?} {q:?}"),
                2 => assert!((t[0] - (1.0 - x)).abs() < 1e-5, "{name}: {t:?} {q:?}"),
                _ => {}
            }
        }
        // The colours at known places: a column of unit A all red; one of B blue with black lines.
        let column = |u: f64| {
            let x = (u * f64::from(picture.width())) as u32;
            (0..picture.height()).filter_map(|y| picture.pixel(x, y)).map(|c| (c.red(), c.green(), c.blue())).collect::<Vec<_>>()
        };
        let in_a = |u: f64| column(u).iter().all(|c| red(*c));
        let in_b = |u: f64| {
            let col = column(u);
            !col.iter().any(|c| red(*c)) && col.iter().any(|c| blue(*c)) && col.iter().any(|c| c.2 < 64)
        };
        match p {
            // The south and north sides cross the contact; the west lies in A, the east in B.
            0 => assert!(in_a(contact / 2.0) && in_b((1.0 + contact) / 2.0), "{name}"),
            2 => assert!(in_b((1.0 - contact) / 2.0) && in_a(1.0 - contact / 2.0), "{name}"),
            1 => assert!(in_b(0.5), "{name}"),
            _ => assert!(in_a(0.5), "{name}"),
        }
    }
    assert_eq!(cells, 2 * (nx + ny), "a cell along each side, as plain walls have");
}

#[test]
fn walls_cutting_through_water_are_said_to_leave_its_section_out() {
    let mut s = by_units(true);
    let mark = s.notice_mark();
    s.run("map.exportBlock", &json!({"path": out("lake.glb"), "texture": 256})).unwrap();
    let said = s.notices_since(mark).iter().filter(|n| n.text.contains("run through water")).count();
    assert_eq!(said, 1, "{:?}", s.notices_since(mark));
}

#[test]
fn walls_too_tall_for_their_pictures_are_said_to_be_squeezed() {
    let mut s = by_units(false);
    // Unit B's black dots, 12 points wide and 48 apart (fewer than the walls' most marks down
    // the tall wall), on its blue.
    let dots = json!([{"color": "#0000FF", "pattern": "solid"}, {"color": "#000000", "pattern": "dots", "marker": "circle", "size": 12, "spacing": 48}]);
    let geo = s.map().layers.iter().find(|l| l.name.starts_with("units")).map(|l| l.name.clone()).unwrap();
    s.run("layer.fillLayers", &json!({"layer": geo, "value": "B", "fills": dots})).unwrap();
    s.run("map.terrain", &json!({"exaggeration": 20, "block": {"depth": 20000}})).unwrap();
    let path = out("tall.glb");
    let mark = s.notice_mark();
    s.run("map.exportBlock", &json!({"path": path, "texture": 256})).unwrap();
    let said = s.notices_since(mark).iter().filter(|n| n.text.contains("squeezed")).count();
    assert_eq!(said, 1, "{:?}", s.notices_since(mark));
    let (doc, bin) = read_glb(&std::fs::read(&path).unwrap());
    assert_eq!(wall_side(&doc, &bin, 0).1.height(), rustgis_render::MAX_SIDE, "no picture taller than a picture can be");
    // The dots are squeezed as their places are, so they stay round on the wall the picture is
    // stretched back on: in the east side's picture (all unit B) wide and flat, not round and
    // run together down the squeezed rows.
    let (_, east) = wall_side(&doc, &bin, 1);
    let dark = |x: u32, y: u32| east.pixel(x, y).is_some_and(|c| c.blue() < 128);
    let longest = |n: u32, at: &dyn Fn(u32) -> bool| {
        (0..n).fold((0, 0), |(run, best), i| if at(i) { (run + 1, best.max(run + 1)) } else { (0, best) }).1
    };
    let across = (0..east.height()).map(|y| longest(east.width(), &|x| dark(x, y))).max().unwrap_or(0);
    let down = (0..east.width()).map(|x| longest(east.height(), &|y| dark(x, y))).max().unwrap_or(0);
    assert!(across >= 8 && across >= 3 * down, "dots {across} px across, {down} down");
}

/// The loss codes of the notices `s` holds about an exaggeration: a saved value repaired is a loss
/// (`changed.repaired`), so `--strict`, Python and MCP see it (#4561).
fn exaggeration_codes(s: &crate::Session) -> Vec<Option<rustgis_data::loss::LossCode>> {
    s.notices
        .iter()
        .filter(|n| n.text.starts_with("Terrain: ") && n.text.contains("exaggeration") && n.text.contains("0 to"))
        .map(|n| n.loss())
        .collect()
}

/// The block session reopened from its own project with the terrain's saved exaggeration set to
/// `saved` (as a hand edit or a script writes it), the notices that opening said about the
/// exaggeration, and what `map.exportBlock` then wrote: the `extras`' exaggeration and the ground's
/// highest point.
fn reopened_at(saved: f64, name: &str) -> (crate::Session, Vec<String>, f64, f32) {
    let (mut s, _) = blocked();
    let mut project = s.project.clone();
    if let Some(t) = project.maps.first_mut().and_then(|m| m.view.terrain.as_mut()) {
        t.exaggeration = saved;
    }
    let mark = s.notice_mark();
    crate::cmd::project::reset_to(&mut s, project).unwrap();
    let said: Vec<String> = s.notices_since(mark).iter().filter(|n| n.text.contains("exaggeration")).map(|n| n.text.clone()).collect();
    let path = out(name);
    s.run("map.exportBlock", &json!({"path": path, "texture": 256})).unwrap();
    let (doc, bin) = read_glb(&std::fs::read(&path).unwrap());
    let (ground, _) = mesh(&doc, &bin, 0);
    let top = ground.iter().map(|p| p[1]).fold(f32::MIN, f32::max);
    (s, said, doc["extras"]["exaggeration"].as_f64().unwrap(), top)
}

#[test]
fn a_project_saved_with_an_exaggeration_past_the_limit_opens_clamped_with_one_notice_and_exports_what_is_drawn() {
    let max = rustgis_map::view::MAX_EXAGGERATION;
    let (s, none, at_max, top_at_max) = reopened_at(max, "exaggeration-20.glb");
    assert!(none.is_empty(), "a project at the limit says nothing: {none:?}");
    assert!(exaggeration_codes(&s).is_empty(), "nor repairs anything");
    assert_eq!(at_max, max);

    let (s, said, extras, top) = reopened_at(45.0, "exaggeration-45.glb");
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].contains("45") && said[0].contains(&format!("0 to {max}")) && said[0].contains(&format!("drawn at {max}")),
        "{}",
        said[0]
    );
    assert_eq!(s.map().view.terrain.as_ref().map(|t| t.exaggeration), Some(max), "the map holds what is drawn");
    assert_eq!(extras, max, "the model says the stretch its heights have");
    assert_eq!(top, top_at_max, "the same geometry as one saved at the limit");
    assert_eq!(
        exaggeration_codes(&s),
        [Some(rustgis_data::loss::LossCode::ChangedRepaired)],
        "the saved value was repaired: a loss with its code"
    );

    // The notice is translatable: its key keeps the placeholders and the text is made from them.
    let n = s.notices.iter().find(|n| n.text.contains("exaggeration")).unwrap();
    let translated = n.translated(|key, args| {
        assert!(key.contains("above the most") && key.contains("{asked}") && key.contains("{max}") && key.contains("{drawn}"), "{key}");
        args.iter().fold(key.to_string(), |text, (name, value)| text.replace(&format!("{{{name}}}"), value))
    });
    assert_eq!(translated.as_deref(), Some(n.text.as_str()));
}

#[test]
fn a_project_saved_with_an_exaggeration_below_zero_or_in_range_says_only_when_it_clamps() {
    let (s, said, extras, _) = reopened_at(-3.0, "exaggeration-minus-3.glb");
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("-3") && said[0].contains("below the least") && said[0].contains("drawn at 0"), "{}", said[0]);
    assert_eq!((s.map().view.terrain.as_ref().map(|t| t.exaggeration), extras), (Some(0.0), 0.0));
    assert_eq!(exaggeration_codes(&s), [Some(rustgis_data::loss::LossCode::ChangedRepaired)]);
    for kept in [1.5, 0.0, -0.0, 20.0] {
        let (s, said, extras, _) = reopened_at(kept, "exaggeration-kept.glb");
        assert!(said.is_empty(), "{kept}: {said:?}");
        assert!(exaggeration_codes(&s).is_empty(), "{kept}");
        assert_eq!(extras, kept.max(0.0), "{kept}");
        assert_eq!(s.map().view.terrain.as_ref().map(|t| t.exaggeration.is_sign_negative()), Some(false), "{kept}");
    }
}

#[test]
fn a_terrain_held_out_of_range_exports_what_is_drawn() {
    let (mut s, _) = blocked();
    if let Some(t) = s.map_mut().view.terrain.as_mut() {
        t.exaggeration = 45.0;
    }
    let path = out("exaggeration-held.glb");
    s.run("map.exportBlock", &json!({"path": path, "texture": 256})).unwrap();
    let (doc, _) = read_glb(&std::fs::read(&path).unwrap());
    assert_eq!(doc["extras"]["exaggeration"].as_f64(), Some(rustgis_map::view::MAX_EXAGGERATION));
}

#[test]
fn two_maps_with_an_exaggeration_out_of_range_open_with_one_counted_notice() {
    let (s, _) = blocked();
    let mut project = s.project.clone();
    let mut second = project.maps[0].clone();
    second.name = "Second".into();
    let mut third = project.maps[0].clone();
    third.name = "Third".into();
    if let Some(t) = project.maps[0].view.terrain.as_mut() {
        t.exaggeration = 45.0;
    }
    if let Some(t) = second.view.terrain.as_mut() {
        t.exaggeration = -3.0;
    }
    project.maps.extend([second, third]);
    let mut opened = crate::Session::new(crate::Project::default());
    crate::cmd::project::reset_to(&mut opened, project).unwrap();
    let said: Vec<_> = opened.notices.iter().filter(|n| n.text.contains("exaggeration")).collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].text.contains("2 maps") && said[0].text.contains("(45)") && said[0].text.contains("(-3)"), "{}", said[0].text);
    assert!(!said[0].text.contains("Third"), "{}", said[0].text);
    assert_eq!(exaggeration_codes(&opened), [Some(rustgis_data::loss::LossCode::ChangedRepaired)]);
    let held: Vec<f64> = opened.project.maps.iter().filter_map(|m| m.view.terrain.as_ref()).map(|t| t.exaggeration).collect();
    assert_eq!(held, [20.0, 0.0, 2.0]);
}

#[test]
fn a_project_with_an_exaggeration_no_number_can_hold_is_refused_not_a_crash() {
    let (mut s, _) = blocked();
    let (text, _) = s.project.saved_text(None).unwrap();
    let hostile = text.replacen("\"exaggeration\":2.0", "\"exaggeration\":1e400", 1);
    assert_ne!(hostile, text, "the saved terrain has its exaggeration to replace");
    assert!(crate::Project::from_json(&hostile).is_err());
}

#[test]
fn the_saved_fixture_with_an_exaggeration_past_the_limit_opens_at_the_limit_and_says_so() {
    let text = include_str!("../../../../schema/fixtures/terrain_exaggeration_out_of_range.rgis");
    let mut s = crate::Session::new(crate::Project::default());
    crate::cmd::project::reset_to(&mut s, crate::Project::from_json(text).unwrap()).unwrap();
    let said: Vec<_> = s.notices.iter().filter(|n| n.text.contains("exaggeration")).collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].text.contains("45") && said[0].text.contains("drawn at 20"), "{}", said[0].text);
    assert_eq!(said[0].loss(), Some(rustgis_data::loss::LossCode::ChangedRepaired));
    assert_eq!(s.map().view.terrain.as_ref().map(|t| t.exaggeration), Some(rustgis_map::view::MAX_EXAGGERATION));
}

#[test]
fn a_map_imported_with_an_exaggeration_past_the_limit_is_clamped_and_said() {
    use rustgis_map::view::{Terrain, TerrainEncoding, TerrainSource};
    let (mut s, _) = blocked();
    let mut map = s.project.maps[0].clone();
    map.name = "Imported".into();
    map.layers.clear();
    let tiles = |exaggeration| Terrain {
        source: TerrainSource::Tiles { url: "https://e.com/{z}/{x}/{y}.png".into(), encoding: TerrainEncoding::Terrarium },
        exaggeration,
        block: None,
        water: None,
    };
    map.view.terrain = Some(tiles(45.0));
    let mark = s.notice_mark();
    s.run("map.import", &json!({"text": serde_json::to_string(&map).unwrap()})).unwrap();
    let said: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.contains("exaggeration")).map(|n| n.text.clone()).collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("45") && said[0].contains("drawn at 20"), "{}", said[0]);
    assert_eq!(
        s.notices_since(mark).iter().filter(|n| n.text.contains("exaggeration")).map(|n| n.loss()).collect::<Vec<_>>(),
        [Some(rustgis_data::loss::LossCode::ChangedRepaired)]
    );
    let held = |s: &crate::Session, name: &str| {
        s.project.maps.iter().find(|m| m.name == name).and_then(|m| m.view.terrain.as_ref()).map(|t| t.exaggeration)
    };
    assert_eq!(held(&s, "Imported"), Some(rustgis_map::view::MAX_EXAGGERATION));
    assert_eq!(held(&s, &s.project.maps[0].name), Some(2.0), "the maps already open are left as they were");

    // In range: nothing said, nothing changed.
    map.name = "Gentle".into();
    map.view.terrain = Some(tiles(3.0));
    let mark = s.notice_mark();
    s.run("map.import", &json!({"text": serde_json::to_string(&map).unwrap()})).unwrap();
    assert!(s.notices_since(mark).iter().all(|n| !n.text.contains("exaggeration")), "{:?}", s.notices_since(mark));
    assert!(
        s.notices_since(mark).iter().all(|n| n.loss() != Some(rustgis_data::loss::LossCode::ChangedRepaired)),
        "{:?}",
        s.notices_since(mark)
    );
    assert_eq!(held(&s, "Gentle"), Some(3.0));
}

/// The node of `doc` named `name`, and where a node's local axis `v` points once turned by it.
fn node<'a>(doc: &'a Value, name: &str) -> &'a Value {
    let scene = doc["scenes"][0]["nodes"].as_array().unwrap();
    let mut nodes = scene.iter().map(|i| &doc["nodes"][i.as_u64().unwrap() as usize]);
    nodes.find(|n| n["name"] == name).unwrap_or_else(|| panic!("no node {name} in the scene"))
}

fn numbers<const N: usize>(v: &Value) -> [f64; N] {
    std::array::from_fn(|i| v[i].as_f64().unwrap())
}

fn turned(node: &Value, v: [f64; 3]) -> [f64; 3] {
    let [x, y, z, w] = numbers(&node["rotation"]);
    let cross = |a: [f64; 3], b: [f64; 3]| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    let t = cross([x, y, z], v).map(|c| 2.0 * c);
    let u = cross([x, y, z], t);
    std::array::from_fn(|i| v[i] + w * t[i] + u[i])
}

/// The block exported to `name` with `params`, read back.
fn exported(s: &mut crate::Session, name: &str, mut params: Value) -> (Value, Vec<u8>) {
    params["path"] = json!(out(name));
    params["texture"] = json!(256);
    s.run("map.exportBlock", &params).unwrap();
    read_glb(&std::fs::read(out(name)).unwrap())
}

#[test]
fn the_models_camera_frames_the_ground_as_the_view_does() {
    let (mut s, _) = blocked();
    s.view_size = (800.0, 600.0);
    let [x0, y0, x1, y1] = INSIDE;
    // Off the block's centre, so a camera aimed at the block instead of the view shows.
    let centre = rustgis_geom::Coord::new(x0 + 1400.0, y0 + 900.0);
    s.map_mut().camera = rustgis_map::Camera { center: centre, res: 8.0, bearing: 40.0, pitch: 60.0 };
    let (doc, bin) = exported(&mut s, "camera.glb", json!({}));
    let (view, camera) = (node(&doc, "View"), &doc["cameras"][0]);
    assert_eq!((view["camera"].as_u64(), camera["type"].as_str()), (Some(0), Some("perspective")));
    let lens = &camera["perspective"];
    assert!((lens["aspectRatio"].as_f64().unwrap() - 800.0 / 600.0).abs() < 1e-9);
    let focal = 300.0 / (lens["yfov"].as_f64().unwrap() / 2.0).tan();
    let eye: [f64; 3] = numbers(&view["translation"]);
    let (right, up, back) = (turned(view, [1.0, 0.0, 0.0]), turned(view, [0.0, 1.0, 0.0]), turned(view, [0.0, 0.0, 1.0]));
    // Every point of the ground falls on the same pixel of the view through either camera.
    let cam = s.map().camera;
    let ground = rustgis_render::terrain::Ground::of(s.map(), &cam).unwrap();
    let (pos, _) = mesh(&doc, &bin, 0);
    let uv = floats(&doc, &bin, doc["meshes"][0]["primitives"][0]["attributes"]["TEXCOORD_0"].as_u64().unwrap());
    let mut seen = 0;
    for (p, t) in pos.iter().zip(uv.chunks(2)) {
        let m = rustgis_geom::Coord::new(x0 + (x1 - x0) * f64::from(t[0]), y1 - (y1 - y0) * f64::from(t[1]));
        let (u, v) = cam.ground_px(m);
        let Some(want) = cam.project_raised(u, v, ground.up_px(m, &cam), 800.0, 600.0) else { continue };
        if !(0.0..800.0).contains(&want.0) || !(0.0..600.0).contains(&want.1) {
            continue;
        }
        let d: [f64; 3] = std::array::from_fn(|i| f64::from(p[i]) - eye[i]);
        let along = |a: [f64; 3]| a[0] * d[0] + a[1] * d[1] + a[2] * d[2];
        let depth = -along(back);
        let got = (400.0 + focal * along(right) / depth, 300.0 - focal * along(up) / depth);
        assert!(depth > 0.0 && (got.0 - want.0).abs() < 1.0 && (got.1 - want.1).abs() < 1.0, "{m:?}: {got:?} vs {want:?}");
        seen += 1;
    }
    assert!(seen > 1000, "only {seen} points in view");
    // At the closest scale, where the eye is centimetres from the ground: as far as shows it.
    let res = rustgis_map::camera::MIN_RES;
    s.map_mut().camera = rustgis_map::Camera { center: centre, res, bearing: 0.0, pitch: 0.0 };
    let (doc, _) = exported(&mut s, "camera-near.glb", json!({}));
    let [_, height, _] = numbers(&node(&doc, "View")["translation"]);
    let shown = height / focal;
    let want = s.map().ground_res_at(&s.map().camera);
    assert!((shown / want - 1.0).abs() < 1e-3, "{shown} m a pixel, not {want}");
    let near = doc["cameras"][0]["perspective"]["znear"].as_f64().unwrap();
    assert!(near > 0.0 && near < height, "{near} of {height}");
}

#[test]
fn the_models_light_is_the_terrains_or_the_sun_of_the_views_time() {
    let (mut s, dem) = blocked();
    // Toward the light: east, up and south, as the model's axes.
    let toward = |doc: &Value| {
        assert_eq!(doc["extensionsUsed"], json!(["KHR_lights_punctual"]));
        let sun = node(doc, "Sun");
        let light = sun["extensions"]["KHR_lights_punctual"]["light"].as_u64().unwrap() as usize;
        assert_eq!(doc["extensions"]["KHR_lights_punctual"]["lights"][light]["type"], "directional");
        turned(sun, [0.0, 0.0, 1.0])
    };
    let at = |azimuth: f64, altitude: f64| {
        let (a, e) = (azimuth.to_radians(), altitude.to_radians());
        [a.sin() * e.cos(), e.sin(), -a.cos() * e.cos()]
    };
    let near = |a: [f64; 3], b: [f64; 3], by: f64| a.iter().zip(b).all(|(a, b)| (a - b).abs() < by);
    let said = |s: &crate::Session, mark| s.notices_since(mark).iter().filter(|n| n.text.contains("below the horizon")).count();
    let (doc, _) = exported(&mut s, "light.glb", json!({}));
    assert!(near(toward(&doc), at(315.0, 45.0), 1e-9), "without a Shaded Relief: {:?}", toward(&doc));
    // The Shaded Relief's own sun, also when the texture leaves that layer out.
    s.run("raster.symbology", &json!({"layer": dem, "type": "shadedRelief", "azimuth": 120, "altitude": 30})).unwrap();
    for params in [json!({}), json!({"layers": []})] {
        let (doc, _) = exported(&mut s, "light.glb", params);
        assert!(near(toward(&doc), at(120.0, 30.0), 1e-9), "{:?}", toward(&doc));
    }
    // 2024-03-20 11:20 UTC: noon at 10° E, the sun due south, as high as the latitude leaves it.
    let noon = 1_710_936_000.0 - 2400.0;
    s.run("map.effects", &json!({"sunTime": noon})).unwrap();
    let mark = s.notice_mark();
    let (doc, _) = exported(&mut s, "light.glb", json!({}));
    assert!(near(toward(&doc), at(180.0, 45.0), 0.02), "{:?}", toward(&doc));
    assert_eq!(said(&s, mark), 0);
    // By night the sun would light nothing: the terrain's light, said.
    s.run("map.effects", &json!({"sunTime": noon + 43_200.0})).unwrap();
    let mark = s.notice_mark();
    let (doc, _) = exported(&mut s, "light.glb", json!({}));
    assert!(near(toward(&doc), at(120.0, 30.0), 1e-9), "{:?}", toward(&doc));
    assert_eq!(said(&s, mark), 1, "{:?}", s.notices_since(mark));
    // As text to translate, its numbers apart from its words.
    let templates: Vec<_> = s.notices_since(mark).iter().filter_map(|n| n.translated(|key, _| key.to_string())).collect();
    assert!(templates.iter().any(|t| t.contains("(azimuth {azimuth}°, altitude {altitude}°)")), "{templates:?}");
    assert!(templates.iter().any(|t| t.contains("with the view's camera and light")), "{templates:?}");
}

/// The PNG of the ground's texture.
fn texture((doc, bin): &(Value, Vec<u8>)) -> Vec<u8> {
    let v = &doc["bufferViews"][doc["images"][0]["bufferView"].as_u64().unwrap() as usize];
    let (off, len) = (v["byteOffset"].as_u64().unwrap() as usize, v["byteLength"].as_u64().unwrap() as usize);
    bin[off..off + len].to_vec()
}

#[test]
fn the_texture_draws_the_layers_listed_hidden_or_not_and_no_others() {
    let mut s = by_units(false);
    let id_of = |s: &crate::Session, raster: bool| {
        s.map().layers.iter().find(|l| l.is_raster() == raster && (raster || l.name.starts_with("units"))).unwrap().id
    };
    let (dem, units) = (id_of(&s, true), id_of(&s, false));
    // Only these two: the sample's countries lie under the block too.
    s.map_mut().layers.iter_mut().for_each(|l| l.visible = [dem, units].contains(&l.id));
    s.run("raster.symbology", &json!({"layer": dem, "type": "shadedRelief"})).unwrap();
    s.run("layer.transparency", &json!({"layer": units, "value": 50})).unwrap();
    let name = s.map().layer(units).unwrap().name.clone();
    let both = texture(&exported(&mut s, "both.glb", json!({})));
    let mark = s.notice_mark();
    let listed = texture(&exported(&mut s, "listed.glb", json!({"layers": [name]})));
    assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("layers listed")), "{:?}", s.notices_since(mark));
    // As with the hillshade hidden, which is what the key replaces; the map keeps its layers shown.
    assert!(s.map().layer(dem).unwrap().visible);
    s.run("layer.visibility", &json!({"layer": dem, "visible": false})).unwrap();
    let hidden = texture(&exported(&mut s, "hidden.glb", json!({})));
    assert!(both != hidden, "the hillshade is in the texture by default");
    assert!(listed == hidden, "and left out of it when it isn't listed");
    // A listed layer is drawn though it and its group are hidden, by its id too.
    s.run("group.add", &json!({"name": "Geology", "layers": [units]})).unwrap();
    s.map_mut().groups.iter_mut().for_each(|g| g.visible = false);
    s.run("layer.visibility", &json!({"layer": units, "visible": false})).unwrap();
    let none = texture(&exported(&mut s, "none-shown.glb", json!({})));
    assert!(none != hidden);
    assert!(texture(&exported(&mut s, "by-id.glb", json!({"layers": [units]}))) == hidden);
    assert!(texture(&exported(&mut s, "no-layers.glb", json!({"layers": []}))) == none);
    // One wholly transparent, itself or by its group, is said, but not one that draws its labels.
    let transparent = |s: &mut crate::Session| {
        let mark = s.notice_mark();
        exported(s, "transparent.glb", json!({"layers": [units, "Clear"]}));
        let coded = |n: &&crate::Notice| n.loss() == Some(rustgis_data::loss::LossCode::DroppedLayer);
        s.notices_since(mark).iter().filter(coded).map(|n| n.text.rsplit(": ").next().unwrap().to_string()).collect::<Vec<_>>()
    };
    let mut clear = rustgis_map::TileLayer::new("Clear", rustgis_map::TileKind::Raster, "https://example.org/{z}/{x}/{y}.png");
    clear.opacity = 0.0;
    s.map_mut().tiles.push(clear);
    assert_eq!(transparent(&mut s), ["Clear"]);
    s.run("group.set", &json!({"group": "Geology", "transparency": 100})).unwrap();
    assert_eq!(transparent(&mut s), [format!("{name}, Clear")]);
    s.run("group.set", &json!({"group": "Geology", "transparency": 0})).unwrap();
    s.run("layer.transparency", &json!({"layer": units, "value": 100})).unwrap();
    assert_eq!(transparent(&mut s), [format!("{name}, Clear")]);
    s.map_mut().layer_mut(units).unwrap().labels.enabled = true;
    assert_eq!(transparent(&mut s), ["Clear"]);
    s.map_mut().layer_mut(units).unwrap().labels.enabled = false;
    s.run("layer.transparency", &json!({"layer": units, "value": 50})).unwrap();
    s.map_mut().tiles.pop();
    // One that its scale range leaves out is said, with its code.
    s.map_mut().layer_mut(units).unwrap().max_scale = Some(1e9);
    let mark = s.notice_mark();
    // So is a web layer whose coarsest zoom is finer than the texture, or that is off its date.
    for (name, min_zoom, time_hidden) in [("City", 22, false), ("Dated", 0, true)] {
        let mut tiles = rustgis_map::TileLayer::new(name, rustgis_map::TileKind::Raster, "https://example.org/{z}/{x}/{y}.png");
        (tiles.min_zoom, tiles.max_zoom, tiles.time_hidden) = (min_zoom, 22, time_hidden);
        s.map_mut().tiles.push(tiles);
    }
    let off = exported(&mut s, "off-scale.glb", json!({"layers": [units, "City", "Dated"]}));
    assert!(texture(&off) == none);
    let notices = s.notices_since(mark);
    let said: Vec<_> = notices.iter().filter(|n| n.text.contains("3 of the layers listed")).collect();
    assert_eq!(said.iter().map(|n| n.loss()).collect::<Vec<_>>(), [Some(rustgis_data::loss::LossCode::DroppedLayer)], "{notices:?}");
    assert!(["units", "City", "Dated"].iter().all(|name| said[0].text.contains(name)), "{}", said[0].text);
    let template = said[0].translated(|key, _| key.to_string()).unwrap();
    assert!(template.starts_with("{path}: {count} of the layers listed") && template.ends_with(": {layers}"), "{template}");
}

/// A listed layer whose file couldn't be read draws nothing, which the render doesn't say: it is
/// named, unless what was read of it before is still drawn.
#[test]
fn a_listed_layer_whose_file_cant_be_read_is_said() {
    let mut s = by_units(false);
    let fixtures = [
        ("Scan", include_str!("../../../../schema/fixtures/ascii_grid_crs.rgis")),
        ("Wells", include_str!("../../../../schema/fixtures/linked_geojson_order.rgis")),
    ];
    let mut ids = Vec::new();
    for (name, project) in fixtures {
        let project: Value = serde_json::from_str(project).unwrap();
        let mut layer: rustgis_map::Layer = serde_json::from_value(project["maps"][0]["layers"][0].clone()).unwrap();
        (layer.name, layer.id) = (name.into(), 9000 + ids.len() as u32);
        ids.push(layer.id);
        s.map_mut().layers.push(layer);
    }
    let fail = |s: &mut crate::Session, why: Option<&str>| {
        let why = why.map(str::to_string);
        s.map_mut().layer_mut(ids[0]).unwrap().raster.as_mut().unwrap().error.clone_from(&why);
        s.map_mut().layer_mut(ids[1]).unwrap().source.as_mut().unwrap().error = why;
    };
    let named = |s: &mut crate::Session| {
        let mark = s.notice_mark();
        exported(s, "unread.glb", json!({"layers": ids}));
        let coded = |n: &&crate::Notice| n.loss() == Some(rustgis_data::loss::LossCode::DroppedLayer);
        s.notices_since(mark).iter().filter(coded).map(|n| n.text.rsplit(": ").next().unwrap().to_string()).collect::<Vec<_>>()
    };
    fail(&mut s, Some("the file is damaged"));
    assert_eq!(named(&mut s), ["Scan, Wells"]);
    // With the rows it held before, the vector layer is drawn.
    let rows = s.map().layers.iter().find(|l| l.name.starts_with("units")).unwrap().dataset.features.clone();
    s.map_mut().layer_mut(ids[1]).unwrap().dataset.features = rows;
    assert_eq!(named(&mut s), ["Scan"]);
}

#[test]
fn a_wrong_list_of_layers_is_refused_and_a_listed_web_layer_counts_as_read() {
    use crate::policy::Effect;
    let (mut s, _) = blocked();
    for (bad, said) in
        [(json!("Cities"), "a list"), (json!([true]), "a list"), (json!(["Nowhere"]), "Nowhere"), (json!([4_000_000]), "4000000")]
    {
        let e = s.run("map.exportBlock", &json!({"path": out("bad-layers.glb"), "layers": bad})).unwrap_err();
        assert!(e.contains(said), "{bad}: {e}");
    }
    assert!(!std::path::Path::new(&out("bad-layers.glb")).exists());
    s.run("map.addTiles", &json!({"url": "https://example.org/{z}/{x}/{y}.png", "name": "Imagery"})).unwrap();
    let network = |s: &crate::Session, params: Value| {
        crate::cmd::block_model::inputs(&crate::cmd::InputSource::input_context(s), &params).unwrap().reach.contains(Effect::Network)
    };
    // A script may add the layer it lists before its export: the plan waits for it.
    let inputs = crate::cmd::block_model::inputs(&crate::cmd::InputSource::input_context(&s), &json!({"layers": ["Later"]})).unwrap();
    assert_eq!(inputs.future_layers, ["Later"]);
    let (all, web, other) = (json!({}), json!({"layers": ["imagery"]}), json!({"layers": ["Cities"]}));
    assert!(network(&s, all.clone()) && network(&s, web.clone()) && !network(&s, other.clone()));
    // Hidden, it is read only when it is listed.
    s.map_mut().tiles.iter_mut().for_each(|t| t.visible = false);
    assert!(!network(&s, all) && network(&s, web) && !network(&s, other));
}
