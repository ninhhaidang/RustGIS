//! Service discovery, area queries, and STAC downloads.

use crate::common::layer_fixtures::las_bytes;
use crate::common::{new_session, world};
use crate::ogc_server;
use crate::range_server_fixture::serve_limited as serve;
#[cfg(not(target_arch = "wasm32"))]
use crate::range_server_fixture::stac_catalog;
use crate::range_server_fixture::{read_request, serve_file, serve_files, serve_routes, serve_stac_items};
use rustgis_engine::{Project, Session};
use serde_json::{Value, json};

/// Add Service Layer takes a mask (#2530) for a layer added as map tiles, a WMTS or an ArcGIS map
/// service layer as a WMS one, and refuses it for a style or a coverage, adding nothing. Its
/// read-ahead refuses a bad mask before any fetch, and downloads no features for a masked layer,
/// which landing refuses.
#[test]
fn a_service_layer_takes_a_mask_only_as_map_tiles() {
    use crate::ogc_server::{Route, Server};
    const NOT_TILES: &str =
        "mask is only supported for a layer added as map tiles, such as a WMS, WMTS, OGC API map tiles or map service layer";
    const WMTS: &str = r#"<Capabilities xmlns="http://www.opengis.net/wmts/1.0" xmlns:ows="http://www.opengis.net/ows/1.1" version="1.0.0"><Contents>
<Layer><ows:Title>True Color</ows:Title><ows:Identifier>TC</ows:Identifier>
 <TileMatrixSetLink><TileMatrixSet>gm</TileMatrixSet></TileMatrixSetLink>
 <ResourceURL resourceType="tile" format="image/jpeg" template="https://gibs.example.org/TC/{TileMatrixSet}/{TileMatrix}/{TileRow}/{TileCol}.jpeg"/></Layer>
<TileMatrixSet><ows:Identifier>gm</ows:Identifier><ows:SupportedCRS>EPSG:3857</ows:SupportedCRS>
 <TileMatrix><ows:Identifier>0</ows:Identifier><ScaleDenominator>559082264.0287178</ScaleDenominator><TopLeftCorner>-20037508.34278925 20037508.34278925</TopLeftCorner><TileWidth>256</TileWidth><TileHeight>256</TileHeight></TileMatrix>
</TileMatrixSet></Contents></Capabilities>"#;
    const MAP_SERVICE: &str = r#"{"currentVersion": 11, "mapName": "Roads", "capabilities": "Map,Query,Data", "singleFusedMapCache": true,
        "tileInfo": {"rows": 256, "spatialReference": {"wkid": 102100}, "lods": [{"level": 0, "resolution": 156543.033928041}]},
        "layers": [{"id": 0, "name": "Highways"}]}"#;
    const STYLES: &str = r#"{"currentVersion": 11, "name": "Basemap", "defaultStyles": "resources/styles"}"#;
    const WCS: &str = r#"<wcs:Capabilities version="2.0.1" xmlns:wcs="http://www.opengis.net/wcs/2.0" xmlns:ows="http://www.opengis.net/ows/2.0">
        <ows:ServiceIdentification><ows:Title>Water</ows:Title></ows:ServiceIdentification>
        <wcs:Contents><wcs:CoverageSummary><wcs:CoverageId>aeti</wcs:CoverageId><ows:Title>AETI</ows:Title>
          <ows:WGS84BoundingBox><ows:LowerCorner>10 45</ows:LowerCorner><ows:UpperCorner>11 46</ows:UpperCorner></ows:WGS84BoundingBox>
        </wcs:CoverageSummary></wcs:Contents></wcs:Capabilities>"#;
    const DESCRIBE: &str = r#"<CoverageDescriptions><CoverageDescription><Envelope srsName="http://www.opengis.net/def/crs/EPSG/0/4326" axisLabels="Lat Long">
        <lowerCorner>45 10</lowerCorner><upperCorner>46 11</upperCorner></Envelope></CoverageDescription></CoverageDescriptions>"#;
    let mut s = world();
    let layers = s.map().layers.len();
    let first_tiles = |s: &mut Session, url: &str, text: &str| {
        let listed = s.run("service.layers", &json!({"url": url, "text": text})).unwrap();
        listed["layers"].as_array().unwrap().iter().find(|l| l["offer"]["type"] == "tiles").unwrap()["name"].clone()
    };
    // Map tiles: a WMTS layer and an ArcGIS map service's, added masked.
    let wmts = "https://gibs.example.org/wmts/1.0.0/WMTSCapabilities.xml";
    s.run("service.add", &json!({"url": wmts, "layer": "TC", "text": WMTS, "mask": "Countries"})).unwrap();
    let map_service = "https://maps.example.org/server/rest/services/Roads/MapServer";
    let roads = first_tiles(&mut s, map_service, MAP_SERVICE);
    s.run("service.add", &json!({"url": map_service, "layer": roads, "text": MAP_SERVICE, "mask": "Countries"})).unwrap();
    assert_eq!(s.map().tiles.len(), 2);
    assert!(s.map().tiles.iter().all(|t| t.mask.as_deref() == Some("Countries")));
    // A style and a coverage are refused it, adding nothing.
    let styles = "https://x.example.org/arcgis/rest/services/B/VectorTileServer";
    let style = s.run("service.layers", &json!({"url": styles, "text": STYLES})).unwrap()["layers"][0]["name"].clone();
    let coverage = json!({"url": "https://maps.example.org/wcs", "layer": "aeti", "text": WCS, "describe": DESCRIBE, "bbox": "full", "mask": "Countries"});
    for params in [json!({"url": styles, "layer": style, "text": STYLES, "mask": "Countries"}), coverage] {
        assert_eq!(s.run("service.add", &params).unwrap_err().to_string(), NOT_TILES, "{params}");
        assert_eq!((s.map().tiles.len(), s.map().layers.len()), (2, layers), "{params}");
    }
    // The read-ahead: a bad mask is refused before any fetch; a masked feature layer's features
    // aren't downloaded, and landing refuses it.
    let server = Server::new(Vec::<Route>::new());
    let caps = format!(
        r#"<WFS_Capabilities version="2.0.0"><OperationsMetadata><Operation name="GetFeature"><DCP><HTTP><Get href="{}/wfs?"/></HTTP></DCP></Operation></OperationsMetadata><FeatureTypeList><FeatureType><Name>roads</Name><Title>Roads</Title></FeatureType></FeatureTypeList></WFS_Capabilities>"#,
        server.base
    );
    let wfs = |mask: &str| json!({"url": format!("{}/wfs", server.base), "layer": "roads", "text": caps, "mask": mask});
    assert_eq!(rustgis_engine::cmd::reads::read_ahead(&mut s, "service.add", &wfs("Nowhere")).err().unwrap(), "no polygon layer 'Nowhere'");
    let ahead = rustgis_engine::cmd::reads::read_ahead(&mut s, "service.add", &wfs("Countries")).unwrap();
    assert!(ahead.reads());
    let done = ahead.run(&rustgis_analysis::control::Control::new()).unwrap();
    assert_eq!(rustgis_engine::cmd::reads::read_land(&mut s, done).unwrap_err().to_string(), NOT_TILES);
    assert!(server.requests().is_empty(), "no features were asked for");
    assert_eq!(s.map().layers.len(), layers);
}

