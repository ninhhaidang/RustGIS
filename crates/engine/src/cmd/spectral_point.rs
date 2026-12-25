//! Full-resolution spectral points use the same bounded pixel reader as Identify.
use super::*;
use crate::image_grid::Source;
use crate::render::rustgis_tiles::cog;

pub(super) fn key(s: &Session, p: &Value) -> Result<String, String> {
    let name = raster_name(s.map(), p)?;
    let layer = s.map().layer_by_name(name).ok_or("no raster layer")?;
    let zone = match spectral_zone(s.map(), p)? {
        Some(name) => format!(":zone:{}", s.map().layer_by_name(name).ok_or("no polygon layer")?.id),
        None => String::new(),
    };
    Ok(format!("spectral:{}{zone}:{p}", layer.id))
}

pub(super) struct Plan {
    source: Source,
    path: String,
    layer: String,
    raster: Arc<Raster>,
    points: Vec<Coord>,
    multiple: bool,
    profiles: Vec<Value>,
    rounded: u64,
    outside: usize,
    zone: Option<Box<spectral_zone::Plan>>,
    /// In the units of the layer's overview, as identify gives them.
    units: crate::cmd::raster::InUnits,
    /// The open guard the layer kept, which its file is read under (#4005).
    #[cfg(not(target_arch = "wasm32"))]
    open_guard: rustgis_data::open_guard::Kept,
}
#[derive(Clone)]
pub(crate) struct Prepared {
    source: Source,
    layer: String,
    value: Value,
    rounded: u64,
    /// What putting the values read in physical units took away.
    scaled: rustgis_data::raster::ScaleCounts,
    outside: usize,
    count: usize,
    zone: Option<spectral_zone::Identity>,
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct PointRead {
    key: String,
    result: Result<Box<Prepared>, String>,
}
#[cfg(not(target_arch = "wasm32"))]
pub(crate) enum PointsAhead {
    Recording(Vec<PointRead>),
    Taking(std::collections::VecDeque<PointRead>),
}

/// Replay consumes only its recorded prefix; a synchronous UI script's suffix uses held pixels.
/// A direct window-thread call is allowed here but refused by `query` without a prepared answer.
pub(super) fn synchronous_available(s: &Session) -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Some(PointsAhead::Taking(reads)) = &s.points_ahead {
            return !reads.is_empty();
        }
        if s.steps_running > 0 && s.statistics_window_thread == Some(std::thread::current().id()) {
            return false;
        }
    }
    let _ = s;
    true
}

pub(super) fn query(s: &mut Session, p: &Value, ready: Option<Result<Prepared, String>>) -> Result<Prepared, String> {
    #[cfg(not(target_arch = "wasm32"))]
    let key = key(s, p)?;
    if let Some(done) = ready {
        return done;
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Some(PointsAhead::Taking(reads)) = &mut s.points_ahead {
            return match reads.pop_front() {
                Some(PointRead { key: expected, result }) if expected == key => result.map(|read| *read),
                _ => Err("the script's spectral points changed; run the query separately".into()),
            };
        }
        if s.statistics_window_thread == Some(std::thread::current().id()) {
            return Err("full-resolution spectral points need the desktop background read queue; run raster.spectral directly instead of inside this command".into());
        }
    }
    let result = prepare(s, p)?.read();
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(PointsAhead::Recording(reads)) = &mut s.points_ahead {
        reads.push(PointRead { key, result: result.clone().map(Box::new) });
    }
    result
}

