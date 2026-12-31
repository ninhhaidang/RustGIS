use crate::{
    common::{isolate, new_session},
    ogc_server,
};
use rustgis_engine::{Project, Session, sample};
use serde_json::{Value, json};

#[test]
fn ogc_landing_fixture_lists_and_loads_features() {
    use ogc_server::{CATALOG, ITEMS, ROOT, Server};
    let server = Server::fixture();
    let mut session = new_session(Project::default());
    let listing = session.run("service.layers", &json!({"url": server.root()})).unwrap();
    assert_eq!(listing["count"], 1);
    assert_eq!(listing["layers"][0]["name"], "places");
    assert_eq!(listing["layers"][0]["source_url"], format!("{}{CATALOG}?f=json&key=fixture-key", server.base));
    assert_eq!(listing["layers"][0]["offer"]["url"], format!("{}{ITEMS}?key=fixture-key&limit=10000", server.base));
    assert!(listing.get("next").is_none());
    let result = session.run("service.add", &json!({"url": server.root(), "layer": "places"})).unwrap();
    assert_eq!(result["features"], 1);
    let dataset = &session.map().layer_by_name("Places").unwrap().dataset;
    assert_eq!(dataset.features.len(), 1);
    assert_eq!(dataset.features[0].geometry, Some(rustgis_data::Geometry::Point(rustgis_data::Coord::new(10., 50.))));
    let name = dataset.fields.iter().position(|f| f.name == "name").unwrap();
    assert_eq!(dataset.features[0].attrs[name], rustgis_data::Value::Text("Test Place".into()));
    server.assert_fixture_requests(&[ROOT, CATALOG, ROOT, CATALOG, ITEMS]);
}

#[test]
fn ogc_landing_supplied_documents_never_fetch_capabilities() {
    use ogc_server::{CATALOG, Server, fixture_collections, fixture_landing};
    let server = Server::fixture();
    let mut session = new_session(Project::default());
    let mut params = json!({"url":server.root(), "text":fixture_landing()});
    let initial = session.run("service.layers", &params).unwrap();
    assert_eq!(initial["count"], 0);
    let next = initial["next"].as_str().unwrap();
    assert_eq!(next, format!("{}{CATALOG}?f=json&key=fixture-key", server.base));
    params["documents"] = json!([{"url":next,"text":fixture_collections()}]);
    let complete = session.run("service.layers", &params).unwrap();
    assert_eq!(complete["count"], 1);
    assert!(complete.get("next").is_none());
    assert!(server.requests().is_empty());
    params["documents"][0]["text"] = json!("{\"collections\":[]}");
    let empty = session.run("service.layers", &params).unwrap();
    assert_eq!(empty["count"], 0);
    assert!(empty.get("next").is_none());
}

#[test]
fn ogc_landing_keeps_map_tiles_and_collection_provenance() {
    use ogc_server::{CATALOG, ITEMS, Route, Server, fixture_collections, fixture_features, fixture_landing};
    let mut landing: Value = serde_json::from_str(fixture_landing()).unwrap();
    landing["links"].as_array_mut().unwrap().push(json!({
        "rel":"tilesets-map", "type":"application/json", "href":"/map/tiles"
    }));
    let mut collections: Value = serde_json::from_str(fixture_collections()).unwrap();
    // The dataset map and a feature collection can share the id "map".
    collections["collections"][0]["id"] = json!("map");
    let server = Server::new(vec![Route::new(ITEMS, fixture_features())]);
    let root = format!("{}?f=json", server.root());
    let catalog = format!("{}{CATALOG}?f=json&key=fixture-key", server.base);
    let mut params = json!({"url":server.root(),"text":landing.to_string(),"documents":[{"url":catalog,"text":collections.to_string()}]});
    let mut session = new_session(Project::default());
    let listing = session.run("service.layers", &params).unwrap();
    assert_eq!(listing["count"], 2);
    assert_eq!(listing["kind"], "OGC API Features and Tiles");
    assert_eq!(listing["layers"][0]["source_url"], root);
    assert_eq!(listing["layers"][1]["source_url"], catalog);
    params["layer"] = json!("map");
    params["source_url"] = json!(root);
    params["tiles"] = json!(format!("{}/map/tiles/{{z}}/{{x}}/{{y}}.png", server.base));
    session.run("service.add", &params).unwrap();
    assert_eq!(session.map().tiles.len(), 1);
    assert!(session.map().tiles[0].url.contains("/map/tiles/"));
    params["source_url"] = json!(catalog);
    session.run("service.add", &params).unwrap();
    assert_eq!(session.map().layer_by_name("Places").unwrap().dataset.features.len(), 1);
    server.assert_fixture_requests(&[ITEMS]);

    // A bad collections answer must not discard the landing page's usable map.
    params["documents"][0]["text"] = json!("not JSON");
    let partial = session.run("service.layers", &params).unwrap();
    assert_eq!(partial["count"], 1);
    assert!(partial.get("next").is_none());
    assert!(!partial["notes"].as_array().unwrap().is_empty());
}

