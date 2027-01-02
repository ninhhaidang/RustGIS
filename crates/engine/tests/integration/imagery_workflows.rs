//! Imagery statistics, classification, and sharing across commands.

use crate::common::raster_fixture::two_class_b64;
use crate::common::{new_session, world};
use rustgis_engine::{Project, Session};
use serde_json::{Value, json};

/// Training read in place a view at a time: the view holds none of the training polygons, yet
/// a model and a supervised classification learn from all of them, read from the source, and the
/// rows the source can't give are said once.
#[test]
fn training_layers_read_in_place_train_from_their_whole_source() {
    // Removed however the test ends.
    struct Dir(std::path::PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let dir = Dir(std::env::temp_dir().join(format!("rustgis-whole-training-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&dir.0);
    std::fs::create_dir_all(&dir.0).unwrap();
    let dir = &dir.0;
    let square = |class: &str, x: f64| json!({"type": "Feature", "properties": {"class": class}, "geometry": {"type": "Polygon", "coordinates": [[[x, 45.002], [x + 0.013, 45.002], [x + 0.013, 45.035], [x, 45.035], [x, 45.002]]]}});
    let bad = json!({"type": "Feature", "properties": {"class": "field"}, "geometry": {"type": "Polygon", "coordinates": "x"}});
    // The notice for the one row of the training layer its source can't give.
    let one_unread = rustgis_engine::cmd::whole::unread_notice("training", 1);
    let unread = |s: &Session| s.notices.iter().filter(|n| n.text == one_unread).count();
    for (file, extra) in [("clean.geojson", None), ("bad.geojson", Some(bad.clone()))] {
        let mut features = vec![square("water", 10.002), square("field", 10.025)];
        features.extend(extra.clone());
        let path = dir.join(file);
        std::fs::write(&path, json!({"type": "FeatureCollection", "features": features}).to_string()).unwrap();
        let mut s = world();
        s.run("layer.addDataBytes", &json!({"fileName": "scene.tif", "data": two_class_b64()})).unwrap();
        let id = s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true, "name": "training"})).unwrap()["layer"]
            .as_u64()
            .unwrap() as u32;
        // The view is far from the polygons: the layer holds none of them.
        s.map_mut().sync_sources(&rustgis_geom::Extent::new(-61.0, -11.0, -59.0, -9.0), 1000.0, true);
        let l = s.map().layer(id).unwrap();
        assert!(l.is_streamed() && l.dataset.features.is_empty(), "{file}: a window without the polygons");
        let said = usize::from(extra.is_some());
        let train = json!({"layer": "scene", "training": "training", "classField": "class", "bands": [1, 2], "epochs": 5});
        let r = s.run("dl.train", &train).unwrap_or_else(|e| panic!("{file}: {e}"));
        assert_eq!(r["classes"], json!(["water", "field"]), "{file}: {r}");
        assert_eq!(unread(&s), said, "{file}: dl.train");
        let r = s.run("dl.classify", &train).unwrap_or_else(|e| panic!("{file}: {e}"));
        assert_eq!(r["classes"].as_array().unwrap().len(), 2, "{file}: {r}");
        assert_eq!(unread(&s), 2 * said, "{file}: dl.classify");
        let r = s.run("raster.classifySupervised", &json!({"layer": "scene", "training": "training", "classField": "class"})).unwrap();
        assert_eq!(r["classes"].as_array().unwrap().len(), 2, "{file}: {r}");
        assert_eq!(unread(&s), 3 * said, "{file}: raster.classifySupervised");
        // The live layer still reads its view: nothing was loaded into it.
        let l = s.map().layer(id).unwrap();
        assert!(l.is_streamed() && l.dataset.features.is_empty(), "{file}");
    }
    // A class whose only polygon can't be read: the error says the rows left out, its likely cause.
    let path = dir.join("lost-class.geojson");
    std::fs::write(&path, json!({"type": "FeatureCollection", "features": [square("water", 10.002), bad]}).to_string()).unwrap();
    let mut s = world();
    s.run("layer.addDataBytes", &json!({"fileName": "scene.tif", "data": two_class_b64()})).unwrap();
    s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true, "name": "training"})).unwrap();
    for command in ["dl.train", "raster.classifySupervised"] {
        let err = s.run(command, &json!({"layer": "scene", "training": "training", "classField": "class", "epochs": 5})).unwrap_err();
        assert!(err.contains(&one_unread), "{command}: {err}");
    }
}

