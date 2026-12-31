//! A raster read in place (a cloud-optimised GeoTIFF by its address, a large tiled GeoTIFF on this
//! computer) has its bands' scale and offset applied as a raster read whole does (#3882): its
//! overview, the map, identify and the tools reading the file all give the values in the units
//! the file says they mean, and `"scaled": false` keeps them as stored, said.

use super::*;
use crate::cmd::raster::HELD_WHOLE;
use rustgis_data::loss::LossCode;
use rustgis_data::raster::cog::{Example, example_with};

/// A directory of its own for one test's files, removed when it goes, whether the test passed.
struct Dir(std::path::PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn dir(name: &str) -> Dir {
    let d = std::env::temp_dir().join(format!("rustgis-3882-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    Dir(d)
}

/// Holds files whole up to `max` samples on this thread while it lives, then as before.
struct HeldWhole;

impl HeldWhole {
    fn at(max: usize) -> HeldWhole {
        HELD_WHOLE.with(|c| c.set(Some(max)));
        HeldWhole
    }
}

impl Drop for HeldWhole {
    fn drop(&mut self) {
        HELD_WHOLE.with(|c| c.set(None));
    }
}

/// A 2048-pixel cloud-optimised GeoTIFF over 10°–11° E, 45°–46° N in tiles of 512 (with its 1024
/// and 512 overviews), its band's scale 0.1 in its GDAL metadata: pixel (x, y) stores
/// (x + y) % 256.
fn scaled_file(d: &Dir) -> String {
    let path = d.0.join("aeti.tif");
    std::fs::write(&path, example_with(&Example { size: 2048, tile: 512, scaled: true, ..Example::default() })).unwrap();
    path.display().to_string()
}

fn raster<'a>(s: &'a Session, name: &str) -> &'a rustgis_map::raster::RasterLayer {
    s.map().layer_by_name(name).and_then(|l| l.raster.as_ref()).unwrap()
}

/// Whether a notice since `mark` says a scale isn't applied.
fn not_applied(s: &Session, mark: u64) -> bool {
    s.notices_since(mark).iter().any(|n| n.loss() == Some(LossCode::DroppedScale) && n.text.contains("not applied"))
}

/// Whether a notice since `mark` says values were dropped.
fn dropped(s: &Session, mark: u64) -> bool {
    s.notices_since(mark).iter().any(|n| n.loss() == Some(LossCode::DroppedValue))
}

/// The centre of pixel (`x`, `y`) of a [`scaled_file`] `size` pixels a side.
fn pixel(x: u32, y: u32, size: u32) -> (f64, f64) {
    (10.0 + (f64::from(x) + 0.5) / f64::from(size), 46.0 - (f64::from(y) + 0.5) / f64::from(size))
}

/// Band 1's value at (`lon`, `lat`), as identify gives it.
fn identified(s: &mut Session, lon: f64, lat: f64) -> String {
    let v = s.run("identify", &json!({"lon": lon, "lat": lat, "mode": "visible"})).unwrap();
    let r = v["results"].as_array().and_then(|r| r.first()).cloned().unwrap_or(v.clone());
    r["attributes"]
        .as_object()
        .and_then(|a| a.iter().find(|(k, _)| k.as_str() != "Pixel"))
        .map(|(_, v)| v.to_string())
        .unwrap_or_else(|| panic!("{v}"))
}

/// The map zoomed in on 80 of the file's pixels a side, drawn 320 pixels a side.
fn zoomed_in(s: &mut Session) -> tiny_skia::Pixmap {
    s.run("map.basemap", &json!({"name": "blank"})).unwrap();
    let side = 80.0 / 2048.0;
    s.run("map.zoomToExtent", &json!({"extent": [10.4, 45.4, 10.4 + side, 45.4 + side]})).unwrap();
    let png = crate::cmd::share::map_png(s, Some(320.0), Some(320.0), None).unwrap();
    crate::render::decode_png(&png).unwrap()
}

/// The mean difference of two drawings' red values, pixel for pixel.
fn red_difference(a: &tiny_skia::Pixmap, b: &tiny_skia::Pixmap) -> f64 {
    assert_eq!((a.width(), a.height()), (b.width(), b.height()));
    let total: u64 = a.pixels().iter().zip(b.pixels()).map(|(p, q)| u64::from(p.demultiply().red().abs_diff(q.demultiply().red()))).sum();
    total as f64 / a.pixels().len() as f64
}

/// A band item or a Copyright tag RustGIS can't read doesn't send a large tiled file to an
/// overview: it is read in place at full size and says so, as when held whole. A file with nothing
/// left out says nothing.
#[test]
fn unread_header_metadata_is_said_and_the_file_still_read_in_place() {
    let d = dir("unread-item");
    let clean = scaled_file(&d);
    let mut bytes = std::fs::read(&clean).unwrap();
    let role = br#"role="scale""#;
    let at = bytes.windows(role.len()).position(|w| w == role).unwrap();
    bytes[at..at + role.len()].copy_from_slice(br#"role="units""#);
    let item = d.0.join("item.tif");
    std::fs::write(&item, bytes).unwrap();
    let gt = rustgis_data::raster::GeoTransform { origin_x: 10.0, origin_y: 46.0, pixel_width: 0.001, pixel_height: -0.001 };
    let gray = rustgis_data::raster::ColorHint::Gray;
    let mut r = rustgis_data::raster::Raster::new(
        "c",
        1024,
        1024,
        vec![vec![1.0; 1024 * 1024]],
        gt,
        rustgis_data::raster::Crs::LonLat,
        None,
        gray,
        "UInt8",
    )
    .unwrap();
    r.copyright = Some("Example Survey".into());
    let mut bytes = rustgis_data::raster::cogwrite::write(&r, 0).unwrap();
    // The first directory's Copyright entry (33432) retyped as BYTE, so it isn't text.
    let ifd = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
    let tags = u16::from_le_bytes(bytes[ifd..ifd + 2].try_into().unwrap()) as usize;
    let entry = (0..tags).map(|i| ifd + 2 + i * 12).find(|&e| bytes[e..e + 2] == 33432u16.to_le_bytes()).unwrap();
    bytes[entry + 2..entry + 4].copy_from_slice(&1u16.to_le_bytes());
    let copyright = d.0.join("copyright.tif");
    std::fs::write(&copyright, bytes).unwrap();
    for (name, path, expected) in [
        ("aeti", clean, None),
        ("item", item.display().to_string(), Some("its GDAL metadata: 1 band item(s) not read")),
        ("copyright", copyright.display().to_string(), Some("its Copyright tag:")),
    ] {
        // Held whole, then past what is held whole.
        for held in [None, Some(500_000)] {
            let mut s = Session::new(Project::default());
            let mark = s.notice_mark();
            let answer = {
                let _held = held.map(HeldWhole::at);
                s.run("layer.addData", &json!({"path": path})).unwrap()
            };
            assert_eq!(raster(&s, name).tiled, held.is_some(), "{answer}");
            assert!(answer["inPlaceReason"].is_null(), "{answer}");
            let said = s.notices_since(mark);
            let count = |what: &str| said.iter().filter(|n| n.text.contains(what)).count();
            match expected {
                Some(what) => assert_eq!(count(what), 1, "held {held:?}: {said:?}"),
                None => assert_eq!(count("not read") + count("Copyright tag"), 0, "held {held:?}: {said:?}"),
            }
        }
    }
}

/// A local tiled file read in place agrees with the same file held whole, both in physical units:
/// its overview (Float32, a tenth of the stored values), the map drawn zoomed in, identify, and a
/// tool reading the file. Nothing is said as not applied; `"scaled": false` keeps the values as
/// stored and says so.
#[test]
fn a_tiled_file_read_in_place_is_in_physical_units() {
    let d = dir("tiled");
    let path = scaled_file(&d);
    let mut whole = Session::new(Project::default());
    whole.run("layer.addData", &json!({"path": path})).unwrap();
    assert!(!raster(&whole, "aeti").tiled && raster(&whole, "aeti").scaled);
    let mut s = Session::new(Project::default());
    let mark = s.notice_mark();
    {
        let _held = HeldWhole::at(1_000_000);
        s.run("layer.addData", &json!({"path": path})).unwrap();
    }
    let rl = raster(&s, "aeti");
    assert!(rl.tiled && rl.scaled, "read in place, in physical units");
    let o = rl.preview_ok("test fixture").unwrap();
    assert_eq!(o.data_type, "Float32");
    assert!(o.bands[0].stats.max <= 25.5 + 1e-3, "a tenth of the stored values: {:?}", o.bands[0].stats);
    assert!(!not_applied(&s, mark), "{:?}", s.notices_since(mark));
    // Drawn zoomed in, as the file held whole is, both stretched over 0–25.5 in physical units (a
    // stretch of the values drawn would look alike whatever their units).
    for t in [&mut s, &mut whole] {
        t.run("raster.stretch", &json!({"layer": "aeti", "type": "custom", "min": 0, "max": 25.5})).unwrap();
    }
    let (a, b) = (zoomed_in(&mut s), zoomed_in(&mut whole));
    let near = red_difference(&a, &b);
    assert!(near < 2.0, "the map draws the same values: {near}");
    // With no stretch, as the type each declares says: the window drawn is typed as the overview.
    for t in [&mut s, &mut whole] {
        t.run("raster.stretch", &json!({"layer": "aeti", "type": "none"})).unwrap();
    }
    let (a, b) = (zoomed_in(&mut s), zoomed_in(&mut whole));
    let near = red_difference(&a, &b);
    assert!(near < 2.0, "the map draws the same values unstretched: {near}");
    // Identify gives the value in physical units, as for the file held whole, with nothing lost.
    let mark = s.notice_mark();
    assert_eq!(identified(&mut s, 10.3, 45.7), identified(&mut whole, 10.3, 45.7));
    assert!(!dropped(&s, mark), "{:?}", s.notices_since(mark));
    // So do a spectral profile at a point and a zone's mean (after the zone layer is added below).
    let spectral = |s: &mut Session, p: Value| s.run("raster.spectral", &p).unwrap()["values"][0].as_f64().unwrap();
    let at = json!({"layer": "aeti", "lon": 10.3, "lat": 45.7});
    assert!((spectral(&mut s, at.clone()) - spectral(&mut whole, at)).abs() < 1e-4);
    // A tool reading the file sees the same values as one reading the layer held whole.
    let zone = d.0.join("zone.geojson");
    std::fs::write(
        &zone,
        r#"{"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {"id": 1},
            "geometry": {"type": "Polygon", "coordinates": [[[10.1, 45.1], [10.6, 45.1], [10.6, 45.6], [10.1, 45.6], [10.1, 45.1]]]}}]}"#,
    )
    .unwrap();
    let mean = |s: &mut Session| {
        s.run("layer.addData", &json!({"path": zone.display().to_string(), "name": "zone"})).unwrap();
        s.run("gp.run", &json!({"tool": "zonalStats", "params": {"raster": "aeti", "polygons": "zone", "output": "stats"}})).unwrap();
        let out = &s.map().layer_by_name("stats").unwrap().dataset;
        let at = out.fields.iter().position(|f| f.name.ends_with("_mean")).unwrap();
        out.value(0, at).as_f64().unwrap()
    };
    let mark = s.notice_mark();
    let (m, w) = (mean(&mut s), mean(&mut whole));
    assert!((m - w).abs() < 1e-3 && m < 25.6, "{m} {w}");
    assert!(!dropped(&s, mark), "{:?}", s.notices_since(mark));
    let zone = json!({"layer": "aeti", "zone": "zone"});
    let (z, zw) = (spectral(&mut s, zone.clone()), spectral(&mut whole, zone));
    assert!((z - zw).abs() < 1e-3 && z < 25.6, "{z} {zw}");
    // Reloaded, it is read in place again in the same units.
    {
        let _held = HeldWhole::at(1_000_000);
        s.run("layer.reloadData", &json!({"layer": "aeti"})).unwrap();
    }
    let again = raster(&s, "aeti");
    assert!(again.tiled && again.scaled && again.preview_ok("test fixture").unwrap().data_type == "Float32");
    // Kept as stored when asked, and said.
    let mark = s.notice_mark();
    {
        let _held = HeldWhole::at(1_000_000);
        s.run("layer.addData", &json!({"path": path, "name": "stored", "scaled": false})).unwrap();
    }
    let kept = raster(&s, "stored");
    assert!(kept.tiled && !kept.scaled);
    assert_eq!(kept.preview_ok("test fixture").unwrap().data_type, "UInt8");
    assert!(not_applied(&s, mark), "{:?}", s.notices_since(mark));
}

