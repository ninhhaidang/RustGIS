//! A GrADS descriptor (`.ctl`) added by its address, with the data file it names beside it (#3888).
use super::*;

/// INPE's Hidroestimador descriptor on a 4 × 3 grid, its data file stored north first.
const RAIN: &str = "DSET ^S1.bin\nOPTIONS yrev\nUNDEF 0\nXDEF 4 LINEAR 278.00 0.5\nYDEF 3 LINEAR -44.95 0.25\n\
    ZDEF 01 LEVELS 1\nTDEF 31 LINEAR 23:59Z06Dec2026 1dy\nVARS 1\nrr 0 -1,40,2,1 Instantaneous rainfall(x10)\nENDVARS\n";

fn cells() -> Vec<u8> {
    let cells: [u16; 12] = [0, 603, 0, 1, 2, 0, 0, 9, 0, 0, 7, 0];
    cells.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn read_as(undef: bool) -> crate::cmd::raster::GradsRead {
    crate::cmd::raster::GradsRead { undef, ..Default::default() }
}

fn said(s: &Session, mark: u64, text: &str) -> usize {
    s.notices_since(mark).iter().filter(|n| n.text.contains(text)).count()
}

/// The descriptor, then its data file beside it (the query kept), read as by path; the grid is
/// kept in the project as a GeoTIFF, which reopens without the server.
#[test]
fn a_grads_descriptor_is_added_by_address_and_reopens() {
    let (base, asked) = serve_files(vec![("/r/S1.ctl?token=1".into(), RAIN.as_bytes().to_vec()), ("/r/S1.bin?token=1".into(), cells())]);
    let mut s = Session::new(Project::default());
    let mark = s.notice_mark();
    let result = s
        .run("layer.addUrl", &json!({"url": format!("{base}/r/S1.ctl?token=1"), "layer": "rr", "crs": "EPSG:3857", "scaled": true}))
        .unwrap();
    let layer = s.map().layer(result["layer"].as_u64().unwrap() as u32).unwrap();
    let r = layer.raster.as_ref().unwrap().preview_ok("test fixture").unwrap();
    assert_eq!((r.width, r.height, r.value(0, 1, 0)), (4, 3, Some(603.0)));
    let e = r.extent();
    assert!((e.min_x - -82.25).abs() < 1e-9 && (e.max_x - -80.25).abs() < 1e-9, "{e:?}");
    assert_eq!(*asked.lock().unwrap(), ["/r/S1.ctl?token=1", "/r/S1.bin?token=1"]);
    let notices = s.notices_since(mark);
    assert_eq!(said(&s, mark, "7 of its 12 cells are UNDEF (0), read as no data"), 1, "{notices:?}");
    assert_eq!(said(&s, mark, "TDEF gives 31 times, but the data file holds 1 time"), 1, "{notices:?}");
    assert_eq!(said(&s, mark, "doesn't say its coordinate system, so its grid is read as WGS 84 longitude/latitude"), 1, "{notices:?}");
    assert_eq!(
        said(
            &s,
            mark,
            "the grid read is kept in the project as a GeoTIFF; the .ctl and its data file aren't kept, so they aren't fetched again"
        ),
        1,
        "{notices:?}"
    );
    // What is given for a descriptor by path is ignored by address too, and said.
    assert_eq!(
        said(
            &s,
            mark,
            "the \"layer\" and \"crs\" given are ignored: a GrADS descriptor's grid is chosen with \"variable\" and \"index\", and a GrADS grid is read as WGS 84 longitude/latitude"
        ),
        1,
        "{notices:?}"
    );
    assert_eq!(said(&s, mark, crate::cmd::raster::GRADS_SCALED_IGNORED), 1, "{notices:?}");
    assert!(!notices.iter().any(|n| n.text.contains("token=1")), "{notices:?}");

    // Saved and opened again, it is read from the project's copy: nothing more is asked of the server.
    let saved = serde_json::to_string(&s.project).unwrap();
    let mut t = Session::new(Project::default());
    t.run("project.openText", &json!({"text": saved})).unwrap();
    let again = t.map().layer_by_name("S1").and_then(|l| l.raster.as_ref()).and_then(|r| r.preview_ok("test fixture")).unwrap();
    assert_eq!((again.value(0, 2, 2), again.nodata), (Some(7.0), Some(0.0)));
    assert_eq!(asked.lock().unwrap().len(), 2);
}

/// An address that can't be read is refused with the reason and the address of what failed, asking
/// for no more than it needs, and a grid too large is refused before its data file is asked for.
#[test]
fn a_grads_address_that_cannot_be_read_is_refused_saying_why() {
    let huge = RAIN
        .replace("XDEF 4 LINEAR 278.00 0.5", "XDEF 1048576 LINEAR 0 0.0001")
        .replace("YDEF 3 LINEAR -44.95 0.25", "YDEF 1048576 LINEAR -50 0.00001");
    let (base, asked) = serve_files(vec![
        ("/h/S1.ctl?token=1".into(), b"<html>no such file</html>".to_vec()),
        ("/n/S1.ctl?token=1".into(), RAIN.as_bytes().to_vec()),
        ("/big/S1.ctl?token=1".into(), huge.into_bytes()),
        ("/big/S1.bin?token=1".into(), cells()),
        ("/odd/S1.ctl?token=1".into(), RAIN.replace("^S1.bin", "^S1?x=1.bin").into_bytes()),
        ("/short/S1.ctl?token=1".into(), RAIN.as_bytes().to_vec()),
        ("/short/S1.bin?token=1".into(), vec![1, 2, 3]),
        ("/long/S1.ctl?token=1".into(), format!("{RAIN}{}", "*".repeat(1 << 20)).into_bytes()),
        ("/long/S1.bin?token=1".into(), cells()),
    ]);
    let mut s = Session::new(Project::default());
    let mut refused = |path: &str| s.run("layer.addUrl", &json!({"url": format!("{base}{path}?token=1")})).unwrap_err().to_string();
    let e = refused("/h/S1.ctl");
    assert!(e.contains("a web page answered, not a .ctl"), "{e}");
    // The data file isn't there: its own address is named, and the descriptor's key is not.
    let e = refused("/n/S1.ctl");
    assert!(e.contains("its data file S1.bin couldn't be fetched") && e.contains("/n/S1.bin") && e.contains("404"), "{e}");
    assert!(!e.contains("token=1"), "{e}");
    let e = refused("/big/S1.ctl");
    assert!(e.contains("the grid is 1048576 × 1048576 cells, more than the"), "{e}");
    let e = refused("/odd/S1.ctl");
    assert!(e.contains("its data file name S1?x=1.bin can't be fetched by address"), "{e}");
    let e = refused("/short/S1.ctl");
    assert!(e.contains("its data file is 3 bytes, fewer than the"), "{e}");
    // A descriptor past the 1 MiB read is refused as it comes, and its data file is never asked for.
    let e = refused("/long/S1.ctl");
    assert!(e.contains("larger than 1048576 bytes"), "{e}");
    assert_eq!(
        *asked.lock().unwrap(),
        [
            "/h/S1.ctl?token=1",
            "/n/S1.ctl?token=1",
            "/n/S1.bin?token=1",
            "/big/S1.ctl?token=1",
            "/odd/S1.ctl?token=1",
            "/short/S1.ctl?token=1",
            "/short/S1.bin?token=1",
            "/long/S1.ctl?token=1"
        ]
    );
    assert!(s.map().layers.is_empty());
}

/// A data file whose server stopped answering after the descriptor leads with the network code,
/// before the data file's address and what was being fetched (#4972).
#[test]
fn a_grads_data_file_that_cannot_be_reached_leads_with_the_network_code() {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    // The descriptor is answered once; the port closes before the answer is sent, so the data
    // file's request finds nobody listening.
    // Waits a bounded time for the descriptor's request, so a run that never asks fails, not hangs.
    listener.set_nonblocking(true).unwrap();
    let served = std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let mut stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: polls for the descriptor's request until the deadline
                }
                Err(e) => panic!("the descriptor was never asked for: {e}"),
            }
        };
        stream.set_nonblocking(false).unwrap();
        drop(listener);
        let mut buf = [0u8; 4096];
        let _ = stream.read(&mut buf);
        let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{RAIN}", RAIN.len());
    });
    let mut s = Session::new(Project::default());
    let e = s.run("layer.addUrl", &json!({"url": format!("{base}/r/S1.ctl")})).unwrap_err();
    served.join().unwrap();
    assert!(e.starts_with("[error.network-unreachable] "), "{e}");
    let said = format!("{base}/r/S1.bin: GrADS descriptor: its data file S1.bin couldn't be fetched: io: ");
    assert!(e.contains(&said) && e.matches("[error.").count() == 1, "{e}");
    assert!(s.map().layers.is_empty());
}

