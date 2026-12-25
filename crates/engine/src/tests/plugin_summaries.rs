//! A plugin command's `cube.reduce` or `cube.trend` on a STAC collection, run by the app, reads its
//! slices off the frame, and the command runs again once they have landed (#3183).
use super::*;

/// A collection "s2" of `dates` dates of a 4 × 4 band over [10, 11] × [45, 46], date k's cells all
/// 10 (k + 1): its STAC API's address.
fn collection(dates: usize) -> String {
    collection_of(dates, 0.25)
}

/// A collection "s2" of `dates` dates of a 4 × 4 band of `pixel`° cells from (10, 46), date k's
/// cells all 10 (k + 1), its items over [10, 11] × [45, 46]: its STAC API's address. The band is
/// each item's B04, and its B08 and B11 too.
fn collection_of(dates: usize, pixel: f64) -> String {
    collection_with(dates, pixel, &[])
}

/// [`collection_of`] with `extra` items too, as their JSON.
fn collection_with(dates: usize, pixel: f64, extra: &[&str]) -> String {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
    let band = |k: usize| {
        let t = GeoTransform { origin_x: 10.0, origin_y: 46.0, pixel_width: pixel, pixel_height: -pixel };
        let r = Raster::new("r", 4, 4, vec![vec![10.0 * (k + 1) as f32; 16]], t, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        rustgis_data::raster::cogwrite::write(&r, 0).unwrap()
    };
    let (files, _) = serve_ranged_files((0..dates).map(|k| (format!("/b{k}.tif"), band(k))).collect());
    let features: Vec<String> = (0..dates)
        .map(|k| {
            let d = format!("2024-{:02}-01", k + 1);
            format!(
                r#"{{"type": "Feature", "id": "s{k}", "collection": "s2", "bbox": [10, 45, 11, 46], "geometry": null,
                   "properties": {{"datetime": "{d}T00:00:00Z", "bdc:tiles": ["t1"]}},
                   "assets": {{"B04": {{"href": "{files}/b{k}.tif"}}, "B08": {{"href": "{files}/b{k}.tif"}},
                              "B11": {{"href": "{files}/b{k}.tif"}}}}}}"#
            )
        })
        .collect();
    let features: Vec<String> = features.into_iter().chain(extra.iter().map(|e| e.to_string())).collect();
    let search = format!(r#"{{"type": "FeatureCollection", "features": [{}]}}"#, features.join(","));
    format!("{}/v1", serve_routes(vec![("/v1/search", search)], 64))
}

/// `cube.reduce`'s parameters for the collection at `api`, with `stat`.
fn reduce(api: &str, stat: &str) -> Value {
    json!({"url": api, "collection": "s2", "asset": "B04", "bbox": [10, 45, 11, 46], "start": "2024-01-01", "end": "2024-12-31", "stat": stat})
}

/// The plugin commands run again once their reads have landed, waited for (they read on threads).
fn ran_again(s: &mut Session) -> Vec<(String, crate::CmdResult)> {
    let started = web_time::Instant::now();
    loop {
        let ran = s.poll_plugin_retries();
        if !ran.is_empty() || started.elapsed() > web_time::Duration::from_secs(60) {
            return ran;
        }
        std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: the reads land on their threads, polled as the frame loop polls them
    }
}

/// The first cell of layer `id`'s first band.
fn first_cell(s: &Session, id: &Value) -> f32 {
    let l = s.map().layer(u32::try_from(id.as_u64().unwrap()).unwrap()).unwrap();
    l.raster.as_ref().unwrap().preview_ok("test fixture").unwrap().bands[0].data[0]
}

/// The call answers pending and adds nothing; the read runs off the frame, named for the plugin's
/// command, and the command runs again once it has landed, adding the layer as one undo step.
/// Clicked again meanwhile, it waits for the same read. Run another way (the command line, a
/// script), the same command waits for the read, and a summary of layers is read in the call.
#[test]
fn a_plugins_summary_of_a_collection_is_read_off_the_frame() {
    let mut s = world();
    plugin("eng-summary", &["edit", "files", "network"]);
    // Its collection is served from this computer.
    fetch_mode(true, true);
    let api = collection(3);
    let (undo, layers) = (s.undo.len(), s.map().layers.len());
    let p = json!({"op": "cube.reduce", "params": reduce(&api, "mean")});
    assert_eq!(s.run_leaving_downloads("plugin:eng-summary/f", &p).unwrap(), json!({"pending": true, "reading": ["cube.reduce"]}));
    assert_eq!((s.undo.len(), s.map().layers.len()), (undo, layers), "nothing added, and no undo step");
    assert!(s.take_url_requests().is_empty(), "nothing for the app to download");
    let under_way = s.plugin_summaries();
    assert_eq!(under_way.len(), 1);
    assert_eq!(under_way[0].command, "plugin:eng-summary/f");
    s.run_leaving_downloads("plugin:eng-summary/f", &p).unwrap();
    assert_eq!(s.plugin_summaries().len(), 1, "clicked again, the same read");
    let ran = ran_again(&mut s);
    assert_eq!(ran.len(), 1, "{ran:?}");
    assert_eq!(ran[0].0, "plugin:eng-summary/f");
    let answer = ran[0].1.as_ref().unwrap();
    assert_eq!(answer["dates"], 3, "{answer}");
    assert_eq!(first_cell(&s, &answer["layers"][0]), 20.0, "the mean of 10, 20 and 30");
    assert_eq!((s.undo.len(), s.map().layers.len()), (undo + 1, layers + 1), "one layer, one undo step");
    assert!(s.plugin_summaries().is_empty() && !s.plugin_retries_waiting());
    assert!(s.poll_plugin_retries().is_empty(), "run once");
    // Run another way, it waits for the read.
    let max = s.run("plugin:eng-summary/f", &json!({"op": "cube.reduce", "params": reduce(&api, "max")})).unwrap();
    assert_eq!(first_cell(&s, &max["layers"][0]), 30.0);
    assert!(s.plugin_summaries().is_empty() && !s.plugin_retries_waiting());
    // A summary of layers is read in the call, as before.
    let names: Vec<String> = [&answer["layers"][0], &max["layers"][0]]
        .iter()
        .map(|id| s.map().layer(id.as_u64().unwrap() as u32).unwrap().name.clone())
        .collect();
    let q = json!({"op": "cube.reduce", "params": {"layers": names, "dates": ["2024-01-01", "2024-02-01"], "stat": "min"}});
    let min = s.run_leaving_downloads("plugin:eng-summary/f", &q).unwrap();
    assert_eq!(first_cell(&s, &min["layers"][0]), 20.0, "{min}");
    assert!(s.plugin_summaries().is_empty() && !s.plugin_retries_waiting());
    rustgis_plugins::unload("eng-summary");
}

