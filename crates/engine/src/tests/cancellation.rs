//! The first-check test and boundary sweep share fixtures, lists and desktop completion paths.
use super::*;
use rustgis_analysis::control::Control;

/// Runs the sample commands under first-check cancellation or successive injected cancellations.
/// Sharded across `shards` parallel test cases (`shard` in `0..shards`) so `cargo-nextest` can
/// run the command sweeps across all CPU cores while still asserting full list completeness.
pub(super) fn long_commands(boundaries: bool, shard: usize, shards: usize) {
    assert!(shard < shards);
    // Removed however the test ends.
    struct Dir(std::path::PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let dir = Dir(std::env::temp_dir().join(format!("rustgis-cancel-{boundaries}-{shard}-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&dir.0);
    std::fs::create_dir_all(&dir.0).unwrap();
    // Where ArcGIS packages unpack, beside `dir` rather than in it (see `exercise`).
    let packages = Dir(dir.0.with_file_name(format!("rustgis-cancel-packages-{boundaries}-{shard}-{}", std::process::id())));
    let out = |f: &str| dir.0.join(f).display().to_string();
    // Every shard must reach `run_case` in the exact same order so `idx % shards` partitions the
    // cases cleanly without overlap or gaps; shard-gated special blocks must never call `run_case`
    // or `read`.
    let case = std::cell::Cell::new(0usize);
    let run_case = |fixture: &Session, command: &str, p: &Value, kind: Kind| {
        let idx = case.get();
        case.set(idx + 1);
        if idx % shards == shard {
            exercise(fixture, command, p, kind, &dir.0, boundaries);
        }
    };
    // The reads made ahead that run here, checked at the end against every one there is
    // (declared reads and table edits).
    let covered = std::cell::RefCell::new(std::collections::BTreeSet::new());
    let read = |fixture: &Session, command: &'static str, p: &Value| {
        covered.borrow_mut().insert(command);
        run_case(fixture, command, p, Kind::Read);
    };
    let mut s = world();
    if boundaries {
        // A few sample rows and simple shapes exercise the same commands without a world-sized
        // overlay on every retry. Fields, names and renderers remain those of the sample.
        for layer in &mut s.map_mut().layers {
            layer.dataset.features.truncate_rows(4);
            layer.dataset.features.edit_rows(|rows| {
                for (i, feature) in rows.iter_mut().enumerate() {
                    use rustgis_data::{Coord, Geometry};
                    let x = 10.0 + i as f64 * 0.01;
                    let a = Coord::new(x, 45.0);
                    let b = Coord::new(x + 0.02, 45.03);
                    feature.geometry = feature.geometry.as_ref().map(|g| match g {
                        Geometry::Point(_) => Geometry::Point(Coord::new(x, 45.005 + i as f64 * 0.005)),
                        Geometry::Line(_) => Geometry::Line(vec![vec![a, b]]),
                        _ => Geometry::Polygon(vec![vec![vec![a, Coord::new(b.x, a.y), b, Coord::new(a.x, b.y), a]]]),
                    });
                }
            });
            layer.touch_geometry();
        }
    }
    let data = if boundaries { tiny_raster(false) } else { dem_b64() };
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": data})).unwrap();
    let dem = s.map().layers.iter().find(|l| l.is_raster()).unwrap().name.clone();
    // What some of them read: a later DEM, a slope, training squares, an imagery workspace, a
    // two-class scene with its training polygons, and a layout.
    s.run("raster.function", &json!({"layer": dem, "function": "bandMath", "expression": "b1 + 10", "name": "dem_later"})).unwrap();
    s.run("raster.function", &json!({"layer": dem, "function": "slope", "name": "dem_slope"})).unwrap();
    s.run("layer.template", &json!({"template": "polygons", "name": "Squares"})).unwrap();
    for (name, x) in [("low", 10.002), ("high", 10.018)] {
        let square = [[x, 45.016], [x + 0.008, 45.016], [x + 0.008, 45.024], [x, 45.024], [x, 45.016]];
        let geometry = json!({"type": "Polygon", "coordinates": [square]});
        s.run("edit.addFeature", &json!({"layer": "Squares", "geometry": geometry, "attributes": {"name": name}})).unwrap();
    }
    s.run("imagery.workspace", &json!({"kind": "ortho", "name": "Valley", "images": [dem, "dem_later"]})).unwrap();
    s.run("imagery.workspaceOptions", &json!({"name": "Valley", "cellSize": 0.002})).unwrap();
    s.run("layer.addDataBytes", &json!({"fileName": "scene.tif", "data": if boundaries { tiny_raster(true) } else { two_class_b64() }}))
        .unwrap();
    let training = json!({"type": "FeatureCollection", "features": [
        {"type": "Feature", "properties": {"class": "water"}, "geometry": {"type": "Polygon", "coordinates": [[[10.002, 45.002], [10.015, 45.002], [10.015, 45.035], [10.002, 45.035], [10.002, 45.002]]]}},
        {"type": "Feature", "properties": {"class": "field"}, "geometry": {"type": "Polygon", "coordinates": [[[10.025, 45.002], [10.038, 45.002], [10.038, 45.035], [10.025, 45.035], [10.025, 45.002]]]}}]});
    s.run("layer.addDataText", &json!({"fileName": "training.geojson", "text": training.to_string()})).unwrap();
    s.run("layout.new", &json!({"page": "a4", "orientation": "landscape", "template": "blank"})).unwrap();
    s.run("layout.addFrame", &json!({"x": 20, "y": 20, "w": 150, "h": 150})).unwrap();
    // A sorted table and a chart read their layer's rows as the page is drawn (#3493).
    s.run("layout.addElement", &json!({"kind": "table", "layer": "Cities", "sort": "pop_max"})).unwrap();
    s.run("layout.addElement", &json!({"kind": "chart", "layer": "Cities", "field": "pop_max"})).unwrap();
    // A layer read from a Shapefile, edited, to publish.
    s.run("share.exportLayer", &json!({"layer": "Cities", "path": out("towns.shp")})).unwrap();
    s.run("layer.addData", &json!({"path": out("towns.shp"), "name": "towns"})).unwrap();
    s.run("edit.setValue", &json!({"layer": "towns", "row": 0, "field": "name", "value": "Renamed"})).unwrap();
    // And one copied from a GeoParquet.
    s.run("share.exportLayer", &json!({"layer": "Cities", "path": out("towns.parquet")})).unwrap();
    s.run("layer.addData", &json!({"path": out("towns.parquet"), "name": "parquet towns", "stream": false})).unwrap();
    s.run("edit.setValue", &json!({"layer": "parquet towns", "row": 0, "field": "name", "value": "Renamed"})).unwrap();

    let rasters = [
        ("analysis.viewshed", json!({"layer": dem, "lon": 10.0055, "lat": 45.0395, "height": 2})),
        ("analysis.interpolate", json!({"layer": "Cities", "field": "pop_max", "cellSize": if boundaries { 0.01 } else { 1.0 }})),
        (
            "analysis.suitability",
            json!({"criteria": [
                {"layer": dem, "ranges": [[0, 250, 1], [250, 1000, 10]], "weight": 2},
                {"layer": "dem_slope", "ranges": [[0, 5, 10], [5, 90, 1]], "weight": 1}]}),
        ),
        ("raster.function", json!({"layer": dem, "function": "hillshade"})),
        ("raster.functionChain", json!({"layer": dem, "steps": [{"function": "slope"}, {"function": "threshold", "value": 10}]})),
        ("raster.classify", json!({"layer": dem, "classes": 3})),
        ("raster.classifySupervised", json!({"layer": dem, "training": "Squares", "classField": "name"})),
        ("raster.change", json!({"before": dem, "after": "dem_later", "method": "difference"})),
        ("raster.index", json!({"layer": dem, "index": "ndvi", "nir": 1, "red": 1})),
        ("raster.process", json!({"layer": dem, "operation": "resample", "factor": 4})),
        ("raster.process", json!({"layer": dem, "operation": "clip", "polygon": "Squares"})),
        ("imagery.mosaic", json!({"name": "Valley"})),
        ("raster.project", json!({"layer": dem, "crs": 32632, "cellSize": 200, "path": out("projected.tif")})),
        ("raster.project", json!({"layer": dem, "crs": 32632, "cellSize": 200, "extent": "Squares", "resampling": "mode"})),
        ("raster.rasterize", json!({"layer": "Squares", "field": "name", "cellSize": 0.0005, "path": out("burned.tif")})),
        ("raster.mosaic", json!({"inputs": ["dem_later", out("tile.tif"), dem], "path": out("mosaic.tif")})),
        ("raster.mosaic", json!({"inputs": ["dem_later", dem], "operator": "mean"})),
        ("stac.addMosaic", json!({"path": out("tiles.json")})),
        (
            "dl.classify",
            json!({"layer": "scene", "training": "training", "classField": "class", "bands": [1, 2], "epochs": if boundaries { 2 } else { 30 }, "model": "landcover"}),
        ),
        // Cancelled before the index is read: nothing reaches the network.
        ("embeddings.similarity", json!({"dataset": "alphaearth", "point": [10.01, 45.01], "bbox": [10.0, 45.0, 10.02, 45.02]})),
        ("embeddings.change", json!({"dataset": "alphaearth", "bbox": [10.0, 45.0, 10.02, 45.02]})),
        // Cancelled before a band's file is read: nothing reaches the network.
        (
            "stac.addBands",
            json!({"item": {"type": "Feature", "id": "scene", "bbox": [10.0, 45.0, 10.02, 45.02], "properties": {"datetime": "2024-06-01T00:00:00Z"},
                "assets": {
                    "red": {"href": "https://example.org/red.tif", "type": "image/tiff; application=geotiff; profile=cloud-optimized", "eo:bands": [{"common_name": "red"}]},
                    "green": {"href": "https://example.org/green.tif", "type": "image/tiff; application=geotiff; profile=cloud-optimized", "eo:bands": [{"common_name": "green"}]},
                    "blue": {"href": "https://example.org/blue.tif", "type": "image/tiff; application=geotiff; profile=cloud-optimized", "eo:bands": [{"common_name": "blue"}]}}},
                "bbox": [10.0, 45.0, 10.02, 45.02]}),
        ),
        // The same: an index reads two files and nothing reaches the network.
        (
            "stac.addIndex",
            json!({"item": {"type": "Feature", "id": "scene", "bbox": [10.0, 45.0, 10.02, 45.02], "properties": {"datetime": "2024-06-01T00:00:00Z"},
                "assets": {
                    "red": {"href": "https://example.org/red.tif", "type": "image/tiff; application=geotiff; profile=cloud-optimized", "eo:bands": [{"common_name": "red"}]},
                    "nir": {"href": "https://example.org/nir.tif", "type": "image/tiff; application=geotiff; profile=cloud-optimized", "eo:bands": [{"common_name": "nir"}]}}},
                "index": "ndvi", "bbox": [10.0, 45.0, 10.02, 45.02]}),
        ),
        // Cancelled before a tile is asked for: nothing reaches the network.
        (
            "raster.elevationFromTiles",
            json!({"bbox": [10.0, 45.0, 10.02, 45.02], "tiles": "https://example.org/{z}/{x}/{y}.png", "zoom": 12}),
        ),
    ];
    // A mosaic's input read from a file, and a file where it writes its own: Cancel keeps both.
    {
        use base64::Engine;
        std::fs::write(out("tile.tif"), base64::engine::general_purpose::STANDARD.decode(&data).unwrap()).unwrap();
        std::fs::write(out("mosaic.tif"), b"before").unwrap();
        // A list of that tile, which `stac.addMosaic` reads.
        let list =
            json!({"type": "FeatureCollection", "features": [{"type": "Feature", "id": "tile", "assets": {"data": {"href": "tile.tif"}}}]});
        std::fs::write(out("tiles.json"), list.to_string()).unwrap();
    }
    // Every command that runs in the background is here, and only those.
    /// Keeps the shared fixture list in step with the production registry.
    fn listed<'a>(l: &[(&'a str, Value)]) -> std::collections::BTreeSet<&'a str> {
        l.iter().map(|(c, _)| *c).collect()
    }
    let registered = crate::cmd::all()
        .into_iter()
        .filter_map(|spec| matches!(spec.off_the_window, crate::OffTheWindow::Raster { .. }).then_some(spec.id))
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        listed(&rasters),
        registered,
        "match the rasters list to the .raster(...) registry and give new commands a cancellable fixture"
    );
    for (command, p) in &rasters {
        // Embeddings and STAC bands read from the network beyond their first check. Keep the
        // first-check coverage, but never run their boundary sweep or retry against the network.
        if !boundaries
            || !(command.starts_with("embeddings.") || matches!(*command, "stac.addBands" | "stac.addIndex" | "raster.elevationFromTiles"))
        {
            run_case(&s, command, p, Kind::Raster);
        }
    }

    let stac = super::serve_stac_items(&["a", "b"]).0;
    let atlas = super::extract_session(session(&s), &super::serve_ranges(super::extract_fixture()).0);
    let exports = [
        ("data.convert", json!({"layer": "Cities", "format": "geojson", "path": out("converted.geojson")})),
        ("share.exportLayer", json!({"layer": "Cities", "path": out("cities.geojson")})),
        // CSV is written to its staged file as it goes, as are KML and GPX.
        ("share.exportLayer", json!({"layer": "Cities", "path": out("cities.csv")})),
        // GeoParquet 2.0 reorders the rows by location before writing them.
        ("share.exportLayer", json!({"layer": "Cities", "path": out("cities.parquet"), "geoparquet": "2.0"})),
        (
            "share.exportTable",
            json!({"table": "ranks", "path": out("ranks.csv"), "sort": [{"field": "score", "descending": true}], "limit": 1}),
        ),
        ("share.exportRaster", json!({"layer": dem, "path": out("dem.tif")})),
        // Every band in one file, from a raster of several bands that isn't a colour one.
        ("share.exportRaster", json!({"layer": "bands", "path": out("bands.tif"), "band": "all"})),
        ("share.exportMap", json!({"path": out("map.png"), "width": 64, "height": 48})),
        ("share.exportMap", json!({"path": out("map.pdf"), "width": 64, "height": 48})),
        ("map.exportOrbit", json!({"path": out("orbit.zip"), "frames": 3, "width": 64, "height": 64, "dpi": 48})),
        ("map.exportBlock", json!({"path": out("block.glb"), "texture": 256})),
        ("map.extractTiles", json!({"name":"Atlas","bounds":[0,0,12,45],"minZoom":1,"maxZoom":1,"path":out("east.pmtiles")})),
        ("animation.export", json!({"path": out("animation.zip"), "fps": 2, "width": 64, "height": 64})),
        ("layout.export", json!({"path": out("layout.pdf"), "dpi": 36})),
        ("report.export", json!({"path": out("report.pdf"), "dpi": 36})),
        ("source.publish", json!({"layer": "towns"})),
        ("source.publish", json!({"layer": "parquet towns"})),
        ("offline.package", json!({"path": out("crew.rgisfield")})),
        ("stac.download", json!({"items": [{"url": format!("{stac}/a.json")}, {"url": format!("{stac}/b.json")}], "folder": out("stac")})),
        ("project.save", json!({"path": out("saved.rgis")})),
        ("project.saveAs", json!({"path": out("saved-as.rgis")})),
        ("share.webMap", json!({"path": out("webmap.html")})),
        ("share.webLayer", json!({"layer": "Cities", "path": out("weblayer.zip")})),
        ("share.locator", json!({"layer": "Cities", "path": out("cities.rgisloc")})),
        ("share.geodataService", json!({"path": out("geodata.zip")})),
        ("share.webScene", json!({"path": out("scene.gltf")})),
        ("share.linkChart", json!({"path": out("links.html")})),
        ("share.saveWebMap", json!({})),
        ("share.replaceWebLayer", json!({})),
        ("share.saveWebScene", json!({})),
        ("share.saveWebLinkChart", json!({})),
        ("share.upload", json!({"path": out("upload-src.txt")})),
        ("share.export3d", json!({"layer": "Squares", "path": out("squares.obj")})),
        ("presentation.export", json!({"path": out("slides.pdf"), "dpi": 36})),
        ("time.export", json!({"path": out("steps.zip"), "width": 64, "height": 64})),
        ("imagery.hostedImagery", json!({"layer": dem, "maxZoom": 8, "path": out("tiles.zip")})),
        ("imagery.mesh", json!({"layer": dem, "path": out("mesh.obj")})),
        ("map.save", json!({"path": out("saved.rgismap")})),
        ("layer.save", json!({"layer": "Cities", "path": out("saved.rgislyr")})),
        ("project.package", json!({"path": out("saved.rgispkg")})),
        ("map.package", json!({"path": out("saved.rgismpk")})),
        ("gp.package", json!({"path": out("results.rgisgpk")})),
    ];
    // Background exports that aren't run here, and why.
    let exempt = [
        ("share.analyzeGeoLens", "swept at every check against a GeoLens stand-in in geolens_publish: it needs a logged-in connection"),
        (
            "share.publishGeoLens",
            "swept at every check against a GeoLens stand-in in geolens_publish: it needs a logged-in connection and a saved project",
        ),
        (
            "pg.exportLayer",
            "not swept here: it needs a PostGIS connection. postgis_export_layer_cancelled_at_each_check_creates_nothing_live (#[ignore]d, run by hand against a database with RUSTGIS_TEST_POSTGIS; CI has none) cancels it at each check in turn",
        ),
    ];
    for (command, why) in exempt {
        assert!(!listed(&exports).contains(command), "{command} is run here: take it out of the exemptions ({why})");
    }
    s.run("report.new", &json!({"layer": "Cities"})).unwrap();
    // A standalone table to export ranked and limited.
    s.run("layer.addDataText", &json!({"fileName": "ranks.csv", "text": "name,score\na,1\nb,3\n"})).unwrap();
    let registered = crate::cmd::all()
        .into_iter()
        .filter_map(|spec| matches!(spec.off_the_window, crate::OffTheWindow::Export { .. }).then_some(spec.id))
        .collect::<std::collections::BTreeSet<_>>();
    let known = listed(&exports).into_iter().chain(exempt.iter().map(|(c, _)| *c)).collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        known, registered,
        "match the exports list to the .export(...) registry. Add a fixture for each new export, or explain why it cannot run here"
    );
    // Reuse the same origin and generation on every retry (each package's own identity is new, and
    // `comparable` blanks it). The open area includes a real streamed layer to exercise
    // cancellation during its source traversal as well as the write.
    let mut field = session(&s);
    field.run("layer.addData", &json!({"path": out("towns.shp"), "name": "Streamed towns", "stream": true})).unwrap();
    field.run("offline.package", &json!({"path": out("seed.rgisfield"), "name": "Crew", "extent": [9, 44, 11, 46]})).unwrap();
    field.run("offline.open", &json!({"name": "Crew"})).unwrap();
    // The raster of several bands an every-band export writes, on a copy so the other exports
    // don't draw it.
    let mut bands = session(&s);
    bands.run("layer.addDataBytes", &json!({"fileName": "bands.tif", "data": tiny_bands()})).unwrap();
    // Two keyframes a second apart, three frames at 2 a second, on a copy as the others need none.
    let mut animated = session(&s);
    animated.run("animation.add", &Value::Null).unwrap();
    animated.run("animation.add", &json!({"seconds": 1})).unwrap();
    // Two slides, two time steps and a run to package, each on a copy as the others need none.
    let mut slides = session(&s);
    slides.run("presentation.new", &json!({"name": "Slides"})).unwrap();
    slides.run("presentation.mapPage", &json!({})).unwrap();
    slides.run("presentation.mapPage", &json!({})).unwrap();
    let mut timed = session(&s);
    timed.run("time.set", &json!({"dates": ["2001-01-01", "2001-02-01"], "date": "2001-01-01"})).unwrap();
    let mut ran = session(&s);
    ran.run("gp.run", &json!({"tool": "buffer", "params": {"input": "Squares", "distance": 10}})).unwrap();
    // Small fixture for Share As, Manage re-share, and Upload background exports (#2922).
    let mut shared = Session::new(Project::default());
    {
        use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as Cell};
        let mut cities = Dataset::new("Cities", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        cities.push(Some(Geometry::Point(Coord::new(10.0, 45.0))), vec![Cell::Text("Alpha".into())]);
        cities.push(Some(Geometry::Point(Coord::new(11.0, 46.0))), vec![Cell::Text("Beta".into())]);
        let mut zones = Dataset::new("Zones", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
        let ring = |x: f64, y: f64| {
            vec![vec![Coord::new(x, y), Coord::new(x + 0.5, y), Coord::new(x + 0.5, y + 0.5), Coord::new(x, y + 0.5), Coord::new(x, y)]]
        };
        zones.push(Some(Geometry::Polygon(vec![ring(10.0, 45.0)])), vec![Cell::Text("Alpha".into())]);
        zones.push(Some(Geometry::Polygon(vec![ring(11.0, 46.0)])), vec![Cell::Text("Beta".into())]);
        shared.map_mut().add_dataset(cities);
        shared.map_mut().add_dataset(zones);
        shared
            .run(
                "data.relate",
                &json!({"name": "CityZones", "origin": "Cities", "destination": "Zones", "originKey": "name", "destinationKey": "name"}),
            )
            .unwrap();
        let store_dir = dir.0.join("share-store");
        std::fs::create_dir_all(&store_dir).unwrap();
        std::fs::write(out("upload-src.txt"), b"hello upload").unwrap();
        shared.run("share.dataStore", &json!({"name": "Local", "path": store_dir})).unwrap();
        shared.run("share.webMap", &json!({"path": out("seed-webmap.html")})).unwrap();
        shared.run("share.webLayer", &json!({"layer": "Cities", "path": out("seed-weblayer.zip")})).unwrap();
        shared.run("share.webScene", &json!({"path": out("seed-scene.gltf")})).unwrap();
        shared.run("share.linkChart", &json!({"path": out("seed-links.html")})).unwrap();
    }
    for (command, p) in &exports {
        // A block's model needs a block on the DEM, which the other exports don't draw.
        let block = *command == "map.exportBlock";
        if block {
            s.run("map.terrain", &json!({"layer": dem, "block": {}})).unwrap();
        }
        let input = if *command == "map.extractTiles" {
            &atlas
        } else if *command == "offline.package" {
            &field
        } else if p["band"] == "all" {
            &bands
        } else if *command == "animation.export" {
            &animated
        } else if *command == "presentation.export" {
            &slides
        } else if *command == "time.export" {
            &timed
        } else if *command == "gp.package" {
            &ran
        } else if matches!(
            *command,
            "share.webMap"
                | "share.webLayer"
                | "share.locator"
                | "share.geodataService"
                | "share.webScene"
                | "share.linkChart"
                | "share.saveWebMap"
                | "share.replaceWebLayer"
                | "share.saveWebScene"
                | "share.saveWebLinkChart"
                | "share.upload"
        ) {
            &shared
        } else {
            &s
        };
        run_case(input, command, p, Kind::Export);
        if block {
            s.run("map.terrain", &json!({"off": true})).unwrap();
        }
    }

    // Exercise the source scan and each streamed writer with a small linked layer.
    let mut linked = session(&s);
    let path = out("linked.shp");
    linked.run("share.exportLayer", &json!({"layer": "Squares", "path": path})).unwrap();
    linked.run("layer.addData", &json!({"path": path, "name": "Linked squares", "stream": true})).unwrap();
    for file in ["streamed.shp", "streamed.kml", "streamed.kmz", "streamed.gpx"] {
        run_case(&linked, "share.exportLayer", &json!({"layer": "Linked squares", "path": out(file)}), Kind::Export);
    }

    // Opening a field package from home keeps the rows it gave on a read of its own
    // (`offline.keepRows`); each run starts with none kept.
    let seed = std::fs::read(out("seed.rgisfield")).unwrap();
    let unpacked = dir.0.join("field package");
    let (text, _) = crate::cmd::field::unpack_into(&seed, &unpacked).unwrap();
    let phone = Session::new(crate::cmd::field::project_in(&text, &unpacked).unwrap());
    read(&phone, "offline.keepRows", &json!({}));

    // Geotagged photos read EXIF and build thumbnails off the UI thread with progress and Cancel.
    let photo_dir = dir.0.join("photos");
    std::fs::create_dir_all(&photo_dir).unwrap();
    std::fs::write(photo_dir.join("a.jpg"), rustgis_data::photo::example(true, (45.01, "N"), (10.01, "E"))).unwrap();
    std::fs::write(photo_dir.join("b.jpg"), rustgis_data::photo::example(false, (45.02, "N"), (10.02, "E"))).unwrap();
    read(&s, "layer.addPhotos", &json!({"folder": photo_dir.display().to_string(), "name": "Trip Photos"}));

    // The Add Service dialog replays supplied metadata off the desktop frame too.
    let params = json!({"url":"https://maps.example.org/dataset","type":"ogcapi","text":"{\"collections\":[]}"});
    for command in ["service.layers", "service.add"] {
        // An add names its layer: a call without one is refused before any discovery starts.
        let mut params = params.clone();
        if command == "service.add" {
            params["layer"] = json!("map");
        }
        // Adding a service needs a real collection and remote features to succeed. An empty
        // listing is useful only for the original first-check cancellation test.
        if !boundaries || command == "service.layers" {
            read(&s, command, &params);
        }
    }
    // Shape fitting uses the same cancellable read queue, without modifying its source. Its
    // fixture is an editing session of its own, which the boundary sweep's sessions don't carry,
    // so it keeps first-check coverage.
    if !boundaries {
        covered.borrow_mut().insert("edit.previewShapeConversion");
    }
    if !boundaries && shard == 0 {
        let mut shapes = Session::new(Project::default());
        let id = shapes.map_mut().add_dataset(rustgis_data::Dataset::new("Conversion", rustgis_data::GeometryType::Polygon, vec![]));
        shapes.active_layer = Some(id);
        shapes.run("edit.enable", &json!({"on":true})).unwrap();
        shapes.run("edit.addBox", &json!({"box":{"center":[0,0],"width":100,"height":60,"angle":25}})).unwrap();
        let before = contents(&shapes.project);
        let control = Control::cancelled_once_started();
        let result = Kind::Read.run(&mut shapes, "edit.previewShapeConversion", &json!({"layer":id,"row":0,"kind":"rotatedBox"}), &control);
        assert!(
            result.as_ref().is_err_and(|e| e.contains("cancelled")),
            "edit.previewShapeConversion ran on after Cancel: {result:?}. Propagate the cancellation error before publishing the result"
        );
        assert!(
            control.looked() > 0,
            "edit.previewShapeConversion never looks at Cancel: check the existing Control between items of long work"
        );
        assert!(contents(&shapes.project) == before, "edit.previewShapeConversion changed the project after Cancel");
    }
    // A vector area read by address (`layer.addUrl` with a box) grows with the features in the
    // box. It is no read-ahead: the desktop reads it as a download, whose Cancel stops it, and
    // the command line waits for it here under the caller's progress. Network-bound, so it keeps
    // first-check coverage only. A box of a GrADS grid by its `.ctl` address (#3888), which reads
    // by a route of its own, is small enough for every check.
    if !boundaries && shard == 0 {
        use rustgis_data::{Coord, Dataset, Geometry, GeometryType};
        let mut rows = Dataset::new("points", GeometryType::Point, Vec::new());
        rows.push(Some(Geometry::Point(Coord::new(1.0, 1.0))), Vec::new());
        let (base, _) = serve_ranges(rustgis_data::source::fgb::write(&rows).unwrap());
        let (ctl, data) = super::grads_url::boxed(false);
        let (grads, _) = super::serve_ranged_files(vec![("/G.ctl".into(), ctl), ("/G.bin".into(), data)]);
        // Cancelled at each of its looks in turn, the last one after the box's GeoTIFF is written.
        let grads = format!("{grads}/G.ctl");
        let mut looks = 0;
        loop {
            let mut area = Session::new(Project::default());
            let before = contents(&area.project);
            let control = Control::cancelled_at_look(looks + 1);
            let result = {
                let _progress = rustgis_data::progress::install(Some(control.clone()));
                area.run("layer.addUrl", &json!({"url": grads, "bbox": [12, 21, 14, 23], "name": "Area"}))
            };
            if control.looked() <= looks {
                result.unwrap();
                break;
            }
            looks += 1;
            assert!(looks < 256, "a GrADS box looks at Cancel 256 times or more");
            assert!(
                result.as_ref().is_err_and(|e| e.contains("cancelled")),
                "a GrADS box ran on after a Cancel at look {looks}: {result:?}"
            );
            assert!(contents(&area.project) == before, "a GrADS box cancelled at look {looks} changed the project");
        }
        // Its looks, each one pinned: the rows read and then, before and after the GeoTIFF is written,
        // its own and the command's. One taken away (the last, say) leaves 5.
        assert_eq!(looks, 6, "a GrADS box looks at Cancel {looks} times");
        let mut area = Session::new(Project::default());
        let before = contents(&area.project);
        let control = Control::cancelled_at_look(1);
        let result = {
            let _progress = rustgis_data::progress::install(Some(control.clone()));
            area.run("layer.addUrl", &json!({"url": format!("{base}/points.fgb"), "bbox": [0, 0, 2, 2], "name": "Area"}))
        };
        assert!(
            result.as_ref().is_err_and(|e| e.contains("cancelled")),
            "a vector area read ran on after Cancel: {result:?}. Propagate the cancellation error before publishing the result"
        );
        assert!(control.looked() > 0, "a vector area read never looks at Cancel: check the existing Control between items of long work");
        assert!(contents(&area.project) == before, "a vector area read changed the project after Cancel");
    }
    // A Shapefile and a GeoJSON file read in place are opened on the same queue: the Shapefile's
    // records indexed, the GeoJSON file's features found, Cancel looked at as they go (#2446).
    for file in ["in-place.shp", "in-place.geojson"] {
        s.run("share.exportLayer", &json!({"layer": "Cities", "path": out(file)})).unwrap();
        read(&s, "layer.addData", &json!({"path": out(file), "stream": true}));
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let path = out("tiled.tif");
        std::fs::write(&path, rustgis_data::raster::cog::example(32, 16)).unwrap();
        crate::cmd::raster::HELD_WHOLE.with(|limit| {
            let before = limit.replace(Some(1));
            read(&s, "layer.addData", &json!({"path": path}));
            limit.set(before);
        });
        // Line Of Sight and the profile commands read the part of a file read in place under their
        // line ahead (#4597, #4740).
        let mut sight = Session::new(s.project.clone());
        crate::cmd::raster::HELD_WHOLE.with(|limit| {
            let before = limit.replace(Some(1));
            sight.run("layer.addData", &json!({"path": path})).unwrap();
            limit.set(before);
        });
        let route = json!({"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {},
            "geometry": {"type": "LineString", "coordinates": [[10.1, 45.5], [10.9, 45.5]]}}]});
        sight.run("layer.addDataText", &json!({"fileName": "route.geojson", "text": route.to_string()})).unwrap();
        sight.map_mut().layers.iter_mut().find(|l| l.name == "route").unwrap().selection = vec![0];
        read(&sight, "analysis.lineOfSight", &json!({"layer": "tiled", "from": [10.1, 45.5], "to": [10.9, 45.5]}));
        read(&sight, "profile.create", &json!({"layer": "tiled", "points": [[10.1, 45.5], [10.9, 45.5]]}));
        read(&sight, "profile.autoComplete", &json!({"layer": "tiled", "points": [[10.1, 45.5], [10.3, 45.5]]}));
        read(&sight, "profile.crossSection", &json!({"layer": "tiled", "points": [[10.5, 45.2], [10.5, 45.8]], "width": 5000}));
        read(&sight, "profile.alongLine", &json!({"layer": "tiled", "lines": "route"}));
        read(&sight, "profile.alongSelected", &json!({"layer": "tiled", "lines": "route"}));
    }
    {
        use base64::Engine;
        let cloud = super::las_bytes(&[(1000.0, 1500.0, 300.0, 2)]);
        let path = out("survey.las");
        std::fs::write(&path, &cloud).unwrap();
        read(&s, "layer.addData", &json!({"path": path, "crs": "EPSG:3857"}));
        let data = base64::engine::general_purpose::STANDARD.encode(cloud);
        read(&s, "layer.addDataBytes", &json!({"fileName": "survey.las", "data": data, "crs": "EPSG:3857"}));
    }
    // An ASCII grid's text, read ahead as its bytes are.
    read(
        &s,
        "layer.addDataText",
        &json!({"fileName": "grid.asc", "text": "ncols 2\nnrows 1\nxllcorner 500000\nyllcorner 4500000\ncellsize 10\n1 2\n", "crs": "EPSG:32630"}),
    );
    // Past the first few thousand features, the GeoJSON scan looks at Cancel again.
    let many: Vec<Value> = (0..4097)
        .map(|i| json!({"type": "Feature", "properties": {}, "geometry": {"type": "Point", "coordinates": [10.0 + f64::from(i) * 1e-4, 45.0]}}))
        .collect();
    std::fs::write(out("many.geojson"), json!({"type": "FeatureCollection", "features": many}).to_string()).unwrap();
    read(&s, "layer.addData", &json!({"path": out("many.geojson"), "stream": true}));
    // An ArcGIS package (#4159): unpacked, and its datasets read, on the same read.
    #[cfg(not(target_arch = "wasm32"))]
    {
        use sevenz_rust2::{ArchiveEntry, ArchiveWriter, EncoderMethod};
        let mut w = ArchiveWriter::new(std::io::Cursor::new(Vec::new())).unwrap();
        w.set_content_methods(vec![EncoderMethod::LZMA.into()]);
        let pkinfo = "<pkinfo><name>Towns</name><version>3.1</version><type>Layer Package</type></pkinfo>";
        let towns = r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[10,45]}}]}"#;
        for (name, text) in [("esriinfo/item.pkinfo", pkinfo), ("p30/towns.geojson", towns)] {
            w.push_archive_entry(ArchiveEntry::new_file(name), Some(std::io::Cursor::new(text.as_bytes().to_vec()))).unwrap();
        }
        std::fs::write(out("Towns.lpkx"), w.finish().unwrap().into_inner()).unwrap();
        s.set_packages_folder(Some(packages.0.clone()));
        read(&s, "layer.addData", &json!({"path": out("Towns.lpkx")}));
        // Listed, as the layer picker lists it, on a read of its own as well (#4650).
        read(&s, "info.fileLayers", &json!({"path": out("Towns.lpkx")}));
        s.set_packages_folder(None);
    }
    // A QGIS style beside a file is read after it on the same read, its checks part of the read's
    // (#882 piece 15): a Cancel at any of them lands neither the layer nor its style.
    s.run("share.exportLayer", &json!({"layer": "Cities", "path": out("styled.geojson")})).unwrap();
    std::fs::write(out("styled.qml"), r#"<qgis version="3.40.0"><layerOpacity>0.4</layerOpacity></qgis>"#).unwrap();
    read(&s, "layer.addData", &json!({"path": out("styled.geojson")}));
    // Creating a class column also visits every feature, on the same field-edit worker.
    {
        let mut classes = Session::new(Project::default());
        // The shared harness renames Cities to seed Undo/Redo before each cancellation.
        let mut data = rustgis_data::Dataset::new("Cities", rustgis_data::GeometryType::Polygon, vec![]);
        for _ in 0..3 {
            data.push(None, vec![]);
        }
        let layer = classes.map_mut().add_dataset(data);
        classes.active_layer = Some(layer);
        read(&classes, "edit.addField", &json!({"layer":layer,"name":"class","type":"text"}));
    }
    // Original TIFF headers share the read queue and both cancellation sweeps.
    read(&s, "raster.imageGrid", &json!({"layer": dem}));
    // The fit and Compare All of the Georeference pane are made ahead on a thread, a Cancel stopping them.
    read(
        &s,
        "raster.gcpFit",
        &json!({"compare": true, "points": [[0, 0, 10.0, 45.0], [10, 0, 10.01, 45.0], [0, 10, 10.0, 44.99], [10, 10, 10.01, 44.99]]}),
    );
    // A search area widened is made ahead on a thread, a Cancel stopping it between the buffer's pieces (#5956).
    {
        let line: Vec<[f64; 2]> = (0..40).map(|i| [10.0 + f64::from(i) * 0.001, 45.0 + f64::from(i % 2) * 0.001]).collect();
        let shape = json!({"type": "LineString", "coordinates": line});
        read(&s, "stac.exportScript", &json!({"as": "bash", "intersects": shape, "buffer": 50}));
        std::fs::write(out("search-area.geojson"), shape.to_string()).unwrap();
        read(&s, "stac.area", &json!({"path": out("search-area.geojson"), "buffer": 50}));
        // A search asks its server on the same thread, and a static catalog's documents a few at a time (#6339).
        let base = super::stac_catalog(100_000);
        read(&s, "stac.search", &json!({"url": format!("{base}/v1"), "intersects": shape, "buffer": 50}));
        read(&s, "stac.search", &json!({"url": format!("{base}/c/catalog.json")}));
        // Its list of collections and an item's asset to add are asked for on it too (#6402).
        read(&s, "stac.collections", &json!({"url": format!("{base}/c/catalog.json")}));
        let item = json!({"type": "Feature", "id": "a", "geometry": null, "properties": {}, "links": [], "assets": {"d": {"href": "https://data.example.com/d.geojson", "roles": ["data"]}}});
        read(&s, "stac.addAsset", &json!({"item": item}));
    }
    // A warp of a raster through its control points is made ahead on a thread, a Cancel reaching its rows.
    read(
        &s,
        "raster.georeference",
        &json!({"layer": dem, "transform": "affine", "name": "warped", "points": [[0, 0, 10.0, 45.0], [10, 0, 10.01, 45.0], [0, 10, 10.0, 44.99], [10, 10, 10.01, 44.99]]}),
    );
    // A warp that writes a COG stages the file on the thread too, a Cancel leaving no file and no staged one (#4735).
    read(
        &s,
        "raster.georeference",
        &json!({"layer": dem, "transform": "affine", "name": "warped_file", "path": out("warped.tif"), "points": [[0, 0, 10.0, 45.0], [10, 0, 10.01, 45.0], [0, 10, 10.0, 44.99], [10, 10, 10.01, 44.99]]}),
    );
    // The same file as a plain GeoTIFF, and a fitted scan's layer made and its file written in one job (#6172).
    read(
        &s,
        "raster.georeference",
        &json!({"layer": dem, "transform": "affine", "name": "plain_file", "cog": false, "path": out("plain.tif"), "points": [[0, 0, 10.0, 45.0], [10, 0, 10.01, 45.0], [0, 10, 10.0, 44.99], [10, 10, 10.01, 44.99]]}),
    );
    {
        let mut fitted = Session::new(s.project.clone());
        super::move_scan::add_scan(&mut fitted, 1);
        let points = json!([[0, 0, 10, 22], [40, 0, 14, 22], [0, 20, 10, 20], [40, 20, 14, 20]]);
        fitted
            .run("raster.georeference", &json!({"layer": "portrait", "transform": "affine", "points": points, "keepSource": true}))
            .unwrap();
        read(
            &fitted,
            "raster.georeference",
            &json!({"layer": "portrait", "transform": "affine", "name": "saved", "path": out("saved.tif"), "points": points}),
        );
    }
    // Turning a scan makes new pixels from its file on a thread, a Cancel reaching its rows and leaving the scan as it was.
    {
        let mut scanned = Session::new(s.project.clone());
        super::move_scan::add_scan(&mut scanned, 1);
        read(&scanned, "raster.moveScan", &json!({"layer": "portrait", "extent": [10.0, 20.0, 14.0, 22.0], "turn": 30}));
    }
    {
        let mut point = Session::new(s.project.clone());
        let id = point.map().layers.iter().find(|l| l.name == dem).unwrap().id;
        let layer = point.map_mut().layer_mut(id).unwrap();
        let raster = layer.raster.as_mut().unwrap();
        raster.in_place = true;
        raster.path = Some(out("tile.tif"));
        let r = raster.preview_ok("test fixture").unwrap();
        let at = r.crs.transformer().unwrap().to_lonlat(r.transform.to_world(0.5, 0.5)).unwrap();
        read(&point, "identify", &json!({"lon": at.x, "lat": at.y, "mode": "visible"}));
        read(&point, "raster.spectral", &json!({"layer":id,"points":[[at.x,at.y],[at.x,at.y]]}));
        read(&point, "raster.spectral", &json!({"layer":id,"zone":"Squares"}));
        let surface = point.map().layer(id).unwrap().name.clone();
        point.map_mut().editing.settings.elevation = rustgis_map::design::Elevation::Surface(surface);
        let target = point.map_mut().add_dataset(rustgis_data::Dataset::new("Surface points", rustgis_data::GeometryType::Point, vec![]));
        let geometry = json!({"type":"Point","coordinates":[at.x,at.y]});
        read(&point, "edit.addFeature", &json!({"layer":target,"geometry":geometry}));
        read(&point, "edit.addPoint", &json!({"layer":target,"x":at.x,"y":at.y}));
        let text = json!({"type":"FeatureCollection","features":[{"type":"Feature","geometry":geometry,"properties":{}}]}).to_string();
        read(&point, "edit.paste", &json!({"layer":target,"text":text}));
        let lines = point.map_mut().add_dataset(rustgis_data::Dataset::new("Surface lines", rustgis_data::GeometryType::Polyline, vec![]));
        read(&point, "edit.traverse", &json!({"layer":lines,"start":[at.x,at.y],"legs":[{"distance":1.,"bearing":90.}]}));
        let polygons =
            point.map_mut().add_dataset(rustgis_data::Dataset::new("Surface polygons", rustgis_data::GeometryType::Polygon, vec![]));
        let merc = rustgis_geom::lonlat_to_merc(at);
        read(&point, "edit.addBox", &json!({"layer":polygons,"box":{"center":[merc.x,-merc.y],"width":1.,"height":1.,"angle":0.}}));
        read(&point, "edit.addCircle", &json!({"layer":polygons,"circle":{"center":[merc.x,-merc.y],"radius":1.}}));
    }
    // A PDF's page is read on the same queue: the file, then its drawing, Cancel looked at between
    // (#2336).
    // A small page: the sweep draws, measures and compares all its pixels at each check. At 50 mm it
    // looks at Cancel as often as an A4 page does (32 times); at 25 mm, only 18.
    s.run("layout.new", &json!({"width": 50, "height": 50, "template": "map"})).unwrap();
    s.run("layout.export", &json!({"path": out("page.pdf"), "dpi": 36, "allPages": false})).unwrap();
    read(&s, "layer.addData", &json!({"path": out("page.pdf")}));
    // A Parquet table's contents, decoded and read whole ahead (#3539).
    {
        use base64::Engine;
        let mut table = rustgis_data::Dataset::new(
            "t",
            rustgis_data::GeometryType::None,
            vec![rustgis_data::Field::new("n", rustgis_data::FieldType::Integer)],
        );
        for i in 0..64 {
            table.features.push_row(rustgis_data::Feature::new(i + 1, None, vec![rustgis_data::Value::Int(i as i64)]));
        }
        let data = base64::engine::general_purpose::STANDARD.encode(rustgis_data::source::parquet::write(&table).unwrap());
        read(&s, "layer.addDataBytes", &json!({"fileName": "t.parquet", "data": data}));
        // And a GeoPackage's features and raster tables (#5183).
        let path = out("upload.gpkg");
        super::write_mixed_collection_gpkg(std::path::Path::new(&path));
        super::add_tiles_pyramid_table(&rusqlite::Connection::open(&path).unwrap(), "photo");
        let data = base64::engine::general_purpose::STANDARD.encode(std::fs::read(&path).unwrap());
        read(&s, "layer.addDataBytes", &json!({"fileName": "sites.gpkg", "data": data}));
    }
    read(&s, "table.statistics", &json!({"layer": "Cities", "field": "pop_max"}));
    // Zooming to a layer read in place from a database with a definition query asks it for the
    // extent of the features it shows (#4301).
    {
        let mut zoom = Session::new(s.project.clone());
        let id = super::shown::sites_in_place(&mut zoom, "in place", true);
        // A zoom of the view adds no Undo step, so the view is already where it goes: zoomed
        // there by one query, then given another of the same matches, which is measured again.
        let query = |zoom: &mut Session, text: &str| zoom.run("layer.definitionQuery", &json!({"layer": id, "where": text})).unwrap();
        for (command, p) in [("layer.zoomTo", json!({"layer": id})), ("map.zoomFull", json!({}))] {
            query(&mut zoom, "site >= 0");
            zoom.run(command, &p).unwrap();
            query(&mut zoom, "site >= -1");
            read(&zoom, command, &p);
        }
        zoom.run("layout.new", &json!({"width": 50, "height": 50, "template": "map"})).unwrap();
        read(&zoom, "layout.frameZoom", &json!({"to": "layer", "layer": id}));
    }
    // Applying or pasting a symbology that reads `$area` on a pole-reaching layer whose counts
    // aren't cached yet scans its rings off the window thread with progress and Cancel (#4381).
    {
        let mut polar = Session::new(s.project.clone());
        let ring = [(-180.0, 90.0), (180.0, 90.0), (-90.0, -90.0), (90.0, -80.0), (-180.0, 90.0)];
        let mut ds = rustgis_data::Dataset::new("Polar", rustgis_data::GeometryType::Polygon, vec![]);
        ds.push(
            Some(rustgis_data::Geometry::Polygon(vec![vec![ring.iter().map(|&(x, y)| rustgis_geom::Coord::new(x, y)).collect()]])),
            vec![],
        );
        let polar_id = polar.map_mut().add_dataset(ds);
        polar.run("style.new", &json!({"layer": "Countries", "name": "by area"})).unwrap();
        polar.project.styles[0].labels.default.by.text = Some("$area".into());
        read(&polar, "style.apply", &json!({"layer": polar_id, "name": "by area"}));
        let mut src = rustgis_data::Dataset::new("AreaSource", rustgis_data::GeometryType::Polygon, vec![]);
        src.push(
            Some(rustgis_data::Geometry::Polygon(vec![vec![vec![
                rustgis_geom::Coord::new(0.0, 0.0),
                rustgis_geom::Coord::new(1.0, 0.0),
                rustgis_geom::Coord::new(1.0, 1.0),
                rustgis_geom::Coord::new(0.0, 0.0),
            ]]])),
            vec![],
        );
        let src_id = polar.map_mut().add_dataset(src);
        polar.map_mut().layer_mut(src_id).unwrap().labels.default.by.text = Some("$area".into());
        polar.run("layer.copySymbology", &json!({"layer": src_id})).unwrap();
        read(&polar, "layer.pasteSymbology", &json!({"layer": polar_id}));
    }
    read(&s, "info.chart", &json!({"layer": "Cities", "form": "scatter", "x": "pop_max", "y": "pop_max", "scope": "view"}));
    // Scoped to the view, so it marks its rows (with progress) before it tallies them.
    read(&s, "info.chart", &json!({"layer": "Cities", "group": "adm0name", "statistic": "sum", "field": "pop_max", "scope": "view"}));
    // The whole layer, with no rows to mark: it looks at Cancel as it tallies them.
    read(&s, "info.chart", &json!({"layer": "Cities", "group": "adm0name"}));
    read(&s, "data.profile", &json!({"layer": "Cities"}));
    read(&s, "data.explore", &json!({"layer": "Cities"}));
    // Mensuration scans the cells in a volume's polygon.
    {
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.1, pixel_height: -0.1 };
        let r = Raster::new("dem", 10, 10, vec![vec![5.0; 100]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let mut dem = Session::new(s.project.clone());
        dem.map_mut().add_raster("Heights", rustgis_map::RasterLayer::from_path(r, "dem.tif"));
        read(&dem, "raster.measure", &json!({"layer": "Heights", "kind": "volume", "points": [[0.1, 0.1], [0.9, 0.1], [0.9, 0.9]]}));
    }
    read(&s, "data.similar", &json!({"layer": "Cities", "row": 0, "fields": ["pop_max"], "count": 2}));
    // Network routing builds the graph and searches off the UI thread, checking Cancel throughout.
    let river_ends = s
        .map()
        .layer_by_name("Rivers")
        .and_then(|l| l.dataset.features.geometry(0))
        .and_then(|g| match &*g {
            rustgis_data::Geometry::Line(parts) => parts.first().and_then(|pts| Some((*pts.first()?, *pts.last()?))),
            _ => None,
        })
        .unwrap();
    read(
        &s,
        "analysis.route",
        &json!({"layer": "Rivers", "from": [river_ends.0.x, river_ends.0.y], "to": [river_ends.1.x, river_ends.1.y]}),
    );
    // Simulation tries random places polygon by polygon: a fixed number, and one from a field.
    read(&s, "analysis.simulate", &json!({"layer": "Countries", "count": 2}));
    // A task and a notebook make the same points on a copy of the project.
    {
        let simulate = json!({"layer": "Countries", "count": 2});
        let mut items = Session::new(s.project.clone());
        items
            .run("task.new", &json!({"name": "Dots", "steps": [{"title": "Dots", "command": "analysis.simulate", "params": simulate}]}))
            .unwrap();
        items.run("notebook.new", &json!({"name": "Dots"})).unwrap();
        items.run("notebook.addCell", &json!({"source": format!("analysis.simulate {simulate}")})).unwrap();
        read(&items, "task.run", &json!({"task": "Dots"}));
        read(&items, "notebook.run", &json!({"notebook": "Dots"}));
    }
    read(&s, "analysis.simulate", &json!({"layer": "Countries", "field": "pop_est", "rate": 0.0000001}));
    // The topology worker evaluates the primary query before its geometric check.
    {
        let id = s.map().layer_by_name("Cities").unwrap().id;
        let query = s.map_mut().layer_mut(id).unwrap().definition_query.replace("pop_max >= 0".into());
        let rules = s.map().editing.topology.clone();
        s.run("topology.rules", &json!({"add":{"rule":"mustNotSelfIntersect","layer":"Cities"}})).unwrap();
        read(&s, "topology.validate", &json!({}));
        s.map_mut().layer_mut(id).unwrap().definition_query = query;
        s.map_mut().editing.topology = rules;
    }
    // A Zarr point series is read on a thread of its own by the Time Series pane (#2282). It isn't
    // one of the queues above (it has no read-ahead), so it is run here: a local store, swept at
    // each of its checks in the boundary mode. It changes nothing in the project.
    if shard == 1 % shards {
        // A store per mode: both run in one test process, and each removes its store when done.
        let (store, path) = zarr_store_over_time(if boundaries { "cancel-series-boundaries" } else { "cancel-series-first" });
        let p = json!({"path": path, "variable": "t", "lon": 1.0, "lat": 30.0});
        let run = crate::cmd::zarr::series_start(&s, &p).unwrap();
        let before = contents(&s.project);
        if boundaries {
            let count = Control::cancelled_at_look(u64::MAX);
            let expected = run.run(&count).0.unwrap();
            assert!(count.looked() > 0 && count.looked() < 256, "zarr.series: {} checks", count.looked());
            for n in 1..=count.looked() + 1 {
                let control = Control::cancelled_at_look(n);
                let (result, _) = run.run(&control);
                if n <= count.looked() {
                    assert!(result.as_ref().is_err_and(|e| e.contains("cancelled")), "zarr.series, check {n}: {result:?}");
                    // A retry at once gives the whole series.
                    assert_eq!(run.run(&Control::new()).0.unwrap(), expected, "zarr.series, check {n}: retry");
                } else {
                    assert_eq!(result.unwrap(), expected, "zarr.series, check {n}: past its last check");
                }
            }
        } else {
            let control = Control::cancelled_once_started();
            let (result, _) = run.run(&control);
            assert!(
                result.as_ref().is_err_and(|e| e.contains("cancelled")),
                "zarr.series ran on after Cancel: {result:?}. Propagate the cancellation error before publishing the result"
            );
            assert!(control.looked() > 0, "zarr.series never looks at Cancel: check the existing Control between items of long work");
        }
        assert!(contents(&s.project) == before, "zarr.series changed the project");
        let _ = std::fs::remove_dir_all(store);
    }
    // Automatic size bounds scan the numeric field on that queue too.
    s.run("layer.symbology", &json!({"layer": "Cities", "type": "unique", "field": "name"})).unwrap();
    read(&s, "layer.sizeBy", &json!({"layer": "Cities", "field": "pop_max"}));
    read(&s, "layer.symbology", &json!({"layer":"Countries","type":"graduated","field":"gdp_md","normalization":"pop_est"}));
    // The road types of a layer are read from every feature (#6288).
    {
        use rustgis_data::{Coord, Dataset, Field, FieldType, GeometryType};
        let mut roads = Session::new(s.project.clone());
        let mut ds = Dataset::new("roads", GeometryType::Polyline, vec![Field::new("highway", FieldType::Text)]);
        for i in 0..5_000 {
            let y = f64::from(i) / 100.0;
            let line = rustgis_data::Geometry::Line(vec![vec![Coord::new(0.0, y), Coord::new(1.0, y)]]);
            ds.push(Some(line), vec![rustgis_data::Value::Text(if i % 2 == 0 { "primary" } else { "path" }.into())]);
        }
        roads.map_mut().add_dataset(ds);
        read(&roads, "layer.styleRoads", &json!({"layer": "roads"}));
    }
    // A Zarr variable summarised over its dates, a slice at a time (#2008).
    {
        let _cache = super::zarr_cache_lock();
        let (dir, path) = super::zarr_store_over_time("cancel-reduce");
        read(&s, "zarr.reduce", &json!({"path": path, "variable": "t", "stat": "mean"}));
        // And any data cube's summary and trend: a store's, and layers', a date each.
        read(&s, "cube.reduce", &json!({"path": path, "variable": "t", "stat": "mean"}));
        // A variable added: a slice of it, or one that follows the time slider.
        read(&s, "layer.addZarr", &json!({"path": path, "variable": "t"}));
        read(&s, "layer.addZarr", &json!({"path": path, "variable": "t", "time": true}));
        let _ = std::fs::remove_dir_all(dir);
    }
    // A STAC collection's cube: its search, its sample and its files' first headers.
    {
        let (files, _) = super::serve_ranges(rustgis_data::raster::cog::example(512, 256));
        read(&s, "stac.addCube", &super::small_stac_cube(&files, ".tif"));
    }
    let stack = json!([dem, "dem_later", dem, "dem_later"]);
    let dates = json!(["2020-01-01", "2021-01-01", "2022-01-01", "2023-01-01"]);
    read(&s, "cube.reduce", &json!({"layers": stack, "dates": dates, "stat": "first", "order": "-date"}));
    read(&s, "cube.trend", &json!({"layers": stack, "dates": dates}));
    // Every layer's geometry projected, looking at Cancel between layers (#2008).
    read(&s, "cache.fill", &Value::Null);
    read(&s, "cache.auto", &json!({"on": true}));
    // Selecting by radius measures the drawn features of every selectable layer on that queue too.
    read(&s, "select.byRadius", &json!({"lon": 10.0, "lat": 45.0, "radius": 100_000}));
    // Attribute selection and filtered Select All / Switch Selection evaluate queries and display
    // filters off the window thread too (#5847).
    {
        let mut filtered = Session::new(s.project.clone());
        let id = filtered.map().layer_by_name("Cities").unwrap().id;
        let l = filtered.map_mut().layer_mut(id).unwrap();
        l.definition_query = Some("pop_max >= 0".into());
        l.display_filters = vec![rustgis_map::effects::DisplayFilter {
            name: "Populous".into(),
            min_scale: None,
            max_scale: None,
            where_: "pop_max >= 0".into(),
        }];
        l.selection = vec![0];
        read(&filtered, "select.all", &json!({"layer": "Cities"}));
        read(&filtered, "select.switch", &json!({"layer": "Cities"}));
        read(&filtered, "select.byAttributes", &json!({"layer": "Cities", "where": "pop_max >= 0", "mode": "add"}));
    }
    // Making a layer of a large selection copies its rows on that queue (#5982).
    {
        use rustgis_data::{Coord, Geometry};
        let rows = crate::cmd::select::COPY_AHEAD_ROWS;
        let mut many = rustgis_data::Dataset::new("Many", rustgis_data::GeometryType::Point, vec![]);
        for i in 0..rows {
            many.push(Some(Geometry::Point(Coord::new((i % 100) as f64, 0.0))), vec![]);
        }
        let mut selected = Session::new(s.project.clone());
        let id = selected.map_mut().add_dataset(many);
        if let Some(l) = selected.map_mut().layer_mut(id) {
            l.selection = (0..rows).collect();
        }
        read(&selected, "select.layerFromSelection", &json!({"layer": id}));
    }
    // A QGIS style's raster image marker: the image is read on that queue, Cancel looked at before it
    // (the style file's one read and its XML's one parse don't look; #2620).
    image::RgbImage::from_pixel(4, 4, image::Rgb([200, 30, 30])).save(out("pin.png")).unwrap();
    let marker = r#"<qgis version="4.2.3"><renderer-v2 type="singleSymbol"><symbols><symbol type="marker" name="0" alpha="1">
        <layer class="RasterMarker" enabled="1"><Option type="Map"><Option name="imageFile" value="pin.png"/></Option></layer>
        </symbol></symbols></renderer-v2></qgis>"#;
    std::fs::write(out("pin.qml"), marker).unwrap();
    read(&s, "style.importQgis", &json!({"layer": "Cities", "path": out("pin.qml")}));
    // A QGIS project: imported on a copy of the session, Cancel looked at between its layers and
    // within each layer's read (#2476).
    let place = json!({"type": "FeatureCollection", "features": [
        {"type": "Feature", "properties": {"name": "A"}, "geometry": {"type": "Point", "coordinates": [10.01, 45.01]}}]});
    std::fs::write(out("place.geojson"), place.to_string()).unwrap();
    std::fs::write(out("place.csv"), "name,x,y\nB,10.02,45.02\n").unwrap();
    let project = r#"<qgis version="4.2.3"><title>Imported</title><layer-tree-group>
        <layer-tree-layer id="Place" checked="Qt::Checked"/><layer-tree-layer id="Table" checked="Qt::Checked"/></layer-tree-group><projectlayers>
        <maplayer type="vector"><id>Place</id><datasource>./place.geojson</datasource><layername>Place</layername><provider>ogr</provider></maplayer>
        <maplayer type="vector"><id>Table</id><datasource>file:./place.csv?type=csv&amp;xField=x&amp;yField=y</datasource><layername>Table</layername><provider>delimitedtext</provider></maplayer>
        </projectlayers>
        <Layouts><Layout name="Sheet"><PageCollection><LayoutItem type="65638" position="0,0,mm" size="210,297,mm"/></PageCollection>
        <LayoutItem type="65641" labelText="Sheet" position="10,10,mm" size="100,10,mm"/></Layout></Layouts></qgis>"#;
    std::fs::write(out("import.qgs"), project).unwrap();
    read(&s, "project.importQgis", &json!({"path": out("import.qgs")}));
    let arcgis = json!({"type":"CIMLayerDocument","layerDefinitions":[{"type":"CIMFeatureLayer","name":"Place",
        "featureTable":{"type":"CIMFeatureTable","dataConnection":{"type":"CIMStandardDataConnection",
        "workspaceFactory":"FileSystem","workspaceConnectionString":"DATABASE=.","dataset":"place.geojson"}}}]});
    std::fs::write(out("places.lyrx"), arcgis.to_string()).unwrap();
    read(&s, "project.importArcgisPro", &json!({"path":out("places.lyrx")}));
    // A project file: read and parsed on that queue, Cancel looked at between the file's chunks
    // and a layer's rows; the project it replaces stays until it lands.
    {
        let mut saved = Session::new(Project::new("Saved"));
        saved.map_mut().layers.clear();
        saved.run("layer.addDataText", &json!({"fileName": "place.geojson", "text": place.to_string()})).unwrap();
        saved.project.save(std::path::Path::new(&out("open.rgis"))).unwrap();
    }
    read(&s, "project.open", &json!({"path": out("open.rgis")}));

    s.run("layer.addDataText", &json!({"fileName": "calc.csv", "text": "n,day\n1,01/02/2024\n2,02/03/2024\n"})).unwrap();
    s.run("edit.enable", &json!({"on": true})).unwrap();
    let edits = [
        ("edit.setValue", json!({"table": "calc", "row": 0, "field": "n", "value": 3})),
        ("edit.addFeature", json!({"table": "calc", "attributes": {"n": 3}})),
        ("edit.addField", json!({"table": "calc", "name": "extra", "type": "text"})),
        ("edit.deleteField", json!({"table": "calc", "field": "day"})),
        ("edit.convertField", json!({"table": "calc", "field": "day", "type": "date", "format": "%m/%d/%Y"})),
        ("edit.calculateField", json!({"table": "calc", "field": "n", "expression": "n * 2"})),
        ("edit.delete", json!({"table": "calc", "rows": [0]})),
    ];
    let table_edits = crate::cmd::all()
        .into_iter()
        .filter_map(|spec| matches!(spec.off_the_window, crate::OffTheWindow::TableEdit { .. }).then_some(spec.id))
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        listed(&edits),
        table_edits,
        "match the edits list to the .table_edit(...) registry and give new commands a cancellable fixture"
    );
    for (command, p) in edits {
        read(&s, command, &p);
        let script = json!({"script": format!("{command} {p}")});
        read(&s, "script.run", &script);
    }
    s.run(
        "layer.addDataText",
        &json!({"fileName": "dated.geojson", "text": json!({
        "type": "FeatureCollection", "features": [{"type": "Feature", "properties": {"day": "01/02/2024"},
        "geometry": {"type": "Point", "coordinates": [10.01, 45.01]}}]}).to_string()}),
    )
    .unwrap();
    let params = json!({"layer":"dated", "field":"day", "type":"date", "format":"%m/%d/%Y"});
    read(&s, "edit.convertField", &params);
    // Setting a time zone checks every clock time of the field against it (#1994).
    s.run("layer.addDataText", &json!({"fileName": "seen.csv", "text": "seen\n2024-01-02T03:04:05\n2024-01-02T04:04:05\n"})).unwrap();
    s.run("edit.convertField", &json!({"table": "seen", "field": "seen", "type": "datetime", "format": "%Y-%m-%dT%H:%M:%S"})).unwrap();
    read(&s, "edit.fieldTimeZone", &json!({"table": "seen", "field": "seen", "zone": "America/Chicago"}));
    // Calculate Geometry measures the layer's features on the worker (#4568).
    read(
        &s,
        "edit.calculateGeometry",
        &json!({"layer":"dated", "field":"lon", "create":true, "property":"x", "unit":"deg", "scope":"all"}),
    );

    // Replacement validation can now scan temporal fields as well as probing geometry.
    let mut dates = rustgis_data::Dataset::new(
        "dates",
        rustgis_data::GeometryType::Point,
        vec![rustgis_data::Field::new("day", rustgis_data::FieldType::Date)],
    );
    dates.push(
        Some(rustgis_data::Geometry::Point(rustgis_data::Coord::new(0.0, 0.0))),
        vec![rustgis_data::Value::parse("2024-02-29", rustgis_data::FieldType::Date)],
    );
    let replacement = out("cancel-repair-source.fgb");
    std::fs::write(&replacement, rustgis_data::source::fgb::write(&dates).unwrap()).unwrap();
    let id = s.run("layer.addData", &json!({"path": replacement, "stream": true})).unwrap()["layer"].as_u64().unwrap();
    read(&s, "layer.repairSource", &json!({"layer": id, "path": replacement}));
    std::fs::remove_file(replacement).unwrap();

    // The tools whose work grows past a second or two on real data: buffers, overlays, joins,
    // hulls, densities, interpolation and network searches. Run in the background as the
    // Analysis pane runs them; a new long tool is added here (AGENTS.md › Never hold the window).
    let tools = [
        ("buffer", json!({"input": "Cities", "distance": 100})),
        ("dissolve", json!({"input": "Countries"})),
        ("spatialJoin", json!({"target": "Cities", "join": "Countries"})),
        ("clip", json!({"input": "Rivers", "clip": "Countries"})),
        ("erase", json!({"input": "Rivers", "erase": "Countries"})),
        ("intersect", json!({"input": "Rivers", "overlay": "Countries"})),
        ("identity", json!({"input": "Rivers", "overlay": "Countries"})),
        ("union", json!({"input": "Lakes", "overlay": "Countries"})),
        ("symmetricalDifference", json!({"input": "Lakes", "overlay": "Countries"})),
        ("update", json!({"input": "Countries", "update": "Lakes"})),
        ("split", json!({"input": "Rivers", "split": "Countries"})),
        ("simplify", json!({"input": "Countries", "tolerance": 1})),
        ("simplify", json!({"input": "Countries", "tolerance": 1, "preserveTopology": true})),
        ("countPoints", json!({"polygons": "Countries", "points": "Cities"})),
        // Case fields alone: no statistic, so only the group loop looks at Cancel.
        ("summaryStatistics", json!({"input": "Cities", "case": "featurecla"})),
        // A point layer: the branch that measures one row after another on its own thread (#5612).
        ("calculateGeometry", json!({"input": "Cities"})),
        ("convexHull", json!({"input": "Countries", "group": "None", "output": "Hulls_each"})),
        ("convexHull", json!({"input": "Countries", "group": "All", "output": "Hulls_all"})),
        ("kernelDensity", json!({"input": "Cities", "crs": "EPSG:3857", "pixelSize": if boundaries { 2000 } else { 1000000 }})),
        ("idwInterpolation", json!({"input": "Cities", "field": "pop_max", "pixelSize": if boundaries { 0.01 } else { 1.0 }})),
        ("kriging", json!({"input": "Cities", "field": "pop_max", "pixelSize": if boundaries { 0.01 } else { 1.0 }})),
        ("getisOrdGiStar", json!({"input": "Cities", "field": "pop_max", "neighbors": 2})),
        // The distance band takes its own path: 1.2 km holds each of the four local points of the
        // boundaries pass and the next one along, but not all of them.
        ("getisOrdGiStar", json!({"input": "Cities", "field": "pop_max", "neighborhood": "Distance band", "distance": 1.2})),
        ("tabulateArea", json!({"raster": dem, "zones": "Countries"})),
        ("checkDem", json!({"input": dem})),
        ("flowpathCharacteristics", json!({"flowpath": "Rivers", "input": dem, "basins": "Countries"})),
        ("textureShading", json!({"input": dem})),
        ("contour", json!({"input": dem, "interval": 20})),
        ("contour", json!({"input": dem, "interval": 20, "outputType": "Polygons"})),
        ("contour", json!({"input": dem, "interval": 20, "outputType": "Shells"})),
        ("tabulateIntersection", json!({"zones": "Countries", "classes": "Squares", "includeEmptyZones": true})),
        ("traceNetwork", json!({"network": "Rivers", "starts": "Cities", "direction": "connected", "snapDistance": 100000})),
        ("serviceArea", json!({"network": "Rivers", "facilities": "Cities", "breaks": "50", "snapDistance": 100000})),
        (
            "serviceArea",
            json!({"network": "Rivers", "facilities": "Cities", "breaks": "50", "snapDistance": 100000, "outputType": "Polygons", "trimDistance": 20000}),
        ),
        ("odCostMatrix", json!({"network": "Rivers", "origins": "Cities", "destinations": "Cities", "count": 1, "snapDistance": 100000})),
        ("a5Grid", json!({"system": "S2", "resolution": 4, "area": "Input Layer", "input": "Countries"})),
        ("a5Grid", json!({"system": "Hexagon", "resolution": 3, "area": "Input Layer", "input": "Countries"})),
        ("a5Aggregate", json!({"system": "H3", "input": "Cities", "resolution": 3})),
        ("a5Grid", json!({"system": "H3", "resolution": 3, "area": "Input Layer", "input": "Countries"})),
        ("joinField", json!({"target": "Cities", "joinTable": "ranks", "targetField": "name", "joinField": "name"})),
        ("setValuesToNull", json!({"input": "Cities", "values": "1"})),
        ("merge", json!({"inputs": ["Countries", "Squares"], "attributes": true})),
        ("polygonToLine", json!({"input": "Countries"})),
        ("featureEnvelopeToPolygon", json!({"input": "Countries"})),
        ("splitLineAtVertices", json!({"input": "Rivers"})),
        ("unsplitLine", json!({"input": "Rivers"})),
        ("bendLines", json!({"input": "Rivers"})),
        ("exportFeatures", json!({"input": "Cities", "where": "pop_max > 0"})),
        ("pivotTable", json!({"input": "Cities", "fields": ["name"], "pivot": "featurecla", "value": "pop_max", "statistic": "SUM"})),
        ("xyTableToPoint", json!({"input": "Cities", "x": "worldcity", "y": "megacity"})),
        ("featureVerticesToPoints", json!({"input": "Rivers"})),
        ("featureToPoint", json!({"input": "Countries"})),
        ("pointsAlongLines", json!({"input": "Rivers", "distance": 500})),
        ("near", json!({"input": "Cities", "near": "Rivers"})),
        ("selectByAttributes", json!({"input": "Cities", "where": "pop_max > 0"})),
        ("selectByLocation", json!({"input": "Cities", "select": "Countries"})),
        ("checkGeometry", json!({"input": "Countries"})),
        ("repairGeometry", json!({"input": "Countries"})),
        ("compareRepairs", json!({"input": "Countries"})),
    ];
    for (tool, params) in &tools {
        run_case(&s, tool, params, Kind::Tool);
    }

    #[cfg(not(target_arch = "wasm32"))]
    {
        use super::transit_tools::{Files, points, session as transit_session};
        let files = Files::new(&format!("long-{boundaries}-{shard}"));
        let fixture =
            transit_session(vec![points("Cities", &[(-90.0, 35.0)]), points("homes", &[(-90.0, 35.0)]), points("work", &[(-89.96, 35.0)])]);
        run_case(&fixture, "streetsFromOsm", &json!({"streets":files.path("town.osm.pbf")}), Kind::Tool);
        for (tool, p) in [
            ("transitIsochrone", json!({"point":"-90.0, 35.0","minutes":"10"})),
            ("transitAccess", json!({"origins":"homes","destinations":"work","minutes":10})),
            ("transitTravelTimes", json!({"origins":"homes","destinations":"work"})),
        ] {
            run_case(&fixture, tool, &files.params(p), Kind::Tool);
        }
    }

    // A layer read in place, loaded whole, converted to annotation and reloaded; one read whole
    // from its file, compared with it.
    s.run("layer.addData", &json!({"path": out("towns.shp"), "name": "towns in place", "stream": true})).unwrap();
    read(&s, "layer.loadAll", &json!({"layer": "towns in place"}));
    read(&s, "labels.convert", &json!({"layer": "towns in place"}));
    // The colours of a layer's classes, and which of its polygons touch.
    {
        let mut land = Session::new(s.project.clone());
        land.run("layer.symbology", &json!({"layer": "Countries", "type": "unique", "field": "continent", "ramp": "Ember"})).unwrap();
        read(&land, "map.checkColors", &json!({"layer": "Countries"}));
    }
    // The same on a layer held in memory: its labels are placed on the thread too.
    read(&s, "labels.convert", &json!({"layer": "Cities"}));
    // The report draws the same frame, and reads nothing it doesn't count.
    s.run("labels.enable", &json!({"layer": "Cities", "on": true})).unwrap();
    read(&s, "labels.report", &json!({"layer": "Cities"}));
    s.run("labels.enable", &json!({"layer": "Cities", "on": false})).unwrap();
    // The scale each layer can be read from, measured from its features.
    read(&s, "map.suggestScaleRanges", &json!({}));
    read(&s, "layer.reloadData", &json!({"layer": "towns in place"}));
    // A raster read again in its other units (#3954).
    {
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
        let gt = GeoTransform { origin_x: 10.0, origin_y: 45.1, pixel_width: 0.05, pixel_height: -0.05 };
        let cells = vec![vec![28.0, 30.0, 46.0, 3.0]];
        let r = Raster::new("units", 2, 2, cells, gt, Crs::LonLat, None, ColorHint::Gray, "Int16").unwrap();
        std::fs::write(out("units.tif"), geotiff::write(&r, 0).unwrap()).unwrap();
        let scale = r#"<PAMDataset><PAMRasterBand band="1"><Scale>0.1</Scale></PAMRasterBand></PAMDataset>"#;
        std::fs::write(out("units.tif.aux.xml"), scale).unwrap();
        let mut units = world();
        units.run("layer.addData", &json!({"path": out("units.tif")})).unwrap();
        read(&units, "raster.scaled", &json!({"layer": "units"}));
    }
    read(&s, "source.syncState", &json!({"layer": "towns"}));
    let graph = json!({"nodes": [
        {"id": "squares", "kind": "input", "layer": "Squares"},
        {"id": "ring", "kind": "tool", "tool": "buffer", "params": {"distance": 100}},
        {"id": "output", "kind": "output", "name": "Rings"}
    ], "edges": [
        {"from": "squares", "fromPort": "out", "to": "ring", "toPort": "input"},
        {"from": "ring", "fromPort": "out", "to": "output", "toPort": "in"}
    ]});
    read(&s, "model.run", &json!({"graph": graph}));
    // A tile archive reloaded from its file, and repaired to a copy of it.
    {
        use crate::render::rustgis_tiles::pmtiles;
        let archive = pmtiles::NewArchive {
            tile_type: pmtiles::TileType::Png,
            gzipped_tiles: false,
            bounds: [-180.0, -85.0, 180.0, 85.0],
            metadata: json!({}),
        };
        let mut tile = tiny_skia::Pixmap::new(1, 1).unwrap();
        tile.fill(tiny_skia::Color::from_rgba8(10, 20, 30, 255));
        let bytes = pmtiles::write(vec![(0, 0, 0, tile.encode_png().unwrap())], &archive).unwrap();
        std::fs::write(out("archive.pmtiles"), &bytes).unwrap();
        std::fs::write(out("moved.pmtiles"), &bytes).unwrap();
    }
    s.run("map.addTiles", &json!({"url": out("archive.pmtiles"), "overlay": true})).unwrap();
    read(&s, "map.reloadTiles", &json!({"index": 0}));
    read(&s, "map.repairTiles", &json!({"index": 0, "path": out("moved.pmtiles")}));

    {
        use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as Cell, raster::Crs};
        let mut session = world();
        let mut points = Dataset::new(
            "Cloud",
            GeometryType::Point,
            vec![Field::new("z", FieldType::Double), Field::new("classification", FieldType::Integer)],
        );
        points.held_in = Crs::Epsg(32618);
        points.crs = Some(points.held_in);
        points.push(Some(Geometry::Point(Coord::new(500000., 4500000.))), vec![Cell::Float(8.), Cell::Int(2)]);
        session.map_mut().add_dataset(points);
        run_case(&session, "lidarGrid", &json!({"input":"Cloud","cellSize":1,"radius":1}), Kind::Tool);
    }

    // SQL queries run DuckDB off the window thread directly, in tasks, and in scripts (#4846).
    // First-check coverage runs here (Cancel stops before launching duckdb); the full boundary
    // sweep runs in `duckdb_add_sql_cancelling_at_each_check_leaves_nothing_behind` so PR CI's
    // GDAL/DuckDB filter selects it directly.
    if !boundaries {
        let sql_p = json!({"sql": "SELECT ST_Point(1, 2) AS geom, 1 AS id", "name": "SqlPoint", "stream": false});
        read(&s, "layer.addSql", &sql_p);
        let mut sql_task = Session::new(s.project.clone());
        sql_task
            .run(
                "task.new",
                &json!({
                    "name": "SqlCancelTask",
                    "steps": [
                        {"title": "Query", "command": "layer.addSql", "params": sql_p},
                        {"title": "Rename", "command": "layer.rename", "params": {"layer": "SqlPoint", "name": "SqlRenamed"}}
                    ]
                }),
            )
            .unwrap();
        read(&sql_task, "task.run", &json!({"task": "SqlCancelTask"}));
        read(&s, "script.run", &json!({"script": format!("layer.addSql {sql_p}")}));
    }

    // Reads made ahead that aren't run here, and why.
    let exempt = [
        (
            "layer.addDatabase",
            "it reads a PostGIS, MySQL or SQL Server database, which CI doesn't run, or converts a DuckDB file, which this sweep's fixtures don't hold (making one needs the duckdb program); both look at Cancel between tables (postgis_live tests in rustgis-engine, convert_file_tables)",
        ),
        (
            "cube.open",
            "it reads what stac.addCube or layer.addZarr reads, which are run here, for an entry of the catalogue, whose stores are on the internet; with a local entry, a_catalogue_cube_and_its_licence_stop_at_each_look_at_cancel stops it at each look, between a cube and its licence too",
        ),
        (
            "ee.add",
            "its read ahead makes up to four sequential HTTP requests (token renewal, map POST, and one 401 retry), or with bbox one getPixels or computePixels request per part of the box, with Cancel checks (rustgis_data::progress::check) between them, while each blocking request itself has no check inside it and is bounded by its timeout (30 s for a map, 2 minutes for a part of a box, 6 for a computed one); the sweep's cases would each need a signed-in session and a mock Earth Engine, which its shared fixtures don't hold (cmd::ee, ee_maps and ee_pixels tests cover it, including Cancel between requests)",
        ),
        ("ee.composite", "its read ahead is ee.add's, with the same requests, Cancel checks and timeouts (cmd::ee tests cover it)"),
        (
            "ee.renew",
            "its read ahead makes the map request ee.add does, with the same Cancel checks and timeout, and would need the same signed-in session and mock (cmd::ee and ee_maps tests cover it)",
        ),
        (
            "ee.signIn",
            "only with serviceAccountKey does it read ahead: one key file of at most 64 KiB and one token request to Google, which has no Cancel check inside it and is bounded by its timeout; the sweep's cases would need a service account's key and a mock token endpoint, which its shared fixtures don't hold (cmd::ee and ee_auth tests cover it)",
        ),
        (
            "plugin.prepare",
            "it downloads uv, a Python and packages from the network; it looks at Cancel between pieces of uv's download, while it waits for another preparation and while uv runs, and only waiting for a server's answer has no check inside it, bounded by its timeout (rustgis-plugins' pyenv tests cover the waits)",
        ),
    ];
    let covered = covered.into_inner();
    for (command, why) in exempt {
        assert!(!covered.contains(command), "{command} is run here: take it out of the exemptions ({why})");
    }
    let registered = crate::cmd::all()
        .into_iter()
        .filter_map(|spec| spec.off_the_window.read().is_some().then_some(spec.id))
        .chain(table_edits)
        .collect::<std::collections::BTreeSet<_>>();
    let known = covered.iter().copied().chain(exempt.iter().map(|(c, _)| *c)).collect::<std::collections::BTreeSet<_>>();
    // The boundary sweep leaves out the reads that keep first-check coverage only, so the first-check
    // run is the one that must reach every read.
    if !boundaries {
        assert_eq!(
            known, registered,
            "match the read-ahead cases to the .read_ahead(...) registry. Add a fixture for each new command, or explain why it cannot run here"
        );
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Raster,
    Export,
    Read,
    Tool,
}