/// Download STAC Assets saves each item's asset, keeps what is already there, names the items it
/// couldn't get, and fails when it gets none.
#[test]
fn stac_download_saves_each_items_asset() {
    use rustgis_data::loss::LossCode;
    let dir = std::env::temp_dir().join(format!("rustgis-stac-download-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (base, asked) = serve_stac_items(&["a", "b"]);
    let url = |id: &str| json!({"url": format!("{base}/{id}.json")});
    let mut s = new_session(Project::default());
    let mark = s.notice_mark();
    let before = (s.undo_depth(), s.dirty());
    let r = s.run("stac.download", &json!({"items": [url("a"), url("b")], "folder": dir})).unwrap();
    // Saving files edits nothing: no Undo step, and the project isn't marked unsaved.
    assert_eq!((s.undo_depth(), s.dirty()), before, "{r}");
    assert_eq!((r["downloaded"].as_u64(), r["reused"].as_u64(), r["failed"].as_u64()), (Some(2), Some(0), Some(0)), "{r}");
    let saved: Vec<_> = r["files"].as_array().unwrap().iter().map(|f| std::fs::read(f.as_str().unwrap()).unwrap()).collect();
    assert_eq!(saved, [b"a".to_vec(), b"b".to_vec()], "{r}");
    assert!(s.notices_since(mark).iter().all(|n| n.loss().is_none()), "{:?}", s.notices_since(mark));
    // Again, with one that isn't there: the two are kept and not fetched, the third is named.
    asked.lock().unwrap().clear();
    let mark = s.notice_mark();
    let r = s.run("stac.download", &json!({"items": [url("a"), url("b"), url("gone")], "folder": dir})).unwrap();
    assert_eq!((r["downloaded"].as_u64(), r["reused"].as_u64(), r["failed"].as_u64()), (Some(0), Some(2), Some(1)), "{r}");
    assert!(asked.lock().unwrap().iter().all(|p| !p.ends_with(".tif")), "{asked:?}");
    let notices = s.notices_since(mark);
    let left: Vec<_> = notices.iter().filter(|n| n.loss() == Some(LossCode::DroppedFeature)).collect();
    assert!(left.len() == 1 && left[0].text.contains("1 of 3"), "{notices:?}");
    // None got: an error, and no folder left behind.
    let empty = dir.join("none").join("deeper");
    let why = s.run("stac.download", &json!({"items": [url("gone")], "folder": empty})).unwrap_err();
    assert!(why.contains("nothing was downloaded") && !dir.join("none").exists(), "{why}");
    // An empty answer is a failure, not a file to keep.
    let (base, _) = serve_stac_items(&["empty"]);
    let nothing = dir.join("nothing");
    let why = s.run("stac.download", &json!({"items": [{"url": format!("{base}/empty.json")}], "folder": nothing})).unwrap_err();
    assert!(why.contains("sent no bytes") && !nothing.exists(), "{why}");
    // A name too long for a file is cut, and said.
    let long = "n".repeat(170);
    let (base, _) = serve_stac_items(&[&long]);
    let mark = s.notice_mark();
    let r = s.run("stac.download", &json!({"items": [{"url": format!("{base}/{long}.json")}], "folder": dir})).unwrap();
    assert_eq!(r["downloaded"].as_u64(), Some(1), "{r}");
    let notices = s.notices_since(mark);
    assert!(notices.iter().any(|n| n.loss() == Some(LossCode::ChangedCut)), "{notices:?}");
    // An upper-case HTTP scheme is accepted (both item URL and absolute asset href), and a
    // repeated item in one call saves one file.
    let (base, _) = serve_stac_items(&["upper"]);
    let upper = base.replacen("http://", "HTTP://", 1);
    let r = s
        .run(
            "stac.download",
            &json!({"items": [{"url": format!("{upper}/upper.json")}, {"url": format!("{upper}/upper.json")}], "folder": dir}),
        )
        .unwrap();
    assert_eq!((r["downloaded"].as_u64(), r["files"].as_array().map(Vec::len)), (Some(1), Some(1)), "{r}");
    let (asset_base, _) = serve_files(vec![("/abs.tif".into(), b"abs".to_vec())]);
    let abs_item = json!({
        "type": "Feature", "stac_version": "1.0.0", "id": "abs-upper",
        "properties": {"datetime": "2025-01-01T00:00:00Z"}, "links": [],
        "assets": {"data": {"href": format!("{}/abs.tif", asset_base.replacen("http://", "HTTP://", 1)), "type": "image/tiff", "roles": ["data"]}},
    });
    let (item_base, _) = serve_files(vec![("/abs.json".into(), abs_item.to_string().into_bytes())]);
    let r_abs = s.run("stac.download", &json!({"items": [{"url": format!("{item_base}/abs.json")}], "folder": dir})).unwrap();
    assert_eq!(r_abs["downloaded"].as_u64(), Some(1), "{r_abs}");
    // Non-string `asset` (top-level or per-item) is refused instead of falling back silently.
    let bad_top = s.run("stac.download", &json!({"items": [url("a")], "asset": 5, "folder": dir})).unwrap_err();
    assert!(bad_top.contains("asset must be a key name"), "{bad_top}");
    let bad_item =
        s.run("stac.download", &json!({"items": [{"url": format!("{item_base}/abs.json"), "asset": ["red"]}], "folder": dir})).unwrap_err();
    assert!(bad_item.contains("asset must be a key name"), "{bad_item}");
    // A non-regular entry at the target path (e.g. a directory or dangling symlink) is refused
    // and left untouched.
    let path = std::path::PathBuf::from(r["files"][0].as_str().unwrap());
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    let why = s.run("stac.download", &json!({"items": [{"url": format!("{upper}/upper.json")}], "folder": dir})).unwrap_err();
    assert!(why.contains("not a regular file") && path.is_dir(), "{why}");
    std::fs::remove_dir(&path).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(dir.join("missing-target.tif"), &path).unwrap();
        let why = s.run("stac.download", &json!({"items": [{"url": format!("{upper}/upper.json")}], "folder": dir})).unwrap_err();
        assert!(why.contains("not a regular file") && path.symlink_metadata().is_ok(), "{why}");
        std::fs::remove_file(&path).unwrap();
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// `stac.download` with a `.vpc` list saves a virtual point cloud of the LAS, LAZ or COPC files it
/// saved: each tile's file as its `data` asset, with the item's point count, which `layer.addData`
/// then adds as one LiDAR layer.
#[test]
fn stac_download_writes_a_virtual_point_cloud() {
    let dir = std::env::temp_dir().join(format!("rustgis-stac-vpc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut files = Vec::new();
    for (id, key, points) in
        [("a", "pointcloud", vec![(10.0, 50.5, 300.0, 2), (10.1, 50.5, 310.0, 6)]), ("b", "data", vec![(10.5, 50.5, 320.0, 2)])]
    {
        let item = json!({"type": "Feature", "stac_version": "1.0.0", "id": id, "geometry": null,
            "properties": {"datetime": "2025-01-01T00:00:00Z", "pc:count": points.len()}, "links": [],
            "assets": {key: {"href": format!("./{id}.las"), "type": "application/vnd.las", "roles": ["data"]}}});
        files.push((format!("/{id}.json"), item.to_string().into_bytes()));
        files.push((format!("/{id}.las"), las_bytes(&points)));
    }
    let (base, _) = serve_files(files);
    let items: Vec<_> = ["a", "b"].iter().map(|id| json!({"url": format!("{base}/{id}.json")})).collect();
    let mut s = new_session(Project::default());
    let r = s.run("stac.download", &json!({"items": items, "folder": dir, "list": "points.vpc"})).unwrap();
    let path = dir.join("points.vpc");
    assert_eq!(r["list"].as_str().map(std::path::Path::new), Some(path.as_path()), "{r}");
    let list: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    for (feature, count) in list["features"].as_array().unwrap().iter().zip([2, 1]) {
        let assets = feature["assets"].as_object().unwrap();
        assert!(assets.len() == 1 && assets["data"]["href"].as_str().is_some_and(|h| h.ends_with(".las")), "{feature}");
        assert_eq!(assets["data"]["roles"], json!(["data"]), "{feature}");
        assert_eq!(feature["properties"]["pc:count"], count, "{feature}");
    }
    // The list is one layer of both tiles' points, read in place.
    let mark = s.notice_mark();
    let added = s.run("layer.addData", &json!({"path": path})).unwrap();
    assert_eq!((added["streamed"].as_bool(), added["features"].as_u64()), (Some(true), Some(3)), "{added}");
    assert!(s.notices_since(mark).iter().all(|n| n.loss().is_none()), "{:?}", s.notices_since(mark));
    assert!(s.map().layer_by_name("points").is_some());
    // A mosaic's list keeps each asset's own key.
    let r = s.run("stac.download", &json!({"items": items, "folder": dir, "list": "mosaic.json"})).unwrap();
    let list: Value = serde_json::from_slice(&std::fs::read(r["list"].as_str().unwrap()).unwrap()).unwrap();
    assert!(list["features"][0]["assets"].get("pointcloud").is_some(), "{list}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// `stac.download` with `list` (#4543) saves a STAC ItemCollection of what it saved beside the files:
/// each item names its file in the folder, an earlier list is replaced, and nothing else is.
#[test]
fn stac_download_writes_a_list_of_what_it_saved() {
    let dir = std::env::temp_dir().join(format!("rustgis-stac-list-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (base, _) = serve_stac_items(&["a", "b"]);
    let url = |id: &str| json!({"url": format!("{base}/{id}.json")});
    let mut s = new_session(Project::default());
    let run = |s: &mut Session, items: &[Value], list: &str| s.run("stac.download", &json!({"items": items, "folder": dir, "list": list}));
    let r = run(&mut s, &[url("a"), url("b")], "mosaic.json").unwrap();
    let list: Value = serde_json::from_slice(&std::fs::read(dir.join("mosaic.json")).unwrap()).unwrap();
    assert_eq!(r["list"].as_str().map(std::path::Path::new), Some(dir.join("mosaic.json").as_path()), "{r}");
    let features = list["features"].as_array().unwrap();
    assert_eq!((list["type"].as_str(), features.len()), (Some("FeatureCollection"), 2), "{list}");
    for (feature, file) in features.iter().zip(r["files"].as_array().unwrap()) {
        let name = std::path::Path::new(file.as_str().unwrap()).file_name().unwrap().to_str().unwrap();
        assert_eq!(feature["assets"].as_object().unwrap().values().next().unwrap()["href"], name, "{feature}");
        assert_eq!(feature["type"], "Feature", "{feature}");
    }
    assert_eq!((features[0]["id"].as_str(), features[1]["id"].as_str()), (Some("a"), Some("b")), "{list}");
    // Again: the files are kept, and the list is replaced, which is said.
    let mark = s.notice_mark();
    run(&mut s, &[url("a")], "mosaic.json").unwrap();
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("replacing the earlier one")), "{:?}", s.notices_since(mark));
    let list: Value = serde_json::from_slice(&std::fs::read(dir.join("mosaic.json")).unwrap()).unwrap();
    assert_eq!(list["features"].as_array().map(Vec::len), Some(1), "{list}");
    // No list unless asked for, and a name that is not a plain .json file name is refused.
    assert!(s.run("stac.download", &json!({"items": [url("a")], "folder": dir})).unwrap().get("list").is_none());
    for bad in ["../up.json", "sub/dir.json", "notes.txt", ".json", "a:b.json"] {
        let why = run(&mut s, &[url("a")], bad).unwrap_err();
        assert!(why.contains("list is a file name ending in .json"), "{bad}: {why}");
    }
    // Something else of that name is never replaced, and the run leaves its own files out.
    std::fs::write(dir.join("notes.json"), r#"{"remember": "the milk"}"#).unwrap();
    let (base, asked) = serve_stac_items(&["c"]);
    let why = run(&mut s, &[json!({"url": format!("{base}/c.json")})], "notes.json").unwrap_err();
    assert!(asked.lock().unwrap().is_empty(), "refused before anything is fetched: {asked:?}");
    assert!(why.contains("isn't a list") && std::fs::read_to_string(dir.join("notes.json")).unwrap().contains("milk"), "{why}");
    assert!(
        std::fs::read_dir(&dir).unwrap().filter_map(Result::ok).all(|f| !f.file_name().to_string_lossy().starts_with("c_")),
        "a refused list leaves no files"
    );
    // A user's own vector file of that name is a FeatureCollection too, but its features carry no assets.
    let own = r#"{"type":"FeatureCollection","features":[{"type":"Feature","geometry":null,"properties":{"name":"mine"}}]}"#;
    std::fs::write(dir.join("mine.json"), own).unwrap();
    let why = run(&mut s, &[json!({"url": format!("{base}/c.json")})], "mine.json").unwrap_err();
    assert!(why.contains("isn't a list") && std::fs::read_to_string(dir.join("mine.json")).unwrap() == own, "{why}");
    let _ = std::fs::remove_dir_all(dir);
}

/// `stac.download` (#6623) keeps a pre-existing `.aux.xml` sidecar working, and warns with
/// `changed.stale-sidecar` when a newly downloaded raster lands beside one (long or short form),
/// while staying quiet when an already-downloaded file is reused.
#[test]
fn stac_download_warns_when_newly_downloaded_raster_lands_beside_old_aux_xml() {
    let dir = std::env::temp_dir().join(format!("rustgis-stac-stale-sidecar-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (base, _) = serve_stac_items(&["tile"]);
    let item = json!({"url": format!("{base}/tile.json")});
    let mut s = new_session(Project::default());

    // First download with no sidecar: no stale-sidecar notice.
    let mark = s.notice_mark();
    let first = s.run("stac.download", &json!({"items": [item.clone()], "folder": dir})).unwrap();
    let saved = std::path::PathBuf::from(first["files"][0].as_str().unwrap());
    assert!(
        s.notices_since(mark).iter().all(|n| n.loss() != Some(rustgis_engine::data::loss::LossCode::ChangedStaleSidecar)),
        "{:?}",
        s.notices_since(mark)
    );

    // Delete the GeoTIFF while leaving a `<name>.tif.aux.xml` sidecar behind: re-download succeeds,
    // keeps the sidecar, and warns with `changed.stale-sidecar`.
    std::fs::remove_file(&saved).unwrap();
    let long_sidecar = rustgis_engine::data::raster::pam::sidecar_paths(&saved)[0].clone();
    let sidecar_xml = "<PAMDataset><GeoTransform>0, 1, 0, 0, 0, -1</GeoTransform></PAMDataset>";
    std::fs::write(&long_sidecar, sidecar_xml).unwrap();

    let mark = s.notice_mark();
    let second = s.run("stac.download", &json!({"items": [item.clone()], "folder": dir})).unwrap();
    assert_eq!(second["downloaded"].as_u64(), Some(1), "{second}");
    assert_eq!(std::fs::read_to_string(&long_sidecar).unwrap(), sidecar_xml);
    let long_name = long_sidecar.file_name().unwrap().to_string_lossy().into_owned();
    assert!(
        s.notices_since(mark)
            .iter()
            .any(|n| n.loss() == Some(rustgis_engine::data::loss::LossCode::ChangedStaleSidecar) && n.text.contains(&long_name)),
        "expected changed.stale-sidecar naming {long_name}, got: {:?}",
        s.notices_since(mark)
    );

    // Repeat download while the GeoTIFF is already present (reused): no stale-sidecar notice.
    let mark = s.notice_mark();
    let reused = s.run("stac.download", &json!({"items": [item.clone()], "folder": dir})).unwrap();
    assert_eq!(reused["reused"].as_u64(), Some(1), "{reused}");
    assert!(
        s.notices_since(mark).iter().all(|n| n.loss() != Some(rustgis_engine::data::loss::LossCode::ChangedStaleSidecar)),
        "reused download should not warn: {:?}",
        s.notices_since(mark)
    );

    // Short-form `<stem>.aux.xml` sidecar is also detected and named.
    std::fs::remove_file(&saved).unwrap();
    std::fs::remove_file(&long_sidecar).unwrap();
    let short_sidecar = rustgis_engine::data::raster::pam::sidecar_paths(&saved)[1].clone();
    std::fs::write(&short_sidecar, sidecar_xml).unwrap();

    let mark = s.notice_mark();
    let third = s.run("stac.download", &json!({"items": [item.clone()], "folder": dir})).unwrap();
    assert_eq!(third["downloaded"].as_u64(), Some(1), "{third}");
    assert_eq!(std::fs::read_to_string(&short_sidecar).unwrap(), sidecar_xml);
    let short_name = short_sidecar.file_name().unwrap().to_string_lossy().into_owned();
    assert!(
        s.notices_since(mark)
            .iter()
            .any(|n| n.loss() == Some(rustgis_engine::data::loss::LossCode::ChangedStaleSidecar) && n.text.contains(&short_name)),
        "expected changed.stale-sidecar naming {short_name}, got: {:?}",
        s.notices_since(mark)
    );

    // When both sidecars exist, both are named in one summary notice.
    std::fs::remove_file(&saved).unwrap();
    std::fs::write(&long_sidecar, sidecar_xml).unwrap();
    let mark = s.notice_mark();
    let fourth = s.run("stac.download", &json!({"items": [item], "folder": dir})).unwrap();
    assert_eq!(fourth["downloaded"].as_u64(), Some(1), "{fourth}");
    assert!(
        s.notices_since(mark).iter().any(|n| n.loss() == Some(rustgis_engine::data::loss::LossCode::ChangedStaleSidecar)
            && n.text.contains(&long_name)
            && n.text.contains(&short_name)),
        "expected changed.stale-sidecar naming both {long_name} and {short_name}, got: {:?}",
        s.notices_since(mark)
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// `stac.download` with `list` (#4763): a range item (`datetime: null`) keeps its `start_datetime`
/// and `end_datetime`, and never invents an end when the item has none.
#[test]
fn stac_download_list_keeps_range_dates_when_datetime_is_null() {
    let dir = std::env::temp_dir().join(format!("rustgis-stac-list-range-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let full = json!({
        "type": "Feature", "stac_version": "1.0.0", "id": "range", "geometry": null,
        "properties": {"datetime": null, "start_datetime": "2025-01-01T00:00:00Z", "end_datetime": "2025-01-31T23:59:59Z"},
        "links": [],
        "assets": {"data": {"href": "./range.tif", "type": "image/tiff", "roles": ["data"]}},
    });
    let open = json!({
        "type": "Feature", "stac_version": "1.0.0", "id": "open", "geometry": null,
        "properties": {"datetime": null, "start_datetime": "2025-02-01T00:00:00Z"},
        "links": [],
        "assets": {"data": {"href": "./open.tif", "type": "image/tiff", "roles": ["data"]}},
    });
    let (base, _) = serve_files(vec![
        ("/range.json".into(), full.to_string().into_bytes()),
        ("/range.tif".into(), b"range".to_vec()),
        ("/open.json".into(), open.to_string().into_bytes()),
        ("/open.tif".into(), b"open".to_vec()),
    ]);
    let mut s = new_session(Project::default());
    let items = json!([{"url": format!("{base}/range.json")}, {"url": format!("{base}/open.json")}]);
    s.run("stac.download", &json!({"items": items, "folder": dir, "list": "mosaic.json"})).unwrap();
    let list: Value = serde_json::from_slice(&std::fs::read(dir.join("mosaic.json")).unwrap()).unwrap();
    let features = list["features"].as_array().unwrap();
    assert_eq!(features.len(), 2, "{list}");
    assert_eq!(features[0]["properties"].get("datetime"), Some(&Value::Null), "{list}");
    assert_eq!(features[0]["properties"]["start_datetime"], "2025-01-01T00:00:00Z", "{list}");
    assert_eq!(features[0]["properties"]["end_datetime"], "2025-01-31T23:59:59Z", "{list}");
    assert_eq!(features[1]["properties"].get("datetime"), Some(&Value::Null), "{list}");
    assert_eq!(features[1]["properties"]["start_datetime"], "2025-02-01T00:00:00Z", "{list}");
    assert!(features[1]["properties"].get("end_datetime").is_none(), "{list}");
    let _ = std::fs::remove_dir_all(dir);
}

/// `stac.download` with `list` (#4763): an item at a STAC API `/collections/<c>/items/<id>` address
/// keeps its `collection` field together with a `collection` link (without query or fragment).
#[test]
fn stac_download_list_links_collection_from_stac_api_address() {
    let dir = std::env::temp_dir().join(format!("rustgis-stac-list-coll-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let plain = json!({
        "type": "Feature", "stac_version": "1.0.0", "id": "tile1", "collection": "sentinel-2", "geometry": null,
        "properties": {"datetime": "2025-03-01T00:00:00Z"},
        "links": [],
        "assets": {"data": {"href": "./tile1.tif", "type": "image/tiff", "roles": ["data"]}},
    });
    let encoded = json!({
        "type": "Feature", "stac_version": "1.0.0", "id": "tile 2", "collection": "my coll", "geometry": null,
        "properties": {"datetime": "2025-03-02T00:00:00Z"},
        "links": [],
        "assets": {"data": {"href": "./tile2.tif", "type": "image/tiff", "roles": ["data"]}},
    });
    let (base, _) = serve_files(vec![
        ("/v1/collections/sentinel-2/items/tile1?f=json".into(), plain.to_string().into_bytes()),
        ("/v1/collections/sentinel-2/items/tile1.tif".into(), b"t1".to_vec()),
        ("/v1/collections/my%20coll/items/tile%202".into(), encoded.to_string().into_bytes()),
        ("/v1/collections/my%20coll/items/tile2.tif".into(), b"t2".to_vec()),
    ]);
    let mut s = new_session(Project::default());
    let mark = s.notice_mark();
    let items = json!([
        {"url": format!("{base}/v1/collections/sentinel-2/items/tile1?f=json#top")},
        {"url": format!("{base}/v1/collections/my%20coll/items/tile%202")},
    ]);
    s.run("stac.download", &json!({"items": items, "folder": dir, "list": "mosaic.json"})).unwrap();
    assert!(s.notices_since(mark).iter().all(|n| n.loss().is_none()), "{:?}", s.notices_since(mark));
    let list: Value = serde_json::from_slice(&std::fs::read(dir.join("mosaic.json")).unwrap()).unwrap();
    let features = list["features"].as_array().unwrap();
    assert_eq!(features.len(), 2, "{list}");
    assert_eq!(features[0]["collection"], "sentinel-2", "{list}");
    assert_eq!(features[0]["links"], json!([{"rel": "collection", "href": format!("{base}/v1/collections/sentinel-2")}]), "{list}");
    assert_eq!(features[1]["collection"], "my coll", "{list}");
    assert_eq!(features[1]["links"], json!([{"rel": "collection", "href": format!("{base}/v1/collections/my%20coll")}]), "{list}");
    let _ = std::fs::remove_dir_all(dir);
}

/// `stac.download` with `list` (#4763): an item whose address does not match STAC API layout
/// (or names another collection) omits `collection` so the entry does not carry one without a link.
#[test]
fn stac_download_list_omits_collection_without_api_address() {
    let dir = std::env::temp_dir().join(format!("rustgis-stac-list-nocoll-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let plain = json!({
        "type": "Feature", "stac_version": "1.0.0", "id": "a", "collection": "sentinel-2", "geometry": null,
        "properties": {"datetime": "2025-04-01T00:00:00Z"},
        "links": [],
        "assets": {"data": {"href": "./a.tif", "type": "image/tiff", "roles": ["data"]}},
    });
    let mismatch = json!({
        "type": "Feature", "stac_version": "1.0.0", "id": "b", "collection": "sentinel-2", "geometry": null,
        "properties": {"datetime": "2025-04-02T00:00:00Z"},
        "links": [],
        "assets": {"data": {"href": "./b.tif", "type": "image/tiff", "roles": ["data"]}},
    });
    let (base, _) = serve_files(vec![
        ("/a.json".into(), plain.to_string().into_bytes()),
        ("/a.tif".into(), b"a".to_vec()),
        ("/v1/collections/other/items/b".into(), mismatch.to_string().into_bytes()),
        ("/v1/collections/other/items/b.tif".into(), b"b".to_vec()),
    ]);
    let mut s = new_session(Project::default());
    let items = json!([
        {"url": format!("{base}/a.json")},
        {"url": format!("{base}/v1/collections/other/items/b")},
    ]);
    let mark = s.notice_mark();
    s.run("stac.download", &json!({"items": items, "folder": dir, "list": "mosaic.json"})).unwrap();
    let notices = s.notices_since(mark);
    let dropped: Vec<_> = notices.iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedReference)).collect();
    assert!(dropped.len() == 1 && dropped[0].text.contains("2 item(s)") && dropped[0].text.contains("mosaic.json"), "{notices:?}");
    let list: Value = serde_json::from_slice(&std::fs::read(dir.join("mosaic.json")).unwrap()).unwrap();
    let features = list["features"].as_array().unwrap();
    let ids: Vec<_> = features.iter().map(|f| f["id"].as_str()).collect();
    assert_eq!(ids, [Some("a"), Some("b")], "{list}");
    for feature in features {
        assert!(feature.get("collection").is_none(), "{feature}");
        assert_eq!(feature["links"], json!([]), "{feature}");
    }
    // Without `list`, no list is written and no DroppedReference notice is emitted.
    let mark = s.notice_mark();
    s.run("stac.download", &json!({"items": items, "folder": dir})).unwrap();
    assert!(s.notices_since(mark).iter().all(|n| n.loss().is_none()), "{:?}", s.notices_since(mark));
    let _ = std::fs::remove_dir_all(dir);
}

/// `stac.download` with `list` (#4763): an item with its own `datetime` stays unchanged, with no
/// `start_datetime` or `end_datetime` added.
#[test]
fn stac_download_list_keeps_own_datetime_without_range_fields() {
    let dir = std::env::temp_dir().join(format!("rustgis-stac-list-own-dt-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let item = json!({
        "type": "Feature", "stac_version": "1.0.0", "id": "dated", "geometry": null,
        "properties": {
            "datetime": "2025-05-01T12:00:00Z",
            "start_datetime": "2025-05-01T00:00:00Z",
            "end_datetime": "2025-05-01T23:59:59Z",
        },
        "links": [],
        "assets": {"data": {"href": "./dated.tif", "type": "image/tiff", "roles": ["data"]}},
    });
    let (base, _) = serve_files(vec![("/dated.json".into(), item.to_string().into_bytes()), ("/dated.tif".into(), b"d".to_vec())]);
    let mut s = new_session(Project::default());
    s.run("stac.download", &json!({"items": [{"url": format!("{base}/dated.json")}], "folder": dir, "list": "mosaic.json"})).unwrap();
    let list: Value = serde_json::from_slice(&std::fs::read(dir.join("mosaic.json")).unwrap()).unwrap();
    let props = &list["features"][0]["properties"];
    assert_eq!(props["datetime"], "2025-05-01T12:00:00Z", "{list}");
    assert!(props.get("start_datetime").is_none(), "{list}");
    assert!(props.get("end_datetime").is_none(), "{list}");
    let _ = std::fs::remove_dir_all(dir);
}

/// `stac.addMosaic` (#4543): the tiles a list names are one layer that keeps the list and the asset
/// to be read again with the project, a tile left out is said, and Undo removes the layer.
#[test]
fn stac_add_mosaic_makes_one_layer_from_a_list_of_tiles() {
    use rustgis_data::loss::LossCode;
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    let dir = std::env::temp_dir().join(format!("rustgis-stac-mosaic-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for (name, x, value) in [("a.tif", 0.0, 1.0f32), ("b.tif", 4.0, 2.0)] {
        let gt = GeoTransform { origin_x: x, origin_y: 4.0, pixel_width: 1.0, pixel_height: -1.0 };
        let r = Raster::new(name, 4, 4, vec![vec![value; 16]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        std::fs::write(dir.join(name), geotiff::write(&r, 0).unwrap()).unwrap();
    }
    let item = |id: &str, href: &str| json!({"type": "Feature", "id": id, "assets": {"data": {"href": href}}});
    let list = dir.join("area.json");
    let features = [item("a", "a.tif"), item("b", "b.tif"), item("web", "https://example.org/w.tif")];
    std::fs::write(&list, json!({"type": "FeatureCollection", "features": features}).to_string()).unwrap();
    let mut s = new_session(Project::default());
    let mark = s.notice_mark();
    let depth = s.undo_depth();
    s.run("stac.addMosaic", &json!({"path": list, "name": "Area"})).unwrap();
    let layer = s.map().layer_by_name("Area").and_then(|l| l.raster.as_ref()).unwrap();
    let data = layer.preview_ok("test fixture").unwrap();
    assert_eq!((data.width, data.height, data.overview), (8, 4, None));
    assert_eq!(layer.path.as_deref(), list.to_str());
    assert_eq!(layer.subdataset, None);
    let notices = s.notices_since(mark);
    let left: Vec<_> = notices.iter().filter(|n| n.loss() == Some(LossCode::DroppedFeature)).collect();
    assert!(left.len() == 1 && left[0].text.contains("1 of its 3 items") && left[0].text.contains("web address"), "{notices:?}");
    assert_eq!(s.undo_depth(), depth + 1);
    // Saved with the project, which holds the list and not the pixels: opened, it reads the tiles again.
    let project = dir.join("area.rgis");
    s.run("project.saveAs", &json!({"path": project})).unwrap();
    assert!(std::fs::metadata(&project).unwrap().len() < 20_000, "the tiles aren't embedded");
    let mut t = new_session(Project::default());
    t.run("project.open", &json!({"path": project})).unwrap();
    let again = t.map().layer_by_name("Area").and_then(|l| l.raster.as_ref()).unwrap();
    let again = again.preview_ok("test fixture").unwrap();
    assert_eq!((again.width, again.height, again.value(0, 6, 1)), (8, 4, Some(2.0)));
    s.run("edit.undo", &Value::Null).unwrap();
    assert!(s.map().layer_by_name("Area").is_none());
    // The asset asked for is kept; one the items lack, or a list that isn't one, is an error.
    s.run("stac.addMosaic", &json!({"path": list, "asset": "data", "name": "Again"})).unwrap();
    let layer = s.map().layer_by_name("Again").and_then(|l| l.raster.as_ref()).unwrap();
    assert_eq!(layer.subdataset.as_deref(), Some("data"));
    let why = s.run("stac.addMosaic", &json!({"path": list, "asset": "nir"})).unwrap_err();
    assert!(why.contains("none of its items can be read") && why.contains("no nir asset"), "{why}");
    let junk = dir.join("junk.json");
    std::fs::write(&junk, "not a list").unwrap();
    assert!(s.run("stac.addMosaic", &json!({"path": junk})).is_err());
    assert!(s.run("stac.addMosaic", &json!({})).unwrap_err().contains("path is a STAC ItemCollection"));
    let _ = std::fs::remove_dir_all(dir);
}

/// A list given by a relative path is kept absolute, as a raster file's is, so a project saved in
/// another folder finds it; a parameter that isn't text is refused, not read as left out; and an
/// empty FeatureCollection of the list's name is the user's own file.
#[test]
fn stac_mosaic_paths_and_parameters() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    let dir = std::path::PathBuf::from(format!("rustgis-stac-mosaic-relative-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let gt = GeoTransform { origin_x: 0.0, origin_y: 4.0, pixel_width: 1.0, pixel_height: -1.0 };
    let r = Raster::new("a", 4, 4, vec![vec![1.0; 16]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    std::fs::write(dir.join("a.tif"), geotiff::write(&r, 0).unwrap()).unwrap();
    let list = dir.join("area.json");
    let item = json!({"type": "Feature", "id": "a", "assets": {"data": {"href": "a.tif"}}});
    std::fs::write(&list, json!({"type": "FeatureCollection", "features": [item]}).to_string()).unwrap();
    let mut s = new_session(Project::default());
    let added = s.run("stac.addMosaic", &json!({"path": list, "name": "Near"}));
    let kept = s.map().layer_by_name("Near").and_then(|l| l.raster.as_ref()).and_then(|r| r.path.clone());
    let asset = s.run("stac.addMosaic", &json!({"path": list, "asset": 5}));
    let name = s.run("stac.addMosaic", &json!({"path": list, "name": ["x"]}));
    let folder = std::path::absolute(&dir).unwrap();
    let url = json!({"url": "http://127.0.0.1:9/a.json"});
    let number = s.run("stac.download", &json!({"items": [url], "folder": folder, "list": 5}));
    let own = r#"{"type":"FeatureCollection","name":"mine","features":[]}"#;
    std::fs::write(dir.join("empty.json"), own).unwrap();
    let empty = s.run("stac.download", &json!({"items": [url], "folder": folder, "list": "empty.json"}));
    let _ = std::fs::remove_dir_all(&dir);
    added.unwrap();
    assert!(kept.as_deref().is_some_and(|p| std::path::Path::new(p).is_absolute()), "{kept:?}");
    assert!(asset.unwrap_err().contains("asset is text"));
    assert!(name.unwrap_err().contains("name is text"));
    assert!(number.unwrap_err().contains("list is a file name ending in .json"));
    assert!(empty.unwrap_err().contains("isn't a list"));
}

/// Services from their capabilities: a WMS layer becomes a tile layer, an OGC API collection's
/// features are downloaded (from a local server); unknown layers and documents are refused.
#[test]
fn services_list_and_add_layers() {
    const WMS: &str = r#"<WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms" xmlns:xlink="http://www.w3.org/1999/xlink">
<Service><Title>Test WMS</Title></Service>
<Capability><Request><GetMap><Format>image/png</Format><DCPType><HTTP><Get><OnlineResource xlink:href="https://maps.example.com/wms?"/></Get></HTTP></DCPType></GetMap></Request>
<Layer><Title>Root</Title><CRS>EPSG:3857</CRS>
<Layer queryable="1"><Name>roads</Name><Title>Roads</Title><EX_GeographicBoundingBox><westBoundLongitude>5</westBoundLongitude><eastBoundLongitude>15</eastBoundLongitude><southBoundLatitude>45</southBoundLatitude><northBoundLatitude>55</northBoundLatitude></EX_GeographicBoundingBox></Layer>
</Layer></Capability></WMS_Capabilities>"#;
    let mut s = new_session(Project::default());
    let url = "https://maps.example.com/wms";
    let v = s.run("service.layers", &json!({"url": url, "text": WMS})).unwrap();
    assert_eq!((v["kind"].as_str(), v["count"].as_u64()), (Some("WMS"), Some(1)));
    assert_eq!(v["layers"][0]["offer"]["type"], "tiles");
    s.run("service.add", &json!({"url": url, "layer": "Roads", "text": WMS})).unwrap();
    let t = s.map().tiles.first().unwrap();
    assert!(t.url.contains("LAYERS=roads") && t.url.contains("{bbox-epsg-3857}") && t.overlay, "{}", t.url);
    // Returning to a service layer's extent still works after saving and reopening the project.
    let project = serde_json::to_string(&s.project).unwrap();
    let mut reopened = new_session(serde_json::from_str(&project).unwrap());
    reopened.run("map.goToXY", &json!({"lon": -100, "lat": 0, "scale": 1000000})).unwrap();
    let r = reopened.run("map.zoomToTiles", &json!({"name": "Roads"})).unwrap();
    assert_eq!(r["bounds"], json!([5.0, 45.0, 15.0, 55.0]));
    let center = reopened.map().center_lonlat();
    assert!((center.x - 10.0).abs() < 0.1 && (center.y - 50.0).abs() < 0.5, "{center:?}");
    assert!(s.run("service.add", &json!({"url": url, "layer": "nope", "text": WMS})).is_err());
    assert!(s.run("service.layers", &json!({"url": url, "text": "<html>no</html>"})).is_err());
    assert!(s.run("service.layers", &json!({"url": "file:///etc/x", "text": WMS})).is_err());
    // An OGC API collection's features, downloaded from a local server.
    const GEOJSON: &[u8] = br#"{"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {"name": "Lake"}, "geometry": {"type": "Point", "coordinates": [10, 50]}}]}"#;
    let base = serve(GEOJSON, 1);
    let api = format!("{base}/collections");
    let collections = format!(
        r#"{{"collections": [{{"id": "lakes", "title": "Lakes", "links": [{{"rel": "items", "type": "application/geo+json", "href": "{base}/collections/lakes/items"}}]}}]}}"#
    );
    let r = s.run("service.add", &json!({"url": api, "layer": "lakes", "text": collections})).unwrap();
    assert_eq!(r["features"], 1);
    assert!(s.map().layer_by_name("Lakes").is_some());
    // A document read from the internet (the app's record of it) can't send RustGIS into the
    // local network; its own address on its own record, as the record is process-wide.
    let inward = WMS.replace("https://maps.example.com/wms?", "http://127.0.0.1:8080/wms?");
    let web = "https://maps-web-inward.example.com/wms";
    rustgis_engine::render::rustgis_tiles::cache::restrict_to_public(&rustgis_data::ogc::capabilities_url(web, None));
    let v = s.run("service.layers", &json!({"url": web, "text": inward})).unwrap();
    assert_eq!(v["count"], 0);
    assert!(v["notes"].as_array().unwrap().iter().any(|n| n.as_str().is_some_and(|n| n.contains("won't fetch"))), "{v}");
    assert!(s.run("service.add", &json!({"url": web, "layer": "roads", "text": inward})).is_err());
    // A service's answer with latitude first (it misses the collection's extent, and fits it
    // turned round) is turned round, and a page of a larger collection is pointed out.
    const LAT_FIRST: &[u8] = br#"{"type": "FeatureCollection", "numberMatched": 9, "numberReturned": 1, "features": [{"type": "Feature", "properties": {}, "geometry": {"type": "Point", "coordinates": [50, 10]}}], "crs": {"type": "name", "properties": {"name": "urn:ogc:def:crs:EPSG::4326"}}}"#;
    let base = serve(LAT_FIRST, 1);
    let collections = format!(
        r#"{{"collections": [{{"id": "wells", "title": "Wells", "extent": {{"spatial": {{"bbox": [[9, 49, 11, 51]]}}}}, "links": [{{"rel": "items", "href": "{base}/collections/wells/items"}}]}}]}}"#
    );
    s.run("service.add", &json!({"url": format!("{base}/collections"), "layer": "wells", "text": collections})).unwrap();
    let e = s.map().layer_by_name("Wells").unwrap().extent();
    assert!((e.min_x - 10.0).abs() < 1e-9 && (e.min_y - 50.0).abs() < 1e-9, "{e:?}");
    assert!(s.notices.iter().any(|n| n.text.contains("1 of its 9 features")));
    // An OGC API layer added with its tileset's advertised template (the app reads it first); a
    // given template that isn't one, or points inward, is refused.
    let tiled = r#"{"collections": [{"id": "relief", "links": [{"rel": "tilesets-map", "href": "https://x.org/relief/map/tiles"}]}]}"#;
    let api = "https://x.org/collections";
    let r = s
        .run(
            "service.add",
            &json!({"url": api, "layer": "relief (map tiles)", "text": tiled, "tiles": "https://x.org/relief/map/tiles/smerc/{z}/{y}/{x}.png"}),
        )
        .unwrap();
    assert!(s.map().tiles.iter().any(|t| t.url == "https://x.org/relief/map/tiles/smerc/{z}/{y}/{x}.png"), "{r}");
    // (Its document read from the internet, the app's record of it, on its own name as the record
    // is process-wide: a template into the local network is refused.)
    let web = "https://x-web-templates.example/collections";
    rustgis_engine::render::rustgis_tiles::cache::restrict_to_public(web);
    for bad in ["https://x.org/relief.png", "http://169.254.169.254/{z}/{x}/{y}", "http://127.0.0.1/{z}/{x}/{y}"] {
        assert!(s.run("service.add", &json!({"url": web, "layer": "relief (map tiles)", "text": tiled, "tiles": bad})).is_err(), "{bad}");
    }
}

/// An OGC API collection that comes in pages is read page by page, and a `next` link is followed
/// only where the page may point.
#[test]
fn ogc_api_features_follow_next_pages() {
    let page = |ids: &[u32], next: Option<&str>| {
        let features: Vec<Value> = ids
            .iter()
            .map(|&i| json!({"type": "Feature", "properties": {"n": i}, "geometry": {"type": "Point", "coordinates": [i, 1]}}))
            .collect();
        let mut p = json!({"type": "FeatureCollection", "numberMatched": 5, "numberReturned": ids.len(), "features": features});
        if let Some(h) = next {
            p["links"] = json!([{"rel": "next", "type": "application/geo+json", "href": h}]);
        }
        p.to_string()
    };
    let base = serve_routes(
        vec![
            ("/collections/wells/items?page=2", page(&[3, 4], Some("{base}/collections/wells/items?page=3"))),
            ("/collections/wells/items?page=3", page(&[5], None)),
            ("/collections/wells/items", page(&[1, 2], Some("items?page=2"))),
            ("/collections/inward/items", page(&[1, 2], Some("http://169.254.169.254/latest/meta-data/"))),
        ],
        4,
    );
    let collections = format!(
        r#"{{"collections": [{{"id": "wells", "title": "Wells", "links": [{{"rel": "items", "href": "{base}/collections/wells/items"}}]}},
        {{"id": "inward", "title": "Inward", "links": [{{"rel": "items", "href": "{base}/collections/inward/items"}}]}}]}}"#
    );
    let mut s = new_session(Project::default());
    let api = format!("{base}/collections");
    let r = s.run("service.add", &json!({"url": api, "layer": "wells", "text": collections})).unwrap();
    assert_eq!(r["features"], 5);
    assert!(!s.notices.iter().any(|n| n.text.contains("aren't read")), "{:?}", s.notices.iter().map(|n| &n.text).collect::<Vec<_>>());
    let r = s.run("service.add", &json!({"url": api, "layer": "inward", "text": collections})).unwrap();
    assert_eq!(r["features"], 2);
    assert!(s.notices.iter().any(|n| n.text.starts_with("Inward: ") && n.text.contains("never fetched")));
}

/// WFS 2.0 without next links reads every page through service.add, with no loss notice.
#[test]
fn wfs_service_reads_offset_pages_without_next_links() {
    use crate::ogc_server::{Route, Server};
    let page = |ids: &[u32]| {
        json!({"type": "FeatureCollection", "features": ids.iter().map(|id| {
            json!({"type": "Feature", "id": id, "properties": {"n": id}, "geometry": {"type": "Point", "coordinates": [id, 1]}})
        }).collect::<Vec<_>>()})
        .to_string()
    };
    let query = "SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature&TYPENAMES=roads";
    let format = "OUTPUTFORMAT=application%2Fjson&SRSNAME=EPSG:4326";
    let server = Server::new(vec![
        Route::new(&format!("/wfs?{query}&{format}&COUNT=50000"), &page(&[1, 2])),
        Route::new(&format!("/wfs?{query}&SRSNAME=EPSG:4326&RESULTTYPE=hits"), r#"<FeatureCollection numberMatched="3"/>"#),
        Route::new(&format!("/wfs?{query}&{format}&STARTINDEX=2&COUNT=2"), &page(&[3])),
    ]);
    let caps = format!(
        r#"<WFS_Capabilities version="2.0.0"><OperationsMetadata><Operation name="GetFeature"><DCP><HTTP><Get href="{}/wfs?"/></HTTP></DCP></Operation></OperationsMetadata><FeatureTypeList><FeatureType><Name>roads</Name><Title>Roads</Title></FeatureType></FeatureTypeList></WFS_Capabilities>"#,
        server.base
    );
    let mut s = new_session(Project::default());
    let result = s.run("service.add", &json!({"url": format!("{}/wfs", server.base), "layer": "roads", "text": caps})).unwrap();
    assert_eq!(result["features"], 3);
    assert!(s.notices.is_empty(), "{:?}", s.notices.iter().map(|n| &n.text).collect::<Vec<_>>());
    assert_eq!(server.requests().len(), 3);
}

/// A feature layer comes whole unless an area is asked for (#819): then only the features that
/// cross it, a WFS 1.1 or 2.0 asked with `BBOX` latitude first in urn:ogc:def:crs:EPSG::4326. A
/// WFS 1.0, or an area across the antimeridian, is asked whole, and says so.
#[test]
fn service_features_asked_for_over_an_area() {
    use crate::ogc_server::{Route, Server};
    let features = r#"{"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {"n": 1}, "geometry": {"type": "Point", "coordinates": [-42.8, -5.1]}}]}"#;
    let server = Server::new(vec![Route::new("/wfs", features)]);
    let caps = |version: &str| {
        format!(
            r#"<WFS_Capabilities version="{version}"><OperationsMetadata><Operation name="GetFeature"><DCP><HTTP><Get href="{}/wfs?"/></HTTP></DCP></Operation></OperationsMetadata>
<FeatureTypeList><FeatureType><Name>CGMAT:munic</Name><Title>Municipalities</Title><DefaultSRS>EPSG:4674</DefaultSRS></FeatureType></FeatureTypeList></WFS_Capabilities>"#,
            server.base
        )
    };
    let url = format!("{}/wfs", server.base);
    let piaui = json!([-45.99, -10.93, -40.37, -2.74]);
    let mut s = new_session(Project::default());
    let add = |s: &mut Session, version: &str, bbox: Option<Value>| {
        let mut p = json!({"url": url, "layer": "CGMAT:munic", "text": caps(version), "name": format!("M{}", s.map().layers.len())});
        if let Some(b) = bbox {
            p["bbox"] = b;
        }
        s.run("service.add", &p).unwrap()
    };
    let r = add(&mut s, "1.1.0", Some(piaui.clone()));
    assert_eq!(r["features"], 1);
    assert_eq!(r["area"], piaui);
    // The layer keeps the service address it came from, not its download's file name: its
    // GetFeature request for this type, with the area's box added.
    let source = s.map().layer_by_name("M0").and_then(|l| l.dataset.source.clone()).unwrap();
    let requested = url::Url::parse(&source).unwrap();
    let query: std::collections::HashMap<String, String> = requested.query_pairs().into_owned().collect();
    assert_eq!(query.get("SERVICE").map(String::as_str), Some("WFS"), "{source}");
    assert_eq!(query.get("VERSION").map(String::as_str), Some("1.1.0"), "{source}");
    assert_eq!(query.get("REQUEST").map(String::as_str), Some("GetFeature"), "{source}");
    assert_eq!(query.get("TYPENAME").map(String::as_str), Some("CGMAT:munic"), "{source}");
    assert_eq!(query.get("BBOX").map(String::as_str), Some("-10.93,-45.99,-2.74,-40.37,urn:ogc:def:crs:EPSG::4326"), "{source}");
    let r = add(&mut s, "2.0.0", Some(json!("view")));
    assert!(r["area"].is_array(), "{r}");
    let r = add(&mut s, "2.0.0", None);
    assert!(r.get("area").is_none(), "{r}");
    add(&mut s, "2.0.0", Some(json!("full")));
    add(&mut s, "2.0.0", Some(json!([170.0, -20.0, -170.0, -10.0])));
    add(&mut s, "1.0.0", Some(piaui.clone()));
    // WFS 2.0 also asks for hits; those requests must preserve the feature query's box.
    let requests = server.requests();
    let is_hits = |r: &&ogc_server::Request| r.query.iter().any(|(k, v)| k == "RESULTTYPE" && v == "hits");
    let bbox = |r: &ogc_server::Request| r.query.iter().find(|(k, _)| k == "BBOX").map(|(_, v)| v.clone());
    let boxes: Vec<Option<String>> = requests.iter().filter(|r| !is_hits(r)).map(bbox).collect();
    let hit_boxes: Vec<Option<String>> = requests.iter().filter(is_hits).map(bbox).collect();
    assert_eq!(hit_boxes, boxes[1..5]);
    assert_eq!(boxes.len(), 6);
    assert_eq!(boxes[0].as_deref(), Some("-10.93,-45.99,-2.74,-40.37,urn:ogc:def:crs:EPSG::4326"));
    assert!(boxes[1].as_deref().is_some_and(|b| b.ends_with(",urn:ogc:def:crs:EPSG::4326")), "{boxes:?}");
    assert_eq!(&boxes[2..], [None, None, None, None]);
    let notes: Vec<&str> = s.notices.iter().map(|n| n.text.as_str()).collect();
    assert!(notes.iter().any(|n| n.starts_with("M4: an area across the antimeridian")), "{notes:?}");
    assert!(notes.iter().any(|n| n.starts_with("M5: its request can't carry an area")), "{notes:?}");
    // Asked for the box given, the map goes to it, not to the whole layer's bounds.
    s.run("service.add", &json!({"url": url, "layer": "CGMAT:munic", "text": caps("2.0.0"), "name": "Piauí", "bbox": piaui})).unwrap();
    let v = view_lonlat(&s);
    assert!(v[0] < -45.0 && v[2] > -41.0 && v[1] < -10.0 && v[3] > -3.0 && v[2] - v[0] < 20.0, "{v:?}");
    // An area asked for as the view keeps the view, even on an empty map: the features returned
    // are only those crossing it.
    let mut k = new_session(Project::default());
    k.run("map.zoomToExtent", &json!({"extent": [0.0, 0.0, 10.0, 10.0]})).unwrap();
    let before = k.map().camera;
    k.run("service.add", &json!({"url": url, "layer": "CGMAT:munic", "text": caps("2.0.0"), "bbox": "view"})).unwrap();
    assert_eq!(k.map().camera, before);
}

/// The map's view in longitude/latitude, as `bbox: "view"` reads it.
/// Takes a session already isolated by the caller.
fn view_lonlat(s: &Session) -> [f64; 4] {
    let e = rustgis_engine::cmd::workspace::view_extent(s);
    [e.min_x, e.min_y, e.max_x, e.max_y]
}

/// A layer past the first 2000 of a long list is added by its name, and the list says it stops
/// (#1519: IBGE's WFS has 10,186 types, and its order changes between answers).
#[test]
fn a_layer_past_the_listing_is_added_by_name() {
    use crate::ogc_server::{Route, Server};
    let answer = r#"{"type":"FeatureCollection","features":[{"type":"Feature","id":"a.1","geometry":{"type":"Point","coordinates":[1,1]},"properties":{}}]}"#;
    let server = Server::new(vec![Route::new("/wfs", answer)]);
    let url = format!("{}/wfs", server.base);
    let caps = |n: usize| {
        let types: String = (1..=n).map(|i| format!("<FeatureType><Name>t:{i}</Name></FeatureType>")).collect();
        format!(
            r#"<WFS_Capabilities version="2.0.0"><OperationsMetadata><Operation name="GetFeature"><DCP><HTTP><Get href="{}/wfs?"/></HTTP></DCP></Operation></OperationsMetadata><FeatureTypeList>{types}</FeatureTypeList></WFS_Capabilities>"#,
            server.base
        )
    };
    let mut s = new_session(Project::default());
    let whole = s.run("service.layers", &json!({"url": url, "text": caps(2000)})).unwrap();
    assert_eq!(whole["count"], 2000);
    assert_eq!(whole["notes"], json!([]));
    assert!(whole.get("total").is_none() && whole.get("listedNote").is_none());
    let cut = s.run("service.layers", &json!({"url": url, "text": caps(2001)})).unwrap();
    assert_eq!(cut["total"], 2001);
    assert_eq!(cut["listedNote"], cut["notes"][0]);
    assert!(cut.get("atLeast").is_none());
    assert_eq!(cut["count"], 2000);
    assert_eq!(cut["layers"].as_array().unwrap().len(), 2000);
    assert_eq!(cut["layers"][1999]["name"], "t:2000");
    assert_eq!(cut["notes"], json!(["only the first 2000 of 2001 layers are listed; service.add takes any of them by name"]));
    s.run("service.add", &json!({"url": url, "layer": "t:2001", "text": caps(2001), "name": "Last"})).unwrap();
    assert!(s.map().layer_by_name("Last").is_some());
    assert!(server.requests().iter().any(|r| r.query.iter().any(|(k, v)| k == "TYPENAMES" && v == "t:2001")));
    // A name it doesn't have isn't sent to a list said to hold them all.
    let e = s.run("service.add", &json!({"url": url, "layer": "t:0", "text": caps(2001)})).unwrap_err();
    assert!(e.ends_with("no layer 't:0' (service.layers lists the first 2000 of 2001 layers)"), "{e}");

    // A service group takes all of an OGC API's collections, so it still refuses so long a list.
    let collections: Vec<Value> = (1..=2001)
        .map(|i| json!({"id": format!("c{i}"), "links": [{"rel": "items", "href": format!("collections/c{i}/items")}]}))
        .collect();
    let text = json!({"collections": collections}).to_string();
    let url = "https://api.example.org/collections";
    let listed = s.run("service.layers", &json!({"url": url, "text": text})).unwrap();
    assert_eq!(listed["count"], 2000);
    let e = s.run("service.groupPlan", &json!({"url": url, "text": text})).unwrap_err();
    assert!(e.contains("more than 2000"), "{e}");
}

/// #1053: a WFS answering like GeoServer (longitude first, named urn:ogc:def:crs:EPSG::4326) is
/// read as it comes; one answering latitude first (as deegree does when asked in the URN form) is
/// turned round, judged against the type's `WGS84BoundingBox`. The app's download
/// (`layer.addDownload` with `service` and `bounds`) is judged the same way, and left alone
/// without bounds.
#[test]
fn wfs_axes_judged_against_the_type_bounds() {
    use crate::ogc_server::{Route, Server};
    let geoserver = r#"{"type":"FeatureCollection","features":[{"type":"Feature","id":"uf.11","geometry":{"type":"Point","coordinates":[-63.3,-10.8]},"properties":{"uf":"RO"}},{"type":"Feature","id":"uf.43","geometry":{"type":"Point","coordinates":[-53.6,-29.7]},"properties":{"uf":"RS"}},{"type":"Feature","id":"uf.24","geometry":{"type":"Point","coordinates":[-36.5,-5.8]},"properties":{"uf":"RN"}}],"crs":{"type":"name","properties":{"name":"urn:ogc:def:crs:EPSG::4326"}},"bbox":[-63.3,-29.7,-36.5,-5.8]}"#;
    let deegree = r#"{"type":"FeatureCollection","features":[{"type":"Feature","id":"b.1","geometry":{"type":"Point","coordinates":[53.55,9.99]},"properties":{"name":"Mitte"}},{"type":"Feature","id":"b.2","geometry":{"type":"Point","coordinates":[53.46,9.98]},"properties":{"name":"Harburg"}}]}"#;
    let ibge = Server::new(vec![Route::new("/wfs", geoserver)]);
    let hamburg = Server::new(vec![Route::new("/wfs", deegree)]);
    let caps = |base: &str, name: &str, crs: &str, lower: &str, upper: &str| {
        format!(
            r#"<WFS_Capabilities version="2.0.0"><OperationsMetadata><Operation name="GetFeature"><DCP><HTTP><Get href="{base}/wfs?"/></HTTP></DCP></Operation></OperationsMetadata>
<FeatureTypeList><FeatureType><Name>{name}</Name><Title>{name}</Title><DefaultCRS>{crs}</DefaultCRS><WGS84BoundingBox><LowerCorner>{lower}</LowerCorner><UpperCorner>{upper}</UpperCorner></WGS84BoundingBox></FeatureType></FeatureTypeList></WFS_Capabilities>"#
        )
    };
    let mut s = new_session(Project::default());
    let text = caps(&ibge.base, "PNADC:uf", "urn:ogc:def:crs:EPSG::4674", "-71.99 -30.51", "-34.12 1.10");
    s.run("service.add", &json!({"url": format!("{}/wfs", ibge.base), "layer": "PNADC:uf", "text": text, "name": "UF"})).unwrap();
    let e = s.map().layer_by_name("UF").unwrap().extent();
    assert_eq!([e.min_x, e.min_y, e.max_x, e.max_y], [-63.3, -29.7, -36.5, -5.8]);
    // RustGIS asked for EPSG:4326, as the type doesn't list CRS84.
    assert!(ibge.requests().iter().all(|r| r.query.iter().any(|(k, v)| k == "SRSNAME" && v == "EPSG:4326")));

    let text = caps(&hamburg.base, "app:bezirke", "urn:ogc:def:crs:EPSG::25832", "8.41 53.39", "10.34 53.97");
    s.run("service.add", &json!({"url": format!("{}/wfs", hamburg.base), "layer": "app:bezirke", "text": text, "name": "Bezirke"}))
        .unwrap();
    let e = s.map().layer_by_name("Bezirke").unwrap().extent();
    assert_eq!([e.min_x, e.min_y, e.max_x, e.max_y], [9.98, 53.46, 9.99, 53.55]);

    // The app's download of the same answers.
    let download = |s: &mut Session, answer: &str, name: &str, bounds: Value| {
        let id = s.download_started();
        assert!(s.download_landed(id, answer.as_bytes().to_vec()));
        let p = json!({"id": id, "url": format!("https://x.org/wfs?{name}"), "name": name, "service": true, "bounds": bounds});
        s.run("layer.addDownload", &p).unwrap();
        let e = s.map().layer_by_name(name).unwrap().extent();
        [e.min_x, e.min_y, e.max_x, e.max_y]
    };
    assert_eq!(download(&mut s, geoserver, "UF2", json!([-71.99, -30.51, -34.12, 1.10])), [-63.3, -29.7, -36.5, -5.8]);
    assert_eq!(download(&mut s, deegree, "B2", json!([8.41, 53.39, 10.34, 53.97])), [9.98, 53.46, 9.99, 53.55]);
    assert_eq!(download(&mut s, deegree, "B3", Value::Null), [53.46, 9.98, 53.55, 9.99]);
    // Bounds that aren't a box are refused, and the download is kept to be added again.
    let id = s.download_started();
    assert!(s.download_landed(id, deegree.as_bytes().to_vec()));
    let bad = json!({"id": id, "url": "https://x.org/wfs", "name": "B4", "service": true, "bounds": [10.34, 53.39, 8.41, 53.97]});
    assert!(s.run("layer.addDownload", &bad).unwrap_err().contains("bounds"));
    s.run("layer.addDownload", &json!({"id": id, "url": "https://x.org/wfs", "name": "B4", "service": true})).unwrap();
}

/// A WCS coverage whose GeoTIFF gives its band a scale is added in physical units by default, as a
/// file is, and with its values as stored given `"scaled": false` (#3882).
#[test]
fn a_wcs_coverage_is_in_physical_units_unless_asked_not_to_be() {
    use rustgis_data::raster::cog::{Example, example_with};
    let bytes = example_with(&Example { size: 16, tile: 16, no_overviews: true, scaled: true, ..Example::default() });
    let (base, _) = serve_file(bytes, false);
    let caps = r#"<wcs:Capabilities version="2.0.1" xmlns:wcs="http://www.opengis.net/wcs/2.0" xmlns:ows="http://www.opengis.net/ows/2.0">
        <ows:ServiceIdentification><ows:Title>Water</ows:Title></ows:ServiceIdentification>
        <wcs:Contents><wcs:CoverageSummary><wcs:CoverageId>aeti</wcs:CoverageId><ows:Title>AETI</ows:Title>
          <ows:WGS84BoundingBox><ows:LowerCorner>10 45</ows:LowerCorner><ows:UpperCorner>11 46</ows:UpperCorner></ows:WGS84BoundingBox>
        </wcs:CoverageSummary></wcs:Contents></wcs:Capabilities>"#;
    let describe = r#"<CoverageDescriptions><CoverageDescription><Envelope srsName="http://www.opengis.net/def/crs/EPSG/0/4326" axisLabels="Lat Long">
        <lowerCorner>45 10</lowerCorner><upperCorner>46 11</upperCorner></Envelope></CoverageDescription></CoverageDescriptions>"#;
    let mut s = new_session(Project::default());
    let added = |s: &mut Session, extra: Value| {
        let mut p = json!({"url": format!("{base}/wcs"), "layer": "aeti", "text": caps, "describe": describe, "bbox": "full"});
        if let (Some(p), Some(extra)) = (p.as_object_mut(), extra.as_object()) {
            p.extend(extra.clone());
        }
        let r = s.run("service.add", &p).unwrap();
        let l = s.map().layer(r["layer"].as_u64().unwrap() as u32).unwrap().raster.clone().unwrap();
        (l.scaled, l.preview_ok("test fixture").cloned().unwrap().data_type.clone())
    };
    assert_eq!(added(&mut s, json!({})), (true, "Float32".to_string()));
    assert_eq!(added(&mut s, json!({"scaled": false})), (false, "UInt8".to_string()));
}

/// A WCS coverage (from a local server) becomes a raster of the view, asked for in EPSG:4326 within
/// its bounds; an error answer is refused. A catalogue's records come with the links RustGIS can
/// follow, those pointing inward left out.
#[test]
fn wcs_coverages_and_catalogue_records() {
    let r = rustgis_data::raster::Raster::new(
        "soc",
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
    let (base, _) = serve_file(rustgis_data::raster::geotiff::write(&r, 0).unwrap(), false);
    let caps = String::from(
        r#"<wcs:Capabilities version="2.0.1" xmlns:wcs="http://www.opengis.net/wcs/2.0" xmlns:ows="http://www.opengis.net/ows/2.0">
        <ows:ServiceIdentification><ows:Title>Soils</ows:Title></ows:ServiceIdentification>
        <wcs:Contents><wcs:CoverageSummary><wcs:CoverageId>soc</wcs:CoverageId><ows:Title>Soil carbon</ows:Title>
          <ows:WGS84BoundingBox><ows:LowerCorner>5 49.2</ows:LowerCorner><ows:UpperCorner>5.8 50</ows:UpperCorner></ows:WGS84BoundingBox>
        </wcs:CoverageSummary></wcs:Contents></wcs:Capabilities>"#,
    );
    let describe = r#"<CoverageDescriptions><CoverageDescription><Envelope srsName="http://www.opengis.net/def/crs/EPSG/0/4326" axisLabels="Lat Long">
        <lowerCorner>49.2 5</lowerCorner><upperCorner>50 5.8</upperCorner></Envelope></CoverageDescription></CoverageDescriptions>"#;
    let url = format!("{base}/wcs");
    let mut s = new_session(Project::default());
    let v = s.run("service.layers", &json!({"url": url, "text": caps})).unwrap();
    assert_eq!((v["kind"].as_str(), v["layers"][0]["offer"]["type"].as_str()), (Some("WCS"), Some("coverage")), "{v}");
    let p = json!({"url": url, "layer": "soc", "text": caps, "describe": describe, "bbox": [0, 40, 5.4, 60]});
    let mut selected = p.clone();
    selected["source_url"] = v["layers"][0]["source_url"].clone();
    assert!(s.run("service.coverage", &selected).is_ok());
    selected["source_url"] = json!("https://example.org/another-source");
    assert!(s.run("service.coverage", &selected).is_err());
    let c = s.run("service.coverage", &p).unwrap();
    let get = c["url"].as_str().unwrap();
    assert!(get.contains("SUBSET=Long(5,5.4)&SUBSET=Lat(49.2,50)&SCALESIZE=Long(1024),Lat(2048)"), "{get}");
    assert_eq!(c["bbox"], json!([5.0, 49.2, 5.4, 50.0]));
    let r = s.run("service.add", &p).unwrap();
    let id = r["layer"].as_u64().unwrap() as u32;
    assert!(s.map().layer(id).is_some_and(|l| l.is_raster() && l.name == "Soil carbon"), "{r}");
    // The raster keeps its GetCoverage request, so Add From Service knows it as added.
    let source = s.map().layer(id).and_then(|l| l.dataset.source.clone());
    assert!(source.as_deref().is_some_and(|src| src.contains("REQUEST=GetCoverage") && src.contains("=soc")), "{source:?}");
    assert!(
        s.run("service.coverage", &json!({"url": url, "layer": "soc", "text": caps, "describe": describe, "bbox": [10, 10, 11, 11]}))
            .is_err()
    );
    let full = s.run("service.coverage", &json!({"url": url, "layer": "soc", "text": caps, "describe": describe, "bbox": "full"})).unwrap();
    assert_eq!(full["bbox"], json!([5.0, 49.2, 5.8, 50.0]));
    // The same coverage browsed from a saved connection: the add it lists runs as it is.
    s.run("connection.new", &json!({"kind": "wcs", "address": url, "name": "Soils"})).unwrap();
    let browsed = s.run("connection.browse", &json!({"id": "Soils", "answer": caps})).unwrap();
    let child = &browsed["children"][0];
    assert_eq!((child["what"].as_str(), child["add"]["command"].as_str()), (Some("coverage"), Some("service.add")), "{browsed}");
    let mut listed = child["add"]["params"].clone();
    listed["text"] = json!(caps);
    listed["describe"] = json!(describe);
    listed["bbox"] = json!("full");
    let layers = s.map().layers.len();
    s.run("service.add", &listed).unwrap();
    assert_eq!(s.map().layers.len(), layers + 1);
    let (err, _) = serve_file(b"<ows:ExceptionReport>no</ows:ExceptionReport>".to_vec(), false);
    let p = json!({"url": format!("{err}/wcs"), "layer": "soc", "text": caps, "describe": describe, "bbox": "full"});
    assert!(s.run("service.add", &p).unwrap_err().contains("error"));

    let records = r#"<csw:GetRecordsResponse xmlns:csw="http://www.opengis.net/cat/csw/2.0.2" xmlns:dc="http://purl.org/dc/elements/1.1/">
        <csw:SearchResults numberOfRecordsMatched="3" nextRecord="2"><csw:Record><dc:title>Forests</dc:title>
          <dc:URI protocol="OGC:WMS">https://geo.example.org/wms</dc:URI><dc:URI protocol="OGC:WFS">http://192.168.1.2/wfs</dc:URI>
        </csw:Record></csw:SearchResults></csw:GetRecordsResponse>"#;
    // Its answer read from the internet (the app's record of it): a link into the local network
    // is left out, and the one kept is marked as from a document read from there.
    let p = json!({"url": "https://cat-web.example.org/csw", "query": "forest", "text": records});
    rustgis_engine::render::rustgis_tiles::cache::restrict_to_public(&rustgis_engine::cmd::service::records_request(&s, &p).unwrap());
    let v = s.run("catalog.search", &p).unwrap();
    assert_eq!((v["matched"].as_u64(), v["count"].as_u64(), v["next"].as_u64()), (Some(3), Some(1), Some(2)), "{v}");
    assert_eq!(
        v["records"][0]["links"],
        json!([{"url": "https://geo.example.org/wms", "kind": "wms", "name": null, "protocol": "OGC:WMS", "fromDocument": true}])
    );
    assert!(v["notes"][0].as_str().is_some_and(|n| n.contains("1 links")), "{v}");
    assert!(v["request"].as_str().is_some_and(|r| r.contains("csw:AnyText") && r.contains("%25forest%25")), "{v}");
    assert!(s.run("catalog.search", &json!({"url": "https://cat.example.org/csw", "text": "<html/>"})).is_err());
}

/// `catalog.search` names its area's coordinate system (CRS84), and asks again without only a
/// catalogue that answers that with an exception, said and given with the next page (#2889).
#[test]
fn a_catalogue_refusing_crs84_is_asked_for_the_area_without_it() {
    use std::io::Write;
    const REFUSED: &str = "<ows:ExceptionReport xmlns:ows='o'><ows:Exception><ows:ExceptionText>WORDS</ows:ExceptionText></ows:Exception></ows:ExceptionReport>";
    const PAGE: &str = r#"<csw:GetRecordsResponse xmlns:csw="http://www.opengis.net/cat/csw/2.0.2"><csw:SearchResults numberOfRecordsMatched="443" nextRecord="21"/></csw:GetRecordsResponse>"#;
    // A catalogue answering an area with CRS84 named, and without, as given: its address, and
    // whether each request named it.
    let serve = |named: String, unnamed: String| {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/csw", listener.local_addr().unwrap());
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = asked.clone();
        std::thread::Builder::new()
            .spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut s) = stream else { continue };
                    let is_named = read_request(&mut s).contains("CRS84");
                    log.lock().unwrap().push(is_named);
                    let body = if is_named { &named } else { &unnamed };
                    let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                }
            })
            .unwrap();
        (url, asked)
    };
    let refused = |words: &str| REFUSED.replace("WORDS", words);
    let mut s = new_session(Project::default());
    let area = json!([-43, -21, -42, -20]);

    // Read with CRS84: nothing said, asked once.
    let (url, asked) = serve(PAGE.into(), refused("never asked"));
    let v = s.run("catalog.search", &json!({"url": url, "query": "solos", "bbox": area})).unwrap();
    assert_eq!((v["matched"].as_u64(), v["bboxCrs"].as_str(), v.get("notes")), (Some(443), Some("CRS84"), None), "{v}");
    assert_eq!(asked.lock().unwrap().clone(), [true]);

    // Refused, then read without it: said, and its next page is asked for without it at once.
    let (url, asked) = serve(refused("CRS84?"), PAGE.into());
    let v = s.run("catalog.search", &json!({"url": url, "query": "solos", "bbox": area})).unwrap();
    assert_eq!((v["matched"].as_u64(), v["bboxCrs"].as_str()), (Some(443), Some("none")), "{v}");
    assert_eq!(v["notes"], json!([rustgis_engine::cmd::service::AREA_UNNAMED]));
    assert!(v["request"].as_str().is_some_and(|r| r.contains("ows:BoundingBox") && !r.contains("CRS84")), "{v}");
    let next = s.run("catalog.search", &json!({"url": url, "query": "solos", "bbox": area, "start": 21, "bboxCrs": "none"})).unwrap();
    assert_eq!((next["bboxCrs"].as_str(), next.get("notes")), (Some("none"), None), "{next}");
    // Named as told, it isn't asked again; nor are words alone.
    let e = s.run("catalog.search", &json!({"url": url, "bbox": area, "bboxCrs": "CRS84"})).unwrap_err();
    assert!(e.ends_with("the catalogue answered with an error: CRS84?"), "{e}");
    let v = s.run("catalog.search", &json!({"url": url, "query": "solos"})).unwrap();
    assert!(v.get("bboxCrs").is_none() && v.get("notes").is_none(), "{v}");
    assert_eq!(asked.lock().unwrap().clone(), [true, false, false, true, false]);
    assert!(s.run("catalog.search", &json!({"url": url, "bbox": area, "bboxCrs": "EPSG:4326"})).unwrap_err().contains("bboxCrs"));

    // Refused both ways: the catalogue's words, the second's when they differ.
    let (url, asked) = serve(refused("no areas"), refused("no areas"));
    let e = s.run("catalog.search", &json!({"url": url, "bbox": area})).unwrap_err();
    assert!(e.ends_with("the catalogue answered with an error: no areas"), "{e}");
    assert_eq!(asked.lock().unwrap().clone(), [true, false]);
    let (url, _) = serve(refused("no such system"), refused("no areas"));
    let e = s.run("catalog.search", &json!({"url": url, "bbox": area})).unwrap_err();
    assert!(e.ends_with("error: no such system (asked again without the area's coordinate system: no areas)"), "{e}");
    // The note says what happened, not why: an exception may be about something else.
    let (url, _) = serve(refused("the server is busy"), PAGE.into());
    let v = s.run("catalog.search", &json!({"url": url, "bbox": area})).unwrap();
    let note = v["notes"][0].as_str().unwrap_or_default();
    assert!(note.contains("answered with an exception when") && !note.contains("refused"), "{note}");
    // What isn't a catalogue's answer is no refusal.
    let (url, asked) = serve("<html/>".into(), PAGE.into());
    assert!(s.run("catalog.search", &json!({"url": url, "bbox": area})).is_err());
    assert_eq!(asked.lock().unwrap().clone(), [true]);

    // Words the catalogue isn't asked for are counted.
    let p = json!({"url": "https://cat.example.org/csw", "query": format!("a\u{7}b{}", "c".repeat(250)), "text": PAGE});
    let v = s.run("catalog.search", &p).unwrap();
    let said: Vec<&str> = v["notes"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    assert_eq!(said, ["control characters left out of the words searched for: 1", "the words are cut to 200 characters; left out: 52"]);
}

/// A STAC search asks its server on its own thread (#6339): landing asks nothing, and gives the
/// answer, footprints and notices of a search made at once. Cancel at any look lands nothing, and why
/// a search can't be asked is said whatever changes while it waits.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_stac_search_is_read_on_its_thread_and_asks_nothing_as_it_lands() {
    use rustgis_analysis::control::Control;
    use rustgis_engine::cmd::reads::{read_ahead, read_land};
    let said = |s: &Session| s.notices.iter().map(|n| n.text.clone()).collect::<Vec<_>>();
    let shapes = json!({"type": "GeometryCollection", "geometries": [
        {"type": "LineString", "coordinates": [[7.1, 46.1], [7.5, 46.5]]}, {"type": "Point", "coordinates": [7.8, 46.8]}]});
    // The API: one request by the search made at once and one by the thread, and then nothing listens.
    // The catalog: five documents each.
    for (path, p, requests, notes) in [
        ("v1", json!({"intersects": shapes, "buffer": 100, "bbox": [0, 0, 1, 1], "limit": 900}), 1, 4),
        ("v1", json!({"bbox": [7, 46, 8, 47], "buffer": 5}), 1, 1),
        ("c/catalog.json", json!({"collections": "s2", "properties": true}), 5, 0),
    ] {
        let mut q = p.clone();
        q["url"] = json!(format!("{}/{path}", stac_catalog(2 * requests)));
        let (mut here, mut s) = (new_session(Project::default()), new_session(Project::default()));
        let answer = here.run("stac.search", &q).unwrap();
        assert!(answer["count"].as_u64().is_some_and(|n| n > 0) && answer["layer"].is_number(), "{answer}");
        let read = read_ahead(&mut s, "stac.search", &q).unwrap();
        assert!(read.reads(), "{p}");
        let read = read.run(&Control::new()).unwrap();
        assert!(s.map().layers.is_empty() && s.notices.is_empty(), "nothing is said or added before it lands");
        assert_eq!(read_land(&mut s, read).unwrap(), answer);
        assert_eq!(said(&s), said(&here));
        assert_eq!(said(&s).len(), notes, "{p}: {:?}", said(&s));
        assert_eq!(s.map().layers.len(), 1);
    }

    // Cancel at each look: between the documents of a catalog too.
    let q = json!({"url": format!("{}/c/catalog.json", stac_catalog(1_000))});
    let mut s = new_session(Project::default());
    let mut looks = 0;
    while read_ahead(&mut s, "stac.search", &q).unwrap().run(&Control::cancelled_at_look(looks + 1)).is_err() {
        looks += 1;
        assert!(looks < 1_000, "it never finishes");
    }
    assert!(looks >= 6, "{looks}");
    assert!(s.map().layers.is_empty());

    // Nothing selected as it was asked is the answer, whatever is selected by the time it lands.
    let mut points = rustgis_data::Dataset::new("pts", rustgis_data::GeometryType::Point, vec![]);
    points.push(Some(rustgis_data::Geometry::Point(rustgis_data::Coord::new(7.5, 46.5))), vec![]);
    let id = s.map_mut().add_dataset(points);
    let q = json!({"url": format!("{}/v1", stac_catalog(10)), "intersects": "selection", "layer": id});
    let read = read_ahead(&mut s, "stac.search", &q).unwrap();
    assert!(!read.reads());
    s.map_mut().layer_mut(id).unwrap().selection = vec![0];
    let read = read.run(&Control::new()).unwrap();
    assert!(read_land(&mut s, read).unwrap_err().contains("select the features"));
}

/// A STAC search read on its thread says a true/false value it can't read once, as one made at once does.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_stac_search_read_on_its_thread_says_the_flags_it_could_not_read() {
    use rustgis_engine::cmd::reads::{read_ahead, read_land};
    let q = json!({"url": format!("{}/v1", stac_catalog(4)), "properties": "ture", "anonymous": "maybe", "view": "perhaps", "footprints": "nah"});
    let said = |s: &Session| s.notices.iter().map(|n| n.text.clone()).filter(|n| n.contains("true or false")).collect::<Vec<_>>();
    let (mut here, mut s) = (new_session(Project::default()), new_session(Project::default()));
    here.run("stac.search", &q).unwrap();
    let read = read_ahead(&mut s, "stac.search", &q).unwrap().run(&rustgis_analysis::control::Control::new()).unwrap();
    read_land(&mut s, read).unwrap();
    let (here, ahead) = (said(&here), said(&s));
    assert_eq!((here.len(), ahead.len()), (1, 1), "{here:?} {ahead:?}");
    for flag in ["properties", "anonymous", "view", "footprints"] {
        assert_eq!((here[0].matches(flag).count(), ahead[0].matches(flag).count()), (1, 1), "{flag}: {here:?} {ahead:?}");
    }
    // Values that can be read say nothing.
    let q = json!({"url": q["url"], "properties": "yes", "footprints": false});
    let mut s = new_session(Project::default());
    let read = read_ahead(&mut s, "stac.search", &q).unwrap().run(&rustgis_analysis::control::Control::new()).unwrap();
    read_land(&mut s, read).unwrap();
    assert!(s.notices.is_empty(), "{:?}", s.notices);
}
