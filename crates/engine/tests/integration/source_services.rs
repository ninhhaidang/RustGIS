//! Adding sources, discovering service layers, and geocoding.

use crate::common::is_warning;
use crate::common::layer_fixtures::empty_pmtiles;
use crate::common::new_session;
use crate::range_server_fixture::{serve_files, serve_limited as serve, serve_ranges, serve_routes};
use rustgis_engine::{Project, Session};
use serde_json::{Value, json};

/// #1592: a legend picture the layer cannot keep (an address too long, as a same-origin link can
/// become once its spaces are encoded for the login) is counted in a notice, not dropped silently.
#[test]
fn service_legends_left_out_are_reported() {
    const WMS: &str = r#"<WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms" xmlns:xlink="http://www.w3.org/1999/xlink">
<Service><Title>Test WMS</Title></Service>
<Capability><Request><GetMap><Format>image/png</Format><DCPType><HTTP><Get><OnlineResource xlink:href="https://maps.example.com/wms?"/></Get></HTTP></DCPType></GetMap></Request>
<Layer><CRS>EPSG:3857</CRS><Layer><Name>roads</Name><Title>Roads</Title>
<Style><Name>default</Name><LegendURL><Format>image/png</Format><OnlineResource xlink:href="LEGEND"/></LegendURL></Style></Layer></Layer></Capability></WMS_Capabilities>"#;
    let long = format!("https://maps.example.com/legends/{}.png", "a".repeat(rustgis_map::tiles::MAX_LEGEND_URL));
    // Too long, on ftp (which the parse leaves out, counted for this notice), and kept.
    for (legend, left_out) in
        [(long.as_str(), true), ("ftp://maps.example.com/legends/roads.png", true), ("https://maps.example.com/legends/roads.png", false)]
    {
        let mut s = new_session(Project::default());
        let mark = s.notice_mark();
        s.run("service.add", &json!({"url": "https://maps.example.com/wms", "layer": "roads", "text": WMS.replace("LEGEND", legend)}))
            .unwrap();
        let notices = s.notices_since(mark);
        let reported = notices.iter().any(|n| {
            n.loss() == Some(rustgis_data::loss::LossCode::DroppedLegend)
                && is_warning(&s, n)
                && n.text.contains("1 legend picture(s) the service listed were left out")
        });
        assert_eq!(reported, left_out, "{notices:?}");
        assert_eq!(s.map().tiles.first().map(|t| t.legends.len()), Some(usize::from(!left_out)));
    }
}

