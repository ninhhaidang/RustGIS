//! Layout publication and document export.

use crate::common::layer_fixtures::{grid_fgb, view_of, with_raster};
use crate::common::{new_session, world};
use rustgis_engine::{Project, Session};
use serde_json::{Value, json};

/// A map export that draws a layer without its cast shadows says so, as such (not as a tile layer
/// that failed), in a PNG, a GeoTIFF and the app's map image alike; one with nothing missing says
/// nothing.
#[test]
fn a_map_export_says_a_layer_drawn_without_its_cast_shadows() {
    let mut s = with_raster();
    s.run("layer.zoomTo", &json!({"layer": "scene"})).unwrap();
    s.run("raster.symbology", &json!({"type": "shadedRelief", "shadow": 1})).unwrap();
    let dir = std::env::temp_dir().join(format!("rustgis-cast-notice-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let said =
        |s: &Session| s.notices.iter().filter(|n| n.text.contains("cast shadows aren't drawn")).map(|n| n.text.clone()).collect::<Vec<_>>();
    s.run("share.exportMap", &json!({"path": dir.join("clean.png").display().to_string(), "width": 200, "height": 150})).unwrap();
    assert!(said(&s).is_empty(), "{:?}", said(&s));
    // Read in place with only its overview held: no whole grid to trace.
    let rl = s.map_mut().layers.iter_mut().find_map(|l| l.raster.as_mut()).unwrap();
    rl.in_place = true;
    let mut r = (**rl.preview_ok("test fixture").unwrap()).clone();
    r.overview = Some((800, 600));
    rl.data = Some(rustgis_data::raster::LayerPixels::new(std::sync::Arc::new(r)));
    for name in ["shadowless.png", "shadowless.tif"] {
        let before = said(&s).len();
        s.run("share.exportMap", &json!({"path": dir.join(name).display().to_string(), "width": 200, "height": 150})).unwrap();
        let now = said(&s);
        assert_eq!(now.len(), before + 1, "{name}: {now:?}");
        let last = now.last().unwrap();
        assert!(last.contains("scene: its cast shadows aren't drawn") && last.contains("read in place"), "{name}: {last}");
        assert!(!last.contains("tile layer"), "{name}: {last}");
        let coded = s.notices.iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedReliefLight)).count();
        assert_eq!(coded, now.len(), "{name}: each with its code, for --strict");
    }
    // The app's Capture To Clipboard and Export Map download (`map_png`) say it too.
    let before = said(&s).len();
    rustgis_engine::cmd::share::map_png(&mut s, Some(200.0), Some(150.0), None).unwrap();
    assert_eq!(said(&s).len(), before + 1, "{:?}", said(&s));
    std::fs::remove_dir_all(&dir).ok();
}

/// `layout.publication` over a streamed layer: the frame's view is read for its legend, which lists
/// the layer; undone, the layout goes and the layer is streaming from its source as before,
/// reading a view again when one is drawn.
#[test]
fn a_publication_layout_over_a_streamed_layer_is_undone() {
    let path = grid_fgb("publication", 30);
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true})).unwrap();
    let r = s.run("layout.publication", &json!({"extent": [0, 0, 20, 20], "author": ""})).unwrap();
    assert!(s.project.layouts[0].elements.iter().any(|e| e.name == "Legend"), "the read layer is listed: {r}");
    s.run("edit.undo", &json!(null)).unwrap();
    assert!(s.project.layouts.is_empty());
    let l = &s.map().layers[0];
    assert!(l.source.as_ref().is_some_and(|src| src.error.is_none()), "still streaming from its source");
    let v = view_of(&mut s, rustgis_geom::Extent::new(0.0, 0.0, 20.0, 20.0));
    rustgis_engine::render::render_png(s.map_mut(), &v).unwrap();
    assert!(!s.map().layers[0].dataset.features.is_empty(), "it reads the view again");
    let _ = std::fs::remove_file(path);
}