/// A cloud-optimised GeoTIFF read in place by its address is in physical units: its overview, the
/// project it is saved in (with `scaled`, requiring `raster-scaled`), and its reopening. One saved
/// before RustGIS scaled rasters read in place (no `scaled` key) opens with its values as stored.
#[test]
fn a_cog_read_in_place_by_its_address_is_in_physical_units() {
    let (base, _) = serve_ranges(example_with(&Example { size: 64, tile: 16, scaled: true, ..Example::default() }));
    let url = format!("{base}/aeti.tif");
    let mut s = Session::new(Project::default());
    let mark = s.notice_mark();
    s.run("layer.addUrl", &json!({"url": url, "name": "inplace"})).unwrap();
    let landed = |s: &Session| s.map().layer_by_name("inplace").and_then(|l| l.raster.as_ref()).is_some_and(|r| r.data.is_some());
    draw_until(&mut s, landed);
    let r = raster(&s, "inplace");
    assert!(r.in_place && r.scaled);
    let o = r.preview_ok("test fixture").unwrap();
    assert_eq!(o.data_type, "Float32");
    assert!(o.bands[0].data.iter().filter(|v| v.is_finite()).all(|v| (v * 10.0 - (v * 10.0).round()).abs() < 1e-3 && *v <= 25.5 + 1e-3));
    assert!(!not_applied(&s, mark), "{:?}", s.notices_since(mark));
    let text = serde_json::to_string(&s.project).unwrap();
    assert!(text.contains("\"scaled\":true"), "{text}");
    assert!(serde_json::to_value(&s.project).unwrap()["requires"].as_array().is_some_and(|r| r.contains(&json!("raster-scaled"))));
    // Opened again: in physical units.
    let mut again = Session::new(Project::default());
    again.run("project.openText", &json!({"text": text})).unwrap();
    draw_until(&mut again, landed);
    assert_eq!(raster(&again, "inplace").preview_ok("test fixture").unwrap().data_type, "Float32");
    // Saved before: as stored, and said.
    let old = text.replace("\"scaled\":true,", "").replace(",\"scaled\":true", "");
    let mut before = Session::new(Project::default());
    let mark = before.notice_mark();
    before.run("project.openText", &json!({"text": old})).unwrap();
    draw_until(&mut before, landed);
    let b = raster(&before, "inplace");
    assert!(!b.scaled && b.preview_ok("test fixture").unwrap().data_type == "UInt8");
    assert!(not_applied(&before, mark), "{:?}", before.notices_since(mark));
    // `"scaled": false`: as stored, said.
    let mark = s.notice_mark();
    s.run("layer.addUrl", &json!({"url": url, "name": "stored", "scaled": false})).unwrap();
    let stored = |s: &Session| s.map().layer_by_name("stored").and_then(|l| l.raster.as_ref()).is_some_and(|r| r.data.is_some());
    draw_until(&mut s, stored);
    assert!(!raster(&s, "stored").scaled && raster(&s, "stored").preview_ok("test fixture").unwrap().data_type == "UInt8");
    assert!(not_applied(&s, mark), "{:?}", s.notices_since(mark));
}