/// A grid with nothing to say but its place says only that: the assumed system and where it is kept.
#[test]
fn a_clean_grads_address_says_only_what_it_assumed_and_keeps() {
    let ctl = "DSET ^F.bin\nOPTIONS big_endian\nUNDEF -9999\nXDEF 2 LINEAR 10 1\nYDEF 2 LINEAR 40 1\nZDEF 1 LINEAR 1 1\nTDEF 1 LINEAR 00Z01Jan2026 1dy\n\
        VARS 1\nt 0 99 temperature\nENDVARS\n";
    let data: Vec<u8> = [1.0f32, 2.0, 3.0, 4.0].iter().flat_map(|v| v.to_be_bytes()).collect();
    let (base, _) = serve_files(vec![("/f/F.ctl".into(), ctl.as_bytes().to_vec()), ("/f/F.bin".into(), data)]);
    let mut s = Session::new(Project::default());
    let mark = s.notice_mark();
    let r = s.run("layer.addUrl", &json!({"url": format!("{base}/f/F.ctl")})).unwrap();
    let layer = s.map().layer(r["layer"].as_u64().unwrap() as u32).unwrap();
    let grid = layer.raster.as_ref().unwrap().preview_ok("test fixture").unwrap();
    // The file stores south first: the raster's first row is the northern one.
    assert_eq!((grid.value(0, 0, 0), grid.value(0, 1, 1)), (Some(3.0), Some(2.0)));
    let notices = s.notices_since(mark);
    for text in ["UNDEF", "TDEF", "only t's first level", "is ignored"] {
        assert_eq!(said(&s, mark, text), 0, "{text}: {notices:?}");
    }
    assert_eq!(said(&s, mark, "read as WGS 84 longitude/latitude"), 1, "{notices:?}");
    assert_eq!(said(&s, mark, "kept in the project as a GeoTIFF"), 1, "{notices:?}");
}

/// The app's download brings the two files as one, which is added as the download lands (read
/// off the frame as it lands, or when it is added), within the budget the two share.
#[test]
fn the_apps_download_of_a_grads_address_is_added_from_its_bytes() {
    let (base, _) = serve_files(vec![
        ("/r/S1.ctl".into(), RAIN.as_bytes().to_vec()),
        ("/r/S1.bin".into(), cells()),
        ("/l/S1.ctl".into(), format!("{RAIN}{}", "*".repeat(1 << 20)).into_bytes()),
    ]);
    let fetch = |url: String, max: usize| {
        let (tx, rx) = std::sync::mpsc::channel();
        crate::cmd::layer::download_data(&url, max, Box::new(move |r| drop(tx.send(r))));
        rx.recv_timeout(std::time::Duration::from_secs(30)).expect("the download landed")
    };
    let url = format!("{base}/r/S1.ctl");
    let pack = fetch(url.clone(), 1 << 20).unwrap();
    assert!(rustgis_data::raster::grads::is_pack(&pack));
    // The data file is what the descriptor and the pair's framing leave of the budget: 4 bytes
    // are fewer than its 24, which it is known to need before it is asked for.
    let tight = fetch(url.clone(), RAIN.len() + 20).unwrap_err();
    assert!(tight.contains("its data file S1.bin is at least 24 bytes, more than the download limit leaves"), "{tight}");
    let gone = fetch(format!("{base}/x/S1.ctl"), 1 << 20).unwrap_err();
    assert!(gone.contains("/x/S1.ctl") && gone.contains("404"), "{gone}");
    let long = fetch(format!("{base}/l/S1.ctl"), 1 << 30).unwrap_err();
    assert!(long.contains("larger than 1048576 bytes"), "{long}");

    // Added as the app adds a download: `layer.addDownload` with the bytes landed.
    let check = |s: &Session, r: &Value| {
        let grid = s
            .map()
            .layer(r["layer"].as_u64().unwrap() as u32)
            .unwrap()
            .raster
            .as_ref()
            .unwrap()
            .preview_ok("test fixture")
            .unwrap()
            .clone();
        assert_eq!((grid.width, grid.height, grid.value(0, 1, 0)), (4, 3, Some(603.0)));
    };
    let mut s = Session::new(Project::default());
    let id = s.download_started();
    assert!(s.download_landed(id, pack.clone()));
    let r = s.run("layer.addDownload", &json!({"id": id, "url": url})).unwrap();
    check(&s, &r);
    // The desktop reads it off the frame as it lands, and adds that read with the bytes.
    let p = json!({});
    let (name, ..) = crate::cmd::raster::download_page(&url, &p, &pack).expect("a pair is read off the frame");
    assert_eq!(name, "S1.ctl");
    let page =
        crate::cmd::raster::read_download_shared_page(&name, std::sync::Arc::new(pack.clone()), None, true, false, None, &read_as(true))
            .unwrap();
    // The GeoTIFF the project keeps is written there too, so the frame only adds it.
    assert!(matches!(page, crate::cmd::raster::DownloadRead::Written(..)));
    let id = s.download_started();
    assert!(s.download_landed_page(id, pack.clone(), name, &p, page));
    let r = s.run("layer.addDownload", &json!({"id": id, "url": url})).unwrap();
    check(&s, &r);
    // Bytes that end as such a pair are one only for a `.ctl` address: another address's aren't read off the frame as one.
    let crafted = rustgis_data::raster::grads::pack(cells(), RAIN.as_bytes()).unwrap();
    assert!(crate::cmd::raster::download_page("https://x.org/data.bin", &p, &crafted).is_none());
}

/// The held pair is built by the download of an address, never read from an upload: crafted bytes
/// that end as one are refused as a descriptor alone.
#[test]
fn an_upload_that_ends_as_a_held_pair_is_still_refused() {
    use base64::Engine;
    let crafted = rustgis_data::raster::grads::pack(cells(), RAIN.as_bytes()).unwrap();
    let data = base64::engine::general_purpose::STANDARD.encode(&crafted);
    let mut s = Session::new(Project::default());
    let e = s.run("layer.addDataBytes", &json!({"fileName": "S1.ctl", "data": data})).unwrap_err().to_string();
    assert!(e.contains(rustgis_data::raster::grads::NEEDS_ITS_DATA), "{e}");
    assert!(s.map().layers.is_empty());
}

/// A request restricted to public addresses (a web document's) asks a local server nothing:
/// not its descriptor, so not the data file it would name.
#[test]
fn a_public_restricted_grads_address_asks_the_server_nothing() {
    use crate::render::rustgis_tiles::cache;
    let (base, asked) = serve_files(vec![("/p/S1.ctl".into(), RAIN.as_bytes().to_vec()), ("/p/S1.bin".into(), cells())]);
    let url = format!("{base}/p/S1.ctl");
    cache::restrict_to_public(&url);
    let mut s = Session::new(Project::default());
    // Asked by a web document: public addresses only, which this isn't.
    let e = s.run("layer.addUrl", &json!({"url": url, "fromDocument": true})).unwrap_err().to_string();
    assert!(!e.contains("S1.bin"), "{e}");
    let (tx, rx) = std::sync::mpsc::channel();
    crate::cmd::layer::download_data_from(&url, true, 1 << 20, Box::new(move |r| drop(tx.send(r))));
    let e = rx.recv_timeout(std::time::Duration::from_secs(30)).expect("the download ended").unwrap_err();
    assert!(!e.is_empty());
    assert!(asked.lock().unwrap().is_empty(), "{:?}", asked.lock().unwrap());
    assert!(s.map().layers.is_empty());
}