/// Two summaries in one call are both left, read one after the other, and the command runs again
/// once, when both have landed: both layers in one undo step.
#[test]
fn two_summaries_in_one_call_run_the_command_again_once() {
    let mut s = world();
    fetch_mode(true, true);
    let api = collection(3);
    let id = "eng-summary-two";
    let calls = [json!({"op": "cube.reduce", "params": reduce(&api, "min")}), json!({"op": "cube.reduce", "params": reduce(&api, "max")})];
    let wasm = rustgis_plugins::testing::wasm_with_host_calls(&calls);
    assert!(!wasm.is_empty());
    let manifest = rustgis_plugins::testing::manifest(id, &["edit", "files", "network"]);
    let package = rustgis_plugins::testing::zip_of(&[("plugin.json", manifest.as_bytes()), ("plugin.wasm", &wasm)]);
    rustgis_plugins::load(rustgis_plugins::Package::from_zip(&package).unwrap(), "test").unwrap();
    let (undo, layers) = (s.undo.len(), s.map().layers.len());
    let answer = s.run_leaving_downloads(&format!("plugin:{id}/f"), &json!({})).unwrap();
    assert_eq!(answer, json!({"pending": true, "reading": ["cube.reduce", "cube.reduce"]}));
    assert_eq!(s.plugin_summaries().len(), 2);
    let ran = ran_again(&mut s);
    assert_eq!(ran.len(), 1, "{ran:?}");
    // The module answers its last call's reply: the max.
    let max = ran[0].1.as_ref().unwrap();
    assert_eq!(first_cell(&s, &max["layers"][0]), 30.0, "{max}");
    assert_eq!((s.undo.len(), s.map().layers.len()), (undo + 1, layers + 2));
    let min = s.map().layers.iter().find(|l| l.name.contains(" min ")).map(|l| json!(l.id)).unwrap();
    assert_eq!(first_cell(&s, &min), 10.0);
    assert!(s.plugin_summaries().is_empty() && !s.plugin_retries_waiting());
    rustgis_plugins::unload(id);
}

/// Cancelled, the read answers the command's call run again with that error, and nothing is added.
#[test]
fn a_cancelled_summary_is_the_calls_error() {
    let mut s = world();
    plugin("eng-summary-cancel", &["edit", "files", "network"]);
    fetch_mode(true, true);
    let api = collection(3);
    let (undo, layers) = (s.undo.len(), s.map().layers.len());
    let p = json!({"op": "cube.reduce", "params": reduce(&api, "mean")});
    // Held before it starts, so the Cancel comes first.
    let turn = crate::cmd::plugins::summary::hold_turn();
    s.run_leaving_downloads("plugin:eng-summary-cancel/f", &p).unwrap();
    let under_way = s.plugin_summaries();
    s.cancel_plugin_summary(under_way[0].id);
    assert!(s.plugin_summaries()[0].cancelled);
    drop(turn);
    let ran = ran_again(&mut s);
    assert_eq!(ran.len(), 1, "{ran:?}");
    assert!(ran[0].1.as_ref().is_err_and(|e| e.contains("cube.reduce was cancelled")), "{ran:?}");
    assert_eq!((s.undo.len(), s.map().layers.len()), (undo, layers), "nothing added");
    assert!(s.plugin_summaries().is_empty() && !s.plugin_retries_waiting());
    rustgis_plugins::unload("eng-summary-cancel");
}