impl Kind {
    /// Uses the same prepare/run/land (or abandon) sequence as the desktop, including history.
    fn run(self, s: &mut Session, command: &str, p: &Value, control: &std::sync::Arc<Control>) -> crate::CmdResult {
        match self {
            Self::Raster => {
                let run = crate::cmd::workflows::raster_start(s, command, p)?;
                let id = run.id;
                match run.run(control) {
                    Ok(made) => {
                        assert!(crate::cmd::workflows::raster_land(s, id, made)?);
                        let mut p = p.clone();
                        p["ran"] = json!(id);
                        s.run(command, &p)
                    }
                    Err(e) => {
                        crate::cmd::workflows::raster_abandon(s, id);
                        Err(e)
                    }
                }
            }
            Self::Export => {
                let run = crate::cmd::exports::export_start(s, command, p)?;
                let started = run.started();
                let done = run.run(control);
                crate::cmd::exports::export_land(s, started, done)
            }
            Self::Read => {
                let read = crate::cmd::reads::read_ahead(s, command, p)?;
                assert!(read.reads(), "{command} should prepare background work");
                let done = read.run(control)?;
                crate::cmd::reads::read_land(s, done)
            }
            Self::Tool => {
                let run = crate::cmd::gp::tool_start(s, command, p)?;
                let id = run.id;
                let done = run.run(control);
                crate::cmd::gp::tool_complete(s, id, done)?;
                s.run("gp.finish", &json!({"id": id}))
            }
        }
    }
}