/// What else the file holds is said by address as by path, and not said when it holds nothing more.
#[test]
fn a_grads_address_says_the_variables_and_times_it_leaves_out() {
    let ctl = "DSET ^M.bin\nUNDEF -9999\nXDEF 2 LINEAR 10 1\nYDEF 2 LINEAR 40 1\nZDEF 1 LINEAR 1 1\nTDEF 2 LINEAR 00Z01Jan2026 1dy\nVARS 2\n\
        t 0 99 temperature\nu 0 99 wind\nENDVARS\n";
    let data: Vec<u8> = (1..=16u32).flat_map(|v| (v as f32).to_le_bytes()).collect();
    let (base, _) = serve_files(vec![("/m/M.ctl".into(), ctl.as_bytes().to_vec()), ("/m/M.bin".into(), data)]);
    let mut s = Session::new(Project::default());
    let mark = s.notice_mark();
    let r = s.run("layer.addUrl", &json!({"url": format!("{base}/m/M.ctl")})).unwrap();
    // The first variable at the first time: its south row first in the file, so north first here.
    let layer = s.map().layer(r["layer"].as_u64().unwrap() as u32).unwrap();
    let grid = layer.raster.as_ref().unwrap().preview_ok("test fixture").unwrap();
    assert_eq!((grid.value(0, 0, 0), grid.value(0, 1, 1)), (Some(3.0), Some(2.0)));
    let notices = s.notices_since(mark);
    assert_eq!(
        said(&s, mark, "only t's first level at the first time is read: the file holds 2 variables (t, u), 2 times"),
        1,
        "{notices:?}"
    );
    assert_eq!(said(&s, mark, "TDEF gives"), 0, "{notices:?}");
}

/// Serves `files` by exact path and query, answering each path of `moved` with a 302 to its target.
pub(super) fn serve_moved(
    files: Vec<(String, Vec<u8>)>,
    moved: Vec<(String, String)>,
) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = asked.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { continue };
            let mut buf = [0u8; 4096];
            let read = s.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..read]);
            let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
            log.lock().unwrap().push(path.clone());
            if let Some((_, to)) = moved.iter().find(|(p, _)| *p == path) {
                let _ = write!(s, "HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            } else if let Some((_, body)) = files.iter().find(|(p, _)| *p == path) {
                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = s.write_all(body);
            } else {
                let _ = write!(s, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            }
        }
    });
    (base, asked)
}

/// The data file is looked for beside the descriptor that answered: after a redirect, in the
/// folder it was moved to, not the one the address named (which may hold another grid of the same name).
#[test]
fn a_moved_grads_descriptor_has_its_data_file_beside_where_it_answered() {
    let other: Vec<u8> = [9u16; 12].iter().flat_map(|v| v.to_le_bytes()).collect();
    let (base, asked) = serve_moved(
        vec![
            ("/runs/1/S1.ctl".into(), RAIN.as_bytes().to_vec()),
            ("/runs/1/S1.bin".into(), cells()),
            ("/catalog/S1.bin".into(), other),
            ("/only/S1.bin".into(), cells()),
            ("/new/S1.ctl".into(), RAIN.as_bytes().to_vec()),
            ("/new/S1.bin".into(), cells()),
        ],
        vec![("/catalog/S1.ctl".into(), "/runs/1/S1.ctl".into()), ("/old/S1.ctl".into(), "/new/S1.ctl".into())],
    );
    let grid_at = |s: &Session, r: &Value| {
        let l = s.map().layer(r["layer"].as_u64().unwrap() as u32).unwrap();
        l.raster.as_ref().unwrap().preview_ok("test fixture").unwrap().value(0, 1, 0)
    };
    for path in ["/catalog", "/old"] {
        let mut s = Session::new(Project::default());
        let r = s.run("layer.addUrl", &json!({"url": format!("{base}{path}/S1.ctl")})).unwrap();
        assert_eq!(grid_at(&s, &r), Some(603.0), "{path}");
    }
    assert!(!asked.lock().unwrap().iter().any(|p| p == "/catalog/S1.bin" || p == "/old/S1.bin"), "{:?}", asked.lock().unwrap());

    // The app's download goes the same way.
    let (tx, rx) = std::sync::mpsc::channel();
    crate::cmd::layer::download_data(&format!("{base}/catalog/S1.ctl"), 1 << 20, Box::new(move |r| drop(tx.send(r))));
    let pack = rx.recv_timeout(std::time::Duration::from_secs(30)).expect("the download landed").unwrap();
    let r = rustgis_data::raster::grads::read_pack(&pack, "S1", &Default::default(), 1 << 20).unwrap();
    assert_eq!(r.value(0, 1, 0), Some(603.0));
    assert!(!asked.lock().unwrap().iter().any(|p| p == "/catalog/S1.bin"), "{:?}", asked.lock().unwrap());
}

/// A data file that isn't there, answered by a web page with a 200, is refused, not read as a grid
/// (a 1 × 1 float grid is four bytes, which any page holds).
#[test]
fn a_web_page_in_place_of_the_data_file_is_refused() {
    let ctl = "DSET ^P.bin\nUNDEF -9999\nXDEF 1 LINEAR 10 1\nYDEF 1 LINEAR 40 1\nZDEF 1 LINEAR 1 1\nTDEF 1 LINEAR 00Z01Jan2026 1dy\n\
        VARS 1\nt 0 99 temperature\nENDVARS\n";
    let (base, _) = serve_files(vec![
        ("/p/P.ctl".into(), ctl.as_bytes().to_vec()),
        ("/p/P.bin".into(), b"<html>missing</html>".to_vec()),
        ("/q/P.ctl".into(), ctl.as_bytes().to_vec()),
        ("/q/P.bin".into(), b"  \r\n<!DOCTYPE HTML><title>x</title>".to_vec()),
        ("/b/P.ctl".into(), ctl.as_bytes().to_vec()),
        // A real grid whose first byte is `<` is not a page.
        ("/b/P.bin".into(), b"<\x00\x80\x3f".to_vec()),
    ]);
    let mut s = Session::new(Project::default());
    for path in ["/p", "/q"] {
        let e = s.run("layer.addUrl", &json!({"url": format!("{base}{path}/P.ctl")})).unwrap_err().to_string();
        assert!(e.contains("its data file P.bin couldn't be fetched: a web page answered"), "{path}: {e}");
    }
    assert!(s.map().layers.is_empty());
    let (tx, rx) = std::sync::mpsc::channel();
    crate::cmd::layer::download_data(&format!("{base}/p/P.ctl"), 1 << 20, Box::new(move |r| drop(tx.send(r))));
    let e = rx.recv_timeout(std::time::Duration::from_secs(30)).expect("the download ended").unwrap_err();
    assert!(e.contains("its data file P.bin couldn't be fetched: a web page answered"), "{e}");
    s.run("layer.addUrl", &json!({"url": format!("{base}/b/P.ctl")})).unwrap();
}

/// The held pair's 16 framing bytes count against the download's limit: a pair that fits with its
/// framing is landed, one byte less is refused, and nothing larger than the limit is handed over.
#[test]
fn the_held_pairs_framing_counts_against_the_download_limit() {
    // One and a half times of cells: the half is left past the first time, which is read.
    let mut data = cells();
    data.extend_from_slice(&[0; 12]);
    let (base, _) = serve_files(vec![("/r/S1.ctl".into(), RAIN.as_bytes().to_vec()), ("/r/S1.bin".into(), data.clone())]);
    let fetch = |max: usize| {
        let (tx, rx) = std::sync::mpsc::channel();
        crate::cmd::layer::download_data(&format!("{base}/r/S1.ctl"), max, Box::new(move |r| drop(tx.send(r))));
        rx.recv_timeout(std::time::Duration::from_secs(30)).expect("the download landed")
    };
    let exact = RAIN.len() + data.len() + rustgis_data::raster::grads::PACK_FRAMING;
    let pack = fetch(exact).unwrap();
    assert_eq!(pack.len(), exact);
    let e = fetch(exact - 1).unwrap_err();
    assert!(e.contains("its data file S1.bin couldn't be fetched") && e.contains("what the .ctl left of the download limit"), "{e}");
}

