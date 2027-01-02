//! Georeferencing exported layout frames.

use crate::common::world;
use rustgis_engine::Session;
use serde_json::json;

/// A layout's PDF georeferences its map frames (#1191): each as an ISO 32000 viewport with its
/// corners and its map's coordinate system, so that the frame's corners, taken back to the map,
/// make the frame's rectangle. A tilted frame is left out, and said.
#[test]
fn a_layout_pdf_georeferences_its_map_frames() {
    let mut s = world();
    s.run("map.projection", &json!({"type": "EPSG:31983"})).unwrap();
    s.run("layout.new", &json!({"page": "a4", "orientation": "landscape", "template": "map"})).unwrap();
    let frame = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "mapFrame").unwrap().clone();
    s.run("layout.update", &json!({"element": frame.id, "center": [-45.0, -20.0], "scale": 2_000_000.0})).unwrap();
    let path = std::env::temp_dir().join(format!("rustgis-geopdf-{}.pdf", std::process::id()));
    let export = |s: &mut Session| {
        let mark = s.notice_mark();
        s.run("layout.export", &json!({"path": path, "dpi": 72})).unwrap();
        let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        (String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned(), said)
    };
    let (pdf, said) = export(&mut s);
    assert!(pdf.starts_with("%PDF-1.7") && pdf.contains("/ExtensionLevel 3"), "{}", &pdf[..20]);
    assert!(pdf.contains("/VP [<< /Type /Viewport") && pdf.contains("/Subtype /GEO"));
    assert!(pdf.contains("/GCS << /Type /PROJCS /WKT (PROJCS[") && pdf.contains("/EPSG 31983 >>"), "{pdf}");
    assert!(!said.iter().any(|t| t.contains("georeference")), "{said:?}");
    // The corners, back on the map, are the frame's rectangle: its top and bottom level, its
    // sides upright, and as wide as the frame at its scale.
    let gpts = pdf.split("/GPTS [").nth(1).and_then(|r| r.split(']').next()).unwrap();
    let n: Vec<f64> = gpts.split_whitespace().map(|v| v.parse().unwrap()).collect();
    assert_eq!(n.len(), 8, "{gpts}");
    let m: Vec<rustgis_geom::Coord> = n.chunks(2).map(|c| s.map().to_map(rustgis_geom::Coord::new(c[1], c[0])).unwrap()).collect();
    let (tl, tr, br, bl) = (m[0], m[1], m[2], m[3]);
    assert!((tl.y - tr.y).abs() < 0.01 && (bl.y - br.y).abs() < 0.01, "{m:?}");
    assert!((tl.x - bl.x).abs() < 0.01 && (tr.x - br.x).abs() < 0.01, "{m:?}");
    let wide = frame.w / 1000.0 * 2_000_000.0;
    assert!(((tr.x - tl.x) / wide - 1.0).abs() < 1e-3, "{} m for {wide} m", tr.x - tl.x);
    assert!(tl.y > bl.y, "north up");
    // Tilted, it shows no flat map to measure on: left out, and said.
    s.run("layout.update", &json!({"element": frame.id, "pitch": 30})).unwrap();
    let (pdf, said) = export(&mut s);
    // (PDF 1.5 for its layers, #1815.)
    assert!(pdf.starts_with("%PDF-1.5") && !pdf.contains("/VP ["));
    assert!(said.iter().any(|t| t == &format!("The PDF doesn't georeference 1 map frame ({}: it is tilted)", frame.name)), "{said:?}");
    // A world projection (Winkel Tripel) is written as WKT too.
    s.run("layout.update", &json!({"element": frame.id, "pitch": 0})).unwrap();
    s.run("map.projection", &json!({"type": "winkelTripel"})).unwrap();
    let (pdf, said) = export(&mut s);
    assert!(pdf.contains("/GCS << /Type /PROJCS /WKT (PROJCS[") && pdf.contains("PROJECTION[\"Winkel_Tripel\"]"), "{pdf}");
    assert!(!said.iter().any(|t| t.contains("georeference")), "{said:?}");
    // A projection with no WKT form (the GOES-16 fixed grid): at a large scale its corners in
    // longitude/latitude put every place within half a millimetre, so it is georeferenced by
    // them, and said; at a small one they wouldn't, so it is left out: no viewports.
    s.run("map.projection", &json!({"type": "ESRI:102498"})).unwrap();
    s.run("layout.update", &json!({"element": frame.id, "center": [-60.0, -10.0], "scale": 50_000.0})).unwrap();
    let (pdf, said) = export(&mut s);
    assert!(pdf.contains("/GCS << /Type /GEOGCS /WKT (GEOGCS[") && pdf.contains("/EPSG 4326 >>"), "{said:?}");
    let corners = said.iter().find(|t| t.starts_with("The PDF georeferences 1 map frame by its corners"));
    assert!(corners.is_some_and(|t| t.ends_with(&format!("({})", frame.name))), "{said:?}");
    let record_id = s.notices_since(0).iter().rev().find(|n| n.text.starts_with("The PDF georeferences")).unwrap().record().unwrap();
    let level = s.diagnostics.records().iter().find(|record| record.id == record_id).unwrap().severity;
    assert_eq!(level, rustgis_data::diagnostics::Severity::Info, "information, not a warning");
    s.run("layout.update", &json!({"element": frame.id, "scale": 10_000_000.0})).unwrap();
    let (pdf, said) = export(&mut s);
    assert!(!pdf.contains("/Subtype /GEO") && !pdf.contains("/VP ["), "nothing to measure in, no viewports");
    assert!(said.iter().any(|t| t.contains("its corners alone would put places more than 0.5 mm off")), "{said:?}");
    // Turned off, nothing is georeferenced and nothing said.
    s.run("map.projection", &json!({"type": "EPSG:31983"})).unwrap();
    s.run("layout.update", &json!({"element": frame.id, "center": [-45.0, -20.0], "scale": 2_000_000.0})).unwrap();
    let mark = s.notice_mark();
    s.run("layout.export", &json!({"path": path, "dpi": 72, "georeference": false})).unwrap();
    let plain = String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned();
    assert!(plain.starts_with("%PDF-1.5") && !plain.contains("/VP ["), "1.5 for its layers (#1815)");
    assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("georeference")));
    // On SAD69 (shifted from WGS 84) the corners are on SAD69, tens of metres from WGS 84's, and
    // moved as PROJ moves them: EPSG:4326 to EPSG:4618 takes this corner (-46.888358 E,
    // -18.436173 N) 0.000447° east and 0.000468° north (QGIS 3.32.1's gdaltransform).
    s.run("map.projection", &json!({"type": "EPSG:29193"})).unwrap();
    let (pdf, _) = export(&mut s);
    let gpts = pdf.split("/GPTS [").nth(1).and_then(|r| r.split(']').next()).unwrap();
    let n: Vec<f64> = gpts.split_whitespace().map(|v| v.parse().unwrap()).collect();
    let frame_now = s.project.layouts[0].element(frame.id).unwrap().clone();
    let rustgis_map::layout::ElementKind::MapFrame { center, scale, .. } = &frame_now.kind else { panic!() };
    let cam = rustgis_map::layout::frame_camera(s.map(), *center, *scale, 0.0, 0.0);
    let wgs84 = s
        .map()
        .to_lonlat(cam.to_map(0.0, 0.0, frame.w * rustgis_map::layout::PT_PER_MM, frame.h * rustgis_map::layout::PT_PER_MM))
        .unwrap();
    let moved = ((n[1] - wgs84.x) * 104_600.0).hypot((n[0] - wgs84.y) * 110_600.0);
    assert!(pdf.contains("/EPSG 29193 >>") && moved > 10.0 && moved < 200.0, "{moved} m");
    let off = ((n[1] - wgs84.x - 0.000_447) * 104_600.0).hypot((n[0] - wgs84.y - 0.000_468) * 110_600.0);
    assert!(off < 10.0, "{off} m from PROJ's shift");
    // Across 180° in Web Mercator, a corner comes back on the other side of the world: left out.
    s.run("map.projection", &json!({"type": "mercator"})).unwrap();
    s.run("layout.update", &json!({"element": frame.id, "center": [180.0, 0.0]})).unwrap();
    let (pdf, said) = export(&mut s);
    assert!(!pdf.contains("/VP ["), "nothing georeferenced");
    assert!(said.iter().any(|t| t.contains("crosses its projection's edge (the 180° meridian)")), "{said:?}");
    // Another body's map isn't given an Earth system.
    s.run("layout.update", &json!({"element": frame.id, "center": [-45.0, -20.0]})).unwrap();
    s.run("map.body", &json!({"name": "mars", "basemap": false})).unwrap();
    let (pdf, said) = export(&mut s);
    assert!(!pdf.contains("/VP ["));
    assert!(said.iter().any(|t| t.contains("it is on another body than the Earth")), "{said:?}");
    let _ = std::fs::remove_file(&path);
}
