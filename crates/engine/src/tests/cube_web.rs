//! `cube.reduce` and `cube.trend` on a STAC collection asked for directly in the web app (#3883),
//! taken natively as the browser takes them (`Session::set_cubes_with_callbacks`): the call answers
//! pending, the read runs with callbacks with its progress and Cancel, and once it lands the app
//! adds its layers with `{"ran"}`, the same cells as the desktop's call waited for.
use super::*;
use std::sync::{Arc, Mutex};

/// The summaries asked for directly that have landed, waited for (their reads answer on threads).
fn landed(s: &mut Session) -> Vec<crate::cmd::plugins::summary::CubeSummaryLanded> {
    let started = web_time::Instant::now();
    loop {
        let landed = s.cube_summaries_landed();
        // An agent's reads in these native tests can wait half a minute on one request.
        if !landed.is_empty() || started.elapsed() > web_time::Duration::from_secs(120) {
            return landed;
        }
        std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: the reads land on their threads, polled as the frame loop polls them
    }
}

/// Layer `id`'s raster.
fn raster_of(s: &Session, id: &Value) -> rustgis_data::raster::Raster {
    let l = s.map().layer(u32::try_from(id.as_u64().unwrap()).unwrap()).unwrap();
    (**l.raster.as_ref().unwrap().preview_ok("test fixture").unwrap()).clone()
}

/// The rasters of the layers `answer` added.
fn rasters_of(s: &Session, answer: &Value) -> Vec<rustgis_data::raster::Raster> {
    answer["layers"].as_array().unwrap().iter().map(|id| raster_of(s, id)).collect()
}

/// `command` with `p` asked for directly in the browser, then added as the app adds it: its call's
/// answer, and what adding it with `"ran"` answered.
fn in_the_browser(s: &mut Session, command: &str, p: &Value) -> (Value, crate::CmdResult) {
    s.set_cubes_with_callbacks(true);
    let answer = s.run(command, p).unwrap();
    let landed = landed(s);
    s.set_cubes_with_callbacks(false);
    assert_eq!(landed.len(), 1, "{landed:?}");
    let l = &landed[0];
    assert_eq!((l.id, l.command, &l.params), (answer["summary"].as_u64().unwrap(), command, p));
    let added = l.ran.clone().and_then(|ran| {
        let mut with = l.params.clone();
        with["ran"] = json!(ran);
        s.run(command, &with)
    });
    (answer, added)
}