/// A file rewritten with another scale since it was read in place isn't read in the old units:
/// identify refuses it until it is reloaded, and then gives its values in the units it now says.
#[test]
fn a_file_rewritten_since_it_was_read_in_place_is_read_as_it_now_says_once_reloaded() {
    let d = dir("rewritten");
    let path = scaled_file(&d);
    let mut s = Session::new(Project::default());
    {
        let _held = HeldWhole::at(1_000_000);
        s.run("layer.addData", &json!({"path": path})).unwrap();
    }
    assert!(raster(&s, "aeti").tiled);
    // Pixel (100, 50) stores 150: 15 at a scale of 0.1.
    let (lon, lat) = pixel(100, 50, 2048);
    assert_eq!(identified(&mut s, lon, lat), "\"15\"");
    let bytes = example_with(&Example { size: 2048, tile: 512, scaled: true, scale: Some(0.2), ..Example::default() });
    std::fs::write(&path, bytes).unwrap();
    let v = s.run("identify", &json!({"lon": lon, "lat": lat, "mode": "visible"})).unwrap();
    let r = v["results"].as_array().and_then(|r| r.first()).cloned().unwrap_or(v.clone());
    assert!(r["pixelState"] == "failed" && r["pixelError"].as_str().is_some_and(|e| e.contains("Reload Data")), "{r}");
    {
        let _held = HeldWhole::at(1_000_000);
        s.run("layer.reloadData", &json!({"layer": "aeti"})).unwrap();
    }
    assert_eq!(identified(&mut s, lon, lat), "\"30\"");
    let at = json!({"layer": "aeti", "lon": lon, "lat": lat});
    let v = s.run("raster.spectral", &at).unwrap()["values"][0].as_f64().unwrap();
    assert!((v - 30.0).abs() < 1e-4, "{v}");
}

