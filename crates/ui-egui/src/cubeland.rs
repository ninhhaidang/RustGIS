//! Data cube summaries and trends asked for directly in the web app (#3883): Command Search, the
//! Assistant, a script or the Workflows pane's Trend Analysis on a STAC collection. The browser
//! can't wait for a collection's reads, so the call answers `{"pending": true, "summary": n}` and
//! the engine reads it with callbacks, its progress and Cancel in the status bar. Once it lands,
//! its layers are added here with its command and `"ran"`, as one Undo step in the History: a
//! failure is said, and so is a Cancel.

use serde_json::json;

use crate::{RustGisApp, i18n};

/// Adds the summaries asked for directly that have landed since the last frame. One the
/// Workflows pane's Trend Analysis started shows its result there.
pub(crate) fn land(app: &mut RustGisApp) {
    for landed in app.session.cube_summaries_landed() {
        let in_pane = app.workflow.trend.web_summary == Some(landed.id);
        if in_pane {
            app.workflow.trend.web_summary = None;
        }
        let command = app.session.registry.get(landed.command).map_or_else(|| landed.command.to_string(), |c| tl_raw!(c.label).to_string());
        let result = match landed.ran {
            // A failure of the command itself is said by the engine, as any command's is.
            Ok(ran) => {
                let mut p = landed.params;
                p["ran"] = json!(ran);
                app.ui.landing_summary = true;
                let added = app.run(landed.command, p);
                app.ui.landing_summary = false;
                added
            }
            // A Cancel the user pressed is said, not an error.
            Err(_) if landed.cancelled => {
                app.session.notify(i18n::fmt("{command} was cancelled.", &[("command", &command)]), false);
                if in_pane {
                    crate::analysispane::trend_landed(app, None);
                }
                continue;
            }
            // The read's own failure: no command ran, so nothing else says it.
            Err(e) => {
                app.session.notify(i18n::fmt("{command} failed: {error}", &[("command", &command), ("error", &e)]), true);
                Err(e)
            }
        };
        if in_pane {
            crate::analysispane::trend_landed(app, Some(result));
        }
        app.map.invalidate();
    }
}

#[cfg(test)]
mod tests {
    use super::land;
    use crate::RustGisApp;
    use serde_json::{Value, json};

    /// A 2 × 2 output of a summary, named `name`.
    fn raster(name: &str) -> rustgis_engine::data::raster::Raster {
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let t = GeoTransform { origin_x: 10.0, origin_y: 46.0, pixel_width: 0.5, pixel_height: -0.5 };
        Raster::new(name, 2, 2, vec![vec![25.0; 4]], t, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap()
    }

    /// Frames until the summaries asked for directly have landed and been added.
    fn frames_until_landed(app: &mut RustGisApp) {
        let started = web_time::Instant::now();
        while !app.session.plugin_summaries().is_empty() && started.elapsed() < web_time::Duration::from_secs(30) {
            land(app);
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the read lands on its thread, polled as each frame polls it
        }
        land(app);
    }

    /// A summary asked for directly in the web app adds its layers once it lands, with its command
    /// and `"ran"`, as one Undo step in the History, which the task recorder leaves out (its data
    /// is this session's). Cancelled, it is said and adds nothing.
    #[test]
    fn a_direct_summary_is_added_once_it_lands() {
        let mut app = RustGisApp::with_sample();
        let params = json!({"collection": "s2", "stat": "mean", "name": "NDVI mean"});
        let (undo, layers) = (app.session.undo_labels().count(), app.session.map().layers.len());
        // A task being recorded: the call that started it would be its step, not its landing.
        app.ws.recording = Some(Vec::new());
        app.session.start_test_direct_summary("cube.reduce", params.clone(), Some(Ok(vec![raster("NDVI mean")])));
        frames_until_landed(&mut app);
        assert_eq!(app.session.map().layers.len(), layers + 1, "its layer added");
        assert_eq!(app.session.undo_labels().count(), undo + 1, "one Undo step");
        assert!(app.session.map().layers.iter().any(|l| l.name == "NDVI mean"));
        assert!(!app.session.notices.iter().any(|n| n.text.contains("isn't recorded")), "adding it says nothing of recording");
        assert_eq!(app.ws.recording.as_ref().map(Vec::len), Some(0), "nor records a step");
        // Cancelled: said, nothing added.
        let n = app.session.start_test_direct_summary("cube.reduce", params, None);
        app.session.cancel_plugin_summary(n);
        frames_until_landed(&mut app);
        assert_eq!(app.session.map().layers.len(), layers + 1, "nothing more added");
        let said = app.session.notices.iter().any(|n| n.text.contains("was cancelled") && !n.error);
        assert!(said, "the Cancel is said");
    }

    /// A read that failed is said once, with its command's name: no command ran, so nothing else
    /// says it, and nothing is added.
    #[test]
    fn a_failed_read_is_said_once() {
        let mut app = RustGisApp::with_sample();
        let layers = app.session.map().layers.len();
        app.session.start_test_direct_summary("cube.reduce", json!({"collection": "s2"}), Some(Err("the server refused".into())));
        frames_until_landed(&mut app);
        let said = app.session.notices.iter().filter(|n| n.text.contains("the server refused")).count();
        assert_eq!(said, 1, "{:?}", app.session.notices);
        assert_eq!(app.session.map().layers.len(), layers);
    }

    /// A summary asked for on one map, landing once another is shown, is refused and said once,
    /// and adds nothing to either map (#4510).
    #[test]
    fn a_summary_asked_on_another_map_is_refused_and_said() {
        let mut app = RustGisApp::with_sample();
        app.session.start_test_direct_summary("cube.reduce", json!({"collection": "s2"}), Some(Ok(vec![raster("NDVI mean")])));
        app.run("map.new", json!({"name": "Other"})).unwrap();
        let layers: Vec<usize> = app.session.project.maps.iter().map(|m| m.layers.len()).collect();
        frames_until_landed(&mut app);
        let said = app.session.notices.iter().filter(|n| n.text.contains("another map is shown") && n.error).count();
        assert_eq!(said, 1, "{:?}", app.session.notices.iter().map(|n| &n.text).collect::<Vec<_>>());
        assert_eq!(app.session.project.maps.iter().map(|m| m.layers.len()).collect::<Vec<_>>(), layers, "nothing added");
    }

    /// Trend Analysis in the web app on a collection: the call's pending answer shows the section
    /// as reading, with no result or error, and the trend's four layers land there as its result.
    #[test]
    fn a_trend_from_the_workflows_pane_lands_in_its_section() {
        let mut app = RustGisApp::with_sample();
        app.workflow.section = "trend";
        let made = Ok(["slope", "z", "p", "significant"].iter().map(|n| raster(n)).collect());
        let n = app.session.start_test_direct_summary("cube.trend", json!({"collection": "s2"}), Some(made));
        crate::analysispane::trend_started(&mut app, Ok(json!({"pending": true, "summary": n})));
        assert_eq!(app.workflow.trend.web_summary, Some(n));
        assert!(app.workflow.result.is_none() && app.workflow.error.is_none());
        frames_until_landed(&mut app);
        assert_eq!(app.workflow.trend.web_summary, None);
        let result = app.workflow.result.clone().unwrap_or(Value::Null);
        assert_eq!(result["layers"].as_array().map(Vec::len), Some(4), "{result}");
        // Any other answer is shown at once.
        crate::analysispane::trend_started(&mut app, Err("refused".into()));
        assert_eq!(app.workflow.error.as_deref(), Some("refused"));
    }
}