pub(super) fn prepare(s: &Session, p: &Value) -> Result<Plan, String> {
    let name = raster_name(s.map(), p)?;
    let layer = s.map().layer_by_name(name).ok_or("no raster layer")?;
    let raster = layer.raster.as_ref().ok_or("no raster")?;
    if raster.overview_reading() {
        return Err(format!("{}: {}", layer.name, crate::cmd::raster::OVERVIEW_PENDING));
    }
    if spectral_zone(s.map(), p)?.is_some() {
        return Ok(Plan {
            source: Source::capture(s, layer.id)?,
            path: String::new(),
            layer: layer.name.clone(),
            raster: raster
                .preview_ok("point sampling already selects the original cells when available")
                .cloned()
                .ok_or("raster pixels are not loaded")?,
            points: Vec::new(),
            multiple: false,
            profiles: Vec::new(),
            rounded: 0,
            outside: 0,
            zone: Some(Box::new(spectral_zone::prepare(s, p)?)),
            units: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            open_guard: Default::default(),
        });
    }
    let multiple = p.get("points").is_some_and(|v| !v.is_null());
    let points = if multiple {
        let points = p.get("points").and_then(Value::as_array).ok_or("points is a list of [lon, lat]")?;
        if points.is_empty() {
            return Err("points is empty: give at least one [lon, lat]".into());
        }
        if points.len() > MAX_SPECTRAL_POINTS {
            return Err(format!("{} points given: at most {MAX_SPECTRAL_POINTS} are read in one run", points.len()));
        }
        points
            .iter()
            .enumerate()
            .map(|(i, pt)| {
                pt.as_array()
                    .filter(|a| a.len() == 2)
                    .and_then(|a| Some(Coord::new(a.first()?.as_f64()?, a.get(1)?.as_f64()?)))
                    .filter(|c| c.x.is_finite() && c.y.is_finite())
                    .ok_or_else(|| format!("point {} isn't [lon, lat]", i + 1))
            })
            .collect::<Result<Vec<_>, _>>()?
    } else {
        let at = Coord::new(f(p, "lon").ok_or("give lon and lat, points or a zone")?, f(p, "lat").ok_or("lat is required")?);
        if !at.x.is_finite() || !at.y.is_finite() {
            return Err("lon and lat must be finite".into());
        }
        vec![at]
    };
    let held = raster
        .preview_ok("point sampling already selects the original cells when available")
        .cloned()
        .ok_or("raster pixels are not loaded")?;
    // JSON profiles retain more than raw f32 samples. Bound the whole answer before reading.
    let budget = rustgis_data::memory::planned(1 << 20, 64 << 20, 1) as u64;
    let profile_bytes = (held.band_count() as u64).saturating_mul(128).max(1);
    let limit = (budget / profile_bytes).clamp(1, MAX_SPECTRAL_POINTS as u64) as usize;
    if points.len() > limit {
        return Err(format!("not enough memory for these spectral profiles; read at most {limit} points at a time"));
    }
    let units = crate::cmd::raster::InUnits::of(Some(&held));
    Ok(Plan {
        source: Source::capture(s, layer.id)?,
        layer: layer.name.clone(),
        path: crate::service_logins::fetch_url(
            s.web_logins.is_anonymous() || layer.anonymous || raster.anonymous,
            raster.path.as_deref().ok_or("the in-place raster has no source file")?,
        ),
        raster: held,
        points,
        multiple,
        profiles: Vec::new(),
        rounded: 0,
        outside: 0,
        zone: None,
        units,
        #[cfg(not(target_arch = "wasm32"))]
        open_guard: raster.open_guard.clone(),
    })
}
impl Plan {
    fn answer(&mut self, at: Coord, point: Option<cog::Point>) -> Result<(), String> {
        let point = point.map(|p| self.units.point(p));
        let (pixel, values) = match point {
            Some(point) => {
                if point.values.len() != self.raster.band_count() {
                    return Err("the source band count changed; reload the raster".into());
                }
                self.rounded += point.rounded.iter().filter(|r| **r).count() as u64;
                // Spectral measurements exclude non-finite values, as Raster::value does.
                (json!([point.col, point.row]), point.values.into_iter().map(|v| v.filter(|v| v.is_finite())).collect::<Vec<_>>())
            }
            None => {
                self.outside += 1;
                (Value::Null, vec![None; self.raster.band_count()])
            }
        };
        self.profiles.push(json!({"lon":at.x,"lat":at.y,"pixel":pixel,"values":values}));
        Ok(())
    }
    /// Points run serially to keep only one point's tile-decoding scratch outstanding.
    /// Cancel is checked between points and by the shared reader while waiting;
    /// one OS read or tile decode cannot be interrupted until it returns.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn read(mut self) -> Result<Prepared, String> {
        if let Some(zone) = self.zone.take() {
            return zone.read();
        }
        rustgis_data::progress::begin(self.points.len());
        for i in 0..self.points.len() {
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
            let at = *self.points.get(i).ok_or("no spectral point")?;
            let point = self.open_guard.with(|| cog::point_from_displayed_blocking(self.path.clone(), at, &self.raster))?;
            self.answer(at, point)?;
            rustgis_data::progress::step(1).map_err(|e| e.to_string())?;
        }
        self.finish()
    }
    #[cfg(target_arch = "wasm32")]
    pub(super) fn read(self) -> Result<Prepared, String> {
        Err("full-resolution spectral points must use the asynchronous read path in the browser".into())
    }
    #[cfg(any(target_arch = "wasm32", test))]
    pub(super) fn read_async(mut self, done: Box<dyn FnOnce(Result<Prepared, String>) + Send>) {
        if let Some(zone) = self.zone.take() {
            zone.read_async(done);
            return;
        }
        use std::sync::Mutex;
        struct Pending {
            plan: Option<Plan>,
            done: Option<Box<dyn FnOnce(Result<Prepared, String>) + Send>>,
            running: bool,
            waiting: bool,
            error: Option<String>,
            still: Option<crate::render::rustgis_tiles::cache::Still>,
        }
        // Cached tiles may answer synchronously. Pump them iteratively so 1,000 points
        // cannot build 1,000 nested callback frames on the browser's small stack.
        fn pump(shared: &Arc<Mutex<Pending>>) {
            {
                let mut state = shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if state.running {
                    return;
                }
                state.running = true;
            }
            loop {
                let request = {
                    let mut state = shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    if state.waiting {
                        state.running = false;
                        return;
                    }
                    if let Err(error) = crate::render::rustgis_tiles::cache::check_still(&state.still) {
                        state.error = Some(error);
                    }
                    let next = state.plan.as_ref().and_then(|p| p.points.get(p.profiles.len()).map(|at| (p.path.clone(), *at)));
                    if state.error.is_some() || next.is_none() {
                        let result = match state.error.take() {
                            Some(error) => Err(error),
                            None => state.plan.take().ok_or_else(|| "no spectral read".to_string()).and_then(Plan::finish),
                        };
                        let done = state.done.take();
                        state.running = false;
                        drop(state);
                        if let Some(done) = done {
                            done(result);
                        }
                        return;
                    }
                    state.waiting = true;
                    next
                };
                let Some((path, at)) = request else {
                    return;
                };
                let answer_state = shared.clone();
                cog::point_from_file(
                    path,
                    at,
                    Box::new(move |answer| {
                        {
                            let mut state = answer_state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                            let result = answer.and_then(|answer| state.plan.as_mut().ok_or("no spectral read")?.answer(at, answer));
                            state.error = result.err();
                            state.waiting = false;
                        }
                        pump(&answer_state);
                    }),
                );
            }
        }
        pump(&Arc::new(Mutex::new(Pending {
            plan: Some(self),
            done: Some(done),
            running: false,
            waiting: false,
            error: None,
            still: crate::render::rustgis_tiles::cache::current_still(),
        })));
    }
    fn finish(mut self) -> Result<Prepared, String> {
        let names: Vec<_> = self.raster.bands.iter().map(|b| &b.name).collect();
        let mut value = json!({"bands":names});
        if self.multiple {
            value["profiles"] = Value::Array(self.profiles);
        } else {
            let mut profile = self.profiles.pop().ok_or("no spectral profile")?;
            let profile = profile.as_object_mut().ok_or("no spectral profile")?;
            value["pixel"] = profile.remove("pixel").ok_or("no spectral pixel")?;
            value["values"] = profile.remove("values").ok_or("no spectral values")?;
        }
        if self.raster.bands.iter().any(|b| b.wavelength.is_some()) {
            value["wavelengths"] = json!(self.raster.bands.iter().map(|b| b.wavelength).collect::<Vec<_>>());
            value["wavelengthUnit"] = json!("nm");
        }
        Ok(Prepared {
            source: self.source,
            layer: self.layer,
            value,
            rounded: self.rounded,
            scaled: self.units.counts(),
            outside: self.outside,
            count: self.points.len(),
            zone: None,
        })
    }
}
impl Prepared {
    pub(super) fn zone(
        source: Source,
        zone: spectral_zone::Identity,
        layer: String,
        value: Value,
        rounded: u64,
        scaled: rustgis_data::raster::ScaleCounts,
    ) -> Self {
        Self { source, zone: Some(zone), layer, value, rounded, scaled, outside: 0, count: 1 }
    }
    pub(super) fn land(self, s: &mut Session) -> CmdResult {
        if !self.source.current(s) || self.zone.as_ref().is_some_and(|z| !z.current(s)) {
            return Err(if self.zone.is_some() {
                "the spectral raster or polygon changed while reading; run the zone query again"
            } else {
                "the spectral raster changed while reading; pick the point again"
            }
            .into());
        }
        if self.outside == self.count {
            return Err(if self.outside == 1 { "the point is outside the raster" } else { "every point is outside the raster" }.into());
        }
        if self.outside > 0 {
            s.notify_text(
                crate::notice_text::NoticeText::format(
                    "{layer}: {outside} of {count} points fall outside the raster: their values are null",
                    [
                        ("layer", self.layer.clone().into()),
                        ("outside", self.outside.to_string().into()),
                        ("count", self.count.to_string().into()),
                    ],
                ),
                false,
            );
        }
        crate::cmd::raster::say_scaled(s, &self.layer, self.scaled, self.zone.is_some());
        if self.rounded > 0 {
            s.notify_loss(
                rustgis_data::loss::LossCode::ChangedRounded,
                crate::notice_text::NoticeText::format(
                    if self.zone.is_some() {
                        "{layer}: {count} full-resolution spectral zone band values rounded to f32"
                    } else {
                        "{layer}: {count} full-resolution spectral band values rounded to f32"
                    },
                    [("layer", self.layer.into()), ("count", self.rounded.to_string().into())],
                ),
            );
        }
        Ok(self.value)
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn spectral_landing_requires_matching_prepared_points() {
        for missing in ["answer", "key", "type"] {
            let (mut s, id, _file) = crate::cmd::select::point_fixture().unwrap();
            let params = json!({"layer":id,"lon":10.015,"lat":45.995});
            let mut read = crate::cmd::reads::read_ahead(&mut s, "raster.spectral", &params)
                .unwrap()
                .run(&crate::analysis::control::Control::new())
                .unwrap();
            match missing {
                "answer" => read.ready = None,
                "key" => read.ready.as_mut().unwrap().key.push_str("changed"),
                _ => read.ready.as_mut().unwrap().value = Box::new(()),
            }
            let error = crate::cmd::reads::read_land(&mut s, read).unwrap_err();
            assert!(error.contains("prepared spectral points"), "{missing}: {error}");
        }
    }

    #[test]
    fn spectral_points_keep_anonymous_layer_and_raster_requests_credential_free() {
        for (layer_anonymous, raster_anonymous) in [(true, false), (false, true), (false, false)] {
            let (mut s, id, _file) = crate::cmd::select::point_fixture().unwrap();
            let layer = s.map_mut().layer_mut(id).unwrap();
            layer.anonymous = layer_anonymous;
            let raster = layer.raster.as_mut().unwrap();
            raster.anonymous = raster_anonymous;
            raster.path = Some("https://example.test/scene.tif".into());
            let plan = prepare(&s, &json!({"layer":id,"lon":10.025,"lat":45.995})).unwrap();
            let request = crate::render::rustgis_tiles::s3::prepare(&plan.path).unwrap();
            assert_eq!(request.anonymous, layer_anonymous || raster_anonymous);
            assert!(!request.signed);
            assert!(request.headers.is_empty());
            assert_eq!(request.url, "https://example.test/scene.tif");
        }
    }

    #[test]
    fn spectral_points_after_a_non_copyable_script_line_use_reported_overview() {
        for prefix in [false, true] {
            let (mut s, id, _file) = crate::cmd::select::point_fixture().unwrap();
            let point = format!("raster.spectral {}", json!({"layer":id,"lon":10.015,"lat":45.995}));
            let script = format!(
                "{}project.rename {{\"name\":\"Middle\"}}\n{point}\nproject.rename {{\"name\":\"Finished\"}}",
                if prefix { format!("{point}\n") } else { String::new() }
            );
            let params = json!({"script":script});
            s.statistics_need_read_ahead(true);
            let done = crate::cmd::reads::read_ahead(&mut s, "script.run", &params)
                .unwrap()
                .run(&crate::analysis::control::Control::new())
                .unwrap();
            let mark = s.notice_mark();
            let answer = crate::cmd::reads::read_land(&mut s, done).unwrap();
            assert_eq!(s.project.name, "Finished");
            assert_eq!(answer["ran"][if prefix { 2 } else { 1 }]["result"]["values"], json!([7., 7., 7.]));
            let losses: Vec<_> =
                s.notices_since(mark).iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::ApproximatedOverview)).collect();
            assert_eq!(losses.len(), 1);
            assert_eq!(losses[0].text, "image: 1 spectral point read uses the overview's values, not full-resolution samples");
        }
    }

    #[test]
    fn synchronous_browser_spectral_reports_overview_but_prepared_reads_use_source() {
        let (mut s, id, _file) = crate::cmd::select::point_fixture().unwrap();
        let params = json!({"layer":id,"lon":10.015,"lat":45.995});
        let mark = s.notice_mark();
        let overview = super::super::spectral_with_source_reads(&mut s, &params, false).unwrap();
        assert_eq!(overview["values"], json!([7., 7., 7.]));
        let notices = s.notices_since(mark);
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].loss(), Some(rustgis_data::loss::LossCode::ApproximatedOverview));
        let control = crate::analysis::control::Control::new();
        let read = crate::cmd::reads::read_ahead(&mut s, "raster.spectral", &params).unwrap().run(&control).unwrap();
        let mark = s.notice_mark();
        let answer = crate::cmd::reads::read_land(&mut s, read).unwrap();
        assert_eq!(answer["values"], json!([10601., 10701., 10801.]));
        assert!(s.notices_since(mark).iter().all(|n| n.loss().is_none()));
    }

    #[test]
    fn spectral_points_callback_batch_stops_when_cancelled() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let (mut s, id, _file) = crate::cmd::select::point_fixture().unwrap();
        s.run("raster.spectral", &json!({"layer":id,"lon":10.025,"lat":45.995})).unwrap();
        let plan = prepare(&s, &json!({"layer":id,"points":vec![json!([10.025,45.995]); MAX_SPECTRAL_POINTS]})).unwrap();
        let checks = Arc::new(AtomicUsize::new(0));
        let seen = checks.clone();
        let control = crate::analysis::control::Control::new();
        let cancel = control.clone();
        let still = Arc::new(move || {
            if seen.fetch_add(1, Ordering::SeqCst) >= 10 {
                cancel.cancel();
            }
            !cancel.is_cancelled()
        });
        let (tx, rx) = std::sync::mpsc::channel();
        crate::render::rustgis_tiles::cache::with_still(still, || {
            plan.read_async(Box::new(move |answer| {
                let _ = tx.send(answer.map(|_| ()));
            }));
        });
        // test-wait: the callback signals cancellation; the deadline catches a lost completion.
        let error = rx.recv_timeout(std::time::Duration::from_secs(30)).unwrap().unwrap_err();
        assert!(error.contains("cancelled"), "{error}");
        assert!(control.is_cancelled());
        assert!(checks.load(Ordering::SeqCst) < MAX_SPECTRAL_POINTS, "the cancelled batch kept reading");
    }

    #[test]
    fn spectral_points_callback_path_keeps_a_maximum_batch_in_order() {
        let (mut s, id, _file) = crate::cmd::select::point_fixture().unwrap();
        // Warm the header and tile: callbacks may answer inline, as in the browser cache.
        s.run("raster.spectral", &json!({"layer":id,"lon":10.025,"lat":45.995})).unwrap();
        let points: Vec<_> = (0..MAX_SPECTRAL_POINTS)
            .map(|i| match i % 3 {
                0 => json!([10.025, 45.995]),
                1 => json!([0., 0.]),
                _ => json!([10.005, 45.995]),
            })
            .collect();
        let plan = prepare(&s, &json!({"layer":id,"points":points})).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        plan.read_async(Box::new(move |answer| {
            let _ = tx.send(answer);
        }));
        // test-wait: completion is signalled by the point callback; the deadline catches a lost callback.
        let prepared = rx.recv_timeout(std::time::Duration::from_secs(30)).unwrap().unwrap();
        let mark = s.notice_mark();
        let answer = prepared.land(&mut s).unwrap();
        let profiles = answer["profiles"].as_array().unwrap();
        assert_eq!(profiles.len(), 1000);
        assert_eq!(profiles[0]["values"], json!([10602., 10702., 10802.]));
        assert_eq!(profiles[1]["pixel"], Value::Null);
        assert_eq!(profiles[2]["pixel"], json!([0, 0]));
        assert_eq!(profiles[2]["values"], json!([null, null, null]));
        assert_eq!(profiles[999]["values"], json!([10602., 10702., 10802.]));
        assert_eq!(s.notices_since(mark).len(), 1);
        assert_eq!(s.notices_since(mark)[0].text, "image: 333 of 1000 points fall outside the raster: their values are null");
    }
}
