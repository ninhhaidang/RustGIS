//! Report and presentation commands and export notices.

use crate::common::layer_fixtures::with_raster;
use crate::common::temp_dir::Dir;
use crate::common::{new_session, world};
use rustgis_engine::{Project, Session};
use serde_json::{Value, json};

/// Whatever draws the map for someone says a layer drawn without its cast shadows, named by the
/// layer: the map's image, PDF and web map, and the exports of a layout, a presentation and a
/// report showing it. Drawn on the interface's thread, which doesn't wait for them, shadows still
/// being worked out are said too.
#[test]
fn every_drawing_of_the_map_says_a_layer_drawn_without_its_cast_shadows() {
    let mut s = with_raster();
    s.run("layer.zoomTo", &json!({"layer": "scene"})).unwrap();
    s.run("raster.symbology", &json!({"type": "shadedRelief", "shadow": 1})).unwrap();
    s.run("layout.new", &json!({"page": "a5", "template": "map"})).unwrap();
    s.run("presentation.new", &json!({"name": "Relief"})).unwrap();
    // First, as a PNG of the presentation is its first page.
    s.run("presentation.mapPage", &json!({"title": "Relief", "at": 0})).unwrap();
    assert_eq!(s.project.presentations[0].pages[0].kind.code(), "map");
    s.run("report.new", &json!({"layer": "Countries", "name": "Relief", "fields": ["name"], "where": "name LIKE 'F%'"})).unwrap();
    s.run("report.newTemplate", &json!({"report": "Relief"})).unwrap();
    // Read in place with only its overview held: no whole grid to trace.
    let rl = s.map_mut().layers.iter_mut().find_map(|l| l.raster.as_mut()).unwrap();
    rl.in_place = true;
    let mut r = (**rl.preview_ok("test fixture").unwrap()).clone();
    r.overview = Some((800, 600));
    rl.data = Some(rustgis_data::raster::LayerPixels::new(std::sync::Arc::new(r)));
    let unlit = Some(rustgis_data::loss::LossCode::DroppedReliefLight);
    let said =
        |s: &Session| s.notices.iter().filter(|n| n.loss() == unlit && n.text.contains("scene: its cast shadows aren't drawn")).count();
    let dir = Dir::new("cast-every");
    let path = |name: &str| dir.0.join(name).display().to_string();
    let draws: Vec<(&str, Box<dyn Fn(&mut Session)>)> = vec![
        ("map image", Box::new(|s| drop(rustgis_engine::cmd::share::map_png(s, Some(200.0), Some(150.0), None).unwrap()))),
        ("map PDF", Box::new(|s| drop(s.run("share.exportMap", &json!({"path": path("map.pdf"), "dpi": 72})).unwrap()))),
        (
            "map export",
            Box::new(|s| drop(s.run("share.exportMap", &json!({"path": path("map.png"), "width": 200, "height": 150})).unwrap())),
        ),
        ("web map", Box::new(|s| drop(rustgis_engine::cmd::sharing::share_bytes(s, "webMap", &json!({})).unwrap()))),
        ("layout PNG", Box::new(|s| drop(s.run("layout.export", &json!({"layout": 0, "path": path("page.png"), "dpi": 36})).unwrap()))),
        ("layout PDF", Box::new(|s| drop(s.run("layout.export", &json!({"layout": 0, "path": path("page.pdf"), "dpi": 36})).unwrap()))),
        ("presentation PDF", Box::new(|s| drop(s.run("presentation.export", &json!({"path": path("deck.pdf"), "dpi": 36})).unwrap()))),
        ("presentation PNG", Box::new(|s| drop(s.run("presentation.export", &json!({"path": path("deck.png"), "dpi": 36})).unwrap()))),
        (
            "report PDF",
            Box::new(|s| drop(s.run("report.export", &json!({"report": "Relief", "path": path("report.pdf"), "dpi": 36})).unwrap())),
        ),
    ];
    for (what, draw) in &draws {
        // A notice repeating the last one is kept once (two presentation exports in a row).
        s.notices.clear();
        draw(&mut s);
        assert!(said(&s) > 0, "{what}: {:?}", s.notices.iter().map(|n| &n.text).collect::<Vec<_>>());
    }
    // On the interface's thread a new sun's shadows aren't waited for: the image says so.
    let mut s = with_raster();
    s.run("layer.zoomTo", &json!({"layer": "scene"})).unwrap();
    s.run("raster.symbology", &json!({"type": "shadedRelief", "azimuth": 123, "shadow": 1})).unwrap();
    rustgis_engine::render::on_the_interface_thread();
    // Held before they trace, the shadows are still to come whatever the computer's speed.
    let hold = rustgis_engine::map::raster::hold_cast_shadows();
    rustgis_engine::cmd::share::map_png(&mut s, Some(200.0), Some(150.0), None).unwrap();
    assert!(
        s.notices.iter().any(|n| n.text.contains("still being worked out")),
        "{:?}",
        s.notices.iter().map(|n| &n.text).collect::<Vec<_>>()
    );
    // A file exported there (a script's, or while a style's view loads) says it was written
    // without them, a GeoTIFF too.
    for (azimuth, name) in [(124, "here.png"), (125, "here.tif")] {
        s.run("raster.symbology", &json!({"type": "shadedRelief", "azimuth": azimuth, "shadow": 1})).unwrap();
        s.notices.clear();
        let path = path(name);
        s.run("share.exportMap", &json!({"path": path, "width": 200, "height": 150})).unwrap();
        let texts: Vec<_> = s.notices.iter().map(|n| (n.loss(), &n.text)).collect();
        assert!(
            texts.iter().any(|(loss, t)| *loss == unlit && t.starts_with(&path) && t.contains("still being worked out")),
            "{name}: {texts:?}"
        );
    }
    drop(hold);
}

