//! A Shapefile added by its `.shp` address whose `.shp` was moved (#4586): its parts are asked
//! for beside the `.shp` where it answered, not in the folder the address named.
use super::*;

/// A point Shapefile's files, its one point named `nome`.
fn shapefile(nome: &str) -> Vec<(&'static str, Vec<u8>)> {
    let geojson = format!(
        r#"{{"type":"FeatureCollection","features":[{{"type":"Feature","properties":{{"nome":"{nome}"}},"geometry":{{"type":"Point","coordinates":[-43,-20]}}}}]}}"#
    );
    let (ds, _) = rustgis_data::io::read_geojson(&geojson, "roads").unwrap();
    rustgis_data::io::shapefile_parts_in(&ds, rustgis_data::raster::Crs::from_epsg(4326).unwrap()).unwrap().0
}

/// `files`' parts served under `folder` as `roads.<ext>`, those of `only` (all when empty).
fn served(folder: &str, files: &[(&'static str, Vec<u8>)], only: &[&str]) -> Vec<(String, Vec<u8>)> {
    files.iter().filter(|(e, _)| only.is_empty() || only.contains(e)).map(|(e, b)| (format!("{folder}/roads.{e}"), b.clone())).collect()
}

/// The `nome` of a layer's first feature.
fn nome(s: &Session, layer: &str) -> String {
    let l = s.map().layer_by_name(layer).unwrap();
    let field = l.dataset.fields.iter().position(|f| f.name == "nome").unwrap();
    l.dataset.value(0, field).to_string()
}

/// Moved with a redirect left at the old address: added by the old address, the layer reads the
/// moved folder's `.dbf`, `.shx`, `.prj` and `.cpg`, whether the old folder holds nothing (it used
/// to fail with a 404 for the `.dbf`) or an older copy of them (it used to read the old attributes
/// under the new geometry, without a word). The command and the app's download go the same way.
#[test]
fn a_moved_shp_has_its_parts_beside_where_it_answered() {
    let new = shapefile("novo");
    let old = shapefile("antigo");
    let mut files = served("/new", &new, &[]);
    files.extend(served("/stale", &old, &["dbf", "shx", "prj", "cpg"]));
    // Moved with its query kept: the parts carry it.
    files.extend(new.iter().map(|(e, b)| (format!("/newq/roads.{e}?token=1"), b.clone())));
    let (base, asked) = super::grads_url::serve_moved(
        files,
        vec![
            ("/old/roads.shp".into(), "/new/roads.shp".into()),
            ("/stale/roads.shp".into(), "/new/roads.shp".into()),
            ("/oldq/roads.shp?token=1".into(), "/newq/roads.shp?token=1".into()),
        ],
    );
    let mut s = Session::new(Project::default());
    for (folder, name) in [("/old", "Vazia"), ("/stale", "Antiga")] {
        let r = s.run("layer.addUrl", &json!({"url": format!("{base}{folder}/roads.shp"), "name": name})).unwrap();
        assert_eq!(r["features"], 1, "{folder}: {r}");
        assert_eq!(nome(&s, name), "novo", "{folder}");
    }
    let r = s.run("layer.addUrl", &json!({"url": format!("{base}/oldq/roads.shp?token=1"), "name": "Com token"})).unwrap();
    assert_eq!(r["features"], 1, "{r}");
    assert_eq!(nome(&s, "Com token"), "novo");
    let parts_asked = |s: &str| asked.lock().unwrap().iter().any(|p| p.starts_with(s) && !p.contains(".shp"));
    assert!(!parts_asked("/old/") && !parts_asked("/stale/") && !parts_asked("/oldq/"), "{:?}", asked.lock().unwrap());
    assert!(asked.lock().unwrap().iter().any(|p| p == "/newq/roads.dbf?token=1"), "{:?}", asked.lock().unwrap());
    for ext in ["dbf", "shx", "prj", "cpg"] {
        let at = format!("/new/roads.{ext}");
        // Counted first, so the log's lock is let go before a failure prints the log.
        let times = asked.lock().unwrap().iter().filter(|p| **p == at).count();
        assert_eq!(times, 2, "{ext}: {:?}", asked.lock().unwrap());
    }

    // The app's download of the old address lands the moved folder's parts, added as the command adds them.
    asked.lock().unwrap().clear();
    let url = format!("{base}/stale/roads.shp");
    let zip = app_download(&url).unwrap();
    let id = s.download_started();
    assert!(s.download_landed(id, zip));
    s.run("layer.addDownload", &json!({"id": id, "url": url, "name": "Pela janela"})).unwrap();
    assert_eq!(nome(&s, "Pela janela"), "novo");
    assert!(!parts_asked("/stale/"), "{:?}", asked.lock().unwrap());
}

/// Fetches `url` as the app's download does, waiting for it to land or fail.
fn app_download(url: &str) -> Result<Vec<u8>, String> {
    let (tx, rx) = std::sync::mpsc::channel();
    crate::cmd::layer::download_data(url, 1 << 20, Box::new(move |r| drop(tx.send(r))));
    rx.recv_timeout(std::time::Duration::from_secs(30)).expect("the download ended")
}

/// A server that answers each file's address with a redirect of its own (a download service's
/// address for that one file, or a signature for it, as storages and Git LFS answer): the parts
/// are asked for beside the address given, where each is redirected, as before, by the command
/// and by the app's download. Each signed address answers for its own file only, so parts asked
/// with the `.shp`'s signature would fail the add.
#[test]
fn a_shp_redirected_file_by_file_has_its_parts_where_the_server_sends_them() {
    let parts = shapefile("dado");
    let mut files = Vec::new();
    let mut moved = Vec::new();
    for (i, (ext, bytes)) in parts.iter().enumerate() {
        // Opaque addresses, one per file.
        files.push((format!("/blob/{i}?sig={i}"), bytes.clone()));
        moved.push((format!("/release/roads.{ext}"), format!("/blob/{i}?sig={i}")));
        // Signed addresses that still name each file.
        files.push((format!("/bucket/media/roads.{ext}?sig={i}"), bytes.clone()));
        moved.push((format!("/media/roads.{ext}"), format!("/bucket/media/roads.{ext}?sig={i}")));
    }
    let (base, asked) = super::grads_url::serve_moved(files, moved);
    let mut s = Session::new(Project::default());
    for (folder, name) in [("/release", "Release"), ("/media", "Media")] {
        let url = format!("{base}{folder}/roads.shp");
        let mark = s.notice_mark();
        s.run("layer.addUrl", &json!({"url": url, "name": name})).unwrap();
        assert_eq!(nome(&s, name), "dado", "{folder}");
        assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("optional files")), "{folder}: {:?}", s.notices_since(mark));
        let zip = app_download(&url).unwrap();
        assert!(rustgis_data::io::shapefile_zip_lacks(&zip).is_empty(), "{folder}");
        for ext in ["dbf", "shx", "prj", "cpg"] {
            let at = format!("{folder}/roads.{ext}");
            let times = asked.lock().unwrap().iter().filter(|p| **p == at).count();
            assert_eq!(times, 2, "{at}: {:?}", asked.lock().unwrap());
        }
    }
}