/// Saved project data plus decoded raster pixels (which project serialization omits). Pixel
/// bits retain NaNs and signed zero. Include streamed rows omitted by project serialization;
/// normalize GP record timestamps/durations and geometry cache generations, which naturally
/// differ on a successful retry or Undo/Redo. All features, pixels and layer settings remain.
pub(super) fn contents(project: &Project) -> Contents {
    // Kept as they are and compared as bits (see `Pixels`), not as a JSON number each: the sweep
    // takes these several times at each check, and a raster's numbers were most of its time.
    let pixels: Vec<_> = project
        .maps
        .iter()
        .flat_map(|m| &m.layers)
        .map(|l| l.raster.as_ref().and_then(|r| r.preview_ok("test fixture").cloned()).map(Pixels))
        .collect();
    let windows: Vec<_> =
        project.maps.iter().flat_map(|m| &m.layers).map(|l| l.dataset.windowed.then(|| json!(&l.dataset.features))).collect();
    let mut saved = serde_json::to_value(project).unwrap();
    for map in saved["maps"].as_array_mut().unwrap() {
        for layer in map["layers"].as_array_mut().unwrap() {
            layer.as_object_mut().unwrap().remove("geometry_rev");
        }
    }
    for record in saved["gp_history"].as_array_mut().unwrap() {
        record["at"] = json!(0);
        record["millis"] = json!(0);
    }
    if let Some(shared) = saved["shared"].as_array_mut() {
        for item in shared {
            item["created"] = json!(0);
            item["updated"] = json!(0);
        }
    }
    Contents { project: saved, pixels, windows }
}