/// What a report's limits leave out is said where it is and once by its export, with counts; a
/// report within them says nothing (#2008).
#[test]
fn a_report_says_what_its_limits_leave_out() {
    use rustgis_data::loss::LossCode;
    use rustgis_map::report::Block;
    let dir = std::env::temp_dir().join(format!("rustgis-report-limits-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let point =
        |properties: Value| json!({"type": "Feature", "properties": properties, "geometry": {"type": "Point", "coordinates": [0, 0]}});
    let file = |features: Vec<Value>| json!({"type": "FeatureCollection", "features": features}).to_string();
    for (n, attached, categories) in [(3, 2, 25), (203, 53, 30)] {
        let mut s = new_session(Project::default());
        let files: Vec<String> = (0..attached).map(|i| format!("f{i}.txt")).collect();
        let sites = (0..categories).map(|i| point(json!({"site": format!("s{i}"), "files": files.join(";")}))).collect();
        s.run("layer.addDataText", &json!({"fileName": "sites.geojson", "text": file(sites)})).unwrap();
        let visits = (0..n).map(|i| point(json!({"site": "s0", "visit": i}))).collect();
        s.run("layer.addDataText", &json!({"fileName": "visits.geojson", "text": file(visits)})).unwrap();
        s.run(
            "data.relate",
            &json!({"name": "Visits", "origin": "sites", "originKey": "site", "destination": "visits", "destinationKey": "site"}),
        )
        .unwrap();
        s.run("report.new", &json!({"layer": "sites", "name": "Sites"})).unwrap();
        s.run("report.subreport", &json!({"relationship": "Visits"})).unwrap();
        s.run("report.chart", &json!({"category": "site"})).unwrap();
        s.project.reports[0].attachments_field = Some("files".into());
        let doc = rustgis_engine::cmd::report::build(&s, 0).unwrap();
        let texts: Vec<&String> = doc.blocks.iter().filter_map(|b| if let Block::Text(t) = b { Some(t) } else { None }).collect();
        let title = doc.blocks.iter().find_map(|b| if let Block::Chart { title, .. } = b { Some(title.as_str()) } else { None }).unwrap();
        let mark = s.notice_mark();
        s.run("report.export", &json!({"path": dir.join("sites.pdf").to_str().unwrap(), "dpi": 72})).unwrap();
        let said: Vec<_> =
            s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedOverLimit)).map(|n| n.text.clone()).collect();
        if n == 3 {
            assert!(said.is_empty() && title == "Records by site", "{said:?} {title}");
            continue;
        }
        assert!(texts.iter().any(|t| *t == "and 3 more in Visits"), "{texts:?}");
        assert_eq!(title, "Records by site (the 25 largest of 30)");
        assert!(doc.blocks.iter().any(|b| matches!(b, Block::Attachments(names) if names.len() == 51 && names[50] == "and 3 more")));
        assert_eq!(said.len(), 1, "{said:?}");
        for part in ["3 related record(s)", "5 chart categories", "90 attachment(s)"] {
            assert!(said[0].contains(part), "{part}: {said:?}");
        }
        // A short page draws fewer bars, and says so.
        s.project.reports[0].height = 100.0;
        let doc = rustgis_engine::cmd::report::build(&s, 0).unwrap();
        let short =
            doc.blocks.iter().find_map(|b| if let Block::Chart { title, bars } = b { Some((title.as_str(), bars.len())) } else { None });
        let (title, bars) = short.unwrap();
        assert!(bars < 25 && title == format!("Records by site (the {bars} largest of 30)"), "{title} {bars}");
        // Appended to a tall report, its chart is drawn on that one's pages, with room for 25; and a
        // report that matches no record has no bars, and says nothing.
        s.run("report.new", &json!({"layer": "sites", "name": "Whole"})).unwrap();
        s.project.reports[1].where_clause = "site = 'nowhere'".into();
        s.project.reports[1].sections.push(rustgis_map::report::Section::Related { report: "Sites".into() });
        s.project.reports[1].chart = s.project.reports[0].chart.clone();
        let doc = rustgis_engine::cmd::report::build(&s, 1).unwrap();
        let charts: Vec<_> = doc
            .blocks
            .iter()
            .filter_map(|b| if let Block::Chart { title, bars } = b { Some((title.as_str(), bars.len())) } else { None })
            .collect();
        assert_eq!(charts, [("Records by site", 0), ("Records by site (the 25 largest of 30)", 25)]);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// A report draws 500 pictures and says how many more its records name, on its page and in its
/// export; one within the limit, and one with no picture field, say nothing.
#[test]
fn a_report_says_the_pictures_past_its_limit() {
    use base64::Engine;
    use rustgis_data::loss::LossCode;
    use rustgis_map::report::Block;
    let png = rustgis_engine::render::Pixmap::new(1, 1).unwrap().encode_png().unwrap();
    let png = base64::engine::general_purpose::STANDARD.encode(png);
    let path = std::env::temp_dir().join(format!("rustgis-report-many-pictures-{}.pdf", std::process::id()));
    for (n, field, more) in [(503, Some("photo"), 3), (2, Some("photo"), 0), (503, None, 0)] {
        let mut s = new_session(Project::default());
        // The last record names no picture, so it isn't counted.
        let sites: Vec<Value> = (0..=n)
            .map(|i| json!({"type": "Feature", "properties": {"photo": if i < n { png.as_str() } else { "none taken" }}, "geometry": {"type": "Point", "coordinates": [0, 0]}}))
            .collect();
        let text = json!({"type": "FeatureCollection", "features": sites}).to_string();
        s.run("layer.addDataText", &json!({"fileName": "sites.geojson", "text": text})).unwrap();
        s.run("report.new", &json!({"layer": "sites", "name": "Sites"})).unwrap();
        s.project.reports[0].picture_field = field.map(String::from);
        let doc = rustgis_engine::cmd::report::build(&s, 0).unwrap();
        let on_page = doc.blocks.iter().filter(|b| matches!(b, Block::Text(t) if t.contains("picture(s)"))).count();
        assert_eq!(on_page, usize::from(more > 0));
        assert_eq!(doc.blocks.iter().filter(|b| matches!(b, Block::Picture { .. })).count(), if field.is_some() { n - more } else { 0 });
        let mark = s.notice_mark();
        s.run("report.export", &json!({"path": path, "dpi": 72})).unwrap();
        let said: Vec<_> =
            s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedOverLimit)).map(|n| n.text.clone()).collect();
        if more > 0 {
            assert!(said.len() == 1 && said[0].contains("3 picture(s) past"), "{said:?}");
        } else {
            assert!(said.is_empty(), "{said:?}");
        }
    }
    std::fs::remove_file(path).unwrap();
}

