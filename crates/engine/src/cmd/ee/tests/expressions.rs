//! `ee.add` with `expression`: an image Earth Engine computes (#5550).

use super::*;

/// A computation as `image.serialize()` writes it: the elevation above 1000 m.
fn graph() -> Value {
    json!({"result": "0", "values": {
        "0": {"functionInvocationValue": {"functionName": "Image.gt", "arguments": {
            "image1": {"functionInvocationValue": {"functionName": "Image.load", "arguments": {"id": {"constantValue": "USGS/SRTMGL1_003"}}}},
            "image2": {"functionInvocationValue": {"functionName": "Image.constant", "arguments": {"value": {"constantValue": 1000}}}}}}}}})
}

/// Runs `ee.add` with `p`, signed in to a mock Earth Engine answering `status` and `body`: the
/// session, what the command gave and the request sent.
fn run(p: &Value, status: &str, body: &str) -> (Session, CmdResult, String) {
    let _turn = one_at_a_time();
    let (base, asked) = earth_engine(status, body);
    ee_maps::set_test_api(Some(&base));
    signed_in(None);
    let mut s = Session::new(crate::Project::default());
    let added = s.run("ee.add", p);
    // Signed out first: no request with its token goes to Google in between.
    let _ = ee_auth::sign_out();
    ee_maps::set_test_api(None);
    let request = asked.recv_timeout(std::time::Duration::from_secs(10)).expect("the mock Earth Engine got a request");
    (s, added, request)
}

/// The expression, as text or as the object, is the one Earth Engine is sent, drawn with the look
/// given; the layer's note says the project doesn't keep it.
#[test]
fn an_expression_is_drawn_as_tiles() {
    let made = r#"{"name":"projects/my-ee-project/maps/m-9"}"#;
    for expression in [json!(graph().to_string()), graph()] {
        let (s, added, request) = run(&json!({"expression": expression, "min": 0, "max": 1}), "200 OK", made);
        assert_eq!(added.unwrap()["map"], "projects/my-ee-project/maps/m-9");
        let (head, body) = request.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("POST /v1/projects/my-ee-project/maps?fields=name HTTP/1.1"), "{head}");
        assert_eq!(
            serde_json::from_str::<Value>(body).unwrap(),
            json!({"expression": graph(), "fileFormat": "PNG", "visualizationOptions": {"ranges": [{"min": 0.0, "max": 1.0}]}})
        );
        assert_eq!(s.map().tiles.last().unwrap().name, "Earth Engine image");
        assert!(s.notices.iter().any(|n| n.text.contains("never the sign-in or the expression")), "{:?}", s.notices);
    }
}

/// A box of a computation is asked for in the session's project, the expression with it; Earth
/// Engine's own message is given when it can't compute it, and no layer is added.
#[test]
fn a_box_of_an_expression_is_computed_and_a_failure_says_why() {
    let p = json!({"expression": graph(), "bands": "elevation", "bbox": [10, 20, 10.3, 20.2], "cellSize": 0.1});
    let (s, added, request) = run(&p, "400 Bad Request", r#"{"error":{"code":400,"message":"Computation timed out."}}"#);
    assert_eq!(added.unwrap_err(), "Earth Engine answered HTTP 400: Computation timed out.");
    assert!(s.map().layers.iter().all(|l| l.raster.is_none()));
    let (head, body) = request.split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("POST /v1/projects/my-ee-project/image:computePixels HTTP/1.1"), "{head}");
    let body = serde_json::from_str::<Value>(body).unwrap();
    assert_eq!((&body["expression"], &body["bandIds"]), (&graph(), &json!(["elevation"])));
    assert_eq!(body["grid"]["dimensions"], json!({"width": 3, "height": 2}));
}

/// The window's thread doesn't read an expression, which may be megabytes: a bad one is found by the
/// work read ahead, and running the command then says so.
#[test]
fn an_expression_is_read_off_the_window_thread() {
    let _turn = one_at_a_time();
    let _ = ee_auth::sign_out();
    let mut s = Session::new(crate::Project::default());
    let p = json!({"expression": "{"});
    let context = super::super::super::reads::ReadContext { command: "ee.add", name: "Add Earth Engine Layer", native: true };
    let work = prepare_add(&mut s, &p, context).unwrap().work.expect("a bad expression is found by the worker");
    let ready = work.run_here().unwrap();
    let said = super::super::super::reads::placing(&mut s, Some(ready), |s| s.run("ee.add", &p)).unwrap_err();
    assert!(said.starts_with(&format!("[error.invalid-parameter] {EXPRESSION}: EOF while parsing")), "{said}");
}

/// What was made under a sign-in replaced since isn't added.
#[test]
fn an_image_made_under_another_sign_in_isnt_added() {
    let _turn = one_at_a_time();
    let (base, _asked) = earth_engine("200 OK", r#"{"name":"projects/my-ee-project/maps/m-1"}"#);
    ee_maps::set_test_api(Some(&base));
    signed_in(None);
    let mut s = Session::new(crate::Project::default());
    let p = json!({"expression": graph()});
    let context = super::super::super::reads::ReadContext { command: "ee.add", name: "Add Earth Engine Layer", native: true };
    let ready = prepare_add(&mut s, &p, context).unwrap().work.expect("the map is made ahead").run_here().unwrap();
    signed_in(None);
    let added = super::super::super::reads::placing(&mut s, Some(ready), |s| s.run("ee.add", &p));
    let _ = ee_auth::sign_out();
    ee_maps::set_test_api(None);
    assert_eq!(added.unwrap_err(), ee_maps::SIGN_IN_CHANGED);
    assert!(s.map().tiles.is_empty());
}

/// Anything but an expression graph is refused with what to give, before any request.
#[test]
fn what_isn_t_an_expression_is_refused() {
    let _turn = one_at_a_time();
    let _ = ee_auth::sign_out();
    let refused = |v: Value| add_refusal(json!({"expression": v}));
    let what = format!("[error.invalid-parameter] {EXPRESSION}");
    for junk in [json!(false), json!(7), json!([])] {
        assert_eq!(refused(junk.clone()), what, "{junk}");
    }
    assert!(refused(json!("image.median()")).starts_with(&format!("{what}: expected value")));
    let long = refused(json!(" ".repeat(ee_maps::MAX_REQUEST + 1)));
    assert!(long.contains("expression is 10000001 bytes of JSON, and Earth Engine takes at most 10000000"), "{long}");
    let legacy = json!({"type": "CompoundValue", "scope": [], "value": {}});
    for junk in [json!({}), legacy, json!({"result": "1", "values": {"0": {}}}), json!({"result": 0, "values": {"0": {}}}), json!("[]")] {
        assert_eq!(refused(junk.clone()), format!("{what}: the JSON has no \"values\" with the one its \"result\" names"), "{junk}");
    }
    assert_eq!(
        add_refusal(json!({"asset": "A/b", "expression": graph()})),
        "[error.invalid-parameter] asset and expression are two ways to say which image: give one of them"
    );
    // A null expression is none, and a good one goes on to the sign-in, which is missing.
    assert_eq!(add_refusal(json!({"asset": "A/b", "expression": null})), "sign in to Earth Engine first (ee.signIn)");
    assert_eq!(refused(graph()), "sign in to Earth Engine first (ee.signIn)");
}