/// A trend over a collection is read off the frame the same way; its parameters are checked in the
/// call, so one that can't be worked out is said at once.
#[test]
fn a_plugins_trend_of_a_collection_is_read_off_the_frame() {
    let mut s = world();
    plugin("eng-summary-trend", &["edit", "files", "network"]);
    fetch_mode(true, true);
    let api = collection(6);
    let mut p = reduce(&api, "mean");
    if let Some(o) = p.as_object_mut() {
        o.remove("stat");
    }
    // Two dates: too few for a trend, said in the call, and nothing left to read.
    let mut short = p.clone();
    short["end"] = json!("2024-02-28");
    let e = s.run_leaving_downloads("plugin:eng-summary-trend/f", &json!({"op": "cube.trend", "params": short})).unwrap_err();
    assert!(e.contains("a trend needs"), "{e}");
    assert!(s.plugin_summaries().is_empty() && !s.plugin_retries_waiting());
    let layers = s.map().layers.len();
    let answer = s.run_leaving_downloads("plugin:eng-summary-trend/f", &json!({"op": "cube.trend", "params": p})).unwrap();
    assert_eq!(answer, json!({"pending": true, "reading": ["cube.trend"]}));
    let ran = ran_again(&mut s);
    let answer = ran[0].1.as_ref().unwrap();
    assert_eq!(answer["layers"].as_array().map(Vec::len), Some(4), "{answer}");
    assert_eq!(s.map().layers.len(), layers + 4);
    rustgis_plugins::unload("eng-summary-trend");
}

/// Loads plugin `id`, whose commands make `commands`' calls (each its list, by its one-letter id).
fn calls_plugin(id: &str, commands: &[(char, &[Value])]) {
    let wasm = rustgis_plugins::testing::wasm_with_host_calls_by_command(commands);
    assert!(!wasm.is_empty());
    let manifest = rustgis_plugins::testing::manifest(id, &["edit", "files", "network"]);
    let package = rustgis_plugins::testing::zip_of(&[("plugin.json", manifest.as_bytes()), ("plugin.wasm", &wasm)]);
    rustgis_plugins::load(rustgis_plugins::Package::from_zip(&package).unwrap(), "test").unwrap();
}

/// `cube.reduce` of the collection at `api` with `stat`, as a plugin's call.
fn reduce_call(api: &str, stat: &str) -> Value {
    json!({"op": "cube.reduce", "params": reduce(api, stat)})
}

/// Two commands waiting for one read add what it read without copying it: their layers hold the
/// same pixels and GeoTIFF, made on the read's thread.
#[test]
fn commands_sharing_a_summary_share_its_pixels() {
    let mut s = world();
    fetch_mode(true, true);
    let api = collection(3);
    let id = "eng-summary-shared";
    let mean = [reduce_call(&api, "mean")];
    calls_plugin(id, &[('h', &mean), ('f', &mean)]);
    // Held back, so both commands ask for it before it lands.
    let turn = crate::cmd::plugins::summary::hold_turn();
    for command in ["h", "f"] {
        let answer = s.run_leaving_downloads(&format!("plugin:{id}/{command}"), &json!({})).unwrap();
        assert_eq!(answer, json!({"pending": true, "reading": ["cube.reduce"]}), "{command}");
    }
    assert_eq!(s.plugin_summaries().len(), 1, "one read for both");
    drop(turn);
    let ran = ran_again(&mut s);
    assert_eq!(ran.len(), 2, "{ran:?}");
    let raster = |answer: &crate::CmdResult| {
        let id = u32::try_from(answer.as_ref().unwrap()["layers"][0].as_u64().unwrap()).unwrap();
        s.map().layer(id).unwrap().raster.clone().unwrap()
    };
    let (a, b) = (raster(&ran[0].1), raster(&ran[1].1));
    assert!(std::sync::Arc::ptr_eq(a.preview_ok("test fixture").unwrap(), b.preview_ok("test fixture").unwrap()), "the same pixels");
    assert!(std::sync::Arc::ptr_eq(a.embedded.as_ref().unwrap(), b.embedded.as_ref().unwrap()), "the same GeoTIFF");
    rustgis_plugins::unload(id);
}

/// A summary that has landed, its command still waiting for another of its requests, counts among
/// those held: no more than [`MAX_SUMMARIES`] are held at once.
///
/// [`MAX_SUMMARIES`]: crate::cmd::plugins::summary::MAX_SUMMARIES
#[test]
fn a_summary_landed_and_held_counts_among_those_read() {
    let mut s = world();
    fetch_mode(true, true);
    let api = collection(3);
    let id = "eng-summary-held";
    let first = [reduce_call(&api, "mean"), json!({"op": "layer.addUrl", "params": {"url": "https://x.org/held.csv"}})];
    let more: Vec<Value> = ["min", "max", "sum", "std"].iter().map(|stat| reduce_call(&api, stat)).collect();
    calls_plugin(id, &[('f', &first), ('h', &more)]);
    let answer = s.run_leaving_downloads(&format!("plugin:{id}/f"), &json!({})).unwrap();
    assert_eq!(answer["reading"], json!(["cube.reduce"]), "{answer}");
    // It lands; the command still waits for its download.
    let started = web_time::Instant::now();
    while !s.plugin_summaries().is_empty() && started.elapsed() < web_time::Duration::from_secs(60) {
        assert!(s.poll_plugin_retries().is_empty());
        std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: the read lands on its thread, polled as the frame loop polls it
    }
    assert!(s.plugin_summaries().is_empty() && s.plugin_retries_waiting());
    // Four more would hold five.
    let e = s.run_leaving_downloads(&format!("plugin:{id}/h"), &json!({})).unwrap_err();
    assert!(e.contains("already being read"), "{e}");
    assert!(s.plugin_summaries().is_empty(), "none of them started");
    rustgis_plugins::unload(id);
}

