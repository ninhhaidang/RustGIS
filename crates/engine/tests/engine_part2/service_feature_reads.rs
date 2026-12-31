use crate::{common::new_session, ogc_server};
use rustgis_engine::{Project, Session};
use serde_json::{Value, json};

#[path = "../../../../tests/support/esripbf.rs"]
mod esripbf_answers;

#[cfg(not(target_arch = "wasm32"))]
use crate::common::picture_fixture::gif_base64;

/// An ArcGIS layer's description is read first: a layer that pages is read in pages ordered by its
/// object ids, from the start, and its query as it is (whose first page, in the server's own
/// order, may hold other features than the ordered first: Hawaii's zoning did) isn't fetched; a
/// layer that can't page keeps its first page, and says so.
#[test]
fn arcgis_features_read_past_the_record_limit() {
    use ogc_server::{Route, Server, arcgis_layer, arcgis_page};
    let q = "where=1%3D1&outFields=*&returnGeometry=true&outSR=4326&f=geojson";
    let parcels = "/arcgis/rest/services/P/MapServer/0";
    let page = |offset: u32| format!("{parcels}/query?{q}&resultOffset={offset}&resultRecordCount=2&orderByFields=OBJECTID");
    let server = Server::new(vec![
        // The first page in the server's own order: two of the five, not the ordered first two
        // (never asked for).
        Route::new(&format!("{parcels}/query?{q}"), &arcgis_page(&[3, 0], true)),
        Route::new(parcels, &arcgis_layer(2, true)),
        Route::new(&page(0), &arcgis_page(&[0, 1], true)),
        Route::new(&page(2), &arcgis_page(&[2, 3], true)),
        Route::new(&page(4), &arcgis_page(&[4], false)),
        Route::new("/arcgis/rest/services/P/MapServer/1/query", &arcgis_page(&[0, 1], true)),
        Route::new("/arcgis/rest/services/P/MapServer/1", &arcgis_layer(2, false)),
    ]);
    let service = r#"{"currentVersion": 11.5, "maxRecordCount": 2, "layers": [{"id": 0, "name": "Parcels"}, {"id": 1, "name": "Zoning"}]}"#;
    let url = format!("{}/arcgis/rest/services/P/MapServer", server.base);
    let mut s = new_session(Project::default());
    let r = s.run("service.add", &json!({"url": url, "layer": "Parcels", "text": service})).unwrap();
    assert_eq!(r["features"], 5);
    let ids: Vec<_> = s.map().layer_by_name("Parcels").unwrap().dataset.features.iter().map(|f| f.attrs[0].as_f64()).collect();
    assert_eq!(ids, [Some(0.0), Some(1.0), Some(2.0), Some(3.0), Some(4.0)]);
    assert!(!s.notices.iter().any(|n| n.text.contains("aren't read")), "{:?}", s.notices.iter().map(|n| &n.text).collect::<Vec<_>>());
    let r = s.run("service.add", &json!({"url": url, "layer": "Zoning", "text": service})).unwrap();
    assert_eq!(r["features"], 2);
    assert!(s.notices.iter().any(|n| n.text.starts_with("Zoning: ") && n.text.contains("record limit")));
    // The description, then the pages from the start; a layer that can't page, its description,
    // then its query as it is.
    let asked: Vec<_> = server
        .requests()
        .iter()
        .map(|r| {
            let offset = r.query.iter().find(|(k, _)| k == "resultOffset").map(|(_, v)| v.clone());
            (r.path.trim_start_matches("/arcgis/rest/services/P/MapServer").to_string(), offset)
        })
        .collect();
    let at = |path: &str, offset: Option<&str>| (path.to_string(), offset.map(str::to_string));
    assert_eq!(
        asked,
        [
            at("/0", None),
            at("/0/query", Some("0")),
            at("/0/query", Some("2")),
            at("/0/query", Some("4")),
            at("/1", None),
            at("/1/query", None)
        ]
    );
}

