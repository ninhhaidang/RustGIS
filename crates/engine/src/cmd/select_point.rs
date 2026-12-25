//! Full-resolution identify reads retain their source identity across background completion.
#[cfg(not(target_arch = "wasm32"))]
use std::sync::Arc;

use super::*;
use crate::image_grid::Source;
use crate::render::rustgis_tiles::cog;

pub(super) fn key(p: &Value) -> String {
    format!("identify:{p}")
}

pub(super) struct Prepared {
    pub(super) info: Value,
    sources: Vec<Source>,
    /// What putting the values read in physical units took away, by layer.
    scaled: Vec<(String, rustgis_data::raster::ScaleCounts)>,
}
struct Pick {
    id: u32,
    layer: String,
    path: String,
    names: Vec<String>,
    /// How its values are put in the units of the layer's overview.
    units: crate::cmd::raster::InUnits,
    #[cfg(not(target_arch = "wasm32"))]
    raster: Option<Arc<rustgis_data::raster::Raster>>,
    /// The open guard its layer kept, which its file is read under (#4005).
    #[cfg(not(target_arch = "wasm32"))]
    open_guard: rustgis_data::open_guard::Kept,
}
pub(super) struct Plan {
    pub(super) prepared: Prepared,
    picks: Vec<Pick>,
    at: Coord,
}

pub(super) fn prepare(s: &mut Session, p: &Value) -> Result<Plan, String> {
    let info = identify_candidates(s, p)?;
    let mut picks = Vec::new();
    let mut sources = Vec::new();
    let results = info.get("results").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_else(|| std::slice::from_ref(&info));
    for value in results {
        if value["pixelState"] != "pending" || value["overviewPending"] == true {
            continue;
        }
        let id = value["layerId"].as_u64().and_then(|i| u32::try_from(i).ok()).ok_or("no pixel layer")?;
        let layer = s.map().layer(id).ok_or("no pixel layer")?;
        let raster = layer.raster.as_ref().ok_or("no raster")?;
        picks.push(Pick {
            id,
            layer: layer.name.clone(),
            path: crate::service_logins::fetch_url(
                s.web_logins.is_anonymous() || layer.anonymous || raster.anonymous,
                raster.path.as_deref().ok_or("the in-place raster has no source file")?,
            ),
            #[cfg(not(target_arch = "wasm32"))]
            raster: raster.preview_ok("identify uses the tile reader where available").cloned(),
            names: raster
                .preview_ok("band names for identify")
                .map(|r| r.bands.iter().map(|b| b.name.clone()).collect())
                .unwrap_or_default(),
            units: crate::cmd::raster::InUnits::of(raster.preview_ok("units for identify").map(std::sync::Arc::as_ref)),
            #[cfg(not(target_arch = "wasm32"))]
            open_guard: raster.open_guard.clone(),
        });
        sources.push(Source::capture(s, id)?);
    }
    Ok(Plan {
        prepared: Prepared { info, sources, scaled: Vec::new() },
        picks,
        at: Coord::new(f(p, "lon").unwrap_or(0.), f(p, "lat").unwrap_or(0.)),
    })
}

