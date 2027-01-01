//! A member of a zip at a web address picked with `"layer"` is fetched by range, not the whole
//! archive (#5084); a server without ranges still gives it, from the whole archive. A window
//! (`"bbox"`) of a GeoTIFF stored in one reads only its tiles.

use super::*;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

fn crc32(data: &[u8]) -> u32 {
    let mut c = u32::MAX;
    for &b in data {
        c ^= u32::from(b);
        for _ in 0..8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
        }
    }
    !c
}

/// A zip of `entries`, each stored (`false`) or deflated (`true`) as given.
fn zip(entries: &[(&str, &[u8], bool)]) -> Vec<u8> {
    let (mut out, mut central) = (Vec::new(), Vec::new());
    for &(name, data, deflate) in entries {
        let body = if deflate { miniz_oxide::deflate::compress_to_vec(data, 6) } else { data.to_vec() };
        let mut head = Vec::new();
        head.extend_from_slice(&20u16.to_le_bytes());
        head.extend_from_slice(&0u16.to_le_bytes());
        head.extend_from_slice(&(if deflate { 8u16 } else { 0 }).to_le_bytes());
        head.extend_from_slice(&[0, 0, 0, 0]);
        head.extend_from_slice(&crc32(data).to_le_bytes());
        head.extend_from_slice(&(body.len() as u32).to_le_bytes());
        head.extend_from_slice(&(data.len() as u32).to_le_bytes());
        head.extend_from_slice(&(name.len() as u16).to_le_bytes());
        head.extend_from_slice(&0u16.to_le_bytes());
        let at = out.len() as u32;
        out.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
        out.extend_from_slice(&head);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&body);
        central.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&head);
        // Comment length, disk, internal and external attributes.
        central.extend_from_slice(&[0; 10]);
        central.extend_from_slice(&at.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let (at, size, n) = (out.len() as u32, central.len() as u32, entries.len() as u16);
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&n.to_le_bytes());
    out.extend_from_slice(&n.to_le_bytes());
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&at.to_le_bytes());
    out.extend_from_slice(&[0, 0]);
    out
}

fn tiff(fill: f32) -> Vec<u8> {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    let gt = GeoTransform { origin_x: 10.0, origin_y: 45.04, pixel_width: 0.01, pixel_height: -0.01 };
    let r = Raster::new("m", 5, 4, vec![vec![fill; 20]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    geotiff::write(&r, 0).unwrap()
}

/// Octets no compression shrinks, so the archive is much larger than the members asked for.
fn noise(n: usize) -> Vec<u8> {
    let mut x = 0x2545_F491u32;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as u8
        })
        .collect()
}

const FILLER: usize = 1_000_000;

/// A table (deflated), a GeoTIFF (stored) and a large file neither needs.
fn archive() -> Vec<u8> {
    let rows: String = (0..2_000).map(|i| format!("{},{},escola {}\n", -43.0 + f64::from(i) * 1e-4, -20.0, i % 7)).collect();
    let csv = format!("lon,lat,nome\n{rows}");
    let filler = noise(FILLER);
    zip(&[("inep/escolas.csv", csv.as_bytes(), true), ("filler.bin", &filler, false), ("d/m.tif", &tiff(4.0), false)])
}

/// A server of `body` at any path that answers byte ranges when `ranges`, and 200 with all of it
/// otherwise: each request's range (blank for none), and the body octets it sent.
struct Served {
    base: String,
    ranges: Arc<Mutex<Vec<String>>>,
    sent: Arc<AtomicUsize>,
}

fn serve(body: Vec<u8>, ranges: bool) -> Served {
    serve_changing(body, ranges, None)
}

/// [`serve`], with an ETag that changes after the first `after` answers (none when `None`): a file
/// replaced between requests.
fn serve_changing(body: Vec<u8>, ranges: bool, after: Option<usize>) -> Served {
    serve_versions(body, None, ranges, after)
}

/// [`serve_changing`], `body` replaced by `then.0` after the first `then.1` answers, with no
/// validator to tell (when `after` is `None`).
#[expect(clippy::disallowed_methods, reason = "a thread the system refuses fails the test, as it should")]
fn serve_versions(body: Vec<u8>, then: Option<(Vec<u8>, usize)>, ranges: bool, after: Option<usize>) -> Served {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (log, sent) = (Arc::new(Mutex::new(Vec::new())), Arc::new(AtomicUsize::new(0)));
    let (log2, sent2) = (log.clone(), sent.clone());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte).is_ok_and(|n| n == 1) {
                head.push(byte[0]);
            }
            let head = String::from_utf8_lossy(&head).to_ascii_lowercase();
            let range = head.lines().find_map(|l| l.strip_prefix("range: bytes=")).map(|r| r.trim().to_string());
            let asked = {
                let mut log = log2.lock().unwrap();
                log.push(range.clone().unwrap_or_default());
                log.len()
            };
            let etag = after.map(|n| format!("ETag: \"v{}\"\r\n", usize::from(asked > n))).unwrap_or_default();
            let body: &[u8] = match &then {
                Some((later, n)) if asked > *n => later,
                _ => &body,
            };
            let len = body.len();
            let span = range.filter(|_| ranges).and_then(|r| {
                let (a, b) = r.split_once('-')?;
                if a.is_empty() {
                    let n: usize = b.parse().ok()?;
                    Some((len.saturating_sub(n), len - 1))
                } else {
                    Some((a.parse().ok()?, b.parse::<usize>().ok()?.min(len - 1)))
                }
            });
            let (status, part, extra) = match span {
                Some((a, b)) => ("206 Partial Content", &body[a..=b], format!("Content-Range: bytes {a}-{b}/{len}\r\n")),
                None => ("200 OK", body, String::new()),
            };
            let accept = if ranges { "Accept-Ranges: bytes\r\n" } else { "" };
            let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\n{accept}{etag}{extra}Connection: close\r\n\r\n", part.len());
            for chunk in part.chunks(16 << 10) {
                if stream.write_all(chunk).is_err() {
                    break;
                }
                sent2.fetch_add(chunk.len(), Ordering::SeqCst);
            }
        }
    });
    Served { base, ranges: log, sent }
}