/// `layer.addUrl` with `"service": true` and no app to leave it to (the CLI, a script, a task)
/// reads an ArcGIS query as `service.add` does: its description, then its pages from the start,
/// not its first answer cut at the record limit; the layer is known by the address and drawn as
/// the description says (#1144).
#[test]
fn a_service_query_added_by_address_is_read_in_pages_without_the_app() {
    use ogc_server::{Route, Server, arcgis_page};
    let q = "where=1%3D1&outFields=*&returnGeometry=true&outSR=4326&f=geojson";
    let blocks = "/arcgis/rest/services/B/MapServer/0";
    let page = |offset: u32| format!("{blocks}/query?{q}&resultOffset={offset}&resultRecordCount=2&orderByFields=OBJECTID");
    let square = json!({"type": "esriSMS", "style": "esriSMSSquare", "color": [230, 0, 0, 255], "size": 10});
    let described = json!({"currentVersion": 11.5, "maxRecordCount": 2, "hasZ": false, "hasM": false, "advancedQueryCapabilities": {"supportsPagination": true},
        "fields": [{"name": "OBJECTID", "type": "esriFieldTypeOID"}], "drawingInfo": {"renderer": {"type": "simple", "symbol": square}}})
    .to_string();
    let server = Server::new(vec![
        // The query as it is: its first answer, cut at the record limit (never asked for).
        Route::new(&format!("{blocks}/query?{q}"), &arcgis_page(&[3, 0], true)),
        Route::new(blocks, &described),
        Route::new(&page(0), &arcgis_page(&[0, 1], true)),
        Route::new(&page(2), &arcgis_page(&[2, 3], true)),
        Route::new(&page(4), &arcgis_page(&[4], false)),
    ]);
    let url = format!("{}{blocks}/query?{q}", server.base);
    let mut s = new_session(Project::default());
    s.run("layer.addUrl", &json!({"url": url, "name": "Blocks", "service": true})).unwrap();
    let layer = s.map().layer_by_name("Blocks").unwrap();
    let ids: Vec<_> = layer.dataset.features.iter().map(|f| f.attrs[0].as_f64()).collect();
    assert_eq!(ids, [Some(0.0), Some(1.0), Some(2.0), Some(3.0), Some(4.0)]);
    assert_eq!(layer.dataset.source.as_deref(), Some(url.as_str()));
    let rustgis_map::Renderer::Single(sym) = layer.renderer else { panic!("{:?}", layer.renderer) };
    assert_eq!((sym.marker, sym.fill), (rustgis_map::symbology::Marker::Square, rustgis_map::Rgba::rgb(230, 0, 0)));
    let texts: Vec<_> = s.notices.iter().map(|n| n.text.as_str()).collect();
    assert!(!texts.iter().any(|t| t.contains("record limit") || t.contains("aren't read")), "{texts:?}");
    // Recent keeps that it was read as a service, so adding it again reads every page too.
    let recent = &s.run("sources.list", &Value::Null).unwrap()["recent"][0];
    assert_eq!((&recent["kind"], &recent["extra"]), (&json!("url"), &json!({"service": "true"})));
    assert_eq!(recent["addWith"], "layer.addUrl {url, service: true}");
    // Bounds that aren't a geographic rectangle are refused before anything is fetched, as when the
    // app adds the download.
    let e = s.run("layer.addUrl", &json!({"url": url, "name": "Bad", "service": true, "bounds": [10, 0, 5, 1]})).unwrap_err();
    assert!(e.contains("bounds must be"), "{e}");
    assert!(s.map().layer_by_name("Bad").is_none());
    let asked: Vec<_> = server
        .requests()
        .iter()
        .map(|r| {
            let offset = r.query.iter().find(|(k, _)| k == "resultOffset").map(|(_, v)| v.clone()).unwrap_or_default();
            format!("{} {offset}", r.path.trim_start_matches(blocks))
        })
        .collect();
    assert_eq!(asked, [" ", "/query 0", "/query 2", "/query 4"]);
}