/// A read asked for again by the next call, beside new ones, is counted once: with two under way,
/// a call asking for one of them and two more holds four, and is let through.
#[test]
fn a_summary_asked_again_is_counted_once() {
    let mut s = world();
    fetch_mode(true, true);
    let api = collection(3);
    let id = "eng-summary-again";
    let (a, b, c, d) = (reduce_call(&api, "mean"), reduce_call(&api, "min"), reduce_call(&api, "max"), reduce_call(&api, "sum"));
    calls_plugin(id, &[('h', &[a.clone(), b]), ('f', &[a, c, d])]);
    let turn = crate::cmd::plugins::summary::hold_turn();
    s.run_leaving_downloads(&format!("plugin:{id}/h"), &json!({})).unwrap();
    assert_eq!(s.plugin_summaries().len(), 2);
    let answer = s.run_leaving_downloads(&format!("plugin:{id}/f"), &json!({})).unwrap();
    assert_eq!(answer["reading"].as_array().map(Vec::len), Some(3), "{answer}");
    assert_eq!(s.plugin_summaries().len(), 4);
    drop(turn);
    let ran = ran_again(&mut s);
    assert!(!ran.is_empty(), "they land");
    rustgis_plugins::unload(id);
}

/// A project replacing this one stops its summaries: a summary of the new project isn't held
/// behind them.
#[test]
fn a_new_project_stops_the_summaries_of_the_old() {
    let mut s = world();
    plugin("eng-summary-new-project", &["edit", "files", "network"]);
    fetch_mode(true, true);
    let api = collection(3);
    // A read of the old project that lasts until it is stopped.
    s.start_test_summary("plugin:eng-summary-new-project/f");
    s.run("project.sample", &Value::Null).unwrap();
    assert!(s.plugin_summaries().is_empty(), "not the new project's");
    s.run_leaving_downloads("plugin:eng-summary-new-project/f", &reduce_call(&api, "mean")).unwrap();
    let ran = ran_again(&mut s);
    assert_eq!(ran.len(), 1, "the new project's read lands: {ran:?}");
    assert!(ran[0].1.is_ok(), "{ran:?}");
    rustgis_plugins::unload("eng-summary-new-project");
}

/// A command that replaced the project and then failed gives the old one back: the summaries the
/// replacement started stop with it, so the old project's next one isn't held behind them.
#[test]
fn a_project_given_back_stops_the_summaries_of_its_replacement() {
    let mut s = world();
    plugin("eng-summary-given-back", &["edit", "files", "network"]);
    fetch_mode(true, true);
    let api = collection(3);
    let e = s.guarded("test", true, |s| {
        s.run("project.sample", &Value::Null)?;
        // A read of the replacement that lasts until it is stopped.
        s.start_test_summary("plugin:eng-summary-given-back/f");
        Err("failed once the project was replaced".to_string())
    });
    assert!(e.is_err());
    assert!(s.plugin_summaries().is_empty(), "not the replacement's");
    s.run_leaving_downloads("plugin:eng-summary-given-back/f", &reduce_call(&api, "mean")).unwrap();
    let ran = ran_again(&mut s);
    assert_eq!(ran.len(), 1, "the old project's read lands: {ran:?}");
    assert!(ran[0].1.is_ok(), "{ran:?}");
    rustgis_plugins::unload("eng-summary-given-back");
}

/// A trend over a large grid plans all four of its outputs, with their GeoTIFFs: its run doesn't
/// cap them, only its area (`MAX_TREND_CELLS`).
#[test]
fn a_large_trend_plans_its_whole_output() {
    let mut s = world();
    fetch_mode(true, true);
    // 1° in cells of 0.000201°: about 4,976 × 4,976 cells, within a trend's area.
    let api = collection_of(4, 0.000201);
    let mut p = reduce(&api, "mean");
    p.as_object_mut().unwrap().remove("stat");
    let run = crate::cmd::cube::trend_start(&mut s, &p).unwrap();
    let whole = 4_975u64 * 4_975 * 4 * 8;
    assert!(run.output_bytes() >= whole, "{} bytes planned, not the {whole} its outputs hold", run.output_bytes());
}

/// A command that failed leaves the summaries as they were before it: one it started stops, so the
/// next isn't held behind it.
#[test]
fn a_failed_command_stops_the_summaries_it_started() {
    let mut s = world();
    plugin("eng-summary-failed", &["edit", "files", "network"]);
    fetch_mode(true, true);
    let api = collection(3);
    let e = s.guarded("test", true, |s| {
        // A read that lasts until it is stopped.
        s.start_test_summary("plugin:eng-summary-failed/f");
        Err("failed once the read had started".to_string())
    });
    assert!(e.is_err());
    assert!(s.plugin_summaries().is_empty(), "not the failed command's");
    s.run_leaving_downloads("plugin:eng-summary-failed/f", &reduce_call(&api, "mean")).unwrap();
    let ran = ran_again(&mut s);
    assert_eq!(ran.len(), 1, "the next read lands: {ran:?}");
    assert!(ran[0].1.is_ok(), "{ran:?}");
    rustgis_plugins::unload("eng-summary-failed");
}

/// A summary of several bands plans an output band for each, but firstDate one for all of them:
/// one date a cell, the same for its bands.
#[test]
fn a_first_date_of_several_bands_plans_one_output() {
    let mut s = world();
    fetch_mode(true, true);
    let api = collection(3);
    let planned = |s: &mut Session, stat: &str| {
        let mut p = reduce(&api, stat);
        let o = p.as_object_mut().unwrap();
        o.remove("asset");
        o.insert("assets".into(), json!(["B04", "B08", "B11"]));
        crate::cmd::cube::reduce_start(s, &p).unwrap().output_bytes()
    };
    // 4 × 4 cells, 8 bytes each for the raster and its GeoTIFF.
    assert_eq!(planned(&mut s, "mean"), 16 * 3 * 8, "a band each");
    assert_eq!(planned(&mut s, "firstDate"), 16 * 8, "one for all three");
}