#[test]
fn deep_learning_hosted_imagery_and_sharing() {
    let dir = std::env::temp_dir().join(format!("rustgis-share-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = |f: &str| dir.join(f).to_str().unwrap().to_string();
    let mut s = world();
    s.run("layer.addDataBytes", &json!({"fileName": "scene.tif", "data": two_class_b64()})).unwrap();
    let training = json!({"type": "FeatureCollection", "features": [
        {"type": "Feature", "properties": {"class": "water"}, "geometry": {"type": "Polygon", "coordinates": [[[10.002, 45.002], [10.015, 45.002], [10.015, 45.035], [10.002, 45.035], [10.002, 45.002]]]}},
        {"type": "Feature", "properties": {"class": "field"}, "geometry": {"type": "Polygon", "coordinates": [[[10.025, 45.002], [10.038, 45.002], [10.038, 45.035], [10.025, 45.035], [10.025, 45.002]]]}}]});
    s.run("layer.addDataText", &json!({"fileName": "training.geojson", "text": training.to_string()})).unwrap();
    assert!(s.run("dl.package", &json!({"path": path("x.rgisdlpk")})).is_err(), "no model yet");
    // A class whose polygon misses the raster is named in the error.
    let lost = json!({"type": "FeatureCollection", "features": [
        {"type": "Feature", "properties": {"class": "water"}, "geometry": {"type": "Polygon", "coordinates": [[[10.002, 45.002], [10.015, 45.002], [10.015, 45.035], [10.002, 45.035], [10.002, 45.002]]]}},
        {"type": "Feature", "properties": {"class": "lost"}, "geometry": {"type": "Polygon", "coordinates": [[[-60.0, -10.0], [-59.0, -10.0], [-59.0, -9.0], [-60.0, -9.0], [-60.0, -10.0]]]}}]});
    s.run("layer.addDataText", &json!({"fileName": "lost.geojson", "text": lost.to_string()})).unwrap();
    let err = s.run("dl.train", &json!({"layer": "scene", "training": "lost", "classField": "class"})).unwrap_err();
    assert!(err.contains("'lost'"), "{err}");
    let r = s
        .run(
            "dl.classify",
            &json!({"layer": "scene", "training": "training", "classField": "class", "bands": [1, 2], "epochs": 30, "model": "landcover"}),
        )
        .unwrap();
    assert!(r["accuracy"].as_f64().unwrap() > 0.95, "{r}");
    let classes = r["classes"].as_array().unwrap();
    assert!(classes.iter().all(|c| c["pixels"].as_u64().unwrap() > 700), "both halves classified: {r}");
    // Package, remove, import, apply again.
    s.run("dl.package", &json!({"path": path("landcover.rgisdlpk")})).unwrap();
    s.run("dl.remove", &json!({"model": "landcover"})).unwrap();
    assert!(s.project.dl_models.is_empty());
    s.run("dl.import", &json!({"path": path("landcover.rgisdlpk")})).unwrap();
    s.run("dl.classify", &json!({"layer": "scene", "model": "landcover", "name": "again"})).unwrap();
    assert!(s.run("dl.import", &json!({"data": "UEsFBgAAAAAAAAAAAAAAAAAAAAAAAA=="})).is_err(), "an empty zip");
    // Importing again doesn't replace the model; retraining it by name does, and says so.
    let r = s.run("dl.import", &json!({"path": path("landcover.rgisdlpk")})).unwrap();
    assert_eq!(r["model"], "landcover 2");
    let r = s
        .run(
            "dl.train",
            &json!({"layer": "scene", "training": "training", "classField": "class", "bands": [1, 2], "epochs": 5, "model": "landcover"}),
        )
        .unwrap();
    assert_eq!(r["replaced"], true);
    assert_eq!(s.project.dl_models.len(), 2);
    // Hosted imagery: tiles in a zip, transparent outside the raster.
    let r = s.run("imagery.hostedImagery", &json!({"layer": "scene", "path": path("tiles.zip"), "minZoom": 10, "maxZoom": 12})).unwrap();
    assert!(r["tiles"].as_u64().unwrap() >= 3);
    let entries = rustgis_data::zip::read(&std::fs::read(path("tiles.zip")).unwrap()).unwrap();
    assert!(entries.iter().any(|e| e.0 == "tiles.json") && entries.iter().any(|e| e.0.starts_with("tiles/12/")));

    // Sharing to a data store.
    assert!(s.run("share.webMap", &Value::Null).is_err(), "no path and no data store");
    s.run("share.dataStore", &json!({"name": "out", "path": dir.to_str().unwrap()})).unwrap();
    assert!(s.run("share.dataStore", &json!({"path": path("missing")})).is_err());
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "graduated", "field": "pop_est"})).unwrap();
    s.run("share.webMap", &Value::Null).unwrap();
    let html = std::fs::read_to_string(path("World.html")).unwrap();
    assert!(
        html.contains("<canvas") && html.contains("\"Countries\"") && html.contains("data:image/png;base64,"),
        "vector and raster layers"
    );
    s.run("share.webLayer", &json!({"layer": "Countries"})).unwrap();
    let z = rustgis_data::zip::read(&std::fs::read(path("Countries.zip")).unwrap()).unwrap();
    for f in ["collections.json", "conformance.json", "style.json", "index.html", "collections/countries/items.json"] {
        assert!(z.iter().any(|e| e.0 == f), "{f}");
    }
    s.run("share.webStyle", &json!({"layer": "Countries"})).unwrap();
    let style: Value = serde_json::from_slice(&std::fs::read(path("Countries.json")).unwrap()).unwrap();
    assert_eq!(style["version"], 8);
    assert_eq!(style["layers"][0]["paint"]["fill-color"][0], "step", "graduated colours as a step expression");
    // What a style leaves out of the labels is the last notice, after the one saying it's shared.
    s.run("labels.enable", &json!({"layer": "Cities", "on": true})).unwrap();
    s.run("labels.class.add", &json!({"layer": "Cities", "name": "Big", "where": "pop_max > 5000000"})).unwrap();
    let last_two = |s: &Session| s.notices.iter().rev().take(2).map(|n| n.text.clone()).collect::<Vec<_>>();
    s.run("share.webStyle", &json!({"layer": "Cities"})).unwrap();
    let said = last_two(&s);
    assert!(said[0].contains("labels every feature with its Default class") && said[1].starts_with("Shared Cities"), "{said:?}");
    s.run("labels.class.update", &json!({"layer": "Cities", "visible": false})).unwrap();
    s.run("share.webStyle", &json!({"layer": "Cities"})).unwrap();
    let said = last_two(&s);
    assert!(said[0].contains("has no labels") && said[1].starts_with("Shared Cities"), "{said:?}");
    // A hidden Default alone is said too: the labels are on, and the style has none.
    s.run("labels.class.clear", &json!({"layer": "Cities"})).unwrap();
    s.run("share.webStyle", &json!({"layer": "Cities"})).unwrap();
    let said = last_two(&s);
    assert!(said[0].ends_with("its Default class is hidden.") && said[1].starts_with("Shared Cities"), "{said:?}");
    s.run("share.locator", &json!({"layer": "Cities", "fields": ["name"]})).unwrap();
    let r = s.run("locator.find", &json!({"text": "paris", "zoom": true})).unwrap();
    assert_eq!(r["matches"][0]["text"], "Paris");
    assert!((s.map().center_lonlat().x - 2.35).abs() < 0.1);
    s.run("share.geodataService", &Value::Null).unwrap();
    s.run("model.new", &json!({"name": "Buffer", "steps": [{"tool": "buffer", "params": {"input": "Cities", "distance": 10}}]})).unwrap();
    s.run("share.webTool", &Value::Null).unwrap();
    s.run("model.import", &json!({"path": path("Buffer.rgistool")})).unwrap();
    assert_eq!(s.project.models.len(), 2);
    s.run("layer.extrusion", &json!({"layer": "Countries", "type": "height", "height": 100000})).unwrap();
    s.run("share.webScene", &Value::Null).unwrap();
    let g: Value = serde_json::from_slice(&std::fs::read(path("World.gltf")).unwrap()).unwrap();
    assert_eq!(g["asset"]["version"], "2.0");
    assert!(g["meshes"].as_array().unwrap().len() >= 2);
    assert!(s.run("share.linkChart", &Value::Null).is_err(), "no relationships yet");
    s.run("data.relate", &json!({"name": "Country of city", "origin": "Countries", "originKey": "name", "destination": "Cities", "destinationKey": "adm0name"})).unwrap();
    s.run("share.linkChart", &Value::Null).unwrap();
    assert!(std::fs::read_to_string(path("Relationships.html")).unwrap().contains("<svg"));
    // Manage: update in place; jobs list them.
    let before = s.project.shared.len();
    s.run("share.saveWebMap", &Value::Null).unwrap();
    s.run("share.replaceWebLayer", &json!({"layer": "Lakes"})).unwrap();
    s.run("share.saveWebScene", &Value::Null).unwrap();
    s.run("share.saveWebLinkChart", &Value::Null).unwrap();
    assert_eq!(s.project.shared.len(), before, "updated, not added");
    let z = rustgis_data::zip::read(&std::fs::read(path("Countries.zip")).unwrap()).unwrap();
    assert!(z.iter().any(|e| e.0 == "collections/lakes/items.json"), "the web layer now holds the lakes");
    s.run("share.upload", &json!({"path": path("landcover.rgisdlpk"), "store": "out"})).unwrap_err();
    let up = dir.join("upload_src");
    std::fs::create_dir_all(&up).unwrap();
    std::fs::write(up.join("notes.txt"), "hello").unwrap();
    s.run("share.upload", &json!({"path": up.join("notes.txt").to_str().unwrap()})).unwrap();
    assert!(dir.join("notes.txt").exists());
    let jobs = s.run("share.jobs", &Value::Null).unwrap();
    assert_eq!(jobs["items"].as_array().unwrap().len(), before + 1);
    // A second file of that name isn't written over the first.
    assert!(s.run("share.upload", &json!({"path": up.join("notes.txt").to_str().unwrap()})).is_err());
    // Shares and data stores listed by an opened project aren't written to (their paths come
    // from the file) until they're shared or registered again.
    s.project = Project::from_json(&serde_json::to_string(&s.project).unwrap()).unwrap();
    let err = s.run("share.saveWebMap", &Value::Null).unwrap_err();
    assert!(err.contains("came with the opened project"), "{err}");
    let err = s.run("share.webMap", &Value::Null).unwrap_err();
    assert!(err.contains("came with the opened project"), "{err}");
    s.run("share.dataStore", &json!({"name": "out", "path": dir.to_str().unwrap()})).unwrap();
    s.run("share.webMap", &Value::Null).unwrap();
    s.run("share.dataStore", &json!({"remove": "out"})).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// An RGBA orthophoto whose see-through cells hold −3.4e38 (a Float32 one, as an export from