/// What scaling takes away from the values read from a file read in place is said, with its code,
/// once: identify of a pixel scaled onto the no-data value, and a tool reading the file. A pixel
/// scaled to a value says nothing.
#[test]
fn values_scaled_onto_no_data_in_place_are_said() {
    let d = dir("landed");
    let path = d.0.join("signed.tif");
    // Signed bytes, no-data −128, (x + y) % 100 − 50 a pixel: −50 × 2.56 is −128.
    let e = Example { size: 2048, tile: 512, int8: true, scaled: true, scale: Some(2.56), ..Example::default() };
    std::fs::write(&path, example_with(&e)).unwrap();
    let path = path.display().to_string();
    let mut s = Session::new(Project::default());
    {
        let _held = HeldWhole::at(1_000_000);
        s.run("layer.addData", &json!({"path": path, "name": "aeti"})).unwrap();
    }
    assert!(raster(&s, "aeti").tiled && raster(&s, "aeti").scaled);
    // A pixel scaled to a value: nothing said.
    let (lon, lat) = pixel(50, 51, 2048);
    let mark = s.notice_mark();
    assert_ne!(identified(&mut s, lon, lat), "\"NoData\"");
    assert!(!dropped(&s, mark), "{:?}", s.notices_since(mark));
    // One scaled onto no-data: none, said.
    let (lon, lat) = pixel(50, 50, 2048);
    let mark = s.notice_mark();
    assert_eq!(identified(&mut s, lon, lat), "\"NoData\"");
    let said: Vec<_> = s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedValue)).collect();
    assert!(said.len() == 1 && said[0].text.contains("1 value(s) scaled onto the no-data value"), "{said:?}");
    // A tool reading the file says those its read lost, once.
    let zone = d.0.join("zone.geojson");
    std::fs::write(
        &zone,
        r#"{"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {"id": 1},
            "geometry": {"type": "Polygon", "coordinates": [[[10.1, 45.1], [10.6, 45.1], [10.6, 45.6], [10.1, 45.6], [10.1, 45.1]]]}}]}"#,
    )
    .unwrap();
    s.run("layer.addData", &json!({"path": zone.display().to_string(), "name": "zone"})).unwrap();
    let mark = s.notice_mark();
    s.run("gp.run", &json!({"tool": "zonalStats", "params": {"raster": "aeti", "polygons": "zone", "output": "stats"}})).unwrap();
    let said: Vec<_> = s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedValue)).collect();
    assert!(said.len() == 1 && said[0].text.contains("scaled onto the no-data value"), "{said:?}");
}