/// In the browser, which has no thread to read on, a plugin's summary of a collection is left too
/// and run with callbacks once its call is kept (#3883): the call answers pending, the read is
/// under way for the plugin's command with its progress, and the command runs again once it has
/// landed, adding the layer as one undo step; a trend too. Two left by one call run one after the
/// other. Cancelled, the read is the call's error.
#[test]
fn a_plugins_summary_in_the_browser_is_run_with_callbacks() {
    let mut s = world();
    s.set_cubes_with_callbacks(true);
    plugin("eng-summary-callbacks", &["edit", "files", "network"]);
    fetch_mode(true, true);
    let api = collection(4);
    let (undo, layers) = (s.undo.len(), s.map().layers.len());
    let p = json!({"op": "cube.reduce", "params": reduce(&api, "mean")});
    assert_eq!(
        s.run_leaving_downloads("plugin:eng-summary-callbacks/f", &p).unwrap(),
        json!({"pending": true, "reading": ["cube.reduce"]})
    );
    assert_eq!((s.undo.len(), s.map().layers.len()), (undo, layers), "nothing added, and no undo step");
    assert_eq!(s.plugin_summaries().len(), 1);
    let ran = ran_again(&mut s);
    assert_eq!(ran.len(), 1, "{ran:?}");
    let answer = ran[0].1.as_ref().unwrap();
    assert_eq!(answer["dates"], 4, "{answer}");
    assert_eq!(first_cell(&s, &answer["layers"][0]), 25.0, "the mean of 10, 20, 30 and 40");
    assert_eq!((s.undo.len(), s.map().layers.len()), (undo + 1, layers + 1), "one layer, one undo step");
    assert!(s.plugin_summaries().is_empty() && !s.plugin_retries_waiting());
    // The same summary waited for, as the desktop's command line reads it: the same cells.
    s.set_cubes_with_callbacks(false);
    let waited = s.run("plugin:eng-summary-callbacks/f", &p).unwrap();
    let cells = |s: &Session, id: &Value| {
        let l = s.map().layer(u32::try_from(id.as_u64().unwrap()).unwrap()).unwrap();
        l.raster.as_ref().unwrap().preview_ok("test fixture").unwrap().bands[0].data.clone()
    };
    assert_eq!(cells(&s, &answer["layers"][0]), cells(&s, &waited["layers"][0]));
    s.set_cubes_with_callbacks(true);
    // A trend, its four layers.
    let t = json!({"op": "cube.trend", "params": {"url": api, "collection": "s2", "asset": "B04", "bbox": [10, 45, 11, 46],
        "start": "2024-01-01", "end": "2024-12-31", "test": "original"}});
    assert_eq!(s.run_leaving_downloads("plugin:eng-summary-callbacks/f", &t).unwrap()["pending"], true);
    let ran = ran_again(&mut s);
    let trend = ran[0].1.as_ref().unwrap();
    assert_eq!(trend["layers"].as_array().map(Vec::len), Some(4), "{trend}");
    // Cancelled once under way: the call's error, and nothing added.
    let layers = s.map().layers.len();
    let q = json!({"op": "cube.reduce", "params": reduce(&api, "max")});
    assert_eq!(s.run_leaving_downloads("plugin:eng-summary-callbacks/f", &q).unwrap()["pending"], true);
    let id = s.plugin_summaries()[0].id;
    s.cancel_plugin_summary(id);
    let ran = ran_again(&mut s);
    assert_eq!(ran.len(), 1, "{ran:?}");
    assert!(ran[0].1.as_ref().is_err_and(|e| e.contains("cube.reduce was cancelled")), "{:?}", ran[0].1);
    assert_eq!(s.map().layers.len(), layers, "nothing added");
    rustgis_plugins::unload("eng-summary-callbacks");
}

/// Two summaries one plugin call leaves in the browser are run with callbacks one after the other,
/// the second started once the first has landed, and the command runs again once, when both have.
#[test]
fn two_summaries_in_the_browser_run_one_after_the_other() {
    let mut s = world();
    s.set_cubes_with_callbacks(true);
    fetch_mode(true, true);
    let api = collection(3);
    let id = "eng-summary-callbacks-two";
    let calls = [json!({"op": "cube.reduce", "params": reduce(&api, "min")}), json!({"op": "cube.reduce", "params": reduce(&api, "max")})];
    let wasm = rustgis_plugins::testing::wasm_with_host_calls(&calls);
    let manifest = rustgis_plugins::testing::manifest(id, &["edit", "files", "network"]);
    let package = rustgis_plugins::testing::zip_of(&[("plugin.json", manifest.as_bytes()), ("plugin.wasm", &wasm)]);
    rustgis_plugins::load(rustgis_plugins::Package::from_zip(&package).unwrap(), "test").unwrap();
    let (undo, layers) = (s.undo.len(), s.map().layers.len());
    let answer = s.run_leaving_downloads(&format!("plugin:{id}/f"), &json!({})).unwrap();
    assert_eq!(answer, json!({"pending": true, "reading": ["cube.reduce", "cube.reduce"]}));
    assert_eq!(s.plugin_summaries().len(), 2);
    let ran = ran_again(&mut s);
    assert_eq!(ran.len(), 1, "{ran:?}");
    let max = ran[0].1.as_ref().unwrap();
    assert_eq!(first_cell(&s, &max["layers"][0]), 30.0, "{max}");
    assert_eq!((s.undo.len(), s.map().layers.len()), (undo + 1, layers + 2));
    rustgis_plugins::unload(id);
}

