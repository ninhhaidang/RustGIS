//! Review regressions exercise public admission and ownership without external traffic.
use super::*;
use crate::policy::{AgentAccess, Call, Effect, Effects, Outcome, Revocation, Scope};
use std::sync::Arc;

struct Live;
impl Revocation for Live {
    fn allows(&self, _: Effects) -> bool {
        true
    }
}

/// A live agent whose external access setting is enforced by the normal decision table.
fn agent(access: AgentAccess) -> Scope {
    Scope::agent(access, true, "review-boundaries", None, Arc::new(Live))
}

/// Remembered script approval must bind the coordinate system even at its unchanged origin.
#[test]
fn permission_review_coordinate_points_bind_the_resolved_system() {
    use rustgis_data::raster::Crs;
    use rustgis_data::{Dataset, GeometryType};
    for system in ["map", "Reference"] {
        let mut s = Session::new(crate::Project::default());
        s.run("edit.enable", &json!({"on":true})).unwrap();
        s.run("layer.template", &json!({"template":"points", "name":"Pins"})).unwrap();
        let pins = s.active_layer.unwrap();
        let reference = s.map_mut().add_dataset(Dataset::new("Reference", GeometryType::Point, vec![]));
        let call = Call::script(&format!("edit.addPoint {}\nproject.connections {{}}", json!({"layer":"Pins","x":0,"y":0,"crs":system})));
        let scope = Scope::assistant(2571, Arc::new(Live));
        let Outcome::NeedsApproval(approved) = s.review(&scope, &call) else { panic!("the file-reading script needs review") };
        let remembered = approved.remember().unwrap();
        let Outcome::NeedsApproval(unchanged) = s.review(&scope, &call) else { panic!("unchanged script needs review") };
        assert!(unchanged.covered_by(&remembered));
        if system == "map" {
            s.map_mut().projection = rustgis_map::globe::Projection::Custom("robinson".into());
        } else {
            s.map_mut().layer_mut(reference).unwrap().dataset.crs = Some(Crs::WebMercator);
        }
        let Outcome::NeedsApproval(changed) = s.review(&scope, &call) else { panic!("changed script needs review") };
        assert!(!changed.covered_by(&remembered), "coordinate-system changes invalidate approval: {system}");
        assert!(s.run_remembered(scope, &remembered, &call).is_err());
        assert!(s.map().layer(pins).unwrap().dataset.features.is_empty());
    }
}

#[test]
fn permission_review_authentication_changes_are_reserved() {
    let s = world();
    for (id, params) in [
        ("arcgis.signIn", json!({})),
        ("arcgis.token", json!({"url":"https://auth-review.example.invalid/arcgis/rest/services","token":"RGSYNTH_review_auth"})),
        ("arcgis.signOut", json!({})),
        ("arcgis.cancelSignIn", json!({})),
        ("ee.signIn", json!({"project":"review-project","clientId":"1-review.apps.googleusercontent.com"})),
        ("ee.signOut", json!({})),
        ("ee.cancelSignIn", json!({})),
        ("copernicus.login", json!({"username":"review@example.invalid","password":"RGSYNTH_review_auth"})),
        ("copernicus.logout", json!({})),
    ] {
        let call = Call::command(id, params);
        assert!(matches!(s.review(&agent(AgentAccess::Allow), &call), Outcome::Refused(_)), "{id} is reserved even with external access");
        assert!(
            matches!(s.review(&Scope::assistant(1461, Arc::new(Live)), &call), Outcome::NeedsApproval(_)),
            "{id} needs explicit approval"
        );
        assert!(matches!(s.review(&agent(AgentAccess::Full), &call), Outcome::Allowed), "full native-client access remains explicit");
    }
}