fn features(s: &Session, id: &Value) -> usize {
    s.map().layer(id.as_u64().unwrap() as u32).unwrap().dataset.features.len()
}

/// The CD's compression method of each member, by name.
fn methods(zip: &[u8]) -> Vec<(String, u16)> {
    let end = zip.len() - 22;
    let mut p = u32::from_le_bytes(zip[end + 16..end + 20].try_into().unwrap()) as usize;
    let mut out = Vec::new();
    while zip[p..p + 4] == 0x0201_4B50u32.to_le_bytes() {
        let n = u16::from_le_bytes([zip[p + 28], zip[p + 29]]) as usize;
        let x = u16::from_le_bytes([zip[p + 30], zip[p + 31]]) as usize;
        let c = u16::from_le_bytes([zip[p + 32], zip[p + 33]]) as usize;
        out.push((String::from_utf8_lossy(&zip[p + 46..p + 46 + n]).into_owned(), u16::from_le_bytes([zip[p + 10], zip[p + 11]])));
        p += 46 + n + x + c;
    }
    out
}

/// The table (deflated) and the GeoTIFF (stored) each come by range alone, by the command and by
/// the app's download, and read as from the whole archive: the large member is never sent. Before
/// #5084 the whole archive was downloaded for either.
#[test]
fn a_zip_member_picked_by_layer_is_fetched_by_range_alone() {
    let whole = archive();
    assert_eq!(
        methods(&whole),
        [("inep/escolas.csv".to_string(), 8), ("filler.bin".to_string(), 0), ("d/m.tif".to_string(), 0)],
        "one member of each kind"
    );
    let served = serve(whole.clone(), true);
    let url = format!("{}/dados/t.zip", served.base);
    let mut s = world();
    let table = s.run("layer.addUrl", &json!({"url": url, "layer": "escolas"})).unwrap();
    assert_eq!(features(&s, &table["layer"]), 2_000, "{table}");
    let raster = s.run("layer.addUrl", &json!({"url": url, "layer": "d/m.tif"})).unwrap();
    let id = raster["layer"].as_u64().unwrap() as u32;
    assert_eq!(s.map().layer(id).unwrap().raster.as_ref().unwrap().preview_ok("test fixture").unwrap().bands[0].data[0], 4.0);
    let sent = served.sent.load(Ordering::SeqCst);
    assert!(sent < FILLER / 2, "{sent} octets sent of an archive of {}", whole.len());
    assert!(served.ranges.lock().unwrap().iter().all(|r| !r.is_empty()), "{:?}", served.ranges.lock().unwrap());

    // The app's download: a zip of the table's member alone, added as the command adds it.
    let (tx, rx) = std::sync::mpsc::channel();
    crate::cmd::layer::download_data_picking(&url, false, Some("escolas"), 1 << 30, Box::new(move |r| drop(tx.send(r))));
    let got = rx.recv_timeout(std::time::Duration::from_secs(30)).unwrap().unwrap();
    assert_eq!(methods(&got), [("inep/escolas.csv".to_string(), 8)]);
    let id = s.download_started();
    assert!(s.download_landed(id, got));
    let added = s.run("layer.addDownload", &json!({"id": id, "url": url, "layer": "escolas", "name": "pela janela"})).unwrap();
    assert_eq!(features(&s, &added["layer"]), 2_000, "{added}");
    let sent = served.sent.load(Ordering::SeqCst);
    assert!(sent < FILLER / 2, "{sent}: {:?}", served.ranges.lock().unwrap());
}

/// A server that doesn't answer ranges gives the whole archive, as before, read the same; so does
/// a layer the members' names don't tell (the whole archive's read says which there are).
#[test]
fn a_server_without_ranges_still_gives_the_member_from_the_whole_archive() {
    let whole = archive();
    let served = serve(whole.clone(), false);
    let url = format!("{}/t.zip", served.base);
    let mut s = world();
    let table = s.run("layer.addUrl", &json!({"url": url, "layer": "escolas"})).unwrap();
    assert_eq!(features(&s, &table["layer"]), 2_000, "{table}");
    let raster = s.run("layer.addUrl", &json!({"url": url, "layer": "m.tif"})).unwrap();
    assert!(raster["layer"].is_u64(), "{raster}");
    assert!(served.ranges.lock().unwrap().iter().any(String::is_empty), "{:?}", served.ranges.lock().unwrap());
    let (tx, rx) = std::sync::mpsc::channel();
    crate::cmd::layer::download_data_picking(&url, false, Some("escolas"), 1 << 30, Box::new(move |r| drop(tx.send(r))));
    assert_eq!(rx.recv_timeout(std::time::Duration::from_secs(30)).unwrap().unwrap(), whole);

    // With ranges, a layer no member's name gives: the whole archive's error, naming its layers.
    let ranged = serve(whole, true);
    let e = s.run("layer.addUrl", &json!({"url": format!("{}/t.zip", ranged.base), "layer": "nada"})).unwrap_err();
    assert!(e.contains("no layer 'nada'") && e.contains("escolas"), "{e}");
    assert!(ranged.ranges.lock().unwrap().iter().any(String::is_empty), "{:?}", ranged.ranges.lock().unwrap());
}