/// A file read in place whose values were rounded as they were read and again as they were scaled
/// (Int32 values past 2²⁴, scaled by 0.3) says so when a tool reads it, though how many isn't known,
/// as a loss with its code; a file of values that fit says nothing of rounding.
#[test]
fn values_rounded_twice_in_place_are_said_when_a_tool_reads_them() {
    let d = dir("twice");
    let rounding = Example { size: 2048, tile: 512, wide: true, scaled: true, scale: Some(0.3), ..Example::default() };
    let rounded = rounding_said(&d, "wide.tif", &rounding);
    assert!(rounded.len() == 1 && rounded[0].text.contains("how many isn't known"), "{rounded:?}");
    let clean = rounding_said(&d, "plain.tif", &Example { size: 2048, tile: 512, ..Example::default() });
    assert!(clean.is_empty(), "{clean:?}");
}

/// The notices of values rounded (by their code) a zonal statistics run gives over the file `e`
/// describes, written as `file` in `d` and read in place.
fn rounding_said(d: &Dir, file: &str, e: &Example) -> Vec<crate::Notice> {
    let path = d.0.join(file);
    std::fs::write(&path, example_with(e)).unwrap();
    let mut s = Session::new(Project::default());
    {
        let _held = HeldWhole::at(1_000_000);
        s.run("layer.addData", &json!({"path": path.display().to_string(), "name": "aeti"})).unwrap();
    }
    assert!(raster(&s, "aeti").tiled, "{file} is read in place");
    let zone = d.0.join("zone.geojson");
    std::fs::write(
        &zone,
        r#"{"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {"id": 1},
            "geometry": {"type": "Polygon", "coordinates": [[[10.1, 45.1], [10.6, 45.1], [10.6, 45.6], [10.1, 45.6], [10.1, 45.1]]]}}]}"#,
    )
    .unwrap();
    s.run("layer.addData", &json!({"path": zone.display().to_string(), "name": "zone"})).unwrap();
    let mark = s.notice_mark();
    s.run("gp.run", &json!({"tool": "zonalStats", "params": {"raster": "aeti", "polygons": "zone", "output": "stats"}})).unwrap();
    s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::ChangedRounded)).cloned().collect()
}