impl Prepared {
    pub(super) fn land(self, s: &mut Session) -> CmdResult {
        if self.sources.iter().any(|source| !source.current(s)) {
            return Err("the identified raster changed while its pixel was being read; identify again".into());
        }
        for (layer, counts) in &self.scaled {
            crate::cmd::raster::say_scaled(s, layer, *counts, false);
        }
        let values =
            self.info.get("results").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_else(|| std::slice::from_ref(&self.info));
        let count: u64 = values.iter().filter_map(|v| v["rounded"].as_u64()).sum();
        if count > 0 {
            let layers = values
                .iter()
                .filter(|v| v["rounded"].as_u64().unwrap_or(0) > 0)
                .filter_map(|v| v["layer"].as_str())
                .collect::<Vec<_>>()
                .join(", ");
            s.notify_loss(
                rustgis_data::loss::LossCode::ChangedRounded,
                NoticeText::format(
                    "{count} full-resolution band values rounded to f32 at the identified point in {layers}",
                    [("count", count.to_string().into()), ("layers", layers.into())],
                ),
            );
        }
        // A read that failed answers `failed` with its error; said too, for callers that read
        // the notices and not the answer.
        let failed = values.iter().filter(|v| v["pixelState"] == "failed").filter_map(|v| v["layer"].as_str()).collect::<Vec<_>>();
        if !failed.is_empty() {
            s.notify_loss(
                rustgis_data::loss::LossCode::DroppedValue,
                NoticeText::format(
                    "{count} full-resolution pixel read(s) failed at the identified point in {layers}",
                    [("count", failed.len().to_string().into()), ("layers", failed.join(", ").into())],
                ),
            );
        }
        Ok(self.info)
    }
    fn answer(&mut self, pick: &mut Pick, answer: Result<Option<cog::Point>, String>) {
        let answer = answer.map(|p| p.map(|p| pick.units.point(p)));
        self.scaled.push((pick.layer.clone(), pick.units.counts()));
        let pick = &*pick;
        fn set(value: &mut Value, pick: &Pick, answer: &Result<Option<cog::Point>, String>) {
            if value["layerId"].as_u64() != Some(u64::from(pick.id)) || value["pixelState"] != "pending" {
                return;
            }
            match answer {
                Ok(Some(point)) => {
                    value["pixelState"] = json!(if point.values.iter().all(Option::is_none) { "no-data" } else { "value" });
                    let mut attrs = serde_json::Map::new();
                    for (i, v) in point.values.iter().enumerate() {
                        let name = pick.names.get(i).cloned().unwrap_or_else(|| format!("Band {}", i + 1));
                        attrs.insert(name, json!(v.map(super::super::raster::pixel_text).unwrap_or_else(|| "NoData".into())));
                    }
                    attrs.insert("Pixel".into(), json!(format!("{}, {}", point.col, point.row)));
                    value["attributes"] = Value::Object(attrs);
                    value["rounded"] = json!(point.rounded.iter().filter(|r| **r).count());
                }
                Ok(None) => {
                    value["pixelState"] = json!("no-data");
                }
                Err(error) => {
                    value["pixelState"] = json!("failed");
                    value["pixelError"] = json!(error);
                }
            }
        }
        set(&mut self.info, pick, &answer);
        if let Some(results) = self.info.get_mut("results").and_then(Value::as_array_mut) {
            for value in results {
                set(value, pick, &answer);
            }
        }
    }
}
impl Plan {
    pub(super) fn needs_read(&self) -> bool {
        !self.picks.is_empty()
    }
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn read(mut self) -> Result<Prepared, String> {
        rustgis_data::progress::begin(self.picks.len());
        for pick in &mut self.picks {
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
            let path = pick.path.clone();
            let answer = pick.open_guard.with(|| match &pick.raster {
                Some(raster) => cog::point_from_displayed_blocking(path, self.at, raster),
                None if cog::is_local_file(&path) => Err("The raster pixels are unavailable. Use Reload Data, then identify again.".into()),
                None => cog::point_from_file_blocking(path, self.at),
            });
            rustgis_data::progress::step(1).map_err(|e| e.to_string())?;
            self.prepared.answer(pick, answer);
        }
        Ok(self.prepared)
    }
    #[cfg(target_arch = "wasm32")]
    pub(super) fn read(self) -> Result<Prepared, String> {
        if self.picks.is_empty() {
            Ok(self.prepared)
        } else {
            Err("full-resolution identify must use the asynchronous read path in the browser".into())
        }
    }
    #[cfg(target_arch = "wasm32")]
    pub(super) fn read_async(mut self, done: Box<dyn FnOnce(Result<Prepared, String>) + Send>) {
        let Some(mut pick) = self.picks.pop() else {
            done(Ok(self.prepared));
            return;
        };
        let path = pick.path.clone();
        let at = self.at;
        cog::point_from_file(
            path,
            at,
            Box::new(move |answer| {
                self.prepared.answer(&mut pick, answer);
                self.read_async(done);
            }),
        );
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) mod tests {
    use super::*;
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, cogwrite};
    use rustgis_map::raster::RasterLayer;
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    pub(crate) struct File(std::path::PathBuf);
    impl Drop for File {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    pub(crate) fn fixture() -> Result<(Session, u32, File), String> {
        let file = File(std::env::temp_dir().join(format!(
            "rustgis-identify-point-{}-{}.tif",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        )));
        let full = Raster::new(
            "image",
            4,
            4,
            (0..3).map(|b| (0..16).map(|i| if i == 0 { -999. } else { 10600. + (i + b * 100) as f32 }).collect()).collect(),
            GeoTransform { origin_x: 10., origin_y: 46., pixel_width: 0.01, pixel_height: -0.01 },
            Crs::LonLat,
            Some(-999.),
            ColorHint::Rgb { alpha: false },
            "Float32",
        )
        .map_err(|e| e.to_string())?;
        std::fs::write(&file.0, cogwrite::write(&full, 0).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        let mut overview = Raster::new(
            "overview",
            2,
            2,
            vec![vec![7., -999., 8., 9.]; 3],
            GeoTransform { pixel_width: 0.02, pixel_height: -0.02, ..full.transform },
            Crs::LonLat,
            Some(-999.),
            ColorHint::Rgb { alpha: false },
            "Float32",
        )
        .map_err(|e| e.to_string())?;
        overview.overview = Some((full.width, full.height));
        overview.set_embedded_source_revision(rustgis_data::raster::FileRevision::of(&file.0).ok_or("no source revision")?);
        let mut layer = RasterLayer::from_path(overview, file.0.display().to_string());
        layer.in_place = true;
        let mut s = Session::new(crate::Project::default());
        let id = s.map_mut().add_raster("image", layer);
        Ok((s, id, file))
    }
    #[test]
    fn identify_keeps_anonymous_layer_and_raster_requests_credential_free() {
        for (layer_anonymous, raster_anonymous) in [(true, false), (false, true), (false, false)] {
            let (mut s, id, _file) = fixture().unwrap();
            let layer = s.map_mut().layer_mut(id).unwrap();
            layer.anonymous = layer_anonymous;
            let raster = layer.raster.as_mut().unwrap();
            raster.anonymous = raster_anonymous;
            raster.path = Some("https://example.test/scene.tif".into());
            let plan = prepare(&mut s, &json!({"lon":10.025,"lat":45.995})).unwrap();
            let request = crate::render::rustgis_tiles::s3::prepare(&plan.picks.first().unwrap().path).unwrap();
            assert_eq!(request.anonymous, layer_anonymous || raster_anonymous);
            assert!(!request.signed);
            assert!(request.headers.is_empty());
            assert_eq!(request.url, "https://example.test/scene.tif");
        }
    }