/// What [`contents`] compares.
#[derive(PartialEq)]
pub(super) struct Contents {
    project: Value,
    pixels: Vec<Option<Pixels>>,
    windows: Vec<Option<Value>>,
}

/// A raster's pixels as they were: the same when shared (a change copies them first) or equal bit
/// for bit, NaNs and signed zeros told apart.
pub(super) struct Pixels(std::sync::Arc<rustgis_data::raster::Raster>);

impl PartialEq for Pixels {
    fn eq(&self, other: &Pixels) -> bool {
        let bits = |a: &[f32], b: &[f32]| a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits());
        std::sync::Arc::ptr_eq(&self.0, &other.0)
            || (self.0.bands.len() == other.0.bands.len() && self.0.bands.iter().zip(&other.0.bands).all(|(a, b)| bits(&a.data, &b.data)))
    }
}

/// Snapshot of all nine fields of one Undo/Redo `Step`.
struct StepSnap {
    contents: Contents,
    meta: Value,
    files: Option<crate::ProjectFiles>,
    trust: (crate::policy::Trust, crate::policy::Trust, crate::policy::Trust),
    constructions: crate::construction::Cache,
    memory: crate::undo_memory::SnapshotMemory,
}

impl PartialEq for StepSnap {
    fn eq(&self, other: &Self) -> bool {
        self.contents == other.contents
            && self.meta == other.meta
            && self.files == other.files
            && self.trust == other.trust
            && self.constructions.same(&other.constructions)
            && self.memory.same(&other.memory)
    }
}