/// The whole archive, once, and nothing by range after its last bytes: for a layer of more members
/// than are fetched by range one at a time, and for a file whose ETag changed between answers.
#[test]
fn many_members_or_a_changed_file_are_read_from_one_whole_download() {
    let rows = b"lon,lat\n-43,-20\n".to_vec();
    let mut entries: Vec<(String, Vec<u8>)> = vec![("x.csv".into(), rows), ("filler.bin".into(), noise(100_000))];
    entries.extend((0..70).map(|i| (format!("x.{i}"), vec![1u8])));
    let named: Vec<(&str, &[u8], bool)> = entries.iter().map(|(n, b)| (n.as_str(), b.as_slice(), false)).collect();
    let many = zip(&named);
    let whole_once = |served: &Served| {
        let asked = served.ranges.lock().unwrap().clone();
        assert_eq!(asked.iter().filter(|r| r.is_empty()).count(), 1, "{asked:?}");
        asked.len()
    };
    let served = serve(many, true);
    let mut s = world();
    let r = s.run("layer.addUrl", &json!({"url": format!("{}/t.zip", served.base), "layer": "x"})).unwrap();
    assert_eq!(features(&s, &r["layer"]), 1, "{r}");
    assert_eq!(whole_once(&served), 2);

    // The ETag the archive's last bytes came with isn't the member's: the file changed.
    let changed = serve_changing(archive(), true, Some(1));
    let url = format!("{}/t.zip", changed.base);
    let r = s.run("layer.addUrl", &json!({"url": url, "layer": "escolas"})).unwrap();
    assert_eq!(features(&s, &r["layer"]), 2_000, "{r}");
    whole_once(&changed);
    // The app's download, from a server whose file changes the same way.
    let changed = serve_changing(archive(), true, Some(1));
    let (tx, rx) = std::sync::mpsc::channel();
    let url = format!("{}/t.zip", changed.base);
    crate::cmd::layer::download_data_picking(&url, false, Some("escolas"), 1 << 30, Box::new(move |r| drop(tx.send(r))));
    assert_eq!(rx.recv_timeout(std::time::Duration::from_secs(30)).unwrap().unwrap(), archive());
    whole_once(&changed);
}

/// The notices since `mark` that say what a read by range left out.
fn left_out(s: &Session, mark: u64) -> Vec<String> {
    let said: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.contains("not read: only the files of layer")).collect();
    for n in &said {
        assert_eq!(n.loss(), Some(rustgis_data::loss::LossCode::DroppedFeature), "{}", n.text);
    }
    said.iter().map(|n| n.text.clone()).collect()
}

/// Members a read by range left out are said once, by the command and by the app's download;
/// nothing is said when the layer's files are all the archive holds.
#[test]
fn a_read_by_range_says_once_what_it_left_out() {
    let said = ["2 members of t.zip not read: only the files of layer 'Escolas' were fetched".to_string()];
    let served = serve(archive(), true);
    let url = format!("{}/t.zip", served.base);
    let mut s = world();
    let mark = s.notice_mark();
    s.run("layer.addUrl", &json!({"url": url, "layer": "Escolas"})).unwrap();
    assert_eq!(left_out(&s, mark), said);

    let mark = s.notice_mark();
    let (tx, rx) = std::sync::mpsc::channel();
    crate::cmd::layer::download_data_picking(&url, false, Some("Escolas"), 1 << 30, Box::new(move |r| drop(tx.send(r))));
    let got = rx.recv_timeout(std::time::Duration::from_secs(30)).unwrap().unwrap();
    // An add that fails leaves what was left out to the add that succeeds.
    let bad = s.download_started();
    assert!(s.download_landed(bad, b"not a zip".to_vec()));
    assert!(s.run("layer.addDownload", &json!({"id": bad, "url": url, "layer": "Escolas"})).is_err());
    let id = s.download_started();
    assert!(s.download_landed(id, got));
    s.run("layer.addDownload", &json!({"id": id, "url": url, "layer": "Escolas"})).unwrap();
    assert_eq!(left_out(&s, mark), said);

    // A zip of the layer's file alone, larger than its last bytes asked for: read by range, silent.
    let rows: String = (0..6_000).map(|i| format!("{},{},{}\n", -43.0 + f64::from(i) * 1e-4, -20.0, i)).collect();
    let csv = format!("lon,lat,n\n{rows}");
    let alone = serve(zip(&[("escolas.csv", csv.as_bytes(), false)]), true);
    let mark = s.notice_mark();
    let r = s.run("layer.addUrl", &json!({"url": format!("{}/t.zip", alone.base), "layer": "escolas"})).unwrap();
    assert_eq!(features(&s, &r["layer"]), 6_000, "{r}");
    assert!(left_out(&s, mark).is_empty(), "{:?}", left_out(&s, mark));
    assert!(alone.ranges.lock().unwrap().iter().all(|r| !r.is_empty()), "{:?}", alone.ranges.lock().unwrap());

    // A macOS resource fork beside it isn't a member left out: no reader reads it.
    let forked = serve(zip(&[("escolas.csv", csv.as_bytes(), false), ("__MACOSX/._escolas.csv", b"fork", false)]), true);
    let mark = s.notice_mark();
    let r = s.run("layer.addUrl", &json!({"url": format!("{}/t.zip", forked.base), "layer": "escolas"})).unwrap();
    assert_eq!(features(&s, &r["layer"]), 6_000, "{r}");
    assert!(left_out(&s, mark).is_empty(), "{:?}", left_out(&s, mark));
    assert!(forked.ranges.lock().unwrap().iter().all(|r| !r.is_empty()), "{:?}", forked.ranges.lock().unwrap());

    // A folder named so in another case is no fork: the whole archive's reader reads it.
    let folder = serve(zip(&[("escolas.csv", csv.as_bytes(), false), ("__macosx/y.csv", b"lon,lat\n1,2\n", false)]), true);
    let mark = s.notice_mark();
    s.run("layer.addUrl", &json!({"url": format!("{}/t.zip", folder.base), "layer": "escolas"})).unwrap();
    assert_eq!(left_out(&s, mark), ["1 member of t.zip not read: only the files of layer 'escolas' were fetched"]);
}