/// A presentation says nothing of a layer whose source had failed when none of its pages shows that
/// layer's map, and isn't written without it when one does.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_presentation_reports_failed_layers_of_the_maps_it_shows() {
    let mut s = world();
    let dir = std::env::temp_dir().join(format!("rustgis-deck-failed-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let shp = dir.join("sites.shp");
    s.run("share.exportLayer", &json!({"layer": "Cities", "path": shp})).unwrap();
    s.run("layer.addData", &json!({"path": shp, "name": "gone", "stream": true})).unwrap();
    for part in ["shp", "shx", "dbf", "prj"] {
        std::fs::remove_file(shp.with_extension(part)).unwrap();
    }
    s.map_mut().layers.iter_mut().find(|l| l.name == "gone").unwrap().source.as_mut().unwrap().error = Some("gone".into());
    s.notice_landed_rasters();
    s.run("presentation.new", &json!({"name": "Deck"})).unwrap();
    let deck = json!({"path": dir.join("deck.pdf"), "dpi": 48});
    let mark = s.notice_mark();
    s.run("presentation.export", &deck).unwrap();
    assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("gone")), "a title page shows no map: {:?}", s.notices_since(mark));
    s.run("presentation.mapPage", &json!({})).unwrap();
    let e = s.run("presentation.export", &deck).unwrap_err();
    assert!(e.contains("gone: could not read"), "{e}");
    std::fs::remove_dir_all(&dir).unwrap();
}