/// before #1759 wrote it, its alpha 0 to 255 as that file had it), with opaque black cells, on
/// 40 × 40 one-metre cells in UTM zone 11N: see-through in its left ten columns, black along its
/// top row. With its colours, which are 10 to 249 elsewhere.
#[cfg(not(target_arch = "wasm32"))]
fn see_through_ortho(name: &str, see: impl Fn(usize) -> bool, offset: f32) -> rustgis_data::raster::Raster {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
    let (w, n) = (40usize, 1600usize);
    let colour = |b: usize| -> Vec<f32> {
        (0..n).map(|i| if see(i) { -3.4e38 } else if i < w { 0.0 } else { (10 + (i * 7 + b * 60) % 240) as f32 } + offset).collect()
    };
    let alpha = (0..n).map(|i| if see(i) { 0.0 } else { 255.0 }).collect();
    let gt = GeoTransform { origin_x: 500_000.0, origin_y: 4_800_040.0, pixel_width: 1.0, pixel_height: -1.0 };
    let utm = Crs::from_epsg(32611).unwrap();
    Raster::new(name, 40, 40, vec![colour(0), colour(1), colour(2), alpha], gt, utm, None, ColorHint::Rgb { alpha: true }, "Float32")
        .unwrap()
}

/// The cells an RGBA raster's alpha draws see-through are left out of its colour bands'
/// statistics (#1810): read from a file, projected (nearest) and clipped to a polygon. Its opaque
/// black cells count, its alpha band counts every cell, and the stretch shared from it (`like`)
/// spans its opaque colours, not −3.4e38.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn see_through_cells_are_left_out_of_an_rgba_rasters_statistics() {
    use rustgis_data::raster::geotiff;
    let dir = std::env::temp_dir().join(format!("rustgis-see-through-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("ortho.tif");
    std::fs::write(&path, geotiff::write(&see_through_ortho("ortho", |i| i % 40 < 10, 0.0), 0).unwrap()).unwrap();
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": path, "name": "ortho"})).unwrap();
    let tr = rustgis_data::raster::Crs::from_epsg(32611).unwrap().transformer().unwrap();
    let ll = |x: f64, y: f64| {
        let c = tr.to_lonlat(rustgis_geom::Coord::new(x, y)).unwrap();
        json!([c.x, c.y])
    };
    // A square over the middle, across the see-through columns.
    s.run("layer.template", &json!({"template": "polygons", "name": "Boundary"})).unwrap();
    let ring = [
        ll(500_005.0, 4_800_035.0),
        ll(500_035.0, 4_800_035.0),
        ll(500_035.0, 4_800_005.0),
        ll(500_005.0, 4_800_005.0),
        ll(500_005.0, 4_800_035.0),
    ];
    s.run("edit.addFeature", &json!({"layer": "Boundary", "geometry": {"type": "Polygon", "coordinates": [ring]}})).unwrap();
    s.run("raster.project", &json!({"layer": "ortho", "crs": 32611, "cellSize": 1.0, "resampling": "nearest", "name": "projected"}))
        .unwrap();
    s.run(
        "raster.process",
        &json!({"layer": "ortho", "operation": "clip", "polygon": "Boundary", "selectedOnly": false, "name": "clipped"}),
    )
    .unwrap();
    for name in ["ortho", "projected", "clipped"] {
        let r = s.map().layer_by_name(name).unwrap().raster.as_ref().unwrap().preview_ok("test fixture").cloned().unwrap();
        // The cells its alpha shows: alpha above half a 256th of opaque (Float32's 1).
        let shown = r.bands[3].data.iter().filter(|a| **a >= 0.5 / 255.0).count();
        assert!(shown > 0 && shown < r.bands[3].data.len(), "{name}: {shown}");
        let info = s.run("raster.info", &json!({"layer": name})).unwrap();
        for b in 0..3 {
            let band = &info["bands"][b];
            assert_eq!(band["validPixels"], json!(shown), "{name} band {b}: {band}");
            let (min, max) = (band["min"].as_f64().unwrap(), band["max"].as_f64().unwrap());
            assert!((0.0..=249.0).contains(&min) && (10.0..=249.0).contains(&max), "{name} band {b}: {band}");
        }
        assert_eq!(info["bands"][3]["validPixels"], json!(r.bands[3].data.len()), "{name}");
    }
    // The file's black row counts.
    assert_eq!(s.run("raster.info", &json!({"layer": "ortho"})).unwrap()["bands"][0]["min"], json!(0.0));
    // The range now drawn, shared: within the opaque colours.
    s.run("raster.stretch", &json!({"layer": "ortho", "like": "ortho"})).unwrap();
    let style = &s.map().layer_by_name("ortho").unwrap().raster.as_ref().unwrap().style;
    let rustgis_map::raster::Stretch::Custom { bands: Some(bands), .. } = style.stretch else { panic!("{:?}", style.stretch) };
    assert!(bands.iter().all(|[lo, hi]| (0.0..=249.0).contains(lo) && (0.0..=249.0).contains(hi) && lo < hi), "{bands:?}");
    let _ = std::fs::remove_dir_all(dir);
}

/// Change Detection leaves out a cell either raster draws see-through (#1810): the first's left
/// ten columns, holding −3.4e38, and the second's bottom ten rows, holding a stray 7, on the same
/// grid and on one moved 0.4 m. Every cell both show compares, black ones included: 5 apart. A
/// second moved five cells east, see-through in its own right ten columns, has its alpha
/// resampled as its band is: read at the first's cells instead, it would hide other columns.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn change_detection_leaves_out_see_through_cells() {
    use rustgis_data::raster::Raster;
    let before = see_through_ortho("before", |i| i % 40 < 10, 0.0);
    // Five cells east: its column k is the first's column k + 5, with the first's colours plus 5
    // (its first five columns cover the first's see-through ones), see-through from its column 30.
    let moved = {
        let see = |i: usize| i % 40 >= 30;
        let bands = (0..4)
            .map(|b| {
                (0..1600)
                    .map(|i| match (b, see(i)) {
                        (3, true) => 0.0,
                        (3, false) => 255.0,
                        (_, true) => 7.0,
                        (_, false) => before.bands[b].data[i + 5] + 5.0,
                    })
                    .collect()
            })
            .collect();
        let mut gt = before.transform;
        gt.origin_x += 5.0;
        Raster::new("after moved", 40, 40, bands, gt, before.crs, None, before.color.clone(), "Float32").unwrap()
    };
    let mut after = see_through_ortho("after", |i| i >= 1200, 5.0);
    for band in after.bands.iter_mut().take(3) {
        for v in band.data.iter_mut().skip(1200) {
            *v = 7.0;
        }
    }
    let shifted = {
        let mut gt = after.transform;
        gt.origin_x += 0.4;
        let bands = after.bands.iter().map(|b| b.data.clone()).collect();
        Raster::new("after shifted", 40, 40, bands, gt, after.crs, None, after.color.clone(), "Float32").unwrap()
    };
    let mut s = new_session(Project::default());
    for r in [before, after, shifted, moved] {
        let name = r.name.clone();
        let bytes = rustgis_data::raster::geotiff::write(&r, 0).unwrap();
        rustgis_engine::cmd::raster::add_raster(&mut s, &name, rustgis_map::RasterLayer::from_bytes(r, "x.tif", bytes)).unwrap();
    }
    for after in ["after", "after shifted"] {
        let out = format!("{after} change");
        s.run("raster.change", &json!({"before": "before", "after": after, "method": "difference", "name": out})).unwrap();
        let r = s.map().layer_by_name(&out).unwrap().raster.as_ref().unwrap().preview_ok("test fixture").cloned().unwrap();
        let kept: Vec<f32> = r.bands[0].data.iter().copied().filter(|v| r.is_valid(*v)).collect();
        // Opaque in both: columns 10 to 39 of rows 0 to 29. The shift of 0.4 m east keeps each
        // cell's centre in the same column of the second.
        assert_eq!(kept.len(), 30 * 30, "{after}");
        assert!(kept.iter().all(|v| *v == 5.0), "{after}: {:?}", kept.iter().find(|v| **v != 5.0));
    }
    // Moved: the first's columns 0 to 4 are off the second, 5 to 9 see-through in the first, and
    // 35 to 39 the second's see-through 30 to 34; 10 to 34 of every row compare, 5 apart. Its alpha
    // read at the first's cells would hide 30 to 39 instead (800 cells, and 7s compared).
    let mark = s.notice_mark();
    s.run("raster.change", &json!({"before": "before", "after": "after moved", "method": "difference", "name": "moved change"})).unwrap();
    // None is counted as outside the second (#4580): columns 0 to 4, off it, are see-through in the
    // first, and 35 to 39 are inside it, see-through in it.
    let outside: Vec<String> = s
        .notices_since(mark)
        .iter()
        .filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedOutsideInput))
        .map(|n| n.text.clone())
        .collect();
    assert_eq!(outside, Vec::<String>::new());
    let r = s.map().layer_by_name("moved change").unwrap().raster.as_ref().unwrap().preview_ok("test fixture").cloned().unwrap();
    let kept: Vec<usize> = (0..1600).filter(|i| r.is_valid(r.bands[0].data[*i])).collect();
    assert_eq!(kept.len(), 25 * 40);
    assert!(
        kept.iter().all(|i| (10..35).contains(&(i % 40)) && r.bands[0].data[*i] == 5.0),
        "{:?}",
        kept.iter().find(|i| r.bands[0].data[**i] != 5.0)
    );
}