/// A Cancel asked for while the ranged read fails stops before the whole archive is downloaded.
#[test]
#[expect(clippy::disallowed_methods, reason = "a thread the system refuses fails the test, as it should")]
fn a_cancel_during_the_ranged_read_downloads_nothing_whole() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/t.zip", listener.local_addr().unwrap());
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let asked = Arc::new(AtomicUsize::new(0));
    let (stop2, asked2, body) = (stop.clone(), asked.clone(), archive());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte).is_ok_and(|n| n == 1) {
                head.push(byte[0]);
            }
            // Cancel is pressed while the server answers, with no range, the first request.
            stop2.store(true, Ordering::SeqCst);
            asked2.fetch_add(1, Ordering::SeqCst);
            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            let _ = stream.write_all(&body);
        }
    });
    let _stop = rustgis_data::progress::also_stop_when(stop);
    let got = crate::cmd::zip_range::fetch_blocking(&url, "escolas", false);
    assert!(got.is_err(), "{:?}", got.as_ref().map(|(zip, _)| zip.len()));
    assert_eq!(asked.load(Ordering::SeqCst), 1);
}

/// A read by range whose add failed leaves its note, but a whole download of the same address
/// after it leaves nothing out: its add says only what the whole archive's read says.
#[test]
fn a_whole_download_after_a_ranged_one_says_nothing_left_out() {
    let served = serve(archive(), true);
    let url = format!("{}/t.zip", served.base);
    let mut s = world();
    let fetch = |layer: Option<&str>| {
        let (tx, rx) = std::sync::mpsc::channel();
        crate::cmd::layer::download_data_picking(&url, false, layer, 1 << 30, Box::new(move |r| drop(tx.send(r))));
        rx.recv_timeout(std::time::Duration::from_secs(30)).unwrap().unwrap()
    };
    drop(fetch(Some("Escolas")));
    let bad = s.download_started();
    assert!(s.download_landed(bad, b"not a zip".to_vec()));
    assert!(s.run("layer.addDownload", &json!({"id": bad, "url": url, "layer": "Escolas"})).is_err());

    let whole = fetch(None);
    assert_eq!(whole, archive());
    let mark = s.notice_mark();
    let id = s.download_started();
    assert!(s.download_landed(id, whole));
    s.run("layer.addDownload", &json!({"id": id, "url": url, "layer": "Escolas"})).unwrap();
    // The whole archive's own read says what it doesn't add, and nothing more.
    let losses: Vec<_> = s
        .notices_since(mark)
        .iter()
        .filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedFeature))
        .map(|n| n.text.clone())
        .collect();
    assert_eq!(losses, ["t.zip: 1 GeoTIFF member not added (d/m.tif): name one with \"layer\", such as d/m.tif"]);
}

/// A table of one row whose `nome` is `nome`, stored, beside a large file: the same length and
/// places whatever `nome` (one letter).
fn stored_table(nome: &str) -> Vec<u8> {
    let csv = format!("lon,lat,nome\n-43,-20,{nome}\n");
    zip(&[("escolas.csv", csv.as_bytes(), false), ("filler.bin", &noise(100_000), false)])
}

/// An archive replaced between its directory and its member, of the same length and with no
/// validator to tell: the member's checksum isn't the directory's, so the whole new archive is read.
#[test]
fn a_member_that_is_not_what_the_directory_says_is_read_from_the_whole_archive() {
    let (old, new) = (stored_table("a"), stored_table("b"));
    assert_eq!(old.len(), new.len());
    let served = serve_versions(old, Some((new, 1)), true, None);
    let mut s = world();
    let r = s.run("layer.addUrl", &json!({"url": format!("{}/t.zip", served.base), "layer": "escolas"})).unwrap();
    let l = s.map().layer(r["layer"].as_u64().unwrap() as u32).unwrap();
    let field = l.dataset.fields.iter().position(|f| f.name == "nome").unwrap();
    assert_eq!(l.dataset.value(0, field).to_string(), "b");
    let asked = served.ranges.lock().unwrap().clone();
    assert_eq!(asked.iter().filter(|r| r.is_empty()).count(), 1, "{asked:?}");
}