/// Asked for directly in the browser, a summary of a collection answers pending, adding nothing and
/// no undo step, and is under way with its command's name; once it lands, its command with `"ran"`
/// adds its layer as one undo step, the same cells, bit for bit, as the desktop's call waited for:
/// the mean, and first by clear share with a mask. A trend too, its four layers. What was added
/// isn't kept to add again, and a summary's number isn't a trend's.
#[test]
fn a_direct_summary_in_the_browser_is_the_one_waited_for() {
    let (api, _) = super::cube_mask::collection();
    let mut s = Session::new(Project::default());
    let base = json!({"url": api, "collection": "s2", "asset": "B04", "bbox": [10, 45, 11, 46], "start": "2023-12-01",
        "end": "2024-02-29"});
    let with = |extra: Value| {
        let mut p = base.clone();
        for (k, v) in extra.as_object().unwrap() {
            p[k] = v.clone();
        }
        p
    };
    let mask = json!({"asset": "SCL", "keep": [4, 5, 6]});
    for (command, p, what) in [
        ("cube.reduce", with(json!({"stat": "mean"})), "mean"),
        ("cube.reduce", with(json!({"stat": "first", "mask": mask})), "masked first"),
        ("cube.trend", with(json!({"test": "original"})), "trend"),
    ] {
        let (undo, layers) = (s.undo.len(), s.map().layers.len());
        s.set_cubes_with_callbacks(true);
        let answer = s.run(command, &p).unwrap();
        assert_eq!(answer["pending"], true, "{what}: {answer}");
        assert_eq!((s.undo.len(), s.map().layers.len()), (undo, layers), "{what}: nothing added, and no undo step");
        let under_way = s.plugin_summaries();
        assert_eq!(under_way.len(), 1, "{what}");
        assert_eq!((under_way[0].id, under_way[0].command.as_str()), (answer["summary"].as_u64().unwrap(), command), "{what}");
        s.set_cubes_with_callbacks(false);
        // Landed, added with "ran", as the app adds it.
        let landed = landed(&mut s);
        assert_eq!(landed.len(), 1, "{what}: {landed:?}");
        assert!(!landed[0].cancelled, "{what}");
        let ran = landed[0].ran.clone().unwrap_or_else(|e| panic!("{what}: {e}"));
        let mut again = landed[0].params.clone();
        again["ran"] = json!(ran);
        let added = s.run(command, &again).unwrap();
        let outputs = if command == "cube.trend" { 4 } else { 1 };
        assert_eq!(added["layers"].as_array().map(Vec::len), Some(outputs), "{what}: {added}");
        assert_eq!((s.undo.len(), s.map().layers.len()), (undo + 1, layers + outputs), "{what}: one undo step");
        assert!(s.plugin_summaries().is_empty(), "{what}");
        // Waited for, as the desktop runs it: the same cells.
        let waited = s.run(command, &p).unwrap();
        super::cube_mask::same_outputs(&rasters_of(&s, &waited), &rasters_of(&s, &added), what);
        // Added once; and a summary's number is no trend's.
        assert!(s.run(command, &again).unwrap_err().contains("no longer kept"), "{what}");
    }
    let (answer, added) = in_the_browser(&mut s, "cube.reduce", &with(json!({"stat": "max"})));
    assert!(added.is_ok(), "{added:?}");
    let mut kept = with(json!({"stat": "max"}));
    s.set_cubes_with_callbacks(true);
    let n = s.run("cube.reduce", &kept).unwrap()["summary"].as_u64().unwrap();
    s.set_cubes_with_callbacks(false);
    assert!(n > answer["summary"].as_u64().unwrap());
    let ran = landed(&mut s)[0].ran.clone().unwrap();
    kept["ran"] = json!(ran);
    let e = s.run("cube.trend", &json!({"ran": ran})).unwrap_err();
    assert!(e.contains("no longer kept"), "{e}");
    assert!(s.run("cube.reduce", &kept).is_ok(), "still kept for its own command");
}

/// A collection of 6 dates, each a 4 × 4 band (date k's cells all 10 (k + 1)), its band files'
/// requests said on `asked` as they come, and the third date's held until `go` is given.
fn held_collection() -> (String, std::sync::mpsc::Receiver<String>, std::sync::mpsc::Sender<()>) {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
    let band = |k: usize| {
        let t = GeoTransform { origin_x: 10.0, origin_y: 46.0, pixel_width: 0.25, pixel_height: -0.25 };
        let r = Raster::new("r", 4, 4, vec![vec![10.0 * (k + 1) as f32; 16]], t, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        rustgis_data::raster::cogwrite::write(&r, 0).unwrap()
    };
    let (asked_tx, asked) = std::sync::mpsc::channel::<String>();
    let (go_tx, go) = std::sync::mpsc::channel::<()>();
    let (asked_tx, go) = (Mutex::new(asked_tx), Mutex::new(go));
    let before: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |path: &str| {
        asked_tx.lock().unwrap().send(path.to_string()).unwrap_or_default();
        if path == "/b2.tif" {
            // test-wait: the third date's file held until the test has cancelled
            go.lock().unwrap().recv_timeout(std::time::Duration::from_secs(60)).unwrap_or_default();
        }
    });
    let (files, _) = serve_ranged_files_with((0..6).map(|k| (format!("/b{k}.tif"), band(k))).collect(), before);
    let features: Vec<String> = (0..6)
        .map(|k| {
            format!(
                r#"{{"type": "Feature", "id": "s{k}", "collection": "s2", "bbox": [10, 45, 11, 46], "geometry": null,
                   "properties": {{"datetime": "2024-{:02}-01T00:00:00Z", "bdc:tiles": ["t1"]}},
                   "assets": {{"B04": {{"href": "{files}/b{k}.tif"}}}}}}"#,
                k + 1
            )
        })
        .collect();
    let search = format!(r#"{{"type": "FeatureCollection", "features": [{}]}}"#, features.join(","));
    (format!("{}/v1", serve_routes(vec![("/v1/search", search)], 64)), asked, go_tx)
}