/// A map's PDF holds the whole view: one too large for its dpi is drawn at the most that fits,
/// said with its code, as is a map too large to keep as vectors, drawn as one picture. One within
/// both limits says nothing (#2008).
#[test]
fn a_map_pdf_past_its_limits_holds_the_whole_view_and_says_so() {
    use rustgis_data::loss::LossCode::{ApproximatedPictured, ApproximatedResolution};
    let mut s = world();
    let path = std::env::temp_dir().join(format!("rustgis-map-limits-{}.pdf", std::process::id()));
    let mut export = |width: u32, bytes: Option<usize>| {
        let p = json!({"path": path, "width": width, "height": 100, "dpi": 300});
        let mark = s.notice_mark();
        match bytes {
            Some(bytes) => rustgis_render::testing::with_drawing_limit(bytes, || s.run("share.exportMap", &p)),
            None => s.run("share.exportMap", &p),
        }
        .unwrap();
        let said = s.notices_since(mark).iter().filter(|n| matches!(n.loss(), Some(ApproximatedPictured | ApproximatedResolution)));
        let said: Vec<_> = said.map(|n| (n.loss().unwrap(), n.text.clone())).collect();
        (said, String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned())
    };
    assert_eq!(export(1000, None).0, []);

    // 3000 points at 300 dpi would be 9375 pixels, past what a side holds: 262 dpi is within it.
    let (said, _) = export(3000, None);
    assert!(matches!(&said[..], [(ApproximatedResolution, text)] if text.contains("at 262 dpi, not 300")), "{said:?}");
    // As a picture it has as many pixels, both sides at one scale.
    let (said, pdf) = export(3000, Some(200));
    assert!(
        matches!(&said[..], [(ApproximatedResolution, _), (ApproximatedPictured, text)] if text.contains("one picture at 262 dpi")),
        "{said:?}"
    );
    let side = |key: &str| pdf.split(key).nth(1).and_then(|t| t.split_whitespace().next()?.parse::<u32>().ok()).unwrap();
    assert_eq!((side("/Width "), side("/Height ")), (8188, 273));
    let _ = std::fs::remove_file(&path);
}

/// A layout's PDF has layers (#1815): each element an optional content group named after it,
/// its map frame's map layers and their labels inside the frame's; the GeoPDF viewports stay.
/// `"pdf": {"layers": false}` leaves them out, a bad value is refused, and a layout with no map
/// has its elements' layers alone.
#[test]
fn a_layout_pdf_has_its_elements_and_map_layers_as_layers() {
    let mut s = world();
    s.run("labels.field", &json!({"layer": "Countries", "field": "name"})).unwrap();
    s.run("layout.new", &json!({"page": "a4", "orientation": "landscape", "template": "map"})).unwrap();
    s.run("layout.addElement", &json!({"kind": "text", "text": "Uso (rascunho)"})).unwrap();
    let path = std::env::temp_dir().join(format!("rustgis-layers-{}.pdf", std::process::id()));
    let export = |s: &mut Session, extra: Value| {
        let mut p = json!({"path": path, "dpi": 72});
        if let (Some(p), Some(extra)) = (p.as_object_mut(), extra.as_object()) {
            p.extend(extra.clone());
        }
        s.run("layout.export", &p).map(|_| String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned())
    };
    let pdf = export(&mut s, json!({})).unwrap();
    let name = |n: &str| format!("<< /Type /OCG /Name {} >>", literal_pdf(n));
    let id = |pdf: &str, n: &str| {
        let at = pdf.find(&name(n)).unwrap_or_else(|| panic!("no layer {n}"));
        pdf[..at].rsplit("endobj\n").next().and_then(|o| o.split(' ').next()).map(str::to_string).unwrap()
    };
    let layout = s.project.layouts[0].clone();
    for e in layout.elements.iter().filter(|e| e.visible) {
        let n = if e.name.trim().is_empty() { e.kind.code().to_string() } else { e.name.clone() };
        assert!(pdf.contains(&name(&n)), "element {n}");
    }
    let frame = layout.elements.iter().find(|e| e.kind.code() == "mapFrame").unwrap();
    let (f, countries, labels) = (id(&pdf, &frame.name), id(&pdf, "Countries"), id(&pdf, "Labels: Countries"));
    let order = pdf.split("/Order [").nth(1).unwrap();
    let inner = order.split(&format!("{f} 0 R [")).nth(1).unwrap_or_else(|| panic!("the frame's layers nest in it: {order}"));
    let inner = inner.split(']').next().unwrap();
    assert!(inner.contains(&format!("{countries} 0 R")) && inner.contains(&format!("{labels} 0 R")), "{inner}");
    assert!(pdf.contains("/VP [<< /Type /Viewport"), "still a GeoPDF");
    // Without layers, and refused values.
    let plain = export(&mut s, json!({"pdf": {"layers": false}})).unwrap();
    assert!(!plain.contains("/OCProperties") && !plain.contains("/Type /OCG") && plain.contains("/VP [<< /Type /Viewport"));
    for bad in [json!({"pdf": {"layers": "no"}}), json!({"pdf": false}), json!({"pdf": {"layer": false}})] {
        let err = export(&mut s, bad.clone()).unwrap_err();
        assert!(err.contains("pdf"), "{bad}: {err}");
    }
    // A layout with no map: its elements' layers, one each.
    let mut s = new_session(Project::default());
    s.run("layout.new", &json!({"page": "a4"})).unwrap();
    s.project.layouts[0].elements.retain(|e| e.kind.code() != "mapFrame");
    s.run("layout.addElement", &json!({"kind": "text", "text": "Só texto"})).unwrap();
    let added = s.project.layouts[0].elements.last().map(|e| e.name.clone()).unwrap();
    let pdf = export(&mut s, json!({})).unwrap();
    let drawn = s.project.layouts[0].elements.iter().filter(|e| e.visible).count();
    assert!(pdf.contains(&name(&added)) && pdf.contains("/OCProperties") && !pdf.contains("/VP ["), "{added}");
    assert!(pdf.matches("/Type /OCG").count() <= drawn && !pdf.contains("Labels:"), "{drawn}");
    let _ = std::fs::remove_file(&path);
}