/// `plain`, a zip [`zip`] wrote, as a ZIP64 archive: each directory record's sizes and place in a
/// ZIP64 extra field (their own fields full), and ZIP64 end records before an end record whose
/// fields are full too. Its local records are the same.
fn zip64(plain: &[u8]) -> Vec<u8> {
    let u16_at = |i: usize| usize::from(u16::from_le_bytes([plain[i], plain[i + 1]]));
    let u32_at = |i: usize| u64::from(u32::from_le_bytes(plain[i..i + 4].try_into().unwrap()));
    let end = plain.len() - 22;
    let (n, at) = (u16_at(end + 10), u32_at(end + 16) as usize);
    let mut out = plain[..at].to_vec();
    let mut p = at;
    for _ in 0..n {
        let (nl, xl, cl) = (u16_at(p + 28), u16_at(p + 30), u16_at(p + 32));
        let (compressed, expanded, local) = (u32_at(p + 20), u32_at(p + 24), u32_at(p + 42));
        let mut record = plain[p..p + 46 + nl].to_vec();
        record[20..28].fill(0xFF);
        record[42..46].fill(0xFF);
        record[30..32].copy_from_slice(&((xl + 28) as u16).to_le_bytes());
        record.extend_from_slice(&1u16.to_le_bytes());
        record.extend_from_slice(&24u16.to_le_bytes());
        for v in [expanded, compressed, local] {
            record.extend_from_slice(&v.to_le_bytes());
        }
        record.extend_from_slice(&plain[p + 46 + nl..p + 46 + nl + xl + cl]);
        out.extend_from_slice(&record);
        p += 46 + nl + xl + cl;
    }
    let (size, record) = ((out.len() - at) as u64, out.len() as u64);
    out.extend_from_slice(&0x0606_4B50u32.to_le_bytes());
    out.extend_from_slice(&44u64.to_le_bytes());
    out.extend_from_slice(&[45, 0, 45, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    for v in [n as u64, n as u64, size, at as u64] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&0x0706_4B50u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&record.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
    out.extend_from_slice(&[0, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0, 0]);
    out
}

/// A ZIP64 archive, which the whole archive's read refuses, gives its table and its GeoTIFF by
/// range, to the command and to the app's download, and its large member is never sent. Before,
/// it was downloaded whole and refused. A damaged ZIP64 end record is downloaded whole, as before,
/// and its read says why it can't.
#[test]
fn a_zip64_archive_gives_its_members_by_range() {
    let whole = zip64(&archive());
    let served = serve(whole.clone(), true);
    let url = format!("{}/dados/t64.zip", served.base);
    let mut s = world();
    let table = s.run("layer.addUrl", &json!({"url": url, "layer": "escolas"})).unwrap();
    assert_eq!(features(&s, &table["layer"]), 2_000, "{table}");
    let raster = s.run("layer.addUrl", &json!({"url": url, "layer": "d/m.tif"})).unwrap();
    let id = raster["layer"].as_u64().unwrap() as u32;
    assert_eq!(s.map().layer(id).unwrap().raster.as_ref().unwrap().preview_ok("test fixture").unwrap().bands[0].data[0], 4.0);
    let asked = served.ranges.lock().unwrap().clone();
    // Each layer: the last bytes, which hold the directory, and its member.
    assert_eq!(asked.len(), 4, "{asked:?}");
    assert!(asked.iter().all(|r| !r.is_empty()), "{asked:?}");
    let sent = served.sent.load(Ordering::SeqCst);
    assert!(sent < FILLER / 2, "{sent} octets sent of an archive of {}", whole.len());
    let (tx, rx) = std::sync::mpsc::channel();
    crate::cmd::layer::download_data_picking(&url, false, Some("escolas"), 1 << 30, Box::new(move |r| drop(tx.send(r))));
    let got = rx.recv_timeout(std::time::Duration::from_secs(30)).unwrap().unwrap();
    assert_eq!(methods(&got), [("inep/escolas.csv".to_string(), 8)]);

    // Its locator speaks of two disks: the whole archive, once, whose read refuses it.
    let mut damaged = whole;
    let n = damaged.len();
    damaged[n - 22 - 4..n - 22].copy_from_slice(&2u32.to_le_bytes());
    let served = serve(damaged, true);
    let e = s.run("layer.addUrl", &json!({"url": format!("{}/t64.zip", served.base), "layer": "escolas"})).unwrap_err();
    assert!(e.contains("the archive uses ZIP64, which can't be read yet"), "{e}");
    let asked = served.ranges.lock().unwrap().clone();
    assert_eq!(asked.iter().filter(|r| r.is_empty()).count(), 1, "{asked:?}");
}

/// A 2 × 2 grey TIFF without GeoTIFF tags, written by hand: little-endian, one strip.
fn untagged_tiff() -> Vec<u8> {
    let entries: [(u16, u16, u32, u32); 9] = [
        (256, 3, 1, 2),
        (257, 3, 1, 2),
        (258, 3, 1, 8),
        (259, 3, 1, 1),
        (262, 3, 1, 1),
        (273, 4, 1, 122),
        (277, 3, 1, 1),
        (278, 3, 1, 2),
        (279, 4, 1, 4),
    ];
    let mut out = b"II*\0".to_vec();
    out.extend_from_slice(&8u32.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    for (tag, kind, count, value) in entries {
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&kind.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&value.to_le_bytes());
    }
    out.extend_from_slice(&0u32.to_le_bytes());
    assert_eq!(out.len(), 122);
    out.extend_from_slice(&[10, 20, 30, 40]);
    out
}

/// A GeoTIFF without tags, its world file and its `.prj` come by range together and place it
/// where the whole archive's read does; the large member isn't sent, and only it is said left
/// out. Before #5084 the world file in a zip wasn't read.
#[test]
fn a_geotiffs_world_file_comes_by_range_and_places_it_as_the_whole_read() {
    let prj = br#"GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]]"#;
    let (tfw, picture, filler) = (b"0.5\n0\n0\n-0.5\n10.25\n49.75\n".to_vec(), untagged_tiff(), noise(FILLER));
    let whole = zip(&[("d/m.tif", &picture, false), ("filler.bin", &filler, false), ("d/m.tfw", &tfw, true), ("d/m.prj", prj, true)]);
    let placed = |s: &Session, r: &Value| {
        let layer = s.map().layer(r["layer"].as_u64().unwrap() as u32).unwrap();
        let data = layer.raster.as_ref().unwrap().preview_ok("test fixture").unwrap();
        assert!(data.georeferenced, "{r}");
        format!("{:?} {:?}", data.transform, data.crs)
    };
    let mut s = world();
    let plain = serve(whole.clone(), false);
    let by_whole = s.run("layer.addUrl", &json!({"url": format!("{}/t.zip", plain.base), "layer": "d/m.tif"})).unwrap();
    let ranged = serve(whole, true);
    let mark = s.notice_mark();
    let by_range = s.run("layer.addUrl", &json!({"url": format!("{}/t.zip", ranged.base), "layer": "d/m.tif"})).unwrap();
    assert_eq!(placed(&s, &by_range), placed(&s, &by_whole));
    let asked = ranged.ranges.lock().unwrap().clone();
    assert_eq!(asked.len(), 4, "{asked:?}");
    assert!(asked.iter().all(|r| !r.is_empty()), "{asked:?}");
    assert!(ranged.sent.load(Ordering::SeqCst) < FILLER / 2);
    assert_eq!(left_out(&s, mark), ["1 member of t.zip not read: only the files of layer 'd/m.tif' were fetched"]);
}

/// The window's raster of the layer named `name`.
fn window_raster(s: &Session, name: &str) -> Arc<rustgis_data::raster::Raster> {
    s.map().layer_by_name(name).and_then(|l| l.raster.as_ref()?.preview_ok("test fixture").cloned()).unwrap()
}

/// A cloud-optimised GeoTIFF stored in a zip, behind a large member neither needs: 1024 pixels
/// over 10°–11° E, 45°–46° N in tiles of 256, deflated when `deflate`.
fn zipped_cog(deflate: bool) -> (Vec<u8>, Vec<u8>) {
    let cog = rustgis_data::raster::cog::example(1024, 256);
    (zip(&[("filler.bin", &noise(FILLER), false), ("d/scene.tif", &cog, deflate)]), cog)
}

const BOX: [f64; 4] = [10.25, 45.5, 10.5, 45.75];

/// `"bbox"` with `"layer"` naming a GeoTIFF stored in a zip reads a window of it by range (#5084):
/// the archive's last octets, the member's local header, then the window's tiles as the address
/// of the GeoTIFF itself gives them: the same window, the same values, and none of the rest of
/// the archive. Named for the member unless a name is given.
#[test]
fn a_stored_geotiff_in_a_zip_gives_a_window_by_range() {
    let (archive, cog) = zipped_cog(false);
    let (zipped, plain) = (serve(archive.clone(), true), serve(cog, true));
    let mut s = world();
    let url = format!("{}/data/scenes.zip", zipped.base);
    let r = s.run("layer.addUrl", &json!({"url": url, "layer": "d/scene.tif", "bbox": BOX})).unwrap();
    let alone = s.run("layer.addUrl", &json!({"url": format!("{}/scene.tif", plain.base), "bbox": BOX, "name": "Alone"})).unwrap();
    assert_eq!(r["window"], alone["window"]);
    assert_eq!(r["window"], json!({"columns": [256, 512], "rows": [256, 512], "level": 0, "cellSize": 111_320.0 / 1024.0}));
    let (w, a) = (window_raster(&s, "scene"), window_raster(&s, "Alone"));
    assert_eq!((w.width, w.height, w.transform), (a.width, a.height, a.transform));
    for (x, y) in (0..i64::from(w.width)).flat_map(|x| (0..i64::from(w.height)).map(move |y| (x, y))) {
        assert_eq!(w.value(0, x, y), a.value(0, x, y), "({x}, {y})");
    }
    // Every request a range: the tail, the member's local header (including its name), then what
    // the GeoTIFF alone reads; no more octets than those over its own.
    let header_len = rustgis_data::zip_range::Stored::HEADER as usize + "d/scene.tif".len();
    let asked = zipped.ranges.lock().unwrap().clone();
    assert!(asked.iter().all(|r| !r.is_empty()), "{asked:?}");
    assert_eq!(
        asked[..2],
        [format!("-{}", rustgis_data::zip_range::TAIL), format!("{0}-{1}", FILLER + 30 + 10, FILLER + 30 + 10 + header_len - 1)]
    );
    let (sent, alone) = (zipped.sent.load(Ordering::SeqCst), plain.sent.load(Ordering::SeqCst));
    assert!(sent <= alone + rustgis_data::zip_range::TAIL as usize + header_len, "{sent} octets, {alone} for the GeoTIFF alone");
    assert!(sent * 4 < archive.len(), "{sent} of {}", archive.len());
}

/// A GeoTIFF deflated in the zip can't be read by range: `"bbox"` is refused, saying why and what
/// to do, with only the archive's last octets read, none of the member's.
#[test]
fn a_deflated_geotiff_in_a_zip_refuses_a_window() {
    let (archive, _) = zipped_cog(true);
    let zipped = serve(archive, true);
    let mut s = world();
    let url = format!("{}/scenes.zip", zipped.base);
    let layers = s.map().layers.len();
    let e = s.run("layer.addUrl", &json!({"url": url, "layer": "d/scene.tif", "bbox": BOX})).unwrap_err();
    assert_eq!(
        e,
        format!(
            "{url}: d/scene.tif is deflated in the archive, so a window of it can't be read by range: leave out \"bbox\" to read the whole member, or give a zip that stores it uncompressed"
        )
    );
    assert_eq!(*zipped.ranges.lock().unwrap(), [format!("-{}", rustgis_data::zip_range::TAIL)]);
    assert_eq!(s.map().layers.len(), layers);
}

/// A window of a zip names its GeoTIFF with `"layer"`: without one, or naming another kind of
/// layer, it is refused as before, nothing fetched. A null or `false` box is no box: the member is
/// read whole, by range. A box of the wrong kind is refused as for the GeoTIFF's own address.
#[test]
fn a_window_of_a_zip_takes_the_geotiff_layer_names() {
    let (archive, cog) = zipped_cog(false);
    let (zipped, plain) = (serve(archive, true), serve(cog, true));
    let mut s = world();
    let url = format!("{}/scenes.zip", zipped.base);
    let refused = format!(
        "{url}: \"bbox\" reads a window of a cloud-optimised GeoTIFF, and this address names a .zip file: leave out \"bbox\" (or give \"cog\": true for a GeoTIFF by another name)"
    );
    for p in [json!({"url": url, "bbox": BOX}), json!({"url": url, "layer": "escolas", "bbox": BOX})] {
        assert_eq!(s.run("layer.addUrl", &p).unwrap_err(), refused);
    }
    assert!(zipped.ranges.lock().unwrap().is_empty());
    let alone = format!("{}/scene.tif", plain.base);
    for bbox in [json!("everywhere"), json!([10.25, 45.5]), json!([10.5, 45.5, 10.25, 45.75]), json!(true)] {
        let e = s.run("layer.addUrl", &json!({"url": url, "layer": "d/scene.tif", "bbox": bbox})).unwrap_err();
        let a = s.run("layer.addUrl", &json!({"url": alone, "bbox": bbox})).unwrap_err();
        assert_eq!(e.replace(&url, "<address>"), a.replace(&alone, "<address>"), "{bbox}");
    }
    for (bbox, name) in [(json!(null), "Null"), (json!(false), "False")] {
        s.run("layer.addUrl", &json!({"url": url, "layer": "d/scene.tif", "bbox": bbox, "name": name})).unwrap();
        assert_eq!(window_raster(&s, name).width, 1024, "{name}: the whole member");
    }
}

/// Cancel while a window of a GeoTIFF in a zip waits for the archive stops it: nothing is added.
#[cfg(not(target_arch = "wasm32"))]
#[test]
#[expect(clippy::disallowed_methods, reason = "a thread the system refuses fails the test, as it should")]
fn a_window_of_a_zip_stops_on_cancel() {
    use std::sync::atomic::AtomicBool;
    // Answers the archive's last octets, then holds every later request unanswered.
    let (archive, _) = zipped_cog(false);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (tx, rx) = std::sync::mpsc::channel();
    let asked = Arc::new(AtomicUsize::new(0));
    let seen = asked.clone();
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte).is_ok_and(|n| n == 1) {
                head.push(byte[0]);
            }
            if seen.fetch_add(1, Ordering::SeqCst) == 0 {
                let (len, n) = (archive.len(), rustgis_data::zip_range::TAIL as usize);
                let part = &archive[len - n..];
                let _ = write!(
                    stream,
                    "HTTP/1.1 206 Partial Content\r\nContent-Length: {n}\r\nContent-Range: bytes {}-{}/{len}\r\nConnection: close\r\n\r\n",
                    len - n,
                    len - 1
                );
                let _ = stream.write_all(part);
            } else {
                let _ = tx.send(());
                held.push(stream);
            }
        }
    });
    let s = world();
    let p = json!({"url": format!("{base}/scenes.zip"), "layer": "d/scene.tif", "bbox": BOX});
    let window = crate::cmd::layer::window_asked(&s, &p).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let reading = {
        let stop = stop.clone();
        std::thread::spawn(move || crate::cmd::layer::read_cog_window_until(&window, &stop).err())
    };
    // Cancel once the member's local header is asked for, and not answered.
    rx.recv_timeout(std::time::Duration::from_secs(30)).expect("local header requested");
    assert_eq!(asked.load(Ordering::SeqCst), 2);
    stop.store(true, Ordering::SeqCst);
    let e = reading.join().unwrap().expect("stopped");
    assert!(e.contains(crate::render::rustgis_tiles::cog::STOPPED), "{e}");
    assert!(s.map().layer_by_name("scene").is_none());
}