/// Cancelled between its slices (while the third date's file is read), a direct summary in the
/// browser asks for no later date's file, lands as cancelled with no layers to add, and adds
/// nothing. Its progress counted the slices read before.
#[test]
fn a_direct_summary_cancelled_between_slices_reads_no_more() {
    let (api, asked, go) = held_collection();
    let mut s = Session::new(Project::default());
    let p = json!({"url": api, "collection": "s2", "asset": "B04", "bbox": [10, 45, 11, 46], "start": "2024-01-01",
        "end": "2024-12-31", "stat": "mean"});
    let layers = s.map().layers.len();
    s.set_cubes_with_callbacks(true);
    let answer = s.run("cube.reduce", &p).unwrap();
    // test-wait: the reads come on the server's threads, up to the held third date's
    while asked.recv_timeout(std::time::Duration::from_secs(60)).expect("the third date read") != "/b2.tif" {}
    let under_way = s.plugin_summaries();
    assert_eq!(under_way[0].total, 6, "its steps known once its files are found");
    assert_eq!(under_way[0].done, 2, "two dates read");
    s.cancel_plugin_summary(answer["summary"].as_u64().unwrap());
    assert!(s.plugin_summaries()[0].cancelled);
    go.send(()).unwrap();
    let landed = landed(&mut s);
    assert_eq!(landed.len(), 1);
    assert!(landed[0].cancelled && landed[0].ran.as_ref().is_err_and(|e| e == "cube.reduce was cancelled"), "{landed:?}");
    let after: Vec<String> = asked.try_iter().collect();
    assert!(after.iter().all(|p| !matches!(p.as_str(), "/b3.tif" | "/b4.tif" | "/b5.tif")), "no later date read: {after:?}");
    assert_eq!(s.map().layers.len(), layers, "nothing added");
    assert!(s.plugin_summaries().is_empty());
}

/// Asked for directly with layers, or on the desktop, the call is worked out where it's made, as
/// before: no summary is left.
#[test]
fn only_a_collection_in_the_browser_is_left() {
    let (api, _) = super::cube_mask::collection();
    let mut s = Session::new(Project::default());
    let p = json!({"url": api, "collection": "s2", "asset": "B04", "bbox": [10, 45, 11, 46], "start": "2023-12-01",
        "end": "2024-02-29", "stat": "mean"});
    assert!(s.run("cube.reduce", &p).unwrap()["layers"].is_array(), "the desktop's waits");
    assert!(s.plugin_summaries().is_empty());
    // A parameter refused is refused at once, in the browser too.
    s.set_cubes_with_callbacks(true);
    let mut bad = p.clone();
    bad["stat"] = json!("nope");
    assert!(s.run("cube.reduce", &bad).is_err());
    assert!(s.plugin_summaries().is_empty());
    s.set_cubes_with_callbacks(false);
}