    #[test]
    fn identify_preserves_infinities_in_full_resolution_and_held_rasters() {
        let (mut s, id, file) = fixture().unwrap();
        let full = Raster::new(
            "nonfinite",
            2,
            2,
            vec![vec![f32::INFINITY, f32::NEG_INFINITY, f32::NAN, -999.]],
            GeoTransform { origin_x: 10., origin_y: 46., pixel_width: 0.01, pixel_height: -0.01 },
            Crs::LonLat,
            Some(-999.),
            ColorHint::Gray,
            "Float32",
        )
        .unwrap();
        // The COG writer masks infinities; this writer keeps the stored float samples.
        std::fs::write(&file.0, rustgis_data::raster::geotiff::write_all(&full).unwrap()).unwrap();
        let revision = rustgis_data::raster::FileRevision::of(&file.0).unwrap();
        let raster = s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap();
        raster.data.as_mut().unwrap().update("pairing the test overview with its source", |held| held.set_source_revision(revision));
        for (lon, lat, text) in [(10.005, 45.995, "inf"), (10.015, 45.995, "-inf")] {
            let mark = s.notice_mark();
            let answer = s.run("identify", &json!({"lon":lon,"lat":lat})).unwrap();
            assert_eq!(answer["pixelState"], "value");
            assert_eq!(answer["attributes"]["Band 1"], text);
            assert!(s.notices_since(mark).iter().all(|n| n.loss().is_none()));
        }
        for lon in [10.005, 10.015] {
            let missing = s.run("identify", &json!({"lon":lon,"lat":45.985})).unwrap();
            assert_eq!(missing["pixelState"], "no-data");
        }
        let raster = s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap();
        raster.in_place = false;
        raster.data.as_mut().unwrap().update("changing displayed test pixels", |held| {
            held.bands[0].data[0] = f32::INFINITY;
            held.bands[1].data[0] = f32::NEG_INFINITY;
        });
        let answer = s.run("identify", &json!({"lon":10.005,"lat":45.995})).unwrap();
        assert_eq!(answer["attributes"]["Band 1"], "inf");
        assert_eq!(answer["attributes"]["Band 2"], "-inf");
    }
    #[test]
    fn full_resolution_identify_ignores_the_overviews_values_and_holes() {
        let (mut s, id, _file) = fixture().unwrap();
        let depth = s.undo_depth();
        for (lon, lat, state, value, pixel) in [(10.005, 45.995, "no-data", "NoData", "0, 0"), (10.025, 45.995, "value", "10602", "2, 0")] {
            let params = json!({"lon":lon,"lat":lat});
            let mut deferred = params.clone();
            deferred["defer"] = json!(true);
            let pending = s.run("identify", &deferred).unwrap();
            assert_eq!(pending["pixelState"], "pending");
            assert!(pending.get("attributes").is_none());
            let answer = s.run("identify", &params).unwrap();
            assert_eq!(answer["layerId"], id);
            assert!(answer.get("results").is_none(), "a single answer has no results wrapper");
            assert_eq!(answer["pixelState"], state);
            assert_eq!(answer["attributes"]["Band 1"], value);
            assert_eq!(answer["attributes"]["Pixel"], pixel);
            assert_eq!(answer["rounded"], 0);
        }
        assert_eq!(s.undo_depth(), depth);
        let raster = s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap();
        raster.in_place = false;
        assert!(s.run("identify", &json!({"lon":10.025,"lat":45.995})).unwrap().is_null());
        assert_eq!(s.run("identify", &json!({"lon":10.005,"lat":45.995})).unwrap()["attributes"]["Band 1"], "7");
    }
    #[test]
    fn full_resolution_identify_read_ahead_keeps_its_request_ceiling() {
        let (mut s, _, _file) = fixture().unwrap();
        let params = json!({"lon":10.025,"lat":45.995});
        assert_eq!(s.run("identify", &params).unwrap()["attributes"]["Band 1"], "10602");
        let ahead =
            crate::render::rustgis_tiles::cache::held_to_public(true, || crate::cmd::reads::read_ahead(&mut s, "identify", &params))
                .unwrap();
        let done = ahead.run(&rustgis_analysis::control::Control::new()).unwrap();
        let value = crate::cmd::reads::read_land(&mut s, done).unwrap();
        assert_eq!(value["pixelState"], "failed");
        assert!(value.get("attributes").is_none());
        assert_eq!(s.run("identify", &params).unwrap()["attributes"]["Band 1"], "10602");
    }