/// A server that doesn't answer ranges can't give a window of a member: refused, saying so, after
/// asking for the archive's last octets alone: by their count, then by their place.
#[test]
fn a_window_of_a_zip_needs_ranges() {
    let (archive, _) = zipped_cog(false);
    let (len, tail) = (archive.len() as u64, rustgis_data::zip_range::TAIL);
    let zipped = serve(archive, false);
    let mut s = world();
    let url = format!("{}/scenes.zip", zipped.base);
    let e = s.run("layer.addUrl", &json!({"url": url, "layer": "d/scene.tif", "bbox": BOX})).unwrap_err();
    assert_eq!(e, format!("{url}: the server doesn't answer byte-range requests: leave out \"bbox\" to read the whole member"));
    assert!(s.map().layer_by_name("scene").is_none());
    // Only the archive's last octets were asked for. The server answers 200 with the whole file, so
    // this test can't show what was read (what the server wrote doesn't say: the system takes the
    // rest of a refused answer into its buffers until the connection closes, all of it on a busy
    // machine, #5216). That a whole answer is read no further than asked is checked in
    // `rustgis_tiles::cache` (`the_last_bytes_answered_whole_read_no_further_than_asked`).
    let asked = zipped.ranges.lock().unwrap().clone();
    assert_eq!(asked, [format!("-{tail}"), format!("{}-{}", len - tail, len - 1)]);
}