/// A 2 × 2 output named `name`.
fn output(name: &str) -> rustgis_data::raster::Raster {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
    let t = GeoTransform { origin_x: 10.0, origin_y: 46.0, pixel_width: 0.5, pixel_height: -0.5 };
    Raster::new(name, 2, 2, vec![vec![1.0; 4]], t, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap()
}

/// Every summary one poll returns can be added, however many landed since the last (#4510): none
/// pushes out another. One returned and never added is let go by the next poll.
#[test]
fn every_summary_a_poll_returns_can_be_added() {
    let mut s = Session::new(Project::default());
    for name in ["a", "b", "c"] {
        s.start_test_direct_summary("cube.reduce", json!({"stat": "mean", "name": name}), Some(Ok(vec![output(name)])));
    }
    let started = web_time::Instant::now();
    while s.url_waits.summaries_answered() < 3 && started.elapsed() < web_time::Duration::from_secs(30) {
        std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the three reads end on their threads
    }
    let landed = s.cube_summaries_landed();
    assert_eq!(landed.len(), 3, "{landed:?}");
    for l in &landed {
        let mut p = l.params.clone();
        p["ran"] = json!(l.ran.clone().unwrap());
        let added = s.run(l.command, &p);
        assert!(added.is_ok(), "{}: {added:?}", l.params);
    }
    // Returned and not added: the next poll lets it go.
    s.start_test_direct_summary("cube.reduce", json!({"stat": "max"}), Some(Ok(vec![output("d")])));
    let landed = landed_now(&mut s);
    let ran = landed[0].ran.clone().unwrap();
    assert!(s.cube_summaries_landed().is_empty());
    assert!(s.run("cube.reduce", &json!({"stat": "max", "ran": ran})).unwrap_err().contains("no longer kept"));
}

/// The summaries landed by now, waited for.
fn landed_now(s: &mut Session) -> Vec<crate::cmd::plugins::summary::CubeSummaryLanded> {
    landed(s)
}

/// A revocation the test turns off.
struct Live(std::sync::atomic::AtomicBool);
impl crate::policy::Revocation for Live {
    fn allows(&self, _: crate::policy::Effects) -> bool {
        self.0.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// A summary an agent asked for directly is added only while the agent's authority lasts (#4510):
/// revoked once read, before it lands, it lands as an error, kept for no one, and adds nothing.
#[test]
fn a_direct_summary_lands_only_while_its_caller_lasts() {
    use crate::policy::{AgentAccess, Call, Scope};
    let (api, _) = super::cube_mask::collection();
    let mut s = Session::new(Project::default());
    let p = json!({"url": api, "collection": "s2", "asset": "B04", "bbox": [10, 45, 11, 46], "start": "2023-12-01",
        "end": "2024-02-29", "stat": "mean"});
    for revoke in [false, true] {
        let live = Arc::new(Live(std::sync::atomic::AtomicBool::new(true)));
        let agent = Scope::agent(AgentAccess::Allow, false, "cube-agent", None, live.clone());
        s.set_cubes_with_callbacks(true);
        let answer = s.run_scoped(agent, &Call::command("cube.reduce", p.clone())).unwrap();
        s.set_cubes_with_callbacks(false);
        assert_eq!(answer["pending"], true, "{answer}");
        // Revoked once its read has answered, before it lands (revoked while it is read, its reads
        // stop already, through the call's request context).
        let started = web_time::Instant::now();
        while s.url_waits.summaries_answered() < 1 && started.elapsed() < web_time::Duration::from_secs(120) {
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the read answers on the download threads
        }
        if revoke {
            live.0.store(false, std::sync::atomic::Ordering::SeqCst);
        }
        let landed = landed(&mut s);
        assert_eq!(landed.len(), 1);
        if revoke {
            assert!(landed[0].ran.as_ref().is_err_and(|e| e.contains("revoked")), "{:?}", landed[0].ran);
            assert!(s.work.trend_results.is_empty(), "nothing kept to add");
        } else {
            assert!(landed[0].ran.is_ok(), "{:?}", landed[0].ran);
        }
    }
}

/// A command that starts a summary's read and then fails stops it, but the read under way keeps
/// its turn until it answers (#4510): asked for again, the summary waits for it and doesn't read
/// beside it, then lands. The collection's search is held at the server until the test lets it go.
#[test]
fn a_failed_scripts_read_keeps_its_turn() {
    let (asked_tx, asked) = std::sync::mpsc::channel::<String>();
    let (go_tx, go) = std::sync::mpsc::channel::<()>();
    let held = std::sync::atomic::AtomicBool::new(false);
    let (asked_tx, go) = (Mutex::new(asked_tx), Mutex::new(go));
    let before: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |path: &str| {
        asked_tx.lock().unwrap().send(path.to_string()).unwrap_or_default();
        if path.starts_with("/v1/search") && !held.swap(true, std::sync::atomic::Ordering::SeqCst) {
            // test-wait: the first search held until the test has retried
            go.lock().unwrap().recv_timeout(std::time::Duration::from_secs(60)).unwrap_or_default();
        }
    });
    let (files, _) = serve_ranged_files_with(vec![("/b0.tif".into(), Vec::new())], Arc::new(|_: &str| {}));
    let search = format!(
        r#"{{"type": "FeatureCollection", "features": [{{"type": "Feature", "id": "s0", "collection": "s2", "bbox": [10, 45, 11, 46],
           "geometry": null, "properties": {{"datetime": "2024-01-01T00:00:00Z"}}, "assets": {{"B04": {{"href": "{files}/b0.tif"}}}}}}]}}"#
    );
    let (api, _) = serve_ranged_files_with(vec![("/v1/search".into(), search.into_bytes())], before);
    let p = json!({"url": format!("{api}/v1"), "collection": "s2", "asset": "B04", "bbox": [10, 45, 11, 46], "start": "2024-01-01",
        "end": "2024-12-31", "stat": "mean"});
    let mut s = Session::new(Project::default());
    s.set_cubes_with_callbacks(true);
    let script = format!("cube.reduce {p}\nlayer.remove {{\"layer\": \"no such layer\"}}");
    assert!(s.run("script.run", &json!({"script": script})).is_err());
    // test-wait: the search reaching the server
    assert!(asked.recv_timeout(std::time::Duration::from_secs(30)).unwrap().starts_with("/v1/search"));
    assert_eq!(s.url_waits.under_way_with_callbacks(), 1, "the stopped read keeps its turn");
    // Asked for again: it waits its turn.
    assert_eq!(s.run("cube.reduce", &p).unwrap()["pending"], true);
    assert!(s.cube_summaries_landed().is_empty());
    assert!(asked.try_recv().is_err(), "nothing read beside the stopped read");
    go_tx.send(()).unwrap();
    let landed = landed(&mut s);
    assert_eq!(landed.len(), 1, "only the retry lands");
    assert!(!landed[0].cancelled);
    s.set_cubes_with_callbacks(false);
}

