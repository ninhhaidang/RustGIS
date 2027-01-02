//! `run --strict` stops at the first command that loses data no `--allow` accepts (#2371).

use std::process::{Command, Output};

/// Removes the test's folder even when an assertion fails.
struct TempDir(std::path::PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn cli(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rustgis-cli")).args(["run", "--no-plugins"]).args(args).output().unwrap()
}

/// A GeoRSS feed of one polygon with this hole.
fn feed(hole: &str) -> String {
    format!(
        r#"<?xml version="1.0"?><rss version="2.0" xmlns:georss="http://www.georss.org/georss" xmlns:gml="http://www.opengis.net/gml"><channel><title>t</title><item><title>i</title><georss:where><gml:Polygon><gml:exterior><gml:LinearRing><gml:posList>0 0 0 4 4 4 0 0</gml:posList></gml:LinearRing></gml:exterior><gml:interior><gml:LinearRing><gml:posList>{hole}</gml:posList></gml:LinearRing></gml:interior></gml:Polygon></georss:where></item></channel></rss>"#
    )
}

#[test]
fn a_strict_run_stops_at_a_loss_it_does_not_allow() {
    let dir = TempDir(std::env::temp_dir().join(format!("rustgis-cli-strict-{}", std::process::id())));
    std::fs::create_dir_all(&dir.0).unwrap();
    let lossy = dir.0.join("lossy.rss");
    let clean = dir.0.join("clean.rss");
    std::fs::write(&lossy, feed("1 x")).unwrap();
    std::fs::write(&clean, feed("1 1 1 2 2 2 1 1")).unwrap();
    let saved = dir.0.join("out.rgis");
    let (lossy, clean, saved) = (lossy.to_str().unwrap(), clean.to_str().unwrap(), saved.to_str().unwrap());
    let run = |input: &str, strict: &[&str]| {
        let _ = std::fs::remove_file(saved);
        let mut args = vec!["--data", input, "--cmd", "gp.threads", "--save", saved];
        args.extend(strict);
        let out = cli(&args);
        (out.status.code(), String::from_utf8_lossy(&out.stderr).into_owned(), !out.stdout.is_empty(), std::path::Path::new(saved).exists())
    };

    // Without --strict the loss is said and the run goes on.
    let (code, err, printed, wrote) = run(lossy, &[]);
    assert_eq!((code, printed, wrote), (Some(0), true, true), "{err}");
    // Strict: it stops after reading, before the next command and the save, and says the code.
    let (code, err, printed, wrote) = run(lossy, &["--strict"]);
    assert_eq!((code, printed, wrote), (Some(3), false, false), "{err}");
    assert!(err.contains("stopped after layer.addData") && err.contains("dropped.ring (1 notice): Correct the unreadable"), "{err}");
    assert!(err.contains("https://rustgis.app/user-guide/loss-codes/#dropped.ring"), "the code's entry in the guide: {err}");
    // Allowed by its code or its kind, it runs to the end; another kind doesn't allow it.
    for allow in [&["--allow", "dropped.ring"][..], &["--allow", "dropped"], &["--allow=dropped.ring"]] {
        let (code, err, _, wrote) = run(lossy, &[&["--strict"][..], allow].concat());
        assert_eq!((code, wrote), (Some(0), true), "{allow:?}: {err}");
    }
    let (code, err, _, _) = run(lossy, &["--strict", "--allow", "changed"]);
    assert_eq!(code, Some(3), "{err}");
    // Clean input passes.
    let (code, err, printed, wrote) = run(clean, &["--strict"]);
    assert_eq!((code, printed, wrote), (Some(0), true, true), "{err}");
}

#[test]
fn strict_reports_network_cost_overflow_but_accepts_explicit_closures() {
    let point = serde_json::json!({"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[0,0]}}]});
    let start = format!("layer.addDataText={}", serde_json::json!({"fileName":"start.geojson","text":point.to_string()}));
    for cost in [serde_json::json!(1e308), serde_json::json!(0), serde_json::json!(-1), serde_json::Value::Null] {
        let lines = serde_json::json!({"type":"FeatureCollection","features":[
            {"type":"Feature","properties":{"cost":1.0},"geometry":{"type":"LineString","coordinates":[[0,0],[0.01,0]]}},
            {"type":"Feature","properties":{"cost":cost},"geometry":{"type":"LineString","coordinates":[[0.01,0],[0.02,0]]}}
        ]});
        let roads = format!("layer.addDataText={}", serde_json::json!({"fileName":"roads.geojson","text":lines.to_string()}));
        for cmd in [
            r#"gp.run={"tool":"serviceArea","params":{"network":"roads","facilities":"start","breaks":"5","costField":"cost"}}"#,
            r#"gp.run={"tool":"odCostMatrix","params":{"network":"roads","origins":"start","destinations":"start","costField":"cost"}}"#,
        ] {
            let mut args = vec!["--strict", "--cmd", &roads, "--cmd", &start, "--cmd", cmd];
            let out = cli(&args);
            let err = String::from_utf8_lossy(&out.stderr);
            if cost.as_f64() == Some(1e308) {
                assert_eq!(out.status.code(), Some(3), "{err}");
                assert!(err.contains("dropped.feature (1 notice)") && err.contains("past the largest number"), "{err}");
                args.extend(["--allow", "dropped.feature"]);
                assert!(cli(&args).status.success());
            } else {
                assert!(out.status.success(), "{err}");
            }
        }
    }
}

#[test]
fn strict_reports_network_features_left_out() {
    let add = |name: &str, kind: &str, coordinates: serde_json::Value| {
        let features = coordinates
            .as_array()
            .unwrap()
            .iter()
            .map(|xy| serde_json::json!({"type":"Feature","properties":{},"geometry":{"type":kind,"coordinates":xy}}))
            .collect::<Vec<_>>();
        let data = serde_json::json!({"type":"FeatureCollection","features":features});
        format!("layer.addDataText={}", serde_json::json!({"fileName":format!("{name}.geojson"),"text":data.to_string()}))
    };
    let roads = add("roads", "LineString", serde_json::json!([[[0, 0], [0.01, 0]]]));
    let shops = add("shops", "Point", serde_json::json!([[0, 0], [1, 1]]));
    let ends = add("ends", "Point", serde_json::json!([[0, 0], [0.01, 0]]));
    let start = add("source", "Point", serde_json::json!([[0, 0]]));
    let barrier = add("stop", "Point", serde_json::json!([[0.005, 0]]));
    let filtered = r#"gp.run={"tool":"traceNetwork","params":{"network":"roads","starts":"source","barriers":"stop","includeBarriers":false,"perStart":true}}"#;
    let out = cli(&["--strict", "--cmd", &roads, "--cmd", &start, "--cmd", &barrier, "--cmd", filtered]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stderr).contains("only lines excluded by includeBarriers"));
    for cmd in [
        r#"gp.run={"tool":"serviceArea","params":{"network":"roads","facilities":"shops","breaks":"1"}}"#,
        r#"gp.run={"tool":"odCostMatrix","params":{"network":"roads","origins":"shops","destinations":"ends"}}"#,
        r#"gp.run={"tool":"odCostMatrix","params":{"network":"roads","origins":"shops","destinations":"shops"}}"#,
        r#"gp.run={"tool":"traceNetwork","params":{"network":"roads","starts":"shops","barriers":"shops"}}"#,
        r#"gp.run={"tool":"traceNetwork","params":{"network":"roads","starts":"ends","perStart":true}}"#,
    ] {
        let mut args = vec!["--cmd", &roads, "--cmd", &shops, "--cmd", &ends, "--cmd", cmd];
        let normal = cli(&args);
        assert!(normal.status.success(), "{cmd}: {}", String::from_utf8_lossy(&normal.stderr));
        args.push("--strict");
        let out = cli(&args);
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(3), "{cmd}: {err}");
        assert!(err.contains("stopped after gp.run") && err.contains("dropped.feature (1 notice)"), "{err}");
        args.extend(["--allow", "dropped.feature"]);
        let allowed = cli(&args);
        assert!(allowed.status.success(), "{cmd}: {}", String::from_utf8_lossy(&allowed.stderr));
    }
}

#[expect(clippy::disallowed_methods, reason = "a thread the system refuses fails the test, as it should")]
#[path = "../../../../tests/support/ogc_server.rs"]
mod catalog_server;

#[test]
fn strict_stac_collections_stops_on_counted_catalog_link_losses() {
    let body = r#"{"type":"Catalog","id":"test","links":[{"rel":"child","href":"ftp://files.example/catalog.json"}]}"#;
    let server = catalog_server::Server::new(vec![catalog_server::Route::new("/catalog.json", body)]);
    let command = format!(r#"stac.collections={{"url":"{}/catalog.json"}}"#, server.base);
    let dir = super::TempDir::new("strict-stac");
    let run = |args: &[&str]| super::command(&dir, args).output().unwrap();
    let stopped = run(&["run", "--no-plugins", "--strict", "--cmd", &command]);
    let error = String::from_utf8_lossy(&stopped.stderr);
    assert_eq!(stopped.status.code(), Some(3), "{error}");
    assert!(error.contains("dropped.catalog-link (1 notice)"), "{error}");
    let allowed = run(&["run", "--no-plugins", "--strict", "--allow", "dropped.catalog-link", "--cmd", &command]);
    assert!(allowed.status.success(), "{}", String::from_utf8_lossy(&allowed.stderr));
}

#[test]
fn a_strict_run_stops_at_a_command_that_loses_data() {
    let out = cli(&[
        "--strict",
        "--cmd",
        r#"layer.addDataText={"fileName":"records.csv","text":"n\n1\n2\n"}"#,
        "--cmd",
        r#"edit.enable={"on":true}"#,
        "--cmd",
        r#"edit.calculateField={"table":"records","field":"n","expression":"n + 1.5"}"#,
        "--cmd",
        "gp.threads",
    ]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(3), "{err}");
    assert!(err.contains("stopped after edit.calculateField") && err.contains("changed.truncated (1 notice)"), "{err}");
    let printed = String::from_utf8_lossy(&out.stdout);
    assert!(!printed.contains("\"cores\""), "the command after it didn't run: {printed}");
    // The command the run stopped after did run: its result is printed before the stop.
    assert!(printed.trim_end().ends_with("\"rows\": 2\n}"), "the stopping command's result: {printed}");
}

/// A failed command still reports the losses its rollback can't take back (a counted omission):
/// strict says them and exits 3, after the failure.
#[test]
fn a_strict_run_reports_the_losses_of_a_command_that_failed() {
    const WMS: &str = r#"<WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms" xmlns:xlink="http://www.w3.org/1999/xlink">
<Service><Title>Test WMS</Title></Service>
<Capability><Request><GetMap><Format>image/png</Format><DCPType><HTTP><Get><OnlineResource xlink:href="https://maps.example.com/wms?"/></Get></HTTP></DCPType></GetMap></Request>
<Layer><CRS>EPSG:3857</CRS><Layer><Name>roads</Name><Title>Roads</Title>
<Style><Name>default</Name><LegendURL><Format>image/png</Format><OnlineResource xlink:href="LEGEND"/></LegendURL></Style></Layer></Layer></Capability></WMS_Capabilities>"#;
    let legend = format!("https://maps.example.com/legends/{}.png", "a".repeat(5000));
    let add = serde_json::json!({"url": "https://maps.example.com/wms", "layer": "roads", "text": WMS.replace("LEGEND", &legend)});
    let fail = serde_json::json!({"fileName": "broken.geojson", "text": "{"});
    let script = serde_json::json!({"script": format!("service.add {add}\nlayer.addDataText {fail}")});
    let out = cli(&["--strict", "--cmd", &format!("script.run={script}")]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(3), "{err}");
    assert!(err.contains("stopped after script.run") && err.contains("dropped.legend (1 notice)"), "{err}");
    assert!(err.contains("line 2: layer.addDataText"), "the failure is said too: {err}");
}

#[test]
fn allow_takes_a_known_kind_or_code_and_needs_strict() {
    for (args, said) in [
        (&["--strict", "--allow", "dropped.everything"][..], "--allow dropped.everything: not a loss kind"),
        (&["--strict", "--allow"][..], "--allow needs a loss kind or code"),
        (&["--allow", "dropped"][..], "--allow needs --strict"),
        (&["--strict", "--allow=dropped.everything"][..], "--allow dropped.everything: not a loss kind"),
        (&["--strict", "--allow="][..], "--allow needs a loss kind or code"),
        (&["--strict=yes"][..], "--strict takes no value"),
    ] {
        let out = cli(&[args, &["--cmd", "gp.threads"]].concat());
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {err}");
        assert!(err.contains(said), "{args:?}: {err}");
    }
}

#[test]
fn explain_says_what_a_code_means_and_what_to_do_offline() {
    let explain = |args: &[&str]| Command::new(env!("CARGO_BIN_EXE_rustgis-cli")).arg("explain").args(args).output().unwrap();
    let out = explain(&["dropped.ring"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{text}");
    assert!(text.starts_with("dropped.ring: dropped\n\nA polygon ring was left out."), "{text}");
    assert!(text.contains("What to do: Correct the unreadable polygon ring"), "{text}");
    assert!(text.contains("More: https://rustgis.app/user-guide/loss-codes/#dropped.ring"), "{text}");
    // Every code, one line each, starting with the code.
    let all = String::from_utf8_lossy(&explain(&[]).stdout).into_owned();
    for code in
        ["dropped.legend", "changed.rounded", "assumed.encoding", "error.unknown-command", "error.layer-not-found", "error.no-active-layer"]
    {
        assert!(all.lines().any(|line| line.starts_with(code)), "{all}");
    }
    let out = explain(&["error.layer-not-found"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{text}");
    assert!(text.starts_with("error.layer-not-found: error\n\nThe requested layer is not in the current map."), "{text}");
    assert!(text.contains("What to do: Check the layer name or id in the current map."), "{text}");
    assert!(text.contains("More: https://rustgis.app/user-guide/error-codes/#error.layer-not-found"), "{text}");
    let unknown = explain(&["dropped.everything"]);
    assert!(!unknown.status.success());
    assert!(String::from_utf8_lossy(&unknown.stderr).contains("not an error or loss code"));
}

/// Previously plain notices must now stop a strict run and accept only their matching allowance.
#[test]
fn strict_classifies_csv_protection_and_xy_crs_assumptions() {
    for (property, value, command, code) in [
        ("=label", "safe", r#"data.convert={"format":"csv","layer":"points"}"#, "changed.field-name"),
        ("label", "=SUM(A1)", r#"data.convert={"format":"csv","layer":"points"}"#, "changed.csv-guard"),
        ("label", "safe", r#"gp.run={"tool":"xyTableToPoint","params":{"input":"points","x":"x","y":"y"}}"#, "assumed.crs"),
    ] {
        let mut properties = serde_json::json!({"x": 1, "y": 2});
        properties[property] = serde_json::json!(value);
        let geojson = serde_json::json!({"type":"FeatureCollection", "features":[{"type":"Feature", "geometry":{"type":"Point","coordinates":[1,2]}, "properties":properties}]});
        let add = format!("layer.addDataText={}", serde_json::json!({"fileName":"points.geojson", "text":geojson.to_string()}));
        for allow in [false, true] {
            let mut args = vec!["--strict", "--cmd", &add, "--cmd", command];
            if allow {
                args.extend(["--allow", code]);
            }
            let out = cli(&args);
            let error = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(if allow { 0 } else { 3 }), "{code}: {error}");
            if !allow {
                assert!(error.contains(code), "{error}");
            }
        }
    }
}

/// A map exported in a tilted view whose extrusions cast none of their layer's drop shadow loses
/// the effect: a strict run stops at the export with `dropped.effect` (#4109), unless allowed by
/// that code or its kind. The same export with no tilt says no loss and passes.
#[test]
fn a_strict_run_stops_at_an_export_that_leaves_a_shadow_out() {
    let dir = TempDir(std::env::temp_dir().join(format!("rustgis-cli-strict-effect-{}", std::process::id())));
    std::fs::create_dir_all(&dir.0).unwrap();
    let png = dir.0.join("map.png");
    let square = serde_json::json!({"type":"FeatureCollection", "features":[{"type":"Feature", "properties":{},
        "geometry":{"type":"Polygon","coordinates":[[[0.0,0.0],[0.01,0.0],[0.01,0.01],[0.0,0.01],[0.0,0.0]]]}}]});
    let add = format!("layer.addDataText={}", serde_json::json!({"fileName":"blocks.geojson", "text":square.to_string()}));
    let export = format!("share.exportMap={}", serde_json::json!({"path": png, "width": 160, "height": 120}));
    let run = |pitch: f64, strict: &[&str]| {
        let _ = std::fs::remove_file(&png);
        let tilt = format!("map.setPitch={}", serde_json::json!({"pitch": pitch}));
        let mut args = vec![
            "--cmd",
            &add,
            "--cmd",
            r#"layer.extrusion={"type":"height","height":500}"#,
            "--cmd",
            "layer.shadow={}",
            "--cmd",
            &tilt,
            "--cmd",
            &export,
        ];
        args.extend(strict);
        let out = cli(&args);
        (out.status.code(), String::from_utf8_lossy(&out.stderr).into_owned(), png.exists())
    };
    let (code, err, wrote) = run(30.0, &["--strict"]);
    assert_eq!((code, wrote), (Some(3), true), "the map is written, then the run stops: {err}");
    assert!(err.contains("stopped after share.exportMap") && err.contains("dropped.effect (1 notice)"), "{err}");
    assert!(err.contains("https://rustgis.app/user-guide/loss-codes/#dropped.effect"), "{err}");
    for allow in ["dropped.effect", "dropped"] {
        let (code, err, wrote) = run(30.0, &["--strict", "--allow", allow]);
        assert_eq!((code, wrote), (Some(0), true), "{allow}: {err}");
        assert!(err.contains("its extrusions cast no drop shadow in a tilted view"), "an allowed loss is still said: {err}");
    }
    let (code, err, _) = run(30.0, &["--strict", "--allow", "changed"]);
    assert_eq!(code, Some(3), "another kind doesn't allow it: {err}");
    let (code, err, wrote) = run(0.0, &["--strict"]);
    assert_eq!((code, wrote), (Some(0), true), "no tilt: {err}");
}

/// A layout whose legend row has its layer's drop shadow moved mostly past it loses part of the
/// effect: a strict run stops at the layout's export with `dropped.effect` (#4109), unless allowed.
/// A shadow that stays within its row says no loss and passes.
#[test]
fn a_strict_run_stops_at_a_legend_that_cuts_a_shadow_off() {
    let dir = TempDir(std::env::temp_dir().join(format!("rustgis-cli-strict-legend-{}", std::process::id())));
    std::fs::create_dir_all(&dir.0).unwrap();
    let png = dir.0.join("page.png");
    let square = serde_json::json!({"type":"FeatureCollection", "features":[{"type":"Feature", "properties":{},
        "geometry":{"type":"Polygon","coordinates":[[[0.0,0.0],[0.01,0.0],[0.01,0.01],[0.0,0.01],[0.0,0.0]]]}}]});
    let add = format!("layer.addDataText={}", serde_json::json!({"fileName":"parks.geojson", "text":square.to_string()}));
    let export = format!("layout.export={}", serde_json::json!({"path": png, "dpi": 72}));
    let run = |dy: f64, strict: &[&str]| {
        let _ = std::fs::remove_file(&png);
        let shadow = format!("layer.shadow={}", serde_json::json!({"dx": 0, "dy": dy}));
        let mut args = vec![
            "--cmd",
            &add,
            "--cmd",
            &shadow,
            "--cmd",
            // The "map" template has a frame and a legend of the map's layers.
            r#"layout.new={"name":"Page","template":"map"}"#,
            "--cmd",
            &export,
        ];
        args.extend(strict);
        let out = cli(&args);
        (out.status.code(), String::from_utf8_lossy(&out.stderr).into_owned(), png.exists())
    };
    let (code, err, wrote) = run(9.0, &["--strict"]);
    assert_eq!((code, wrote), (Some(3), true), "the page is written, then the run stops: {err}");
    assert!(err.contains("stopped after layout.export") && err.contains("dropped.effect (1 notice)"), "{err}");
    let (code, err, wrote) = run(9.0, &["--strict", "--allow", "dropped.effect"]);
    assert_eq!((code, wrote), (Some(0), true), "{err}");
    assert!(err.contains("its drop shadow's offset moves it mostly outside its legend rows"), "an allowed loss is still said: {err}");
    let (code, err, wrote) = run(2.0, &["--strict"]);
    assert_eq!((code, wrote), (Some(0), true), "a shadow within its row: {err}");
}

/// A GeoPackage RustGIS writes in a compound system it writes as a `COMPD_CS` (EPSG:7400) reopens
/// with the vertical system of its heights recorded in its layer (#726), so a strict run doesn't
/// stop on it, as on one written in a system without heights.
#[test]
fn a_strict_run_passes_a_compound_system_rustgis_wrote() {
    let dir = TempDir(std::env::temp_dir().join(format!("rustgis-cli-strict-compound-{}", std::process::id())));
    std::fs::create_dir_all(&dir.0).unwrap();
    let point = serde_json::json!({"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[2.35,48.85,35.0]}}]});
    let add = format!("layer.addDataText={}", serde_json::json!({"fileName":"site.geojson","text":point.to_string()}));
    for (crs, recorded) in [("EPSG:7400", "NGF-IGN69 height"), ("EPSG:4326", "\"unknown\"")] {
        let path = dir.0.join(format!("site-{}.gpkg", crs.replace(':', "-")));
        let path = path.to_str().unwrap();
        let export = format!("share.exportLayer={}", serde_json::json!({"layer":"site","path":path,"crs":crs}));
        let out = cli(&["--cmd", &add, "--cmd", &export]);
        assert_eq!(out.status.code(), Some(0), "{crs}: {}", String::from_utf8_lossy(&out.stderr));
        let project = dir.0.join(format!("site-{}.rgis", crs.replace(':', "-")));
        let save = format!("project.saveAs={}", serde_json::json!({"path": project}));
        let out = cli(&["--strict", "--data", path, "--cmd", &save]);
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(0), "{crs}: {err}");
        assert!(!err.contains("dropped.vertical-crs"), "{crs}: {err}");
        let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&project).unwrap()).unwrap();
        let vertical = &saved["maps"][0]["layers"][0]["dataset"]["crs_block"]["vertical"];
        assert!(vertical.to_string().contains(recorded), "{crs}: {vertical}");
    }
}

/// Analyze reports what a GeoLens upload changes, so a strict run stops before the publish.
#[test]
fn a_strict_geolens_analyze_stops_before_anything_is_sent() {
    use std::io::{Read, Write};
    let dir = super::TempDir::new("strict-geolens");
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/api", listener.local_addr().unwrap());
    let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let seen = asked.clone();
    let serve = move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut buf = [0u8; 16 << 10];
            let n = stream.read(&mut buf).unwrap_or(0);
            let line = String::from_utf8_lossy(&buf[..n]).lines().next().unwrap_or("").to_string();
            let capabilities = line.starts_with("GET /api/capabilities/");
            seen.lock().unwrap().push(line);
            let (status, body) = if capabilities {
                let body = r#"{"publish_contract":2,"upload":{"max_file_size_bytes":1048576,"allowed_extensions":[".fgb"],"presigned":false},"status_order":["draft","published"],"flags":{"require_metadata_for_publish":false},"me":{"username":"p","permissions":["read","upload"],"key":{"scope":"publish"}}}"#;
                (200, body)
            } else {
                (503, "{}")
            };
            let _ = write!(stream, "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        }
    };
    std::thread::Builder::new().name("geolens stand-in".into()).spawn(serve).unwrap();
    let run = |args: &[&str]| {
        let out = super::command(&dir, &[&["run", "--no-plugins"], args].concat()).output().unwrap();
        (out.status.code(), String::from_utf8_lossy(&out.stderr).into_owned())
    };
    std::fs::write(
        dir.0.join("sites.geojson"),
        r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"n":1},"geometry":{"type":"Point","coordinates":[1,1]}}]}"#,
    )
    .unwrap();
    let new = format!(r#"connection.new={{"kind":"ogcapi","name":"GeoLens","address":"{address}","auth":"header","keyName":"X-Api-Key"}}"#);
    let login = r#"connection.login={"id":"GeoLens","apiKey":"glk-synthetic-publish-key","allowInsecure":true}"#;
    let field = r#"edit.addField={"layer":"sites","name":"built","type":"date"}"#;
    let analyze = r#"share.analyzeGeoLens={"layer":"sites","connection":"GeoLens"}"#;
    let publish = r#"share.publishGeoLens={"layer":"sites","connection":"GeoLens"}"#;
    let steps = ["--data", "sites.geojson", "--cmd", &new, "--cmd", login, "--cmd", field, "--cmd", analyze];
    let (code, err) = run(&[&["--strict"], &steps[..], &["--cmd", publish]].concat());
    assert_eq!(code, Some(3), "{err}");
    assert!(err.contains("changed.date-type (1 notice)"), "{err}");
    let asked = std::mem::take(&mut *asked.lock().unwrap());
    assert!(!asked.is_empty() && asked.iter().all(|line| line.starts_with("GET ")), "{asked:?}");
    let (code, err) = run(&[&["--strict", "--allow", "changed.date-type"], &steps[..]].concat());
    assert_eq!(code, Some(0), "{err}");
}