/// Adding a layer leaves the view where it is once the map holds something (a service layer, a
/// data layer over a tile overlay — hidden or not — or after a COG): only the first layer on an
/// empty map is framed, an empty group holding nothing.
#[test]
fn adding_a_layer_keeps_the_view() {
    const WMS: &str = r#"<WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms" xmlns:xlink="http://www.w3.org/1999/xlink">
<Service><Title>Test WMS</Title></Service>
<Capability><Request><GetMap><Format>image/png</Format><DCPType><HTTP><Get><OnlineResource xlink:href="https://maps.example.com/wms?"/></Get></HTTP></DCPType></GetMap></Request>
<Layer><Title>Root</Title><CRS>EPSG:3857</CRS>
<Layer queryable="1"><Name>roads</Name><Title>Roads</Title><EX_GeographicBoundingBox><westBoundLongitude>5</westBoundLongitude><eastBoundLongitude>15</eastBoundLongitude><southBoundLatitude>45</southBoundLatitude><northBoundLatitude>55</northBoundLatitude></EX_GeographicBoundingBox></Layer>
</Layer></Capability></WMS_Capabilities>"#;
    let url = "https://maps.example.com/wms";
    let mut s = new_session(Project::default());
    // The first layer on an empty map is framed.
    s.run("service.add", &json!({"url": url, "layer": "roads", "text": WMS})).unwrap();
    let c = s.map().center_lonlat();
    assert!((c.x - 10.0).abs() < 0.1 && (c.y - 50.0).abs() < 0.5, "{c:?}");
    // A later one leaves the view where it was put.
    s.run("map.zoomToExtent", &json!({"extent": [0.0, 0.0, 10.0, 10.0]})).unwrap();
    let before = s.map().camera;
    s.run("service.add", &json!({"url": url, "layer": "roads", "text": WMS, "name": "Roads again"})).unwrap();
    assert_eq!(s.map().camera, before);
    // A data layer over a tile overlay is no first layer either.
    let far = r#"{"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {}, "geometry": {"type": "Point", "coordinates": [151.2, -33.9]}}]}"#;
    let mut t = new_session(Project::default());
    t.run("map.addTiles", &json!({"url": "https://tiles.example.com/{z}/{x}/{y}.png", "overlay": true})).unwrap();
    t.run("map.zoomToExtent", &json!({"extent": [0.0, 0.0, 10.0, 10.0]})).unwrap();
    let before = t.map().camera;
    t.run("layer.addDataText", &json!({"fileName": "far.geojson", "text": far})).unwrap();
    assert_eq!(t.map().camera, before);
    // A hidden overlay is content too: the user hid it after choosing a view, so data added to a
    // map that shows only its basemap keeps that view.
    let mut h = new_session(Project::default());
    h.run("map.addTiles", &json!({"url": "https://tiles.example.com/{z}/{x}/{y}.png", "overlay": true})).unwrap();
    h.run("map.setTiles", &json!({"index": 0, "visible": false})).unwrap();
    h.run("map.zoomToExtent", &json!({"extent": [0.0, 0.0, 10.0, 10.0]})).unwrap();
    let before = h.map().camera;
    h.run("layer.addDataText", &json!({"fileName": "far.geojson", "text": far})).unwrap();
    assert_eq!(h.map().camera, before);
    // An archive is content too, whether it draws as a basemap or as data: a data layer added
    // over a PMTiles basemap keeps the view.
    let dir = std::env::temp_dir().join(format!("rustgis-archive-content-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let archive = dir.join("iceland.pmtiles");
    std::fs::write(&archive, empty_pmtiles([-24.5, 63.3, -13.5, 66.6])).unwrap();
    let mut a = new_session(Project::default());
    a.run("map.addTiles", &json!({"url": archive.display().to_string()})).unwrap();
    a.run("map.zoomToExtent", &json!({"extent": [0.0, 0.0, 10.0, 10.0]})).unwrap();
    let before = a.map().camera;
    a.run("layer.addDataText", &json!({"fileName": "far.geojson", "text": far})).unwrap();
    assert_eq!(a.map().camera, before);
    let _ = std::fs::remove_dir_all(&dir);
    // A cloud-optimised GeoTIFF read in place is content too, though it is a tile layer: data
    // added after it keeps the view.
    let file = rustgis_data::raster::cog::example(512, 128);
    let (base, _) = serve_ranges(file);
    let url = format!("{base}/scene.tif");
    let mut c = new_session(Project::default());
    c.run("layer.addUrl", &json!({"url": url})).unwrap();
    // The first one is framed on the file: 10–11° E, 45–46° N.
    let at = c.map().center_lonlat();
    assert!((at.x - 10.5).abs() < 0.1 && (at.y - 45.5).abs() < 0.5, "{at:?}");
    c.run("map.zoomToExtent", &json!({"extent": [0.0, 0.0, 10.0, 10.0]})).unwrap();
    let before = c.map().camera;
    c.run("layer.addDataText", &json!({"fileName": "far.geojson", "text": far})).unwrap();
    assert_eq!(c.map().camera, before);
    // A later COG without `"zoom"` leaves the view alone too.
    c.run("layer.addUrl", &json!({"url": url, "name": "Second"})).unwrap();
    assert_eq!(c.map().camera, before);
    // `"zoom": false` keeps the view of a first COG; `"zoom": true` frames a later one.
    let mut z = new_session(Project::default());
    let start = z.map().camera;
    z.run("layer.addUrl", &json!({"url": url, "zoom": false})).unwrap();
    assert_eq!(z.map().camera, start);
    z.run("layer.addUrl", &json!({"url": url, "name": "Again", "zoom": true})).unwrap();
    let at = z.map().center_lonlat();
    assert!((at.x - 10.5).abs() < 0.1 && (at.y - 45.5).abs() < 0.5, "{at:?}");
    // A raster added while the map holds only an overlay keeps the view too: `add_raster_after`
    // (shared by analysis outputs) counts the overlay as content.
    use base64::Engine;
    let raster = rustgis_data::raster::Raster::new(
        "dem",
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
    let tif = rustgis_data::raster::geotiff::write(&raster, 0).unwrap();
    let b64 = base64::engine::general_purpose::STANDARD.encode(&tif);
    let mut t = new_session(Project::default());
    t.run("map.addTiles", &json!({"url": "https://tiles.example.com/{z}/{x}/{y}.png", "overlay": true})).unwrap();
    t.run("map.zoomToExtent", &json!({"extent": [0.0, 0.0, 10.0, 10.0]})).unwrap();
    let before = t.map().camera;
    t.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": b64})).unwrap();
    assert_eq!(t.map().camera, before);
    // An analysis output adds through the same `add_raster_after`: it leaves the view too.
    t.run("raster.function", &json!({"layer": "dem", "function": "slope"})).unwrap();
    assert_eq!(t.map().camera, before);
    // A group holding no layer holds nothing: the first data layer added is framed.
    let mut g = new_session(Project::default());
    g.run("group.add", &json!({"name": "Empty"})).unwrap();
    g.run("layer.addDataText", &json!({"fileName": "far.geojson", "text": far})).unwrap();
    let at = g.map().center_lonlat();
    assert!((at.x - 151.2).abs() < 0.1 && (at.y + 33.9).abs() < 0.5, "{at:?}");
}

/// A STAC API (a local one): its collections, a search adding the footprints, and an item's
/// asset added by its address; assets elsewhere than the web are refused by name.
#[test]
fn stac_search_and_assets() {
    let item = r#"{"type": "Feature", "id": "S2_1", "collection": "s2", "bbox": [7, 46, 8, 47],
        "geometry": {"type": "Polygon", "coordinates": [[[7, 46], [8, 46], [8, 47], [7, 47], [7, 46]]]},
        "properties": {"datetime": "2024-06-02T10:30:00Z", "eo:cloud_cover": 3.5},
        "links": [{"rel": "self", "href": "{base}/v1/collections/s2/items/S2_1"}],
        "assets": {"places": {"href": "{base}/data/places.geojson", "type": "application/geo+json", "roles": ["data"]},
                   "b04": {"href": "s3://bucket/B04.tif", "type": "image/tiff; application=geotiff", "roles": ["data"]}}}"#;
    let geojson = r#"{"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {"n": 1}, "geometry": {"type": "Point", "coordinates": [7.5, 46.5]}}]}"#;
    let base = serve_routes(
        vec![
            ("/v1/collections/s2/items/", item.to_string()),
            ("/v1/collections", r#"{"collections": [{"id": "s2", "title": "Sentinel-2"}]}"#.to_string()),
            (
                "/v1/search",
                format!(
                    r#"{{"type": "FeatureCollection", "features": [{item}], "links": [{{"rel": "next", "href": "{{base}}/v1/search?page=2"}}]}}"#
                ),
            ),
            ("/data/places.geojson", geojson.to_string()),
        ],
        6,
    );
    let api = format!("{base}/v1");
    let mut s = new_session(Project::default());
    let r = s.run("stac.collections", &json!({"url": api})).unwrap();
    assert_eq!(r["collections"][0]["id"], "s2");
    let r = s.run("stac.search", &json!({"url": format!("{api}/search"), "collections": "s2", "bbox": [7, 46, 8, 47], "datetime": "2024-06-01/2024-06-30", "maxCloud": 20})).unwrap();
    assert_eq!(r["count"], 1);
    assert_eq!(r["next"], format!("{base}/v1/search?page=2"));
    let l = s.map().layer_by_name("STAC footprints").unwrap();
    assert_eq!(l.dataset.features.len(), 1);
    assert_eq!(l.dataset.geometry_type, rustgis_data::GeometryType::Polygon);
    // The item as the search gave it: its data asset (no visual one, no GeoTIFF on the web).
    let found = r["items"][0].clone();
    let e = s.run("stac.addAsset", &json!({"item": found, "asset": "b04"})).unwrap_err();
    assert!(e.contains("s3://"), "{e}");
    // Given whole, an item came from no address: its assets may only be public, and this one is
    // on the local network.
    let e = s.run("stac.addAsset", &json!({"item": found})).unwrap_err();
    assert!(e.contains("local network"), "{e}");
    // By the item's address (a server the user named): its local assets are fine.
    let r = s.run("stac.addAsset", &json!({"url": format!("{api}/collections/s2/items/S2_1"), "name": "Again"})).unwrap();
    assert_eq!(r["features"], 1, "{r}");
    assert!(s.map().layer_by_name("Again").is_some());
    for bad in [
        json!({"url": api, "bbox": [0, 50, 1, 40]}),
        json!({"url": api, "datetime": "last week"}),
        json!({"url": "file:///etc"}),
        json!({"item": 7}),
        json!({"item": {"type": "Feature", "id": "x", "assets": {}}}),
    ] {
        assert!(s.run("stac.search", &bad).is_err() || s.run("stac.addAsset", &bad).is_err(), "{bad}");
    }
    assert!(s.run("stac.addAsset", &json!({"item": {"type": "Feature", "id": "x", "assets": {}}})).is_err());
}

/// A single STAC asset whose metadata names codes for a failed retrieval (JAXA Earth's
/// `je:rasters` `dn.error`) draws them as values, and says so; an asset without them says nothing.
#[test]
fn a_stac_asset_with_retrieval_codes_says_they_draw_as_values() {
    let item = |id: &str, extra: &str| {
        format!(
            r#"{{"type": "Feature", "id": "{id}", "collection": "c", "bbox": [7, 46, 8, 47], "geometry": null,
               "properties": {{"datetime": "2024-06-02T10:30:00Z"}},
               "assets": {{"places": {{"href": "{{base}}/data/places.geojson", "type": "application/geo+json", "roles": ["data"]{extra}}}}}}}"#
        )
    };
    let geojson = r#"{"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {"n": 1}, "geometry": {"type": "Point", "coordinates": [7.5, 46.5]}}]}"#;
    let base = serve_routes(
        vec![
            ("/items/clean", item("clean", "")),
            ("/items/coded", item("coded", r#", "je:rasters": {"dn": {"error": [5.0, 7.0]}}"#)),
            ("/items/unread", item("unread", r#", "je:rasters": {"dn": {"error": [5.0, "x"]}}"#)),
            ("/data/places.geojson", geojson.to_string()),
        ],
        6,
    );
    let mut s = new_session(Project::default());
    let mark = s.notice_mark();
    s.run("stac.addAsset", &json!({"url": format!("{base}/items/clean"), "name": "Clean"})).unwrap();
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(!said.iter().any(|t| t.contains("failed retrieval")), "clean input tells nothing: {said:?}");
    let mark = s.notice_mark();
    s.run("stac.addAsset", &json!({"url": format!("{base}/items/coded"), "name": "Coded"})).unwrap();
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(said.iter().any(|t| t.contains("Coded: its metadata marks failed retrievals with 2 code(s) (5, 7)")), "{said:?}");
    // Codes that can't be read whole (a word among them) say so.
    let mark = s.notice_mark();
    s.run("stac.addAsset", &json!({"url": format!("{base}/items/unread"), "name": "Unread"})).unwrap();
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(
        said.iter().any(|t| t.contains("Unread: its metadata's codes for a failed retrieval (je:rasters dn.error) couldn't be read whole")),
        "{said:?}"
    );
}

/// Places found by name, and a table's addresses turned into points, through a geocoder of one's
/// own (a local Nominatim answer here); the app's answers can be passed in instead.
#[test]
fn geocoding_places_and_addresses() {
    use rustgis_engine::render::rustgis_tiles::geocode::Geocoder;
    const ANSWER: &[u8] = br#"[{"lat": "48.8584", "lon": "2.2945", "display_name": "Tour Eiffel, Paris", "boundingbox": ["48.857", "48.859", "2.293", "2.296"]}]"#;
    let base = serve(ANSWER, 4);
    let mut s = new_session(Project::default());
    let r = s.run("map.findPlace", &json!({"query": "Eiffel Tower", "url": base})).unwrap();
    assert_eq!(r["count"], 1);
    assert_eq!(r["places"][0]["name"], "Tour Eiffel, Paris");
    assert!(s.run("map.findPlace", &json!({"query": " "})).is_err());
    assert!(s.run("map.findPlace", &json!({"query": "x", "provider": "google"})).is_err());
    // Two rows share an address, asked once; a row without one has no point.
    let csv = "id,street,city\n1,Champ de Mars,Paris\n2,Champ de Mars,Paris\n3,5 Av. Anatole,Paris\n4,,\n";
    s.run("layer.addDataText", &json!({"fileName": "sites.csv", "text": csv})).unwrap();
    assert!(s.project.tables.iter().any(|t| t.name == "sites"), "a table of addresses");
    let r = s.run("layer.geocode", &json!({"table": "sites", "address": ["street", "city"], "url": base})).unwrap();
    assert_eq!((r["matched"].as_u64(), r["unmatched"].as_u64()), (Some(3), Some(1)), "{r}");
    let l = s.map().layer_by_name("sites (geocoded)").unwrap();
    assert_eq!(l.dataset.features.len(), 4);
    assert_eq!(l.dataset.fields[l.dataset.fields.len() - 2].name, "geocoded");
    let status = l.dataset.field_index("match_status").unwrap();
    assert_eq!((0..4).map(|r| l.dataset.value(r, status).to_string()).collect::<Vec<_>>(), ["matched", "matched", "matched", "unmatched"]);
    assert!(l.dataset.features[3].geometry.is_none());
    // The app's own answers: one address found, the other not.
    let places = json!({"Champ de Mars, Paris": {"lon": 2.29, "lat": 48.85, "name": "Champ de Mars"}, "5 Av. Anatole, Paris": null});
    let r = s.run("layer.geocode", &json!({"layer": "sites", "address": "street, city", "places": places, "name": "G"})).unwrap();
    assert_eq!((r["matched"].as_u64(), r["unmatched"].as_u64()), (Some(2), Some(2)));
    let l = s.map().layer_by_name("G").unwrap();
    let status = l.dataset.field_index("match_status").unwrap();
    assert_eq!(
        (0..4).map(|r| l.dataset.value(r, status).to_string()).collect::<Vec<_>>(),
        ["matched", "matched", "unmatched", "unmatched"]
    );
    // An address the answers leave out, such as one edited while they were looked up, is said; one
    // answered with nothing found is not.
    let unanswered = |s: &Session, mark| {
        let lost = s.notices_since(mark).iter().filter(|n| n.text.contains("rows have no answer"));
        lost.map(|n| (n.text.clone(), n.loss())).collect::<Vec<_>>()
    };
    let mark = s.notice_mark();
    s.run("layer.geocode", &json!({"layer": "sites", "address": "street, city", "places": places, "name": "H"})).unwrap();
    assert_eq!(unanswered(&s, mark), []);
    let partial = json!({"5 Av. Anatole, Paris": {"lon": 2.29, "lat": 48.85, "name": "Anatole"}});
    let mark = s.notice_mark();
    let r = s.run("layer.geocode", &json!({"layer": "sites", "address": "street, city", "places": partial, "name": "I"})).unwrap();
    assert_eq!(r["failed"], 2, "{r}");
    let said = unanswered(&s, mark);
    assert!(said.len() == 1 && said[0].0.starts_with("2 of 4 rows") && said[0].1 == Some(rustgis_data::loss::LossCode::DroppedGeometry));
    let e = s.run("layer.geocode", &json!({"layer": "sites", "address": "street, city", "places": {}})).unwrap_err();
    assert!(e.contains("3 of 4 rows have no answer"), "{e}");
    for bad in
        [json!({"layer": "sites"}), json!({"layer": "sites", "address": "nope"}), json!({"layer": "sites", "address": "id", "places": 7})]
    {
        assert!(s.run("layer.geocode", &bad).is_err(), "{bad}");
    }
    // A server that refuses: the requests are failures, not "not found".
    let refusing = format!("{}/missing", serve(ANSWER, 2));
    let e = s.run("layer.geocode", &json!({"table": "sites", "address": ["street", "city"], "url": refusing})).unwrap_err();
    assert!(e.contains("none of the addresses"), "{e}");
    assert!(s.notices.iter().any(|n| n.error && n.text.contains("2 addresses couldn't be looked up (5 Av. Anatole, Paris: ")));
    // A public server takes a hundred addresses a run.
    let g = Geocoder::new(None, None).unwrap();
    assert!(rustgis_engine::cmd::geocode::check_batch(&g, 101).unwrap_err().contains("100"));
}

/// Census's address response through both public commands, served locally so the test needs
/// no network. A malformed candidate is reported; unmatched rows retain their attributes.
#[test]
fn geocoding_with_census() {
    let clean = br#"{"result":{"addressMatches":[{"matchedAddress":"4600 SILVER HILL RD, WASHINGTON, DC, 20233","coordinates":{"x":-76.92748724230096,"y":38.84601622386617}}, {"matchedAddress":"SECOND CANDIDATE","coordinates":{"x":-77,"y":38}}]}}"#;
    let lossy = br#"{"result":{"addressMatches":[{}, {"matchedAddress":"SECOND ADDRESS","coordinates":{"x":-77.0,"y":38.9}}]}}"#;
    let path = |q: &str| format!("/locations/onelineaddress?address={q}&benchmark=Public_AR_Current&format=json");
    let (base, asked) = serve_files(vec![
        (path("4600%20Silver%20Hill%20Rd%2C%20Washington%2C%20DC%2020233"), clean.to_vec()),
        (path("second"), lossy.to_vec()),
        (path("missing"), br#"{"result":{"addressMatches":[]}}"#.to_vec()),
    ]);
    let mut s = new_session(Project::default());
    let result = s
        .run("map.findPlace", &json!({"provider":"census", "url":base, "query":"4600 Silver Hill Rd, Washington, DC 20233", "limit":1}))
        .unwrap();
    assert_eq!(result["count"], 1);
    assert_eq!(result["places"][0]["lon"], -76.92748724230096);
    assert_eq!(result["places"][0]["lat"], 38.84601622386617);
    assert_eq!(s.notices.len(), 1);
    assert_eq!(s.notices[0].text, "Search candidates not shown: 1 (limit 1).");
    s.run("layer.addDataText", &json!({"fileName":"addresses.csv", "text":"id,address\n1,second\n2,missing\n"})).unwrap();
    let result = s.run("layer.geocode", &json!({"provider":"census", "url":base, "table":"addresses", "address":"address"})).unwrap();
    assert_eq!(result["matched"], 1);
    assert_eq!(result["unmatched"], 1);
    let l = s.map().layer_by_name("addresses (geocoded)").unwrap();
    assert_eq!(l.dataset.features[0].geometry, Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(-77.0, 38.9))));
    assert!(l.dataset.features[1].geometry.is_none());
    assert_eq!(l.dataset.value(1, 1).to_string(), "missing");
    assert_eq!(s.notices.iter().filter(|n| n.text.starts_with("1 of the geocoder's places")).count(), 1);
    assert_eq!(asked.lock().unwrap().len(), 3);
}

/// The command reports alternatives omitted by batch geocoding, including the parser cap;
/// an unambiguous match produces no notice.
#[test]
fn geocoding_census_batch_reports_unused_candidates() {
    for count in [1, 3, 25] {
        let p = json!({"matchedAddress":"A", "coordinates":{"x":-77.0,"y":38.0}});
        let response = serde_json::to_vec(&json!({"result":{"addressMatches":vec![p;count]}})).unwrap();
        let (base, _) = serve_files(vec![("/locations/onelineaddress?address=A&benchmark=Public_AR_Current&format=json".into(), response)]);
        let mut s = new_session(Project::default());
        s.run("layer.addDataText", &json!({"fileName":"addresses.csv", "text":"address\nA\n"})).unwrap();
        let mark = s.notice_mark();
        let result = s.run("layer.geocode", &json!({"provider":"census", "url":base, "table":"addresses", "address":"address"})).unwrap();
        assert_eq!(result["matched"], 1);
        let notices = s.notices_since(mark);
        if count == 1 {
            assert!(notices.is_empty(), "{notices:?}");
        } else {
            assert_eq!(notices.len(), 1);
            assert_eq!(
                notices[0].text,
                format!("{} additional geocoding candidates were not used; the first match was kept for each address.", count - 1)
            );
        }
    }
}

/// `stac.search` without parameters (a Quick Access button) is prepared with its defaults.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_stac_search_without_parameters_is_read_on_its_thread() {
    let mut s = new_session(Project::default());
    let read = rustgis_engine::cmd::reads::read_ahead(&mut s, "stac.search", &Value::Null).unwrap();
    assert!(read.reads());
}

/// A STAC search limited to a shape (`intersects`, from GeoJSON or the selected features, widened
/// by `buffer` metres): the shape is sent in place of the bbox, what merging leaves out is said
/// once, and clean input says nothing.
#[test]
fn stac_search_by_shape_says_what_it_leaves_out() {
    let item = r#"{"type": "Feature", "id": "S2_1", "collection": "s2", "bbox": [7, 46, 8, 47],
        "geometry": {"type": "Polygon", "coordinates": [[[7, 46], [8, 46], [8, 47], [7, 47], [7, 46]]]},
        "properties": {"datetime": "2024-06-02T10:30:00Z", "eo:cloud_cover": 3.5}, "assets": {}}"#;
    let base = serve_routes(vec![("/v1/search", format!(r#"{{"type": "FeatureCollection", "features": [{item}]}}"#))], 40);
    let api = format!("{base}/v1");
    let said = |s: &Session, text: &str| s.notices.iter().filter(|n| n.text.contains(text)).count();
    let mut s = new_session(Project::default());

    // One point: nothing is left out, so nothing is said; the shape comes back for reuse.
    let point = json!({"type": "Point", "coordinates": [7.5, 46.5]});
    let r = s.run("stac.search", &json!({"url": api, "intersects": point, "footprints": false})).unwrap();
    assert_eq!(r["count"], 1, "{r}");
    assert_eq!(r["intersects"], point);
    assert_eq!(said(&s, "left out"), 0, "{:?}", s.notices);

    // A point and a polygon: the polygon is searched, the point is counted in one notice.
    let mixed = json!({"type": "FeatureCollection", "features": [
        {"type": "Feature", "properties": {}, "geometry": point},
        {"type": "Feature", "properties": {}, "geometry": {"type": "Polygon", "coordinates": [[[7, 46], [8, 46], [8, 47], [7, 46]]]}}]});
    let r = s.run("stac.search", &json!({"url": api, "intersects": mixed, "footprints": false, "bbox": [0, 0, 1, 1]})).unwrap();
    assert_eq!(r["intersects"]["type"], "Polygon");
    assert_eq!(said(&s, "1 part(s) of a lower dimension are left out"), 1, "{:?}", s.notices);
    assert_eq!(said(&s, "the search area replaces it"), 1, "a bbox given with a shape is said to be unused");

    // A buffer widens a point into a polygon; on a polygon it is not applied, and says so.
    let r = s.run("stac.search", &json!({"url": api, "intersects": point, "buffer": 5000, "footprints": false})).unwrap();
    assert_eq!(r["intersects"]["type"], "Polygon", "{r}");
    assert_eq!(said(&s, "buffer is not applied"), 0);
    s.run("stac.search", &json!({"url": api, "intersects": mixed, "buffer": 5000, "footprints": false})).unwrap();
    assert_eq!(said(&s, "buffer is not applied"), 1);
    s.run("stac.search", &json!({"url": api, "buffer": 5000, "footprints": false, "bbox": [7, 46, 8, 47]})).unwrap();
    assert_eq!(said(&s, "buffer is not used"), 1);

    // The selected features of a layer, and a layer with none selected.
    s.run(
        "layer.addDataText",
        &json!({"fileName": "pts.geojson", "text": json!({"type": "FeatureCollection", "features": [
        {"type": "Feature", "properties": {}, "geometry": {"type": "Point", "coordinates": [7.2, 46.2]}},
        {"type": "Feature", "properties": {}, "geometry": {"type": "Point", "coordinates": [7.8, 46.8]}}]}).to_string()}),
    )
    .unwrap();
    let e = s.run("stac.search", &json!({"url": api, "intersects": "selection"})).unwrap_err();
    assert!(e.contains("select the features"), "{e}");
    let id = s.map().layer_by_name("pts").unwrap().id;
    s.map_mut().layer_mut(id).unwrap().selection = vec![1];
    let r = s.run("stac.search", &json!({"url": api, "intersects": "selection", "layer": "pts", "footprints": false})).unwrap();
    assert_eq!(r["intersects"], json!({"type": "Point", "coordinates": [7.8, 46.8]}));
    let before = s.notices.len();
    let area = s.run("stac.area", &json!({"layer": "pts", "buffer": 100})).unwrap();
    assert_eq!(area["intersects"]["type"], "Polygon");
    assert_eq!(
        s.notices.len(),
        before,
        "clean input says nothing: {:?}",
        s.notices.iter().skip(before).map(|n| &n.text).collect::<Vec<_>>()
    );
    // The ring reaches 100 m from the point [7.8, 46.8] on every side, in degrees of each axis.
    let ring: Vec<(f64, f64)> =
        area["intersects"]["coordinates"][0].as_array().unwrap().iter().map(|c| (c[0].as_f64().unwrap(), c[1].as_f64().unwrap())).collect();
    let reach = |f: fn(&(f64, f64)) -> f64, at: f64| ring.iter().map(|c| (f(c) - at).abs()).fold(0.0, f64::max);
    let (dlat, dlon) = (100.0 / 111_195.0, 100.0 / (111_195.0 * 46.8f64.to_radians().cos()));
    assert!((reach(|c| c.1, 46.8) / dlat - 1.0).abs() < 0.05, "{ring:?}");
    assert!((reach(|c| c.0, 7.8) / dlon - 1.0).abs() < 0.05, "{ring:?}");

    // Hostile input is refused, with the reason, not read as no area at all or failing elsewhere.
    for (bad, why) in [
        (json!({"intersects": "everywhere"}), "intersects is GeoJSON"),
        (json!({"intersects": 7}), "intersects is GeoJSON"),
        (json!({"intersects": {"type": "Point", "coordinates": [500, 0]}}), "longitude"),
        (json!({"intersects": {"type": "Point", "coordinates": "x"}}), "isn't GeoJSON geometry"),
        (json!({"intersects": {"type": "FeatureCollection", "features": []}}), "no point, line or polygon"),
        (json!({"intersects": point, "buffer": -1}), "buffer is a distance of 0 to"),
        (json!({"intersects": point, "buffer": "far"}), "buffer is a number"),
        (json!({"intersects": point, "buffer": 1e12}), "buffer is a distance of 0 to"),
    ] {
        let mut q = bad.clone();
        q["url"] = json!(api);
        let e = s.run("stac.search", &q).unwrap_err();
        assert!(e.contains(why), "{bad}: {e}");
    }
    let e = s.run("stac.area", &json!({"path": "/no/such/file.geojson"})).unwrap_err();
    assert!(e.contains("/no/such/file.geojson"), "{e}");
    let e = s.run("stac.area", &json!({"layer": "nowhere"})).unwrap_err();
    assert!(e.contains("nowhere"), "{e}");

    // A selected feature without geometry is counted, once, and the rest still make the area.
    s.run(
        "layer.addDataText",
        &json!({"fileName": "gaps.geojson", "text": json!({"type": "FeatureCollection", "features": [
        {"type": "Feature", "properties": {}, "geometry": {"type": "Point", "coordinates": [7.5, 46.5]}},
        {"type": "Feature", "properties": {}, "geometry": null},
        {"type": "Feature", "properties": {}, "geometry": null}]}).to_string()}),
    )
    .unwrap();
    let id = s.map().layer_by_name("gaps").unwrap().id;
    s.map_mut().layer_mut(id).unwrap().selection = vec![0, 1, 2];
    let r = s.run("stac.area", &json!({"layer": "gaps"})).unwrap();
    assert_eq!(r["intersects"], json!({"type": "Point", "coordinates": [7.5, 46.5]}));
    assert_eq!(said(&s, "2 selected feature(s) have no geometry"), 1);
    // Only the features with geometry selected: nothing to say.
    s.map_mut().layer_mut(id).unwrap().selection = vec![0];
    let before = said(&s, "have no geometry");
    s.run("stac.area", &json!({"layer": "gaps"})).unwrap();
    assert_eq!(said(&s, "have no geometry"), before);
}