/// A direct summary whose caller's authority can't be captured (here, asked for outside any
/// admitted command) is refused before anything is read (#4510): it would otherwise land with no
/// authority to check.
#[test]
fn a_direct_summary_without_its_callers_authority_starts_nothing() {
    let (api, _) = super::cube_mask::collection();
    let mut s = Session::new(Project::default());
    s.set_cubes_with_callbacks(true);
    let p = json!({"url": api, "collection": "s2", "asset": "B04", "bbox": [10, 45, 11, 46], "start": "2023-12-01",
        "end": "2024-02-29", "stat": "mean"});
    let started = std::cell::Cell::new(false);
    let r = crate::cmd::plugins::summary::direct(&mut s, "cube.reduce", &p, |_| {
        started.set(true);
        Err("not to be started".into())
    });
    let e = r.expect("a collection's summary in the browser is left").unwrap_err();
    assert!(e.contains("authorized initiating operation"), "{e}");
    assert!(!started.get(), "its read wasn't prepared");
    assert!(s.plugin_summaries().is_empty() && s.cube_summaries_landed().is_empty());
    s.set_cubes_with_callbacks(false);
}

/// A summary an agent asked for directly keeps the agent's authority until its layers are added
/// (#4510): returned by a poll while the agent lasts, then added after it was revoked, it adds
/// nothing, and the error says why.
#[test]
fn a_direct_summarys_authority_is_checked_again_as_it_is_added() {
    use crate::policy::{AgentAccess, Call, Scope};
    let (api, _) = super::cube_mask::collection();
    let mut s = Session::new(Project::default());
    let p = json!({"url": api, "collection": "s2", "asset": "B04", "bbox": [10, 45, 11, 46], "start": "2023-12-01",
        "end": "2024-02-29", "stat": "mean"});
    let live = Arc::new(Live(std::sync::atomic::AtomicBool::new(true)));
    let agent = Scope::agent(AgentAccess::Allow, false, "cube-agent", None, live.clone());
    s.set_cubes_with_callbacks(true);
    s.run_scoped(agent, &Call::command("cube.reduce", p.clone())).unwrap();
    s.set_cubes_with_callbacks(false);
    let landed = landed(&mut s);
    let ran = landed[0].ran.clone().unwrap();
    live.0.store(false, std::sync::atomic::Ordering::SeqCst);
    let layers = s.map().layers.len();
    let mut again = p.clone();
    again["ran"] = json!(ran);
    let e = s.run("cube.reduce", &again).unwrap_err();
    assert!(e.contains("weren't added") && e.contains("revoked"), "{e}");
    assert_eq!(s.map().layers.len(), layers, "nothing added");
}