/// A file of 64-bit samples read in place in physical units (its overview Float32) is still read
/// a block at a time in parts its stored width fits: a part fits half the samples it would were
/// the file 32-bit.
#[test]
fn a_scaled_64_bit_file_is_read_in_parts_its_stored_width_fits() {
    use crate::cmd::workflows::Input;
    let d = dir("wide-parts");
    let _past = BlocksPast::at(1000);
    let mut parts = Vec::new();
    for huge in [true, false] {
        let path = d.0.join(format!("f{huge}.tif"));
        std::fs::write(&path, example_with(&Example { size: 2048, tile: 512, huge, scaled: true, ..Example::default() })).unwrap();
        let mut s = Session::new(Project::default());
        {
            let _held = HeldWhole::at(1_000_000);
            s.run("layer.addData", &json!({"path": path.display().to_string(), "name": "aeti"})).unwrap();
        }
        let held = raster(&s, "aeti").preview_ok("test fixture").cloned().unwrap();
        assert_eq!(held.data_type, "Float32", "huge {huge}");
        let input = Input::of(&s, "aeti").unwrap();
        let reading = crate::cmd::in_blocks::plan_read(&input).unwrap();
        // A part of three quarters of what a part read takes, one band.
        let side = ((rustgis_data::raster::max_samples() as f64 * 0.75).sqrt()) as u32;
        parts.push(reading.part_fits(side, side));
    }
    assert_eq!(parts, vec![false, true], "64-bit stored samples count twice, 8-bit once");
}

/// Reads a block at a time a file past `max` samples on this thread while it lives.
struct BlocksPast;

impl BlocksPast {
    fn at(max: usize) -> BlocksPast {
        crate::cmd::in_blocks::BLOCKS_PAST.with(|c| c.set(Some(max)));
        BlocksPast
    }
}

impl Drop for BlocksPast {
    fn drop(&mut self) {
        crate::cmd::in_blocks::BLOCKS_PAST.with(|c| c.set(None));
    }
}

