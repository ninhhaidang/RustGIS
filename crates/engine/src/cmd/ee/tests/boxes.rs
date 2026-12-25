//! `ee.add` with `bbox`: a box of the asset read as a raster layer (#3368).

use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};

use super::*;
use crate::render::rustgis_tiles::ee_pixels;

/// The parameters of a box of SRTM read as a raster: 3 × 2 cells of 0.1°.
fn boxed() -> Value {
    json!({"asset": "USGS/SRTMGL1_003", "bands": ["elevation"], "bbox": [10, 20, 10.3, 20.2], "cellSize": 0.1, "min": 0, "max": 4000, "name": "Relief"})
}

/// What Earth Engine answers for [`boxed`]: a GeoTIFF whose cell at column `c` and row `r` holds
/// `c * 10 + r`.
fn answer() -> Vec<u8> {
    let data = (0..2).flat_map(|r| (0..3).map(move |c| (c * 10 + r) as f32)).collect();
    let transform = GeoTransform { origin_x: 10.0, origin_y: 20.2, pixel_width: 0.1, pixel_height: -0.1 };
    let wgs84 = Crs::from_epsg(4326).unwrap();
    geotiff::write_all(&Raster::new("t", 3, 2, vec![data], transform, wgs84, None, ColorHint::Gray, "Float32").unwrap()).unwrap()
}

/// A mock Earth Engine on 127.0.0.1 answering one request with `body` as a file; the request goes
/// to the receiver.
fn earth_engine_file(body: Vec<u8>) -> (String, std::sync::mpsc::Receiver<String>) {
    use std::io::Write;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let mut answer =
        format!("HTTP/1.1 200 OK\r\nContent-Type: image/tiff\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).into_bytes();
    answer.extend_from_slice(&body);
    let (sent, received) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let _ = sent.send(read_request(&mut stream));
                let _ = stream.write_all(&answer);
            }
        })
        .unwrap();
    (format!("http://{addr}"), received)
}

/// The notice says how a box was read, and how masked cells may come only when Earth Engine's
/// answer gives no no-data value.
#[test]
fn a_box_s_notice_says_masked_cells_only_without_a_no_data_value() {
    let read = "Relief: 2048 × 1536 cells of 0.00025° read from Earth Engine (requests: 2), counted against the project's quota. The project keeps these cells and what they were read from, never the sign-in: reopened, it doesn't ask Earth Engine again.";
    assert_eq!(box_note("Relief", (2048, 1536, 0.00025), 2, false).english(), read);
    assert_eq!(
        box_note("Relief", (2048, 1536, 0.00025), 2, true).english(),
        format!(
            "{read} Earth Engine's answer gives no no-data value, so cells it masks may come as 0: unmask the image to another value in Earth Engine to tell them apart."
        )
    );
}

/// Each parameter of a box is refused with what it takes, before any request.
#[test]
fn a_box_s_parameters_are_refused_with_what_they_take() {
    let _turn = one_at_a_time();
    let _ = ee_auth::sign_out();
    let with = |extra: Value| {
        let mut p = boxed();
        for (k, v) in extra.as_object().unwrap() {
            p[k] = v.clone();
        }
        add_refusal(p)
    };
    let cell =
        "[error.invalid-parameter] with bbox, cellSize is the size of the raster's cells in degrees, above 0 (such as 0.00025, about 28 m)";
    for junk in [json!(null), json!(false), json!(0), json!(-1), json!("0.1"), json!([0.1])] {
        assert_eq!(with(json!({"cellSize": junk})), cell, "{junk}");
    }
    assert_eq!(
        with(json!({"cellSize": 1e20})),
        "[error.invalid-parameter] cellSize (100000000000000000000°) is larger than the box (0.3° × 0.2°): give a smaller one"
    );
    assert_eq!(
        add_refusal(json!({"asset": "USGS/SRTMGL1_003", "cellSize": 30})),
        "[error.invalid-parameter] cellSize goes with bbox, the box read as a raster: give bbox too, or leave cellSize out"
    );
    let need = "[error.invalid-parameter] bbox is [west, south, east, north] in degrees, or \"view\"";
    for junk in [json!(false), json!(7), json!("box"), json!([0, 0, 1]), json!([1, 0, 0, 1]), json!([0, 0, 1, 91]), json!([0, "0", 1, 1])] {
        assert_eq!(with(json!({"bbox": junk})), need, "{junk}");
    }
    let bands = "[error.invalid-parameter] with bbox, bands names the bands to read, one or more (a list of text without spaces or commas, such as [\"elevation\"], or one text with commas, \"B4,B3,B2\"): each request's size is worked out from them";
    for junk in [json!(null), json!(false), json!([]), json!(["a b"]), json!([1]), json!("B4,,B2")] {
        assert_eq!(with(json!({"bands": junk})), bands, "{junk}");
    }
    assert_eq!(
        with(json!({"palette": ["0000ff"]})),
        "[error.invalid-parameter] palette doesn't go with bbox: the raster is drawn with the app's own colour ramps (raster.symbology); leave palette out"
    );
    assert_eq!(
        with(json!({"bbox": [0, 0, 10, 10], "cellSize": 0.0001})),
        "[error.invalid-parameter] the box is 100000 × 100000 cells of 1 band(s), 10000000000 values: more than the 64000000 one read takes; take a smaller box or a larger cellSize"
    );
    // Good parameters, four bands among them: the sign-in is what's missing.
    assert_eq!(with(json!({})), "sign in to Earth Engine first (ee.signIn)");
    assert_eq!(with(json!({"bands": "B1, B2,B3,B4", "min": null, "max": null})), "sign in to Earth Engine first (ee.signIn)");
}