/// Includes all nine fields of every step in both history branches (project, active layout,
/// label, actor, state id, project files, trust maps, constructions and snapshot memory), so a
/// cancelled command cannot alter any Undo/Redo metadata while appearing to preserve the map.
fn history(s: &Session) -> (Vec<StepSnap>, Vec<StepSnap>, Value) {
    let steps_of = |steps: &[crate::Step]| {
        steps
            .iter()
            .map(|step| StepSnap {
                contents: contents(&step.0),
                meta: json!([step.1, step.2, step.3, step.4]),
                files: step.5.clone(),
                trust: step.6.clone(),
                constructions: step.7.clone(),
                memory: step.8.clone(),
            })
            .collect::<Vec<_>>()
    };
    let state =
        json!([s.state(), s.dirty(), s.active_layer, s.active_layout, s.pending.len(), s.plugin_runs.len(), s.work.raster_runs.len()]);
    (steps_of(&s.undo), steps_of(&s.redo), state)
}

/// A fresh session with meaningful Undo and Redo, on the same fixture, for each boundary.
fn session(fixture: &Session) -> Session {
    let mut s = Session::new(fixture.project.clone());
    // restore recreates the same fixture bytes with new file identities between runs. Refresh
    // only at this fresh-session boundary, never before the immediate retry after Cancel.
    for layer in &mut s.map_mut().layers {
        if let Some(raster) = layer.raster.as_mut().filter(|r| r.in_place || r.tiled)
            && let (Some(path), Some(data)) = (&raster.path, &mut raster.data)
            && let Some(revision) = rustgis_data::raster::FileRevision::of(std::path::Path::new(path))
        {
            data.update("pairing the test overview with its source", |raster| raster.set_embedded_source_revision(revision));
        }
    }
    s.active_layout = fixture.active_layout;
    s.symbology_clipboard = fixture.symbology_clipboard.clone();
    s.set_packages_folder(fixture.packages_folder.clone());
    s.active_layer = fixture.active_layer;
    s.trusted_tasks = fixture.trusted_tasks.clone();
    for name in ["Cities before", "Cities", "Cities redo"] {
        let id = s.map().layers.iter().find(|l| l.name.starts_with("Cities")).unwrap().id;
        s.run("layer.rename", &json!({"layer": id, "name": name})).unwrap();
    }
    assert!(s.undo());
    s.mark_saved();
    s
}