/// `s` as a PDF text string, as the PDF writer writes names: ASCII in parentheses, its
/// parentheses and backslashes escaped, anything else UTF-16BE hex.
fn literal_pdf(s: &str) -> String {
    if s.is_ascii() {
        let escaped: String = s.chars().flat_map(|c| if matches!(c, '(' | ')' | '\\') { vec!['\\', c] } else { vec![c] }).collect();
        format!("({escaped})")
    } else {
        format!("<FEFF{}>", s.encode_utf16().map(|u| format!("{u:04X}")).collect::<String>())
    }
}

#[test]
fn publication_legend_checks_each_graticule_interval() {
    use rustgis_map::layout::ElementKind;
    let path = std::env::temp_dir().join(format!("rustgis-legend-grid-{}.geojson", std::process::id()));
    let check = |grid: serde_json::Value, alpha: u8| {
        let mut s = new_session(Project::default());
        s.run("layer.addData", &json!({"path": path, "name": "area"})).unwrap();
        s.run("layout.publication", &json!({"grid": grid})).unwrap();
        let layout = s.project.layouts.last().unwrap();
        let legend = layout.elements.iter().find(|e| e.name == "Legend Box").unwrap();
        let ElementKind::Rectangle { fill, .. } = &legend.kind else { panic!("expected a legend rectangle") };
        assert_eq!(fill.a(), alpha, "{grid}");
    };
    let square = |west: f64, south: f64, east: f64, north: f64| {
        let ring = json!([[west, south], [east, south], [east, north], [west, north], [west, south]]);
        let feature = json!({"type":"Feature", "properties":{}, "geometry":{"type":"Polygon", "coordinates":[ring]}});
        let data = json!({"type":"FeatureCollection", "features":[feature]});
        std::fs::write(&path, data.to_string()).unwrap();
    };
    square(-45.0, -21.0, -44.0, -20.0);
    // The legend spans no whole degree. Tenths on either axis cross it.
    for (grid, alpha) in [
        (json!({"step": 1, "stepY": 0.1}), 225),
        (json!({"step": 0.1, "stepY": 1}), 225),
        (json!({"step": 0.1}), 225),
        // At half degrees only the meridian at 45.5 W crosses the legend.
        (json!({"step": 1, "stepY": 0.5}), 0),
        (json!({"step": 0.5, "stepY": 1}), 225),
        (json!({"step": 1}), 0),
        (json!("none"), 0),
    ] {
        check(grid, alpha);
    }
    // At 1:1500 the rendered parallel at 21.930 S crosses the legend only at the renderer's minimum interval.
    square(-45.5, -21.92909, -45.499, -21.92809);
    check(json!({"step": 0.001, "stepY": 0.0009}), 225);
    std::fs::remove_file(path).unwrap();
}