#[test]
fn ogc_landing_discovery_is_bounded_and_checks_addresses() {
    let mut session = new_session(Project::default());
    let link = |url: &str| json!({"links":[{"rel":"data","type":"application/json","href":url}]}).to_string();
    // The root read from the internet (the app's record of it): it may not link into the local
    // network. Its own address on its own record, as the record is process-wide.
    let root = "https://landing-web.example.org/ogc/root";
    rustgis_render::rustgis_tiles::cache::restrict_to_public(root);
    for target in ["http://127.0.0.1/catalog", "http://169.254.169.254/catalog", "file:///etc/passwd"] {
        let result = session.run("service.layers", &json!({"url":root,"text":link(target)}));
        assert!(result.is_err(), "{target}");
    }
    let error = session.run("service.layers", &json!({"url":root,"text":link(&format!("{root}?f=json"))})).unwrap_err();
    assert!(error.contains("loop"), "{error}");
    let docs: Vec<Value> = (1..=31)
        .map(|n| {
            json!({
                "url":format!("https://example.org/ogc/{n}"),
                "text":link(&format!("https://example.org/ogc/{}",n+1))
            })
        })
        .collect();
    let error = session.run("service.layers", &json!({"url":root,"text":link("https://example.org/ogc/1"),"documents":docs})).unwrap_err();
    assert!(error.contains("32 documents"), "{error}");
    let docs = json!([
        {"url":"https://example.org/ogc/a","text":link("https://example.org/ogc/b")},
        {"url":"https://example.org/ogc/b","text":link("https://example.org/ogc/a")}
    ]);
    assert!(
        session
            .run("service.layers", &json!({"url":root,"text":link("https://example.org/ogc/a"),"documents":docs}))
            .unwrap_err()
            .contains("loop")
    );
    for documents in [json!({}), json!([{}]), json!([{"url":root,"text":23}]), json!([{}, {}, {}, {}])] {
        assert!(session.run("service.layers", &json!({"url":root,"text":ogc_server::fixture_landing(),"documents":documents})).is_err());
    }
    for text in ["{", "{}", "{\"links\":[]}"] {
        assert!(session.run("service.layers", &json!({"url":root,"text":text})).is_err());
    }
}

#[test]
fn ogc_landing_http_failure_keeps_existing_map_layers() {
    use ogc_server::{CATALOG, ROOT, Route, Server, fixture_landing};
    for with_map in [false, true] {
        let mut landing: Value = serde_json::from_str(fixture_landing()).unwrap();
        if with_map {
            landing["links"].as_array_mut().unwrap().push(json!({"rel":"tilesets-map","href":"/map/tiles"}));
        }
        let mut bad = Route::new(CATALOG, "unavailable");
        bad.status = 503;
        let server = Server::new(vec![Route::new(ROOT, &landing.to_string()), bad]);
        let mut session = new_session(Project::default());
        let result = session.run("service.layers", &json!({"url":server.root()}));
        if with_map {
            let result = result.unwrap();
            assert_eq!(result["count"], 1);
            assert!(result.get("next").is_none());
            assert!(result["notes"].as_array().unwrap().iter().any(|n| n.as_str().unwrap().contains("503")));
        } else {
            assert!(result.unwrap_err().contains("503"));
        }
        server.assert_fixture_requests(&[ROOT, CATALOG]);
    }
}

#[test]
fn ogc_group_import_refresh_and_persistence() {
    use ogc_server::{CATALOG, ITEMS, LINE_ITEMS, ROOT, Server, fixture_features};
    let server = Server::group_fixture();
    let mut s = new_session(Project::default());
    let added = s.run("service.import", &json!({"url":server.root()})).unwrap();
    let group = added["group"].as_u64().unwrap() as u32;
    assert_eq!(s.map().service_groups.len(), 1);
    assert_eq!(s.map().service_groups[0].name, "My OGC Layer");
    assert_eq!(s.map().service_groups[0].children.len(), 2);
    assert_eq!(s.map().layers.len(), 2);
    let points = s.map().layer_by_name("Places").unwrap().id;
    let lines = s.map().layer_by_name("Routes").unwrap().id;
    assert_eq!(s.map().layer(lines).unwrap().geometry_type(), rustgis_data::GeometryType::Polyline);
    server.assert_fixture_requests(&[ROOT, CATALOG, ITEMS, LINE_ITEMS]);
    // One operation, one undo entry, including the parent and all children.
    s.run("edit.undo", &Value::Null).unwrap();
    assert!(s.map().layers.is_empty());
    assert!(s.map().service_groups.is_empty());
    s.run("edit.redo", &Value::Null).unwrap();
    s.run("layer.rename", &json!({"layer":points,"name":"My places"})).unwrap();
    s.run("layer.color", &json!({"layer":points,"color":"#123456"})).unwrap();
    s.run("layer.visibility", &json!({"layer":points,"visible":false})).unwrap();
    let style = serde_json::to_value(&s.map().layer(points).unwrap().renderer).unwrap();
    let old_lines = serde_json::to_value(&s.map().layer(lines).unwrap().dataset).unwrap();
    let project = serde_json::to_string(&s.project).unwrap();
    s = new_session(Project::from_json(&project).unwrap());
    assert_eq!(s.map().service_groups[0].id, group);
    server.set(ITEMS, &fixture_features().replace("Test Place", "Updated Place"));
    let before = server.requests().len();
    s.run("service.refresh", &json!({"layer":points})).unwrap();
    let point = s.map().layer(points).unwrap();
    assert_eq!(point.name, "My places");
    assert!(!point.visible);
    assert_eq!(serde_json::to_value(&point.renderer).unwrap(), style);
    assert!(serde_json::to_string(&point.dataset).unwrap().contains("Updated Place"));
    assert_eq!(serde_json::to_value(&s.map().layer(lines).unwrap().dataset).unwrap(), old_lines);
    assert_eq!(server.requests()[before..].iter().map(|r| r.path.as_str()).collect::<Vec<_>>(), [ROOT, CATALOG, ITEMS]);
    let before = server.requests().len();
    s.run("service.refresh", &json!({"group":group})).unwrap();
    assert_eq!(server.requests()[before..].iter().map(|r| r.path.as_str()).collect::<Vec<_>>(), [ROOT, CATALOG, ITEMS, LINE_ITEMS]);
    assert_eq!(s.map().service_groups[0].children.iter().map(|c| c.layer).collect::<Vec<_>>(), [points, lines]);
    assert!(!s.map().layer(points).unwrap().visible);
}