/// A member's GeoTIFF whose tiles lie past its own octets (cut short in the zip) is refused, not
/// read from the member after it.
#[test]
fn a_window_of_a_zip_reads_nothing_past_its_member() {
    let cog = rustgis_data::raster::cog::example(1024, 256);
    let cut = &cog[..cog.len() / 8];
    let archive = zip(&[("filler.bin", &noise(FILLER), false), ("d/scene.tif", cut, false), ("after.bin", &cog, false)]);
    let zipped = serve(archive, true);
    let mut s = world();
    let url = format!("{}/scenes.zip", zipped.base);
    let e = s.run("layer.addUrl", &json!({"url": url, "layer": "d/scene.tif", "bbox": BOX})).unwrap_err();
    assert!(e.contains("past the end of the GeoTIFF in the archive"), "{e}");
    assert!(s.map().layer_by_name("scene").is_none());
}

/// An archive replaced between reads (another ETag) is said to have changed, and the next window
/// finds the member again in the archive as it is now, where it lies elsewhere.
#[test]
fn a_window_of_a_replaced_zip_finds_its_member_again() {
    let cog = rustgis_data::raster::cog::example(1024, 256);
    let old = zip(&[("filler.bin", &noise(FILLER), false), ("d/scene.tif", &cog, false)]);
    let new = zip(&[("filler.bin", &noise(FILLER + 4_096), false), ("d/scene.tif", &cog, false)]);
    // The archive's last octets and the member's local header from the old one; then the new.
    let zipped = serve_versions(old, Some((new, 2)), true, Some(2));
    let plain = serve(cog, true);
    let mut s = world();
    let url = format!("{}/scenes.zip", zipped.base);
    let e = s.run("layer.addUrl", &json!({"url": url, "layer": "d/scene.tif", "bbox": BOX})).unwrap_err();
    assert!(
        e.ends_with("the remote GeoTIFF changed or was reopened while it was read; add the source again from its web address or saved S3 connection and run the query again"),
        "{e}"
    );
    s.run("layer.addUrl", &json!({"url": url, "layer": "d/scene.tif", "bbox": BOX})).unwrap();
    s.run("layer.addUrl", &json!({"url": format!("{}/scene.tif", plain.base), "bbox": BOX, "name": "Alone"})).unwrap();
    let (w, a) = (window_raster(&s, "scene"), window_raster(&s, "Alone"));
    assert_eq!((w.width, w.height, w.value(0, 10, 5)), (a.width, a.height, a.value(0, 10, 5)));
    let asked = zipped.ranges.lock().unwrap().clone();
    let header_len = rustgis_data::zip_range::Stored::HEADER as usize + "d/scene.tif".len();
    let header = format!("{0}-{1}", FILLER + 4_096 + 40, FILLER + 4_096 + 40 + header_len - 1);
    assert!(asked.contains(&header), "the new archive's local header: {asked:?}");
}