/// Which redirects the parts follow: one on the same server (`http` to `https` included), within
/// the reach the `.shp` answered from, and checked against it (a request restricted to public
/// addresses refuses parts on this computer). A redirect to another server (Git LFS's storage,
/// which doesn't serve the files kept in the repository), a changed query and an `s3://` address
/// keep the parts beside the address given, as before.
#[test]
fn the_parts_follow_a_redirect_on_the_same_server_only() {
    use crate::cmd::layer::shapefile_parts_after;
    use crate::render::rustgis_tiles::address::{Origin, Reach};
    let dbf = |given: &str, here: &str| shapefile_parts_after(given, &Origin::named(here), false).unwrap().parts[0].1.clone();
    let given = "https://data.example.org/old/roads.shp";
    assert_eq!(dbf(given, "https://data.example.org/new/roads.shp"), "https://data.example.org/new/roads.dbf");
    assert_eq!(
        dbf("http://data.example.org/old/roads.shp", "https://data.example.org/new/roads.shp"),
        "https://data.example.org/new/roads.dbf"
    );
    // The server compared as an origin is: its case and a default port don't make it another.
    assert_eq!(
        dbf("HTTP://Data.Example.org:80/old/roads.shp", "https://data.example.org:443/new/roads.shp"),
        "https://data.example.org:443/new/roads.dbf"
    );
    assert_eq!(dbf(given, "https://cdn.example.net/new/roads.shp"), "https://data.example.org/old/roads.dbf");
    assert_eq!(
        dbf("https://github.com/o/r/raw/main/roads.shp", "https://media.githubusercontent.com/media/o/r/main/roads.shp"),
        "https://github.com/o/r/raw/main/roads.dbf"
    );
    assert_eq!(dbf(given, "https://data.example.org/new/roads.shp?sig=1"), "https://data.example.org/old/roads.dbf");
    assert_eq!(dbf("s3://dados-abertos/x.shp", "https://dados-abertos.s3.amazonaws.com/x.shp"), "s3://dados-abertos/x.dbf");

    let local = "http://127.0.0.1:8765/old/roads.shp";
    let moved = shapefile_parts_after(local, &Origin::named("http://127.0.0.1:8765/new/roads.shp"), false).unwrap();
    assert_eq!((moved.parts[0].1.as_str(), moved.reach), ("http://127.0.0.1:8765/new/roads.dbf", Reach::Local));
    let public = shapefile_parts_after(given, &Origin::named("https://data.example.org/new/roads.shp"), false).unwrap();
    assert_eq!(public.reach, Reach::Public);
    // Not redirected: as far as the request may, as before.
    assert_eq!(shapefile_parts_after(given, &Origin::named(given), false).unwrap().reach, Reach::Local);
    let e = shapefile_parts_after(local, &Origin::named("http://127.0.0.1:8765/new/roads.shp"), true).err().unwrap();
    assert!(e.contains("127.0.0.1:8765/new/roads.dbf"), "{e}");
}
