//! Auto-refresh of the map's web overlay layers (`ui.map.autoRefresh`): a visit's setting, saved
//! nowhere. Basemaps keep their cached tiles, as public tile servers ask.

use rustgis_engine::render::rustgis_tiles::cache;
use serde_json::{Value, json};
use web_time::{Duration, Instant};

use crate::RustGisApp;

/// The intervals the Basemap menu offers, in minutes.
pub(crate) const CHOICES: [u64; 5] = [1, 5, 15, 30, 60];
/// The longest interval: a day.
const MAX_MINUTES: u64 = 24 * 60;
/// How long a refresh that is due waits for an export to end.
const BUSY_RETRY: Duration = Duration::from_secs(5);

/// Auto-refresh while it is on.
#[derive(Clone, Copy, Debug)]
pub(crate) struct AutoRefresh {
    pub(crate) minutes: u64,
    next: Instant,
    /// The project it was turned on in (`Session::opened`): another starts with it off.
    opened: u64,
}

/// The templates of the map's shown web overlays.
fn overlays(app: &RustGisApp) -> Vec<&str> {
    let web = rustgis_engine::map::tiles::is_web;
    app.session.map().tiles.iter().filter(|t| t.overlay && t.visible && web(&t.url)).map(|t| t.url.as_str()).collect()
}

/// Whether the map has an overlay that auto-refresh would read.
pub(crate) fn offered(app: &RustGisApp) -> bool {
    !overlays(app).is_empty()
}

/// The interval in minutes, while it is on in this project.
pub(crate) fn minutes(app: &RustGisApp) -> Option<u64> {
    app.ui.auto_refresh.filter(|a| a.opened == app.session.opened).map(|a| a.minutes)
}

/// `ui.map.autoRefresh {"minutes": 0..=1440}`; 0 turns it off.
pub(crate) fn command(app: &mut RustGisApp, p: &Value) -> Result<Value, String> {
    let minutes = p
        .get("minutes")
        .and_then(Value::as_u64)
        .filter(|m| *m <= MAX_MINUTES)
        .ok_or_else(|| tl!("minutes is a whole number from 0 (off) to 1440").to_string())?;
    app.ui.auto_refresh = (minutes > 0).then(|| AutoRefresh {
        minutes,
        next: Instant::now() + Duration::from_secs(minutes * 60),
        opened: app.session.opened,
    });
    Ok(json!({"minutes": minutes, "layers": overlays(app).len()}))
}

/// Reads the overlays again when the interval is over. Whether it did.
pub(crate) fn poll(app: &mut RustGisApp, ctx: &egui::Context, now: Instant) -> bool {
    let Some(mut auto) = app.ui.auto_refresh else { return false };
    if auto.opened != app.session.opened {
        app.ui.auto_refresh = None;
        return false;
    }
    let mut refreshed = false;
    if now >= auto.next {
        // An export under way reads the tiles it started with. The web app exports within one call,
        // so none is under way between frames there.
        #[cfg(not(target_arch = "wasm32"))]
        let exporting = crate::exportjob::idle(app).is_err();
        #[cfg(target_arch = "wasm32")]
        let exporting = false;
        if exporting {
            auto.next = now + BUSY_RETRY;
        } else {
            auto.next = now + Duration::from_secs(auto.minutes * 60);
            let templates = overlays(app);
            if !templates.is_empty() {
                cache::forget_matching(&templates);
                refreshed = true;
                ctx.request_repaint();
            }
        }
        app.ui.auto_refresh = Some(auto);
    }
    ctx.request_repaint_after(auto.next.saturating_duration_since(now));
    refreshed
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use rustgis_engine::render::rustgis_tiles::cache::{self, Want};
    use rustgis_engine::{Session, project::Project};
    use serde_json::{Value, json};
    use web_time::Instant;

    use super::poll;
    use crate::RustGisApp;

    #[test]
    fn auto_refresh_reads_web_overlays_again_and_leaves_basemaps() {
        let _turn = crate::fetching::turn();
        let fetched = Arc::new(Mutex::new(HashMap::<String, usize>::new()));
        let log = fetched.clone();
        cache::set_fetcher(move |url, done| {
            *log.lock().unwrap().entry(url).or_default() += 1;
            done(Ok(b"{}".to_vec()));
        });
        let base = "https://base.example/1/0/0.png";
        let radar = "https://live.example/radar/1/0/0.png";
        let wms = "https://live.example/wms?BBOX=0,0,1,1&FORMAT=image/png";
        // How many times each was fetched once the map has asked for all three again.
        let ask = || {
            for url in [base, radar, wms] {
                cache::get(url, Want::Json);
            }
            cache::wait(Duration::from_secs(5));
            [base, radar, wms].map(|url| fetched.lock().unwrap().get(url).copied().unwrap_or(0))
        };
        cache::clear();
        let mut app = RustGisApp::new(Session::new(Project::default()));
        for (url, overlay) in [
            ("https://base.example/{z}/{x}/{y}.png", false),
            ("https://live.example/radar/{z}/{x}/{y}.png", true),
            ("https://live.example/wms?BBOX={bbox-epsg-3857}&FORMAT=image/png", true),
        ] {
            app.run("map.addTiles", json!({"url": url, "overlay": overlay})).unwrap();
        }
        let ctx = egui::Context::default();
        assert_eq!(ask(), [1, 1, 1]);
        // An overlay read through a saved login keeps its address wrapped.
        let plain = app.session.map().tiles[1].url.clone();
        let bound = rustgis_engine::data::login_address::bind("0123456789abcdef", "https://live.example", &plain).unwrap();
        app.session.map_mut().tiles[1].url = bound;

        let start = Instant::now();
        assert_eq!(app.run("ui.map.autoRefresh", json!({"minutes": 1})).unwrap(), json!({"minutes": 1, "layers": 2}));
        assert!(!poll(&mut app, &ctx, start + Duration::from_secs(59)));
        assert_eq!(ask(), [1, 1, 1]);
        assert!(poll(&mut app, &ctx, start + Duration::from_secs(62)));
        assert_eq!(ask(), [1, 2, 2], "the basemap keeps its tiles");
        assert!(!poll(&mut app, &ctx, start + Duration::from_secs(63)), "once an interval");

        app.run("ui.map.autoRefresh", json!({"minutes": 0})).unwrap();
        assert!(!poll(&mut app, &ctx, start + Duration::from_secs(600)));
        for bad in [
            json!({}),
            Value::Null,
            json!({"minutes": -1}),
            json!({"minutes": 0.5}),
            json!({"minutes": "5"}),
            json!({"minutes": 1441}),
            json!({"minutes": 1e300}),
        ] {
            assert!(app.run("ui.map.autoRefresh", bad.clone()).is_err(), "{bad}");
        }

        // Another project starts with it off.
        app.run("ui.map.autoRefresh", json!({"minutes": 1})).unwrap();
        app.run("project.new", json!({})).unwrap();
        app.run("map.addTiles", json!({"url": "https://live.example/radar/{z}/{x}/{y}.png", "overlay": true})).unwrap();
        assert!(!poll(&mut app, &ctx, Instant::now() + Duration::from_secs(600)));
        cache::clear();
    }
}