/// A data file that could never be big enough (its header and one time past what the download may
/// hold) is not asked for, and a header that overflows is refused from the descriptor alone.
#[test]
fn a_data_file_that_cannot_be_big_enough_is_not_asked_for() {
    let headed = |n: &str| RAIN.replace("OPTIONS yrev", &format!("OPTIONS yrev\nFILEHEADER {n}"));
    let (base, asked) = serve_files(vec![
        ("/h/S1.ctl".into(), headed("18446744073709551615").into_bytes()),
        ("/h/S1.bin".into(), cells()),
        ("/m/S1.ctl".into(), headed("536870912").into_bytes()),
        ("/m/S1.bin".into(), cells()),
    ]);
    let fetch = |path: &str, max: usize| {
        let (tx, rx) = std::sync::mpsc::channel();
        crate::cmd::layer::download_data(&format!("{base}{path}"), max, Box::new(move |r| drop(tx.send(r))));
        rx.recv_timeout(std::time::Duration::from_secs(30)).expect("the download ended").unwrap_err()
    };
    let mut s = Session::new(Project::default());
    let e = s.run("layer.addUrl", &json!({"url": format!("{base}/h/S1.ctl")})).unwrap_err().to_string();
    assert!(e.contains("its sizes overflow"), "{e}");
    let e = s.run("layer.addUrl", &json!({"url": format!("{base}/m/S1.ctl")})).unwrap_err().to_string();
    assert!(e.contains("its data file S1.bin is at least 536870936 bytes") && e.contains("more than the download limit leaves"), "{e}");
    let e = fetch("/h/S1.ctl", 1 << 30);
    assert!(e.contains("its sizes overflow"), "{e}");
    let e = fetch("/m/S1.ctl", 1 << 20);
    assert!(e.contains("its data file S1.bin is at least 536870936 bytes"), "{e}");
    assert!(asked.lock().unwrap().iter().all(|p| p.ends_with(".ctl")), "{:?}", asked.lock().unwrap());
}

/// `"undef": false` by address (#3888): the cells equal to UNDEF keep their value, the count says
/// they are kept, and the GeoTIFF the project keeps has no no-data value, so it reopens so with
/// nothing more to require. The app's read off the frame keeps them too, and one read without it
/// isn't taken for a download asked with it.
#[test]
fn undef_false_by_address_keeps_the_cells_in_the_grid_kept() {
    let (base, asked) = serve_files(vec![("/r/S1.ctl".into(), RAIN.as_bytes().to_vec()), ("/r/S1.bin".into(), cells())]);
    let url = format!("{base}/r/S1.ctl");
    let mut s = Session::new(Project::default());
    let mark = s.notice_mark();
    let result = s.run("layer.addUrl", &json!({"url": url, "undef": false})).unwrap();
    let r = s
        .map()
        .layer(result["layer"].as_u64().unwrap() as u32)
        .unwrap()
        .raster
        .as_ref()
        .unwrap()
        .preview_ok("test fixture")
        .cloned()
        .unwrap();
    assert_eq!((r.nodata, r.value(0, 0, 0), r.value(0, 1, 0)), (None, Some(0.0), Some(603.0)));
    assert_eq!((r.bands[0].stats.count, r.bands[0].stats.min), (12, 0.0), "the kept cells are counted");
    let notices = s.notices_since(mark);
    assert_eq!(said(&s, mark, "7 of its 12 cells are UNDEF (0), kept as values"), 1, "{notices:?}");
    assert_eq!(said(&s, mark, "read as no data"), 0, "{notices:?}");
    assert_eq!(said(&s, mark, "undef"), 0, "{notices:?}");
    let saved = serde_json::to_value(&s.project).unwrap();
    assert!(!saved["requires"].as_array().is_some_and(|r| r.contains(&json!("grads-undef-kept"))), "{saved}");
    let mut t = Session::new(Project::default());
    t.run("project.openText", &json!({"text": saved.to_string()})).unwrap();
    let again = t.map().layer_by_name("S1").and_then(|l| l.raster.as_ref()).and_then(|r| r.preview_ok("test fixture")).unwrap();
    assert_eq!((again.nodata, again.value(0, 0, 0)), (None, Some(0.0)));

    // The app's download, read off the frame as it lands.
    let pack = rustgis_data::raster::grads::pack(cells(), RAIN.as_bytes()).unwrap();
    let kept = json!({"undef": false});
    let (name, ..) = crate::cmd::raster::download_page(&url, &kept, &pack).unwrap();
    let page =
        crate::cmd::raster::read_download_shared_page(&name, std::sync::Arc::new(pack.clone()), None, true, false, None, &read_as(false))
            .unwrap();
    let crate::cmd::raster::DownloadRead::Written(r, _) = &page else { panic!("a GrADS pair is written off the frame") };
    assert_eq!((r.nodata, r.value(0, 0, 0)), (None, Some(0.0)));
    let id = s.download_started();
    assert!(s.download_landed_page(id, pack.clone(), name.clone(), &kept, page));
    let added = s.run("layer.addDownload", &json!({"id": id, "url": url, "undef": false})).unwrap();
    let r = s
        .map()
        .layer(added["layer"].as_u64().unwrap() as u32)
        .unwrap()
        .raster
        .as_ref()
        .unwrap()
        .preview_ok("test fixture")
        .cloned()
        .unwrap();
    assert_eq!((r.nodata, r.value(0, 0, 0)), (None, Some(0.0)));
    // Read off the frame without it, the read isn't taken for an add asked with it.
    let plain = json!({});
    let page =
        crate::cmd::raster::read_download_shared_page(&name, std::sync::Arc::new(pack.clone()), None, true, false, None, &read_as(true))
            .unwrap();
    let id = s.download_started();
    assert!(s.download_landed_page(id, pack.clone(), name, &plain, page));
    let added = s.run("layer.addDownload", &json!({"id": id, "url": url, "undef": false})).unwrap();
    let r = s
        .map()
        .layer(added["layer"].as_u64().unwrap() as u32)
        .unwrap()
        .raster
        .as_ref()
        .unwrap()
        .preview_ok("test fixture")
        .cloned()
        .unwrap();
    assert_eq!((r.nodata, r.value(0, 0, 0)), (None, Some(0.0)));

    // Another type is refused before anything is fetched; a download's stays to be added again.
    let before = asked.lock().unwrap().len();
    for v in [json!("maybe"), json!(0.5)] {
        let e = s.run("layer.addUrl", &json!({"url": url, "undef": v})).unwrap_err().to_string();
        assert!(e.ends_with(crate::cmd::raster::GRADS_UNDEF_TAKES), "{e}");
        let id = s.download_started();
        assert!(s.download_landed(id, pack.clone()));
        let e = s.run("layer.addDownload", &json!({"id": id, "url": url, "undef": v})).unwrap_err().to_string();
        assert!(e.ends_with(crate::cmd::raster::GRADS_UNDEF_TAKES), "{e}");
    }
    assert_eq!(asked.lock().unwrap().len(), before);
}

/// `"undef"` given for an address that isn't a GrADS descriptor's is said to be ignored, once.
#[test]
fn undef_for_another_address_is_said_ignored() {
    let grid = "ncols 2\nnrows 1\nxllcorner 0\nyllcorner 0\ncellsize 1\nNODATA_value -9999\n0 -9999\n";
    let (base, _) = serve_files(vec![("/g/grid.asc".into(), grid.as_bytes().to_vec())]);
    let mut s = Session::new(Project::default());
    let mark = s.notice_mark();
    let result = s.run("layer.addUrl", &json!({"url": format!("{base}/g/grid.asc"), "undef": false})).unwrap();
    let r = s
        .map()
        .layer(result["layer"].as_u64().unwrap() as u32)
        .unwrap()
        .raster
        .as_ref()
        .unwrap()
        .preview_ok("test fixture")
        .cloned()
        .unwrap();
    assert_eq!(r.nodata, Some(-9999.0));
    let notices = s.notices_since(mark);
    assert_eq!(notices.iter().filter(|n| n.text == crate::cmd::raster::GRADS_UNDEF_IGNORED).count(), 1, "{notices:?}");
    assert_eq!(said(&s, mark, "undef"), 1, "{notices:?}");
}

/// A raster layer's grid, by the layer an add answered.
fn grid_of(s: &Session, r: &Value) -> std::sync::Arc<rustgis_data::raster::Raster> {
    s.map().layer(r["layer"].as_u64().unwrap() as u32).unwrap().raster.as_ref().unwrap().preview_ok("test fixture").cloned().unwrap()
}