/// A service group's name over 200 characters is refused with its length, not cut without a word.
#[test]
fn a_service_groups_long_name_is_refused() {
    use rustgis_map::{ServiceChild, ServiceGroup};
    isolate();
    let mut s = new_session(sample::world_project());
    let layer = s.map().layers[0].id;
    let group = s.map_mut().add_service_group(ServiceGroup {
        id: 0,
        name: "Survey".into(),
        url: String::new(),
        kind: "wms".into(),
        anonymous: false,
        expanded: true,
        children: vec![ServiceChild { layer, collection: "a".into(), source_url: String::new() }],
    });
    let was = s.map().layers[0].visible;
    let refused = |s: &mut Session, name: Value| {
        let e = s.run("service.group", &json!({"group": group, "name": name, "visible": !was, "expanded": false})).unwrap_err();
        // A refused name changes nothing else.
        let g = &s.map().service_groups[0];
        assert_eq!((g.name.as_str(), g.expanded), ("Survey", true));
        assert_eq!(s.map().layers[0].visible, was);
        // Nor does it remove the group.
        let removing = s.run("service.group", &json!({"group": group, "name": name, "remove": true})).unwrap_err();
        assert_eq!(removing.to_string(), e.to_string());
        assert_eq!((s.map().service_groups.len(), s.map().layers[0].id), (1, layer));
        e.to_string()
    };
    let e = refused(&mut s, json!("x".repeat(201)));
    assert!(e.contains("201 characters") && e.contains("at most 200"), "{e}");
    let e = refused(&mut s, json!(" "));
    assert!(e.contains("name is required"), "{e}");
    let e = refused(&mut s, json!(5));
    assert!(e.contains("name must be text"), "{e}");
    // 200 characters, counted without the spaces around them, are taken.
    let name = "é".repeat(200);
    s.run("service.group", &json!({"group": group, "name": format!(" {name} "), "visible": !was})).unwrap();
    assert_eq!(s.map().service_groups[0].name, name);
    assert_eq!(s.map().layers[0].visible, !was);
}

/// Importing a service group frames the first one on an empty map and leaves the view where it is
/// when the map already shows something.
#[test]
fn importing_a_service_group_keeps_the_view() {
    use ogc_server::Server;
    let server = Server::group_fixture();
    // A new map frames the group imported first: its point at 10° E, 50° N and the line from it.
    let mut e = new_session(Project::default());
    e.run("service.import", &json!({"url": server.root()})).unwrap();
    let at = e.map().center_lonlat();
    assert!((at.x - 10.5).abs() < 0.1 && (at.y - 50.5).abs() < 0.5, "{at:?}");
    let mut s = new_session(Project::default());
    let point = r#"{"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {}, "geometry": {"type": "Point", "coordinates": [0, 0]}}]}"#;
    s.run("layer.addDataText", &json!({"fileName": "origin.geojson", "text": point})).unwrap();
    s.run("map.zoomToExtent", &json!({"extent": [0.0, 0.0, 10.0, 10.0]})).unwrap();
    let before = s.map().camera;
    s.run("service.import", &json!({"url": server.root()})).unwrap();
    assert_eq!(s.map().camera, before);
    // Removing its layers leaves the map empty even though the service group keeps their stale
    // entries: the next layer added is framed.
    let mut g = new_session(Project::default());
    g.run("service.import", &json!({"url": server.root()})).unwrap();
    let ids: Vec<u32> = g.map().service_groups[0].children.iter().map(|c| c.layer).collect();
    assert_eq!(ids.len(), 2);
    g.run("layer.remove", &json!({"layer": ids})).unwrap();
    assert!(g.map().layers.is_empty());
    assert!(!g.map().service_groups[0].children.is_empty(), "the service group keeps its entries");
    let far = r#"{"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {}, "geometry": {"type": "Point", "coordinates": [151.2, -33.9]}}]}"#;
    g.run("layer.addDataText", &json!({"fileName": "far.geojson", "text": far})).unwrap();
    let at = g.map().center_lonlat();
    assert!((at.x - 151.2).abs() < 0.1 && (at.y + 33.9).abs() < 0.5, "{at:?}");
}