    #[test]
    fn full_resolution_identify_refuses_unprepared_io_on_the_window_thread() {
        let (mut s, _, _file) = fixture().unwrap();
        s.statistics_need_read_ahead(true);
        let params = json!({"lon":10.025,"lat":45.995});
        let error = s.run("identify", &params).unwrap_err();
        assert!(error.contains("background read queue"), "{error}");
        let ahead = crate::cmd::reads::read_ahead(&mut s, "identify", &params).unwrap();
        let done = ahead.run(&rustgis_analysis::control::Control::new()).unwrap();
        assert_eq!(crate::cmd::reads::read_land(&mut s, done).unwrap()["attributes"]["Band 1"], "10602");
    }

    #[test]
    fn deferred_identify_cannot_start_file_reads_through_read_ahead() {
        let (mut s, _, _file) = fixture().unwrap();
        let params = json!({"lon":10.025,"lat":45.995,"defer":true});
        let ahead = crate::cmd::reads::read_ahead(&mut s, "identify", &params).unwrap();
        assert!(!ahead.reads(), "defer has no file effect and must prepare no source I/O");
        let answer = ahead.run(&rustgis_analysis::control::Control::new()).unwrap();
        let value = crate::cmd::reads::read_land(&mut s, answer).unwrap();
        assert_eq!(value["pixelState"], "pending");
        assert!(value.get("attributes").is_none());
    }