/// The same grid: its size, place, no-data value and every cell.
fn same_grid(a: &rustgis_data::raster::Raster, b: &rustgis_data::raster::Raster) {
    let bits = |r: &rustgis_data::raster::Raster| r.bands[0].data.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
    assert_eq!((a.width, a.height, a.nodata, a.transform), (b.width, b.height, b.nodata, b.transform));
    assert_eq!(bits(a), bits(b));
}

/// A data file published without its `.ctl` (INPE's daily `.bin` files), its descriptor given as
/// text (`"ctl"`): read as its own `.ctl` reads it, its `DSET` template set aside and said, and kept
/// as a GeoTIFF, which reopens without the server.
#[test]
fn a_grads_data_file_by_address_is_read_with_the_descriptor_given_and_reopens() {
    let (base, asked) =
        serve_files(vec![("/r/S1.ctl".into(), RAIN.as_bytes().to_vec()), ("/r/S1.bin".into(), cells()), ("/d/S1.bin".into(), cells())]);
    let mut s = Session::new(Project::default());
    let own = s.run("layer.addUrl", &json!({"url": format!("{base}/r/S1.ctl")})).unwrap();
    let ctl = RAIN.replace("DSET ^S1.bin\n", "DSET ^S%y4%m2%d2.bin\nOPTIONS template\n");
    let mark = s.notice_mark();
    let given = s.run("layer.addUrl", &json!({"url": format!("{base}/d/S1.bin"), "ctl": ctl, "name": "given", "undef": true})).unwrap();
    same_grid(&grid_of(&s, &given), &grid_of(&s, &own));
    assert_eq!(*asked.lock().unwrap(), ["/r/S1.ctl", "/r/S1.bin", "/d/S1.bin"]);
    let notices = s.notices_since(mark);
    let aside = "the GrADS descriptor given (\"ctl\") is read with this data file, its DSET ^S%y4%m2%d2.bin and OPTIONS template set aside";
    assert_eq!(said(&s, mark, aside), 1, "{notices:?}");
    assert_eq!(said(&s, mark, crate::cmd::raster::GRADS_GIVEN_KEPT), 1, "{notices:?}");
    assert_eq!(said(&s, mark, "7 of its 12 cells are UNDEF (0), read as no data"), 1, "{notices:?}");
    assert_eq!(said(&s, mark, "ignore"), 0, "{notices:?}");

    let saved = serde_json::to_string(&s.project).unwrap();
    let mut t = Session::new(Project::default());
    t.run("project.openText", &json!({"text": saved})).unwrap();
    let again = t.map().layer_by_name("given").and_then(|l| l.raster.as_ref()).and_then(|r| r.preview_ok("test fixture").cloned()).unwrap();
    same_grid(&again, &grid_of(&s, &own));
    assert_eq!(asked.lock().unwrap().len(), 3);
}

/// The app downloads the data file as any file and reads it with the descriptor given off the frame
/// (the desktop) or as it is added (the browser).
#[test]
fn the_apps_download_of_a_grads_data_file_is_read_with_the_descriptor_given() {
    let (base, _) = serve_files(vec![("/d/S1.bin".into(), cells())]);
    let url = format!("{base}/d/S1.bin");
    let (tx, rx) = std::sync::mpsc::channel();
    crate::cmd::layer::download_data(&url, 1 << 20, Box::new(move |r| drop(tx.send(r))));
    let bytes = rx.recv_timeout(std::time::Duration::from_secs(30)).expect("the download landed").unwrap();
    assert_eq!(bytes, cells());
    let p = json!({"url": url, "ctl": RAIN});
    let mut s = Session::new(Project::default());
    let id = s.download_started();
    assert!(s.download_landed(id, bytes.clone()));
    let plain = s.run("layer.addDownload", &json!({"id": id, "url": url, "ctl": RAIN})).unwrap();
    assert_eq!(grid_of(&s, &plain).value(0, 1, 0), Some(603.0));
    let (name, ..) = crate::cmd::raster::download_page(&url, &p, &bytes).expect("read off the frame");
    assert_eq!(name, "S1.bin");
    let page = crate::cmd::raster::read_download_given(&name, &bytes, &p).unwrap().unwrap();
    assert!(matches!(page, crate::cmd::raster::DownloadRead::Written(..)));
    let id = s.download_started();
    assert!(s.download_landed_page(id, bytes.clone(), name, &p, page));
    let drawn = s.run("layer.addDownload", &json!({"id": id, "url": url, "ctl": RAIN})).unwrap();
    same_grid(&grid_of(&s, &drawn), &grid_of(&s, &plain));
    // Without "ctl" the data file is no format RustGIS reads, as before.
    assert!(crate::cmd::raster::download_page(&url, &json!({}), &bytes).is_none());
}

/// Read options a GrADS data file read with `"ctl"` has no use for reach the read by address and
/// by the app's download, and are said ignored once, by name, instead of refused as a vector
/// area's or a window's would be. (`layer.addUrl` refuses a "format" without "bytes" first.)
#[test]
fn ctl_by_address_says_where_cell_size_and_service_options_ignored() {
    let (base, _) = serve_files(vec![("/d/S1.bin".into(), cells())]);
    let url = format!("{base}/d/S1.bin");
    let unread =
        |keys: &str| format!("S1.bin: {keys} given aren't applied: a GrADS data file is read whole with the descriptor given (\"ctl\")");
    let mut s = Session::new(Project::default());
    let mark = s.notice_mark();
    let extras = json!({"url": url, "ctl": RAIN, "where": "rr > 0", "cellSize": 2, "bounds": [0, 0, 1, 1], "coverageCrs": "EPSG:4326"});
    let r = s.run("layer.addUrl", &extras).unwrap();
    assert_eq!(grid_of(&s, &r).value(0, 1, 0), Some(603.0));
    let all = unread("\"where\", \"cellSize\", \"bounds\", \"coverageCrs\"");
    let notices = s.notices_since(mark);
    assert_eq!(notices.iter().filter(|n| n.text.ends_with(&all)).count(), 1, "{notices:?}");
    assert!(!notices.iter().any(|n| n.text.contains("ignores ")), "{notices:?}");

    let mark = s.notice_mark();
    let id = s.download_started();
    assert!(s.download_landed(id, cells()));
    let r = s
        .run("layer.addDownload", &json!({"id": id, "url": url, "ctl": RAIN, "where": "rr > 0", "cellSize": 2, "format": "grib"}))
        .unwrap();
    assert_eq!(grid_of(&s, &r).value(0, 1, 0), Some(603.0));
    let notices = s.notices_since(mark);
    assert_eq!(notices.iter().filter(|n| n.text.ends_with(&unread("\"where\", \"cellSize\", \"format\""))).count(), 1, "{notices:?}");
    assert!(!notices.iter().any(|n| n.text.contains("ignores ")), "{notices:?}");
    assert!(!notices.iter().any(|n| n.text.contains("applied to this download")), "{notices:?}");
}

/// Without `"ctl"`, the options declared on `layer.addDownload` solely for forwarded GrADS `"ctl"`
/// calls are still reported as unapplied rather than silently dropped, while clean downloads stay
/// quiet.
#[test]
fn add_download_without_ctl_says_ctl_only_options_unapplied() {
    let geojson = br#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"n":1},"geometry":{"type":"Point","coordinates":[0,0]}}]}"#;
    let url = "https://example.invalid/points.geojson";
    let mut s = Session::new(Project::default());

    let mark = s.notice_mark();
    let id = s.download_started();
    assert!(s.download_landed(id, geojson.to_vec()));
    s.run("layer.addDownload", &json!({"id": id, "url": url, "cellSize": 2, "start": "2000-01-01", "format": "grib"})).unwrap();
    let notices = s.notices_since(mark);
    let expected = format!("{url}: \"cellSize\", \"start\", \"format\" given aren't applied to this download");
    assert_eq!(notices.iter().filter(|n| n.text == expected).count(), 1, "{notices:?}");

    let mark = s.notice_mark();
    let id = s.download_started();
    assert!(s.download_landed(id, geojson.to_vec()));
    s.run("layer.addDownload", &json!({"id": id, "url": url})).unwrap();
    let notices = s.notices_since(mark);
    assert!(!notices.iter().any(|n| n.text.contains("applied to this download")), "{notices:?}");
}