/// Reads every entry, including sidecars, staging files and empty directories. Comparing the
/// whole tree catches partial outputs even when the intended destination doesn't exist.
fn files(dir: &std::path::Path) -> std::collections::BTreeMap<std::path::PathBuf, Option<Vec<u8>>> {
    /// Retains relative paths so even unexpected staging names take part in the comparison.
    fn visit(root: &std::path::Path, dir: &std::path::Path, out: &mut std::collections::BTreeMap<std::path::PathBuf, Option<Vec<u8>>>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let folder = path.is_dir();
            out.insert(path.strip_prefix(root).unwrap().to_owned(), if folder { None } else { Some(std::fs::read(&path).unwrap()) });
            if folder {
                visit(root, &path, out);
            }
        }
    }
    let mut out = std::collections::BTreeMap::new();
    visit(dir, dir, &mut out);
    out
}

/// `files` with each field package's own identity blanked: every package is given a new one, so
/// two complete runs write the same package but for it.
fn comparable(
    mut files: std::collections::BTreeMap<std::path::PathBuf, Option<Vec<u8>>>,
) -> std::collections::BTreeMap<std::path::PathBuf, Option<Vec<u8>>> {
    for (path, bytes) in &mut files {
        let Some(zip) = bytes.as_ref().filter(|_| path.extension().is_some_and(|e| e == "rgisfield")) else { continue };
        let Ok(entries) = rustgis_data::zip::read(zip) else { continue };
        let mut out = Vec::new();
        for (name, data) in entries {
            let data = match serde_json::from_slice::<Value>(&data) {
                // The entry naming the identity of a package going out.
                Ok(_) if name == crate::cmd::field_changes::GIVEN => Vec::new(),
                Ok(mut project) if name.ends_with(".rgis") => {
                    if let Some(origin) = project.get_mut("field_origin").and_then(Value::as_object_mut) {
                        origin.remove("package");
                    }
                    project.to_string().into_bytes()
                }
                _ => data,
            };
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(&data);
        }
        *bytes = Some(out);
    }
    files
}