/// A box is asked for as a grid of the box with the session's token, and added as a raster layer
/// with its stretch; the project keeps its cells, never the token or Earth Engine's address, and
/// reopened it reads them without asking Earth Engine.
#[test]
fn a_box_is_read_as_a_raster_the_project_keeps() {
    let _turn = one_at_a_time();
    let (base, asked) = earth_engine_file(answer());
    ee_maps::set_test_api(Some(&base));
    signed_in(None);
    let mut s = Session::new(crate::Project::default());
    let added = s.run("ee.add", &boxed());
    let request = asked.recv_timeout(std::time::Duration::from_secs(10)).expect("the mock Earth Engine got a request");
    // Signed out first: no request with its token goes to Google in between.
    let _ = ee_auth::sign_out();
    ee_maps::set_test_api(None);
    let added = added.unwrap();
    assert_eq!(added["read"], json!({"columns": 3, "rows": 2, "cellSize": 0.1, "requests": 1}));
    let (head, body) = request.split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("POST /v1/projects/earthengine-public/assets/USGS/SRTMGL1_003:getPixels HTTP/1.1"), "{head}");
    assert!(head.to_ascii_lowercase().contains("authorization: bearer ee-token"), "{head}");
    assert!(head.to_ascii_lowercase().contains("x-goog-user-project: my-ee-project"), "{head}");
    let grid = ee_pixels::plan([10.0, 20.0, 10.3, 20.2], 0.1, vec!["elevation".into()]).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(body).unwrap(),
        serde_json::from_str::<Value>(&ee_pixels::pixels_request(&ee_maps::Image::Asset("USGS/SRTMGL1_003".into()), &grid, &grid.tiles[0]))
            .unwrap()
    );
    let layer = s.map().layers.last().unwrap();
    let layer_id = layer.id;
    assert_eq!(layer.name, "Relief");
    let shown = layer.raster.as_ref().unwrap();
    assert!(
        matches!(shown.style.stretch, rustgis_map::raster::Stretch::Custom { min, max, .. } if min == 0.0 && max == 4000.0),
        "{:?}",
        shown.style.stretch
    );
    let r = shown.preview_ok("test fixture").unwrap();
    assert_eq!((r.width, r.height, r.bands[0].name.as_str()), (3, 2, "elevation"));
    assert_eq!(r.bands[0].data, [0.0, 10.0, 20.0, 1.0, 11.0, 21.0]);
    let note = "Relief: 3 × 2 cells of 0.1° read from Earth Engine (requests: 1), counted against the project's quota. The project keeps these cells and what they were read from, never the sign-in: reopened, it doesn't ask Earth Engine again. Earth Engine's answer gives no no-data value, so cells it masks may come as 0: unmask the image to another value in Earth Engine to tell them apart.";
    assert!(s.notices.iter().any(|n| n.text == note), "{:?}", s.notices);

    // Where the cells came from is kept by ee.add's own parameters, so it can be run again.
    let source = s.run("raster.info", &json!({"layer": layer_id})).unwrap()["earthEngine"].clone();
    let asked = json!({"asset": "USGS/SRTMGL1_003", "bands": ["elevation"], "min": 0.0, "max": 4000.0, "bbox": [10.0, 20.0, 10.3, 20.2], "cellSize": 0.1});
    assert_eq!(source, asked);

    let saved = serde_json::to_string(&s.project).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&saved).unwrap()["requires"], json!(["earth-engine-source"]));
    assert!(!saved.contains("ee-token") && !saved.contains(&base) && !saved.contains("getPixels"));
    let mut restored: crate::Project = serde_json::from_str(&saved).unwrap();
    let reopened = restored.maps[0].layers.last_mut().unwrap().raster.as_mut().unwrap();
    reopened.reload().unwrap();
    assert_eq!(json!(reopened.earth_engine), asked);
    assert_eq!(reopened.preview_ok("test fixture").unwrap().bands[0].data, [0.0, 10.0, 20.0, 1.0, 11.0, 21.0]);
}