/// `"ctl"` other than a descriptor's text (`null` is left out), or given where it doesn't apply, is refused before
/// anything is fetched.
#[test]
fn a_bad_ctl_is_refused_before_anything_is_fetched() {
    let (base, asked) = serve_files(vec![("/d/S1.bin".into(), cells())]);
    let bin = format!("{base}/d/S1.bin");
    let reads = "\"ctl\" reads a GrADS data file (.bin, .dat, .grd…) whole with the descriptor given";
    let long = format!("{RAIN}{}", "*".repeat(1 << 20));
    let cases = [
        (json!({"url": bin, "ctl": false}), crate::cmd::raster::GRADS_CTL_TAKES.to_string()),
        (json!({"url": bin, "ctl": 5}), crate::cmd::raster::GRADS_CTL_TAKES.to_string()),
        (json!({"url": bin, "ctl": ""}), crate::cmd::raster::GRADS_CTL_EMPTY.to_string()),
        (json!({"url": bin, "ctl": " \n\t "}), crate::cmd::raster::GRADS_CTL_EMPTY.to_string()),
        (json!({"url": bin, "ctl": long}), "\"ctl\" is more than the 1048576 bytes a GrADS descriptor is read to".to_string()),
        (
            json!({"url": format!("{base}/r/S1.ctl"), "ctl": RAIN}),
            format!("{reads}, and this names a .ctl file, which names its own data file: leave out \"ctl\""),
        ),
        (json!({"url": format!("{base}/r/S1.tif"), "ctl": RAIN}), format!("{reads}, and this names a .tif file: leave out \"ctl\"")),
        (json!({"url": format!("{base}/r/S1.duckdb"), "ctl": RAIN}), format!("{reads}, and this names a .duckdb file: leave out \"ctl\"")),
        (json!({"url": bin, "ctl": RAIN, "bbox": [0, 0, 1, 1]}), format!("{reads}: leave out \"bbox\"")),
    ];
    let mut s = Session::new(Project::default());
    for (p, want) in cases {
        // Said with the address, as layer.addUrl says its refusals.
        let url = p["url"].as_str().unwrap();
        assert_eq!(s.run("layer.addUrl", &p).unwrap_err().to_string(), format!("{url}: {want}"), "{p}");
    }
    assert!(asked.lock().unwrap().is_empty());
    assert!(s.map().layers.is_empty());
}

/// `layer.addDownload` with `"ctl"` still validates `"fields"` and `"columns"`, `add_data_ahead`
/// skips scheduling a read when `"ctl"` fails validation, and an extensionless URL with `"ctl"`
/// downloads whole instead of probing for a COG.
#[test]
fn ctl_validates_columns_skips_bad_read_ahead_and_skips_unnamed_cog_probe() {
    let (base, asked) = serve_files(vec![("/d/rain_endpoint".into(), cells())]);
    let url = format!("{base}/d/rain_endpoint");
    let mut s = Session::new(Project::default());
    let added = s.run("layer.addUrl", &json!({"url": url, "ctl": RAIN, "name": "unnamed"})).unwrap();
    assert_eq!(grid_of(&s, &added).value(0, 1, 0), Some(603.0));
    assert_eq!(*asked.lock().unwrap(), ["/d/rain_endpoint"]);

    // layer.addDownload refuses fields and columns rather than ignoring them in the ctl branch.
    for extra in [json!({"fields": ["x"]}), json!({"columns": ["a.b"]})] {
        let id = s.download_started();
        assert!(s.download_landed(id, cells()));
        let mut p = json!({"id": id, "url": format!("{base}/d/S1.bin"), "ctl": RAIN});
        for (k, v) in extra.as_object().unwrap() {
            p[k] = v.clone();
        }
        assert!(s.run("layer.addDownload", &p).is_err(), "{p}");
    }

    // add_data_ahead does not fall through to schedule read_raster when ctl validation fails.
    assert!(crate::cmd::layer::add_data_ahead(&json!({"path": "grid.asc", "ctl": RAIN}), false).is_none());
    assert!(crate::cmd::raster::download_page("https://example.org/grid.asc", &json!({"ctl": RAIN}), b"ncols 1\n").is_none());

    // An HTML error page answering a supplied-descriptor download is refused instead of decoded as cells.
    let html = b"<!DOCTYPE html><html><body>503 Service Unavailable - padding to exceed 24 bytes</body></html>".to_vec();
    let (html_base, _) = serve_files(vec![("/d/S1.bin".into(), html.clone())]);
    let html_url = format!("{html_base}/d/S1.bin");
    let err = s.run("layer.addUrl", &json!({"url": html_url, "ctl": RAIN})).unwrap_err().to_string();
    assert!(err.contains("a web page answered, not a data file"), "{err}");
    assert!(crate::cmd::raster::download_page(&html_url, &json!({"ctl": RAIN}), &html).is_none());
    let Err(prepared_err) = crate::cmd::raster::read_download_given("S1.bin", &html, &json!({"ctl": RAIN})).unwrap() else {
        panic!("expected HTML refusal");
    };
    assert!(prepared_err.contains("a web page answered, not a data file"), "{prepared_err}");
    let id = s.download_started();
    assert!(s.download_landed(id, html));
    let dl_err = s.run("layer.addDownload", &json!({"id": id, "url": html_url, "ctl": RAIN})).unwrap_err().to_string();
    assert!(dl_err.contains("a web page answered, not a data file"), "{dl_err}");
}

/// A 6 × 5 grid of 4-byte floats over 10…16°E, 20…25°N at two times, its rows stored south first
/// (north first with `yrev`): each cell holds its stored row × 10 + its column.
pub(super) fn boxed(yrev: bool) -> (Vec<u8>, Vec<u8>) {
    let options = if yrev { "OPTIONS yrev\n" } else { "" };
    let ctl = format!(
        "DSET ^G.bin\n{options}UNDEF -9\nXDEF 6 LINEAR 10.5 1\nYDEF 5 LINEAR 20.5 1\nZDEF 1 LEVELS 1\n\
         TDEF 2 LINEAR 00Z01Jan2026 1dy\nVARS 1\nv 0 99 cells\nENDVARS\n"
    );
    let data = (0..60).map(|i| ((i % 30) / 6 * 10 + i % 6) as f32).flat_map(f32::to_le_bytes).collect();
    (ctl.into_bytes(), data)
}

/// A box's cells, row by row from the north, and its extent.
fn box_cells(s: &Session, r: &Value) -> (Vec<f32>, [f64; 4]) {
    let g = grid_of(s, r);
    let (w, h) = (i64::from(g.width), i64::from(g.height));
    let cells = (0..h).flat_map(|row| (0..w).map(move |col| (col, row))).filter_map(|(c, r)| g.value(0, c, r)).collect();
    let e = g.extent();
    (cells, [e.min_x, e.min_y, e.max_x, e.max_y])
}

/// A box of a GrADS grid by its `.ctl` address fetches the descriptor, then only the data file's
/// rows that hold the box, by range (whichever way its rows are stored), cut to the box's columns;
/// the box's cells are kept in the project and reopen without the server (#3888).
#[test]
fn a_box_of_a_grads_address_fetches_only_its_rows() {
    for (yrev, range, cells) in [(false, "24-71", [22.0, 23.0, 12.0, 13.0]), (true, "48-95", [22.0, 23.0, 32.0, 33.0])] {
        let (ctl, data) = boxed(yrev);
        let (base, asked) = serve_ranged_files(vec![("/b/G.ctl".into(), ctl), ("/b/G.bin".into(), data)]);
        let mut s = Session::new(Project::default());
        let mark = s.notice_mark();
        let r = s.run("layer.addUrl", &json!({"url": format!("{base}/b/G.ctl"), "bbox": [12.2, 21.5, 14.0, 23.0]})).unwrap();
        assert_eq!(box_cells(&s, &r), (cells.to_vec(), [12.0, 21.0, 14.0, 23.0]), "yrev {yrev}");
        let want = [("/b/G.ctl".to_string(), String::new()), ("/b/G.bin".to_string(), range.to_string())];
        assert_eq!(*asked.lock().unwrap(), want);
        let notices = s.notices_since(mark);
        let fetched = "G: 2 of the grid's 5 rows were fetched by range (48 bytes of its data file) and cut to the box";
        assert_eq!(notices.iter().filter(|n| n.text == fetched).count(), 1, "{notices:?}");
        assert_eq!(said(&s, mark, "only v's first level at the first time is read: its descriptor gives 2 times"), 1, "{notices:?}");
        assert_eq!(said(&s, mark, "so its grid is read as WGS 84 longitude/latitude"), 1, "{notices:?}");
        assert_eq!(said(&s, mark, "reaches past"), 0, "{notices:?}");

        let saved = serde_json::to_string(&s.project).unwrap();
        let mut t = Session::new(Project::default());
        t.run("project.openText", &json!({"text": saved})).unwrap();
        let again = t.map().layer_by_name("G").and_then(|l| l.raster.as_ref()).and_then(|r| r.preview_ok("test fixture")).unwrap();
        assert_eq!((again.width, again.height, again.value(0, 1, 1)), (2, 2, Some(cells[3])));
        assert_eq!(asked.lock().unwrap().len(), 2);
    }
}

