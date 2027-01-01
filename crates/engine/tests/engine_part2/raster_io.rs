//! Raster imports, in-place reads, exports, and processing commands.

use crate::common::layer_fixtures::with_raster;
#[cfg(not(target_arch = "wasm32"))]
use crate::common::raster_fixture::grib1_message;
use crate::common::raster_fixture::{dem_b64, utm_tiff_b64};
use crate::common::scaled_raster_fixture::{draw_until, scaled_tiff};
use crate::common::temp_dir::Dir;
use crate::common::{new_session, world};
use crate::range_server_fixture::{serve_file, serve_ranges, serve_refusing_from};
use rustgis_engine::{Project, Session};
use serde_json::{Value, json};

/// The pixel identify gives with no feature under the click (Selectable's fallback, and what the
/// spectral profile reads) is the one of the raster drawn on top: a higher depth priority above
/// whatever the order, as the renderer draws them (#2488).
#[test]
fn identify_takes_the_pixel_of_the_raster_drawn_on_top_by_priority() {
    let mut s = with_raster();
    s.run("layer.addDataBytes", &json!({"fileName": "upper.tif", "data": utm_tiff_b64()})).unwrap();
    for l in ["Cities", "Rivers", "Lakes", "Countries"] {
        s.run("layer.visibility", &json!({"layer": l, "visible": false})).unwrap();
    }
    let top = |s: &Session| rustgis_engine::cmd::raster::identify(s, -81.0, 42.0).map(|v| v["layer"].clone());
    let layers =
        |v: &Value| -> Vec<String> { v["results"].as_array().unwrap().iter().map(|r| r["layer"].as_str().unwrap().to_string()).collect() };
    // Added last, upper is drawn on top.
    assert_eq!(top(&s), Some(json!("upper")));
    let v = s.run("identify", &json!({"lon": -81.0, "lat": 42.0, "mode": "visible"})).unwrap();
    assert_eq!(layers(&v), ["upper", "scene"], "{v}");
    // A higher priority draws scene over it whatever the order.
    s.run("layer.priority", &json!({"layer": "scene", "value": 1})).unwrap();
    assert_eq!(top(&s), Some(json!("scene")));
    for mode in ["topmost", "selectable"] {
        let v = s.run("identify", &json!({"lon": -81.0, "lat": 42.0, "mode": mode})).unwrap();
        assert_eq!(v["layer"], "scene", "{mode}: {v}");
    }
    let v = s.run("identify", &json!({"lon": -81.0, "lat": 42.0, "mode": "visible"})).unwrap();
    assert_eq!(layers(&v), ["scene", "upper"], "{v}");
}

/// A raster's pixel answers a topmost click like a feature does (#2488): a WMS layer drawn over the
/// raster is asked, one under it isn't (as under a feature, #808); visible asks it either way.
#[test]
fn identify_asks_a_wms_layer_under_a_raster_only_in_visible_mode() {
    const WMS: &str = r#"<WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms" xmlns:xlink="http://www.w3.org/1999/xlink">
<Service><Title>Test WMS</Title></Service>
<Capability><Request><GetMap><Format>image/png</Format><DCPType><HTTP><Get><OnlineResource xlink:href="https://maps.example.com/wms?"/></Get></HTTP></DCPType></GetMap>
<GetFeatureInfo><Format>application/geo+json</Format><DCPType><HTTP><Get><OnlineResource xlink:href="https://maps.example.com/info?"/></Get></HTTP></DCPType></GetFeatureInfo></Request>
<Layer queryable="1"><Title>Root</Title><CRS>EPSG:3857</CRS><Layer><Name>roads</Name><Title>Roads</Title></Layer></Layer></Capability></WMS_Capabilities>"#;
    let mut s = with_raster();
    for l in ["Cities", "Rivers", "Lakes", "Countries"] {
        s.run("layer.visibility", &json!({"layer": l, "visible": false})).unwrap();
    }
    s.run("service.add", &json!({"url": "https://maps.example.com/wms", "layer": "roads", "text": WMS})).unwrap();
    let identify = |s: &mut Session, mode: &str| s.run("identify", &json!({"lon": -81.0, "lat": 42.0, "mode": mode})).unwrap();
    let asked = |v: &Value| -> Vec<String> {
        v["featureInfo"].as_array().into_iter().flatten().map(|a| a["tileLayer"].as_str().unwrap_or_default().to_string()).collect()
    };
    // Added last, the WMS layer is drawn over the raster: topmost shows the pixel and asks it.
    let v = identify(&mut s, "topmost");
    assert_eq!((v["layer"].clone(), asked(&v)), (json!("scene"), vec!["Roads".to_string()]), "{v}");
    // Under all the map's layers, the raster is drawn over it: only visible asks it.
    s.run("map.setTiles", &json!({"name": "Roads", "move": "bottom"})).unwrap();
    let v = identify(&mut s, "topmost");
    assert_eq!(v["layer"], "scene", "{v}");
    assert!(asked(&v).is_empty(), "{v}");
    let v = identify(&mut s, "visible");
    assert_eq!((v["layer"].clone(), asked(&v)), (json!("scene"), vec!["Roads".to_string()]), "{v}");
}

/// A box whose corners the raster's system refuses (#1925) is placed by its part over the raster:
/// a UTM zone 17 scene near 42°N clipped to a box holding it, whose corners on the equator are
/// 91° and 89° from the zone's meridian, is the whole scene, not a window from the north corners
/// alone, which misses it.
#[test]
fn a_raster_clipped_to_a_box_with_refused_corners_keeps_what_the_box_holds() {
    let mut s = with_raster();
    let t = rustgis_data::raster::Crs::from_epsg(32617).unwrap().transformer().unwrap();
    let at = |x, y| t.from_lonlat(rustgis_geom::Coord::new(x, y));
    assert!(at(10.0, 0.0).is_none() && at(-170.0, 0.0).is_none() && at(10.0, 50.0).is_some() && at(-170.0, 50.0).is_some());
    s.run("raster.process", &json!({"layer": "scene", "operation": "clip", "extent": [-170.0, 0.0, 10.0, 50.0], "name": "part"})).unwrap();
    let part = s.map().layer_by_name("part").and_then(|l| l.raster.as_ref()?.preview_ok("test fixture").cloned()).unwrap();
    assert_eq!((part.width, part.height), (8, 6));
}