/// A hostile ZIP64 archive whose member's local-header offset is near `u64::MAX` is refused without
/// panicking or fetching a local header.
#[test]
fn a_window_of_a_zip_refuses_overflowing_zip64_offset() {
    let (plain, _) = zipped_cog(false);
    let mut wide = zip64(&plain);
    let record = wide.len() - 22 - 20 - 56;
    let central = u64::from_le_bytes(wide[record + 48..record + 56].try_into().unwrap()) as usize;
    let second = central + 46 + "filler.bin".len() + 28;
    assert_eq!(u32::from_le_bytes(wide[second..second + 4].try_into().unwrap()), 0x0201_4B50);
    let block = second + 46 + "d/scene.tif".len();
    wide[block + 20..block + 28].copy_from_slice(&(u64::MAX - 5).to_le_bytes());
    let zipped = serve(wide, true);
    let mut s = world();
    let url = format!("{}/scenes.zip", zipped.base);
    let e = s.run("layer.addUrl", &json!({"url": url, "layer": "d/scene.tif", "bbox": BOX})).unwrap_err();
    assert!(e.contains("a damaged directory"), "{e}");
    assert_eq!(*zipped.ranges.lock().unwrap(), [format!("-{}", rustgis_data::zip_range::TAIL)]);
    assert!(s.map().layer_by_name("scene").is_none());
}

/// An archive replaced between the tail read and the local-header read fails as changed and an
/// immediate retry reads the replacement without waiting out the failure cache.
#[test]
fn a_window_of_a_zip_retries_after_change_during_placement() {
    let cog = rustgis_data::raster::cog::example(1024, 256);
    let old = zip(&[("filler.bin", &noise(FILLER), false), ("d/scene.tif", &cog, false)]);
    let new = zip(&[("filler.bin", &noise(FILLER + 4_096), false), ("d/scene.tif", &cog, false)]);
    // The archive's last octets from the old one; the local header and everything after from the new.
    let zipped = serve_versions(old, Some((new, 1)), true, Some(1));
    let mut s = world();
    let url = format!("{}/scenes.zip", zipped.base);
    let e = s.run("layer.addUrl", &json!({"url": url, "layer": "d/scene.tif", "bbox": BOX})).unwrap_err();
    assert!(e.ends_with("the archive changed while the GeoTIFF in it was read: read it again"), "{e}");
    s.run("layer.addUrl", &json!({"url": url, "layer": "d/scene.tif", "bbox": BOX})).unwrap();
    assert_eq!(window_raster(&s, "scene").width, 256);
}

/// A zip member whose name contains spaces or `#` is accepted (member name whitespace does not
/// trip URL validation) and keeps those characters in its default layer name.
#[test]
fn a_window_of_a_zip_member_with_space_and_hash_in_name() {
    let cog = rustgis_data::raster::cog::example(1024, 256);
    let member = "folder/my scene#1.tif";
    let archive = zip(&[("filler.bin", &noise(FILLER), false), (member, &cog, false)]);
    let zipped = serve(archive, true);
    let mut s = world();
    let url = format!("{}/scenes.zip", zipped.base);
    s.run("layer.addUrl", &json!({"url": url, "layer": member, "bbox": BOX})).unwrap();
    assert_eq!(window_raster(&s, "my scene#1").width, 256);
}