#[test]
fn ogc_group_failures_are_atomic_and_membership_refreshes() {
    use ogc_server::{CATALOG, ITEMS, LINE_ITEMS, Server, fixture_collections, fixture_group_collections, fixture_lines};
    let server = Server::group_fixture();
    let mut s = new_session(Project::default());
    server.set(LINE_ITEMS, "not GeoJSON");
    assert!(s.run("service.import", &json!({"url":server.root()})).is_err());
    assert!(s.map().layers.is_empty());
    assert!(s.map().service_groups.is_empty());
    server.set(LINE_ITEMS, fixture_lines());
    let group = s.run("service.import", &json!({"url":server.root()})).unwrap()["group"].clone();
    let old = serde_json::to_value(&s.project).unwrap();
    server.set(ITEMS, r#"{"type":"FeatureCollection","features":[]}"#);
    server.set(LINE_ITEMS, "not GeoJSON");
    assert!(s.run("service.refresh", &json!({"group":group})).is_err());
    assert_eq!(serde_json::to_value(&s.project).unwrap(), old);
    // A failed linked document must not masquerade as an empty collection list.
    server.set(CATALOG, "not JSON");
    assert!(s.run("service.refresh", &json!({"group":group})).is_err());
    assert_eq!(serde_json::to_value(&s.project).unwrap(), old);
    server.set(CATALOG, fixture_collections());
    s.run("service.refresh", &json!({"group":group})).unwrap();
    assert_eq!(s.map().layers.len(), 1);
    assert_eq!(s.map().service_groups[0].children.len(), 1);
    assert!(s.map().layers[0].dataset.features.is_empty());
    s.run("edit.undo", &Value::Null).unwrap();
    // Undo deliberately invalidates geometry caches; compare all persisted state except that revision.
    let mut restored = serde_json::to_value(&s.project).unwrap();
    for layer in restored["maps"][0]["layers"].as_array_mut().unwrap() {
        layer["geometry_rev"] = json!(0);
    }
    assert_eq!(restored, old);
    server.set(CATALOG, fixture_group_collections());
    server.set(LINE_ITEMS, fixture_lines());
    s.run("service.refresh", &json!({"group":group})).unwrap();
    let point = s.map().layer_by_name("Places").unwrap().id;
    s.run("layer.remove", &json!({"layer":point})).unwrap();
    s.run("service.refresh", &json!({"group":group})).unwrap();
    assert_eq!(s.map().layers.len(), 2);
    assert!(s.map().layer_by_name("Places").is_some());
    s.run("service.group", &json!({"group":group,"visible":false,"expanded":false,"name":"Survey"})).unwrap();
    assert!(s.map().layers.iter().all(|l| !l.visible));
    assert_eq!(s.map().service_groups[0].name, "Survey");
    assert!(!s.map().service_groups[0].expanded);
    // A newly advertised collection joins the group; a hidden group stays hidden.
    let mut more: Value = serde_json::from_str(fixture_group_collections()).unwrap();
    more["collections"].as_array_mut().unwrap().push(json!({"id":"new-routes","title":"New Routes",
        "links":[{"rel":"items","type":"application/geo+json","href":"/new-routes"}]}));
    server.set("/new-routes", fixture_lines());
    server.set(CATALOG, &more.to_string());
    s.run("service.refresh", &json!({"group":group})).unwrap();
    assert_eq!(s.map().service_groups[0].children.len(), 3);
    assert_eq!(s.map().layers.len(), 3);
    assert!(s.map().layers.iter().all(|l| !l.visible));
    assert!(s.map().layer_by_name("New Routes").is_some());
    s.run("service.group", &json!({"group":group,"remove":true})).unwrap();
    assert!(s.map().layers.is_empty());
    assert!(s.map().service_groups.is_empty());
}

#[test]
fn ogc_group_supplied_responses_never_fetch_and_need_every_child() {
    use ogc_server::{CATALOG, ROOT, fixture_features, fixture_group_collections, fixture_landing, fixture_lines};
    let mut s = new_session(Project::default());
    let mut p = json!({"url":format!("https://example.org{ROOT}"), "text":fixture_landing(),
        "documents":[{"url":format!("https://example.org{CATALOG}?f=json&key=fixture-key"),"text":fixture_group_collections()}]});
    let plan = s.run("service.groupPlan", &p).unwrap();
    let points = plan["layers"][0]["offer"]["url"].clone();
    let lines = plan["layers"][1]["offer"]["url"].clone();
    p["responses"] = json!([{"url":points,"text":fixture_features()}]);
    assert!(s.run("service.import", &p).unwrap_err().contains("missing downloaded response"));
    assert!(s.map().layers.is_empty());
    p["responses"] = json!([{"url":points,"text":fixture_features()},{"url":lines,"text":fixture_lines()}]);
    let imported = s.run("service.import", &p).unwrap();
    assert_eq!(s.map().layers.len(), 2);
    assert_eq!(s.map().service_groups[0].children.len(), 2);
    let places = s.map().layer_by_name("Places").unwrap().id;
    let layer = s.map_mut().layer_mut(places).unwrap();
    layer.definition_query = Some("name = 'Test Place'".into());
    layer.display_filters = vec![rustgis_map::effects::DisplayFilter {
        name: "Named".into(),
        min_scale: None,
        max_scale: None,
        where_: "name = 'Test Place'".into(),
    }];
    p["group"] = imported["group"].clone();
    let clean_mark = s.notice_mark();
    s.run("service.refresh", &p).unwrap();
    let clean_filter_notices: Vec<_> = s
        .notices_since(clean_mark)
        .iter()
        .filter(|n| n.text.contains("definition query") || n.text.contains("display filter"))
        .map(|n| n.text.as_str())
        .collect();
    assert_eq!(clean_filter_notices, Vec::<&str>::new());

    s.map_mut().layer_mut(places).unwrap().definition_query = Some("   ".into());
    let blank_mark = s.notice_mark();
    s.run("service.refresh", &p).unwrap();
    let blank_query_notices: Vec<_> =
        s.notices_since(blank_mark).iter().filter(|n| n.text.contains("definition query")).map(|n| (n.text.as_str(), n.loss())).collect();
    assert_eq!(
        blank_query_notices,
        vec![(
            "Places: its definition query can't be read on the reloaded fields, so it was removed: the expression is empty",
            Some(rustgis_data::loss::LossCode::AssumedNoQuery),
        )]
    );
    assert!(s.map().layer(places).unwrap().definition_query.is_none());

    let layer = s.map_mut().layer_mut(places).unwrap();
    layer.definition_query = Some("name = 'Test Place'".into());
    layer.name = "1234567890123456789012345678901234567890123456789012345678901234567890".into();
    let without_name = fixture_features().replace(r#""name":"Test Place""#, r#""replacement":"New""#);
    p["responses"] = json!([{"url":points,"text":without_name},{"url":lines,"text":fixture_lines()}]);
    let dropped_mark = s.notice_mark();
    s.run("service.refresh", &p).unwrap();
    let dropped_filter_notices: Vec<_> = s
        .notices_since(dropped_mark)
        .iter()
        .filter(|n| n.text.contains("definition query") || n.text.contains("display filter"))
        .map(|n| (n.text.as_str(), n.loss()))
        .collect();
    assert_eq!(
        dropped_filter_notices,
        vec![
            (
                "123456789012345678901234567890123456789012345678901234567890…: its definition query can't be read on the reloaded fields, so it was removed: no field named 'name'",
                Some(rustgis_data::loss::LossCode::AssumedNoQuery),
            ),
            (
                "123456789012345678901234567890123456789012345678901234567890…: 1 display filter(s) can't be read on the reloaded fields, so they were removed: no field named 'name'",
                Some(rustgis_data::loss::LossCode::DroppedDisplayFilter),
            ),
        ]
    );
    assert!(s.map().layer(places).unwrap().definition_query.is_none());
    assert!(s.map().layer(places).unwrap().display_filters.is_empty());

    s.map_mut().layer_mut(places).unwrap().display_filters =
        [("Missing name", "name = 'Test Place'"), ("Still missing name", "name IS NOT NULL"), ("Readable", "replacement = 'New'")]
            .into_iter()
            .map(|(name, where_)| rustgis_map::effects::DisplayFilter {
                name: name.into(),
                min_scale: None,
                max_scale: None,
                where_: where_.into(),
            })
            .collect();
    let two_dropped_mark = s.notice_mark();
    s.run("service.refresh", &p).unwrap();
    let two_dropped_notices: Vec<_> = s
        .notices_since(two_dropped_mark)
        .iter()
        .filter(|n| n.text.contains("display filter"))
        .map(|n| (n.text.as_str(), n.loss()))
        .collect();
    assert_eq!(
        two_dropped_notices,
        vec![(
            "123456789012345678901234567890123456789012345678901234567890…: 2 display filter(s) can't be read on the reloaded fields, so they were removed: no field named 'name'",
            Some(rustgis_data::loss::LossCode::DroppedDisplayFilter),
        )]
    );
    assert_eq!(s.map().layer(places).unwrap().display_filters.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), vec!["Readable"]);

    // When several refreshed layers lose definition queries or display filters in the same
    // refresh, each kind emits one counted notice naming the affected layers.
    let routes = s.map().layer_by_name("Routes").unwrap().id;
    let places_layer = s.map_mut().layer_mut(places).unwrap();
    places_layer.name = "Places".into();
    places_layer.definition_query = Some("name = 'Test Place'".into());
    places_layer.display_filters =
        [("Missing name", "name = 'Test Place'"), ("Still missing", "name IS NOT NULL"), ("Readable", "replacement = 'New'")]
            .into_iter()
            .map(|(name, where_)| rustgis_map::effects::DisplayFilter {
                name: name.into(),
                min_scale: None,
                max_scale: None,
                where_: where_.into(),
            })
            .collect();
    let routes_layer = s.map_mut().layer_mut(routes).unwrap();
    routes_layer.definition_query = Some("name = 'Test Route'".into());
    routes_layer.display_filters = vec![rustgis_map::effects::DisplayFilter {
        name: "Missing route name".into(),
        min_scale: None,
        max_scale: None,
        where_: "name = 'Test Route'".into(),
    }];
    let lines_without_name = fixture_lines().replace(r#""name":"Test Route""#, r#""label":"Route 1""#);
    p["responses"] = json!([{"url":points,"text":without_name},{"url":lines,"text":lines_without_name}]);
    let multi_mark = s.notice_mark();
    s.run("service.refresh", &p).unwrap();
    let multi_notices: Vec<_> = s
        .notices_since(multi_mark)
        .iter()
        .filter(|n| n.text.contains("definition quer") || n.text.contains("display filter"))
        .map(|n| (n.text.as_str(), n.loss()))
        .collect();
    assert_eq!(
        multi_notices,
        vec![
            (
                "2 refreshed service layers had definition queries that can't be read on the reloaded fields, so they were removed: Places: no field named 'name', Routes: no field named 'name'",
                Some(rustgis_data::loss::LossCode::AssumedNoQuery),
            ),
            (
                "3 display filter(s) across 2 refreshed service layers can't be read on the reloaded fields, so they were removed: Places (2): no field named 'name', Routes (1): no field named 'name'",
                Some(rustgis_data::loss::LossCode::DroppedDisplayFilter),
            ),
        ]
    );
    assert!(s.map().layer(places).unwrap().definition_query.is_none());
    assert!(s.map().layer(routes).unwrap().definition_query.is_none());
    assert_eq!(s.map().layer(places).unwrap().display_filters.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), vec!["Readable"]);
    assert!(s.map().layer(routes).unwrap().display_filters.is_empty());
    for id in ["service.import", "service.refresh", "service.groupPlan"] {
        assert!(s.registry.get(id).is_some_and(|c| c.effects.contains(rustgis_engine::policy::Effect::Network)), "{id}");
    }
}

#[test]
fn ogc_group_refresh_keeps_children_across_rotated_keys_and_rejects_bad_answers() {
    use ogc_server::{CATALOG, ROOT, fixture_features, fixture_group_collections, fixture_landing, fixture_lines};
    let doc = |key: &str| {
        json!({"url":format!("https://example.org{ROOT}"), "text":fixture_landing().replace("fixture-key", key),
            "documents":[{"url":format!("https://example.org{CATALOG}?f=json&key={key}"),
                "text":fixture_group_collections().replace("fixture-key", key)}]})
    };
    let answers = |s: &mut Session, p: &Value, points: &str, lines: &str| {
        let plan = s.run("service.groupPlan", p).unwrap();
        json!([{"url":plan["layers"][0]["offer"]["url"],"text":points},{"url":plan["layers"][1]["offer"]["url"],"text":lines}])
    };
    let mut s = new_session(Project::default());
    let mut p = doc("fixture-key");
    p["responses"] = answers(&mut s, &p, fixture_features(), fixture_lines());
    let added = s.run("service.import", &p).unwrap();
    let group = added["group"].clone();
    let ids: Vec<u32> = s.map().service_groups[0].children.iter().map(|c| c.layer).collect();
    s.run("layer.rename", &json!({"layer":ids[0], "name":"Renamed"})).unwrap();
    s.map_mut().label_lock = Some(vec![((ids[0], 0, 0, 0), Default::default()), ((ids[1], 0, 0, 0), Default::default())]);

    // A rotated key changes every source address but not the collections: the children stay.
    let mut q = doc("rotated-key");
    q["responses"] = answers(&mut s, &q, fixture_features(), fixture_lines());
    q["group"] = group.clone();
    s.run("service.refresh", &q).unwrap();
    let g = &s.map().service_groups[0];
    assert_eq!(g.children.iter().map(|c| c.layer).collect::<Vec<_>>(), ids);
    assert!(g.children.iter().all(|c| c.source_url.contains("rotated-key")), "{:?}", g.children);
    assert_eq!(s.map().layers.len(), 2);
    assert_eq!(s.map().layer(ids[0]).unwrap().name, "Renamed");
    assert!(s.map().label_lock.as_ref().is_some_and(|l| l.is_empty()));

    // A child refresh follows a second rotation and records its new source.
    let mut c = doc("third-key");
    c["responses"] = answers(&mut s, &c, fixture_features(), fixture_lines());
    c["layer"] = json!(ids[1]);
    s.run("service.refresh", &c).unwrap();
    let g = &s.map().service_groups[0];
    assert!(g.children[1].source_url.contains("third-key") && g.children[0].source_url.contains("rotated-key"));
    assert_eq!(s.map().layers.len(), 2);

    // A FeatureCollection without a features array is malformed, not empty; `[]` is empty.
    let before = s.map().layer(ids[0]).unwrap().dataset.features.len();
    for bad in [r#"{"type":"FeatureCollection"}"#, r#"{"type":"FeatureCollection","features":null}"#] {
        let mut r = doc("rotated-key");
        r["responses"] = answers(&mut s, &r, bad, fixture_lines());
        r["group"] = group.clone();
        assert!(s.run("service.refresh", &r).unwrap_err().contains("FeatureCollection"));
        assert_eq!(s.map().layer(ids[0]).unwrap().dataset.features.len(), before);
    }
    let mut r = doc("rotated-key");
    r["responses"] = answers(&mut s, &r, r#"{"type":"FeatureCollection","features":[]}"#, fixture_lines());
    r["group"] = group.clone();
    s.run("service.refresh", &r).unwrap();
    assert_eq!(s.map().layer(ids[0]).unwrap().dataset.features.len(), 0);

    // A collections document past the listing limit can't be imported or refresh the group.
    let many: Vec<Value> = (0..2001)
        .map(|i| json!({"id":format!("c{i}"),"links":[{"rel":"items","type":"application/geo+json","href":format!("collections/c{i}/items")}]}))
        .collect();
    let mut t = doc("fixture-key");
    t["documents"][0]["text"] = json!(json!({"collections":many}).to_string());
    assert!(s.run("service.groupPlan", &t).unwrap_err().contains("more than 2000"));
    t["group"] = group;
    assert!(s.run("service.refresh", &t).unwrap_err().contains("more than 2000"));
    assert_eq!(s.map().layers.len(), 2);
}

/// A refresh that drops the field a layer's markers are sized by clears the mapping and says so;
/// one that keeps it keeps the mapping without a word.
#[test]
fn ogc_refresh_clears_a_size_mapping_whose_field_goes() {
    use ogc_server::{ITEMS, Server, fixture_features};
    let server = Server::group_fixture();
    let features = |properties: Value| {
        let mut doc: Value = serde_json::from_str(fixture_features()).unwrap();
        doc["features"][0]["properties"] = properties;
        doc.to_string()
    };
    server.set(ITEMS, &features(json!({"name":"Place", "value":12})));
    let mut s = new_session(Project::default());
    let group = s.run("service.import", &json!({"url":server.root()})).unwrap()["group"].clone();
    let layer = s.map().layer_by_name("Places").unwrap().id;
    s.run("layer.symbology", &json!({"layer":layer, "type":"unique", "field":"name"})).unwrap();
    s.run("layer.sizeBy", &json!({"layer":layer, "field":"value", "min":0, "max":20})).unwrap();
    let said = |s: &Session| s.notices.iter().filter(|n| n.text.contains("keep their class sizes (1: Places)")).count();
    s.run("service.refresh", &json!({"group":group})).unwrap();
    assert!(s.map().layer(layer).unwrap().size_by.is_some());
    assert_eq!(said(&s), 0);
    server.set(ITEMS, &features(json!({"name":"Place"})));
    s.run("service.refresh", &json!({"group":group})).unwrap();
    let l = s.map().layer(layer).unwrap();
    assert!(l.size_by.is_none() && matches!(l.renderer, rustgis_map::Renderer::Unique { .. }), "the colours stay");
    assert_eq!(said(&s), 1);
    s.run("edit.undo", &Value::Null).unwrap();
    assert!(s.map().layer(layer).unwrap().size_by.is_some(), "undo brings it back");
}

/// A refresh that drops the field a heat map is weighed by counts each point 1 and says so; one
/// that keeps it keeps the weight without a word (#882 piece 8b).
#[test]
fn ogc_refresh_clears_a_heat_map_weight_whose_field_goes() {
    use ogc_server::{ITEMS, Server, fixture_features};
    let server = Server::group_fixture();
    let features = |properties: Value| {
        let mut doc: Value = serde_json::from_str(fixture_features()).unwrap();
        doc["features"][0]["properties"] = properties;
        doc.to_string()
    };
    server.set(ITEMS, &features(json!({"name":"Place", "value":12})));
    let mut s = new_session(Project::default());
    let group = s.run("service.import", &json!({"url":server.root()})).unwrap()["group"].clone();
    let layer = s.map().layer_by_name("Places").unwrap().id;
    s.run("layer.aggregation", &json!({"layer":layer, "shape":"heatmap", "weight":"value * 2"})).unwrap();
    let weight = |s: &Session| s.map().layer(layer).unwrap().aggregation.as_ref().and_then(|a| a.heat.as_ref()?.weight.clone());
    let said = |s: &Session| s.notices.iter().filter(|n| n.text.contains("count each point 1 (1: Places)")).count();
    s.run("service.refresh", &json!({"group":group})).unwrap();
    assert_eq!(weight(&s).as_deref(), Some("value * 2"));
    assert_eq!(said(&s), 0);
    server.set(ITEMS, &features(json!({"name":"Place"})));
    s.run("service.refresh", &json!({"group":group})).unwrap();
    assert_eq!(weight(&s), None);
    assert!(s.map().layer(layer).unwrap().aggregation.as_ref().is_some_and(|a| a.heat.is_some()), "still a heat map");
    assert_eq!(said(&s), 1);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(weight(&s).as_deref(), Some("value * 2"), "undo brings it back");
    // A field the service now gives as text with no numbers weighs nothing either: cleared, said.
    s.run("layer.aggregation", &json!({"layer":layer, "shape":"heatmap", "weight":"value"})).unwrap();
    server.set(ITEMS, &features(json!({"name":"Place", "value":"twelve"})));
    s.run("service.refresh", &json!({"group":group})).unwrap();
    assert_eq!(weight(&s), None);
    assert_eq!(said(&s), 2);
    // Nor one whose values have all gone empty.
    server.set(ITEMS, &features(json!({"name":"Place", "value":12})));
    s.run("service.refresh", &json!({"group":group})).unwrap();
    s.run("layer.aggregation", &json!({"layer":layer, "shape":"heatmap", "weight":"value"})).unwrap();
    server.set(ITEMS, &features(json!({"name":"Place", "value":null})));
    s.run("service.refresh", &json!({"group":group})).unwrap();
    assert_eq!(weight(&s), None);
    assert_eq!(said(&s), 3);
    // Nor one the service now gives no rows.
    server.set(ITEMS, &features(json!({"name":"Place", "value":12})));
    s.run("service.refresh", &json!({"group":group})).unwrap();
    s.run("layer.aggregation", &json!({"layer":layer, "shape":"heatmap", "weight":"value"})).unwrap();
    server.set(ITEMS, &json!({"type":"FeatureCollection","features":[]}).to_string());
    s.run("service.refresh", &json!({"group":group})).unwrap();
    assert_eq!(weight(&s), None);
    assert_eq!(said(&s), 4);
    // An answer the service cut short keeps the weight, even when the points it gave lack its
    // field: those it left out might hold it.
    server.set(ITEMS, &features(json!({"name":"Place", "value":12})));
    s.run("service.refresh", &json!({"group":group})).unwrap();
    s.run("layer.aggregation", &json!({"layer":layer, "shape":"heatmap", "weight":"value"})).unwrap();
    let mut cut: Value = serde_json::from_str(&features(json!({"name":"Place"}))).unwrap();
    cut["exceededTransferLimit"] = json!(true);
    server.set(ITEMS, &cut.to_string());
    s.run("service.refresh", &json!({"group":group})).unwrap();
    assert_eq!(weight(&s).as_deref(), Some("value"));
    assert_eq!(said(&s), 4);
}

#[test]
fn ogc_refresh_reconciles_fields_and_preserves_compatible_settings() {
    use ogc_server::{ITEMS, Server, fixture_features};
    for renderer in ["unique", "graduated", "proportional"] {
        for refresh_child in [false, true] {
            let server = Server::group_fixture();
            let features = |properties: Value| {
                let mut doc: Value = serde_json::from_str(fixture_features()).unwrap();
                doc["features"][0]["properties"] = properties;
                doc.to_string()
            };
            server.set(ITEMS, &features(json!({"name":"Place", "value":12, "keep":1})));
            let mut s = new_session(Project::default());
            let group = s.run("service.import", &json!({"url":server.root()})).unwrap()["group"].clone();
            let layer = s.map().layer_by_name("Places").unwrap().id;
            let target = if refresh_child { json!({"layer":layer}) } else { json!({"group":group}) };
            s.run("layer.symbology", &json!({"layer":layer, "type":renderer, "field":"value"})).unwrap();
            let l = s.map_mut().layer_mut(layer).unwrap();
            l.labels.enabled = true;
            l.labels.default.field = "name".into();
            l.labels.default.size = 19.;
            l.definition_query = Some("value > 0".into());
            l.display_filters = ["value > 0", "keep = 1"]
                .map(|q| rustgis_map::effects::DisplayFilter { name: q.into(), min_scale: None, max_scale: None, where_: q.into() })
                .into();
            let style = l.renderer.clone();
            let labels = l.labels.clone();
            // Reordered and additional fields do not invalidate references by name.
            server.set(ITEMS, &features(json!({"extra":true, "name":"Updated", "value":20, "keep":1})));
            s.run("service.refresh", &target).unwrap();
            let singled = |s: &Session| s.notices.iter().filter(|n| n.text.contains("drawn with a single symbol (1: Places)")).count();
            assert_eq!(singled(&s), 0);
            // Classes by an expression that still reads are kept too.
            s.run("layer.symbology", &json!({"layer":layer, "type":"unique", "expression":"value || ''"})).unwrap();
            let by_expression = s.map().layer(layer).unwrap().renderer.clone();
            s.run("service.refresh", &target).unwrap();
            assert_eq!(s.map().layer(layer).unwrap().renderer, by_expression);
            assert_eq!(singled(&s), 0);
            s.run("edit.undo", &Value::Null).unwrap();
            s.run("edit.undo", &Value::Null).unwrap();
            let l = s.map().layer(layer).unwrap();
            assert_eq!(l.renderer, style);
            assert_eq!(l.labels, labels);
            assert_eq!(l.definition_query.as_deref(), Some("value > 0"));
            assert_eq!(l.display_filters.len(), 2);
            // Geometry is unchanged, but fields used by the old configuration disappear.
            server.set(ITEMS, &features(json!({"replacement":"New", "keep":1})));
            s.run("service.refresh", &target).unwrap();
            let l = s.map().layer(layer).unwrap();
            assert!(matches!(l.renderer, rustgis_map::Renderer::Single(_)));
            assert_eq!(singled(&s), 1, "the classes going is said");
            // Classes by an expression on a field that goes too.
            s.run("edit.undo", &Value::Null).unwrap();
            s.run("layer.symbology", &json!({"layer":layer, "type":"unique", "expression":"value || ''"})).unwrap();
            s.run("service.refresh", &target).unwrap();
            let l = s.map().layer(layer).unwrap();
            assert_eq!(l.renderer, rustgis_map::Renderer::Single(rustgis_map::Symbol::default_for(l.geometry_type(), l.id)));
            assert_eq!(singled(&s), 2);
            s.run("edit.undo", &Value::Null).unwrap();
            s.run("edit.undo", &Value::Null).unwrap();
            s.run("service.refresh", &target).unwrap();
            let l = s.map().layer(layer).unwrap();
            assert!(!l.labels.enabled);
            assert!(l.labels.default.field.is_empty());
            assert_eq!(l.labels.default.size, 19.);
            assert!(l.definition_query.is_none());
            assert_eq!(l.display_filters.len(), 1);
            assert_eq!(l.display_filters[0].where_, "keep = 1");
            s.run("edit.undo", &Value::Null).unwrap();
            let l = s.map().layer(layer).unwrap();
            assert_eq!(l.renderer, style);
            assert_eq!(l.labels, labels);
            // Labels by a text expression that still reads stay on without their field.
            s.map_mut().layer_mut(layer).unwrap().labels.default.by.text = Some("'#' || keep".into());
            server.set(ITEMS, &features(json!({"replacement":"New", "keep":1})));
            s.run("service.refresh", &target).unwrap();
            let l = s.map().layer(layer).unwrap();
            assert!(l.labels.enabled && l.labels.default.by.text.is_some(), "{:?}", l.labels.default);
            assert!(l.labels.default.field.is_empty(), "the field the service dropped isn't kept");
            let lost = |s: &Session| s.notices.iter().filter(|n| n.text.contains("label expressions that don't read")).count();
            assert_eq!(lost(&s), 0, "every expression still reads");
            s.run("edit.undo", &Value::Null).unwrap();
            // A size by a field that goes is kept, said.
            s.map_mut().layer_mut(layer).unwrap().labels.default.by.size = Some("value / 2".into());
            s.run("service.refresh", &target).unwrap();
            assert!(s.notices.iter().any(|n| n.text.ends_with("left out when drawing (1, in Places)")), "{:?}", s.notices.last());
            assert_eq!(s.map().layer(layer).unwrap().labels.default.by.size.as_deref(), Some("value / 2"));
            s.run("edit.undo", &Value::Null).unwrap();
            let l = s.map_mut().layer_mut(layer).unwrap();
            (l.labels.default.by.text, l.labels.default.by.size) = (None, None);
            // Another class labelling by a text expression that still reads keeps the labels on.
            let mut other = rustgis_map::LabelClass::default_for(&l.dataset);
            (other.name, other.field, other.by.text) = ("Other".into(), "name".into(), Some("'#' || keep".into()));
            l.labels.classes.push(other);
            s.run("service.refresh", &target).unwrap();
            let l = s.map().layer(layer).unwrap();
            assert!(l.labels.enabled && l.labels.default.field.is_empty(), "{:?}", l.labels);
            s.run("edit.undo", &Value::Null).unwrap();
            // Hidden, or on a field that goes without a text, it doesn't.
            for (visible, text) in [(false, Some("'#' || keep")), (true, None)] {
                let c = &mut s.map_mut().layer_mut(layer).unwrap().labels.classes[0];
                (c.visible, c.by.text) = (visible, text.map(String::from));
                s.run("service.refresh", &target).unwrap();
                assert!(!s.map().layer(layer).unwrap().labels.enabled, "visible {visible}, text {text:?}");
                s.run("edit.undo", &Value::Null).unwrap();
            }
            s.map_mut().layer_mut(layer).unwrap().labels.classes.clear();
            // Numeric renderers cannot use a field which has become text; unique values can.
            server.set(ITEMS, &features(json!({"name":"Place", "value":"text", "keep":1})));
            s.run("service.refresh", &target).unwrap();
            assert_eq!(matches!(s.map().layer(layer).unwrap().renderer, rustgis_map::Renderer::Single(_)), renderer != "unique");
        }
    }
}