/// `"allPages": true` reads every page, as `"service": true` (its older name) does, and is
/// recorded so that adding the address again does too; without it a cut answer is added as it came
/// and says so, with how to read the rest (#3618).
#[test]
fn a_query_added_by_address_reads_every_page_when_asked_and_says_so_when_not() {
    use ogc_server::{Route, Server, arcgis_page};
    let q = "where=1%3D1&outFields=*&returnGeometry=true&outSR=4326&f=geojson";
    let blocks = "/arcgis/rest/services/B/MapServer/0";
    let page = |offset: u32| format!("{blocks}/query?{q}&resultOffset={offset}&resultRecordCount=2&orderByFields=OBJECTID");
    let described = json!({"currentVersion": 11.5, "maxRecordCount": 2, "hasZ": false, "hasM": false, "advancedQueryCapabilities": {"supportsPagination": true},
        "fields": [{"name": "OBJECTID", "type": "esriFieldTypeOID"}]})
    .to_string();
    let server = Server::new(vec![
        Route::new(&format!("{blocks}/query?{q}"), &arcgis_page(&[0, 1], true)),
        Route::new(blocks, &described),
        Route::new(&page(0), &arcgis_page(&[0, 1], true)),
        Route::new(&page(2), &arcgis_page(&[2], false)),
    ]);
    let url = format!("{}{blocks}/query?{q}", server.base);
    let mut s = new_session(Project::default());
    let cut = |s: &Session| s.notices.iter().filter(|n| n.text.contains("record limit")).map(|n| n.text.clone()).collect::<Vec<_>>();
    for (name, asked) in [("Plain", Value::Null), ("Off", json!(false))] {
        s.notices.clear();
        s.run("layer.addUrl", &json!({"url": url, "name": name, "allPages": asked})).unwrap();
        assert_eq!(s.map().layer_by_name(name).unwrap().dataset.features.len(), 2);
        let said = cut(&s);
        assert!(said.len() == 1 && said[0].starts_with(&format!("{name}: ")) && said[0].contains("\"allPages\": true"), "{said:?}");
        let code = Some(rustgis_data::loss::LossCode::DroppedOverLimit);
        assert!(s.notices.iter().any(|n| n.text == said[0] && n.loss() == code), "{:?}", s.notices);
    }
    s.notices.clear();
    s.run("layer.addUrl", &json!({"url": url, "name": "All", "allPages": true})).unwrap();
    assert_eq!(s.map().layer_by_name("All").unwrap().dataset.features.len(), 3);
    assert_eq!(s.map().layer_by_name("All").unwrap().dataset.source.as_deref(), Some(url.as_str()));
    assert!(cut(&s).is_empty(), "{:?}", cut(&s));
    let recent = &s.run("sources.list", &Value::Null).unwrap()["recent"][0];
    assert_eq!(recent["addWith"], "layer.addUrl {url, service: true}");
    // The app's finished download of a plain add says so too.
    s.notices.clear();
    let id = s.download_started();
    assert!(s.download_landed(id, arcgis_page(&[0, 1], true).into_bytes()));
    s.run("layer.addDownload", &json!({"id": id, "url": url, "name": "Landed"})).unwrap();
    assert!(cut(&s).len() == 1 && cut(&s)[0].contains("allPages"), "{:?}", cut(&s));
    // Said as a loss, with its code, so a strict run sees it.
    let code = Some(rustgis_data::loss::LossCode::DroppedOverLimit);
    assert!(s.notices.iter().any(|n| n.text.starts_with("Landed: ") && n.loss() == code), "{:?}", s.notices);
    // The app's finished download is judged the same way: a total between large members is said,
    // a whole answer isn't.
    let wfs = "https://x.org/wfs?SERVICE=WFS&REQUEST=GetFeature&VERSION=2.0.0&TYPENAMES=a&outputFormat=json&COUNT=1";
    for (total, cut_said) in [(2, true), (1, false)] {
        s.notices.clear();
        let pad = "x".repeat(70 * 1024);
        let answer = format!(
            r#"{{"type":"FeatureCollection","a":"{pad}","totalFeatures":{total},"b":"{pad}","features":[{{"type":"Feature","properties":{{}},"geometry":{{"type":"Point","coordinates":[0,0]}}}}]}}"#
        );
        let id = s.download_started();
        assert!(s.download_landed(id, answer.into_bytes()));
        s.run("layer.addDownload", &json!({"id": id, "url": wfs, "name": format!("Total {total}")})).unwrap();
        assert_eq!(s.notices.iter().any(|n| n.text.contains("1 of 2 WFS features read")), cut_said, "{:?}", s.notices);
    }
    // A value that isn't true or false is read as off, and named.
    s.notices.clear();
    s.run("layer.addUrl", &json!({"url": url, "name": "Typo", "allPages": "yes please"})).unwrap();
    assert_eq!(s.map().layer_by_name("Typo").unwrap().dataset.features.len(), 2);
    assert!(s.notices.iter().any(|n| n.text.contains("allPages")), "{:?}", s.notices);
}

