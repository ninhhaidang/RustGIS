//! Saved connections, source history, and address redaction.

use crate::common::raster_fixture::dem_b64;
use crate::common::{new_session, world};
#[cfg(not(target_arch = "wasm32"))]
use crate::process_fixture::isolate_process_test;
use crate::range_server_fixture::serve_stac_items_behind_a_key;
use rustgis_engine::{Project, Session};
use serde_json::{Value, json};

/// Data sources: what was added lands in Recent (once, newest first); favourites and saved
/// sources are kept and removed by command; nothing kept holds a secret; the library lists
/// well-known public sources.
#[test]
fn data_sources_recent_favourites_and_saved() {
    let dir = std::env::temp_dir().join(format!("rustgis-sources-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("towns.geojson");
    std::fs::write(
        &path,
        r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#,
    )
    .unwrap();
    let mut s = new_session(Project::default());
    let p = path.display().to_string();
    s.run("layer.addData", &json!({"path": p})).unwrap();
    s.run("layer.addSample", &json!({"name": "cities"})).unwrap();
    // A failed add isn't a source.
    assert!(s.run("layer.addData", &json!({"path": dir.join("missing.geojson").display().to_string()})).is_err());
    let l = s.run("sources.list", &Value::Null).unwrap();
    let recent: Vec<&str> = l["recent"].as_array().unwrap().iter().filter_map(|r| r["address"].as_str()).collect();
    assert_eq!(recent, ["cities", p.as_str()]);
    assert_eq!(l["recent"][1]["name"], "towns");
    assert_eq!(l["recent"][1]["addWith"], "layer.addData {path}");
    assert!(l["library"].as_array().unwrap().iter().any(|x| x["group"] == "Catalogs" && x["kind"] == "stac"));
    // Favourites and saved services, kept without their secrets.
    s.run("sources.favourite", &json!({"kind": "file", "address": p})).unwrap();
    let r = s.run("sources.save", &json!({"kind": "service", "address": "https://me:pw@gis.example/wms?token=abc&map=m", "name": "My WMS", "extra": {"type": "wms", "password": "x"}})).unwrap();
    assert_eq!(r["address"], "https://gis.example/wms?map=m");
    s.run("sources.save", &json!({"kind": "database", "address": "postgres:host=h dbname=g user=u password=secret"})).unwrap();
    let text = s.sources.to_json();
    for secret in ["pw", "abc", "secret", "\"x\""] {
        assert!(!text.contains(secret), "{secret} in {text}");
    }
    // The app keeps them in its preferences and reads them back.
    let back = rustgis_engine_sources_roundtrip(&text);
    assert_eq!((back.favourites.len(), back.saved.len(), back.recent.len()), (1, 2, 2));
    // Removed by list, kind and address; an unknown one is an error.
    s.run("sources.favourite", &json!({"kind": "file", "address": p, "on": false})).unwrap();
    assert!(s.sources.favourites.is_empty());
    s.run("sources.remove", &json!({"list": "saved", "kind": "service", "address": "https://gis.example/wms?map=m"})).unwrap();
    assert_eq!(s.sources.saved.len(), 1);
    for bad in [
        json!({"list": "saved", "kind": "service", "address": "https://nowhere"}),
        json!({"list": "elsewhere", "kind": "file", "address": "x"}),
        json!({"kind": "nope", "address": "x"}),
    ] {
        assert!(s.run("sources.remove", &bad).is_err(), "{bad}");
    }
    assert!(s.run("sources.save", &json!({"kind": "nope", "address": "x"})).is_err());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn saved_layer_files_keep_no_address_secrets() {
    let mut s = world();
    let feature = s.map().layers[0].id;
    let dataset_url = "https://user:dataset-password@gis.example/features?access_token=dataset-token&f=json";
    let source_url = "https://gis.example/roads.fgb?sig=source-signature&sv=1&collection=roads";
    {
        let layer = s.map_mut().layer_mut(feature).unwrap();
        layer.dataset.source = Some(dataset_url.into());
        layer.source = Some(serde_json::from_value(json!({"path":source_url})).unwrap());
    }
    let added = s.run("layer.addDataBytes", &json!({"fileName":"dem.tif","name":"Protected raster","data":dem_b64()})).unwrap();
    let raster = added["layer"].as_u64().unwrap() as u32;
    let raster_url = "https://user:raster-password@gis.example/dem.tif?api_key=raster-key&band=1";
    let zarr_url = "https://gis.example/air.zarr?token=zarr-token&variable=air";
    {
        let layer = s.map_mut().layer_mut(raster).unwrap().raster.as_mut().unwrap();
        layer.path = Some(raster_url.into());
        layer.time_zarr = Some(rustgis_map::raster::ZarrTime { store: zarr_url.into(), ..Default::default() });
    }
    for id in [feature, raster] {
        let (_, bytes) = rustgis_engine::cmd::items::item_bytes(&mut s, "layer", &json!({"layer":id})).unwrap();
        let exported: Value = serde_json::from_slice(&bytes).unwrap();
        if id == feature {
            assert_eq!(exported["dataset"]["source"], "https://gis.example/features?f=json");
            assert_eq!(exported["source"]["path"], "https://gis.example/roads.fgb?collection=roads");
        } else {
            assert_eq!(exported["raster"]["path"], "https://gis.example/dem.tif?band=1");
            assert_eq!(exported["raster"]["time_zarr"]["store"], "https://gis.example/air.zarr?variable=air");
        }
    }
    let layer = s.map().layer(feature).unwrap();
    assert_eq!(layer.dataset.source.as_deref(), Some(dataset_url));
    assert_eq!(layer.source.as_ref().unwrap().path.as_deref(), Some(source_url));
    let layer = s.map().layer(raster).unwrap().raster.as_ref().unwrap();
    assert_eq!(layer.path.as_deref(), Some(raster_url));
    assert_eq!(layer.time_zarr.as_ref().unwrap().store, zarr_url);
}

#[test]
fn connections_commands() {
    #[cfg(not(target_arch = "wasm32"))]
    if isolate_process_test("connections_and_sources::connections_commands") {
        return;
    }
    use rustgis_engine::render::rustgis_tiles::s3;
    let mut s = new_session(Project::default());
    let a = s.run("connection.new", &json!({"kind":"wms","address":"https://a.example/wms?token=t","name":"A"})).unwrap();
    assert_eq!(a["stripped"], true);
    assert_eq!(a["address"], "https://a.example/wms");
    s.run("connection.new", &json!({"kind":"wms","address":"https://a.example/wms","name":"B"})).unwrap();
    assert!(s.run("connection.new", &json!({"kind":"wms","address":"https://b.example/wms","name":"a"})).is_err());
    s.run("connection.edit", &json!({"id":"A","name":"C","group":"Work"})).unwrap();
    let listed = s.run("connection.list", &json!({"group":"work"})).unwrap();
    assert_eq!(listed["connections"][0]["id"], a["id"]);
    assert_eq!(listed["connections"][0]["name"], "C");
    let copy = s.run("connection.duplicate", &json!({"id":"C"})).unwrap();
    assert_eq!(copy["name"], "C (2)");
    s.run("connection.remove", &json!({"id":copy["id"]})).unwrap();
    assert!(s.connections.find(copy["id"].as_str().unwrap()).is_none());
    assert!(s.run("connection.edit", &json!({"id":"C","kind":"wfs"})).is_err());
    assert!(s.run("connection.edit", &json!({"id":"C","name":"b"})).is_err());
    assert!(s.run("connection.new", &json!({"kind":"s3","options":{"region":[1]}})).is_err());
    #[cfg(not(target_arch = "wasm32"))]
    {
        let db = s
            .run(
                "connection.new",
                &json!({"kind":"postgres","address":"postgres:host=127.0.0.1 port=9 dbname=connections_commands user=u"}),
            )
            .unwrap();
        s.run("connection.login", &json!({"id":db["id"],"password":"pw"})).unwrap();
        let list = s.run("connection.list", &json!({"kind":"postgres"})).unwrap();
        assert_eq!(list["connections"][0]["loggedIn"], true);
        assert!(!s.connections.to_json().contains("pw"));
        let copy = s.run("connection.duplicate", &json!({"id":db["id"]})).unwrap();
        assert_eq!(copy["loggedIn"], false, "a duplicate must not inherit another saved ID's session login");
        let edited = s
            .run("connection.edit", &json!({"id":db["id"],"address":"postgres:host=127.0.0.1 port=9 dbname=connections_other user=u"}))
            .unwrap();
        assert_eq!(edited["loggedIn"], false, "a different endpoint must not inherit the old password");
        s.run("connection.remove", &json!({"id":db["id"]})).unwrap();
        let list = s.run("connection.list", &json!({"kind":"postgres"})).unwrap();
        assert_eq!(list["connections"][0]["id"], copy["id"]);
        assert_eq!(list["connections"][0]["loggedIn"], false);
    }
    s.run("connection.new", &json!({"kind":"s3","name":"conn-test-s3","options":{"credentials":"keys","buckets":"b11"}})).unwrap();
    // A saved connection that uses keys reads them from the credential store (this session has none).
    assert!(s.run("connection.test", &json!({"id":"conn-test-s3"})).unwrap_err().contains("Saved S3 keys are unavailable"));
    s.run("connection.login", &json!({"id":"conn-test-s3","accessKeyId":"AKIDTEST","secretAccessKey":"very-secret-key"})).unwrap();
    assert!(s3::connection("conn-test-s3").is_some());
    assert!(!s.connections.to_json().contains("very-secret"));
    s.run("connection.edit", &json!({"id":"conn-test-s3","address":"https://other.example"})).unwrap();
    assert!(s3::connection("conn-test-s3").is_none());
    s.run("connection.new", &json!({"kind":"wms","name":"Closed","address":"http://127.0.0.1:9/wms"})).unwrap();
    assert!(s.run("connection.test", &json!({"id":"Closed"})).unwrap_err().contains("127.0.0.1:9"));
    // A service without a login method logs in to nothing: it is only chosen for its address.
    assert_eq!(s.run("connection.login", &json!({"id":"Closed"})).unwrap()["loggedIn"], false);
    assert!(s.run("connection.login", &json!({"id":"Closed","apiKey":"k"})).unwrap_err().contains("no login method"));
    s.run("connection.edit", &json!({"id":"Closed","kind":" wms "})).unwrap();
    let default = s.run("connection.new", &json!({"kind":"wms","address":"https://a.example/wms"})).unwrap();
    let renamed = s.run("connection.edit", &json!({"id":"B","name":""})).unwrap();
    assert_eq!(renamed["name"], "wms (2)");
    assert_ne!(default["id"], renamed["id"]);
    assert!(rustgis_engine::sources::holds_secret(&json!({"id":"x","password":"p"})));
    for id in [
        "connection.new",
        "connection.edit",
        "connection.duplicate",
        "connection.remove",
        "connection.login",
        "connection.forgetPassword",
        "connection.forgetLogin",
        "connection.test",
        "connection.browse",
    ] {
        assert!(rustgis_engine::cmd::plugins::user_only(id), "{id}");
    }
    assert!(!rustgis_engine::cmd::plugins::user_only("connection.list"));
    assert!(!s.dirty() && !s.can_undo());
}

#[test]
fn connections_loaded_names_route_login_and_remove_to_the_right_endpoint() {
    #[cfg(not(target_arch = "wasm32"))]
    if isolate_process_test("connections_and_sources::connections_loaded_names_route_login_and_remove_to_the_right_endpoint") {
        return;
    }
    use rustgis_engine::render::rustgis_tiles::s3;
    let mut s = new_session(Project::default());
    s.connections = rustgis_engine::connections::Connections::from_json(&json!({"connections":[
        {"id":"c1","kind":"s3","name":"connections-alias-target","options":{"credentials":"keys"}},
        {"id":"connections-alias-target","kind":"postgres","name":"Database","address":"postgres:host=127.0.0.1 port=9 dbname=connections_alias user=u"}
    ]}).to_string());
    let name = s.connections.find("c1").unwrap().name.clone();
    assert_eq!(name, "connections-alias-target (2)");
    let logged_in = s.run("connection.login", &json!({"id":name,"accessKeyId":"AKIDTEST","secretAccessKey":"alias-test-secret"})).unwrap();
    assert_eq!(logged_in["id"], "c1");
    assert!(s3::connection(&name).is_some());
    let removed = s.run("connection.remove", &json!({"id":name})).unwrap();
    assert_eq!(removed["removed"], "c1");
    assert!(s3::connection(&name).is_none());
    assert_eq!(s.connections.find("connections-alias-target").unwrap().name, "Database");
}

#[test]
fn connections_s3_rename_cannot_inherit_a_destination_session() {
    #[cfg(not(target_arch = "wasm32"))]
    if isolate_process_test("connections_and_sources::connections_s3_rename_cannot_inherit_a_destination_session") {
        return;
    }
    use rustgis_engine::render::rustgis_tiles::s3;
    let mut s = new_session(Project::default());
    let (old, destination, occupied) = ("rename-test-old", "rename-test-destination", "rename-test-occupied");
    let saved = s
        .run(
            "connection.new",
            &json!({
                "kind":"s3","name":old,"address":"https://saved.example","options":{"credentials":"keys"}
            }),
        )
        .unwrap();
    s.run("connection.login", &json!({"id":old,"accessKeyId":"SAVEDKEY","secretAccessKey":"saved-test-secret"})).unwrap();
    s.run(
        "s3.connect",
        &json!({
            "name":destination,"endpoint":"https://runtime.example","accessKeyId":"RUNTIMEKEY","secretAccessKey":"runtime-test-secret"
        }),
    )
    .unwrap();
    s.run("connection.new", &json!({"kind":"s3","name":occupied})).unwrap();
    assert!(s.run("connection.edit", &json!({"id":old,"name":occupied})).is_err());
    assert!(s3::connection(old).is_some(), "a rejected edit must preserve the original login");
    assert!(s3::connection(destination).is_some(), "a rejected edit must not disconnect another session");
    let grouped = s.run("connection.edit", &json!({"id":old,"group":"Work"})).unwrap();
    assert_eq!(grouped["loggedIn"], true, "a group-only edit must preserve the login");
    let renamed = s.run("connection.edit", &json!({"id":old,"name":destination})).unwrap();
    assert_eq!(renamed["id"], saved["id"]);
    assert_eq!(renamed["address"], "https://saved.example");
    assert_eq!(renamed["loggedIn"], false);
    assert!(s3::connection(old).is_none());
    assert!(s3::connection(destination).is_none());
    assert!(s.run("connection.test", &json!({"id":destination})).unwrap_err().contains("Saved S3 keys are unavailable"));
    s.run("connection.login", &json!({"id":destination,"accessKeyId":"NEWKEY","secretAccessKey":"new-test-secret"})).unwrap();
    assert_eq!(s3::connection(destination).unwrap().endpoint.as_deref(), Some("https://saved.example"));
    s.run("connection.remove", &json!({"id":destination})).unwrap();
}

#[test]
fn connection_test_probes_and_answers() {
    #[cfg(not(target_arch = "wasm32"))]
    if isolate_process_test("connections_and_sources::connection_test_probes_and_answers") {
        return;
    }
    use rustgis_engine::render::rustgis_tiles::s3;
    let mut s = new_session(Project::default());
    let mut wms = json!({"kind":"wms","address":"https://a.example/wms","probe":true});
    let v = s.run("connection.test", &wms).unwrap();
    let fetch = v["fetch"].as_str().unwrap();
    assert!(fetch.starts_with("https://a.example/wms") && fetch.contains("REQUEST=GetCapabilities"));
    assert!(v.get("connection").is_none());
    assert!(s.connections.connections.is_empty());
    wms.as_object_mut().unwrap().remove("probe");
    wms["answer"] = json!(
        r#"<WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms" xmlns:xlink="http://www.w3.org/1999/xlink"><Service><Title>Local</Title></Service><Capability><Request><GetMap><Format>image/png</Format><DCPType><HTTP><Get><OnlineResource xlink:href="https://a.example/wms?"/></Get></HTTP></DCPType></GetMap></Request><Layer><CRS>EPSG:3857</CRS><Layer><Name>a</Name><Title>A</Title></Layer></Layer></Capability></WMS_Capabilities>"#
    );
    assert_eq!(s.run("connection.test", &wms).unwrap()["result"]["layers"][0]["name"], "a");
    assert_eq!(
        s.run("connection.test", &json!({"kind":"stac","address":"https://s.example/v1","probe":true})).unwrap()["fetch"],
        "https://s.example/v1/collections"
    );
    assert_eq!(
        s.run(
            "connection.test",
            &json!({"kind":"stac","address":"https://s.example/v1","answer":r#"{"collections":[{"id":"c1","title":"C"}]}"#})
        )
        .unwrap()["result"]["count"],
        1
    );
    let mut p = json!({"kind":"s3","name":"probe-s3","options":{"credentials":"none","buckets":"bkt1"},"probe":true});
    assert!(s.run("connection.test", &p).unwrap()["fetch"].as_str().unwrap().contains("bkt1"));
    p.as_object_mut().unwrap().remove("probe");
    p["answer"] = json!("<ListBucketResult><Contents><Key>a.tif</Key><Size>1</Size></Contents></ListBucketResult>");
    assert_eq!(s.run("connection.test", &p).unwrap()["result"]["count"], 1);
    p["options"].as_object_mut().unwrap().remove("buckets");
    p["probe"] = json!(true);
    assert!(s.run("connection.test", &p).unwrap_err().contains("name a bucket"));
    s3::disconnect("probe-s3");
    #[cfg(not(target_arch = "wasm32"))]
    assert!(
        s.run("connection.test", &json!({"kind":"postgres","address":"postgres:host=127.0.0.1 port=9 dbname=x user=u","probe":true}))
            .unwrap()["fetch"]
            .is_null()
    );
    assert!(s.run("connection.test", &json!({"probe":true})).unwrap_err().contains("id, or kind and address"));
    assert!(s.connections.connections.is_empty());
}

/// Browsing a saved connection lists what each kind offers, a level at a time, with the command
/// that adds each dataset; offline, with the answers supplied. A node that isn't the
/// connection's is refused, and nothing browsed is saved or undoable.
#[test]
fn connection_browse_levels_and_adds() {
    #[cfg(not(target_arch = "wasm32"))]
    if isolate_process_test("connections_and_sources::connection_browse_levels_and_adds") {
        return;
    }
    use rustgis_engine::render::rustgis_tiles::s3;
    let mut s = new_session(Project::default());
    let new = |s: &mut Session, p: Value| s.run("connection.new", &p).unwrap();
    let wms_caps = r#"<WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms" xmlns:xlink="http://www.w3.org/1999/xlink"><Service><Title>Local</Title></Service><Capability><Request><GetMap><Format>image/png</Format><DCPType><HTTP><Get><OnlineResource xlink:href="https://a.example/wms?"/></Get></HTTP></DCPType></GetMap></Request><Layer><CRS>EPSG:3857</CRS><Layer><Name>a</Name><Title>A</Title></Layer><Layer><Name>b</Name><Title>B</Title></Layer></Layer></Capability></WMS_Capabilities>"#;

    // WMS: the address read, its layers, and the add that adds one.
    new(&mut s, json!({"kind": "wms", "address": "https://a.example/wms", "name": "W"}));
    let v = s.run("connection.browse", &json!({"id": "W", "probe": true})).unwrap();
    assert!(v["fetch"].as_str().is_some_and(|f| f.contains("REQUEST=GetCapabilities")), "{v}");
    let v = s.run("connection.browse", &json!({"id": "W", "answer": wms_caps})).unwrap();
    assert_eq!(v["service"], json!({"url": "https://a.example/wms", "type": "wms"}));
    let first = v["children"][0].clone();
    assert_eq!(first["what"], "map");
    assert_eq!(first["name"], "A");
    assert_eq!(first["add"]["command"], "service.add");
    assert_eq!(first["add"]["params"]["url"], "https://a.example/wms");
    assert_eq!(first["add"]["params"]["type"], "wms");
    assert_eq!(first["add"]["params"]["layer"], "a");
    assert!(first["add"]["params"].get("source_url").is_some());
    assert_eq!(v["children"].as_array().unwrap().len(), 2);
    let before = s.map().tiles.len();
    let mut add = first["add"]["params"].clone();
    add["text"] = json!(wms_caps);
    s.run("service.add", &add).unwrap();
    assert_eq!(s.map().tiles.len(), before + 1);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.map().tiles.len(), before);

    // ArcGIS: a directory's folder is a node of its own address.
    new(&mut s, json!({"kind": "arcgis", "address": "https://x.example.org/arcgis/rest/services", "name": "Arc"}));
    let dir = r#"{"currentVersion": 11, "folders": ["Hydro"], "services": [{"name": "Topo", "type": "MapServer"}]}"#;
    let v = s.run("connection.browse", &json!({"id": "Arc", "answer": dir})).unwrap();
    let folder = "service:arcgis:https://x.example.org/arcgis/rest/services/Hydro";
    let child = v["children"].as_array().unwrap().iter().find(|c| c["node"] == folder).unwrap_or_else(|| panic!("{v}"));
    assert_eq!(child["what"], "folder");
    assert_eq!(child["name"], "Hydro");
    let v = s.run("connection.browse", &json!({"id": "Arc", "node": folder, "probe": true})).unwrap();
    assert!(v["fetch"].as_str().is_some_and(|f| f.starts_with("https://x.example.org/arcgis/rest/services/Hydro")), "{v}");

    // CSW: a record, the service it links to as a node, and more records than listed.
    new(&mut s, json!({"kind": "csw", "address": "https://cat.example.org/csw", "name": "Cat"}));
    let records = r#"<csw:GetRecordsResponse xmlns:csw="http://www.opengis.net/cat/csw/2.0.2" xmlns:dc="http://purl.org/dc/elements/1.1/">
        <csw:SearchResults numberOfRecordsMatched="3" nextRecord="2"><csw:Record><dc:title>Forests</dc:title>
          <dc:URI protocol="OGC:WMS">https://geo.example.org/wms</dc:URI><dc:URI protocol="OGC:WFS">http://192.168.1.2/wfs</dc:URI>
        </csw:Record></csw:SearchResults></csw:GetRecordsResponse>"#;
    let v = s.run("connection.browse", &json!({"id": "Cat", "answer": records})).unwrap();
    assert_eq!(v["children"].as_array().unwrap().len(), 1, "{v}");
    assert_eq!(v["children"][0]["what"], "record");
    assert_eq!(v["children"][0]["children"][0]["node"], "service:wms:https://geo.example.org/wms");
    assert_eq!((v["matched"].as_u64(), v["truncated"].as_bool()), (Some(3), Some(true)));
    assert!(v.get("next").is_none());

    // STAC: collections, a collection's search, and an item's asset with the add of it.
    new(&mut s, json!({"kind": "stac", "address": "https://s.example/v1", "name": "Stac"}));
    let v = s.run("connection.browse", &json!({"id": "Stac", "probe": true})).unwrap();
    assert_eq!(v["fetch"], "https://s.example/v1/collections");
    let v = s.run("connection.browse", &json!({"id": "Stac", "answer": r#"{"collections":[{"id":"c1","title":"C"}]}"#})).unwrap();
    assert_eq!(v["children"][0]["node"], "collection:c1");
    assert_eq!(v["children"][0]["options"], true);
    let v = s.run("connection.browse", &json!({"id": "Stac", "node": "collection:c1", "probe": true})).unwrap();
    let fetch = v["fetch"].as_str().unwrap();
    assert!(fetch.contains("/search?") && fetch.contains("collections=c1") && fetch.contains("limit=20"), "{fetch}");
    let self_link = "https://s.example/v1/collections/c1/items/i1";
    let items = json!({"type": "FeatureCollection", "numberMatched": 1, "features": [{
        "type": "Feature", "id": "i1", "collection": "c1", "bbox": [0, 0, 1, 1], "geometry": null,
        "properties": {"datetime": "2024-01-01T00:00:00Z"},
        "assets": {"visual": {"href": "https://s.example/a.tif", "type": "image/tiff; application=geotiff"}},
        "links": [{"rel": "self", "href": self_link}]}]});
    let v = s.run("connection.browse", &json!({"id": "Stac", "node": "collection:c1", "answer": items.to_string()})).unwrap();
    assert_eq!(v["children"][0]["what"], "item");
    assert_eq!(
        v["children"][0]["children"][0]["add"],
        json!({"command": "stac.addAsset", "params": {"url": self_link, "asset": "visual", "name": "i1 visual", "connection": v["connection"]}})
    );
    assert!(v.get("truncated").is_none());

    // A static STAC catalog: catalogs and collections, then a collection's items, each opened
    // for its assets.
    new(&mut s, json!({"kind": "stac", "address": "https://s.example/static/catalog.json", "name": "Static"}));
    let root = json!({"type": "Catalog", "id": "r", "links": [{"rel": "child", "href": "./c1/collection.json", "title": "C1"}]});
    let v = s.run("connection.browse", &json!({"id": "Static", "answer": root.to_string()})).unwrap();
    assert_eq!(v["children"][0]["node"], "catalog:https://s.example/static/c1/collection.json");
    let collection = json!({"type": "Collection", "id": "c1", "links": [
        {"rel": "item", "href": "./i1/i1.json", "title": "Scene 1"}, {"rel": "child", "href": "./sub/catalog.json", "title": "Sub"}]});
    let node = "catalog:https://s.example/static/c1/collection.json";
    let v = s.run("connection.browse", &json!({"id": "Static", "node": node, "answer": collection.to_string()})).unwrap();
    let kinds: Vec<_> =
        v["children"].as_array().unwrap().iter().map(|c| (c["what"].as_str().unwrap(), c["node"].as_str().unwrap())).collect();
    assert_eq!(
        kinds,
        [("catalog", "catalog:https://s.example/static/c1/sub/catalog.json"), ("item", "item:https://s.example/static/c1/i1/i1.json")]
    );
    let item_node = "item:https://s.example/static/c1/i1/i1.json";
    let v = s.run("connection.browse", &json!({"id": "Static", "node": item_node, "probe": true})).unwrap();
    assert_eq!(v["fetch"], "https://s.example/static/c1/i1/i1.json");
    let item = json!({"type": "Feature", "id": "i1", "collection": "c1", "bbox": [0, 0, 1, 1], "geometry": null,
        "properties": {"datetime": "2024-01-01T00:00:00Z"},
        "assets": {"visual": {"href": "https://s.example/static/a.tif", "type": "image/tiff; application=geotiff"}},
        "links": [{"rel": "self", "href": "https://s.example/static/c1/i1/i1.json"}]});
    let v = s.run("connection.browse", &json!({"id": "Static", "node": item_node, "answer": item.to_string()})).unwrap();
    assert_eq!(
        v["children"][0]["add"],
        json!({"command": "stac.addAsset", "params": {"url": "https://s.example/static/c1/i1/i1.json", "asset": "visual", "name": "i1 visual", "connection": v["connection"]}})
    );
    // An asset's key names its item, so the same file under two items is two rows.
    assert_eq!(v["children"][0]["key"], "https://s.example/static/c1/i1/i1.json#visual");
    // A relative asset address is resolved against the item's own file.
    let relative = item.to_string().replace(r#""assets":{"#, r#""assets":{"data":{"href":"./data/b.tif","type":"image/tiff"},"#);
    let v = s.run("connection.browse", &json!({"id": "Static", "node": item_node, "answer": relative})).unwrap();
    let hrefs: Vec<&str> = v["children"].as_array().unwrap().iter().filter_map(|c| c["href"].as_str()).collect();
    assert!(hrefs.contains(&"https://s.example/static/c1/i1/data/b.tif"), "{hrefs:?}");
    // An item node belongs to a STAC connection, and is judged as its documents are.
    assert!(s.run("connection.browse", &json!({"id": "W", "node": item_node})).is_err());
    assert!(s.run("connection.browse", &json!({"id": "Static", "node": "item:http://127.0.0.1:9/i.json"})).is_err());
    // S3: buckets from the connection's options need no fetch; a bucket's level is read.
    new(&mut s, json!({"kind": "s3", "name": "BrowseB", "options": {"credentials": "none", "buckets": "bkt1"}}));
    let v = s.run("connection.browse", &json!({"id": "BrowseB", "probe": true})).unwrap();
    assert!(v["fetch"].is_null(), "{v}");
    let v = s.run("connection.browse", &json!({"id": "BrowseB"})).unwrap();
    assert_eq!(v["children"][0]["node"], "s3:bkt1/");
    let v = s.run("connection.browse", &json!({"id": "BrowseB", "node": "s3:bkt1/", "probe": true})).unwrap();
    assert!(v["fetch"].as_str().is_some_and(|f| f.contains("bkt1")), "{v}");
    let listing = "<ListBucketResult><CommonPrefixes><Prefix>p/</Prefix></CommonPrefixes><Contents><Key>p.tif</Key><Size>5</Size></Contents><Contents><Key>q/</Key><Size>0</Size></Contents></ListBucketResult>";
    let v = s.run("connection.browse", &json!({"id": "BrowseB", "node": "s3:bkt1/", "answer": listing})).unwrap();
    assert_eq!(v["children"][0]["node"], "s3:bkt1/p/");
    assert_eq!(v["children"][0]["name"], "p/");
    // Through a saved connection's login, a file's address names it: only that login reads it.
    let added = v["children"][1]["add"]["params"]["url"].as_str().unwrap();
    let bound = rustgis_data::s3_address::parse(added).unwrap().unwrap();
    let saved_id = &s.connections.find("BrowseB").unwrap().id;
    assert_eq!((bound.url, bound.endpoint, Some(bound.binding)), ("s3://bkt1/p.tif", "", s.s3_binding(saved_id)));
    assert_eq!(v["children"][1]["key"], "s3://bkt1/p.tif");
    assert_eq!(v["children"].as_array().unwrap().len(), 2, "{v}");
    s3::disconnect("BrowseB");

    // Nodes that aren't the connection's, and ones that are hostile.
    let long = "x".repeat(5000);
    for (id, node) in [
        ("W", "collection:x"),
        ("BrowseB", "s3:BAD_/"),
        ("W", long.as_str()),
        ("W", "service:ftp:x"),
        ("W", "service:wms:http://127.0.0.1:9/wms"),
        ("Stac", "catalog:http://127.0.0.1:9/c.json"),
        ("Stac", "s3:bkt1/"),
        ("W", "nope"),
        ("W", "a\u{7}b"),
    ] {
        let e = s.run("connection.browse", &json!({"id": id, "node": node})).unwrap_err();
        assert!(!e.is_empty());
    }
    assert!(s.run("connection.browse", &json!({"id": "missing"})).unwrap_err().contains("no connection"));
    #[cfg(not(target_arch = "wasm32"))]
    {
        new(&mut s, json!({"kind": "postgres", "address": "postgres:host=127.0.0.1 port=9 dbname=x user=u", "name": "Pg"}));
        assert!(!s.run("connection.browse", &json!({"id": "Pg"})).unwrap_err().is_empty());
    }
    // A catalogue's download link too long to be one (the parser keeps addresses to 2000 bytes) is not listed.
    let long_link = format!("https://files.example.org/{}.tif", "a".repeat(5000));
    let records = format!(
        r#"<csw:GetRecordsResponse xmlns:csw="http://www.opengis.net/cat/csw/2.0.2" xmlns:dc="http://purl.org/dc/elements/1.1/"><csw:SearchResults numberOfRecordsMatched="1"><csw:Record><dc:title>Files</dc:title>
          <dc:URI protocol="WWW:DOWNLOAD">https://files.example.org/a.tif</dc:URI><dc:URI protocol="WWW:DOWNLOAD">{long_link}</dc:URI></csw:Record></csw:SearchResults></csw:GetRecordsResponse>"#
    );
    let v = s.run("connection.browse", &json!({"id": "Cat", "answer": records})).unwrap();
    let links = v["children"][0]["children"].as_array().unwrap();
    assert_eq!(links.len(), 1, "{v}");
    assert_eq!(links[0]["add"]["params"]["url"], "https://files.example.org/a.tif");
    assert!(v.get("truncated").is_none(), "{v}");
    // An answer larger than a service document may be is refused before it is parsed.
    let huge = "x".repeat(65 << 20);
    assert!(s.run("connection.browse", &json!({"id": "W", "answer": huge})).unwrap_err().contains("too large"));
    assert!(
        s.run("connection.browse", &json!({"id": "W", "answer": "<x/>", "documents": [{"url": "https://a.example/x", "text": huge}]}))
            .unwrap_err()
            .contains("too large")
    );
    // An OGC API's feature collections are imported together: listed, with options, not added alone.
    new(&mut s, json!({"kind": "ogcapi", "address": "https://o.example/collections", "name": "Ogc"}));
    let collections = r#"{"collections":[{"id":"lakes","title":"Lakes","links":[{"rel":"items","type":"application/geo+json","href":"https://o.example/collections/lakes/items"}]}]}"#;
    let v = s.run("connection.browse", &json!({"id": "Ogc", "answer": collections})).unwrap();
    assert_eq!((v["children"][0]["what"].as_str(), v["children"][0]["options"].as_bool()), (Some("features"), Some(true)), "{v}");
    assert!(v["children"][0].get("add").is_none(), "{v}");
    let saved = s.connections.connections.len();
    assert!(saved >= 5);
    s.run("connection.browse", &json!({"id": "W", "answer": wms_caps})).unwrap();
    assert_eq!(s.connections.connections.len(), saved);
    assert!(!s.can_undo());
}

/// A kept field that only holds a secret once a source's details change is left out then, and
/// said then, not only at start (the start-up notice has already been shown).
#[test]
fn a_secret_left_out_when_a_source_changes_is_said() {
    let mut s = new_session(Project::default());
    s.sources = rustgis_engine::sources::Sources::from_json(r#"{"saved":[{"kind":"file","name":"A","address":"/a.csv","key":"abc"}]}"#);
    // Kept at start as a setting this version doesn't know: nothing beside it makes it a secret.
    assert!(!s.sources.unread().iter().any(|t| t.contains("password")), "{:?}", s.sources.unread());
    let mark = s.notice_mark();
    s.run("sources.save", &json!({"kind": "file", "name": "A", "address": "/a.csv"})).unwrap();
    assert!(s.notices_since(mark).is_empty(), "{:?}", s.notices_since(mark));
    s.run("sources.save", &json!({"kind": "file", "name": "A", "address": "/a.csv", "extra": {"endpoint": "https://api.example"}}))
        .unwrap();
    assert!(
        s.notices_since(mark).iter().any(|n| n.text.starts_with("1 value in the saved data sources holds a password")),
        "{:?}",
        s.notices_since(mark)
    );
    assert!(!s.sources.to_json().contains("abc"));
}

fn rustgis_engine_sources_roundtrip(text: &str) -> rustgis_engine::sources::Sources {
    rustgis_engine::sources::Sources::from_json(text)
}

/// A search on a thread opens a remembered login as it is asked and searches with it, and a logout
/// while it waits still stops it.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_stac_search_read_on_its_thread_opens_a_remembered_login() {
    use rustgis_analysis::control::Control;
    use rustgis_engine::cmd::reads::{read_ahead, read_land};
    const KEY: &str = "RGSYNTH_stac_search_6339";
    let (base, asked) = serve_stac_items_behind_a_key(&["a"], Some(KEY), "");
    let store: std::sync::Arc<dyn rustgis_data::secrets::SecretStore> = std::sync::Arc::new(rustgis_data::secrets::MemorySecrets::new());
    let mut first = new_session(Project::default());
    first.database_logins.set_store(Some(store.clone()));
    let new = json!({"kind": "stac", "name": "Saved", "address": base, "auth": "header", "keyName": "X-Key"});
    let connection = first.run("connection.new", &new).unwrap()["id"].as_str().unwrap().to_string();
    first.run("connection.login", &json!({"id": connection, "apiKey": KEY, "remember": true, "allowInsecure": true})).unwrap();
    let fresh = || {
        let mut s = new_session(Project::default());
        s.database_logins.set_store(Some(store.clone()));
        s.connections.connections = first.connections.connections.clone();
        s
    };
    let q = json!({"url": format!("{base}/a.json"), "footprints": false});
    let mut s = fresh();
    let read = read_ahead(&mut s, "stac.search", &q).unwrap().run(&Control::new()).unwrap_or_else(|e| panic!("{e}"));
    let answer = read_land(&mut s, read).unwrap();
    assert_eq!((answer["read"].as_u64(), answer["failed"].as_u64()), (Some(1), Some(0)), "{answer}");
    assert!(asked.lock().unwrap().iter().all(|(_, sent)| *sent) && !asked.lock().unwrap().is_empty(), "{asked:?}");

    asked.lock().unwrap().clear();
    let mut s = fresh();
    let read = read_ahead(&mut s, "stac.search", &q).unwrap();
    s.run("connection.logout", &json!({"id": connection})).unwrap();
    let why = read.run(&Control::new()).err().expect("an ended login was used");
    assert!(why.contains("account changed") && !why.contains(KEY), "{why}");
    assert!(asked.lock().unwrap().is_empty(), "{asked:?}");

    // Asked anonymously, it neither opens a remembered login nor asks for one that is logged out:
    // the server is asked without it, and refuses the document.
    let saved = first.connections.find(&connection).unwrap().clone();
    let q = json!({"url": q["url"], "footprints": false, "anonymous": true});
    for remembered in [true, false] {
        for ahead in [false, true] {
            let mut s = fresh();
            if !remembered {
                s.database_logins.set_store(None);
            }
            asked.lock().unwrap().clear();
            let answer = if ahead {
                let read = read_ahead(&mut s, "stac.search", &q).and_then(|read| read.run(&Control::new()));
                read.and_then(|read| read_land(&mut s, read))
            } else {
                s.run("stac.search", &q)
            };
            let answer = answer.unwrap_or_else(|e| panic!("remembered {remembered}, ahead {ahead}: {e}"));
            assert_eq!((answer["read"].as_u64(), answer["failed"].as_u64()), (Some(1), Some(1)), "{answer}");
            assert!(!rustgis_engine::service_logins::logged_in(&s, &saved), "remembered {remembered}, ahead {ahead}");
            assert!(asked.lock().unwrap().iter().all(|(_, sent)| !sent) && !asked.lock().unwrap().is_empty(), "{asked:?}");
        }
    }
}

/// The other commands read on a thread open a remembered login as they are asked too: each asks
/// its server with it, as it does run directly (#6425).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn service_and_cube_reads_on_their_thread_open_a_remembered_login() {
    use rustgis_analysis::control::Control;
    use rustgis_engine::cmd::reads::{read_ahead, read_land};
    const KEY: &str = "RGSYNTH_read_ahead_6425";
    let (base, asked) = serve_stac_items_behind_a_key(&["a"], Some(KEY), "");
    let store: std::sync::Arc<dyn rustgis_data::secrets::SecretStore> = std::sync::Arc::new(rustgis_data::secrets::MemorySecrets::new());
    let mut first = new_session(Project::default());
    first.database_logins.set_store(Some(store.clone()));
    let new = json!({"kind": "stac", "name": "Saved", "address": base, "auth": "header", "keyName": "X-Key"});
    let connection = first.run("connection.new", &new).unwrap()["id"].as_str().unwrap().to_string();
    first.run("connection.login", &json!({"id": connection, "apiKey": KEY, "remember": true, "allowInsecure": true})).unwrap();
    let url = format!("{base}/a.json");
    let cube = json!({"url": url, "collection": "c", "asset": "data", "bbox": [0, 0, 1, 1], "start": "2025-01-01", "end": "2025-01-02"});
    for (command, mut q) in [
        ("service.layers", json!({"url": url, "type": "wms"})),
        ("service.add", json!({"url": url, "type": "wms", "layer": "a"})),
        ("stac.addCube", cube.clone()),
        ("cube.trend", cube.clone()),
        ("cube.reduce", {
            let mut q = cube;
            q["stat"] = json!("mean");
            q
        }),
    ] {
        // cube.trend and cube.reduce declare no `connection`.
        for named in [false, true] {
            if named && command.starts_with("cube.") {
                continue;
            }
            if named {
                q["connection"] = json!(connection);
            }
            let mut s = new_session(Project::default());
            s.database_logins.set_store(Some(store.clone()));
            s.connections.connections = first.connections.connections.clone();
            asked.lock().unwrap().clear();
            let read = read_ahead(&mut s, command, &q).and_then(|read| read.run(&Control::new()));
            // The server's answer isn't what these commands expect: only how it was asked counts.
            if let Err(why) = read.and_then(|read| read_land(&mut s, read)) {
                // A wrong key would be answered 401: the log records only that one was sent.
                assert!(!why.contains("account changed") && !why.contains("401") && !why.contains(KEY), "{command}, named {named}: {why}");
            }
            let asked = asked.lock().unwrap();
            assert!(!asked.is_empty() && asked.iter().all(|(_, sent)| *sent), "{command}, named {named}: {asked:?}");
        }
    }
}

/// A trend or summary of the map's own layers opens no web login, whatever `collection` and `url`
/// come with them: `layers` comes first, as when it is worked out (#6425).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_cube_of_layers_leaves_a_remembered_login_unopened() {
    let store: std::sync::Arc<dyn rustgis_data::secrets::SecretStore> = std::sync::Arc::new(rustgis_data::secrets::MemorySecrets::new());
    let mut first = new_session(Project::default());
    first.database_logins.set_store(Some(store.clone()));
    let new = json!({"kind": "stac", "name": "Saved", "address": "http://127.0.0.1:9", "auth": "header", "keyName": "X-Key"});
    let connection = first.run("connection.new", &new).unwrap()["id"].as_str().unwrap().to_string();
    let login = json!({"id": connection, "apiKey": "RGSYNTH_layers_6425", "remember": true, "allowInsecure": true});
    first.run("connection.login", &login).unwrap();
    for command in ["cube.trend", "cube.reduce"] {
        let mut s = new_session(Project::default());
        s.database_logins.set_store(Some(store.clone()));
        s.connections.connections = first.connections.connections.clone();
        let q = json!({"layers": [], "collection": "c", "url": "http://127.0.0.1:9/a.json", "stat": "mean"});
        assert!(s.run(command, &q).is_err(), "{command}: no layers make no cube");
        assert!(!rustgis_engine::service_logins::logged_in(&s, &s.connections.connections[0]), "{command}");
    }
}

/// `cube.open` of a STAC entry read on a thread opens a remembered login as it is asked too
/// (#6425). Cancelled before it runs: the entry's API is a public one, which no test asks.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_cube_opened_on_its_thread_opens_a_remembered_login() {
    use rustgis_engine::cmd::reads::read_ahead;
    let store: std::sync::Arc<dyn rustgis_data::secrets::SecretStore> = std::sync::Arc::new(rustgis_data::secrets::MemorySecrets::new());
    let mut first = new_session(Project::default());
    first.database_logins.set_store(Some(store.clone()));
    let catalog = first.run("cube.catalog", &json!({})).unwrap();
    let entry = catalog["cubes"].as_array().unwrap().iter().find(|e| e["id"] == "bdc-mod13q1-ndvi").unwrap().clone();
    let new = json!({"kind": "stac", "name": "Saved", "address": entry["url"], "auth": "header", "keyName": "X-Key"});
    let connection = first.run("connection.new", &new).unwrap()["id"].as_str().unwrap().to_string();
    first.run("connection.login", &json!({"id": connection, "apiKey": "RGSYNTH_cube_open_6425", "remember": true})).unwrap();
    let mut s = new_session(Project::default());
    s.database_logins.set_store(Some(store.clone()));
    s.connections.connections = first.connections.connections.clone();
    let stop = rustgis_analysis::control::Control::new();
    stop.cancel();
    let read = read_ahead(&mut s, "cube.open", &json!({"id": entry["id"], "bbox": [-50, -10, -49, -9]}));
    let why = read.and_then(|read| read.run(&stop)).err().expect("a cancelled read ran");
    assert!(!why.contains("account changed") && rustgis_engine::service_logins::logged_in(&s, &s.connections.connections[0]), "{why}");
}