/// In the browser, which can't tell how much memory there is, the summaries plugin commands have
/// left, read or landed, are held to a room for them together (#4465): each counted at the most
/// its command can make, the one past the room is refused, saying to run the commands waiting for
/// theirs first, and those before it are kept and land. The desktop measures its room instead.
#[test]
fn the_browsers_summaries_are_held_to_its_room_for_them() {
    let mut s = world();
    s.set_cubes_with_callbacks(true);
    fetch_mode(true, true);
    let api = collection(3);
    // Room for two summaries' most.
    crate::cmd::plugins::summary::BROWSER_ROOM.with(|r| r.set(Some((2_500, 1_000))));
    let ids = ["eng-summary-room-a", "eng-summary-room-b", "eng-summary-room-c"];
    for id in ids {
        plugin(id, &["edit", "files", "network"]);
    }
    let p = |stat: &str| json!({"op": "cube.reduce", "params": reduce(&api, stat)});
    assert_eq!(s.run_leaving_downloads(&format!("plugin:{}/f", ids[0]), &p("min")).unwrap()["pending"], true);
    assert_eq!(s.run_leaving_downloads(&format!("plugin:{}/f", ids[1]), &p("max")).unwrap()["pending"], true);
    let e = s.run_leaving_downloads(&format!("plugin:{}/f", ids[2]), &p("mean")).unwrap_err();
    assert!(e.contains("more than the 1 MB the web app keeps for them") && e.contains("run the plugin commands waiting"), "{e}");
    let kept: Vec<String> = s.plugin_summaries().into_iter().map(|u| u.command).collect();
    assert_eq!(kept, vec![format!("plugin:{}/f", ids[0]), format!("plugin:{}/f", ids[1])], "those before it are kept");
    // They land, their commands run again with their layers; then there is room again.
    let mut ran = Vec::new();
    while ran.len() < 2 {
        let now = ran_again(&mut s);
        assert!(!now.is_empty(), "{ran:?}");
        ran.extend(now);
    }
    assert!(ran.iter().all(|(_, r)| r.as_ref().is_ok_and(|a| a["layers"].as_array().is_some_and(|l| l.len() == 1))), "{ran:?}");
    assert_eq!(s.run_leaving_downloads(&format!("plugin:{}/f", ids[2]), &p("mean")).unwrap()["pending"], true);
    // Back to the defaults for the tests after it on this thread.
    s.set_cubes_with_callbacks(false);
    crate::cmd::plugins::summary::BROWSER_ROOM.with(|r| r.set(None));
    for id in ids {
        rustgis_plugins::unload(id);
    }
}

/// In the browser a summary is held to its room again once its cube is built and its layers'
/// real size known, before any slice is read (#4465): a seasonal trend, say, needs fewer pairs of
/// dates a cell than its command's most at the call assumes, so its outputs can be larger. Past
/// the room, the run fails, saying so, and nothing is added. The summaries already made, wherever
/// they are kept until their commands run again, count by what they hold.
#[test]
fn a_browser_summary_is_held_to_the_room_by_its_real_size() {
    use std::sync::atomic::Ordering;
    let mut s = world();
    s.set_cubes_with_callbacks(true);
    fetch_mode(true, true);
    let api = collection(3);
    let id = "eng-summary-real-size";
    plugin(id, &["edit", "files", "network"]);
    let p = json!({"op": "cube.reduce", "params": reduce(&api, "mean")});
    // At the call it counts at its command's most, 1 byte; its 4 × 4 outputs hold more.
    crate::cmd::plugins::summary::BROWSER_ROOM.with(|r| r.set(Some((100, 1))));
    let layers = s.map().layers.len();
    assert_eq!(s.run_leaving_downloads(&format!("plugin:{id}/f"), &p).unwrap()["pending"], true);
    let ran = ran_again(&mut s);
    let e = ran[0].1.as_ref().unwrap_err();
    assert!(e.contains("its layers would hold") && e.contains("the web app keeps for them"), "{e}");
    assert_eq!(s.map().layers.len(), layers, "nothing added");
    // What the summaries made hold counts at the call, wherever they are kept.
    s.url_waits.summary_bytes.store(10_000, Ordering::Relaxed);
    crate::cmd::plugins::summary::BROWSER_ROOM.with(|r| r.set(Some((10_000, 1))));
    let e = s.run_leaving_downloads(&format!("plugin:{id}/f"), &p).unwrap_err();
    assert!(e.contains("more than the 1 MB the web app keeps for them"), "{e}");
    s.url_waits.summary_bytes.store(0, Ordering::Relaxed);
    crate::cmd::plugins::summary::BROWSER_ROOM.with(|r| r.set(None));
    s.set_cubes_with_callbacks(false);
    rustgis_plugins::unload(id);
}