/// A where clause is encoded as one query value, combined with the area and kept by every
/// page. Omitting it retains the whole-layer query; a rejected clause fails without a layer.
#[test]
fn arcgis_service_add_where_filters_every_page_and_reports_rejection() {
    use ogc_server::{Route, Server, arcgis_layer, arcgis_page};
    let path = "/arcgis/rest/services/P/MapServer/28";
    let rest = "&outFields=*&returnGeometry=true&outSR=4326&f=geojson";
    let filtered = "DFIRM_ID%3D%2747157C%27%20AND%20NOTE%3D%27A%26B%27";
    let area = "&geometry=-91,34,-89,36&geometryType=esriGeometryEnvelope&inSR=4326&spatialRel=esriSpatialRelIntersects";
    let query = |clause: &str, offset| {
        let area = if clause == filtered { area } else { "" };
        let query =
            if clause == "1%3D1" { format!("where={clause}{rest}") } else { format!("{}&where={clause}", rest.trim_start_matches('&')) };
        format!("{path}/query?{query}{area}&resultOffset={offset}&resultRecordCount=2&orderByFields=OBJECTID")
    };
    let mut refused = Route::new(&query("bad_http", 0), "Invalid where clause");
    refused.status = 400;
    let server = Server::new(vec![
        Route::new(path, &arcgis_layer(2, true)),
        Route::new(&query("1%3D1", 0), &arcgis_page(&[0, 1], true)),
        Route::new(&query("1%3D1", 2), &arcgis_page(&[2], false)),
        Route::new(&query(filtered, 0), &arcgis_page(&[7, 8], true)),
        Route::new(&query(filtered, 2), &arcgis_page(&[9], false)),
        Route::new(&query("bad", 0), r#"{"error":{"code":400,"message":"Invalid where clause"}}"#),
        refused,
    ]);
    let service = r#"{"currentVersion":11,"layers":[{"id":28,"name":"Flood"}]}"#;
    let url = format!("{}/arcgis/rest/services/P/MapServer", server.base);
    for clause in [None, Some("DFIRM_ID='47157C' AND NOTE='A&B'"), Some("bad"), Some("bad_http")] {
        let mut session = new_session(Project::default());
        let mut params = json!({"url":url,"layer":"28","text":service});
        if let Some(clause) = clause {
            params["where"] = json!(clause);
            if clause.starts_with("DFIRM_ID") {
                params["bbox"] = json!([-91, 34, -89, 36]);
            }
        }
        let result = session.run("service.add", &params);
        if clause.is_some_and(|clause| clause.starts_with("bad")) {
            let error = result.unwrap_err();
            assert!(error.contains("where clause") && error.contains("rejected"), "{error}");
            assert!(session.map().layers.is_empty());
        } else {
            assert_eq!(result.unwrap()["features"], 3);
            let ids = session.map().layers[0].dataset.features.iter().map(|f| f.attrs[0].as_f64()).collect::<Vec<_>>();
            let first = if clause.is_some() { 7.0 } else { 0.0 };
            assert_eq!(ids, [Some(first), Some(first + 1.0), Some(first + 2.0)]);
            if clause.is_some() {
                let source = session.map().layers[0].dataset.source.as_deref().unwrap();
                assert!(source.contains(&format!("where={filtered}")) && source.contains("geometry=-91,34,-89,36"), "{source}");
            }
        }
    }
    let clauses = server
        .requests()
        .into_iter()
        .filter(|r| r.path.ends_with("/query"))
        .map(|r| r.query.iter().filter(|(k, _)| k == "where").map(|(_, v)| v.clone()).collect::<Vec<_>>())
        .collect::<Vec<_>>();
    assert_eq!(clauses, [vec!["1%3D1"], vec!["1%3D1"], vec![filtered], vec![filtered], vec!["bad"], vec!["bad_http"]]);
}

/// An ArcGIS layer whose description lists protocol buffers is read through service.add in `f=pbf`
/// pages into one layer, known by its address; one whose first such page can't be read is read in
/// GeoJSON pages instead (#1326).
#[test]
fn arcgis_layer_read_in_protocol_buffer_pages() {
    use ogc_server::{Route, Server, arcgis_page};
    let q = "where=1%3D1&outFields=*&returnGeometry=true&outSR=4326";
    let layer = |id: u32| format!("/arcgis/rest/services/P/MapServer/{id}");
    let pbf =
        |id: u32, offset: u32| format!("{}/query?{q}&resultOffset={offset}&resultRecordCount=2&orderByFields=OBJECTID&f=pbf", layer(id));
    let geojson = |id: u32, offset: u32| {
        format!("{}/query?{q}&f=geojson&resultOffset={offset}&resultRecordCount=2&orderByFields=OBJECTID", layer(id))
    };
    let described = json!({"currentVersion": 11.5, "maxRecordCount": 2, "supportedQueryFormats": "JSON, geoJSON, PBF",
        "hasZ": false, "hasM": false, "advancedQueryCapabilities": {"supportsPagination": true}, "fields": [{"name": "OBJECTID", "type": "esriFieldTypeOID"}]})
    .to_string();
    let server = Server::new(vec![
        Route::new(&layer(0), &described),
        Route::bytes(&pbf(0, 0), esripbf_answers::page(&[0, 1], true, "OBJECTID")),
        Route::bytes(&pbf(0, 2), esripbf_answers::page(&[2, 3], true, "OBJECTID")),
        Route::bytes(&pbf(0, 4), esripbf_answers::page(&[4], false, "OBJECTID")),
        // A layer that lists protocol buffers, but answers its first such page with an error.
        Route::new(&layer(1), &described),
        Route::new(&pbf(1, 0), r#"{"error": {"code": 400, "message": "Invalid query"}}"#),
        Route::new(&geojson(1, 0), &arcgis_page(&[0, 1], true)),
        Route::new(&geojson(1, 2), &arcgis_page(&[2], false)),
    ]);
    let service = r#"{"currentVersion": 11.5, "maxRecordCount": 2, "layers": [{"id": 0, "name": "Parcels"}, {"id": 1, "name": "Zoning"}]}"#;
    let url = format!("{}/arcgis/rest/services/P/MapServer", server.base);
    let mut s = new_session(Project::default());
    let r = s.run("service.add", &json!({"url": url, "layer": "Parcels", "text": service})).unwrap();
    assert_eq!(r["features"], 5);
    let parcels = s.map().layer_by_name("Parcels").unwrap();
    let ids: Vec<_> = parcels.dataset.features.iter().map(|f| f.attrs[0].as_f64()).collect();
    assert_eq!(ids, [Some(0.0), Some(1.0), Some(2.0), Some(3.0), Some(4.0)]);
    assert!(parcels.dataset.source.as_deref().is_some_and(|u| u.contains("/MapServer/0/query?")), "{:?}", parcels.dataset.source);
    let r = s.run("service.add", &json!({"url": url, "layer": "Zoning", "text": service})).unwrap();
    assert_eq!(r["features"], 3);
    assert!(s.map().layer_by_name("Zoning").is_some());
    // The layer read in protocol buffers says nothing; the one read in GeoJSON says why.
    let texts: Vec<_> = s.notices.iter().map(|n| n.text.as_str()).collect();
    assert!(!texts.iter().any(|t| t.contains("aren't read") || t.starts_with("Parcels")), "{texts:?}");
    assert!(
        texts
            .iter()
            .any(|t| t.starts_with("Zoning: its protocol buffer pages couldn't be read (") && t.ends_with("so it is read in GeoJSON")),
        "{texts:?}"
    );
    // Each layer's description, then its pages: in protocol buffers, or in GeoJSON after the one
    // refused.
    let asked: Vec<_> = server
        .requests()
        .iter()
        .map(|r| {
            let at = |k: &str| r.query.iter().find(|(key, _)| key == k).map(|(_, v)| v.clone()).unwrap_or_default();
            format!("{} {} {}", r.path.trim_start_matches("/arcgis/rest/services/P/MapServer"), at("f"), at("resultOffset"))
        })
        .collect();
    assert_eq!(
        asked,
        [
            "/0 json ",
            "/0/query pbf 0",
            "/0/query pbf 2",
            "/0/query pbf 4",
            "/1 json ",
            "/1/query pbf 0",
            "/1/query geojson 0",
            "/1/query geojson 2"
        ]
    );
}

/// An ArcGIS layer added through service.add is drawn as its description's `drawingInfo` says:
/// its symbol and transparency, with a notice of what RustGIS draws otherwise; a layer whose
/// description says nothing keeps RustGIS's own symbol (#2080), and one whose description couldn't
/// be read keeps it too, said (#2152).
#[test]
fn an_arcgis_layer_comes_in_with_its_services_symbology() {
    use ogc_server::{Route, Server, arcgis_page};
    let q = "where=1%3D1&outFields=*&returnGeometry=true&outSR=4326";
    let layer = |id: u32| format!("/arcgis/rest/services/S/MapServer/{id}");
    let page = |id: u32| format!("{}/query?{q}&f=geojson&resultOffset=0&resultRecordCount=2&orderByFields=OBJECTID", layer(id));
    let described = |drawing: Value| {
        json!({"currentVersion": 11.5, "maxRecordCount": 2, "hasZ": false, "hasM": false, "advancedQueryCapabilities": {"supportsPagination": true},
            "fields": [{"name": "OBJECTID", "type": "esriFieldTypeOID"}], "drawingInfo": drawing})
        .to_string()
    };
    let schools = json!({"renderer": {"type": "simple", "symbol": {"type": "esriSMS", "style": "esriSMSSquare", "color": [230, 0, 0, 255], "size": 12,
        "outline": {"color": [0, 0, 0, 255], "width": 1}}, "visualVariables": [{"type": "sizeInfo", "field": "OBJECTID"}]}, "transparency": 25});
    let server = Server::new(vec![
        Route::new(&layer(0), &described(schools)),
        Route::new(&page(0), &arcgis_page(&[0, 1], false)),
        Route::new(&layer(1), &described(Value::Null)),
        Route::new(&page(1), &arcgis_page(&[0, 1], false)),
        // No description: its features alone, as they are asked for.
        Route::new(&format!("{}/query", layer(2)), &arcgis_page(&[0, 1], false)),
    ]);
    let service =
        r#"{"currentVersion": 11.5, "layers": [{"id": 0, "name": "Schools"}, {"id": 1, "name": "Plain"}, {"id": 2, "name": "Broken"}]}"#;
    let url = format!("{}/arcgis/rest/services/S/MapServer", server.base);
    let mut s = new_session(Project::default());
    s.run("service.add", &json!({"url": url, "layer": "Schools", "text": service})).unwrap();
    let schools = s.map().layer_by_name("Schools").unwrap();
    let rustgis_map::Renderer::Single(sym) = schools.renderer else { panic!("{:?}", schools.renderer) };
    // 12 ArcGIS points (1/72 inch) are 16 of RustGIS's (1/96 inch), as ArcGIS draws it (#4456).
    assert_eq!((sym.marker, sym.fill, sym.size), (rustgis_map::symbology::Marker::Square, rustgis_map::Rgba::rgb(230, 0, 0), 16.0));
    assert_eq!(sym.stroke_width, (96.0 / 72.0) as f32);
    assert_eq!(schools.transparency, 25.0);
    // What it draws otherwise is a loss, coded, so that a strict run, Python and MCP see it.
    let said = "Schools: the service's symbology came in, except: sizes, colours or rotations by value (visual variables), left out";
    let notice = s.notices.iter().find(|n| n.text == said);
    assert_eq!(notice.and_then(|n| n.loss()), Some(rustgis_data::loss::LossCode::ApproximatedServiceStyle), "{:?}", s.notices);
    s.run("service.add", &json!({"url": url, "layer": "Plain", "text": service})).unwrap();
    let plain = s.map().layer_by_name("Plain").unwrap();
    let rustgis_map::Renderer::Single(sym) = &plain.renderer else { panic!("{:?}", plain.renderer) };
    assert!(sym.default_seed(plain.geometry_type()).is_some(), "RustGIS's own symbol: {sym:?}");
    assert!(!s.notices.iter().any(|n| n.text.starts_with("Plain")));
    s.run("service.add", &json!({"url": url, "layer": "Broken", "text": service})).unwrap();
    let broken = s.map().layer_by_name("Broken").unwrap();
    assert!(matches!(&broken.renderer, rustgis_map::Renderer::Single(_)), "{:?}", broken.renderer);
    let (failed, drawn) = ("Broken: its service's symbology, which RustGIS couldn't read (", "), drawn with RustGIS's single symbol");
    let unread = s.notices.iter().find(|n| n.text.starts_with(failed) && n.text.contains("404") && n.text.ends_with(drawn));
    // All of it left out: the coded loss a part left out is (#4456); "Plain", whose description
    // gives no symbology, has none (above).
    assert_eq!(unread.and_then(|n| n.loss()), Some(rustgis_data::loss::LossCode::ApproximatedServiceStyle), "{:?}", s.notices);
}

/// An ArcGIS service's picture markers draw their images, checked as `layer.marker` checks one:
/// a PNG class draws it and the project then asks for picture markers, and so does an SVG class
/// (#2266 part E); a GIF class, which the renderer refuses, is a circle in a ramp's colour, said
/// (#2266 part C).
#[test]
#[cfg(not(target_arch = "wasm32"))]
fn an_arcgis_services_picture_markers_draw_their_images() {
    use base64::Engine;
    use rustgis_map::symbology::Marker;
    let mut png = Vec::new();
    image::RgbaImage::from_pixel(6, 4, image::Rgba([0, 120, 200, 255]))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    let (png, gif) = (base64::engine::general_purpose::STANDARD.encode(&png), gif_base64());
    let svg = base64::engine::general_purpose::STANDARD
        .encode(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 6 4"><rect width="6" height="4" fill="#0078c8"/></svg>"##);
    let picture = |b64: &str| json!({"type": "esriPMS", "imageData": b64, "contentType": "image/png", "width": 12, "height": 8});
    let drawing = json!({"renderer": {"type": "uniqueValue", "field1": "KIND", "uniqueValueInfos": [
        {"value": "school", "symbol": picture(&png)}, {"value": "stop", "symbol": picture(&gif)},
        {"value": "park", "symbol": picture(&svg)}]}});
    let answer = r#"{"type": "FeatureCollection", "features": [
        {"type": "Feature", "properties": {"KIND": "school"}, "geometry": {"type": "Point", "coordinates": [0, 0]}},
        {"type": "Feature", "properties": {"KIND": "stop"}, "geometry": {"type": "Point", "coordinates": [1, 1]}},
        {"type": "Feature", "properties": {"KIND": "park"}, "geometry": {"type": "Point", "coordinates": [2, 2]}}]}"#;
    let mut s = new_session(Project::default());
    let id = s.download_started();
    assert!(s.download_landed(id, answer.as_bytes().to_vec()));
    let url = "https://x.org/arcgis/rest/services/P/FeatureServer/0/query?f=geojson";
    s.run("layer.addDownload", &json!({"id": id, "url": url, "name": "Places", "service": true, "drawingInfo": drawing})).unwrap();
    let places = s.map().layer_by_name("Places").unwrap();
    let rustgis_map::Renderer::Unique { classes, .. } = &places.renderer else { panic!("{:?}", places.renderer) };
    let [(_, school), (_, stop), (_, park)] = classes.as_slice() else { panic!("{classes:?}") };
    assert!(matches!(school.marker, Marker::Picture(p) if p.base64() == png), "{school:?}");
    assert!(matches!(park.marker, Marker::Picture(p) if p.base64() == svg && rustgis_render::picture_marker_draws(p)), "{park:?}");
    assert_eq!((school.size, stop.marker), (16.0, Marker::Circle));
    let texts: Vec<_> = s.notices.iter().map(|n| n.text.as_str()).collect();
    let said = "Places: the service's symbology came in, except: picture markers whose image isn't a PNG, JPEG or SVG RustGIS reads, drawn as circles";
    assert!(texts.contains(&said), "{texts:?}");
    assert_eq!(serde_json::to_value(&s.project).unwrap()["requires"], json!(["picture-markers", "svg-markers"]));
}