/// The box is read off the window's thread even when no session was kept then; Cancel there leaves
/// no layer and sends no request.
#[test]
fn a_box_is_never_read_on_the_window_thread_and_cancel_adds_nothing() {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    let _turn = one_at_a_time();
    let _ = ee_auth::sign_out();
    let (base, asked) = earth_engine_file(answer());
    ee_maps::set_test_api(Some(&base));
    let mut s = Session::new(crate::Project::default());
    let context = super::super::super::reads::ReadContext { command: "ee.add", name: "Add Earth Engine Layer", native: true };
    // The worker, before any sign-in.
    let work = prepare_add(&mut s, &boxed(), context).unwrap().work.expect("the box is read ahead");
    let ready = work.run_here().unwrap();
    signed_in(None);
    let result = super::super::super::reads::placing(&mut s, Some(ready), |s| s.run("ee.add", &boxed()));
    assert_eq!(result.unwrap_err(), "sign in to Earth Engine first (ee.signIn)");

    // Signed in, the worker cancelled before its first request.
    let context = super::super::super::reads::ReadContext { command: "ee.add", name: "Add Earth Engine Layer", native: true };
    let work = prepare_add(&mut s, &boxed(), context).unwrap().work.expect("the box is read ahead");
    let ready = {
        let _probe = rustgis_data::progress::also_stop_when(Arc::new(AtomicBool::new(true)));
        work.run_here().unwrap()
    };
    let cancelled = super::super::super::reads::placing(&mut s, Some(ready), |s| s.run("ee.add", &boxed()));
    // The mock answers its first connection: ours, unless Earth Engine was asked before it.
    let mut probe = std::net::TcpStream::connect(base.trim_start_matches("http://")).unwrap();
    std::io::Write::write_all(&mut probe, b"PROBE / HTTP/1.1\r\n\r\n").unwrap();
    let reached =
        !asked.recv_timeout(std::time::Duration::from_secs(10)).expect("the mock Earth Engine got a request").starts_with("PROBE ");
    // Signed out first: no request with its token goes to Google in between.
    let _ = ee_auth::sign_out();
    ee_maps::set_test_api(None);
    assert!(cancelled.is_err(), "{cancelled:?}");
    assert!(!reached, "Earth Engine was asked");
    assert!(s.map().layers.iter().all(|l| l.raster.is_none()));
}

/// A scoped box with an explicit range needs no second command approval to set its stretch.
#[test]
fn an_approved_box_applies_its_stretch() {
    use crate::policy::{Call, Outcome};
    let _turn = one_at_a_time();
    let (base, _asked) = earth_engine_file(answer());
    ee_maps::set_test_api(Some(&base));
    signed_in(None);
    let mut s = Session::new(crate::Project::default());
    let call = Call::command("ee.add", boxed()).with_request("box");
    let Outcome::NeedsApproval(pending) = s.review(&assistant_scope(), &call) else {
        panic!("expected approval for a scoped box");
    };
    let added = s.run_permitted(assistant_scope(), pending.allow(), &call);
    let _ = ee_auth::sign_out();
    ee_maps::set_test_api(None);
    added.unwrap();
    let shown = s.map().layers.last().unwrap().raster.as_ref().unwrap();
    assert!(matches!(shown.style.stretch, rustgis_map::raster::Stretch::Custom { min, max, .. } if min == 0.0 && max == 4000.0));
}