/// A card never shows an exclusion the command would refuse, or one whose reason or layer it
/// couldn't show: the Assistant's, and a connected agent's in a script it asks about for its files
/// (an agent's exclusion alone runs unasked, as its client approved it).
#[test]
fn permission_review_exclusions_are_whole_on_the_card() {
    use crate::policy::AssistantAccess;
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
    let mut s = world();
    let gt = GeoTransform { origin_x: 10.0, origin_y: 42.0, pixel_width: 1.0, pixel_height: -1.0 };
    let grid = Raster::new("Grid", 2, 2, vec![vec![1.0; 4]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    s.map_mut().add_raster("Grid", rustgis_map::RasterLayer::from_path(grid, "grid.tif"));
    let connected = || agent(AgentAccess::Level(AssistantAccess::Ask));
    let alone = |s: &Session, params: &Value| {
        s.review(&Scope::assistant(5245, Arc::new(Live)), &Call::command("attention.exclude", params.clone()))
    };
    let scripted = |s: &Session, params: &Value| {
        s.review(&connected(), &Call::script(&format!("attention.exclude {params}\nproject.connections {{}}")))
    };
    let shape = "00000000000000000000000000000001";
    let good = json!({"layer":"Cities","kind":"geometry-invalid","scope":"feature","fingerprints":[shape],"reason":" surveyed "});
    for outcome in [alone(&s, &good), scripted(&s, &good)] {
        let Outcome::NeedsApproval(pending) = outcome else { panic!("needs approval") };
        let why = &pending.review().why;
        assert!(why.ends_with("the features with 1 shape out of Needs attention and saves this as your reason: surveyed"), "{why}");
    }
    assert!(matches!(s.review(&connected(), &Call::command("attention.exclude", good.clone())), Outcome::Allowed));
    let with = |key: &str, value: Value| {
        let mut params = good.clone();
        params[key] = value;
        params
    };
    for (key, value, said) in [
        ("fingerprints", Value::Null, "fingerprints is required"),
        ("fingerprints", json!(["zz"]), "32 hexadecimal digits"),
        ("reason", json!(" "), "reason is required"),
        ("reason", json!("see https://example.invalid/a?token=RGSYNTH_reason"), "give the reason without it"),
        ("layer", Value::Null, "layer is required"),
        // The command would read these as the active layer.
        ("layer", json!(["Countries"]), "layer is required"),
        ("layer", json!(true), "layer is required"),
    ] {
        let params = with(key, value);
        for outcome in [alone(&s, &params), scripted(&s, &params)] {
            let Outcome::Refused(e) = outcome else { panic!("{said}: not refused") };
            assert!(e.contains(said), "{said}: {e}");
        }
    }
    let Outcome::Refused(e) = alone(&s, &with("layer", json!("Grid"))) else { panic!("a raster layer has no features to exclude") };
    assert!(e.contains("Grid is a raster layer"), "{e}");
}

#[test]
fn permission_review_connected_folder_availability_requires_files() {
    let mut s = world();
    s.project.folders.push("not-opened-review-folder".into());
    let call = Call::command("project.connections", Value::Null);
    assert!(matches!(s.review(&agent(AgentAccess::Refuse), &call), Outcome::Refused(_)));
    assert!(matches!(s.review(&agent(AgentAccess::Review), &call), Outcome::NeedsApproval(_)));
    assert!(matches!(s.review(&agent(AgentAccess::Allow), &call), Outcome::Allowed));
    assert!(matches!(s.review(&Scope::assistant(1461, Arc::new(Live)), &call), Outcome::NeedsApproval(_)));
}

#[test]
fn permission_review_memory_only_commands_need_no_external_access() {
    let mut s = world();
    let mut errors = Vec::new();
    for (id, params) in [
        ("graphics.add", json!({"shape":"text","points":[[0,0]],"text":"Review note"})),
        ("cache.empty", json!({})),
        ("cache.cancel", json!({})),
        ("map.body", json!({"name":"moon","basemap":false})),
    ] {
        if let Err(error) = s.with_scope(agent(AgentAccess::Refuse), |s| s.run(id, &params)).unwrap() {
            errors.push((id, error));
        }
    }
    assert!(errors.is_empty(), "in-memory work was refused: {errors:?}");
    assert_eq!(s.map().body().id, "moon");
    for call in [
        Call::command("graphics.add", json!({"shape":"picture","points":[[0,0],[1,1]],"path":"missing-review.png"})),
        Call::command("cache.emptyIndexes", json!({})),
        Call::command("map.body", json!({"name":"earth"})),
    ] {
        assert!(matches!(s.review(&agent(AgentAccess::Refuse), &call), Outcome::Refused(_)), "real external reach stays gated");
    }
}

#[test]
fn permission_review_postgis_write_declares_network_reach() {
    struct Without(Effect);
    impl Revocation for Without {
        fn allows(&self, effects: Effects) -> bool {
            !effects.contains(self.0)
        }
    }
    let s = world();
    let call = Call::command("pg.saveEdits", json!({"layer":"Cities"}));
    for effect in [Effect::Network, Effect::Files] {
        let scope = Scope::assistant(1462, Arc::new(Without(effect)));
        assert!(matches!(s.review(&scope, &call), Outcome::Refused(_)), "a database write must check connection authority before any I/O");
        assert!(matches!(s.review(&scope, &Call::command("pg.pendingEdits", json!({"layer":"Cities"}))), Outcome::Allowed));
    }
}

#[test]
fn permission_review_url_claim_rejects_another_sessions_request() {
    let mut a = world();
    let mut b = world();
    for (s, url) in [(&mut a, "https://request-a.invalid/a.geojson"), (&mut b, "https://request-b.invalid/b.geojson")] {
        s.request_url(&json!({"url":url})).unwrap();
    }
    let qa = a.take_url_requests().pop().unwrap();
    let qb = b.take_url_requests().pop().unwrap();
    assert_eq!(qa.key, qb.key, "independent sessions reuse their own queue sequence");
    assert!(b.download_started_for(&qa).is_err(), "a foreign opaque request must not consume the matching local queue key");
    let id = b.download_started_for(&qb).unwrap();
    assert!(b.download_continues(id).is_ok(), "the rejected claim preserves the rightful request");
    assert!(a.download_started_for(&qa).is_ok());
    assert!(b.download_started_for(&qb).is_err(), "a rightful claim still has one use");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permission_review_non_s3_download_survives_an_unrelated_storage_login() {
    if isolate_process_test("tests::review_boundaries::permission_review_non_s3_download_survives_an_unrelated_storage_login") {
        return;
    }
    use crate::render::rustgis_tiles::s3;
    let connection = |name: &str, bucket: &str, endpoint: &str| s3::Connection {
        name: name.into(),
        endpoint: Some(endpoint.into()),
        region: s3::DEFAULT_REGION.into(),
        buckets: vec![bucket.into()],
        credentials: None,
    };
    s3::connect(connection("review-owned", "review-owned", "https://owned-storage.invalid")).unwrap();
    let mut s = world();
    let mut ids = Vec::new();
    for url in ["https://plain-request.invalid/data.geojson", "s3://review-owned/data.geojson"] {
        s.request_url(&json!({"url":url})).unwrap();
        let request = s.take_url_requests().pop().unwrap();
        ids.push(s.download_started_for(&request).unwrap());
    }
    let plain_still = s.download_still(ids[0]).unwrap();
    let storage_still = s.download_still(ids[1]).unwrap();
    s3::connect(connection("review-unrelated", "review-unrelated", "https://other-storage.invalid")).unwrap();
    assert!(s.download_continues(ids[0]).is_ok(), "an unrelated S3 login cannot change this HTTPS request's account choice");
    assert!(plain_still(), "the actual sender keeps the same account choice");

    // A service can follow discovered links even when its first URL looks like a data file.
    s.request_url(&json!({"url":"https://plain-request.invalid/data.geojson","service":true})).unwrap();
    let discovery = s.take_url_requests().pop().unwrap();
    let discovery = s.download_started_for(&discovery).unwrap();
    s3::connect(connection("review-owned", "review-owned", "https://changed-storage.invalid")).unwrap();
    assert!(!storage_still(), "a changed account refuses the actual sender before another request");
    assert!(s.download_continues(ids[1]).is_err(), "a changed endpoint for the actual S3 source still revokes its continuation");
    assert!(s.download_continues(discovery).is_err(), "unresolved service discovery keeps conservative account checks");
    assert!(plain_still(), "a fixed HTTPS address still has no S3 signer");

    let mut newly_covering = connection("review-covering", "review-covering", "https://plain-request.invalid");
    newly_covering.credentials = Some(s3::Credentials {
        access_key_id: "RGSYNTH_review_covering".into(),
        secret_access_key: "RGSYNTH_review_covering_secret".into(),
        session_token: None,
    });
    s3::connect(newly_covering).unwrap();
    assert!(!plain_still(), "absence is authority too: a newly covering signer requires a fresh request");
    assert!(s.download_continues(ids[0]).is_err());
    for name in ["review-owned", "review-unrelated", "review-covering"] {
        s3::disconnect(name);
    }
}

/// Allows ordinary agent work while refusing one source capability before any I/O.
fn without_effect(effect: Effect) -> Scope {
    struct Without(Effect);
    impl Revocation for Without {
        fn allows(&self, effects: Effects) -> bool {
            !effects.contains(self.0)
        }
    }
    Scope::agent(AgentAccess::Allow, true, "review-source-reach", None, Arc::new(Without(effect)))
}

/// Two dates and two camera stops exercise the real time and animation render owners.
fn rendering_session() -> Session {
    let mut s = world();
    s.run("time.set", &json!({"dates":["2020-01-01","2020-01-02"],"date":"2020-01-01"})).unwrap();
    for _ in 0..2 {
        s.run("animation.add", &json!({"seconds":0.1})).unwrap();
    }
    s
}

#[test]
fn permission_review_render_owners_require_tile_network_access() {
    let mut s = rendering_session();
    s.map_mut().tiles.push(rustgis_map::TileLayer::new(
        "Review imagery",
        rustgis_map::TileKind::Raster,
        "https://render-review.invalid/{z}/{x}/{y}.png",
    ));
    let scope = without_effect(Effect::Network);
    let mut admitted = Vec::new();
    for (id, params) in [
        ("time.export", json!({"path": temp_path("review-frames.zip")})),
        ("animation.export", json!({"path": temp_path("review-camera.zip")})),
        ("map.exportOrbit", json!({"path": temp_path("review-orbit.zip"),"frames":2})),
        ("project.thumbnail", json!({"create":true})),
        ("map.thumbnail", json!({"create":true})),
    ] {
        if !matches!(s.review(&scope, &Call::command(id, params)), Outcome::Refused(_)) {
            admitted.push(id);
        }
    }
    for id in ["project.thumbnail", "map.thumbnail"] {
        for params in [json!({"image":"supplied-image"}), json!({"create":true,"clear":true})] {
            assert!(matches!(s.review(&scope, &Call::command(id, params)), Outcome::Allowed), "{id} does not render this branch");
        }
        s.run_scoped(scope.clone(), &Call::command(id, json!({"create":true,"clear":true}))).unwrap();
    }
    assert!(admitted.is_empty(), "rendering web tiles needs network authority: {admitted:?}");
}

/// A terrain's elevation tiles are fetched as a tile layer's are: a map whose only web source
/// they are still needs network authority to be drawn, shows where they come from, and a
/// remembered consent doesn't cover another address.
#[test]
fn permission_review_render_owners_count_terrain_elevation_tiles() {
    let calls = [
        ("time.export", json!({"path": temp_path("review-frames.zip")})),
        ("animation.export", json!({"path": temp_path("review-camera.zip")})),
        ("map.exportOrbit", json!({"path": temp_path("review-orbit.zip"),"frames":2})),
        ("share.exportMap", json!({"path": temp_path("review-map.png")})),
        ("map.thumbnail", json!({"create":true})),
    ];
    let mut s = rendering_session();
    let offline = without_effect(Effect::Network);
    let refused = |s: &Session| -> Vec<&str> {
        calls
            .iter()
            .filter(|(id, p)| matches!(s.review(&offline, &Call::command(id, p.clone())), Outcome::Refused(_)))
            .map(|c| c.0)
            .collect()
    };
    assert!(refused(&s).is_empty(), "nothing to fetch yet: {:?}", refused(&s));
    let terrain = |s: &mut Session, token: &str| {
        let url = format!("https://terrain-review.invalid/{{z}}/{{x}}/{{y}}.png?token=RGSYNTH_review_{token}");
        s.map_mut().view.terrain = Some(rustgis_map::view::Terrain {
            source: rustgis_map::view::TerrainSource::Tiles { url, encoding: rustgis_map::view::TerrainEncoding::Terrarium },
            exaggeration: 1.0,
            block: None,
            water: None,
        });
    };
    terrain(&mut s, "one");
    assert_eq!(refused(&s).len(), calls.len(), "elevation tiles need network authority: {:?}", refused(&s));
    let scope = Scope::assistant(1943, Arc::new(Live));
    for (id, params) in &calls {
        terrain(&mut s, "one");
        let call = Call::command(id, params.clone());
        let Outcome::NeedsApproval(approved) = s.review(&scope, &call) else { panic!("{id} needs approval") };
        let shown = format!("{:?}", approved.review());
        assert!(shown.contains("terrain-review.invalid") && !shown.contains("RGSYNTH_review_"), "{id}: {shown}");
        let remembered = approved.remember().unwrap();
        terrain(&mut s, "two");
        let Outcome::NeedsApproval(changed) = s.review(&scope, &call) else { panic!("{id} still needs approval") };
        assert!(!changed.covered_by(&remembered), "{id}: a consent covered another terrain address");
    }
}

#[test]
fn permission_review_render_owners_bind_raw_tile_routes() {
    let mut unchanged = Vec::new();
    for (id, params) in [
        ("time.export", json!({"path": temp_path("review-frames.zip")})),
        ("animation.export", json!({"path": temp_path("review-camera.zip")})),
        ("map.exportOrbit", json!({"path": temp_path("review-orbit.zip"),"frames":2})),
        ("project.thumbnail", json!({"create":true})),
        ("map.thumbnail", json!({"create":true})),
    ] {
        let mut s = rendering_session();
        s.map_mut().tiles.push(rustgis_map::TileLayer::new(
            "Review imagery",
            rustgis_map::TileKind::Raster,
            "https://render-review.invalid/{z}/{x}/{y}.png?token=RGSYNTH_review_one",
        ));
        let call = Call::command(id, params);
        let scope = Scope::assistant(1463, Arc::new(Live));
        let Outcome::NeedsApproval(approved) = s.review(&scope, &call) else { panic!("{id} needs approval") };
        assert!(!format!("{:?}", approved.review()).contains("RGSYNTH_review_"));
        let remembered = approved.remember().unwrap();
        s.map_mut().tiles[0].url = "https://render-review.invalid/{z}/{x}/{y}.png?token=RGSYNTH_review_two".into();
        let Outcome::NeedsApproval(changed) = s.review(&scope, &call) else { panic!("{id} still needs approval") };
        if changed.covered_by(&remembered) {
            unchanged.push(id);
        }
    }
    assert!(unchanged.is_empty(), "remembered consent cannot cover changed raw tile routes: {unchanged:?}");
}

#[test]
fn permission_review_time_export_includes_only_selected_frame_routes() {
    let mut s = rendering_session();
    let later = rustgis_data::time::parse_input(&json!("2020-01-02")).unwrap();
    let mut tile = rustgis_map::TileLayer::new(
        "Future review imagery",
        rustgis_map::TileKind::Raster,
        "https://time-render-review.invalid/initial/{z}/{x}/{y}.png",
    );
    tile.time_urls = vec![(later, "https://time-render-review.invalid/later/{z}/{x}/{y}.png?token=RGSYNTH_future_one".into())];
    s.map_mut().tiles.push(tile);
    s.run("time.goTo", &json!({"step":0})).unwrap();
    assert!(!s.map().tiles[0].draws(), "the current frame has no imagery");
    let call = |date| Call::command("time.export", json!({"path": temp_path("review-time.zip"),"from":date,"to":date}));
    assert!(
        matches!(s.review(&without_effect(Effect::Network), &call("2020-01-01")), Outcome::Allowed),
        "excluded imagery adds no network reach"
    );
    let later_call = call("2020-01-02");
    let refused = matches!(s.review(&without_effect(Effect::Network), &later_call), Outcome::Refused(_));
    let scope = Scope::assistant(1464, Arc::new(Live));
    let Outcome::NeedsApproval(approved) = s.review(&scope, &later_call) else { panic!("time export needs approval") };
    assert!(!format!("{:?}", approved.review()).contains("RGSYNTH_future_"));
    let remembered = approved.remember().unwrap();
    s.map_mut().tiles[0].time_urls[0].1 = "https://time-render-review.invalid/later/{z}/{x}/{y}.png?token=RGSYNTH_future_two".into();
    let Outcome::NeedsApproval(changed) = s.review(&scope, &later_call) else { panic!("changed time export needs approval") };
    assert!(
        refused && !changed.covered_by(&remembered),
        "a selected later frame needs network authority ({refused}) and exact route consent"
    );
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permission_review_local_tile_archives_require_files() {
    let dir = std::env::temp_dir().join(format!("rustgis-review-tile-files-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("review.pmtiles");
    std::fs::write(&path, empty_pmtiles([-24.5, 63.3, -13.5, 66.6])).unwrap();
    let params = json!({"url":path.display().to_string()});
    let mut s = world();
    let mut admitted = Vec::new();
    for (kind, source) in [("pmtiles", path.clone()), ("mbtiles", dir.join("review.mbtiles"))] {
        let call = Call::command("map.addTiles", json!({"url":source.display().to_string(),"kind":kind}));
        if !matches!(s.review(&without_effect(Effect::Files), &call), Outcome::Refused(_)) {
            admitted.push(kind);
        }
    }
    for call in [
        Call::command("map.addTiles", json!({"url":"upload:review.mbtiles","kind":"mbtiles"})),
        Call::command("sourcecoop.list", json!({"account":"review","product":"review","path":"folder/"})),
    ] {
        assert!(
            matches!(s.review(&without_effect(Effect::Files), &call), Outcome::Allowed),
            "memory archives and remote object prefixes do not read files"
        );
    }
    plugin("eng-review-local-tile", &["edit", "network"]);
    let before = s.map().tiles.len();
    let denied = forward(&mut s, "eng-review-local-tile", "map.addTiles", params.clone());
    let unchanged = s.map().tiles.len() == before;
    rustgis_plugins::unload("eng-review-local-tile");
    plugin("eng-review-file-tile", &["edit", "network", "files"]);
    let allowed = forward(&mut world(), "eng-review-file-tile", "map.addTiles", params);
    rustgis_plugins::unload("eng-review-file-tile");
    std::fs::remove_dir_all(dir).unwrap();
    assert!(allowed.is_ok(), "the same synthetic archive is available with files permission: {allowed:?}");
    assert!(admitted.is_empty(), "local archive metadata needs files authority: {admitted:?}");
    assert!(
        unchanged && denied.as_ref().err().is_some_and(|e| e.contains("files")),
        "a plugin without files cannot insert/read the archive: {denied:?}"
    );
}

#[test]
fn permission_review_tile_metadata_helpers_require_source_access() {
    let mut s = world();
    s.map_mut().tiles.push(rustgis_map::TileLayer::new(
        "Review archive",
        rustgis_map::TileKind::PmTiles,
        std::env::temp_dir().join("rustgis-review-metadata.pmtiles").display().to_string(),
    ));
    let mut wrong = Vec::new();
    for bounds in [None, Some([-24.5, 63.3, -13.5, 66.6])] {
        s.map_mut().tiles[0].bounds = bounds;
        for (id, params) in [
            ("map.search", json!({"query":"Review archive","go":true})),
            ("map.tiles", json!({})),
            ("info.project", json!({})),
            ("map.setTiles", json!({"index":0,"opacity":0.5})),
        ] {
            let needs_files = id != "map.search" || bounds.is_none();
            let refused = matches!(s.review(&without_effect(Effect::Files), &Call::command(id, params)), Outcome::Refused(_));
            if refused != needs_files {
                wrong.push(format!("{id}: bounds={}, needs files={needs_files}", bounds.is_some()));
            }
        }
    }
    assert!(matches!(
        s.review(&without_effect(Effect::Files), &Call::command("map.search", json!({"query":"Review archive"}))),
        Outcome::Allowed
    ));
    s.map_mut().tiles[0] = rustgis_map::TileLayer::new("Review COG", rustgis_map::TileKind::Cog, "https://cog-review.invalid/image.tif");
    for bounds in [None, Some([-24.5, 63.3, -13.5, 66.6])] {
        s.map_mut().tiles[0].bounds = bounds;
        for (id, params, needs_network) in [
            ("map.search", json!({"query":"Review COG","go":true}), bounds.is_none()),
            ("map.setTiles", json!({"index":0,"bands":[1]}), true),
            ("map.setTiles", json!({"index":0,"opacity":0.5}), false),
        ] {
            let refused = matches!(s.review(&without_effect(Effect::Network), &Call::command(id, params)), Outcome::Refused(_));
            if refused != needs_network {
                wrong.push(format!("{id}: bounds={}, needs network={needs_network}", bounds.is_some()));
            }
        }
    }
    assert!(wrong.is_empty(), "metadata readers must declare their actual source reach: {wrong:?}");
}

/// Rejects an over-limit script before its first edit instead of silently running a prefix.
#[test]
fn permission_review_script_line_limit_refuses_before_any_edit() {
    let mut s = world();
    let before = serde_json::to_value(&s.project).unwrap();
    let prefix = format!(
        "layer.rename {{\"layer\":\"Cities\",\"name\":\"Renamed\"}}\n{}",
        "# kept\n".repeat(crate::cmd::workflows::MAX_SCRIPT_LINES - 1)
    );
    let oversized = format!("{prefix}map.basemap {{\"name\":\"blank\"}}");
    let result = s.run("script.run", &json!({"script":oversized}));
    assert!(result.is_err(), "a script over the line limit must be refused, not partially run");
    assert_eq!(serde_json::to_value(&s.project).unwrap(), before);
    s.run("script.run", &json!({"script":prefix})).unwrap();
    assert!(s.map().layer_by_name("Renamed").is_some(), "the exact boundary remains supported");
}

#[test]
fn permission_review_archive_actions_bind_the_selected_route_and_stack_position() {
    for command in ["map.reloadTiles", "map.repairTiles"] {
        for selector in [json!({"index":0}), json!({"name":"Review archive"}), json!({"id":"review-archive"})] {
            for reorder in [false, true] {
                let mut s = world();
                let mut tile =
                    rustgis_map::TileLayer::new("Review archive", rustgis_map::TileKind::PmTiles, "/not-opened/review-one.pmtiles");
                tile.id = "review-archive".into();
                s.map_mut().tiles =
                    vec![tile, rustgis_map::TileLayer::new("Other archive", rustgis_map::TileKind::PmTiles, "/not-opened/other.pmtiles")];
                let mut params = selector.clone();
                if command == "map.repairTiles" {
                    params["path"] = json!("/not-opened/replacement.pmtiles");
                }
                let call = Call::command(command, params);
                let scope = Scope::assistant(1464, Arc::new(Live));
                let Outcome::NeedsApproval(approved) = s.review(&scope, &call) else { panic!("archive action needs review") };
                let remembered = approved.remember().unwrap();
                if reorder {
                    s.map_mut().tiles.swap(0, 1);
                } else {
                    s.map_mut().tiles[0].url = "/not-opened/review-two.pmtiles".into();
                }
                let Outcome::NeedsApproval(changed) = s.review(&scope, &call) else { panic!("changed action needs review") };
                assert!(!changed.covered_by(&remembered), "{command}: {selector}, reorder={reorder}");
                let before = s.map().tiles.clone();
                let undo = s.undo_depth();
                assert!(s.run_remembered(scope, &remembered, &call).is_err(), "stale consent must fail before opening any archive");
                assert_eq!(s.map().tiles, before);
                assert_eq!(s.undo_depth(), undo);
            }
        }
    }
}

#[test]
fn permission_review_archive_places_are_redacted_but_raw_routes_remain_bound() {
    for command in ["map.reloadTiles", "map.repairTiles"] {
        let mut s = world();
        s.map_mut().tiles = vec![
            rustgis_map::TileLayer::new(
                "Review archive",
                rustgis_map::TileKind::PmTiles,
                "https://archive-review.invalid/private.pmtiles?token=RGSYNTH_archive_one",
            ),
            rustgis_map::TileLayer::new("Other archive", rustgis_map::TileKind::PmTiles, "/not-opened/other.pmtiles"),
        ];
        // Preserve index > name > id selector precedence, even for a conflicting request.
        let mut params = json!({"index":0,"name":"Other archive","id":"not-the-target"});
        if command == "map.repairTiles" {
            params["path"] = json!("/not-opened/replacement.pmtiles");
        }
        let call = Call::command(command, params);
        let scope = Scope::assistant(1465, Arc::new(Live));
        let Outcome::NeedsApproval(approved) = s.review(&scope, &call) else { panic!("archive action needs review") };
        assert!(approved.review().details.iter().flat_map(|d| &d.places).any(|p| p.contains("archive-review.invalid")));
        assert!(!format!("{:?}", approved.review()).contains("RGSYNTH_archive_"));
        let remembered = approved.remember().unwrap();
        s.map_mut().tiles[1].url = "/not-opened/unselected-change.pmtiles".into();
        let Outcome::NeedsApproval(unselected) = s.review(&scope, &call) else { panic!("still needs review") };
        assert!(unselected.covered_by(&remembered), "only the executor's selected archive is bound");
        s.map_mut().tiles[0].url = "https://archive-review.invalid/private.pmtiles?token=RGSYNTH_archive_two".into();
        let Outcome::NeedsApproval(changed) = s.review(&scope, &call) else { panic!("still needs review") };
        assert!(!changed.covered_by(&remembered), "redaction must not erase private route identity");
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permission_review_unchanged_real_archive_reload_and_repair_execute_with_remembered_consent() {
    let dir = std::env::temp_dir().join(format!("rustgis-review-archive-actions-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let linked = dir.join("linked.pmtiles");
    let replacement = dir.join("replacement.pmtiles");
    for path in [&linked, &replacement] {
        std::fs::write(path, empty_pmtiles([-24.5, 63.3, -13.5, 66.6])).unwrap();
    }
    for command in ["map.reloadTiles", "map.repairTiles"] {
        let mut s = world();
        s.run("map.addTiles", &json!({"url":linked,"name":"Approved archive","overlay":true})).unwrap();
        let mut params = json!({"name":"Approved archive"});
        if command == "map.repairTiles" {
            params["path"] = json!(replacement);
        }
        let call = Call::command(command, params);
        let scope = Scope::assistant(1466, Arc::new(Live));
        let Outcome::NeedsApproval(approved) = s.review(&scope, &call) else { panic!("archive action needs review") };
        assert!(approved.review().details.iter().flat_map(|d| &d.places).any(|p| p.contains("linked.pmtiles")));
        if command == "map.repairTiles" {
            assert!(approved.review().details.iter().flat_map(|d| &d.places).any(|p| p.contains("replacement.pmtiles")));
        }
        let remembered = approved.remember().unwrap();
        let Outcome::NeedsApproval(unchanged) = s.review(&scope, &call) else { panic!("still needs review") };
        assert!(unchanged.covered_by(&remembered));
        let result = s.run_remembered(scope, &remembered, &call).unwrap();
        assert_eq!(result["path"], json!(if command == "map.repairTiles" { &replacement } else { &linked }));
        assert_eq!(s.map().tiles[0].name, "Approved archive");
    }
    std::fs::remove_dir_all(dir).unwrap();
}