/// A file too large to read whole, read a block at a time by a raster function, whose values were
/// rounded as they were read and again as they were scaled, says so, though how many isn't known.
#[test]
fn values_rounded_twice_in_blocks_are_said() {
    let d = dir("twice-blocks");
    let path = d.0.join("wide.tif");
    let e = Example { size: 2048, tile: 512, wide: true, scaled: true, scale: Some(0.3), ..Example::default() };
    std::fs::write(&path, example_with(&e)).unwrap();
    let (_held, _blocks) = (HeldWhole::at(1_000_000), BlocksPast::at(4_100_000));
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string(), "name": "aeti"})).unwrap();
    assert!(raster(&s, "aeti").tiled && raster(&s, "aeti").scaled);
    let input = crate::cmd::workflows::Input::of(&s, "aeti").unwrap();
    assert!(crate::cmd::in_blocks::plan_read(&input).is_some(), "read a block at a time");
    let mark = s.notice_mark();
    s.run("raster.function", &json!({"layer": "aeti", "function": "threshold", "band": 1, "value": 0, "name": "out"})).unwrap();
    let notices = s.notices_since(mark);
    assert!(notices.iter().any(|n| n.loss() == Some(LossCode::ChangedRounded) && n.text.contains("how many isn't known")), "{notices:?}");
}

/// A file read in place whose scale its `.aux.xml` sidecar gives is in physical units too: its
/// overview and identify agree with the file held whole.
#[test]
fn a_sidecars_scale_applies_to_a_file_read_in_place() {
    let d = dir("sidecar");
    let path = d.0.join("aeti.tif");
    std::fs::write(&path, example_with(&Example { size: 2048, tile: 512, ..Example::default() })).unwrap();
    std::fs::write(
        d.0.join("aeti.tif.aux.xml"),
        r#"<PAMDataset><PAMRasterBand band="1"><Scale>0.1</Scale><Offset>0</Offset></PAMRasterBand></PAMDataset>"#,
    )
    .unwrap();
    let path = path.display().to_string();
    let mut whole = Session::new(Project::default());
    whole.run("layer.addData", &json!({"path": path})).unwrap();
    assert!(!raster(&whole, "aeti").tiled);
    let mut s = Session::new(Project::default());
    {
        let _held = HeldWhole::at(1_000_000);
        s.run("layer.addData", &json!({"path": path})).unwrap();
    }
    assert!(raster(&s, "aeti").tiled, "read in place with its sidecar");
    let o = raster(&s, "aeti").preview_ok("test fixture").cloned().unwrap();
    assert_eq!(o.data_type, "Float32");
    assert!(o.bands[0].stats.max <= 25.5 + 1e-3, "{:?}", o.bands[0].stats);
    let (lon, lat) = pixel(100, 50, 2048);
    assert_eq!(identified(&mut s, lon, lat), identified(&mut whole, lon, lat));
    assert_eq!(identified(&mut s, lon, lat), "\"15\"");
}

/// `raster.scaled` switches a file read in place, which stays read in place (#3954): its overview
/// and identify give the values in the units asked.
#[test]
fn a_tiled_file_read_in_place_switches_units() {
    let d = dir("switch");
    let path = scaled_file(&d);
    let _held = HeldWhole::at(1_000_000);
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": path})).unwrap();
    // Pixel (100, 30) stores 130.
    let (lon, lat) = pixel(100, 30, 2048);
    let value = |s: &mut Session| identified(s, lon, lat).trim_matches('"').parse::<f64>().unwrap();
    let state = |s: &Session| {
        let rl = raster(s, "aeti");
        (rl.tiled, rl.scaled, rl.preview_ok("test fixture").unwrap().bands[0].stats.max)
    };
    assert!((value(&mut s) - 13.0).abs() < 1e-3);
    s.run("raster.scaled", &json!({"layer": "aeti"})).unwrap();
    let (tiled, scaled, max) = state(&s);
    assert!(tiled && !scaled && max > 200.0, "{tiled} {scaled} {max}");
    assert!((value(&mut s) - 130.0).abs() < 1e-3);
    s.run("raster.scaled", &json!({"layer": "aeti"})).unwrap();
    let (tiled, scaled, max) = state(&s);
    assert!(tiled && scaled && max <= 25.5 + 1e-3, "{tiled} {scaled} {max}");
    assert!((value(&mut s) - 13.0).abs() < 1e-3);
}