/// In the browser, what building a summary's cube says (an item left out) is said once the summary
/// lands, as the desktop says it once the cube is built (#4465): though its command never runs
/// again (its call replaced), and once only when it does. A clean collection says nothing of it.
#[test]
fn a_browser_summarys_build_notices_are_said_when_it_lands() {
    let mut s = world();
    s.set_cubes_with_callbacks(true);
    fetch_mode(true, true);
    let id = "eng-summary-build-said";
    plugin(id, &["edit", "files", "network"]);
    // An item with B04 alone, left out of a summary of B04 and B08.
    let lacking = r#"{"type": "Feature", "id": "x", "collection": "s2", "bbox": [10, 45, 11, 46], "geometry": null,
        "properties": {"datetime": "2024-06-01T00:00:00Z", "bdc:tiles": ["t1"]}, "assets": {"B04": {"href": "https://x.invalid/x.tif"}}}"#;
    let two = |api: &str, stat: &str| {
        let mut p = reduce(api, stat);
        if let Some(o) = p.as_object_mut() {
            o.remove("asset");
            o.insert("assets".into(), json!(["B04", "B08"]));
        }
        json!({"op": "cube.reduce", "params": p})
    };
    let left_out = |s: &Session, mark: u64| s.notices_since(mark).iter().filter(|n| n.text.contains("left out")).count();
    // Its command never runs again: still said, once.
    let lossy = collection_with(3, 0.25, &[lacking]);
    let mark = s.notice_mark();
    let p = two(&lossy, "mean");
    assert_eq!(s.run_leaving_downloads(&format!("plugin:{id}/f"), &p).unwrap()["pending"], true);
    s.plugin_retries.clear();
    let started = web_time::Instant::now();
    while s.url_waits.held_summaries() == 0 && started.elapsed() < web_time::Duration::from_secs(60) {
        s.poll_plugin_retries();
        std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: the read lands on its thread, polled as the frame loop polls it
    }
    assert_eq!(left_out(&s, mark), 1, "{:?}", s.notices_since(mark));
    // Its command runs again: said once, not again as it adds the layers.
    let mark = s.notice_mark();
    let q = two(&lossy, "first");
    assert_eq!(s.run_leaving_downloads(&format!("plugin:{id}/f"), &q).unwrap()["pending"], true);
    let ran = ran_again(&mut s);
    assert!(ran[0].1.is_ok(), "{ran:?}");
    assert_eq!(left_out(&s, mark), 1, "{:?}", s.notices_since(mark));
    // A clean collection: nothing of the kind.
    let mark = s.notice_mark();
    let r = two(&collection(3), "median");
    assert_eq!(s.run_leaving_downloads(&format!("plugin:{id}/f"), &r).unwrap()["pending"], true);
    assert!(ran_again(&mut s)[0].1.is_ok());
    assert_eq!(left_out(&s, mark), 0, "{:?}", s.notices_since(mark));
    s.set_cubes_with_callbacks(false);
    rustgis_plugins::unload(id);
}

/// A browser summary whose run fails once its cube is built (here refused for its real size) still
/// says what building the cube left out, once, as the desktop has by then (#4465).
#[test]
fn a_browser_summary_failing_after_its_build_says_what_it_left_out() {
    let mut s = world();
    s.set_cubes_with_callbacks(true);
    fetch_mode(true, true);
    let id = "eng-summary-fails-said";
    plugin(id, &["edit", "files", "network"]);
    let lacking = r#"{"type": "Feature", "id": "x", "collection": "s2", "bbox": [10, 45, 11, 46], "geometry": null,
        "properties": {"datetime": "2024-06-01T00:00:00Z", "bdc:tiles": ["t1"]}, "assets": {"B04": {"href": "https://x.invalid/x.tif"}}}"#;
    let mut p = reduce(&collection_with(3, 0.25, &[lacking]), "mean");
    if let Some(o) = p.as_object_mut() {
        o.remove("asset");
        o.insert("assets".into(), json!(["B04", "B08"]));
    }
    crate::cmd::plugins::summary::BROWSER_ROOM.with(|r| r.set(Some((100, 1))));
    let mark = s.notice_mark();
    let call = json!({"op": "cube.reduce", "params": p});
    assert_eq!(s.run_leaving_downloads(&format!("plugin:{id}/f"), &call).unwrap()["pending"], true);
    let ran = ran_again(&mut s);
    assert!(ran[0].1.as_ref().is_err_and(|e| e.contains("its layers would hold")), "{ran:?}");
    let left_out = s.notices_since(mark).iter().filter(|n| n.text.contains("left out")).count();
    assert_eq!(left_out, 1, "{:?}", s.notices_since(mark));
    crate::cmd::plugins::summary::BROWSER_ROOM.with(|r| r.set(None));
    s.set_cubes_with_callbacks(false);
    rustgis_plugins::unload(id);
}