/// A task's, script's or notebook's step on the window's thread can't read a box of a grid (#5311).
#[test]
fn a_box_step_of_a_grads_address_is_refused_on_the_window_thread() {
    let (ctl, data) = boxed(false);
    let (base, asked) = serve_ranged_files(vec![("/b/G.ctl".into(), ctl), ("/b/G.bin".into(), data)]);
    let import = json!({"url": format!("{base}/b/G.ctl"), "bbox": [12.2, 21.5, 14.0, 23.0], "name": "Box"});
    super::a_box_step_waits_only_off_the_window(import, &asked);
}

/// A box partly past the grid is cut to it and said; one wholly outside is refused before the data
/// file is asked for.
#[test]
fn a_box_past_a_grads_grid_is_cut_or_refused() {
    let (ctl, data) = boxed(false);
    let (base, asked) = serve_ranged_files(vec![("/b/G.ctl".into(), ctl), ("/b/G.bin".into(), data)]);
    let url = format!("{base}/b/G.ctl");
    let mut s = Session::new(Project::default());
    let mark = s.notice_mark();
    let r = s.run("layer.addUrl", &json!({"url": url, "bbox": [14.5, 23.5, 18, 27]})).unwrap();
    assert_eq!(box_cells(&s, &r), (vec![44.0, 45.0, 34.0, 35.0], [14.0, 23.0, 16.0, 25.0]));
    assert_eq!(asked.lock().unwrap()[1], ("/b/G.bin".to_string(), "72-119".to_string()));
    let notices = s.notices_since(mark);
    let cut = "G: the box reaches past the grid's east, north edge(s): it is cut to the grid";
    assert_eq!(notices.iter().filter(|n| n.text == cut).count(), 1, "{notices:?}");

    asked.lock().unwrap().clear();
    let e = s.run("layer.addUrl", &json!({"url": url, "bbox": [30, 21, 40, 23]})).unwrap_err().to_string();
    assert_eq!(e, format!("{url}: GrADS descriptor: the box is outside its grid (west 10°, south 20°, east 16°, north 25°)"));
    assert_eq!(*asked.lock().unwrap(), [("/b/G.ctl".to_string(), String::new())]);
}

/// A server that doesn't answer ranges has the data file downloaded whole and cut to the same box,
/// said once.
#[test]
fn a_box_of_a_grads_address_without_ranges_downloads_its_data_file_whole() {
    let (ctl, data) = boxed(false);
    let (base, asked) = serve_files(vec![("/b/G.ctl".into(), ctl), ("/b/G.bin".into(), data)]);
    let mut s = Session::new(Project::default());
    let mark = s.notice_mark();
    let r = s.run("layer.addUrl", &json!({"url": format!("{base}/b/G.ctl"), "bbox": [12.2, 21.5, 14.0, 23.0]})).unwrap();
    assert_eq!(box_cells(&s, &r), (vec![22.0, 23.0, 12.0, 13.0], [12.0, 21.0, 14.0, 23.0]));
    assert_eq!(*asked.lock().unwrap(), ["/b/G.ctl", "/b/G.bin", "/b/G.bin"]);
    let notices = s.notices_since(mark);
    let whole =
        "G: the server doesn't answer byte-range requests, so its data file G.bin was downloaded whole (240 bytes) and cut to the box";
    assert_eq!(notices.iter().filter(|n| n.text == whole).count(), 1, "{notices:?}");
    assert_eq!(said(&s, mark, "fetched by range"), 0, "{notices:?}");
}

/// A box of a grid whose longitudes run past 360° (350.5° to 370.5°, read as −11.5° to 12.5°)
/// is placed where it was asked, not refused for where the file counts its columns from.
#[test]
fn a_box_of_a_grads_grid_past_360_degrees_is_placed_where_asked() {
    let ctl = "DSET ^W.bin\nUNDEF -9\nXDEF 6 LINEAR 350.5 4\nYDEF 1 LINEAR 0.5 1\nZDEF 1 LEVELS 1\n\
        TDEF 1 LINEAR 00Z01Jan2026 1dy\nVARS 1\nv 0 99 cells\nENDVARS\n";
    let data = (0..6).map(|i| i as f32).flat_map(f32::to_le_bytes).collect();
    let (base, _) = serve_ranged_files(vec![("/w/W.ctl".into(), ctl.as_bytes().to_vec()), ("/w/W.bin".into(), data)]);
    let mut s = Session::new(Project::default());
    let r = s.run("layer.addUrl", &json!({"url": format!("{base}/w/W.ctl"), "bbox": [5, 0, 10, 1]})).unwrap();
    assert_eq!(box_cells(&s, &r), (vec![4.0, 5.0], [4.5, 0.0, 12.5, 1.0]));
}

/// [`boxed`]'s grid as a sequential file of one time: its record between two markers, the leading
/// one giving `marker` bytes.
fn boxed_sequential(marker: u32) -> (Vec<u8>, Vec<u8>) {
    let (ctl, data) = boxed(false);
    let ctl = String::from_utf8(ctl).unwrap().replace("UNDEF", "OPTIONS sequential\nUNDEF").replace("TDEF 2", "TDEF 1");
    let record = data[..120].iter().copied();
    (ctl.into_bytes(), marker.to_le_bytes().into_iter().chain(record).chain(120u32.to_le_bytes()).collect())
}

/// A box of a sequential file's grid checks its record's leading marker, by its own range or in the
/// file downloaded whole, before the rows are read as the grid's (#3888).
#[test]
fn a_box_of_a_sequential_grads_address_checks_its_marker() {
    for ranges in [true, false] {
        for marker in [120, 116] {
            let (ctl, data) = boxed_sequential(marker);
            let files = vec![("/b/G.ctl".into(), ctl), ("/b/G.bin".into(), data)];
            let (base, asked) = if ranges {
                serve_ranged_files(files)
            } else {
                let (base, _) = serve_files(files);
                (base, Default::default())
            };
            let mut s = Session::new(Project::default());
            let r = s.run("layer.addUrl", &json!({"url": format!("{base}/b/G.ctl"), "bbox": [12.2, 21.5, 14.0, 23.0]}));
            let mut want = vec![("/b/G.ctl".to_string(), String::new()), ("/b/G.bin".to_string(), "0-3".to_string())];
            if marker == 120 {
                assert_eq!(box_cells(&s, &r.unwrap()), (vec![22.0, 23.0, 12.0, 13.0], [12.0, 21.0, 14.0, 23.0]));
                want.push(("/b/G.bin".to_string(), "28-75".to_string()));
            } else {
                let e = r.unwrap_err();
                assert!(e.contains("marker gives 116 bytes, not the grid's 120"), "{e}");
                assert!(s.map().layers.is_empty());
            }
            if ranges {
                assert_eq!(*asked.lock().unwrap(), want);
            }
        }
    }
}