/// Restores only this test's private directory between independent runs; never before a retry.
fn restore(dir: &std::path::Path, before: &std::collections::BTreeMap<std::path::PathBuf, Option<Vec<u8>>>) {
    std::fs::remove_dir_all(dir).unwrap();
    std::fs::create_dir_all(dir).unwrap();
    for (path, bytes) in before {
        let path = dir.join(path);
        if let Some(bytes) = bytes {
            std::fs::write(path, bytes).unwrap();
        } else {
            std::fs::create_dir_all(path).unwrap();
        }
    }
}

/// Sweeps existing checks until a run finishes without reaching N, bounded at 256 to keep this
/// a seconds-long regression, not a stress test. A fixture exceeding the cap must be made smaller.
/// Exports that have already committed a complete file may report success after a late Cancel
/// (`exports::written_under`); they must match a normal run's complete files and session.
fn exercise(fixture: &Session, command: &str, p: &Value, kind: Kind, dir: &std::path::Path, boundaries: bool) {
    const MAX_CHECKS: u64 = 256;
    // A keep finds the rows it kept on an earlier run and stops at its first check: each run starts
    // with none kept, so the sweep reaches the write loop, and what a run leaves there is compared.
    let bases = (command == "offline.keepRows").then(crate::cmd::field_changes::test_bases::root).flatten();
    let fresh_bases = || {
        if let Some(root) = &bases {
            let _ = std::fs::remove_dir_all(root);
        }
    };
    // An ArcGIS package unpacks to its own folder, outside `dir`, emptied before each run so that
    // each unpacks it again: a Cancel may land after the unpack, which leaves a finished folder to
    // reuse (by design), but never a hidden one half written.
    let packages = fixture.packages_folder.clone().filter(|_| p["path"].as_str().is_some_and(crate::cmd::packages::is_package));
    let fresh_packages = || {
        if let Some(root) = &packages {
            let _ = std::fs::remove_dir_all(root);
        }
    };
    let files = || {
        let mut found = files(dir);
        if let Some(root) = bases.as_ref().filter(|r| r.exists()) {
            found.extend(files(root).into_iter().map(|(path, bytes)| (std::path::Path::new("field bases").join(path), bytes)));
        }
        if let Some(root) = packages.as_ref().filter(|r| r.exists()) {
            let stages = files(root).into_iter().filter(|(path, _)| path.to_string_lossy().contains(".unpacking-"));
            found.extend(stages.map(|(path, bytes)| (std::path::Path::new("packages").join(path), bytes)));
        }
        for name in [".towns.shp.rustgis-lock", ".towns.parquet.rustgis-lock"] {
            if command == "source.publish"
                && let Some(lock) = found.remove(std::path::Path::new(name))
            {
                // publish::source_lock deliberately keeps its empty sidecar: unlinking a lock
                // could let concurrent publishers lock different inodes. It contains no data.
                assert_eq!(lock, Some(Vec::new()), "the persistent publisher lock must be empty");
            }
        }
        found
    };
    fresh_bases();
    fresh_packages();
    let before_files = files();
    let mut normal = session(fixture);
    let expected = if boundaries {
        let count = Control::cancelled_at_look(u64::MAX);
        kind.run(&mut normal, command, p, &count).unwrap_or_else(|e| panic!("{command} {p}: normal run: {e}"));
        assert!(count.looked() > 0, "{command} {p}: never looks at Cancel: check the existing Control between items of long work");
        // Kept from scratch, a keep looks between rows, not only once.
        assert!(bases.is_none() || count.looked() > 2, "{command} {p}: looked {} times; it kept nothing", count.looked());
        assert!(count.looked() < MAX_CHECKS, "{command} {p}: {} checks; shrink the fixture to fit the cap", count.looked());
        let result = (contents(&normal.project), comparable(files()));
        restore(dir, &before_files);
        fresh_bases();
        fresh_packages();
        Some(result)
    } else {
        None
    };
    for n in 1..=MAX_CHECKS {
        let mut s = session(fixture);
        let before = contents(&s.project);
        let undo = history(&s);
        let depth = s.undo_depth();
        let control = if boundaries { Control::cancelled_at_look(n) } else { Control::cancelled_once_started() };
        let result = kind.run(&mut s, command, p, &control);
        let what = format!("{command} {p}, check {n} (looked {})", control.looked());
        if let Err(error) = &result {
            assert!(error.contains("cancelled"), "{what}: {result:?}. Propagate the cancellation error from the interrupted work");
            assert!(
                control.is_cancelled() && control.looked() >= n,
                "{what}: didn't reach Cancel. Check that the worker uses the supplied Control through completion"
            );
            assert!(
                contents(&s.project) == before,
                "{what}: project changed after Cancel. Stage changes until the work succeeds or restore the project on cancellation"
            );
            assert!(history(&s) == undo, "{what}: history changed after Cancel. Preserve both Undo and Redo until completion");
            assert!(
                files() == before_files,
                "{what}: partial output or changed input after Cancel. Stage writes until completion and clean up on cancellation"
            );
            if !boundaries {
                return;
            }
            if bases.is_some() {
                // A cancelled keep lets the rows go by design, so the package keeps them when it is
                // opened again: the retry opens it again.
                s.project.given.clone_from(&fixture.project.given);
            }
            kind.run(&mut s, command, p, &Control::new())
                .unwrap_or_else(|e| panic!("{what}: retry failed: {e}. Release resources and discard partial work when cancelling"));
        } else {
            assert!(boundaries, "{what}: ran on after Cancel. Check Cancel during the work and propagate the cancellation error");
        }
        let (expected, complete_files) = expected.as_ref().unwrap();
        assert!(&contents(&s.project) == expected, "{what}: completion differs from normal run");
        assert!(&comparable(files()) == complete_files, "{what}: completion left incomplete files");
        if result.is_ok() && control.is_cancelled() {
            assert!(
                matches!(kind, Kind::Export),
                "{what}: only committed exports may return Ok after Cancel; non-export command completed past cancellation"
            );
            // A committed export is already complete, and a subsequent invocation still works.
            kind.run(&mut s, command, p, &Control::new()).unwrap_or_else(|e| panic!("{what}: retry after commit: {e}"));
            assert!(&contents(&s.project) == expected, "{what}: retry after commit changed completion");
            assert!(&comparable(files()) == complete_files, "{what}: retry after commit left incomplete files");
        }
        // An open starts the history of the project it opens: the fixture's steps are gone, once it
        // ran or was retried after Cancel (which kept them, checked above). Undo can't take an open
        // back, so it isn't tried.
        if command == "project.open" {
            assert_eq!(s.undo_depth(), 0, "{what}: the replaced project's history was kept");
            restore(dir, &before_files);
            fresh_bases();
            if !control.is_cancelled() {
                return;
            }
            continue;
        }
        // Retry directly on the cancelled session before doing anything that could reset it.
        // Then exercise Undo/Redo: an added step restores the pre-command map. A publication's
        // sync record follows its external file and deliberately isn't undone (publish.rs), and
        // Save As names the project after its file, as a save, not an edit.
        let completed = contents(&s.project);
        let added_step = s.undo_depth() > depth;
        if completed != before && !matches!(command, "source.publish" | "project.saveAs") {
            assert!(added_step, "{what}: changed the project without an undo step");
        }
        if added_step {
            assert!(s.undo(), "{what}: lost Undo");
            // Table ids are never reused: undo keeps the counter, which only grows
            // (`table_remove_takes_a_standalone_table_out_of_the_project` in `tests/engine_part1`).
            // Checked so, then set back, so only the counter is excused.
            let mut undone = contents(&s.project);
            let id = |v: &Contents| v.project["next_table_id"].as_u64();
            assert!(id(&undone) >= id(&before), "{what}: undo lowered next_table_id");
            undone.project["next_table_id"] = before.project["next_table_id"].clone();
            assert!(undone == before, "{what}: undo didn't restore the map");
            assert!(!s.dirty(), "{what}: undo didn't return to the saved state");
            assert!(s.redo(), "{what}: lost Redo");
            assert!(contents(&s.project) == completed, "{what}: redo didn't restore completion");
        } else {
            // Commands that added no undo step (exports, views, read-only queries) must leave the
            // existing Undo/Redo stacks intact rather than exercising an unrelated prior step.
            assert_eq!(s.undo_depth(), depth, "{what}: non-mutating command changed undo depth");
            assert_eq!(s.redo.len(), undo.1.len(), "{what}: non-mutating command changed redo stack");
        }
        restore(dir, &before_files);
        fresh_bases();
        fresh_packages();
        if !control.is_cancelled() {
            return;
        }
    }
    panic!("{command} {p}: exceeded {MAX_CHECKS} cancellation checks; shrink the fixture");
}

/// An 8×8 DEM or two-class scene over the existing training squares, without I/O shortcuts.
fn tiny_raster(scene: bool) -> String {
    use base64::Engine;
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    let gt = GeoTransform { origin_x: 10.0, origin_y: 45.04, pixel_width: 0.005, pixel_height: -0.005 };
    let bands = (0..if scene { 3 } else { 1 })
        .map(|b| {
            (0..64)
                .map(|i| if scene { (if i % 8 < 4 { 20 + b * 30 } else { 120 - b * 20 }) as f32 } else { (200 + i * 2) as f32 })
                .collect()
        })
        .collect();
    let raster = Raster::new(
        "fixture",
        8,
        8,
        bands,
        gt,
        Crs::LonLat,
        None,
        if scene { ColorHint::Rgb { alpha: false } } else { ColorHint::Gray },
        "Float32",
    )
    .unwrap();
    base64::engine::general_purpose::STANDARD.encode(geotiff::write(&raster, 0).unwrap())
}