/// A browser summary whose read has answered, its command then run again with other parameters
/// before it lands (the user changed them), is let go: its layers aren't added, and what building
/// its cube left out is said once all the same (#4465).
#[test]
fn a_browser_summary_answered_then_replaced_says_what_it_left_out_once() {
    let mut s = world();
    s.set_cubes_with_callbacks(true);
    fetch_mode(true, true);
    let id = "eng-summary-replaced-said";
    plugin(id, &["edit", "files", "network"]);
    let lacking = r#"{"type": "Feature", "id": "x", "collection": "s2", "bbox": [10, 45, 11, 46], "geometry": null,
        "properties": {"datetime": "2024-06-01T00:00:00Z", "bdc:tiles": ["t1"]}, "assets": {"B04": {"href": "https://x.invalid/x.tif"}}}"#;
    let mut p = reduce(&collection_with(3, 0.25, &[lacking]), "mean");
    if let Some(o) = p.as_object_mut() {
        o.remove("asset");
        o.insert("assets".into(), json!(["B04", "B08"]));
    }
    let layers = s.map().layers.len();
    let mark = s.notice_mark();
    let command = format!("plugin:{id}/f");
    assert_eq!(s.run_leaving_downloads(&command, &json!({"op": "cube.reduce", "params": p})).unwrap()["pending"], true);
    let started = web_time::Instant::now();
    while s.url_waits.summaries_answered() == 0 && started.elapsed() < web_time::Duration::from_secs(60) {
        std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: the read answers on its threads, not landed until polled
    }
    assert_eq!(s.url_waits.summaries_answered(), 1);
    // Its command run again with other parameters, before the first lands: the first is let go.
    let other = json!({"op": "cube.reduce", "params": reduce(&collection(3), "max")});
    assert_eq!(s.run_leaving_downloads(&command, &other).unwrap()["pending"], true);
    let ran = ran_again(&mut s);
    assert_eq!(ran.len(), 1, "{ran:?}");
    let answer = ran[0].1.as_ref().unwrap();
    assert_eq!(first_cell(&s, &answer["layers"][0]), 30.0, "the second's, the max");
    assert_eq!(s.map().layers.len(), layers + 1, "the first's layers aren't added");
    let left_out = s.notices_since(mark).iter().filter(|n| n.text.contains("left out")).count();
    assert_eq!(left_out, 1, "{:?}", s.notices_since(mark));
    s.set_cubes_with_callbacks(false);
    rustgis_plugins::unload(id);
}

/// A browser summary whose read fails once its cube is built (an item's band that can't be read)
/// still says what building the cube left out, once (#4465).
#[test]
fn a_browser_summary_whose_read_fails_says_what_its_build_left_out() {
    let mut s = world();
    s.set_cubes_with_callbacks(true);
    fetch_mode(true, true);
    let id = "eng-summary-read-fails-said";
    plugin(id, &["edit", "files", "network"]);
    let lacking = r#"{"type": "Feature", "id": "x", "collection": "s2", "bbox": [10, 45, 11, 46], "geometry": null,
        "properties": {"datetime": "2024-06-01T00:00:00Z", "bdc:tiles": ["t1"]}, "assets": {"B04": {"href": "https://x.invalid/x.tif"}}}"#;
    let (files, _) = serve_ranged_files(vec![]);
    let unreadable = format!(
        r#"{{"type": "Feature", "id": "y", "collection": "s2", "bbox": [10, 45, 11, 46], "geometry": null,
        "properties": {{"datetime": "2023-12-01T00:00:00Z", "bdc:tiles": ["t1"]}},
        "assets": {{"B04": {{"href": "{files}/gone.tif"}}, "B08": {{"href": "{files}/gone.tif"}}}}}}"#
    );
    let mut p = reduce(&collection_with(3, 0.25, &[lacking, &unreadable]), "mean");
    if let Some(o) = p.as_object_mut() {
        o.remove("asset");
        o.insert("assets".into(), json!(["B04", "B08"]));
    }
    let mark = s.notice_mark();
    assert_eq!(s.run_leaving_downloads(&format!("plugin:{id}/f"), &json!({"op": "cube.reduce", "params": p})).unwrap()["pending"], true);
    let ran = ran_again(&mut s);
    assert!(ran[0].1.is_err(), "{ran:?}");
    let left_out = s.notices_since(mark).iter().filter(|n| n.text.contains("left out")).count();
    assert_eq!(left_out, 1, "{ran:?} {:?}", s.notices_since(mark));
    s.set_cubes_with_callbacks(false);
    rustgis_plugins::unload(id);
}

/// A browser summary whose cube is built but whose run can't be made of it (no date in the months
/// asked for) still says what building the cube left out, once, beside its error (#4465).
#[test]
fn a_browser_summary_refused_after_its_build_says_what_it_left_out() {
    let mut s = world();
    s.set_cubes_with_callbacks(true);
    fetch_mode(true, true);
    let id = "eng-summary-no-months-said";
    plugin(id, &["edit", "files", "network"]);
    let lacking = r#"{"type": "Feature", "id": "x", "collection": "s2", "bbox": [10, 45, 11, 46], "geometry": null,
        "properties": {"datetime": "2024-06-01T00:00:00Z", "bdc:tiles": ["t1"]}, "assets": {"B04": {"href": "https://x.invalid/x.tif"}}}"#;
    let mut p = reduce(&collection_with(3, 0.25, &[lacking]), "mean");
    if let Some(o) = p.as_object_mut() {
        o.remove("asset");
        o.insert("assets".into(), json!(["B04", "B08"]));
        o.insert("months".into(), json!([12]));
    }
    let mark = s.notice_mark();
    assert_eq!(s.run_leaving_downloads(&format!("plugin:{id}/f"), &json!({"op": "cube.reduce", "params": p})).unwrap()["pending"], true);
    let ran = ran_again(&mut s);
    assert!(ran[0].1.is_err(), "{ran:?}");
    let left_out = s.notices_since(mark).iter().filter(|n| n.text.contains("left out")).count();
    assert_eq!(left_out, 1, "{ran:?} {:?}", s.notices_since(mark));
    s.set_cubes_with_callbacks(false);
    rustgis_plugins::unload(id);
}