    #[test]
    fn full_resolution_identify_failure_never_uses_the_overview() {
        let (mut s, id, file) = fixture().unwrap();
        s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap().path = Some(format!("{}.missing.tif", file.0.display()));
        let mark = s.notice_mark();
        let answer = s.run("identify", &json!({"lon":10.005,"lat":45.995})).unwrap();
        assert_eq!(answer["pixelState"], "failed");
        assert!(answer["pixelError"].as_str().is_some());
        assert!(answer.get("attributes").is_none());
        let failed = |s: &Session, mark| s.notices_since(mark).iter().filter(|n| n.text.contains("pixel read(s) failed")).count();
        assert_eq!(failed(&s, mark), 1, "{:?}", s.notices_since(mark));
        // A loss, so `--strict`, Python and MCP see it.
        let codes: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.contains("pixel read(s) failed")).map(|n| n.loss()).collect();
        assert_eq!(codes, [Some(rustgis_data::loss::LossCode::DroppedValue)]);
        // A good read: nothing said.
        let (mut s, _, _file) = fixture().unwrap();
        let mark = s.notice_mark();
        assert_eq!(s.run("identify", &json!({"lon":10.025,"lat":45.995})).unwrap()["pixelState"], "value");
        assert_eq!(failed(&s, mark), 0);
    }
    #[test]
    fn full_resolution_identify_read_ahead_rejects_replaced_sources() {
        let (mut s, id, _file) = fixture().unwrap();
        let params = json!({"lon":10.025,"lat":45.995});
        let ahead = crate::cmd::reads::read_ahead(&mut s, "identify", &params).unwrap();
        let done = ahead.run(&rustgis_analysis::control::Control::new()).unwrap();
        s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap().data = None;
        assert!(crate::cmd::reads::read_land(&mut s, done).is_err());
    }
    #[test]
    fn spectral_overview_notices_follow_the_sampled_resolution() {
        let (mut s, id, _file) = fixture().unwrap();
        for (in_place, reduced) in [(true, true), (true, false), (false, true), (false, false)] {
            let layer = s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap();
            layer.in_place = in_place;
            layer.data.as_mut().unwrap().update("marking the test overview", |raster| raster.overview = reduced.then_some((4, 4)));
            for (params, count) in [
                (json!({"layer":id,"lon":10.005,"lat":45.995}), 1),
                (json!({"layer":id,"points":[[10.005,45.995],[10.015,45.995],[10.035,45.995]]}), 3),
                (json!({"layer":id,"points":[[10.005,45.995],[0.,0.]]}), 1),
            ] {
                let mark = s.notice_mark();
                s.run("raster.spectral", &params).unwrap();
                let notices: Vec<_> =
                    s.notices_since(mark).iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::ApproximatedOverview)).collect();
                assert_eq!(notices.len(), usize::from(reduced && !in_place));
                if reduced && !in_place {
                    assert!(notices[0].text.contains(&format!("image: {count} spectral point read")), "{}", notices[0].text);
                }
            }
            let mark = s.notice_mark();
            assert!(s.run("raster.spectral", &json!({"layer":id,"points":[[0.,0.],[1.,1.]]})).is_err());
            assert!(s.notices_since(mark).iter().all(|n| n.loss() != Some(rustgis_data::loss::LossCode::ApproximatedOverview)));
        }
    }

    #[test]
    fn spectral_points_read_original_pixels_and_reject_failed_or_stale_reads() {
        let (mut s, id, file) = fixture().unwrap();
        let depth = s.undo_depth();
        let params = json!({"layer":id,"points":[[10.005,45.995],[10.025,45.995],[0.,0.],[10.035,45.965]]});
        let mark = s.notice_mark();
        let answer = s.run("raster.spectral", &params).unwrap();
        assert_eq!(answer["profiles"][0]["values"], json!([null, null, null]));
        assert_eq!(answer["profiles"][1]["pixel"], json!([2, 0]));
        assert_eq!(answer["profiles"][1]["values"], json!([10602., 10702., 10802.]));
        assert_eq!(answer["profiles"][2]["pixel"], Value::Null);
        assert_eq!(answer["profiles"][3]["values"], json!([10615., 10715., 10815.]));
        assert!(s.notices_since(mark).iter().all(|n| n.loss().is_none()));
        let outside: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.contains("points fall outside the raster")).collect();
        assert_eq!(outside.len(), 1);
        assert_eq!(outside[0].text, "image: 1 of 4 points fall outside the raster: their values are null");
        assert_eq!(s.undo_depth(), depth);
        s.statistics_need_read_ahead(true);
        assert!(s.run("raster.spectral", &params).unwrap_err().contains("background read queue"));
        let ahead = crate::cmd::reads::read_ahead(&mut s, "raster.spectral", &params).unwrap();
        let done = ahead.run(&rustgis_analysis::control::Control::new()).unwrap();
        assert_eq!(crate::cmd::reads::read_land(&mut s, done).unwrap(), answer);
        let ahead = crate::cmd::reads::read_ahead(&mut s, "raster.spectral", &params).unwrap();
        let done = ahead.run(&rustgis_analysis::control::Control::new()).unwrap();
        s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap().path = Some(format!("{}.missing.tif", file.0.display()));
        assert!(crate::cmd::reads::read_land(&mut s, done).unwrap_err().contains("changed"));
        s.statistics_need_read_ahead(false);
        assert!(s.run("raster.spectral", &params).is_err(), "failure must not return overview values");
    }

    #[test]
    fn spectral_points_on_a_script_worker_are_consumed_without_ui_thread_io() {
        for changed in ["none", "file", "selector"] {
            let (mut s, id, _file) = fixture().unwrap();
            let layer = if changed == "selector" { json!("image") } else { json!(id) };
            let params = json!({"script":format!("raster.spectral {}\nraster.spectral {}",json!({"layer":layer.clone(),"lon":10.025,"lat":45.995}),json!({"layer":layer,"points":[[10.035,45.965]]}))});
            s.statistics_need_read_ahead(true);
            let ahead = crate::cmd::reads::read_ahead(&mut s, "script.run", &params).unwrap();
            let done = ahead.run(&rustgis_analysis::control::Control::new()).unwrap();
            if changed == "file" {
                s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap().path = Some("/missing-spectral-source.tif".into());
            } else if changed == "selector" {
                s.run("layer.rename", &json!({"layer":id,"name":"Moved"})).unwrap();
                let mut other = s.map().layer(id).unwrap().raster.as_ref().unwrap().clone();
                other.path = Some("/missing-rebound-spectral-source.tif".into());
                s.map_mut().add_raster("image", other);
            }
            let answer = crate::cmd::reads::read_land(&mut s, done);
            if changed != "none" {
                assert!(answer.unwrap_err().contains("changed"), "{changed}");
            } else {
                let answer = answer.unwrap();
                assert_eq!(answer["ran"][0]["result"]["values"], json!([10602., 10702., 10802.]));
                assert_eq!(answer["ran"][1]["result"]["profiles"][0]["values"], json!([10615., 10715., 10815.]));
            }
            assert!(s.points_ahead.is_none());
        }
    }

    #[test]
    fn spectral_point_scoped_read_retains_its_original_approval() {
        use crate::policy::{Call, Outcome, Scope};
        struct Live;
        impl crate::policy::Revocation for Live {
            fn allows(&self, _: crate::policy::Effects) -> bool {
                true
            }
        }
        let (mut s, id, _file) = fixture().unwrap();
        let params = json!({"layer":id,"lon":10.025,"lat":45.995});
        let scope = Scope::assistant(2761, std::sync::Arc::new(Live));
        let call = Call::command("raster.spectral", params.clone());
        let Outcome::NeedsApproval(pending) = s.review(&scope, &call) else { panic!("source pixels need file approval") };
        let ahead = s.start_scoped_archive_read(scope, &call, Some(pending.allow())).unwrap();
        let done = ahead.run(&rustgis_analysis::control::Control::new()).unwrap();
        assert_eq!(crate::cmd::reads::read_land(&mut s, done).unwrap()["values"], json!([10602., 10702., 10802.]));
    }

    #[test]
    fn spectral_zone_and_surface_elevation_say_when_they_use_overviews() {
        for (in_place, reduced) in [(true, true), (true, false), (false, true), (false, false)] {
            let (mut s, id, _file) = fixture().unwrap();
            let layer = s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap();
            layer.in_place = in_place;
            layer.data.as_mut().unwrap().update("marking the test overview", |raster| raster.overview = reduced.then_some((4, 4)));
            s.run("layer.template", &json!({"template":"polygons","name":"zone"})).unwrap();
            s.run("edit.addFeature", &json!({"layer":"zone","geometry":{"type":"Polygon","coordinates":[[[10.,46.],[10.04,46.],[10.04,45.96],[10.,45.96],[10.,46.]]]}})).unwrap();
            let mark = s.notice_mark();
            s.run("raster.spectral", &json!({"layer":id,"zone":"zone"})).unwrap();
            let notices: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.contains("overview's values")).collect();
            assert_eq!(notices.len(), usize::from(reduced && !in_place));
            assert_eq!(
                s.notices_since(mark).iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::ApproximatedOverview)).count(),
                usize::from(reduced && !in_place)
            );
            if reduced && !in_place {
                assert!(notices[0].text.contains("image: 1 spectral zone read"));
            }
            s.run("layer.template", &json!({"template":"points","name":"points"})).unwrap();
            s.run("edit.elevation", &json!({"mode":"surface","surface":"image"})).unwrap();
            let mark = s.notice_mark();
            s.run("edit.addFeature", &json!({"layer":"points","geometry":{"type":"Point","coordinates":[10.005,45.995]}})).unwrap();
            let coarse = reduced && !in_place;
            let notices: Vec<_> =
                s.notices_since(mark).iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::ApproximatedOverview)).collect();
            assert_eq!(notices.len(), usize::from(coarse));
            if coarse {
                assert!(notices[0].text.contains("image: surface elevation for 1 added features"));
            }
            let points = s.map().layer_by_name("points").unwrap();
            assert_eq!(points.dataset.value(0, points.dataset.field_index("z").unwrap()).as_f64(), if in_place { None } else { Some(7.) });
            assert_eq!(
                s.notices_since(mark).iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedCalculationResult)).count(),
                usize::from(in_place)
            );
            for (geometry, in_grid) in
                [(json!({"type":"Point","coordinates":[0.,0.]}), false), (json!({"type":"Point","coordinates":[10.025,45.995]}), true)]
            {
                let mark = s.notice_mark();
                s.run("edit.addFeature", &json!({"layer":"points","geometry":geometry})).unwrap();
                assert_eq!(
                    s.notices_since(mark).iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::ApproximatedOverview)).count(),
                    usize::from(coarse && in_grid),
                    "an in-grid no-data cell still uses the held overview"
                );
                assert_eq!(
                    s.notices_since(mark)
                        .iter()
                        .filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedCalculationResult))
                        .count(),
                    usize::from(!in_grid || !in_place)
                );
            }
        }
    }
    #[test]
    fn full_resolution_identify_keeps_visible_layers_in_draw_order() {
        let (mut s, id, _file) = fixture().unwrap();
        let layer = s.map().layer(id).unwrap().raster.clone().unwrap();
        let second = s.map_mut().add_raster("second", layer);
        s.run("layer.priority", &json!({"layer":id,"value":100})).unwrap();
        let answer = s.run("identify", &json!({"lon":10.025,"lat":45.995,"mode":"visible"})).unwrap();
        let found: Vec<_> = answer["results"].as_array().unwrap().iter().map(|v| v["layerId"].as_u64().unwrap() as u32).collect();
        let drawn: Vec<_> = s
            .map()
            .draw_order()
            .iter()
            .filter_map(|d| match d {
                rustgis_map::Drawn::Layer(i) => Some(s.map().layers[*i].id),
                _ => None,
            })
            .collect();
        assert_eq!(found, drawn);
        assert!(found.contains(&second));
        for value in answer["results"].as_array().unwrap() {
            assert_eq!(value["attributes"]["Band 1"], "10602");
        }
    }
}