/// Three bands of 8 by 8 cells that aren't colours, as a GeoTIFF in base64: an every-band
/// export writes them all.
fn tiny_bands() -> String {
    use base64::Engine;
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    let gt = GeoTransform { origin_x: 10.0, origin_y: 45.04, pixel_width: 0.005, pixel_height: -0.005 };
    let bands = (0..3).map(|b| (0..64).map(|i| (i * 3 + b * 100) as f32).collect()).collect();
    let raster = Raster::new("bands", 8, 8, bands, gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    base64::engine::general_purpose::STANDARD.encode(geotiff::write_all(&raster).unwrap())
}

/// A public synchronous command is a transaction even when Cancel arrives after several rows.
#[test]
fn synchronous_add_field_mid_loop_cancel_restores_rows_fields_and_history() {
    use rustgis_data::{Dataset, Field, FieldType, GeometryType, Value as Cell, progress};
    use std::sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    };
    struct CancelAfter(AtomicU64);
    impl progress::Probe for CancelAfter {
        fn cancelled(&self) -> bool {
            self.0.load(Ordering::Relaxed) >= 5
        }
        fn begin(&self, _: u64) {
            self.0.store(0, Ordering::Relaxed);
        }
        fn advance(&self, n: u64) {
            self.0.fetch_add(n, Ordering::Relaxed);
        }
    }
    for table in [false, true] {
        let mut ds = Dataset::new("Rows", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
        for i in 0..20 {
            ds.push(None, vec![Cell::Text(format!("row{i}"))]);
        }
        let before = ds.clone();
        let mut s = Session::new(Project::default());
        let (id, p) = if table {
            let id = s.project.add_table(ds);
            (id, json!({"table":id,"name":"class","type":"text"}))
        } else {
            let id = s.map_mut().add_dataset(ds);
            s.active_layer = Some(id);
            (id, json!({"layer":id,"name":"class","type":"text"}))
        };
        let mut seed = p.clone();
        seed["name"] = json!("temporary");
        s.run("edit.addField", &seed).unwrap();
        s.run("edit.undo", &json!({})).unwrap();
        let depth = s.undo_depth();
        let redo = s.redo_labels().collect::<Vec<_>>();
        assert!(!redo.is_empty());
        for shared in [false, true] {
            let probe = Arc::new(CancelAfter(AtomicU64::new(0)));
            let guard = progress::install(Some(probe.clone()));
            let error = if shared {
                let op = s.authorize("edit.addField", &p).unwrap();
                s.invoke(op, crate::policy::Txn::Shared)
            } else {
                s.run("edit.addField", &p)
            }
            .unwrap_err();
            drop(guard);
            assert!(error.contains("cancelled"), "{error}");
            assert_eq!(probe.0.load(Ordering::Relaxed), 5, "cancellation happened after several row writes");
            let after = if table { &s.project.table(id).unwrap().dataset } else { &s.map().layer(id).unwrap().dataset };
            assert_eq!(after.fields, before.fields);
            assert_eq!(after.features.to_vec(), before.features.to_vec());
            assert_eq!(s.undo_depth(), depth);
            assert_eq!(s.redo_labels().collect::<Vec<_>>(), redo);
        }
        s.run("edit.addField", &p).unwrap();
        let after = if table { &s.project.table(id).unwrap().dataset } else { &s.map().layer(id).unwrap().dataset };
        assert_eq!(after.fields.len(), 2);
        assert!(after.features.rows().all(|row| row.values().len() == 2 && row.value(1).is_null()));
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn trace_memory_preflight_keeps_project_and_history_in_direct_and_background_runs() {
    use rustgis_data::{Coord, Dataset, Geometry, GeometryType, error::ErrorCode};
    if isolate_process_test_with(
        "tests::cancellation::trace_memory_preflight_keeps_project_and_history_in_direct_and_background_runs",
        &[(rustgis_data::memory::OVERRIDE, std::path::Path::new("16777216"))],
    ) {
        return;
    }
    assert_eq!(rustgis_data::memory::source(), "override");
    assert_eq!(rustgis_data::memory::planned(4096, 20_000_000, 1024), 4096);
    assert_eq!(rustgis_data::memory::planned(4096, 20_000_000, 256), 16_384);
    for background in [false, true] {
        let mut s = Session::new(Project::default());
        let mut lines = Dataset::new("lines", GeometryType::Polyline, vec![]);
        lines.push(Some(Geometry::Line(vec![vec![Coord::new(0., 0.), Coord::new(0.01, 0.)]])), vec![]);
        let network = s.map_mut().add_dataset(lines);
        let mut starts = Dataset::new("starts", GeometryType::Point, vec![]);
        for _ in 0..4097 {
            starts.push(Some(Geometry::Point(Coord::new(0., 0.))), vec![]);
        }
        let starts = s.map_mut().add_dataset(starts);
        s.run("layer.rename", &json!({"layer":network,"name":"renamed"})).unwrap();
        s.run("layer.rename", &json!({"layer":network,"name":"temporary"})).unwrap();
        assert!(s.undo());
        assert!(!s.undo.is_empty() && !s.redo.is_empty());
        // Tools take layers by name; a number there is a standalone table's id.
        let name = |id: u32| s.map().layer(id).map(|l| l.name.clone()).unwrap();
        let params = json!({"network":name(network),"starts":name(starts),"snapDistance":0});
        let p = json!({"tool":"traceNetwork","params":params});
        let run = |s: &mut Session, control: &std::sync::Arc<Control>| {
            if background { Kind::Tool.run(s, "traceNetwork", &params, control) } else { s.run("gp.run", &p) }
        };
        for (selected, detail) in [
            (None, "Trace Network: too many points. Select fewer points"),
            (Some(4096), "Trace Network: too many segments or points. Select a smaller network or fewer points"),
        ] {
            if let Some(n) = selected {
                s.run("select.rows", &json!({"layer":starts,"rows":(0..n).collect::<Vec<_>>()})).unwrap();
            }
            let before = contents(&s.project);
            let undo = history(&s);
            let error = run(&mut s, &Control::stoppable()).unwrap_err();
            assert_eq!(error, ErrorCode::MemoryBudgetExceeded.message(detail));
            // Whether a refused run is kept in GP history differs by path; no project data,
            // selection or Undo/Redo changes on either.
            let mut after = contents(&s.project);
            after.project["gp_history"] = before.project["gp_history"].clone();
            assert!(after == before);
            assert!(history(&s) == undo);
        }
        s.run("select.rows", &json!({"layer":starts,"rows":[0]})).unwrap();
        if background {
            let before = contents(&s.project);
            let undo = history(&s);
            let control = Control::new();
            control.cancel();
            let error = run(&mut s, &control).unwrap_err();
            assert!(error.contains("cancelled"), "{error}");
            assert_eq!(ErrorCode::from_message(&error), Some(ErrorCode::OperationCancelled));
            let mut after = contents(&s.project);
            after.project["gp_history"] = before.project["gp_history"].clone();
            assert!(after == before);
            assert!(history(&s) == undo);
        }
        run(&mut s, &Control::stoppable()).unwrap();
        assert_eq!(s.map().layers.len(), 3, "selected valid point retries successfully");
        assert!(s.project.gp_history.last().unwrap().ok);
        assert!(s.undo());
        assert_eq!(s.map().layers.len(), 2);
        assert!(s.redo());
        assert_eq!(s.map().layers.len(), 3);

        // Runtime planned-memory refusals during walk output: max_parts and projected vertex index.
        let mut chain = Dataset::new("chain", GeometryType::Polyline, vec![]);
        chain.push(Some(Geometry::Line(vec![(0..=500).map(|i| Coord::new(i as f64 * 0.0001, 0.)).collect()])), vec![]);
        let _ = s.map_mut().add_dataset(chain);
        s.run("select.rows", &json!({"layer":starts,"rows":(0..35).collect::<Vec<_>>()})).unwrap();
        let parts_params = json!({"network":"chain","starts":"starts","perStart":true,"snapDistance":0});
        let run_with = |s: &mut Session, params: &serde_json::Value| {
            if background {
                Kind::Tool.run(s, "traceNetwork", params, &Control::stoppable())
            } else {
                s.run("gp.run", &json!({"tool":"traceNetwork","params":params}))
            }
        };
        let before = contents(&s.project);
        let undo = history(&s);
        let err = run_with(&mut s, &parts_params).unwrap_err();
        assert_eq!(err, ErrorCode::MemoryBudgetExceeded.message("Trace Network: too many parts. Reduce the limit or combine starts"));
        let mut after = contents(&s.project);
        after.project["gp_history"] = before.project["gp_history"].clone();
        assert!(after == before);
        assert!(history(&s) == undo);

        let mut projected = Dataset::new("projected", GeometryType::Polyline, vec![]);
        projected.held_in = rustgis_data::raster::Crs::Epsg(32618);
        projected.crs = Some(projected.held_in);
        for r in 0..5 {
            let mut parts =
                vec![vec![Coord::new(500_000. + r as f64 * 1000., 4_500_000.), Coord::new(500_000. + (r + 1) as f64 * 1000., 4_500_000.)]];
            parts.extend((0..2000).map(|i| vec![Coord::new(500_000. + r as f64 * 10_000. + i as f64 + 1., 4_501_000.)]));
            projected.push(Some(Geometry::Line(parts)), vec![]);
        }
        let _ = s.map_mut().add_dataset(projected);
        let mut proj_starts = Dataset::new("proj_starts", GeometryType::Point, vec![]);
        proj_starts.held_in = rustgis_data::raster::Crs::Epsg(32618);
        proj_starts.crs = Some(proj_starts.held_in);
        for _ in 0..2 {
            proj_starts.push(Some(Geometry::Point(Coord::new(500_000., 4_500_000.))), vec![]);
        }
        let _ = s.map_mut().add_dataset(proj_starts);
        let proj_params = json!({"network":"projected","starts":"proj_starts","perStart":true,"snapDistance":0});
        let before = contents(&s.project);
        let undo = history(&s);
        let err = run_with(&mut s, &proj_params).unwrap_err();
        assert_eq!(
            err,
            ErrorCode::MemoryBudgetExceeded.message("Trace Network: too many projected vertices. Combine starts or use selection")
        );
        let mut after = contents(&s.project);
        after.project["gp_history"] = before.project["gp_history"].clone();
        assert!(after == before);
        assert!(history(&s) == undo);
    }
}

/// Boundary cancellation sweep for `layer.addSql` directly, in `task.run`, and in `script.run`,
/// gated directly on `duckdb::test_runs()` so PR CI's GDAL/DuckDB filter selects this test (#4846).
#[test]
fn duckdb_add_sql_cancelling_at_each_check_leaves_nothing_behind() {
    if !rustgis_data::source::duckdb::test_runs().unwrap() {
        return;
    }
    struct Dir(std::path::PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let dir = Dir(std::env::temp_dir().join(format!("rustgis-cancel-duckdb-sql-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&dir.0);
    std::fs::create_dir_all(&dir.0).unwrap();

    let s = world();
    let sql_p = json!({"sql": "SELECT ST_Point(1, 2) AS geom, 1 AS id", "name": "SqlPoint", "stream": false});
    exercise(&s, "layer.addSql", &sql_p, Kind::Read, &dir.0, true);

    let mut sql_task = Session::new(s.project.clone());
    sql_task
        .run(
            "task.new",
            &json!({
                "name": "SqlCancelTask",
                "steps": [
                    {"title": "Query", "command": "layer.addSql", "params": sql_p},
                    {"title": "Rename", "command": "layer.rename", "params": {"layer": "SqlPoint", "name": "SqlRenamed"}}
                ]
            }),
        )
        .unwrap();
    exercise(&sql_task, "task.run", &json!({"task": "SqlCancelTask"}), Kind::Read, &dir.0, true);
    exercise(&s, "script.run", &json!({"script": format!("layer.addSql {sql_p}")}), Kind::Read, &dir.0, true);
}

/// The tools that make a tile archive stop at each of their checks and hand over no file. (Not in
/// the sweep above: a file tool's cancelled run is kept in the history as one that failed.)
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn tile_archive_tools_stop_when_cancelled() {
    let mut fixture = world();
    fixture.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": dem_b64()})).unwrap();
    let dem = fixture.map().layers.iter().find(|l| l.is_raster()).unwrap().name.clone();
    struct Dir(std::path::PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let dir = Dir(std::env::temp_dir().join(format!("rustgis-cancel-archives-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&dir.0);
    std::fs::create_dir_all(&dir.0).unwrap();
    let path = dir.0.join("out.pmtiles");
    for (tool, input, webp) in
        [("vectorToPmtiles", "Rivers", false), ("rasterToPmtiles", dem.as_str(), false), ("rasterToPmtiles", dem.as_str(), true)]
    {
        let mut p = json!({"input": input, "minZoom": 6, "maxZoom": 8, "output": path.display().to_string()});
        if webp {
            p["format"] = json!("WebP");
        }
        let count = Control::cancelled_at_look(u64::MAX);
        Kind::Tool.run(&mut session(&fixture), tool, &p, &count).unwrap();
        assert!(path.exists(), "{tool}: no archive");
        std::fs::remove_file(&path).unwrap();
        assert!(count.looked() > 3, "{tool}: looked {} times", count.looked());
        for n in [1, count.looked() / 2, count.looked()] {
            let mut s = session(&fixture);
            let error = Kind::Tool.run(&mut s, tool, &p, &Control::cancelled_at_look(n)).unwrap_err();
            assert!(error.contains("was cancelled"), "{tool}, check {n}: {error}");
            assert!(s.file_outputs.is_empty(), "{tool}, check {n}: a file was handed over");
            assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 0, "{tool}, check {n}: a file was left");
        }
    }
}