#[test]
fn raster_layers_open_style_identify_and_round_trip() {
    let mut s = with_raster();
    let l = s.map().layers.first().unwrap();
    assert!(l.is_raster(), "a new raster goes on top, as every new layer does (#808)");
    assert_eq!(l.name, "scene");
    assert_eq!(s.active_layer, Some(l.id));
    let e = l.extent();
    assert!((e.center().x + 81.0).abs() < 0.1 && (e.center().y - 42.0).abs() < 0.1, "{e:?}");
    // Rendering, stretches and enhancement.
    for p in [
        json!({"type": "stretch", "band": 2, "ramp": "Terrain"}),
        json!({"type": "classify", "classes": 4, "method": "quantile"}),
        json!({"type": "unique"}),
        json!({"type": "shadedRelief", "azimuth": 270}),
        json!({"type": "rgb"}),
    ] {
        s.run("raster.symbology", &p).unwrap_or_else(|e| panic!("{p}: {e}"));
    }
    // Manual with no bounds and no Classify to keep them from is refused (#4074).
    assert!(s.run("raster.symbology", &json!({"type": "classify", "method": "manual"})).is_err());
    assert!(s.run("raster.symbology", &json!({"type": "colormap"})).is_err());
    assert!(s.run("raster.symbology", &json!({"band": 9})).is_err());
    s.run("raster.bands", &json!({"red": 3, "green": 2, "blue": 1})).unwrap();
    s.run("raster.symbology", &json!({"type": "rgb"})).unwrap(); // keeps the combination
    assert!(s.run("raster.bands", &json!({"preset": "colorInfrared"})).is_err(), "no band 4");
    s.run("raster.stretch", &json!({"type": "standardDeviation", "n": 2.5})).unwrap();
    s.run("raster.dra", &json!({"on": true})).unwrap();
    s.run("raster.resampling", &json!({"type": "bilinear"})).unwrap();
    s.run("raster.enhance", &json!({"brightness": 20, "contrast": -10, "gamma": 1.4})).unwrap();
    s.run("layer.ramp", &json!({"ramp": "Aurora"})).unwrap();
    let st = s.map().layers.first().unwrap().raster.as_ref().unwrap().style.clone();
    assert_eq!(st.renderer, rustgis_map::RasterRenderer::Rgb { red: 2, green: 1, blue: 0 });
    assert!(st.dra && st.gamma == 1.4);
    // Feature-only commands are off for rasters, and layer conditions follow a named layer.
    assert!(s.run("table.open", &Value::Null).is_err());
    assert!(s.run("labels.enable", &json!({"layer": "scene"})).is_err());
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "single"})).unwrap();
    s.active_layer = s.map().layer_by_name("Countries").map(|l| l.id);
    s.run("raster.info", &json!({"layer": "scene"})).unwrap();
    s.active_layer = s.map().layer_by_name("scene").map(|l| l.id);
    // Identify ranks a raster's pixel with the features by the drawing order (#2488): the scene,
    // added last, is drawn over Lake Erie, so topmost reports its pixel, alone, as before.
    let erie = json!({"lon": -81.0, "lat": 42.0});
    let v = s.run("identify", &erie).unwrap();
    assert_eq!(v["raster"], true, "{v}");
    assert_eq!(v["layer"], "scene", "{v}");
    assert!(v.get("results").is_none(), "a pixel alone answers without a list: {v}");
    // Visible lists the pixel first, then the features drawn under it.
    let v = s.run("identify", &json!({"lon": -81.0, "lat": 42.0, "mode": "visible"})).unwrap();
    let found: Vec<&str> = v["results"].as_array().unwrap().iter().map(|r| r["layer"].as_str().unwrap()).collect();
    assert_eq!(found.first(), Some(&"scene"), "{v}");
    assert!(found.contains(&"Lakes"), "{v}");
    assert_eq!(v["raster"], true, "the first result's fields stay at the top: {v}");
    // Selectable picks layers by another rule: the lake, the raster's pixel only with no feature.
    let v = s.run("identify", &json!({"lon": -81.0, "lat": 42.0, "mode": "selectable"})).unwrap();
    assert_eq!(v["layer"], "Lakes", "{v}");
    // Moved to the bottom, the scene gives way: Lake Erie is drawn over it.
    s.run("layer.move", &json!({"layer": "scene", "to": 99})).unwrap();
    let v = s.run("identify", &erie).unwrap();
    assert_eq!(v["layer"], "Lakes", "{v}");
    assert!(v["results"].as_array().unwrap().iter().all(|r| r["raster"] != true), "{v}");
    let v = s.run("identify", &json!({"lon": -81.0, "lat": 42.0, "mode": "visible"})).unwrap();
    let found: Vec<&str> = v["results"].as_array().unwrap().iter().map(|r| r["layer"].as_str().unwrap()).collect();
    assert_eq!(found.last(), Some(&"scene"), "the pixel comes after the features drawn over it: {v}");
    // A higher depth priority draws the scene over Lake Erie whatever the order, as the renderer
    // and the features' hits do: its pixel answers again.
    s.run("layer.priority", &json!({"layer": "scene", "value": 1})).unwrap();
    let v = s.run("identify", &erie).unwrap();
    assert_eq!(v["layer"], "scene", "{v}");
    assert_eq!(v["raster"], true, "{v}");
    let v = s.run("identify", &json!({"lon": -81.0, "lat": 42.0, "mode": "visible"})).unwrap();
    let found: Vec<&str> = v["results"].as_array().unwrap().iter().map(|r| r["layer"].as_str().unwrap()).collect();
    assert_eq!(found.first(), Some(&"scene"), "a higher priority comes first: {v}");
    assert!(found.contains(&"Lakes"), "{v}");
    s.run("layer.priority", &json!({"layer": "scene", "value": 0})).unwrap();
    s.run("layer.move", &json!({"layer": "scene", "to": 0})).unwrap();
    for l in ["Cities", "Rivers", "Lakes", "Countries"] {
        s.run("layer.visibility", &json!({"layer": l, "visible": false})).unwrap();
    }
    let v = s.run("identify", &json!({"lon": -81.0, "lat": 42.0})).unwrap();
    assert_eq!(v["raster"], true, "{v}");
    assert!(v["attributes"]["Band 1"].is_string());
    let info = s.run("raster.info", &Value::Null).unwrap();
    assert_eq!(info["crs"], "EPSG:32617");
    assert_eq!(info["bands"].as_array().map(Vec::len), Some(3));
    // Export, then reopen from the file.
    let dir = std::env::temp_dir().join(format!("rustgis-raster-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let tif = dir.join("out.tif");
    s.run("share.exportRaster", &json!({"path": tif.display().to_string()})).unwrap();
    s.run("layer.addData", &json!({"path": tif.display().to_string()})).unwrap();
    assert!(s.map().layer_by_name("out").is_some_and(|l| l.raster.as_ref().is_some_and(|r| r.path.is_some())));
    // Save and reload the project: the upload is embedded, the file is reopened by path.
    let proj = dir.join("p.rgis");
    s.run("project.saveAs", &json!({"path": proj.display().to_string()})).unwrap();
    s.run("project.open", &json!({"path": proj.display().to_string()})).unwrap();
    for name in ["scene", "out"] {
        let l = s.map().layer_by_name(name).unwrap();
        assert!(l.raster.as_ref().unwrap().data.is_some(), "{name} reloaded");
    }
    assert!(s.map().layer_by_name("scene").unwrap().raster.as_ref().unwrap().style.dra, "style kept");
    // Undo after a style change restores the previous style.
    s.active_layer = s.map().layer_by_name("scene").map(|l| l.id);
    s.run("raster.dra", &json!({"on": false})).unwrap();
    s.run("edit.undo", &Value::Null).unwrap();
    assert!(s.map().layer_by_name("scene").unwrap().raster.as_ref().unwrap().style.dra);
    let _ = std::fs::remove_dir_all(&dir);
    // The map renders with rasters.
    assert!(rustgis_engine::cmd::share::map_png(&mut s, Some(320.0), Some(200.0), None).is_ok());
}

/// #348: `raster.mask` hides pixel values on the fly: values drawn as no data and a range,
/// kept in the project and undone like any style change.
#[test]
fn raster_masks_hide_values() {
    let mut s = with_raster();
    let style = |s: &Session| s.map().layer_by_name("scene").unwrap().raster.as_ref().unwrap().style.clone();
    let info = s.run("raster.info", &Value::Null).unwrap();
    let (lo, hi) = (info["bands"][0]["min"].as_f64().unwrap(), info["bands"][0]["max"].as_f64().unwrap());
    assert!(info["mask"].is_null());
    s.run("raster.mask", &json!({"values": format!("{lo}, {lo} ; {hi}")})).unwrap();
    assert_eq!(style(&s).mask.values, vec![lo, hi], "text, sorted and without repeats");
    let rl = s.map().layer_by_name("scene").unwrap().raster.clone().unwrap();
    let st = rl.masked_stats().unwrap();
    assert!(st[0].min > lo && st[0].max < hi, "{:?}", st[0]);
    // A range on top, then the other way round; a bound given as null is removed.
    s.run("raster.mask", &json!({"min": lo + 1.0, "max": hi - 1.0})).unwrap();
    s.run("raster.mask", &json!({"inside": true, "max": null})).unwrap();
    let m = style(&s).mask;
    assert_eq!((m.min, m.max, m.inside, m.values.len()), (Some(lo + 1.0), None, true, 2));
    assert!(s.run("raster.info", &Value::Null).unwrap()["mask"].as_str().is_some_and(|t| t.contains('≥')));
    // Refused: a reversed range, values that aren't numbers, too many values.
    assert!(s.run("raster.mask", &json!({"min": 5, "max": 1})).is_err());
    assert!(s.run("raster.mask", &json!({"values": "1, x"})).is_err());
    assert!(s.run("raster.mask", &json!({"values": [1, "nan"]})).is_err());
    assert!(s.run("raster.mask", &json!({"min": "x"})).is_err());
    assert!(s.run("raster.mask", &json!({"values": (0..300).collect::<Vec<_>>()})).is_err());
    assert_eq!(style(&s).mask, m, "nothing changed by a refused mask");
    // Class breaks follow the pixels shown.
    s.run("raster.mask", &json!({"clear": true, "min": lo, "max": (lo + hi) / 2.0})).unwrap();
    s.run("raster.symbology", &json!({"type": "classify", "classes": 4})).unwrap();
    let top = |s: &Session| match style(s).renderer {
        rustgis_map::RasterRenderer::Classify { breaks, .. } => breaks.last().copied().unwrap_or_default(),
        _ => f64::NAN,
    };
    assert!(top(&s) <= (lo + hi) / 2.0, "{}", top(&s));
    s.run("raster.mask", &json!({"max": null})).unwrap();
    assert!(top(&s) > (lo + hi) / 2.0, "worked out again without the bound");
    // Masking down to one value collapses the classes; clearing the mask brings back the 4 asked for.
    let classes = |s: &Session| match style(s).renderer {
        rustgis_map::RasterRenderer::Classify { breaks, .. } => breaks.len(),
        _ => 0,
    };
    s.run("raster.mask", &json!({"min": lo, "max": lo})).unwrap();
    assert_eq!(classes(&s), 1);
    s.run("raster.mask", &json!({"clear": true})).unwrap();
    assert_eq!(classes(&s), 4);
    // Undo the clear and the one-value range.
    s.run("edit.undo", &Value::Null).unwrap();
    s.run("edit.undo", &Value::Null).unwrap();
    // Breaks edited by hand are kept.
    let mut edited = style(&s);
    if let rustgis_map::RasterRenderer::Classify { breaks, .. } = &mut edited.renderer {
        breaks[0] += 0.5;
    }
    let id = s.map().layer_by_name("scene").unwrap().id;
    s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap().style = edited.clone();
    s.run("raster.mask", &json!({"values": [lo]})).unwrap();
    assert_eq!(style(&s).renderer, edited.renderer);
    // Undo that mask.
    s.run("edit.undo", &Value::Null).unwrap();
    // Undo removing the max bound; then saved and drawn.
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(style(&s).mask.max, Some((lo + hi) / 2.0));
    let dir = std::env::temp_dir().join(format!("rustgis-mask-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let proj = dir.join("p.rgis");
    s.run("project.saveAs", &json!({"path": proj.display().to_string()})).unwrap();
    s.run("project.open", &json!({"path": proj.display().to_string()})).unwrap();
    assert_eq!(style(&s).mask.max, Some((lo + hi) / 2.0), "kept in the project");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(rustgis_engine::cmd::share::map_png(&mut s, Some(320.0), Some(200.0), None).is_ok());
    s.active_layer = s.map().layer_by_name("scene").map(|l| l.id);
    s.run("raster.mask", &json!({"clear": true})).unwrap();
    assert!(style(&s).mask.is_empty());
}

/// A made raster embeds the bytes an encode would write, and its plain export writes the file the
/// layer embeds; once its pixels change, the export encodes them.
#[test]
fn exporting_a_made_raster_writes_its_embedded_file_until_its_pixels_change() {
    let mut s = world();
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": dem_b64()})).unwrap();
    let dem = s.map().layers.iter().find(|l| l.is_raster()).unwrap().name.clone();
    let v = s.run("raster.function", &json!({"layer": dem, "function": "hillshade", "name": "hill"})).unwrap();
    let id = v["layer"].as_u64().unwrap() as u32;
    let rl = s.map().layer(id).unwrap().raster.clone().unwrap();
    let embedded = rl.embedded.clone().unwrap();
    assert_eq!(embedded.as_slice(), rustgis_data::raster::geotiff::write(rl.preview_ok("test fixture").unwrap(), 0).unwrap().as_slice());
    let dir = std::env::temp_dir().join(format!("rustgis-written-export-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // Marked bytes in its place show which file the export writes: a fresh encode wouldn't hold them.
    let marked = [embedded.as_slice(), b"written"].concat();
    let pixels = rl.preview_ok("test fixture").cloned().unwrap();
    drop(rl);
    s.map_mut().layer_mut(id).unwrap().raster =
        Some(rustgis_map::RasterLayer::from_written(std::sync::Arc::unwrap_or_clone(pixels), "hill.tif", marked.clone()));
    let tif = dir.join("hill.tif");
    s.run("share.exportRaster", &json!({"layer": id, "path": tif.display().to_string()})).unwrap();
    assert_eq!(std::fs::read(&tif).unwrap(), marked);
    // The browser's download takes the same file; a cloud-optimised one is encoded.
    assert_eq!(rustgis_engine::cmd::raster::geotiff_bytes(&mut s, &json!({"layer": id})).unwrap().1, marked);
    assert_ne!(rustgis_engine::cmd::raster::geotiff_bytes(&mut s, &json!({"layer": id, "cog": true})).unwrap().1, marked);
    let rl = s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap();
    let changed = rl.data.as_mut().unwrap().update("changing a test pixel", |raster| {
        let cell = &mut raster.bands[0].data[0];
        *cell = if *cell == 7.0 { 8.0 } else { 7.0 };
        *cell
    });
    s.run("share.exportRaster", &json!({"layer": id, "path": tif.display().to_string()})).unwrap();
    assert_eq!(rustgis_data::raster::read_path(&tif).unwrap().bands[0].data[0], changed);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn exporting_a_raster_as_a_cog() {
    let mut s = world();
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": dem_b64()})).unwrap();
    let dem = s.map().layers.iter().find(|l| l.is_raster()).unwrap().name.clone();
    let dir = std::env::temp_dir().join(format!("rustgis-cog-export-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (plain, cog) = (dir.join("plain.tif"), dir.join("cog.tif"));
    let v = s.run("share.exportRaster", &json!({"layer": dem, "path": plain.display().to_string()})).unwrap();
    assert!(v.get("cog").is_none(), "an untiled GeoTIFF unless asked");
    let v = s.run("share.exportRaster", &json!({"layer": dem, "path": cog.display().to_string(), "cog": true})).unwrap();
    assert_eq!(v["cog"]["bigTiff"], false, "{v}");
    let (a, b) = (rustgis_data::raster::read_path(&plain).unwrap(), rustgis_data::raster::read_path(&cog).unwrap());
    assert_eq!((a.width, a.height, a.transform), (b.width, b.height, b.transform));
    assert!(a.bands.iter().zip(&b.bands).all(|(x, y)| x.data == y.data));
    // Tiled, not stripped: the tile tags are in the file.
    let bytes = std::fs::read(&cog).unwrap();
    assert!(bytes.windows(2).any(|w| w == [0x42, 0x01]), "TileWidth (322) is in a directory");
    assert!(s.run("share.exportRaster", &json!({"layer": dem, "path": cog.display().to_string(), "cog": true, "band": 99})).is_err());
    assert!(
        s.run("share.exportRaster", &json!({"layer": dem, "path": dir.join("no").join("x.tif").display().to_string(), "cog": true}))
            .is_err()
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// A raster read through GDAL (ERDAS Imagine) whose band GDAL gives a scale is added in physical
/// units, as a GeoTIFF is, and with its values as stored given `"scaled": false` (#3882). (Runs
/// where GDAL is.)
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_raster_read_through_gdal_is_in_physical_units() {
    if !rustgis_data::raster::gdal::test_runs().unwrap() {
        return;
    }
    let translate = rustgis_data::source::gdal::program("gdal_translate").unwrap();
    let guard = Dir::new("scaled-gdal");
    let asc = guard.0.join("aeti.asc");
    std::fs::write(&asc, "ncols 2\nnrows 2\nxllcorner 10\nyllcorner 45\ncellsize 0.1\n28 30\n46 3\n").unwrap();
    let img = guard.0.join("aeti.img");
    let made =
        std::process::Command::new(&translate).args(["-q", "-of", "HFA", "-ot", "Int16", "-a_scale", "0.1"]).arg(&asc).arg(&img).status();
    assert!(made.is_ok_and(|s| s.success()), "gdal_translate made the .img");
    let path = img.display().to_string();
    let values = |s: &Session, name: &str| {
        let r = s.map().layer_by_name(name).and_then(|l| l.raster.clone()).unwrap();
        let d = r.preview_ok("test fixture").cloned().unwrap();
        (r.scaled, d.data_type.clone(), d.bands[0].data.clone())
    };
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": path, "crs": "EPSG:4326"})).unwrap();
    let (scaled, kind, v) = values(&s, "aeti");
    assert!(scaled && kind == "Float32", "{kind}");
    assert!(v.iter().zip([2.8, 3.0, 4.6, 0.3]).all(|(a, b)| (a - b).abs() < 1e-5), "{v:?}");
    s.run("layer.addData", &json!({"path": path, "crs": "EPSG:4326", "name": "stored", "scaled": false})).unwrap();
    let (scaled, _, v) = values(&s, "stored");
    assert!(!scaled && v == vec![28.0, 30.0, 46.0, 3.0], "{v:?}");
}

/// A QGIS project's layer without geometry comes in as a standalone table: the layer added before
/// it doesn't take its visibility or filter, and it isn't said to have failed (#6072).
#[test]
fn a_qgis_projects_tables_take_no_map_layers_settings() {
    let dir = std::env::temp_dir().join(format!("rustgis-qgis-tables-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("q.gpkg");
    world().run("share.exportLayer", &json!({"layer":"Cities", "path":path, "tableName":"places"})).unwrap();
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch(
            "CREATE TABLE owners (owner_id INTEGER PRIMARY KEY, name TEXT);
             INSERT INTO owners VALUES (7, 'Ann'), (9, 'Bo');
             INSERT INTO gpkg_contents (table_name, data_type) VALUES ('owners', 'attributes');",
        )
        .unwrap();
    std::fs::write(dir.join("counts.csv"), "kind,total\na,1\n").unwrap();
    let layer = |id: &str, name: &str, geometry: &str, source: &str, provider: &str| {
        format!(
            r#"<maplayer type="vector" geometry="{geometry}"><id>{id}</id><layername>{name}</layername><datasource>{source}</datasource><provider>{provider}</provider></maplayer>"#
        )
    };
    let owners = layer("t", "Owners", "No geometry", r#"./q.gpkg|layername=owners|subset="name" = 'Ann'"#, "ogr");
    let csv = format!("file://{}?type=csv&amp;geomType=none", dir.join("counts.csv").display());
    let counts = layer("c", "Counts", "No geometry", &csv, "delimitedtext");
    let places = layer("p", "Places", "Point", "./q.gpkg|layername=places", "ogr");
    let tree = r#"<layer-tree-group><layer-tree-layer id="t" name="Owners" checked="Qt::Unchecked"/><layer-tree-layer id="c" name="Counts" checked="Qt::Unchecked"/><layer-tree-layer id="p" name="Places" checked="Qt::Checked"/></layer-tree-group>"#;
    let import = |layers: &str| {
        let text = format!("<qgis>{tree}<projectlayers>{layers}</projectlayers></qgis>");
        let mut s = new_session(Project::default());
        let out = s.run("project.importQgis", &json!({"text": text, "dir": dir.display().to_string()})).unwrap();
        (s, out)
    };
    let tables = |s: &Session| s.project.tables.iter().map(|t| t.name.clone()).collect::<Vec<_>>();
    let (s, out) = import(&format!("{owners}{counts}{places}"));
    assert_eq!(out["layers"], json!(["Places"]), "{out}");
    assert_eq!(tables(&s), ["Counts", "Owners"], "{out}");
    let l = &s.map().layers[0];
    assert!(l.visible && l.definition_query.is_none(), "{} {:?} {out}", l.visible, l.definition_query);
    let notes = out["notes"].to_string();
    assert!(!notes.contains("wasn't added") && !notes.contains("dropped."), "{out}");
    assert_eq!(notes.matches("so it is a standalone table").count(), 2, "{out}");
    assert!(notes.contains("not applied to the standalone table"), "{out}");
    assert!(s.notices.iter().any(|n| n.text.contains("Imported 3 of 3 QGIS layers")), "{:?}", s.notices);
    // With no map layer before them.
    let (s, out) = import(&format!("{owners}{counts}"));
    assert_eq!((out["layers"].clone(), s.map().layers.len()), (json!([]), 0), "{out}");
    assert_eq!(tables(&s), ["Counts", "Owners"], "{out}");
    assert!(!out["notes"].to_string().contains("wasn't added"), "{out}");
    assert!(s.notices.iter().any(|n| n.text.contains("Imported 2 of 2 QGIS layers")), "{:?}", s.notices);
    std::fs::remove_dir_all(dir).unwrap();
}

/// A GeoPackage layer read in place whose table has since become an attribute table isn't reopened
/// as rows without places: it says so, and how to add it now (#6072).
#[test]
fn a_linked_geopackage_table_that_lost_its_geometry_is_not_reopened() {
    let dir = std::env::temp_dir().join(format!("rustgis-gpkg-lost-geometry-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("pts.gpkg");
    world().run("share.exportLayer", &json!({"layer":"Cities", "path":path, "tableName":"places"})).unwrap();
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": path, "stream": true})).unwrap();
    let mut saved = s.map().layers.iter().find(|l| l.is_streamed()).expect("a linked layer").source.clone().unwrap();
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch("DELETE FROM gpkg_geometry_columns; UPDATE gpkg_contents SET data_type = 'attributes';")
        .unwrap();
    let e = saved.open().unwrap_err();
    assert!(e.contains("so it is a standalone table") && e.contains("Add Data"), "{e}");
    drop((saved, s));
    std::fs::remove_dir_all(dir).unwrap();
}

/// A layer joins to a GeoPackage table on its key when that is named `fid`, the name GDAL gives
/// it, and the table keeps its columns however often it is exported and added (#6293).
#[test]
fn a_geopackage_table_is_joined_on_a_key_named_fid() {
    let dir = std::env::temp_dir().join(format!("rustgis-gpkg-fid-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("owners.csv"), "fid,owner\n7,Ann\n9,Bo\n").unwrap();
    std::fs::write(
        dir.join("parcels.geojson"),
        r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"owner_id":9},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#,
    )
    .unwrap();
    let mut from = dir.join("owners.csv");
    for n in 0..3 {
        let mut s = new_session(Project::default());
        s.run("layer.addData", &json!({"path": from})).unwrap();
        let table = s.project.tables[0].clone();
        assert_eq!(table.dataset.fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["fid", "owner"], "{from:?}");
        s.run("layer.addData", &json!({"path": dir.join("parcels.geojson")})).unwrap();
        let join = json!({"target": "parcels", "targetField": "owner_id", "joinTable": table.name, "joinField": "fid"});
        s.run("gp.run", &json!({"tool": "joinField", "params": join})).unwrap();
        let joined = &s.map().layers.iter().find(|l| l.dataset.field_index("owner").is_some()).unwrap().dataset;
        assert_eq!(joined.value(0, joined.field_index("owner").unwrap()).to_string(), "Bo", "{from:?}");
        from = dir.join(format!("owners{n}.gpkg"));
        s.run("share.exportTable", &json!({"table": table.name, "path": from})).unwrap();
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// A saved project's GeoPackage raster layer (an upload kept in the project, its table as the
/// subdataset) reopens through the GeoPackage reader.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geopackage_raster_fixture_reopens() {
    let mut project = Project::from_json(include_str!("../../../../schema/fixtures/geopackage_raster.rgis")).unwrap();
    let rl = project.maps[0].layers[0].raster.as_mut().unwrap();
    assert_eq!(rl.subdataset.as_deref(), Some("relevo"));
    rl.reload().unwrap();
    let r = rl.preview_ok("test fixture").unwrap();
    assert_eq!((r.width, r.height, r.value(0, 0, 0), r.value(0, 1, 0)), (4, 4, Some(512.25), None));
}

/// A cloud-optimised GeoTIFF by its address is read in place: its header, then only the tiles a
/// map tile needs, by range; a GeoTIFF in strips is downloaded whole as a raster layer.
#[test]
fn cloud_optimised_geotiffs_are_read_in_place() {
    use rustgis_engine::render::rustgis_tiles::cache::{self, Payload, State, Want};
    let file = rustgis_data::raster::cog::example(2048, 256);
    let total = file.len();
    let (base, sent) = serve_ranges(file);
    let mut s = new_session(Project::default());
    let r = s.run("layer.addUrl", &json!({"url": format!("{base}/scene.tif")})).unwrap();
    assert_eq!(r["inPlace"], true, "{r}");
    // A raster layer like a file's: it holds an overview (1024 pixels a side of the 2048), whose
    // statistics its symbology reads.
    let l = s.map().layers.iter().find(|l| l.name == "scene").unwrap().clone();
    let rl = l.raster.as_ref().unwrap();
    assert!(rl.in_place && rl.path.as_deref() == Some(&*format!("{base}/scene.tif")));
    let d = rl.preview_ok("test fixture").unwrap();
    assert_eq!((d.width, d.overview), (1024, Some((2048, 2048))));
    assert!(d.bands[0].stats.count > 0 && d.bands[0].stats.max > 200.0);
    // Framed on the file: 10–11° E, 45–46° N.
    let b = r["bounds"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect::<Vec<_>>();
    assert!((b[0] - 10.0).abs() < 1e-6 && (b[3] - 46.0).abs() < 1e-6, "{b:?}");
    // Drawn zoomed in past the overview, the part in view is read at full resolution: a few of
    // its tiles, not the whole file. Pixel (x, y) of the full image is (x + y) % 256: neighbouring
    // screen pixels differ by one, finer than the overview's steps of two.
    let before = sent.load(std::sync::atomic::Ordering::Relaxed);
    let c = rustgis_geom::lonlat_to_merc(rustgis_geom::Coord::new(10.5, 45.5));
    s.map_mut().camera.center = c;
    // A metre on the ground is about 1.43 Web Mercator units here: a third of a full pixel's.
    s.map_mut().camera.res = 25.0;
    s.view_size = (64.0, 64.0);
    let png = std::env::temp_dir().join(format!("rustgis-cog-in-place-{}.png", std::process::id()));
    s.run("share.exportMap", &json!({"path": png.to_string_lossy(), "width": 64, "height": 64})).unwrap();
    let img = image::open(&png).unwrap().to_rgba8();
    let _ = std::fs::remove_file(&png);
    let row: Vec<u8> = (0..64).map(|x| img.get_pixel(x, 32)[0]).collect();
    assert!(row.iter().any(|v| *v > 0), "drawn: {row:?}");
    assert!(row.windows(2).any(|w| w[1].abs_diff(w[0]) == 1), "full resolution (steps of one), not the overview's (of two): {row:?}");
    let window = sent.load(std::sync::atomic::Ordering::Relaxed) - before;
    assert!(window > 0 && window < total / 8, "{window} of {total} bytes read for the view");
    // A map tile inside it (zoom 9) is drawn from a few of its tiles, not the whole file (a dated
    // series of GeoTIFFs is drawn so, as a tile layer).
    let (z, lon, lat) = (9u32, 10.5f64, 45.5f64);
    let n = f64::from(1u32 << z);
    let x = ((lon + 180.0) / 360.0 * n) as u32;
    let y = ((1.0 - lat.to_radians().tan().asinh() / std::f64::consts::PI) / 2.0 * n) as u32;
    let tile = format!("cog:{z}/{x}/{y}@{base}/scene.tif");
    let before = sent.load(std::sync::atomic::Ordering::Relaxed);
    let mut got = None;
    for _ in 0..200 {
        match cache::get(&tile, Want::Image) {
            State::Ready(p) => {
                got = Some(p);
                break;
            }
            State::Failed(e) => panic!("{e}"),
            State::Pending => cache::wait(std::time::Duration::from_millis(50)),
        }
    }
    let Some(p) = got else { panic!("the tile never came") };
    let Payload::Image(pm) = &*p else { panic!("not a picture") };
    assert_eq!((pm.width(), pm.height()), (256, 256));
    assert!(pm.pixels().iter().any(|px| px.alpha() == 255));
    let read = sent.load(std::sync::atomic::Ordering::Relaxed) - before;
    assert!(read < total / 4, "{read} of {total} bytes read");
    // A tile outside it is empty.
    assert!(matches!(cache::get(&format!("cog:9/0/0@{base}/scene.tif"), Want::Image), State::Pending | State::Ready(_)));
    // The project keeps the address; asked to, the file is downloaded whole instead.
    let text = serde_json::to_string(&s.project).unwrap();
    assert!(text.contains("\"in_place\":true") && text.contains("scene.tif"));
    let r = s.run("layer.addUrl", &json!({"url": format!("{base}/scene.tif"), "whole": true, "name": "Whole"})).unwrap();
    assert!(r.get("inPlace").is_none(), "{r}");
    let id = r["layer"].as_u64().unwrap() as u32;
    assert!(s.map().layer(id).is_some_and(|l| l.is_raster()), "{r}");
    // Opened as a scan, it is downloaded whole and has no coordinates, never read in place.
    let r = s.run("layer.addUrl", &json!({"url": format!("{base}/scene.tif"), "as": "scan", "name": "Scan"})).unwrap();
    assert!(r.get("inPlace").is_none(), "{r}");
    assert_eq!(r["georeferenced"], false, "{r}");
    // A dated address is read in place with its coordinates, so it can't be a scan.
    let e = s.run("layer.addUrl", &json!({"url": format!("{base}/{{date:YYYY}}.tif"), "as": "scan"})).unwrap_err();
    assert!(e.contains("scan"), "{e}");
    // Anything else in "as" is refused, not ignored, and tiles can't be a scan.
    for (url, as_) in [("scene.tif", json!("pdf")), ("scene.tif", json!(3)), ("a.pmtiles", json!("scan")), ("a.fgb", json!("scan"))] {
        let e = s.run("layer.addUrl", &json!({"url": format!("{base}/{url}"), "as": as_})).unwrap_err();
        assert!(e.contains("\"as\"") || e.contains("scan"), "{url}: {e}");
    }
    // A GeoTIFF in strips isn't cloud-optimised: downloaded whole, a raster layer.
    let r = rustgis_data::raster::Raster::new(
        "strips",
        8,
        8,
        vec![vec![3.0; 64]],
        rustgis_data::raster::GeoTransform { origin_x: 5.0, origin_y: 50.0, pixel_width: 0.1, pixel_height: -0.1 },
        rustgis_data::raster::Crs::LonLat,
        None,
        rustgis_data::raster::ColorHint::Gray,
        "Float32",
    )
    .unwrap();
    let (base, _) = serve_ranges(rustgis_data::raster::geotiff::write(&r, 0).unwrap());
    let r = s.run("layer.addUrl", &json!({"url": format!("{base}/strips.tif")})).unwrap();
    assert!(r.get("inPlace").is_none(), "{r}");
    let id = r["layer"].as_u64().unwrap() as u32;
    assert!(s.map().layer(id).is_some_and(|l| l.is_raster()), "{r}");
    // So is one at an address without a file name, its first bytes saying GeoTIFF.
    let r = s.run("layer.addUrl", &json!({"url": format!("{base}/raster/geotiff?id=1")})).unwrap();
    assert!(r.get("inPlace").is_none(), "{r}");
    let id = r["layer"].as_u64().unwrap() as u32;
    assert!(s.map().layer(id).is_some_and(|l| l.is_raster()), "{r}");
}

/// A cloud-optimised GeoTIFF from an API whose address names no file (Vantor's
/// `…/ortho-with-overviews/geotiff?…`) is read in place, as one named `.tif` is, not downloaded
/// whole; an address the app has probed (`"cog"`) is read in place without the name either.
#[test]
fn unnamed_cloud_optimised_geotiffs_are_read_in_place() {
    use rustgis_engine::cmd::layer::is_unnamed_url;
    assert!(is_unnamed_url(
        "https://api.vantor.com/analytics/v1/raster/ortho-with-overviews/geotiff?function=pansharp_ortho&p=crs%3D%22EPSG%3A3857%22"
    ));
    assert!(is_unnamed_url("https://x.org/api/tile/"));
    for named in
        ["https://x.org/a/scene.tif?sig=1", "https://x.org/a.b/data.geojson", "https://x.org", "https://x.org/", "/tmp/geotiff", "geotiff"]
    {
        assert!(!is_unnamed_url(named), "{named}");
    }
    let file = rustgis_data::raster::cog::example(2048, 256);
    let total = file.len();
    let (base, sent) = serve_ranges(file);
    let url =
        format!("{base}/analytics/v1/raster/ortho-with-overviews/geotiff?function=pansharp_ortho&p=bands%3D%22red%2Cgreen%2Cblue%22&key=k");
    let mut s = new_session(Project::default());
    let r = s.run("layer.addUrl", &json!({"url": url, "name": "Ortho"})).unwrap();
    assert_eq!(r["inPlace"], true, "{r}");
    let l = s.map().layers.iter().find(|l| l.name == "Ortho").unwrap();
    let rl = l.raster.as_ref().unwrap();
    assert!(rl.in_place && rl.path.as_deref() == Some(url.as_str()), "{:?}", rl.path);
    let read = sent.load(std::sync::atomic::Ordering::Relaxed);
    assert!(read < total / 4, "{read} of {total} bytes read: only the header, not the whole file");
    let r = s.run("layer.addUrl", &json!({"url": url, "name": "Probed", "cog": true})).unwrap();
    assert_eq!(r["inPlace"], true, "{r}");
    // `"cog"` holds whatever the name says: a GeoTIFF at a FlatGeobuf's name is read as one,
    // where without it the FlatGeobuf reader refuses it.
    let fgb = format!("{base}/scene.fgb");
    assert!(s.run("layer.addUrl", &json!({"url": fgb, "name": "AsFgb"})).is_err());
    let r = s.run("layer.addUrl", &json!({"url": fgb, "name": "Flagged", "cog": true})).unwrap();
    assert_eq!(r["inPlace"], true, "{r}");
    // Asked to, it is downloaded whole, named by its contents.
    let r = s.run("layer.addUrl", &json!({"url": url, "whole": true, "name": "Whole"})).unwrap();
    assert!(r.get("inPlace").is_none(), "{r}");
    // Anything else at such an address is downloaded as before, and said not to be data.
    let (text, _) = serve_file(b"Unauthorized".to_vec(), false);
    let e = s.run("layer.addUrl", &json!({"url": format!("{text}/api/geotiff?key=bad")})).unwrap_err();
    assert!(e.contains("not a data format"), "{e}");
}

/// A cloud-optimised GeoTIFF read in place gets the same default as a local raster. It draws
/// three or more data bands in RGB, a palette by its table and a single data band in grey.
#[test]
fn cog_layers_are_rasters_with_the_same_defaults_as_local_files() {
    use rustgis_data::raster::cog::{Example, example_with};
    use rustgis_map::raster::{RasterRenderer, Stretch};
    let e = Example { size: 512, tile: 256, ..Example::default() };
    let rgb = RasterRenderer::Rgb { red: 0, green: 1, blue: 2 };
    let cases: [(&str, Example, usize, Option<RasterRenderer>); 7] = [
        ("Pan", Example { bands: 1, ..e }, 1, None),
        ("PanAlpha", Example { bands: 2, alpha: true, ..e }, 2, None),
        ("Grey3", Example { bands: 3, ..e }, 3, Some(rgb.clone())),
        ("Multispectral", Example { bands: 8, ..e }, 8, Some(rgb.clone())),
        ("Rgb", Example { bands: 3, photometric: 2, ..e }, 3, Some(rgb.clone())),
        ("Rgbn", Example { bands: 4, photometric: 2, ..e }, 4, Some(rgb.clone())),
        ("RgbaNir", Example { bands: 5, photometric: 2, alpha: true, planar: true, ..e }, 5, Some(rgb.clone())),
    ];
    let mut s = new_session(Project::default());
    for (name, ex, bands, renderer) in cases {
        let (base, _) = serve_ranges(example_with(&ex));
        let r = s.run("layer.addUrl", &json!({"url": format!("{base}/{name}.tif"), "name": name})).unwrap();
        assert_eq!(r["inPlace"], true, "{name}: {r}");
        let id = r["layer"].as_u64().unwrap() as u32;
        let rl = s.map().layer(id).and_then(|l| l.raster.clone()).unwrap();
        assert!(rl.in_place, "{name}");
        assert_eq!(rl.preview_ok("test fixture").map(|d| d.band_count()), Some(bands), "{name}");
        match renderer {
            Some(want) => assert_eq!(rl.style.renderer, want, "{name}"),
            None => assert!(matches!(rl.style.renderer, RasterRenderer::Stretch { band: 0, .. }), "{name}: {:?}", rl.style.renderer),
        }
        // The raster commands combine and stretch its bands, as a file's.
        if bands >= 3 {
            let last = bands as u64;
            s.run("raster.bands", &json!({"layer": name, "red": last, "green": 2, "blue": 1})).unwrap();
            let st = s.map().layer(id).and_then(|l| l.raster.as_ref()).map(|r| r.style.clone()).unwrap();
            assert_eq!(st.renderer, RasterRenderer::Rgb { red: bands - 1, green: 1, blue: 0 }, "{name}");
        }
        s.run("raster.stretch", &json!({"layer": name, "type": "standardDeviation", "n": 2})).unwrap();
        let st = s.map().layer(id).and_then(|l| l.raster.as_ref()).map(|r| r.style.clone()).unwrap();
        assert_eq!(st.stretch, Stretch::StandardDeviation { n: 2.0 }, "{name}");
    }
    assert!(s.map().tiles.is_empty(), "no tile layers");
    // A palette image, by its table.
    let (base, _) = serve_ranges(example_with(&Example { classes: true, ..e }));
    let r = s.run("layer.addUrl", &json!({"url": format!("{base}/classes.tif")})).unwrap();
    let rl = s.map().layer(r["layer"].as_u64().unwrap() as u32).and_then(|l| l.raster.clone()).unwrap();
    assert_eq!(rl.style.renderer, RasterRenderer::colormap());
    // Saved and opened again, it is read in place again, its style kept.
    let text = serde_json::to_string(&s.project).unwrap();
    let mut t = new_session(Project::default());
    t.run("project.openText", &json!({"text": text})).unwrap();
    let ms = t.map().layers.iter().find(|l| l.name == "Multispectral").and_then(|l| l.raster.clone()).unwrap();
    assert!(ms.in_place && ms.data.is_some() && ms.style.stretch == Stretch::StandardDeviation { n: 2.0 });
}

/// Where the session doesn't wait for reads in place (the desktop app, whose commands run on the
/// window's own thread), a cloud-optimised GeoTIFF is added at once, its header probed as the app
/// does, and its overview lands as the map draws; one that can't be read is added too, and says so
/// once its read fails. A project opens the same way. Waiting, the command fails instead.
#[test]
fn a_cog_added_without_waiting_lands_as_the_map_draws() {
    use std::time::Duration;
    let (base, _) = serve_ranges(rustgis_data::raster::cog::example(512, 256));
    let url = format!("{base}/scene.tif");
    let mut s = new_session(Project::default());
    s.in_place_wait = false;
    let _ = rustgis_engine::render::rustgis_tiles::cog::probe_blocking(&url);
    let r = s.run("layer.addUrl", &json!({"url": url, "name": "Scene"})).unwrap();
    assert_eq!((r["inPlace"].as_bool(), r["kind"].as_str()), (Some(true), Some("raster")), "{r}");
    assert_eq!(r["bounds"], json!([10.0, 45.0, 11.0, 46.0]), "framed on the header read: {r}");
    // Sized by the header read, as the answer is once the overview has landed (512 a side: held
    // whole, so not an overview of anything).
    assert_eq!(
        (r["width"].clone(), r["height"].clone(), r["bands"].clone(), r["reading"].clone(), r.get("overviewOf")),
        (json!(512), json!(512), json!(1), json!(true), None),
        "{r}"
    );
    let layer = |s: &Session, name: &str| s.map().layer_by_name(name).and_then(|l| l.raster.clone()).unwrap();
    let rl = layer(&s, "Scene");
    assert!(rl.in_place && rl.data.is_none() && rl.error.is_none(), "added before its overview is in: {rl:?}");
    let view = rustgis_geom::Extent::new(10.0, 45.0, 11.0, 46.0);
    let draw = |s: &mut Session| {
        rustgis_engine::render::rustgis_tiles::cache::wait(Duration::from_millis(50));
        s.read_in_place_again();
        s.map_mut().sync_sources(&view, 1000.0, false);
        s.notice_landed_rasters();
    };
    let start = std::time::Instant::now();
    while layer(&s, "Scene").data.is_none() && start.elapsed() < Duration::from_secs(20) {
        draw(&mut s);
    }
    let rl = layer(&s, "Scene");
    assert_eq!(rl.preview_ok("test fixture").map(|d| (d.width, d.height)), Some((512, 512)), "{:?}", rl.error);
    // One whose header reads (the first request) but whose tiles can't be is added, and says so
    // once its read fails.
    let (broken, _) = serve_refusing_from(rustgis_data::raster::cog::example(512, 256), 2);
    let broken = format!("{broken}/broken.tif");
    s.run("layer.addUrl", &json!({"url": broken, "name": "Broken"})).unwrap();
    let start = std::time::Instant::now();
    while layer(&s, "Broken").error.is_none() && start.elapsed() < Duration::from_secs(20) {
        draw(&mut s);
    }
    assert!(layer(&s, "Broken").error.as_deref().is_some_and(|e| e.contains("500")), "{:?}", layer(&s, "Broken").error);
    let said = |s: &Session| {
        s.notices
            .iter()
            .filter(|n| {
                n.loss() == Some(rustgis_data::loss::LossCode::DroppedUnreadableLayer)
                    && !n.error
                    && n.text.contains("Broken: couldn't be read in place")
            })
            .count()
    };
    assert_eq!(said(&s), 1, "{:?}", s.notices);
    // Waiting, the same address fails the command.
    s.in_place_wait = true;
    assert!(s.run("layer.addUrl", &json!({"url": broken, "name": "Again"})).unwrap_err().contains("500"));
    // A project opens the same way: its layers read in place land as the map draws.
    let text = serde_json::to_string(&s.project).unwrap();
    let mut t = new_session(Project::default());
    t.in_place_wait = false;
    t.run("project.openText", &json!({"text": text})).unwrap();
    assert!(layer(&t, "Scene").data.is_none(), "opened before its overview is in");
    let start = std::time::Instant::now();
    while layer(&t, "Scene").data.is_none() && start.elapsed() < Duration::from_secs(20) {
        draw(&mut t);
    }
    assert!(layer(&t, "Scene").data.is_some(), "{:?}", layer(&t, "Scene").error);
}

/// A COG tile layer opened as a raster layer takes a numbered name when another layer has its
/// name, as a layer added does.
#[test]
fn a_migrated_cog_layer_takes_a_free_name() {
    let (base, _) = serve_ranges(rustgis_data::raster::cog::example(512, 256));
    let mut s = new_session(Project::default());
    let empty =
        r#"{"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[0,0]},"properties":{}}]}"#;
    s.run("layer.addDataText", &json!({"fileName": "scene.geojson", "text": empty, "name": "Scene"})).unwrap();
    assert!(s.map().layer_by_name("Scene").is_some());
    let mut text: Value = serde_json::to_value(&s.project).unwrap();
    let tile = serde_json::to_value(rustgis_map::TileLayer::new("Scene", rustgis_map::TileKind::Cog, format!("{base}/scene.tif"))).unwrap();
    match text.pointer_mut("/maps").and_then(Value::as_array_mut) {
        Some(maps) => maps[0]["tiles"] = json!([tile]),
        None => text["map"]["tiles"] = json!([tile]),
    }
    let mut t = new_session(Project::default());
    t.run("project.openText", &json!({"text": text.to_string()})).unwrap();
    let names: Vec<&str> = t.map().layers.iter().map(|l| l.name.as_str()).collect();
    assert!(names.contains(&"Scene") && names.contains(&"Scene (2)"), "{names:?}");
    assert!(t.map().layer_by_name("Scene (2)").and_then(|l| l.raster.as_ref()).is_some_and(|r| r.in_place));
}

/// In-place COGs retain header losses and what applying GDAL metadata leaves out (#1812).
#[test]
fn in_place_cog_metadata_losses_are_preserved_and_said_once() {
    use rustgis_data::raster::cog::{Example, example_with};
    let clean = example_with(&Example { size: 64, tile: 16, classes: true, ..Example::default() });
    let lossy = example_with(&Example { size: 64, tile: 16, classes: true, lossy: true, ..Example::default() });
    let mut outside = example_with(&Example { size: 64, tile: 16, wavelengths: true, ..Example::default() });
    let sample = b"sample=\"0\"";
    let at = outside.windows(sample.len()).position(|w| w == sample).unwrap();
    outside[at + 8] = b'9'; // Same tag length, but band 10 does not exist.
    for (file, expected) in [
        (clean, Vec::new()),
        (lossy, vec!["384 entries, short of the 768", "1 CLASS_ item(s)"]),
        (outside, vec!["names, RGB channels or wavelengths for 1 band(s) it doesn't have"]),
    ] {
        let (base, _) = serve_ranges(file);
        let mut s = new_session(Project::default());
        s.run("layer.addUrl", &json!({"url": format!("{base}/metadata.tif")})).unwrap();
        let data = s.map().layers.iter().find_map(|l| l.raster.as_ref()?.preview_ok("test fixture")).unwrap();
        assert_eq!(data.lost.len(), expected.len(), "{:?}", data.lost);
        for message in expected {
            assert!(data.lost.iter().any(|l| l.contains(message)), "{:?}", data.lost);
            assert_eq!(s.notices.iter().filter(|n| n.text.contains(message)).count(), 1, "{:?}", s.notices);
        }
        let mark = s.notice_mark();
        s.notice_landed_rasters();
        s.notice_landed_rasters();
        assert!(s.notices_since(mark).is_empty());
    }
}

/// A raster added by path has its band's scale applied by default (28 is 2.8, Float32, said as a
/// plain notice), keeps it when the project opens again, and keeps its stored values with
/// `"scaled": false` (said as not applied, with `dropped.scale`); a project saved before RustGIS
/// applied scales (no `scaled` key) opens with the values as stored. Undo takes the layer away.
#[test]
fn a_raster_added_by_path_is_in_physical_units() {
    let guard = Dir::new("scaled");
    let dir = guard.0.clone();
    let path = scaled_tiff(&dir, "aeti", [28.0, -9999.0, 46.0, 3.0]);
    let mut s = new_session(Project::default());
    let pixels = |s: &Session, name: &str| {
        let r = s.map().layer_by_name(name).unwrap().raster.as_ref().unwrap();
        let d = r.preview_ok("test fixture").cloned().unwrap();
        (r.scaled, d.data_type.clone(), d.bands[0].data.clone())
    };
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    assert_eq!(pixels(&s, "aeti"), (true, "Float32".to_string(), vec![2.8, -9999.0, 4.6, 0.3]));
    let info = s.run("raster.info", &json!({"layer": "aeti"})).unwrap();
    assert_eq!(info["dataType"], "Float32", "{info}");
    let said = s.notices_since(mark);
    let applied = said.iter().find(|n| n.text.contains("band 1 scaled by 0.1 (.aux.xml sidecar), values in physical units, Float32"));
    assert!(applied.is_some_and(|n| n.loss().is_none()), "{said:?}");
    assert!(!said.iter().any(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedScale)), "{said:?}");
    // The project keeps it scaled.
    let text = serde_json::to_string(&s.project).unwrap();
    assert!(text.contains("\"scaled\":true"), "{text}");
    let mut again = new_session(Project::default());
    again.run("project.openText", &json!({"text": text})).unwrap();
    assert_eq!(pixels(&again, "aeti").2, vec![2.8, -9999.0, 4.6, 0.3]);
    // Reloaded and repaired, it keeps its units: each reads the file as it is then (rewritten in
    // between, so neither can pass on what an earlier read held).
    scaled_tiff(&dir, "aeti", [30.0, -9999.0, 46.0, 3.0]);
    again.run("layer.reloadData", &json!({"layer": "aeti"})).unwrap();
    assert_eq!(pixels(&again, "aeti"), (true, "Float32".to_string(), vec![3.0, -9999.0, 4.6, 0.3]));
    scaled_tiff(&dir, "aeti", [32.0, -9999.0, 46.0, 3.0]);
    again.run("layer.repairSource", &json!({"layer": "aeti", "path": path.display().to_string()})).unwrap();
    assert_eq!(pixels(&again, "aeti"), (true, "Float32".to_string(), vec![3.2, -9999.0, 4.6, 0.3]));
    scaled_tiff(&dir, "aeti", [28.0, -9999.0, 46.0, 3.0]);
    // One saved without the key opens as stored, and says so.
    let old = text.replace("\"scaled\":true,", "").replace(",\"scaled\":true", "");
    assert!(!old.contains("\"scaled\""));
    let mut before = new_session(Project::default());
    let mark = before.notice_mark();
    before.run("project.openText", &json!({"text": old})).unwrap();
    let (scaled, _, values) = pixels(&before, "aeti");
    assert_eq!((scaled, values), (false, vec![28.0, -9999.0, 46.0, 3.0]));
    assert!(before.notices_since(mark).iter().any(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedScale)));
    // "scaled": false keeps the stored values.
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": path.display().to_string(), "name": "stored", "scaled": false})).unwrap();
    let (scaled, _, values) = pixels(&s, "stored");
    assert_eq!((scaled, values), (false, vec![28.0, -9999.0, 46.0, 3.0]));
    let said = s.notices_since(mark);
    assert!(
        said.iter().any(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedScale) && n.text.contains("not applied")),
        "{said:?}"
    );
    // Undo takes the added layer away.
    assert!(s.run("edit.undo", &Value::Null).is_ok());
    assert!(s.map().layer_by_name("stored").is_none());
}

/// `raster.scaled` reads a raster layer again with its band's scale applied or as stored (#3954):
/// both ways, with Undo, Redo and a project saved and opened again; a style that names values is
/// kept and said so; with nothing to switch, or a source that lost its scale, the layer is left.
#[test]
fn raster_scaled_switches_a_layer_between_stored_values_and_physical_units() {
    use rustgis_data::loss::LossCode;
    let guard = Dir::new("switch-units");
    let dir = guard.0.clone();
    let path = scaled_tiff(&dir, "aeti", [28.0, -9999.0, 46.0, 3.0]);
    let physical = (true, vec![2.8, -9999.0, 4.6, 0.3]);
    let stored = (false, vec![28.0, -9999.0, 46.0, 3.0]);
    let layer = |s: &Session, name: &str| s.map().layer_by_name(name).unwrap().raster.clone().unwrap();
    let pixels = |s: &Session, name: &str| {
        let r = layer(s, name);
        let d = r.preview_ok("test fixture").cloned().unwrap();
        (r.scaled, d.bands[0].data.clone())
    };
    let said = |s: &Session, mark, text: &str| s.notices_since(mark).iter().any(|n| n.text.contains(text));
    let opened = |s: &Session| {
        let mut again = new_session(Project::default());
        again.run("project.openText", &json!({"text": serde_json::to_string(&s.project).unwrap()})).unwrap();
        again
    };
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();

    let mark = s.notice_mark();
    let answer = s.run("raster.scaled", &json!({"layer": "aeti", "scaled": false})).unwrap();
    assert_eq!((answer["scaled"].clone(), answer["changed"].clone()), (json!(false), json!(true)), "{answer}");
    assert_eq!(pixels(&s, "aeti"), stored);
    assert!(said(&s, mark, "aeti: showing stored values"), "{:?}", s.notices_since(mark));
    assert!(s.notices_since(mark).iter().any(|n| n.loss() == Some(LossCode::DroppedScale)), "{:?}", s.notices_since(mark));
    // The default stretch names no values: nothing is said of the style.
    assert!(!said(&s, mark, "were kept as set"), "{:?}", s.notices_since(mark));
    let text = serde_json::to_string(&s.project).unwrap();
    assert!(!text.contains("\"scaled\":true") && !text.contains("raster-scaled"), "{text}");
    assert_eq!(pixels(&opened(&s), "aeti"), stored);
    assert!(s.run("edit.undo", &Value::Null).is_ok());
    assert_eq!(pixels(&s, "aeti"), physical);
    assert_eq!(s.map().layer_by_name("aeti").unwrap().raster.as_ref().unwrap().other_units(), Some(false));
    assert!(s.run("edit.redo", &Value::Null).is_ok());
    assert_eq!(pixels(&s, "aeti"), stored);

    // Left out: the other of the two.
    let mark = s.notice_mark();
    s.run("raster.scaled", &json!({"layer": "aeti"})).unwrap();
    assert_eq!(pixels(&s, "aeti"), physical);
    assert!(said(&s, mark, "aeti: showing physical units"), "{:?}", s.notices_since(mark));
    let text = serde_json::to_string(&s.project).unwrap();
    assert!(text.contains("\"scaled\":true") && text.contains("raster-scaled"), "{text}");
    assert_eq!(pixels(&opened(&s), "aeti"), physical);

    // Already so: no Undo step.
    let (depth, mark) = (s.undo_depth(), s.notice_mark());
    let answer = s.run("raster.scaled", &json!({"layer": "aeti", "scaled": true})).unwrap();
    assert_eq!(answer["changed"], false, "{answer}");
    assert!(said(&s, mark, "already shows physical units"), "{:?}", s.notices_since(mark));
    assert_eq!(s.undo_depth(), depth);
    assert!(s.run("raster.scaled", &json!({"layer": "aeti", "scaled": "maybe"})).unwrap_err().contains("true or false"));

    // A range typed in one unit is kept, and said.
    s.run("raster.stretch", &json!({"layer": "aeti", "type": "custom", "min": 0, "max": 3})).unwrap();
    let style = layer(&s, "aeti").style;
    let mark = s.notice_mark();
    s.run("raster.scaled", &json!({"layer": "aeti", "scaled": false})).unwrap();
    assert!(layer(&s, "aeti").style == style);
    assert!(said(&s, mark, "were kept as set"), "{:?}", s.notices_since(mark));

    // A source that no longer gives the scale: switching would be one way, so the layer is left.
    s.run("raster.scaled", &json!({"layer": "aeti", "scaled": true})).unwrap();
    std::fs::remove_file(dir.join("aeti.tif.aux.xml")).unwrap();
    let error = s.run("raster.scaled", &json!({"layer": "aeti", "scaled": false})).unwrap_err();
    assert!(error.contains("no scale or offset"), "{error}");
    assert_eq!(pixels(&s, "aeti"), physical);

    // A file without a scale.
    let plain = scaled_tiff(&dir, "plain", [28.0, -9999.0, 46.0, 3.0]);
    std::fs::remove_file(dir.join("plain.tif.aux.xml")).unwrap();
    s.run("layer.addData", &json!({"path": plain.display().to_string()})).unwrap();
    for p in [json!({"layer": "plain"}), json!({"layer": "plain", "scaled": false})] {
        let (depth, mark) = (s.undo_depth(), s.notice_mark());
        let answer = s.run("raster.scaled", &p).unwrap();
        assert_eq!(answer["changed"], false, "{answer}");
        assert!(said(&s, mark, "no band has a scale or offset to switch"), "{:?}", s.notices_since(mark));
        assert_eq!(s.undo_depth(), depth);
    }

    // A scale that can't be applied: said, and the values stay stored.
    let zero = scaled_tiff(&dir, "zero", [28.0, -9999.0, 46.0, 3.0]);
    std::fs::write(dir.join("zero.tif.aux.xml"), r#"<PAMDataset><PAMRasterBand band="1"><Scale>0</Scale></PAMRasterBand></PAMDataset>"#)
        .unwrap();
    s.run("layer.addData", &json!({"path": zero.display().to_string(), "scaled": false})).unwrap();
    let (depth, mark) = (s.undo_depth(), s.notice_mark());
    // No button for it, and the command says why without reading it again.
    assert_eq!(layer(&s, "zero").other_units(), None);
    let answer = s.run("raster.scaled", &json!({"layer": "zero"})).unwrap();
    assert_eq!(answer["changed"], false, "{answer}");
    assert!(said(&s, mark, "no band has a scale or offset that can be switched"), "{:?}", s.notices_since(mark));
    assert_eq!((s.undo_depth(), pixels(&s, "zero")), (depth, stored.clone()));
    // Added by default, every scale refused already: there is none to switch.
    s.run("layer.addData", &json!({"path": zero.display().to_string(), "name": "refused"})).unwrap();
    let (depth, mark) = (s.undo_depth(), s.notice_mark());
    let answer = s.run("raster.scaled", &json!({"layer": "refused"})).unwrap();
    assert_eq!(answer["changed"], false, "{answer}");
    assert!(said(&s, mark, "no band has a scale or offset that can be switched"), "{:?}", s.notices_since(mark));
    assert_eq!(s.undo_depth(), depth);

    // A scale that became one that can't be applied since the layer was read.
    let sidecar = |name: &str, scale: &str| {
        let text = format!(r#"<PAMDataset><PAMRasterBand band="1"><Scale>{scale}</Scale></PAMRasterBand></PAMDataset>"#);
        std::fs::write(dir.join(format!("{name}.tif.aux.xml")), text).unwrap();
    };
    let turns = scaled_tiff(&dir, "turns", [28.0, -9999.0, 46.0, 3.0]);
    s.run("layer.addData", &json!({"path": turns.display().to_string(), "scaled": false})).unwrap();
    s.run("layer.addData", &json!({"path": turns.display().to_string(), "name": "turned"})).unwrap();
    sidecar("turns", "0");
    let (depth, mark) = (s.undo_depth(), s.notice_mark());
    let answer = s.run("raster.scaled", &json!({"layer": "turns"})).unwrap();
    assert_eq!(answer["changed"], false, "{answer}");
    assert!(
        s.notices_since(mark).iter().any(|n| n.loss() == Some(LossCode::DroppedScale) && n.text.contains("its scale is 0")),
        "{:?}",
        s.notices_since(mark)
    );
    assert_eq!((s.undo_depth(), pixels(&s, "turns")), (depth, stored.clone()));
    // Stored values could not be switched back: the layer is left.
    let error = s.run("raster.scaled", &json!({"layer": "turned"})).unwrap_err();
    assert!(error.contains("no scale or offset"), "{error}");
    assert_eq!((s.undo_depth(), pixels(&s, "turned")), (depth, physical.clone()));

    // A raster kept in the project (an upload), its scale in the file's own tag.
    use base64::Engine;
    let bytes = rustgis_data::raster::cog::example_with(&rustgis_data::raster::cog::Example {
        size: 16,
        tile: 16,
        no_overviews: true,
        scaled: true,
        ..Default::default()
    });
    let data = base64::engine::general_purpose::STANDARD.encode(bytes);
    s.run("layer.addDataBytes", &json!({"fileName": "upload.tif", "data": data})).unwrap();
    let applied = pixels(&s, "upload").1;
    s.run("raster.scaled", &json!({"layer": "upload"})).unwrap();
    let (scaled, values) = pixels(&s, "upload");
    assert!(!scaled && values[5] == 5.0 && applied[5] == 0.5, "{} {}", values[5], applied[5]);
    s.run("raster.scaled", &json!({"layer": "upload"})).unwrap();
    assert_eq!(pixels(&s, "upload").1, applied);
}

/// A `raster.scaled` asked while there was nothing to read (a run queued behind another switch)
/// makes no read as it lands, which would be on the window's thread (#3954).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn raster_scaled_asked_with_nothing_to_read_does_not_read_as_it_lands() {
    let guard = Dir::new("switch-queued");
    let dir = guard.0.clone();
    let path = scaled_tiff(&dir, "aeti", [28.0, -9999.0, 46.0, 3.0]);
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    let shown = |s: &Session| s.map().layers[0].raster.as_ref().unwrap().preview_ok("test fixture").unwrap().in_physical_units;
    let asked = rustgis_engine::cmd::reads::read_ahead(&mut s, "raster.scaled", &json!({"layer": "aeti", "scaled": true})).unwrap();
    assert!(!asked.reads());
    s.run("raster.scaled", &json!({"layer": "aeti", "scaled": false})).unwrap();
    let depth = s.undo_depth();
    let read = asked.run(&rustgis_analysis::control::Control::new()).unwrap();
    let error = rustgis_engine::cmd::reads::read_land(&mut s, read).unwrap_err();
    assert!(error.contains("aeti: the layer changed since this was asked; run the command again"), "{error}");
    assert_eq!((s.undo_depth(), shown(&s)), (depth, false));
}

/// A file written again with fewer bands than the layer's style draws is refused, not installed
/// under a style naming a band it lacks (#3954).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn raster_scaled_leaves_a_layer_whose_style_names_a_band_the_file_lost() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    let guard = Dir::new("switch-bands");
    let dir = guard.0.clone();
    let path = dir.join("rgb.tif");
    let write = |bands: usize, hint: ColorHint| {
        let gt = GeoTransform { origin_x: -43.0, origin_y: -20.7, pixel_width: 0.1, pixel_height: -0.1 };
        let r = Raster::new("rgb", 2, 2, vec![vec![28.0; 4]; bands], gt, Crs::LonLat, None, hint, "Int16").unwrap();
        std::fs::write(&path, geotiff::write(&r, 0).unwrap()).unwrap();
        let scaled: String = (1..=bands).map(|b| format!(r#"<PAMRasterBand band="{b}"><Scale>0.1</Scale></PAMRasterBand>"#)).collect();
        std::fs::write(dir.join("rgb.tif.aux.xml"), format!("<PAMDataset>{scaled}</PAMDataset>")).unwrap();
    };
    write(3, ColorHint::Rgb { alpha: false });
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    let layer = |s: &Session| s.map().layers[0].raster.clone().unwrap();
    let (style, data) = (layer(&s).style, layer(&s).preview_ok("test fixture").cloned().unwrap());
    assert_eq!(style.renderer.bands().len(), 3);
    write(1, ColorHint::Gray);
    let depth = s.undo_depth();
    let error = s.run("raster.scaled", &json!({"layer": "rgb"})).unwrap_err();
    assert!(error.contains("draws band 3"), "{error}");
    assert!(layer(&s).style == style && std::sync::Arc::ptr_eq(&layer(&s).preview_ok("test fixture").cloned().unwrap(), &data));
    assert_eq!(s.undo_depth(), depth);
}

/// A zip member whose `.aux.xml` sidecar overrides the file's own scale keeps only the file in the
/// project: read again it would give other values, so `raster.scaled` leaves it, either way (#3954).
#[test]
fn raster_scaled_leaves_a_raster_whose_sidecar_the_project_lost() {
    use base64::Engine;
    let tif = rustgis_data::raster::cog::example_with(&rustgis_data::raster::cog::Example {
        size: 16,
        tile: 16,
        no_overviews: true,
        scaled: true,
        ..Default::default()
    });
    let sidecar = br#"<PAMDataset><PAMRasterBand band="1"><Scale>0.5</Scale></PAMRasterBand></PAMDataset>"#;
    let zip = rustgis_data::zip::write(&[("over.tif".into(), tif), ("over.tif.aux.xml".into(), sidecar.to_vec())]).unwrap();
    let data = base64::engine::general_purpose::STANDARD.encode(zip);
    for (scaled, fifth) in [(true, 2.5), (false, 5.0)] {
        let mut s = new_session(Project::default());
        s.run("layer.addDataBytes", &json!({"fileName": "over.zip", "data": data, "layer": "over.tif", "scaled": scaled})).unwrap();
        let value = |s: &Session| s.map().layers[0].raster.as_ref().unwrap().preview_ok("test fixture").unwrap().bands[0].data[5];
        assert_eq!(value(&s), fifth);
        let depth = s.undo_depth();
        let error = s.run("raster.scaled", &json!({"layer": s.map().layers[0].id})).unwrap_err();
        assert!(error.contains("another scale or offset"), "{error}");
        assert_eq!((value(&s), s.undo_depth()), (fifth, depth));
    }
}

/// A window of a cloud-optimised GeoTIFF is in physical units (its band's scale applied), and in
/// its values as stored with `"scaled": false`. Read in place, see `tests::scaled_in_place`.
#[test]
fn a_cog_window_is_in_physical_units() {
    use rustgis_data::raster::cog::{Example, example_with};
    let (base, _) = serve_ranges(example_with(&Example { size: 64, tile: 16, scaled: true, ..Example::default() }));
    let url = format!("{base}/aeti.tif");
    let mut s = new_session(Project::default());
    // A window: in physical units. Cell (x, y) holds (x + y) % 256 at full resolution.
    s.run("layer.addUrl", &json!({"url": url, "name": "window", "bbox": [10.0, 45.9, 10.1, 46.0]})).unwrap();
    let w = s.map().layer_by_name("window").unwrap().raster.as_ref().unwrap().preview_ok("test fixture").cloned().unwrap();
    assert_eq!(w.data_type, "Float32");
    assert!(w.bands[0].data.iter().all(|v| (v * 10.0 - (v * 10.0).round()).abs() < 1e-3), "{:?}", &w.bands[0].data[..4]);
    let kept = s.run("layer.addUrl", &json!({"url": url, "name": "kept", "bbox": [10.0, 45.9, 10.1, 46.0], "scaled": false})).unwrap();
    assert!(kept.is_object());
    let k = s.map().layer_by_name("kept").unwrap().raster.as_ref().unwrap().preview_ok("test fixture").cloned().unwrap();
    assert_eq!(k.data_type, "UInt8");
    assert!(w.bands[0].data.iter().zip(&k.bands[0].data).all(|(a, b)| (a - b * 0.1).abs() < 1e-4));
}

/// Dated-series keys given as `null` (a script's unused ones) ask for nothing: the GeoTIFF is a
/// raster layer read in place, not a tile layer.
#[test]
fn null_series_keys_leave_a_geotiff_read_in_place() {
    let (base, _) = serve_ranges(rustgis_data::raster::cog::example(512, 256));
    let mut s = new_session(Project::default());
    let p = json!({"url": format!("{base}/scene.tif"), "start": null, "end": null, "dates": null});
    let r = s.run("layer.addUrl", &p).unwrap();
    assert_eq!((r["kind"].clone(), r["inPlace"].clone()), (json!("raster"), json!(true)), "{r}");
    assert!(s.map().tiles.is_empty());
}

/// A project saved when cloud-optimised GeoTIFFs read in place were tile layers opens them as
/// raster layers read in place, each where it was drawn, with its name, visibility, opacity,
/// look, connection and anonymity; a dated series stays a tile layer.
#[test]
fn cog_tile_layers_of_older_projects_open_as_rasters() {
    use rustgis_data::raster::cog::{Example, example_with};
    use rustgis_map::raster::{RasterRenderer, Stretch};
    let (base, _) = serve_ranges(example_with(&Example { size: 512, tile: 256, bands: 8, ..Example::default() }));
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": "points.geojson", "text": "{\"type\":\"FeatureCollection\",\"features\":[]}"})).ok();
    let mut text: Value = serde_json::to_value(&s.project).unwrap();
    let tile = |name: &str, url: String, opacity: f64, visible: bool| {
        let mut l = rustgis_map::TileLayer::new(name, rustgis_map::TileKind::Cog, url);
        // Scene's credit, zoom range, overlay flag and legend: what a raster layer hasn't.
        if name == "Scene" {
            l.attribution = "© Example".into();
            l.min_zoom = 5;
            l.overlay = true;
            l.legends = vec![rustgis_data::ogc::Legend { url: format!("{base}/legend.png"), min_scale: None, max_scale: None }];
            l.connection = "conn-scene".into();
        }
        if name == "Aerial" {
            l.anonymous = true;
        }
        let mut t = serde_json::to_value(l).unwrap();
        t["opacity"] = json!(opacity);
        t["visible"] = json!(visible);
        t
    };
    // Tile layers list the top one first: Scene over Aerial, both under the map's layers.
    let tiles = json!([
        tile("Scene", format!("{base}/scene.tif#bands=5,3,2&range=10,200"), 0.5, false),
        tile("Series", format!("{base}/{{date:YYYY}}.tif"), 1.0, true),
        tile("Aerial", format!("{base}/aerial.tif"), 1.0, true),
    ]);
    let maps = text.pointer_mut("/maps").and_then(Value::as_array_mut);
    match maps {
        Some(maps) => maps[0]["tiles"] = tiles,
        None => text["map"]["tiles"] = tiles,
    }
    let mut t = new_session(Project::default());
    t.run("project.openText", &json!({"text": text.to_string()})).unwrap();
    let scene = t.map().layers.iter().find(|l| l.name == "Scene").unwrap();
    let rl = scene.raster.as_ref().unwrap();
    assert!(rl.in_place && rl.data.is_some() && rl.path.as_deref() == Some(&*format!("{base}/scene.tif")), "{:?}", rl.path);
    assert_eq!(rl.style.renderer, RasterRenderer::Rgb { red: 4, green: 2, blue: 1 });
    assert_eq!(rl.style.stretch, Stretch::custom(10.0, 200.0));
    assert!(!scene.visible && (scene.opacity() - 0.5).abs() < 1e-6);
    // Read again through the connection it came from; an anonymous layer stays one.
    assert_eq!((scene.connection.as_str(), scene.anonymous), ("conn-scene", false));
    let aerial = t.map().layers.iter().find(|l| l.name == "Aerial").unwrap();
    assert!(aerial.anonymous && aerial.connection.is_empty(), "{aerial:?}");
    // Drawn under the map's layers, as they were, Scene over Aerial.
    let names: Vec<&str> = t.map().layers.iter().map(|l| l.name.as_str()).collect();
    assert_eq!(names[names.len() - 2..], ["Scene", "Aerial"], "{names:?}");
    assert_eq!(t.map().tiles.iter().map(|x| x.name.as_str()).collect::<Vec<_>>(), ["Series"]);
    // Scene's settings a raster layer hasn't are said to be dropped, once; Aerial had none.
    // Its attribution is the raster layer's credit now, kept rather than dropped.
    assert_eq!(t.map().layers.iter().find(|l| l.name == "Scene").unwrap().credit.as_deref(), Some("© Example"));
    let said = |t: &Session| t.notices.iter().filter(|n| n.text.contains("which have no legend, overlay, zoom range")).count();
    assert_eq!(said(&t), 1, "{:?}", t.notices.last());
    assert!(t.notices.iter().any(|n| n.text.contains("not kept for Scene") && !n.text.contains("Aerial")), "{:?}", t.notices.last());
    t.run("map.zoomIn", &Value::Null).unwrap();
    assert_eq!(said(&t), 1);
}

/// A file whose 0 is white keeps its stored values and stays drawn that way round however its
/// pixels get there: read in place, as a window, georeferenced, and kept in the project (#2761).
#[test]
fn a_white_is_zero_raster_stays_one() {
    use rustgis_data::raster::cog::{Example, example_with};
    let (base, _) = serve_ranges(example_with(&Example { photometric: 0, ..Example::default() }));
    let url = format!("{base}/scene.tif");
    let mut s = new_session(Project::default());
    s.run("layer.addUrl", &json!({"url": url, "name": "Scene"})).unwrap();
    s.run("layer.addUrl", &json!({"url": url, "name": "Window", "window": {"bbox": [10.25, 45.5, 10.5, 45.75]}})).unwrap();
    let data =
        |s: &Session, name: &str| s.map().layer_by_name(name).and_then(|l| l.raster.as_ref()?.preview_ok("test fixture").cloned()).unwrap();
    // The window's corner is pixel (256, 256), (x + y) % 256; stored, not 255 less.
    assert_eq!((data(&s, "Window").value(0, 0, 0), data(&s, "Window").value(0, 10, 5)), (Some(0.0), Some(15.0)));
    assert!(data(&s, "Scene").white_is_zero && data(&s, "Window").white_is_zero);
    s.run("raster.georeference", &json!({"layer": "Window", "extent": [0, 0, 1, 1], "crs": 4326})).unwrap();
    /// The folder, gone with the test however it ends.
    struct Dir(std::path::PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let now = web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).unwrap().as_nanos();
    let dir = Dir(std::env::temp_dir().join(format!("rustgis-white-{}-{now}", std::process::id())));
    std::fs::create_dir(&dir.0).unwrap();
    let project = dir.0.join("p.rgis").display().to_string();
    for reopened in [false, true] {
        if reopened {
            s.run("project.saveAs", &json!({"path": project})).unwrap();
            s.run("project.open", &json!({"path": project})).unwrap();
        }
        let w = data(&s, "Window");
        assert_eq!((w.white_is_zero, w.value(0, 10, 5), w.transform.origin_y), (true, Some(15.0), 1.0), "reopened: {reopened}");
    }
    // What keeps its values keeps it too; a mosaic doesn't mix the two ways round.
    s.run("raster.process", &json!({"layer": "Window", "operation": "clip", "extent": [0.1, 0.1, 0.9, 0.9], "name": "Clip"})).unwrap();
    s.run("raster.process", &json!({"layer": "Window", "operation": "resample", "factor": 4, "name": "Coarse"})).unwrap();
    s.run("raster.project", &json!({"layer": "Window", "crs": 3857, "name": "Warped"})).unwrap();
    s.run("raster.mosaic", &json!({"inputs": ["Window", "Clip"], "name": "Both"})).unwrap();
    let box_ = json!([[0.1, 0.1], [0.2, 0.1], [0.2, 0.2], [0.1, 0.2]]);
    s.run("raster.editPixels", &json!({"layer": "Window", "polygon": box_, "value": 9})).unwrap();
    for name in ["Clip", "Coarse", "Warped", "Both", "Window"] {
        assert!(data(&s, name).white_is_zero, "{name}");
    }
    let mut black = (*data(&s, "Clip")).clone();
    black.white_is_zero = false;
    s.map_mut().add_raster("Black", rustgis_map::RasterLayer::from_path(black, "black.tif"));
    let e = s.run("raster.mosaic", &json!({"inputs": ["Window", "Black"], "name": "Mixed"})).unwrap_err();
    assert!(e.contains("invert input 1 first") && e.contains("(input 2)") && e.contains("0 as white") && e.contains("as black"), "{e}");
}

/// A window of a file stored bottom-up, as AlphaEarth's are (planar signed bytes, no-data −128, a
/// positive Y pixel size; #1720): its rows turned over once read, so the raster is north up, its
/// values where they lie and its no-data kept.
#[test]
fn a_bottom_up_cog_window_comes_in_north_up() {
    use rustgis_data::raster::cog::{Example, example_with};
    // 1024 pixels over 10°–11° E, 45°–46° N, the file's row y at 45° + y/1024; band b of pixel
    // (x, y) is (x + y + 10 b) % 100 − 50, and pixel (0, 0), the south-west corner, is no-data.
    let e = Example { size: 1024, tile: 256, bands: 2, planar: true, int8: true, bottom_up: true, ..Example::default() };
    let (base, _) = serve_ranges(example_with(&e));
    let mut s = world();
    let url = format!("{base}/aef.tif");
    let r = s.run("layer.addUrl", &json!({"url": url, "bbox": [10.25, 45.5, 10.5, 45.75], "name": "Up"})).unwrap();
    assert_eq!(r["window"]["columns"], json!([256, 512]));
    let w = s.map().layer_by_name("Up").and_then(|l| l.raster.as_ref()?.preview_ok("test fixture").cloned()).unwrap();
    assert_eq!((w.width, w.height, w.band_count()), (256, 256, 2));
    assert_eq!((w.transform.origin_x, w.transform.origin_y), (10.25, 45.75));
    assert!(w.transform.pixel_height < 0.0);
    // The window's north-west cell is the file's (256, 767); five rows down and ten across, (266, 762).
    assert_eq!((w.value(0, 0, 0), w.value(1, 0, 0), w.value(0, 10, 5)), (Some(-27.0), Some(-17.0), Some(-22.0)));
    // At the file's south-west corner, the window's bottom-left cell is the file's no-data.
    s.run("layer.addUrl", &json!({"url": url, "bbox": [10.0, 45.0, 10.01, 45.01], "name": "Corner"})).unwrap();
    let c = s.map().layer_by_name("Corner").and_then(|l| l.raster.as_ref()?.preview_ok("test fixture").cloned()).unwrap();
    assert_eq!((c.value(0, 0, i64::from(c.height) - 1), c.value(0, 1, i64::from(c.height) - 1)), (None, Some(-49.0)));
    assert_eq!(c.transform.origin_y, 45.0 + f64::from(c.height) / 1024.0);
}

/// `layer.addUrl` with `"bbox"` on a GeoTIFF in strips (#2592), as the Brazil Data Cube serves its
/// CBERS scenes: the window comes in, read by range, its values where they lie. Without a box the
/// file is downloaded whole, as before.
#[test]
fn a_window_of_a_geotiff_in_strips_comes_in_as_a_raster() {
    // 300 × 200 cells of 0.01° from 10° E, 46° N, a row a strip; cell (x, y) is 7 x − 3 y.
    let file = rustgis_data::raster::cog::example_strips(300, 200, 1);
    let (base, _) = serve_ranges(file.clone());
    let mut s = world();
    let url = format!("{base}/cbers.tif");
    let r = s.run("layer.addUrl", &json!({"url": url, "bbox": [10.505, 45.005, 11.005, 45.505], "name": "Strips"})).unwrap();
    let (c0, r0) = (r["window"]["columns"][0].as_i64().unwrap(), r["window"]["rows"][0].as_i64().unwrap());
    assert!((49..=51).contains(&c0) && (49..=51).contains(&r0), "{r}");
    let w = s.map().layer_by_name("Strips").and_then(|l| l.raster.as_ref()?.preview_ok("test fixture").cloned()).unwrap();
    assert!((50..=52).contains(&w.width) && (50..=52).contains(&w.height), "{} × {}", w.width, w.height);
    assert_eq!(w.data_type, "Int16");
    for (x, y) in [(0, 0), (10, 5), (i64::from(w.width) - 1, i64::from(w.height) - 1)] {
        assert_eq!(w.value(0, x, y), Some((7 * (c0 + x) - 3 * (r0 + y)) as f32), "cell ({x}, {y})");
    }
    s.run("layer.addUrl", &json!({"url": url, "name": "Whole"})).unwrap();
    let whole = s.map().layer_by_name("Whole").and_then(|l| l.raster.as_ref()?.preview_ok("test fixture").cloned()).unwrap();
    assert_eq!((whole.width, whole.height), (300, 200));
}

/// `share.exportRaster` with `"band": "all"` writes every band of a raster that isn't a colour one
/// (#4064); without `band` it still writes the first, and a band it can't use is refused.
#[test]
fn export_raster_band_all_writes_every_band() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff, read_path};
    let dir = std::env::temp_dir().join(format!("rustgis-export-band-all-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).unwrap();
    let at = |name: &str| dir.join(name).display().to_string();
    let gt = GeoTransform { origin_x: 10.0, origin_y: 46.0, pixel_width: 0.25, pixel_height: -0.25 };
    let make = |name: &str, color: ColorHint| {
        let bands: Vec<Vec<f32>> =
            (0..3).map(|b| (0..16).map(|i| if i == 5 { -9999.0 } else { i as f32 * 1.5 + b as f32 * 100.25 }).collect()).collect();
        let mut r = Raster::new(name, 4, 4, bands, gt, Crs::LonLat, Some(-9999.0), color, "Float32").unwrap();
        for (b, n) in r.bands.iter_mut().zip(["Red", "Green", "Blue"]) {
            b.name = n.into();
        }
        r
    };
    let mut s = new_session(Project::default());
    let add = |s: &mut Session, r: Raster| {
        let name = r.name.clone();
        let bytes = geotiff::write_all(&r).unwrap();
        rustgis_engine::cmd::raster::add_raster(s, &name, rustgis_map::RasterLayer::from_bytes(r, format!("{name}.tif"), bytes)).unwrap();
    };
    add(&mut s, make("Reflectance", ColorHint::Gray));
    let notes = |s: &Session, mark| s.notices_since(mark).iter().map(|n| n.text.clone()).collect::<Vec<String>>();
    // "all": three bands, the same values, type, no-data, names, CRS and transform.
    let mark = s.notice_mark();
    s.run("share.exportRaster", &json!({"layer": "Reflectance", "path": at("all.tif"), "band": "all"})).unwrap();
    assert!(notes(&s, mark).iter().any(|n| n.ends_with("; all 3 bands written")), "{:?}", notes(&s, mark));
    assert!(notes(&s, mark).iter().all(|n| !n.contains("as NaN")), "{:?}", notes(&s, mark));
    let (want, got) = (make("Reflectance", ColorHint::Gray), read_path(&dir.join("all.tif")).unwrap());
    assert_eq!(got.band_count(), 3);
    assert!(got.bands.iter().zip(&want.bands).all(|(g, w)| g.data == w.data));
    assert_eq!(got.bands.iter().map(|b| b.name.as_str()).collect::<Vec<_>>(), ["Red", "Green", "Blue"]);
    assert_eq!((got.data_type.as_str(), got.nodata, got.transform, got.crs.label()), ("Float32", Some(-9999.0), gt, want.crs.label()));
    // Without `band`: band 1 only, with the hint now naming "all".
    let mark = s.notice_mark();
    s.run("share.exportRaster", &json!({"layer": "Reflectance", "path": at("default.tif")})).unwrap();
    assert!(
        notes(&s, mark).iter().any(|n| n.contains("; 1 of its 3 bands written (give \"band\" for another, or \"all\")")),
        "{:?}",
        notes(&s, mark)
    );
    let one = read_path(&dir.join("default.tif")).unwrap();
    assert_eq!((one.band_count(), one.bands[0].data == want.bands[0].data), (1, true));
    // A number picks one band.
    s.run("share.exportRaster", &json!({"layer": "Reflectance", "path": at("two.tif"), "band": 2})).unwrap();
    let two = read_path(&dir.join("two.tif")).unwrap();
    assert_eq!((two.band_count(), two.bands[0].data == want.bands[1].data), (1, true));
    // Anything else is refused, with no file written; so is "all" with a cloud-optimised file.
    let whole = "a band is a whole number; the raster has bands 1–3";
    for (bad, want) in [
        (json!("blue"), format!(r#"band "blue": {whole}"#)),
        (json!(true), format!("band true: {whole}")),
        (json!([1, 2]), format!("band [1,2]: {whole}")),
        (json!(1.5), format!("band 1.5: {whole}")),
        (json!(2.9), format!("band 2.9: {whole}")),
        (json!(0), "band 0: the raster has bands 1–3".to_string()),
        (json!(4), "band 4: the raster has bands 1–3".to_string()),
    ] {
        let e = s.run("share.exportRaster", &json!({"layer": "Reflectance", "path": at("bad.tif"), "band": bad})).unwrap_err();
        assert_eq!(e, want, "{bad}");
    }
    assert!(!dir.join("bad.tif").exists());
    let e = s.run("share.exportRaster", &json!({"layer": "Reflectance", "path": at("bad.tif"), "band": "all", "cog": true})).unwrap_err();
    assert!(e.contains("cloud-optimised"), "{e}");
    // A colour raster keeps writing its colour bands.
    add(&mut s, make("Colour", ColorHint::Rgb { alpha: false }));
    let mark = s.notice_mark();
    s.run("share.exportRaster", &json!({"layer": "Colour", "path": at("colour.tif"), "band": "all"})).unwrap();
    assert!(notes(&s, mark).iter().all(|n| !n.contains("bands written")), "{:?}", notes(&s, mark));
    let colour = read_path(&dir.join("colour.tif")).unwrap();
    assert_eq!((colour.band_count(), &colour.color), (3, &ColorHint::Rgb { alpha: false }));
    // So does one with five bands: "all" is not read as every band, and with "cog" it is accepted.
    let five_bands: Vec<Vec<f32>> = (0..5).map(|b| (0..16).map(|i| (i + b) as f32).collect()).collect();
    let five = Raster::new("Five", 4, 4, five_bands, gt, Crs::LonLat, None, ColorHint::Rgb { alpha: false }, "Byte").unwrap();
    add(&mut s, five);
    for (name, cog) in [("five.tif", false), ("five-cog.tif", true)] {
        let mark = s.notice_mark();
        s.run("share.exportRaster", &json!({"layer": "Five", "path": at(name), "band": "all", "cog": cog})).unwrap();
        assert!(notes(&s, mark).iter().any(|n| n.contains("; 3 of its 5 bands written (its colour bands)")), "{:?}", notes(&s, mark));
        assert!(notes(&s, mark).iter().all(|n| !n.contains("bands written") || !n.contains("all 5")), "{:?}", notes(&s, mark));
        assert_eq!(read_path(&dir.join(name)).unwrap().band_count(), 3, "{name}");
    }
    // A cloud-optimised file of a multiband raster writes one band and does not offer "all", which
    // it would refuse.
    let mark = s.notice_mark();
    s.run("share.exportRaster", &json!({"layer": "Reflectance", "path": at("cog.tif"), "cog": true})).unwrap();
    let said = notes(&s, mark);
    assert!(said.iter().any(|n| n.contains("; 1 of its 3 bands written (give \"band\" for another)")), "{said:?}");
    assert!(said.iter().all(|n| !n.contains("or \"all\"")), "{said:?}");
    std::fs::remove_dir_all(&dir).ok();
}

/// `"band": "all"` of a layer whose overview is still being read is decided on the raster the wait
/// returns, not on its preview: a colour preview whose overview landed as three grey bands writes all
/// three, a one-band preview whose overview has three writes all three, a grey preview whose overview is a
/// colour raster writes its colour bands only, and a band number is held to the raster that landed.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn export_raster_band_all_follows_the_raster_the_overview_wait_returns() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, read_path};
    let dir = std::env::temp_dir().join(format!("rustgis-export-band-overview-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).unwrap();
    let gt = GeoTransform { origin_x: 10.0, origin_y: 46.0, pixel_width: 0.25, pixel_height: -0.25 };
    let make = |bands: usize, color: ColorHint| {
        let data: Vec<Vec<f32>> = (0..bands).map(|b| (0..16).map(|i| i as f32 + b as f32 * 100.0).collect()).collect();
        Raster::new("p", 4, 4, data, gt, Crs::LonLat, None, color, "Float32").unwrap()
    };
    let rgb = ColorHint::Rgb { alpha: false };
    // The preview, the raster the overview lands as, and the bands the file holds.
    for (case, preview, landed, written) in [
        ("colour_preview_grey_bands", make(3, rgb.clone()), make(3, ColorHint::Gray), 3),
        ("one_band_preview_three_bands", make(1, ColorHint::Gray), make(3, ColorHint::Gray), 3),
        // The fourth and fifth bands of a colour raster without alpha are not written.
        ("grey_preview_colour_raster", make(5, ColorHint::Gray), make(5, rgb.clone()), 3),
    ] {
        let mut finish = None;
        let layer = rustgis_map::RasterLayer::opening_tiled(format!("/nowhere/{case}.tif"), preview, false, |done| finish = Some(done));
        let mut s = new_session(Project::default());
        s.map_mut().add_raster("Scene".to_string(), layer);
        // The overview lands as a different raster than the preview promised.
        finish.unwrap()(Ok((landed, false)));
        let out = dir.join(format!("{case}.tif"));
        s.run("share.exportRaster", &json!({"layer": "Scene", "path": out.display().to_string(), "band": "all"})).unwrap();
        assert_eq!(read_path(&out).unwrap().band_count(), written, "{case}");
    }
    // Band 3 is on the three-band preview, not on the one-band raster that landed: refused, not written.
    let mut finish = None;
    let layer = rustgis_map::RasterLayer::opening_tiled("/nowhere/band_number.tif".into(), make(3, ColorHint::Gray), false, |done| {
        finish = Some(done)
    });
    let mut s = new_session(Project::default());
    s.map_mut().add_raster("Scene".to_string(), layer);
    finish.unwrap()(Ok((make(1, ColorHint::Gray), false)));
    let out = dir.join("band_number.tif");
    let why = s.run("share.exportRaster", &json!({"layer": "Scene", "path": out.display().to_string(), "band": 3})).unwrap_err();
    assert!(why.contains("bands 1–1"), "{why}");
    assert!(!out.exists());
    std::fs::remove_dir_all(&dir).ok();
}

/// The early `band` check on a layer whose overview is still being read checks parameter shape
/// only, not the preview's band count or colour interpretation: requests the landed raster satisfies
/// pass into the wait, while malformed `band` values are refused before waiting.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn export_raster_band_early_check_does_not_decide_on_preview() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, read_path};
    let dir = std::env::temp_dir().join(format!("rustgis-export-band-early-shape-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).unwrap();
    let gt = GeoTransform { origin_x: 10.0, origin_y: 46.0, pixel_width: 0.25, pixel_height: -0.25 };
    let make = |bands: usize, color: ColorHint| {
        let data: Vec<Vec<f32>> = (0..bands).map(|b| (0..16).map(|i| i as f32 + b as f32 * 100.0).collect()).collect();
        Raster::new("p", 4, 4, data, gt, Crs::LonLat, None, color, "Float32").unwrap()
    };
    // Band 3 on a 1-band grey preview whose overview lands as 3 grey bands: written with band 3's values.
    let mut finish = None;
    let layer = rustgis_map::RasterLayer::opening_tiled("/nowhere/one_to_three.tif".into(), make(1, ColorHint::Gray), false, |done| {
        finish = Some(done)
    });
    let mut s = new_session(Project::default());
    s.map_mut().add_raster("Scene".to_string(), layer);
    finish.unwrap()(Ok((make(3, ColorHint::Gray), false)));
    let out = dir.join("band3.tif");
    s.run("share.exportRaster", &json!({"layer": "Scene", "path": out.display().to_string(), "band": 3})).unwrap();
    let got = read_path(&out).unwrap();
    let band3: Vec<f32> = (0..16).map(|i| i as f32 + 200.0).collect();
    assert_eq!((got.band_count(), got.bands[0].data.as_slice()), (1, band3.as_slice()));
    // "all" with cog on a 3-band grey preview whose overview lands as 1 band: written as one band.
    let mut finish = None;
    let layer = rustgis_map::RasterLayer::opening_tiled("/nowhere/three_to_one.tif".into(), make(3, ColorHint::Gray), false, |done| {
        finish = Some(done)
    });
    let mut s = new_session(Project::default());
    s.map_mut().add_raster("Scene".to_string(), layer);
    finish.unwrap()(Ok((make(1, ColorHint::Gray), false)));
    let out = dir.join("all_cog.tif");
    s.run("share.exportRaster", &json!({"layer": "Scene", "path": out.display().to_string(), "band": "all", "cog": true})).unwrap();
    assert_eq!(read_path(&out).unwrap().band_count(), 1);
    // Malformed band values are refused before waiting while the overview is still reading.
    let mut _pending = None;
    let layer = rustgis_map::RasterLayer::opening_tiled("/nowhere/malformed.tif".into(), make(3, ColorHint::Gray), false, |done| {
        _pending = Some(done)
    });
    let mut s = new_session(Project::default());
    s.map_mut().add_raster("Scene".to_string(), layer);
    let out = dir.join("malformed.tif");
    for (bad, want) in [
        (json!(4.5), "band 4.5: a band is a whole number from 1"),
        (json!("x"), r#"band "x": a band is a whole number from 1"#),
        (json!(-1), "band -1: a band is a whole number from 1"),
        (json!(true), "band true: a band is a whole number from 1"),
    ] {
        let why = s.run("share.exportRaster", &json!({"layer": "Scene", "path": out.display().to_string(), "band": bad})).unwrap_err();
        assert_eq!(why, want, "{bad}");
        assert!(!out.exists(), "{bad}");
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// `share.exportRaster` with `dataType` and `noData` (#4256): exports a Float32 raster as UInt8,
/// Int16, UInt16, Int32, Float32 and Float64 (both plain GeoTIFF and COG), counts rounded and
/// clipped cells with `LossCode::ChangedRounded`, fits or keeps NoData with
/// `LossCode::ChangedRepaired`, stays clean on exact values, and keeps default output
/// byte-identical when `dataType` and `noData` are omitted.
#[test]
fn export_raster_data_type_rounds_clips_and_fits_nodata() {
    use rustgis_data::loss::LossCode;
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, cogwrite, geotiff, read_path};

    let dir = std::env::temp_dir().join(format!("rustgis-export-dtype-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).unwrap();
    let at = |name: &str| dir.join(name).display().to_string();
    let gt = GeoTransform { origin_x: 10.0, origin_y: 46.0, pixel_width: 0.25, pixel_height: -0.25 };

    let mut s = new_session(Project::default());
    let add = |s: &mut Session, r: Raster| {
        let name = r.name.clone();
        let bytes = geotiff::write_all(&r).unwrap();
        rustgis_engine::cmd::raster::add_raster(s, &name, rustgis_map::RasterLayer::from_bytes(r, format!("{name}.tif"), bytes)).unwrap();
    };

    // 1. Float32 slope-like raster with fractional values, flat 0, out-of-range values, and Float32 NoData -3.4e38.
    let nd = f64::from(-3.4e38_f32);
    let slope_vals = vec![-3.4e38_f32, 0.0, 0.4, 1.5, 29.25, -5.0, 300.6, 100.0];
    let slope = Raster::new("Slope", 4, 2, vec![slope_vals], gt, Crs::LonLat, Some(nd), ColorHint::Gray, "Float32").unwrap();
    add(&mut s, slope.clone());

    for cog in [false, true] {
        let suffix = if cog { "cog" } else { "plain" };

        // UInt8: the flat cell uses 0 and 300.6 clips to 255, so NoData takes 254.
        let p = at(&format!("slope_u8_{suffix}.tif"));
        let mark = s.notice_mark();
        s.run("share.exportRaster", &json!({"layer": "Slope", "path": p, "dataType": "UInt8", "cog": cog})).unwrap();
        let notices = s.notices_since(mark);
        assert!(
            notices.iter().any(|n| n.loss() == Some(LossCode::ChangedRounded)
                && n.text.contains("as UInt8: 3 of 7 cells rounded (by up to 0.5), 2 clipped")),
            "{suffix}: {notices:?}"
        );
        assert!(
            notices.iter().any(|n| n.loss() == Some(LossCode::ChangedRepaired) && n.text.contains("NoData -3.4e38 → 254")),
            "{suffix}: {notices:?}"
        );
        let back = read_path(&dir.join(format!("slope_u8_{suffix}.tif"))).unwrap();
        assert_eq!((back.data_type.as_str(), back.nodata), ("UInt8", Some(254.0)), "{suffix}");
        assert_eq!(back.value(0, 0, 0), None);
        assert_eq!(back.value(0, 1, 0), Some(0.0));
        assert_eq!(back.value(0, 2, 0), Some(0.0));
        assert_eq!(back.value(0, 3, 0), Some(2.0));
        assert_eq!(back.value(0, 0, 1), Some(29.0));
        assert_eq!(back.value(0, 1, 1), Some(0.0));
        assert_eq!(back.value(0, 2, 1), Some(255.0));
        assert_eq!(back.value(0, 3, 1), Some(100.0));

        // Export as Int16: all values fit range [-32768, 32767], 4 rounded (0.4, 1.5, 29.25, 300.6), 0 clipped; NoData → -32768.
        let p = at(&format!("slope_i16_{suffix}.tif"));
        let mark = s.notice_mark();
        s.run("share.exportRaster", &json!({"layer": "Slope", "path": p, "dataType": "Int16", "cog": cog})).unwrap();
        let notices = s.notices_since(mark);
        assert!(
            notices.iter().any(|n| n.loss() == Some(LossCode::ChangedRounded)
                && n.text.contains("as Int16: 4 of 7 cells rounded (by up to 0.5), 0 clipped")),
            "{suffix}: {notices:?}"
        );
        assert!(
            notices.iter().any(|n| n.loss() == Some(LossCode::ChangedRepaired) && n.text.contains("NoData -3.4e38 → -32768")),
            "{suffix}: {notices:?}"
        );
        let back = read_path(&dir.join(format!("slope_i16_{suffix}.tif"))).unwrap();
        assert_eq!((back.data_type.as_str(), back.nodata), ("Int16", Some(-32_768.0)), "{suffix}");
        assert_eq!((back.value(0, 0, 0), back.value(0, 1, 1), back.value(0, 2, 1)), (None, Some(-5.0), Some(301.0)));

        // Export as UInt16: -5.0 clipped to 0, 0 used, so NoData → 65535.
        let p = at(&format!("slope_u16_{suffix}.tif"));
        s.run("share.exportRaster", &json!({"layer": "Slope", "path": p, "dataType": "UInt16", "cog": cog})).unwrap();
        let back = read_path(&dir.join(format!("slope_u16_{suffix}.tif"))).unwrap();
        assert_eq!(
            (back.data_type.as_str(), back.nodata, back.value(0, 1, 1), back.value(0, 2, 1)),
            ("UInt16", Some(65_535.0), Some(0.0), Some(301.0))
        );

        // Export as Int32: NoData → -2147483648.
        let p = at(&format!("slope_i32_{suffix}.tif"));
        s.run("share.exportRaster", &json!({"layer": "Slope", "path": p, "dataType": "Int32", "cog": cog})).unwrap();
        let back = read_path(&dir.join(format!("slope_i32_{suffix}.tif"))).unwrap();
        assert_eq!((back.data_type.as_str(), back.nodata, back.value(0, 1, 1)), ("Int32", Some(-2_147_483_648.0), Some(-5.0)));

        // Float64 widens every value exactly and keeps NoData: no loss code.
        let p = at(&format!("slope_f64_{suffix}.tif"));
        let mark = s.notice_mark();
        s.run("share.exportRaster", &json!({"layer": "Slope", "path": p, "dataType": "Float64", "cog": cog})).unwrap();
        let notices = s.notices_since(mark);
        assert!(notices.iter().all(|n| n.loss().is_none()), "{suffix}: {notices:?}");
        assert!(notices.iter().any(|n| n.text.ends_with("as Float64")), "{suffix}: {notices:?}");
        let back = read_path(&dir.join(format!("slope_f64_{suffix}.tif"))).unwrap();
        assert_eq!((back.data_type.as_str(), back.value(0, 0, 0), back.value(0, 0, 1)), ("Float64", None, Some(29.25)));

        // Explicit noData given by hand: no collision, so no DroppedValue loss; the replacement is said.
        let p = at(&format!("slope_u8_hand_{suffix}.tif"));
        let mark = s.notice_mark();
        s.run("share.exportRaster", &json!({"layer": "Slope", "path": p, "dataType": "UInt8", "noData": 200, "cog": cog})).unwrap();
        let notices = s.notices_since(mark);
        assert!(
            notices.iter().all(|n| n.loss() != Some(LossCode::DroppedValue) && n.loss() != Some(LossCode::ChangedRepaired)),
            "{notices:?}"
        );
        assert!(notices.iter().any(|n| n.text.contains("NoData -3.4e38 → 200, as asked")), "{suffix}: {notices:?}");
        let back = read_path(&dir.join(format!("slope_u8_hand_{suffix}.tif"))).unwrap();
        assert_eq!((back.data_type.as_str(), back.nodata, back.value(0, 0, 0)), ("UInt8", Some(200.0), None));

        // Explicit noData colliding with a valid cell (100): reported with LossCode::DroppedValue.
        let p = at(&format!("slope_u8_hit_{suffix}.tif"));
        let mark = s.notice_mark();
        s.run("share.exportRaster", &json!({"layer": "Slope", "path": p, "dataType": "UInt8", "noData": 100, "cog": cog})).unwrap();
        let notices = s.notices_since(mark);
        assert!(
            notices.iter().any(|n| n.loss() == Some(LossCode::DroppedValue) && n.text.contains("1 valid cell(s) equal NoData 100")),
            "{suffix}: {notices:?}"
        );
    }

    // 2. Clean export: whole numbers in range and fitting NoData → NO loss codes, nothing lossy said.
    let dem = Raster::new(
        "DemI16",
        4,
        2,
        vec![vec![-32_768.0, 247.0, 300.0, 621.0, 400.0, 500.0, 550.0, 600.0]],
        gt,
        Crs::LonLat,
        Some(-32_768.0),
        ColorHint::Gray,
        "Int16",
    )
    .unwrap();
    add(&mut s, dem.clone());
    for cog in [false, true] {
        let p = at(&format!("dem_clean_{cog}.tif"));
        let mark = s.notice_mark();
        s.run("share.exportRaster", &json!({"layer": "DemI16", "path": p, "dataType": "Int16", "cog": cog})).unwrap();
        let notices = s.notices_since(mark);
        assert!(notices.iter().all(|n| n.loss().is_none()), "clean {cog}: {notices:?}");
        assert!(
            notices.iter().all(|n| !n.text.contains("rounded") && !n.text.contains("clipped") && !n.text.contains("NoData")),
            "{notices:?}"
        );
        let back = read_path(&dir.join(format!("dem_clean_{cog}.tif"))).unwrap();
        assert_eq!(
            (back.data_type.as_str(), back.nodata, back.value(0, 0, 0), back.value(0, 1, 0)),
            ("Int16", Some(-32_768.0), None, Some(247.0))
        );
    }

    // 3. Whole numbers 1 to 3 with Float32 NoData -3.4e38 as UInt8: nothing rounded or clipped, NoData -3.4e38 → 0.
    let classes =
        Raster::new("Regrouped", 4, 1, vec![vec![-3.4e38_f32, 1.0, 2.0, 3.0]], gt, Crs::LonLat, Some(nd), ColorHint::Gray, "Float32")
            .unwrap();
    add(&mut s, classes);
    let p = at("regrouped_u8.tif");
    let mark = s.notice_mark();
    s.run("share.exportRaster", &json!({"layer": "Regrouped", "path": p, "dataType": "UInt8"})).unwrap();
    let notices = s.notices_since(mark);
    assert!(
        notices.iter().any(|n| n.loss() == Some(LossCode::ChangedRepaired) && n.text.contains("as UInt8: NoData -3.4e38 → 0")),
        "{notices:?}"
    );
    assert!(notices.iter().all(|n| n.loss() != Some(LossCode::ChangedRounded)), "{notices:?}");
    let back = read_path(&dir.join("regrouped_u8.tif")).unwrap();
    assert_eq!((back.data_type.as_str(), back.nodata, back.value(0, 0, 0), back.value(0, 1, 0)), ("UInt8", Some(0.0), None, Some(1.0)));

    // 4. Without dataType or noData, output stays byte-identical to the default writers.
    let p_plain = at("default_plain.tif");
    s.run("share.exportRaster", &json!({"layer": "DemI16", "path": p_plain})).unwrap();
    assert_eq!(std::fs::read(&p_plain).unwrap(), geotiff::write(&dem, 0).unwrap());
    let p_cog = at("default_cog.tif");
    s.run("share.exportRaster", &json!({"layer": "DemI16", "path": p_cog, "cog": true})).unwrap();
    assert_eq!(std::fs::read(&p_cog).unwrap(), cogwrite::write(&dem, 0).unwrap());

    // 5. noData without dataType keeps the type the plain export picks: a UInt8 layer with an empty
    // cell and no NoData of its own is written as Float32 there, so noData 256 fits.
    let holed = Raster::new("Holed", 2, 1, vec![vec![5.0, f32::NAN]], gt, Crs::LonLat, None, ColorHint::Gray, "UInt8").unwrap();
    add(&mut s, holed);
    let p = at("holed_nodata.tif");
    s.run("share.exportRaster", &json!({"layer": "Holed", "path": p, "noData": 256})).unwrap();
    let back = read_path(&dir.join("holed_nodata.tif")).unwrap();
    assert_eq!((back.data_type.as_str(), back.nodata, back.value(0, 0, 0), back.value(0, 1, 0)), ("Float32", Some(256.0), Some(5.0), None));

    std::fs::remove_dir_all(&dir).ok();
}

/// `share.exportRaster` with `dataType` on multiband (`"band": "all"`), colour rasters,
/// Int32 read-rounding note, browser downloads, and invalid `dataType` / `noData` refusals (#4256).
#[test]
fn export_raster_data_type_multiband_colour_int32_note_and_refusals() {
    use rustgis_data::loss::LossCode;
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff, read_path};

    let dir = std::env::temp_dir().join(format!("rustgis-export-dtype-more-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).unwrap();
    let at = |name: &str| dir.join(name).display().to_string();
    let gt = GeoTransform { origin_x: 10.0, origin_y: 46.0, pixel_width: 0.25, pixel_height: -0.25 };

    let mut s = new_session(Project::default());
    let add = |s: &mut Session, r: Raster| {
        let name = r.name.clone();
        let bytes = geotiff::write_all(&r).unwrap();
        rustgis_engine::cmd::raster::add_raster(s, &name, rustgis_map::RasterLayer::from_bytes(r, format!("{name}.tif"), bytes)).unwrap();
    };

    // 1. Multiband "band": "all" with dataType: Int16.
    let bands = vec![vec![10.4, 20.0, -9999.0, 30.0], vec![100.0, 200.6, -9999.0, 300.0]];
    let multi = Raster::new("Multi", 2, 2, bands, gt, Crs::LonLat, Some(-9999.0), ColorHint::Gray, "Float32").unwrap();
    add(&mut s, multi);
    let p = at("multi_i16.tif");
    let mark = s.notice_mark();
    s.run("share.exportRaster", &json!({"layer": "Multi", "path": p, "band": "all", "dataType": "Int16"})).unwrap();
    let notices = s.notices_since(mark);
    assert!(
        notices.iter().any(|n| n.loss() == Some(LossCode::ChangedRounded)
            && n.text.contains("as Int16: 2 of 6 cells rounded")
            && n.text.contains("; all 2 bands written")),
        "{notices:?}"
    );
    let back = read_path(&dir.join("multi_i16.tif")).unwrap();
    assert_eq!((back.data_type.as_str(), back.band_count(), back.nodata), ("Int16", 2, Some(-9999.0)));
    assert_eq!((back.value(0, 0, 0), back.value(1, 1, 0), back.value(0, 0, 1)), (Some(10.0), Some(201.0), None));

    // 2. Colour raster (RGB without alpha): keeps colour path and applies dataType (UInt16, plain & COG).
    let rgb = Raster::new(
        "Rgb",
        2,
        2,
        vec![vec![100.0, 200.0, 300.0, 400.0], vec![50.0, 60.0, 70.0, 80.0], vec![10.0, 20.0, 30.0, 40.0]],
        gt,
        Crs::LonLat,
        None,
        ColorHint::Rgb { alpha: false },
        "Float32",
    )
    .unwrap();
    add(&mut s, rgb);
    for cog in [false, true] {
        let p = at(&format!("rgb_u16_{cog}.tif"));
        s.run("share.exportRaster", &json!({"layer": "Rgb", "path": p, "dataType": "UInt16", "cog": cog})).unwrap();
        let back = read_path(&dir.join(format!("rgb_u16_{cog}.tif"))).unwrap();
        assert_eq!((back.data_type.as_str(), back.band_count(), &back.color), ("UInt16", 3, &ColorHint::Rgb { alpha: false }));
        assert_eq!(back.value(0, 1, 1), Some(400.0));
    }

    // 3. Colour raster with alpha: refuses signed integer types, and explicit noData (plain and COG).
    let rgba = Raster::new(
        "Rgba",
        2,
        1,
        vec![vec![10.0, 20.0], vec![30.0, 40.0], vec![50.0, 60.0], vec![255.0, 255.0]],
        gt,
        Crs::LonLat,
        None,
        ColorHint::Rgb { alpha: true },
        "UInt8",
    )
    .unwrap();
    add(&mut s, rgba);
    let e = s.run("share.exportRaster", &json!({"layer": "Rgba", "path": at("rgba_bad.tif"), "dataType": "Int16"})).unwrap_err();
    assert!(e.contains("alpha channel"), "{e}");
    let e = s
        .run("share.exportRaster", &json!({"layer": "Rgba", "path": at("rgba_nd.tif"), "dataType": "UInt8", "noData": 0, "cog": true}))
        .unwrap_err();
    assert!(e.contains("alpha"), "{e}");
    let e =
        s.run("share.exportRaster", &json!({"layer": "Rgba", "path": at("rgba_nd.tif"), "dataType": "UInt8", "noData": 0})).unwrap_err();
    assert!(e.contains("alpha for empty pixels"), "{e}");

    // 4. Palette raster: refuses non-UInt8 on COG so the colour table isn't silently dropped.
    let pal = Raster::new("Pal", 2, 1, vec![vec![1.0, 2.0]], gt, Crs::LonLat, None, ColorHint::Palette(vec![[0, 0, 0, 255]; 256]), "UInt8")
        .unwrap();
    add(&mut s, pal);
    let e = s.run("share.exportRaster", &json!({"layer": "Pal", "path": at("pal_bad.tif"), "dataType": "Int16", "cog": true})).unwrap_err();
    assert!(e.contains("colour table only as UInt8"), "{e}");
    // The plain writer has no colour table: refused rather than dropping the colours unsaid.
    let e = s.run("share.exportRaster", &json!({"layer": "Pal", "path": at("pal_plain.tif"), "dataType": "UInt8"})).unwrap_err();
    assert!(e.contains("add cog"), "{e}");

    // 5. Int32 raster with values beyond ±16,777,216 rounded on read: the export keeps the note that they were rounded when read.
    let mut i32_r = Raster::new("BigIds", 2, 1, vec![vec![16_777_216.0, 42.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Int32").unwrap();
    i32_r.rounded = vec![1];
    add(&mut s, i32_r);
    let p = at("bigids_out.tif");
    let mark = s.notice_mark();
    s.run("share.exportRaster", &json!({"layer": "BigIds", "path": p, "dataType": "Int32"})).unwrap();
    let notices = s.notices_since(mark);
    assert!(
        notices
            .iter()
            .any(|n| n.text.contains("as Int32") && n.text.contains("1 value in it was rounded to 32-bit floats when BigIds was read")),
        "{notices:?}"
    );

    // 6. Unknown dataType and out-of-range / fractional noData are refused with no file written.
    for (bad, expect) in [
        (json!({"layer": "Multi", "path": at("bad.tif"), "dataType": "UInt32"}), "UInt8, Int16, UInt16, Int32, Float32 or Float64"),
        (json!({"layer": "Multi", "path": at("bad.tif"), "dataType": 8}), "UInt8, Int16, UInt16, Int32, Float32 or Float64"),
        (json!({"layer": "Multi", "path": at("bad.tif"), "dataType": "UInt8", "noData": -1}), "does not fit UInt8"),
        (json!({"layer": "Multi", "path": at("bad.tif"), "dataType": "UInt8", "noData": 256}), "does not fit UInt8"),
        (json!({"layer": "Multi", "path": at("bad.tif"), "dataType": "UInt8", "noData": 1.5}), "does not fit UInt8"),
        (json!({"layer": "Multi", "path": at("bad.tif"), "dataType": "Int16", "noData": 40_000}), "does not fit Int16"),
        (json!({"layer": "Multi", "path": at("bad.tif"), "dataType": "Float32", "noData": 1e300}), "does not fit Float32"),
        (json!({"layer": "Multi", "path": at("bad.tif"), "dataType": "UInt8", "noData": "nope"}), "must be a finite number"),
    ] {
        let e = s.run("share.exportRaster", &bad).unwrap_err();
        assert!(e.contains(expect), "{bad}: {e}");
    }
    assert!(!dir.join("bad.tif").exists());

    // 7. Browser download (`geotiff_bytes`) respects dataType and emits the loss notice.
    let mark = s.notice_mark();
    let (_, bytes) =
        rustgis_engine::cmd::raster::geotiff_bytes(&mut s, &json!({"layer": "Multi", "band": "all", "dataType": "Int16"})).unwrap();
    let dl = geotiff::read(std::io::Cursor::new(bytes), "dl").unwrap();
    assert_eq!((dl.data_type.as_str(), dl.band_count()), ("Int16", 2));
    assert!(s.notices_since(mark).iter().any(|n| n.loss() == Some(LossCode::ChangedRounded)), "{:?}", s.notices_since(mark));

    std::fs::remove_dir_all(&dir).ok();
}

/// `layer.addUrl` with `"bytes"` asks for that range of a GRIB file only and reads it as the file
/// (#2428): the second of two records, by its name or by `"format"`. A server that ignores the
/// range, an answer shorter than the range, and a range of another format are refused.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_grib_files_byte_range_is_added_as_the_file() {
    let mut file = grib1_message(1, 2);
    file.extend(grib1_message(3, 4));
    assert_eq!(file.len(), 176);
    let (base, sent) = serve_ranges(file.clone());
    let mut s = new_session(Project::default());
    for p in [
        json!({"url": format!("{base}/run/PREC.grb"), "bytes": [88, 175]}),
        json!({"url": format!("{base}/record?id=2"), "bytes": [88, 175], "format": "grib"}),
    ] {
        let r = s.run("layer.addUrl", &p).unwrap();
        let layer = s.map().layer(r["layer"].as_u64().unwrap() as u32).unwrap();
        let raster = layer.raster.as_ref().unwrap().preview_ok("test fixture").unwrap();
        assert_eq!(raster.bands[0].data, vec![3.0, 4.0], "{p}");
    }
    assert_eq!(sent.load(std::sync::atomic::Ordering::Relaxed), 176, "the range alone, twice");
    // A range past the file's end: the 88 octets there aren't the 100 asked for.
    let e = s.run("layer.addUrl", &json!({"url": format!("{base}/PREC.grb"), "bytes": [88, 187]})).unwrap_err();
    assert!(e.contains("answered 88 octets of the 100 asked for"), "{e}");
    // A server that answers the whole file to a range.
    let (whole, _) = serve_file(file.clone(), false);
    let e = s.run("layer.addUrl", &json!({"url": format!("{whole}/PREC.grb"), "bytes": [88, 175]})).unwrap_err();
    assert!(e.contains(rustgis_engine::render::rustgis_tiles::cache::NO_RANGES), "{e}");
    // From octet 0, refused once its answer is longer than the range, and said so.
    let e = s.run("layer.addUrl", &json!({"url": format!("{whole}/PREC.grb"), "bytes": [0, 87]})).unwrap_err();
    assert!(e.contains("more than the range asked for") && e.contains(rustgis_engine::render::rustgis_tiles::cache::NO_RANGES), "{e}");
    // A server answering other octets of the same length (the first record, `Content-Range:
    // bytes 0-87/176`) for the second record asked for: refused, never read as it.
    let first = file[..88].to_vec();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let wrong = format!("http://{}", listener.local_addr().unwrap());
    std::thread::Builder::new()
        .spawn(move || {
            use std::io::{Read, Write};
            for mut c in listener.incoming().flatten() {
                let _ = c.read(&mut [0u8; 4096]);
                let head =
                    "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-87/176\r\nContent-Length: 88\r\nConnection: close\r\n\r\n";
                let _ = c.write_all(head.as_bytes()).and_then(|()| c.write_all(&first));
            }
        })
        .unwrap();
    let e = s.run("layer.addUrl", &json!({"url": format!("{wrong}/PREC.grb"), "bytes": [88, 175]})).unwrap_err();
    assert!(e.contains("the server answered octets 0-87, not the 88-175 asked for"), "{e}");
    // Without a range, "format" is left as it was before ranges: not refused.
    let text = br#"{"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {}, "geometry": {"type": "Point", "coordinates": [1, 2]}}]}"#;
    let (plain, _) = serve_ranges(text.to_vec());
    s.run("layer.addUrl", &json!({"url": format!("{plain}/points.geojson"), "format": "geojson"})).unwrap();
    // A range that isn't a GRIB message is refused, whatever its octets read as.
    let text = br#"{"type": "FeatureCollection", "features": []}"#.to_vec();
    let last = text.len() as u64 - 1;
    let (other, _) = serve_ranges(text);
    let e = s.run("layer.addUrl", &json!({"url": format!("{other}/record"), "bytes": [0, last], "format": "grib"})).unwrap_err();
    assert!(e.contains("the range doesn't start a GRIB message"), "{e}");
    // Asked wrongly, or of another format: refused before anything is fetched.
    let grb = format!("{base}/PREC.grb");
    for (p, said) in [
        (json!({"url": format!("{base}/a.tif"), "bytes": [0, 9]}), "a range of another format isn't a file"),
        (json!({"url": format!("{base}/a.tif"), "bytes": [0, 9], "format": "grib"}), "the address names a.tif"),
        (json!({"url": grb, "bytes": [9, 0]}), "comes after the last"),
        (json!({"url": grb, "bytes": [0, 64 << 20]}), "more than a range may have (64 MiB)"),
        (json!({"url": grb, "bytes": [0, u64::MAX]}), "more than a range may have (64 MiB)"),
        (json!({"url": grb, "bytes": "0-9"}), "two octet offsets"),
        (json!({"url": grb, "bytes": [0, 9], "format": "tiff"}), "the one format a byte range is read as"),
        (json!({"url": grb, "format": "grib"}), "\"format\" goes with \"bytes\""),
        (json!({"url": grb, "bytes": [0, 9], "as": "scan"}), "doesn't go with \"as\""),
    ] {
        let before = sent.load(std::sync::atomic::Ordering::Relaxed);
        let e = s.run("layer.addUrl", &p).unwrap_err();
        assert!(e.contains(said), "{p}: {e}");
        assert_eq!(sent.load(std::sync::atomic::Ordering::Relaxed), before, "{p}");
    }
}

/// A GRIB1 message of a 200 × 200 grid of 0.5° cells from 60° N, 10° E, north to south, with a
/// bitmap that masks every seventh point (5,000 octets of bits, more than the 4,096 read first):
/// the `k`th value kept is `k % 251`, 8 bits each.
#[cfg(not(target_arch = "wasm32"))]
fn grib1_masked_message() -> Vec<u8> {
    let points = 200 * 200;
    let kept = (0..points).filter(|k| k % 7 != 0).count();
    let mut body = vec![0, 0, 28, 2, 7, 96, 255, 0xc0, 11, 105, 0, 2, 26, 11, 18, 6, 0, 1, 0, 0, 0, 0, 0, 0, 21, 0, 0, 0];
    // Grid description: 200 × 200, 60° N 10° E to 39.5° S 109.5° E, 0.5°.
    body.extend([0, 0, 32, 0, 255, 0, 0, 200, 0, 200, 0, 0xea, 0x60, 0, 0x27, 0x10, 0x80, 0x80, 0x9a, 0x4c, 0x01, 0xab, 0xbc]);
    body.extend([0x01, 0xf4, 0x01, 0xf4, 0, 0, 0, 0, 0]);
    // Bitmap: 6 octets, then the bits (5,000 octets, an even section).
    body.extend([0, 0x13, 0x8e, 0, 0, 0]);
    body.extend((0..points / 8).map(|o| (0..8).fold(0u8, |b, i| (b << 1) | u8::from((8 * o + i) % 7 != 0))));
    // Binary data: 11 octets, then a value an octet (and one of padding when odd).
    let size = 11 + kept + (11 + kept) % 2;
    // Its flags (none) and unused bits: those of the padding octet, when there is one.
    let unused = 8 * ((11 + kept) % 2) as u8;
    body.extend([(size >> 16) as u8, (size >> 8) as u8, size as u8, unused, 0, 0, 0, 0, 0, 0, 8]);
    body.extend((0..kept).map(|k| (k % 251) as u8));
    body.resize(body.len() + (11 + kept) % 2, 0);
    let len = 8 + body.len() + 4;
    let mut m = b"GRIB".to_vec();
    m.extend([(len >> 16) as u8, (len >> 8) as u8, len as u8, 1]);
    m.extend(body);
    m.extend(b"7777");
    m
}

/// A record with a bitmap, its headers longer than the first read (#3055): the rest of its headers
/// and the bitmap are read on, then the box's rows alone, the same cells as the whole record cut.
/// Cancel between two reads asks for nothing more.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn the_rows_of_a_grib_record_with_a_bitmap_are_read_alone() {
    use rustgis_data::raster::grib;
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
    let file = grib1_masked_message();
    let last = file.len() as u64 - 1;
    let (base, sent) = serve_ranges(file.clone());
    let mut s = new_session(Project::default());
    let url = format!("{base}/run/PREC.grb");
    let bbox = [100.6, -30.2, 105.2, -25.6];
    let mark = s.notice_mark();
    let p = json!({"url": url, "bytes": [0, last], "bbox": bbox, "name": "Masked"});
    let r = s.run("layer.addUrl", &p).unwrap();
    let got =
        s.map().layer(r["layer"].as_u64().unwrap() as u32).unwrap().raster.as_ref().unwrap().preview_ok("test fixture").cloned().unwrap();
    let want = grib::cut(grib::read_bytes(&file, "t").unwrap(), bbox).unwrap();
    assert_eq!((got.width, got.height, got.transform), (want.width, want.height, want.transform));
    assert_eq!((got.width, got.height), (10, 10));
    let same = |a: &f32, b: &f32| a.to_bits() == b.to_bits();
    assert!(got.bands[0].data.iter().zip(&want.bands[0].data).all(|(a, b)| same(a, b)), "{:?}", got.bands[0].data);
    assert!(got.bands[0].data.iter().any(|v| v.is_nan()) && got.bands[0].data.iter().any(|v| !v.is_nan()));
    // The first 4,096 octets; the rest of the bitmap and 4,096 past it; ten rows of 200 points, a
    // seventh of them masked: 1,715 octets, or fewer where the read on holds some.
    let read = sent.load(Relaxed);
    assert!(read <= 8 + 28 + 32 + 5006 + 4096 + 1715 && read < file.len() / 3, "{read} of {}", file.len());
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(said.iter().any(|n| n.starts_with("Masked: read 10 of 200 rows (")), "{said:?}");
    assert!(!said.iter().any(|n| n.contains("whole record")), "{said:?}");
    // A record that can't be read by rows once its headers are read on (here, a constant field):
    // only the octets those reads don't hold are downloaded, never the record twice.
    let mut constant = file.clone();
    constant[8 + 28 + 32 + 5006 + 10] = 0;
    let (base, sent) = serve_ranges(constant.clone());
    let mark = s.notice_mark();
    let p = json!({"url": format!("{base}/PREC.grb"), "bytes": [0, last], "bbox": bbox, "name": "Constant"});
    s.run("layer.addUrl", &p).unwrap();
    assert_eq!(sent.load(Relaxed), constant.len());
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    let whole = "Constant: a constant field has no rows to read: the whole record was downloaded (40 kB) and cut to the box";
    assert!(said.contains(&whole.to_string()), "{said:?}");
    // Cancel while the first read is answered: the headers aren't read on.
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let held = format!("http://{}/PREC.grb", listener.local_addr().unwrap());
    let (answered, cancel, body) = (std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)), stop.clone(), file.clone());
    let count = answered.clone();
    std::thread::Builder::new()
        .spawn(move || {
            use std::io::{Read, Write};
            for mut c in listener.incoming().flatten() {
                let mut buf = [0u8; 4096];
                let n = c.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
                let Some((a, b)) = req.lines().find_map(|l| l.strip_prefix("range: bytes=")).and_then(|r| r.trim().split_once('-')) else {
                    continue;
                };
                let (a, b): (usize, usize) = (a.parse().unwrap(), b.parse().unwrap());
                // The app's Cancel, while this answer is on its way.
                cancel.store(true, Relaxed);
                count.fetch_add(b - a + 1, Relaxed);
                let head = format!(
                    "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {a}-{b}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len(),
                    b - a + 1
                );
                let _ = c.write_all(head.as_bytes()).and_then(|()| c.write_all(&body[a..=b]));
            }
        })
        .unwrap();
    let p = json!({"url": held, "bytes": [0, last], "bbox": bbox});
    let window = rustgis_engine::cmd::layer::window_asked_in(&s, &p, None).unwrap();
    let e = rustgis_engine::cmd::layer::read_cog_window_until(&window, &stop).err().unwrap();
    assert!(e.contains(rustgis_engine::render::rustgis_tiles::cog::STOPPED), "{e}");
    assert_eq!(answered.load(Relaxed), 4096, "the first read alone");
}

/// A Parquet table by its web address is read by range: its footer, then only the chunks of the
/// columns "fields" names, so a large column left out is never fetched; without "fields", every
/// column (#3539).
#[test]
fn a_parquet_table_by_address_fetches_only_the_columns_named() {
    use rustgis_data::{Dataset, Feature, Field, FieldType, GeometryType, Value as Cell};
    let fields = vec![Field::new("a", FieldType::Integer), Field::new("big", FieldType::Text)];
    let mut ds = Dataset::new("t", GeometryType::None, fields);
    let mut seed = 7u64;
    for i in 1..=40_000u64 {
        // Text that doesn't compress, so the column left out is most of the file.
        let big: String = (0..64)
            .map(|_| {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
                char::from(b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"[(seed >> 58) as usize])
            })
            .collect();
        ds.features.push_row(Feature::new(i, None, vec![Cell::Int(i as i64), Cell::Text(big)]));
    }
    let file = rustgis_data::source::parquet::write(&ds).unwrap();
    let size = file.len();
    let (base, sent) = serve_ranges(file);
    let mut s = new_session(Project::default());
    s.run("layer.addUrl", &json!({"url": format!("{base}/chosen.parquet"), "fields": ["a"]})).unwrap();
    let fetched = sent.load(std::sync::atomic::Ordering::Relaxed);
    assert!(fetched < size / 3, "{fetched} of {size} bytes fetched");
    let t = s.project.tables.iter().find(|t| t.name == "chosen").expect("a table");
    let names: Vec<&str> = t.fields.iter().map(|f| f.name.as_str()).collect();
    assert_eq!((names, t.features.len()), (vec!["a"], 40_000));
    s.run("layer.addUrl", &json!({"url": format!("{base}/all.parquet")})).unwrap();
    let t = s.project.tables.iter().find(|t| t.name == "all").expect("a table");
    assert_eq!((t.fields.len(), t.features.len()), (2, 40_000));
    assert!(s.map().layers.is_empty());
}

/// A GeoParquet layer by its web address, read in place, is refused with "fields" rather than read
/// with every column; text sent to layer.addDataText says it ignores "fields" (#3539).
#[test]
fn fields_on_a_remote_geoparquet_is_refused_and_text_says_it_ignores_it() {
    use rustgis_data::{Dataset, Feature, Field, FieldType, Geometry, GeometryType, Value as Cell};
    let mut points =
        Dataset::new("pts", GeometryType::Point, vec![Field::new("n", FieldType::Integer), Field::new("m", FieldType::Integer)]);
    points.features.push_row(Feature::new(1, Some(Geometry::Point(rustgis_geom::Coord::new(1.0, 2.0))), vec![Cell::Int(7), Cell::Int(8)]));
    let (base, _) = serve_ranges(rustgis_data::source::parquet::write(&points).unwrap());
    let mut s = new_session(Project::default());
    let e = s.run("layer.addUrl", &json!({"url": format!("{base}/pts.parquet"), "fields": ["n"]})).unwrap_err();
    assert!(e.contains("\"fields\" reads chosen columns of a Parquet file with no geometry column only"), "{e}");
    assert!(s.map().layers.is_empty());
    let mark = s.notice_mark();
    s.run("layer.addDataText", &json!({"fileName": "t.csv", "text": "a,b\n1,2\n", "fields": ["a"]})).unwrap();
    let said: Vec<&str> = s.notices_since(mark).iter().map(|n| n.text.as_str()).filter(|t| t.contains("ignores 'fields'")).collect();
    assert_eq!(said.len(), 1, "{said:?}");
}

/// A GeoParquet layer read in place whose file has since lost its geometry column isn't reopened as
/// rows without places: it says so, and how to add the file now (#3539).
#[test]
fn a_linked_geoparquet_that_lost_its_geometry_is_not_reopened() {
    use rustgis_data::{Dataset, Feature, Field, FieldType, Geometry, GeometryType, Value as Cell};
    let mut points = Dataset::new("pts", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
    points.features.push_row(Feature::new(1, Some(Geometry::Point(rustgis_geom::Coord::new(1.0, 2.0))), vec![Cell::Int(7)]));
    let dir = std::env::temp_dir().join(format!("rustgis-parquet-lost-geometry-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("pts.parquet");
    std::fs::write(&path, rustgis_data::source::parquet::write(&points).unwrap()).unwrap();
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": path, "stream": true})).unwrap();
    let mut saved = s.map().layers.iter().find(|l| l.is_streamed()).expect("a linked layer").source.clone().unwrap();
    let mut table = Dataset::new("pts", GeometryType::None, vec![Field::new("n", FieldType::Integer)]);
    table.features.push_row(Feature::new(1, None, vec![Cell::Int(7)]));
    std::fs::write(&path, rustgis_data::source::parquet::write(&table).unwrap()).unwrap();
    let e = saved.open().unwrap_err();
    assert!(e.contains("no geometry column any more") && e.contains("Add Data"), "{e}");
    // By its web address, from a server without byte ranges: not opened either, saying why.
    let (base, _) = serve_file(std::fs::read(&path).unwrap(), false);
    let mut linked: rustgis_map::source::SourceLayer = serde_json::from_value(json!({"path": format!("{base}/pts.parquet")})).unwrap();
    let _ = linked.open();
    assert!(linked.wait_open(std::time::Duration::from_secs(10)).is_err());
    let e = linked.error.clone().unwrap_or_default();
    assert!(!linked.is_open() && e.contains("no geometry column"), "{e}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn multiband_rasters_choose_and_report_rgb_when_the_overview_lands() {
    use rustgis_data::loss::LossCode;
    use rustgis_data::raster::cog::{Example, example_with};
    use rustgis_map::raster::RasterRenderer;
    let (base, _) = serve_ranges(example_with(&Example { size: 64, tile: 16, bands: 4, ..Example::default() }));
    let mut s = new_session(Project::default());
    s.in_place_wait = false;
    s.run("layer.addUrl", &json!({"url": format!("{base}/scene.tif"), "name": "Cloud"})).unwrap();
    draw_until(&mut s, |s| s.map().layer_by_name("Cloud").unwrap().raster.as_ref().unwrap().data.is_some());
    let raster = s.map().layer_by_name("Cloud").unwrap().raster.as_ref().unwrap();
    assert_eq!(raster.style.renderer, RasterRenderer::Rgb { red: 0, green: 1, blue: 2 });
    s.notice_landed_rasters();
    let notes: Vec<_> = s.notices.iter().filter(|n| n.loss() == Some(LossCode::AssumedBandColours)).collect();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].loss(), Some(LossCode::AssumedBandColours));
}

#[test]
fn multiband_rasters_keep_an_explicit_address_mapping() {
    use rustgis_data::raster::cog::{Example, example_with};
    use rustgis_map::raster::RasterRenderer;
    let (base, _) = serve_ranges(example_with(&Example { size: 64, tile: 16, bands: 3, wavelengths: true, ..Example::default() }));
    let mut s = new_session(Project::default());
    s.run("layer.addUrl", &json!({"url": format!("{base}/scene.tif#bands=1,2,3"), "name": "Explicit"})).unwrap();
    s.run("layer.addUrl", &json!({"url": format!("{base}/scene.tif"), "name": "Automatic"})).unwrap();
    let renderer = |name| s.map().layer_by_name(name).unwrap().raster.as_ref().unwrap().style.renderer.clone();
    assert_eq!(renderer("Explicit"), RasterRenderer::Rgb { red: 0, green: 1, blue: 2 });
    assert_eq!(renderer("Automatic"), RasterRenderer::Rgb { red: 2, green: 1, blue: 0 });
}

#[test]
fn multiband_rasters_use_custom_rgb_defaults() {
    use base64::Engine;
    use rustgis_data::raster::cog::{Example, example_with};
    use rustgis_map::raster::{RasterRenderer, Stretch};
    let bytes = example_with(&Example { size: 64, tile: 16, bands: 4, ..Example::default() });
    let mut s = new_session(Project::default());
    s.run("raster.setDefaultStyle", &json!({"stretch":"minmax", "resampling":"bilinear"})).unwrap();
    let expected = (Stretch::MinMax, rustgis_map::raster::Resampling::Bilinear);
    let data = base64::engine::general_purpose::STANDARD.encode(&bytes);
    s.run("layer.addDataBytes", &json!({"fileName":"Local.tif", "data":data})).unwrap();
    let style = |s: &Session, name| s.map().layer_by_name(name).unwrap().raster.as_ref().unwrap().style.clone();
    let local = style(&s, "Local");
    assert!(matches!(local.renderer, RasterRenderer::Rgb { .. }));
    assert_eq!((local.stretch, local.resampling), expected, "RGB selection respects the user's defaults");

    let (base, _) = serve_ranges(bytes);
    s.in_place_wait = false;
    let added = s.run("layer.addUrl", &json!({"url":format!("{base}/scene.tif"), "name":"Pending"})).unwrap();
    assert_eq!(added["reading"], true);
    let mut reopened = new_session(Project::default());
    reopened.run("project.openText", &json!({"text":serde_json::to_string(&s.project).unwrap()})).unwrap();
    let pending = style(&reopened, "Pending");
    assert!(matches!(pending.renderer, RasterRenderer::Rgb { .. }));
    assert_eq!((pending.stretch, pending.resampling), expected, "the pending RGB default survives reopening");
}

#[test]
fn cog_window_saves_and_reopens_all_rgb_bands() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    use rustgis_map::RasterRenderer;
    let gt = GeoTransform { origin_x: 10.0, origin_y: 46.0, pixel_width: 0.125, pixel_height: -0.125 };
    let bands = [10.25, 20.5, 30.75, 40.0].map(|v| vec![v; 64]).to_vec();
    let raster = Raster::new("scene", 8, 8, bands, gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    let (base, _) = serve_ranges(geotiff::write_all(&raster).unwrap());
    let mut s = new_session(Project::default());
    let added = s.run("layer.addUrl", &json!({"url":format!("{base}/scene.tif"), "bbox":[10.0,45.5,10.5,46.0], "name":"Window"})).unwrap();
    assert_eq!(added["rgb"], json!([1, 2, 3]));
    let mut reopened = new_session(Project::default());
    reopened.run("project.openText", &json!({"text":serde_json::to_string(&s.project).unwrap()})).unwrap();
    let layer = reopened.map().layer_by_name("Window").unwrap().raster.as_ref().unwrap();
    let read = layer.preview_ok("test fixture").unwrap();
    assert_eq!(read.band_count(), 4, "the saved RGB window contains all the samples");
    assert_eq!(layer.style.renderer, RasterRenderer::Rgb { red: 0, green: 1, blue: 2 });
    assert_eq!((0..4).map(|b| read.value(b, 0, 0)).collect::<Vec<_>>(), [Some(10.25), Some(20.5), Some(30.75), Some(40.0)]);
}

#[test]
fn pending_single_band_cog_uses_session_defaults() {
    use rustgis_data::raster::cog::{Example, example_with};
    use rustgis_map::{Ramp, RasterRenderer, Resampling, Stretch};
    let (base, _) = serve_ranges(example_with(&Example { size: 64, tile: 16, ..Example::default() }));
    let mut s = new_session(Project::default());
    s.in_place_wait = false;
    s.run("raster.setDefaultStyle", &json!({"stretch":"minmax", "resampling":"bilinear", "ramp":"Viridis", "invert":true})).unwrap();
    let added = s.run("layer.addUrl", &json!({"url":format!("{base}/scene.tif"), "name":"Pending DEM"})).unwrap();
    assert_eq!(added["reading"], true);
    let mut reopened = new_session(Project::default());
    reopened.run("project.openText", &json!({"text":serde_json::to_string(&s.project).unwrap()})).unwrap();
    let style = &reopened.map().layer_by_name("Pending DEM").unwrap().raster.as_ref().unwrap().style;
    assert_eq!((style.stretch, style.resampling), (Stretch::MinMax, Resampling::Bilinear), "single-band COG retains session defaults");
    assert_eq!(style.renderer, RasterRenderer::Stretch { band: 0, ramp: Ramp::Viridis, invert: true, stops: None });
}

#[test]
fn multiband_rasters_count_assumptions_once_per_pass() {
    use rustgis_data::loss::LossCode;
    use rustgis_data::raster::cog::{Example, example_with};
    let (base, _) = serve_ranges(example_with(&Example { size: 64, tile: 16, bands: 4, ..Example::default() }));
    let mut s = new_session(Project::default());
    s.in_place_wait = false;
    for name in ["First", "Second"] {
        s.run("layer.addUrl", &json!({"url": format!("{base}/{name}.tif"), "name": name})).unwrap();
    }
    let text = serde_json::to_string(&s.project).unwrap();
    let mut reopened = new_session(Project::default());
    reopened.run("project.openText", &json!({"text": text})).unwrap();
    reopened.notice_landed_rasters();
    let notes: Vec<_> = reopened.notices.iter().filter(|n| n.loss() == Some(LossCode::AssumedBandColours)).collect();
    assert_eq!(notes.len(), 1, "one RGB assumption notice for both layers");
    assert!(notes[0].text.contains("2 raster layer(s)"));
    assert!(notes[0].translated(|template, _| template.into()).is_some_and(|text| text.contains("{n}")));
}

#[test]
fn cog_tile_band_metadata_losses_are_counted() {
    use rustgis_data::raster::cog::{Example, example_with};
    for wavelengths in [false, true] {
        let (base, _) = serve_ranges(example_with(&Example { size: 64, tile: 16, bands: 3, wavelengths, ..Example::default() }));
        let mut s = new_session(Project::default());
        for name in ["Cube A", "Cube B"] {
            s.run("layer.addUrl", &json!({"url":format!("{base}/{}.tif", name.replace(' ', "-")), "name":name, "cube":true})).unwrap();
        }
        // Revisit two known headers in one pass without waiting on the network.
        s.map_mut().tiles.iter_mut().for_each(|tile| tile.headers_said.clear());
        let mark = s.notice_mark();
        s.notice_landed_rasters();
        let notes: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.contains("drawn in place without its band names")).collect();
        assert_eq!(notes.len(), usize::from(wavelengths), "one metadata notice for both tile layers");
        if wavelengths {
            assert!(notes[0].text.starts_with("2 rasters") && notes[0].text.contains("Cube A") && notes[0].text.contains("Cube B"));
            assert_eq!(notes[0].loss().map(|code| code.spec().id), Some("dropped.tile-band-metadata"));
        }
    }
}