/// Summaries asked for directly count among those waiting until they are added or let go
/// (#4510): with four landed and none read, a fifth is refused; once they are added, it starts.
#[test]
fn direct_summaries_landed_count_until_they_are_added() {
    use crate::cmd::plugins::summary::MAX_SUMMARIES;
    let mut s = Session::new(Project::default());
    for k in 0..MAX_SUMMARIES {
        s.start_test_direct_summary("cube.reduce", json!({"stat": "mean", "name": format!("s{k}")}), Some(Ok(vec![output("o")])));
    }
    let started = web_time::Instant::now();
    while s.url_waits.summaries_answered() < MAX_SUMMARIES && started.elapsed() < web_time::Duration::from_secs(30) {
        std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the reads end on their threads
    }
    // The frame loop's poll moves them to those landed, not yet added: none is being read.
    s.poll_plugin_retries();
    assert!(s.plugin_summaries().is_empty());
    let p = json!({"url": "http://127.0.0.1:9/v1", "collection": "s2", "asset": "B04", "bbox": [10, 45, 11, 46],
        "start": "2024", "end": "2024", "stat": "max"});
    s.set_cubes_with_callbacks(true);
    let e = s.run("cube.reduce", &p).unwrap_err();
    assert!(e.contains("already being read"), "{e}");
    // Returned by a poll and kept to add: still counted.
    s.set_cubes_with_callbacks(false);
    let kept = s.cube_summaries_landed();
    assert_eq!(kept.len(), MAX_SUMMARIES);
    s.set_cubes_with_callbacks(true);
    assert!(s.run("cube.reduce", &p).unwrap_err().contains("already being read"));
    s.set_cubes_with_callbacks(false);
    for l in kept {
        let mut q = l.params.clone();
        q["ran"] = json!(l.ran.unwrap());
        s.run(l.command, &q).unwrap();
    }
    s.set_cubes_with_callbacks(true);
    assert_eq!(s.run("cube.reduce", &p).unwrap()["pending"], true, "added, they no longer count");
    s.set_cubes_with_callbacks(false);
}

/// A summary asked for on one map isn't added to another shown since (#4510): it is refused,
/// saying why, and neither map gains a layer. On the map it was asked for, it is added.
#[test]
fn a_direct_summary_is_added_only_to_the_map_it_was_asked_on() {
    let mut s = Session::new(Project::default());
    let first = s.map().name.clone();
    s.start_test_direct_summary("cube.reduce", json!({"stat": "mean"}), Some(Ok(vec![output("o")])));
    s.run("map.new", &json!({"name": "Other"})).unwrap();
    assert_ne!(s.map().name, first, "the new map is shown");
    let refused = landed(&mut s);
    let e = refused[0].ran.clone().unwrap_err();
    assert!(e.contains("another map is shown"), "{e}");
    assert!(s.project.maps.iter().all(|m| m.layers.is_empty()), "nothing added");
    // Asked for on the map shown: added there.
    s.start_test_direct_summary("cube.reduce", json!({"stat": "mean"}), Some(Ok(vec![output("o")])));
    let landed = landed(&mut s);
    let mut q = landed[0].params.clone();
    q["ran"] = json!(landed[0].ran.clone().unwrap());
    s.run("cube.reduce", &q).unwrap();
    assert_eq!(s.map().layers.len(), 1);
}

/// Summaries a command asked for directly and then stopped as it failed are said once, with how
/// many (#4510): they answered pending, so nothing else would say they add no layers. A command
/// that succeeds says nothing of the kind, and its summary lands.
#[test]
fn summaries_a_failed_command_stopped_are_said() {
    let (api, _) = super::cube_mask::collection();
    let mut s = Session::new(Project::default());
    let p = |stat: &str| {
        json!({"url": api, "collection": "s2", "asset": "B04", "bbox": [10, 45, 11, 46], "start": "2023-12-01",
            "end": "2024-02-29", "stat": stat})
    };
    let stopped = |s: &Session| s.notices.iter().filter(|n| n.text.contains("stopped as the command failed")).cloned().collect::<Vec<_>>();
    s.set_cubes_with_callbacks(true);
    let script = format!("cube.reduce {}\ncube.reduce {}\nlayer.remove {{\"layer\": \"no such layer\"}}", p("mean"), p("max"));
    assert!(s.run("script.run", &json!({"script": script})).is_err());
    let said = stopped(&s);
    assert_eq!(said.len(), 1, "said once: {said:?}");
    assert!(said[0].error && said[0].text.starts_with("2 data cube summaries"), "{}", said[0].text);
    // Succeeding: nothing of the kind, and its summary lands.
    s.notices.clear();
    let script = format!("cube.reduce {}", p("min"));
    s.run("script.run", &json!({"script": script})).unwrap();
    s.set_cubes_with_callbacks(false);
    assert!(stopped(&s).is_empty());
    let landed = landed(&mut s);
    assert_eq!(landed.len(), 1, "{landed:?}");
    assert!(landed[0].ran.is_ok(), "{:?}", landed[0].ran);
}
