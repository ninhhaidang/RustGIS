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
/// given; the project keeps it with the layer, and the note says so.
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
        assert!(s.notices.iter().any(|n| n.text.contains("its address and its expression, with the asset IDs")), "{:?}", s.notices);
        let kept = s.map().tiles.last().unwrap().earth_engine.clone().unwrap();
        assert_eq!(serde_json::from_str::<Value>(kept.expression.as_ref().unwrap()).unwrap(), graph());
        assert_eq!((kept.min, kept.max), (Some(0.0), Some(1.0)));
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

/// A reopened project's layer, computed or a stored image, its map expired, is given a new one made
/// from what it keeps, drawn as before, and stays where and as it was; Undo gives the old one back.
#[test]
fn a_reopened_layer_s_map_is_made_again() {
    renewed(json!({"expression": graph(), "min": 0, "max": 1, "palette": ["000000", "ffffff"], "name": "High"}));
    renewed(json!({"asset": "USGS/SRTMGL1_003", "bands": ["elevation"], "min": 0, "max": 4000, "name": "High"}));
}

fn renewed(p: Value) {
    let (s, added, first) = run(&p, "200 OK", r#"{"name":"projects/my-ee-project/maps/old"}"#);
    added.unwrap();
    let mut project: crate::Project = serde_json::from_str(&serde_json::to_string(&s.project).unwrap()).unwrap();
    project.maps[0].tiles[0].opacity = 0.5;
    let _turn = one_at_a_time();
    let (base, asked) = earth_engine("200 OK", r#"{"name":"projects/my-ee-project/maps/new"}"#);
    ee_maps::set_test_api(Some(&base));
    signed_in(None);
    let mut s = Session::new(project);
    let renewed = s.run("ee.renew", &json!({}));
    let _ = ee_auth::sign_out();
    ee_maps::set_test_api(None);
    assert_eq!(renewed.unwrap()["map"], "projects/my-ee-project/maps/new");
    let second = asked.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
    let body = |r: &str| serde_json::from_str::<Value>(r.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(body(&first), body(&second));
    let layer = &s.map().tiles[0];
    assert_eq!((layer.name.as_str(), layer.opacity), ("High", 0.5));
    assert!(layer.url.ends_with("/maps/new/tiles/{z}/{x}/{y}"), "{}", layer.url);
    s.run("edit.undo", &json!({})).unwrap();
    assert!(s.map().tiles[0].url.ends_with("/maps/old/tiles/{z}/{x}/{y}"));
}

/// Which layer is renewed must be clear, and what a project's file keeps is checked as `ee.add`'s
/// parameters are, before any request.
#[test]
fn renewing_needs_one_earth_engine_layer_and_checks_what_it_keeps() {
    use rustgis_map::tiles::{TileKind, TileLayer};
    let _turn = one_at_a_time();
    let _ = ee_auth::sign_out();
    let mut s = Session::new(crate::Project::default());
    let mut refused = |tiles: Vec<TileLayer>, p: Value| {
        s.map_mut().tiles = tiles;
        s.run("ee.renew", &p).unwrap_err()
    };
    let layer = |name: &str, expression: Option<&str>| {
        let source = expression.map(|e| EarthEngineSource { expression: Some(e.into()), ..Default::default() });
        TileLayer {
            earth_engine: source.map(Arc::new),
            ..TileLayer::new(name, TileKind::Raster, "https://earthengine.googleapis.com/v1/projects/p-12345/maps/m/tiles/{z}/{x}/{y}")
        }
    };
    let good = graph().to_string();
    assert_eq!(
        refused(vec![layer("A", None)], json!({})),
        "the map has no Earth Engine tile layer that can be renewed: add one with ee.add"
    );
    assert_eq!(
        refused(vec![layer("A", None)], json!({"name": "A"})),
        "'A' keeps no Earth Engine image to renew it from (one added by an earlier RustGIS doesn't): add it again with ee.add"
    );
    // One picked without what it shows isn't passed over for another.
    let mut picked = layer("A", None);
    picked.selected = true;
    assert!(refused(vec![picked, layer("B", Some(&good))], json!({})).starts_with("'A' keeps no Earth Engine image"));
    // One named wrongly isn't taken for the picked one.
    let mut picked = layer("A", Some(&good));
    picked.selected = true;
    for named in [json!({"index": "first"}), json!({"name": 3}), json!({"id": [1]})] {
        assert!(refused(vec![picked.clone()], named.clone()).contains("index is a whole number"), "{named}");
    }
    let two = || vec![layer("A", Some(&good)), layer("B", Some(&good))];
    let mut shared = two();
    shared[0].name = "b".into();
    for tile in &mut shared {
        tile.id = "shared".into();
    }
    for selector in [json!({"name": "B"}), json!({"id": "shared"})] {
        assert!(refused(shared.clone(), selector).contains("several tile layers match"));
    }
    assert_eq!(refused(shared, json!({"index": 1})), "sign in to Earth Engine first (ee.signIn)");
    assert_eq!(refused(two(), json!({})), "the map has several Earth Engine tile layers: give the name or index of one");
    assert_eq!(refused(two(), json!({"name": "B"})), "sign in to Earth Engine first (ee.signIn)");
    assert!(refused(vec![layer("A", Some("{}"))], json!({})).starts_with(&format!("[error.invalid-parameter] {EXPRESSION}")));
    let mut bad_asset = layer("A", None);
    bad_asset.earth_engine = Some(Arc::new(EarthEngineSource { asset: Some("bad asset id".into()), ..Default::default() }));
    assert!(refused(vec![bad_asset], json!({})).contains("isn't an Earth Engine asset ID"));
    let mut bad_bands = layer("A", None);
    bad_bands.earth_engine = Some(Arc::new(EarthEngineSource {
        asset: Some("USGS/SRTMGL1_003".into()),
        bands: vec!["B1".into(), "B2".into()],
        ..Default::default()
    }));
    assert!(refused(vec![bad_bands], json!({})).starts_with(&format!("[error.invalid-parameter] {BANDS}")));
}

/// A map made ahead goes to the layer it was asked for, though another that shows the same is
/// picked by then, and to none when that layer was changed or removed meanwhile.
#[test]
fn a_map_made_ahead_goes_only_to_the_layer_it_was_asked_for() {
    let made = r#"{"name":"projects/my-ee-project/maps/old"}"#;
    let (s, added, _) = run(&json!({"expression": graph(), "name": "A"}), "200 OK", made);
    added.unwrap();
    let saved = serde_json::to_string(&s.project).unwrap();
    // The new map, asked for by the first of two layers that show the same, lands after `change`.
    let landing = |change: &dyn Fn(&mut Vec<rustgis_map::TileLayer>)| {
        let mut project: crate::Project = serde_json::from_str(&saved).unwrap();
        let mut twin: crate::Project = serde_json::from_str(&saved).unwrap();
        twin.maps[0].tiles[0].name = "B".into();
        let mut tiles = twin.maps[0].tiles.split_off(0);
        project.maps[0].tiles.append(&mut tiles);
        project.maps[0].tiles[0].selected = true;
        let _turn = one_at_a_time();
        let (base, _asked) = earth_engine("200 OK", r#"{"name":"projects/my-ee-project/maps/new"}"#);
        ee_maps::set_test_api(Some(&base));
        signed_in(None);
        let mut s = Session::new(project);
        let context = super::super::super::reads::ReadContext { command: "ee.renew", name: "Renew Earth Engine Layer", native: true };
        let work = prepare_renew(&mut s, &json!({}), context).unwrap().work.expect("the map is asked for ahead");
        let ready = work.run_here().unwrap();
        change(&mut s.map_mut().tiles);
        let result = super::super::super::reads::placing(&mut s, Some(ready), |s| s.run("ee.renew", &json!({})));
        let _ = ee_auth::sign_out();
        ee_maps::set_test_api(None);
        let renewed: Vec<String> = s.map().tiles.iter().filter(|t| t.url.contains("/maps/new/")).map(|t| t.name.clone()).collect();
        (result, renewed)
    };
    let (result, renewed) = landing(&|tiles| {
        tiles.reverse();
        tiles[0].selected = true;
        tiles[1].selected = false;
    });
    assert_eq!((result.unwrap()["name"].clone(), renewed), (json!("A"), vec!["A".to_string()]));
    let gone = "the layer was changed or removed while Earth Engine made its map, which isn't used: renew it again";
    let (result, renewed) = landing(&|tiles| drop(tiles.remove(0)));
    assert_eq!((result.unwrap_err().as_str(), renewed.len()), (gone, 0));
    let (result, renewed) = landing(&|tiles| {
        let shown = EarthEngineSource::clone(tiles[0].earth_engine.as_ref().unwrap());
        tiles[0].earth_engine = Some(Arc::new(EarthEngineSource { min: Some(0.0), max: Some(9.0), ..shown }));
    });
    assert_eq!((result.unwrap_err().as_str(), renewed.len()), (gone, 0));
}

/// The user's listing gives what a layer shows, by ee.add's parameters; the one the Assistant and
/// agents read says only that it is computed, not the asset IDs and places in the expression.
#[test]
fn listings_for_agents_leave_the_expression_out() {
    use crate::render::rustgis_tiles::status;
    // Other tests clear the process-wide fetch status.
    if crate::tests::isolate_process_test("cmd::ee::tests::expressions::listings_for_agents_leave_the_expression_out") {
        return;
    }
    let made = r#"{"name":"projects/my-ee-project/maps/m-9"}"#;
    let (mut s, added, _) = run(&json!({"expression": graph()}), "200 OK", made);
    added.unwrap();
    s.map_mut().tiles[0].error = Some("failed to fetch private-asset".into());
    let mine = s.run("map.tiles", &json!({})).unwrap().to_string();
    assert!(mine.contains("USGS/SRTMGL1_003") && mine.contains("private-asset"), "{mine}");
    let (restricted, _) = crate::cmd::tiles::list_without_archive_metadata(&s, true);
    assert_eq!(restricted[0]["error"], "Earth Engine tile request failed");
    assert!(!restricted.to_string().contains("private-asset"));
    let project = s.run("info.project", &json!({})).unwrap().to_string();
    assert!(!project.contains("private-asset"), "{project}");
    assert!(!project.contains("USGS/SRTMGL1_003") && project.contains(r#""earthEngine":{"image":"computed"}"#), "{project}");

    s.map_mut().tiles[0].error = None;
    let spec = crate::render::tile_spec(&s.map().tiles[0]);
    for (reason, expected) in [
        ("failed to fetch private-asset", "Earth Engine tile request failed"),
        (ee_maps::MAP_GONE, ee_maps::MAP_GONE),
        (ee_maps::TILE_REFUSED, ee_maps::TILE_REFUSED),
        (ee_maps::EXPIRED, ee_maps::EXPIRED),
        (ee_maps::NOT_SIGNED_IN, ee_maps::NOT_SIGNED_IN),
        (ee_maps::REFUSED, ee_maps::REFUSED),
        (ee_maps::SIGN_IN_CHANGED, ee_maps::SIGN_IN_CHANGED),
    ] {
        s.map_mut().tiles[0].error = Some(reason.into());
        let (restricted, _) = crate::cmd::tiles::list_without_archive_metadata(&s, true);
        assert_eq!(restricted[0]["error"], expected);

        // A layer with a blocking error doesn't draw or report a fetch failure.
        s.map_mut().tiles[0].error = None;
        status::record_tiles_failed(&spec, reason, 2, 0);
        let (restricted, _) = crate::cmd::tiles::list_without_archive_metadata(&s, true);
        assert_eq!(restricted[0]["fetchError"], expected);
    }
}

/// An approval for an Earth Engine request is bound to the active Earth Engine sign-in, and scoped renewal
/// failures hide saved asset IDs and Earth Engine error details just as scoped listings do.
#[test]
fn earth_engine_approval_binds_the_sign_in_and_scoped_errors_hide_saved_source() {
    use crate::policy::{Call, Outcome};
    use rustgis_map::tiles::{TileKind, TileLayer};

    let scope = assistant_scope;
    let _turn = one_at_a_time();
    let mut tile = TileLayer::new(
        "Private",
        TileKind::Raster,
        "https://earthengine.googleapis.com/v1/projects/my-ee-project/maps/old/tiles/{z}/{x}/{y}",
    );
    tile.earth_engine =
        Some(Arc::new(EarthEngineSource { asset: Some("projects/secret-proj/assets/private_dem".into()), ..Default::default() }));
    let mut s = Session::new(crate::Project::default());
    s.map_mut().tiles = vec![tile.clone()];

    // An approval granted under one sign-in must not run after switching to another sign-in.
    signed_in(None);
    // Even when called directly, the shared add/composite preparation must fail closed
    // without an admitted identity. No worker should get the current account by default.
    let p = json!({"asset": "USGS/SRTMGL1_003"});
    let r = request(&p).unwrap();
    let refusal = s.with_scope(scope(), |s| work(s, &p, &r).err()).unwrap();
    assert_eq!(refusal.as_deref(), Some(ee_maps::SIGN_IN_CHANGED));

    for (id, params) in [
        ("ee.add", json!({"asset": "USGS/SRTMGL1_003"})),
        ("ee.composite", json!({"collection": "COPERNICUS/S2", "start": "2024-06-01", "end": "2024-07-01"})),
        ("ee.renew", json!({"name": "Private"})),
    ] {
        let call = Call::command(id, params).with_request("req-1");
        let Outcome::NeedsApproval(pending) = s.review(&scope(), &call) else {
            panic!("expected approval for scoped {id}");
        };
        let permit = pending.allow();
        let admitted = sign_in_identity(ee_auth::SignIn::now().as_ref());
        let _ = ee_auth::sign_out();
        // Also exercise the narrower race after dispatch has already compared the plans.
        assert_eq!(checked_account(&admitted).unwrap_err(), ee_maps::SIGN_IN_CHANGED);
        let err = s.run_permitted(scope(), permit, &call).unwrap_err();
        assert!(err.message().contains("changed"), "signing out must invalidate {id} permit: {}", err.message());
        signed_in(None);
        assert_eq!(checked_account(&admitted).unwrap_err(), ee_maps::SIGN_IN_CHANGED);
        assert_eq!(checked_account(&Value::Null).unwrap_err(), ee_maps::SIGN_IN_CHANGED);

        // A fresh approval with the same sign-in reaches the map endpoint.
        let mut s = Session::new(crate::Project::default());
        s.map_mut().tiles = vec![tile.clone()];
        let (base, asked) = earth_engine("200 OK", r#"{"name":"projects/my-ee-project/maps/m-9"}"#);
        ee_maps::set_test_api(Some(&base));
        let Outcome::NeedsApproval(pending) = s.review(&scope(), &call) else {
            panic!("expected fresh approval for {id}");
        };
        let result = s.run_permitted(scope(), pending.allow(), &call);
        ee_maps::set_test_api(None);
        result.unwrap();
        assert!(asked.try_recv().unwrap().contains("/projects/my-ee-project/maps"));
    }

    // A scoped caller must not see a quoted saved asset ID in validation errors.
    s.map_mut().tiles[0].earth_engine =
        Some(Arc::new(EarthEngineSource { asset: Some("projects/secret-proj/assets/bad id".into()), ..Default::default() }));
    let bad_call = Call::command("ee.renew", json!({"name": "Private"})).with_request("req-2");
    let bad_permit = match s.review(&scope(), &bad_call) {
        Outcome::NeedsApproval(pending) => pending.allow(),
        Outcome::Allowed => panic!("expected approval for scoped ee.renew, got Allowed"),
        Outcome::Refused(why) => panic!("expected approval for scoped ee.renew, got Refused({why})"),
    };
    let err = s.run_permitted(scope(), bad_permit, &bad_call).unwrap_err();
    assert!(!err.message().contains("secret-proj") && !err.message().contains("bad id"), "{}", err.message());

    // A scoped caller must not see a provider error message echoing the saved asset ID.
    s.map_mut().tiles[0].earth_engine =
        Some(Arc::new(EarthEngineSource { asset: Some("projects/secret-proj/assets/private_dem".into()), ..Default::default() }));
    let (base, _asked) =
        earth_engine("400 Bad Request", r#"{"error":{"message":"Image asset 'projects/secret-proj/assets/private_dem' not found."}}"#);
    ee_maps::set_test_api(Some(&base));
    let fail_call = Call::command("ee.renew", json!({"name": "Private"})).with_request("req-3");
    let fail_permit = match s.review(&scope(), &fail_call) {
        Outcome::NeedsApproval(pending) => pending.allow(),
        Outcome::Allowed => panic!("expected approval for scoped ee.renew, got Allowed"),
        Outcome::Refused(why) => panic!("expected approval for scoped ee.renew, got Refused({why})"),
    };
    let err = s.run_permitted(scope(), fail_permit, &fail_call).unwrap_err();
    let _ = ee_auth::sign_out();
    ee_maps::set_test_api(None);
    assert!(!err.message().contains("secret-proj") && !err.message().contains("private_dem"), "{}", err.message());
}

#[test]
fn scoped_renewal_tells_the_caller_when_to_sign_in_again() {
    for reason in [ee_maps::EXPIRED, ee_maps::REFUSED] {
        assert_eq!(scoped_renew_error(reason.into(), false), reason);
        let private = format!("{reason} for projects/secret-proj/assets/private_dem");
        assert!(!scoped_renew_error(private, false).contains("secret-proj"));
    }
}