/// A box of a GrADS grid refuses the keys of other kinds of file, a GRIB byte range too, before
/// anything is fetched, however it is asked for.
#[test]
fn a_box_of_a_grads_address_refuses_what_it_does_not_read() {
    let (ctl, data) = boxed(false);
    let (base, asked) = serve_ranged_files(vec![("/b/G.ctl".into(), ctl), ("/b/G.bin".into(), data)]);
    let mut s = Session::new(Project::default());
    let values = [
        ("bytes", json!([0, 99])),
        ("format", json!("image/tiff")),
        ("pdfLayers", json!(["a"])),
        ("fields", json!(["a"])),
        ("columns", json!(["a"])),
        ("coverageCrs", json!("EPSG:4326")),
    ];
    for (key, value) in values {
        let mut p = json!({"url": format!("{base}/b/G.ctl"), "bbox": [12.2, 21.5, 14.0, 23.0]});
        p[key] = value;
        let refused = format!("a GrADS grid (\"bbox\" with a .ctl address) don't read {key}: leave it out");
        let e = s.run("layer.addUrl", &p).unwrap_err();
        // A Parquet file's keys are refused for any other address by the command itself.
        let parquet = ["fields", "columns"].contains(&key) && e.contains(&format!("\"{key}\"")) && e.contains("Parquet");
        assert!(parquet || e.contains(&refused), "{key}: {e}");
        let e = crate::cmd::layer::window_asked(&s, &p).err().unwrap();
        assert!(e.contains(&refused), "{key}: {e}");
    }
    assert!(asked.lock().unwrap().is_empty());
}

/// Read with callbacks, as in the browser, a box is the same grid with the same notes as read by
/// waiting, by range and from the whole file; the grid is made on a later turn of the page, and a
/// Cancel before that turn stops it.
#[test]
fn a_box_of_a_grads_address_is_read_with_callbacks() {
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
    };
    let turns: Arc<Mutex<std::collections::VecDeque<crate::cooperative::Resume>>> = Arc::default();
    let put = turns.clone();
    let _scheduler = crate::cooperative::scoped(move |resume| put.lock().unwrap().push_back(resume));
    let read = |url: &str, cancel: bool| {
        let s = Session::new(Project::default());
        let w = crate::cmd::layer::window_asked(&s, &json!({"url": url, "bbox": [12.2, 21.5, 14.0, 23.0]})).unwrap();
        let ceiling = crate::render::rustgis_tiles::cog::window_ceiling(w.address());
        let (stop, (tx, rx)) = (Arc::new(AtomicBool::new(false)), std::sync::mpsc::channel());
        crate::cmd::layer::read_cog_window_async(w, ceiling, stop.clone(), Box::new(move |r| tx.send(r).unwrap_or_default()));
        let mut ran = 0;
        for _ in 0..6000 {
            if let Ok(r) = rx.try_recv() {
                return (r, ran);
            }
            let next = turns.lock().unwrap().pop_front();
            if let Some(turn) = next {
                stop.store(cancel, Relaxed);
                ran += 1;
                turn(Ok(()));
            } else if let Ok(r) = rx.recv_timeout(std::time::Duration::from_millis(5)) {
                // test-wait: the test server answers on its own thread; its answer schedules a turn
                return (r, ran);
            }
        }
        panic!("the box never came");
    };
    let texts_since = |s: &Session, mark: u64| s.notices_since(mark).iter().map(|n| n.text.clone()).collect::<Vec<_>>();
    let waited = |url: &str| {
        let mut s = Session::new(Project::default());
        let mark = s.notice_mark();
        let r = s.run("layer.addUrl", &json!({"url": url, "bbox": [12.2, 21.5, 14.0, 23.0]})).unwrap();
        (box_cells(&s, &r), texts_since(&s, mark))
    };
    for (ranges, sequential) in [(true, false), (true, true), (false, false), (false, true)] {
        let (ctl, data) = if sequential { boxed_sequential(120) } else { boxed(false) };
        let files = vec![("/b/G.ctl".into(), ctl), ("/b/G.bin".into(), data)];
        let base = if ranges { serve_ranged_files(files).0 } else { serve_files(files).0 };
        let url = format!("{base}/b/G.ctl");
        let (window, ran) = read(&url, false);
        assert_eq!(ran, 1);
        let mut s = Session::new(Project::default());
        let mark = s.notice_mark();
        let r = crate::cmd::layer::add_window(&mut s, &json!({}), window.unwrap()).unwrap();
        assert_eq!((box_cells(&s, &r), texts_since(&s, mark)), waited(&url));
        let stopped = read(&url, true).0.err().unwrap();
        assert!(stopped.contains(crate::render::rustgis_tiles::cog::STOPPED), "{stopped}");
    }
    let (ctl, data) = boxed_sequential(116);
    let (base, _) = serve_ranged_files(vec![("/b/G.ctl".into(), ctl), ("/b/G.bin".into(), data)]);
    let e = read(&format!("{base}/b/G.ctl"), false).0.err().unwrap();
    assert!(e.contains("marker gives 116 bytes, not the grid's 120"), "{e}");
}

/// A web page is known past its comments and XML declaration, and in UTF-16 (#6053); a grid that
/// only starts like one of them isn't taken for a page.
#[test]
fn a_web_page_is_known_past_its_prolog() {
    use crate::cmd::layer::is_html_page;
    let page = "<!DOCTYPE html><html><body>Gone</body></html>";
    for prolog in ["", "<!-- error -->\n", "<?xml version=\"1.0\"?>\n", "<?xml version=\"1.0\"?>\n<!-- a -->\n<!-- b -->\n"] {
        let text = format!("{prolog}{page}");
        assert!(is_html_page(text.as_bytes()), "{text}");
        for big in [false, true] {
            let wide = std::iter::once(0xFEFF).chain(text.encode_utf16());
            let bytes: Vec<u8> = wide.flat_map(|u| if big { u.to_be_bytes() } else { u.to_le_bytes() }).collect();
            assert!(is_html_page(&bytes), "UTF-16, big endian {big}: {text}");
        }
    }
    let grids: [&[u8]; 6] =
        [b"<!-- never closed", b"<?xml never closed", b"<!-- c -->\x00\x01\x02", b"<\x00\x00\x00", b"\xFF\xFE\x00\x00\x80\x3F", b""];
    for grid in grids {
        assert!(!is_html_page(grid), "{grid:?}");
    }
    // A long prolog is still looked past; one longer than any page's is left to the grid's reader.
    let after = |comment: usize| format!("<!--{}-->{page}", " ".repeat(comment));
    assert!(is_html_page(after(1 << 17).as_bytes()));
    let long = std::iter::once(0xFEFF).chain(after(1 << 17).encode_utf16()).collect::<Vec<u16>>();
    assert!(is_html_page(&long.iter().flat_map(|u| u.to_le_bytes()).collect::<Vec<_>>()));
    assert!(is_html_page(&long.iter().flat_map(|u| u.to_be_bytes()).collect::<Vec<_>>()));
    assert!(!is_html_page(after(1 << 20).as_bytes()));
}

/// A GrADS layer added by path stays linked in the files that embed rasters: its descriptor alone
/// would not open, as the data file beside it isn't brought (#6434). Each file says so.
#[test]
fn a_package_keeps_a_grads_layer_linked_and_says_so() {
    let dir = std::env::temp_dir().join(format!("rustgis-grads-package-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("S1.ctl"), RAIN).unwrap();
    std::fs::write(dir.join("S1.bin"), cells()).unwrap();
    let path = |name: &str| dir.join(name).display().to_string();
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": path("S1.ctl")})).unwrap();

    for (command, file, mut q) in [
        ("project.package", "p.rgispkg", json!({})),
        ("map.package", "m.mpkx.rgismpk", json!({})),
        ("map.save", "m.rgismap", json!({})),
        ("layer.save", "l.rgislyr", json!({"layer": "S1"})),
    ] {
        q["path"] = json!(path(file));
        let mark = s.notice_mark();
        s.run(command, &q).unwrap_or_else(|e| panic!("{command}: {e}"));
        let notices = s.notices_since(mark);
        assert_eq!(said(&s, mark, "1 layer(s) stay linked to files outside"), 1, "{command}: {notices:?}");
    }

    let mut t = Session::new(Project::default());
    t.run("project.open", &json!({"path": path("p.rgispkg")})).unwrap();
    let grid = t.map().layer_by_name("S1").and_then(|l| l.raster.as_ref()).and_then(|r| r.preview_ok("test fixture"));
    assert_eq!(grid.unwrap().value(0, 1, 0), Some(603.0));
    std::fs::remove_dir_all(&dir).ok();
}
