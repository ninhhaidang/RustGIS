//! Elevation reads precede feature insertion. Prepared answers retain only added places and a
//! target identity, never the destination's row storage. Appending a new feature does not
//! overwrite existing rows, so intervening appends need not invalidate a height at the same place.
#[cfg(any(target_arch = "wasm32", test))]
use crate::render::rustgis_tiles::cache;
use crate::render::rustgis_tiles::cog;
use crate::{Session, image_grid::Source};
use rustgis_data::raster::Crs;
use rustgis_geom::Coord;
use rustgis_map::design::Elevation;
use serde_json::Value;
use std::sync::Arc;

const KEY: &str = "surface-heights";
pub const COMMANDS: &[&str] = &["edit.addFeature", "edit.addPoint", "edit.traverse", "edit.paste", "edit.addBox", "edit.addCircle"];

/// Pure ingress selector; commands without a source read keep their ordinary edit path.
pub fn reads_in_place(s: &Session, command: &str, p: &Value) -> bool {
    COMMANDS.contains(&command)
        && !(command == "edit.addFeature" && p.get("table").is_some_and(|v| !v.is_null()))
        && source_layer(s).and_then(|l| l.raster.as_ref()).is_some_and(|r| r.reads_in_place())
}
/// The admitted insertion target; coordinate entry can instead create its own point layer.
pub fn target_id(s: &Session, command: &str, p: &Value) -> Result<Option<u32>, String> {
    if command == "edit.addPoint" { super::edit::point_target(s, p) } else { s.layer_id(p).map(Some) }
}
fn source_layer(s: &Session) -> Option<&rustgis_map::Layer> {
    let Elevation::Surface(name) = &s.map().editing.settings.elevation else { return None };
    s.map().layer_by_name(name).filter(|l| l.is_raster())
}
#[derive(Clone)]
struct Target {
    id: u32,
    instance: u64,
    replacement: u64,
}
impl Target {
    fn capture(s: &Session, id: u32) -> Result<Self, String> {
        let l = s.map().layer(id).ok_or("no target layer")?;
        Ok(Self { id, instance: l.instance_id(), replacement: l.replacement_revision() })
    }
    fn current(&self, s: &Session, id: u32) -> bool {
        id == self.id && s.map().layer(id).is_some_and(|l| l.instance_id() == self.instance && l.replacement_revision() == self.replacement)
    }
}
#[derive(Clone)]
pub(crate) struct Samples {
    pub values: Vec<Option<f64>>,
    pub rounded: usize,
    pub name: String,
    /// What putting the samples in physical units took away.
    pub scaled: rustgis_data::raster::ScaleCounts,
}
#[derive(Clone)]
struct Prepared {
    source: Source,
    version: Option<cog::Version>,
    target: Option<Target>,
    surface_id: u32,
    crs: Crs,
    points: Vec<Option<Coord>>,
    samples: Samples,
    paste: Option<super::clipboard_source::Pasted>,
    #[cfg(not(target_arch = "wasm32"))]
    file: Option<(String, rustgis_data::raster::FileRevision, rustgis_data::raster::pam::Revision)>,
}
impl Prepared {
    fn check_source(&self) -> Result<(), String> {
        if let Some(version) = &self.version {
            version.check()?;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some((path, revision, pam)) = &self.file {
            let path = std::path::Path::new(path);
            revision.check_file(path)?;
            pam.check(path)?;
        }
        Ok(())
    }
}
struct Plan {
    prepared: Prepared,
    path: String,
    raster: Option<Arc<rustgis_data::raster::Raster>>,
    paste: Option<super::clipboard_source::Seed>,
    /// In the units of the surface's overview, as identify gives them.
    units: crate::cmd::raster::InUnits,
    /// The open guard the surface's layer kept, which its file is read under (#4005).
    #[cfg(not(target_arch = "wasm32"))]
    open_guard: rustgis_data::open_guard::Kept,
}
pub(super) fn check_size(n: usize) -> Result<(), String> {
    let limit = rustgis_data::memory::planned(1 << 20, 32 << 20, 1) / 128;
    if n > limit {
        return Err(format!("surface elevation needs room for {n} added features; add at most {limit} at a time"));
    }
    Ok(())
}
fn plan(s: &Session, target: Option<u32>, crs: Crs, points: Vec<Option<Coord>>) -> Result<Plan, String> {
    check_size(points.len())?;
    let layer = source_layer(s).ok_or("the elevation surface is unavailable; choose a surface again")?;
    let raster = layer.raster.as_ref().ok_or("no elevation raster")?;
    if raster.overview_reading() {
        return Err(format!("{}: {}", layer.name, super::raster::OVERVIEW_PENDING));
    }
    Ok(Plan {
        prepared: Prepared {
            source: Source::capture(s, layer.id)?,
            version: None,
            target: target.map(|id| Target::capture(s, id)).transpose()?,
            surface_id: layer.id,
            crs,
            points,
            samples: Samples { values: Vec::new(), rounded: 0, name: layer.name.clone(), scaled: Default::default() },
            paste: None,
            #[cfg(not(target_arch = "wasm32"))]
            file: None,
        },
        path: crate::service_logins::fetch_url(
            s.web_logins.is_anonymous() || layer.anonymous || raster.anonymous,
            raster.path.as_deref().ok_or("the elevation surface has no source file")?,
        ),
        raster: raster.preview_ok("surface queries use tile cells where available").cloned(),
        paste: None,
        units: crate::cmd::raster::InUnits::of(raster.preview_ok("units for surface queries").map(std::sync::Arc::as_ref)),
        #[cfg(not(target_arch = "wasm32"))]
        open_guard: raster.open_guard.clone(),
    })
}
fn prospective(s: &Session, command: &str, p: &Value) -> Result<Plan, String> {
    if command == "edit.addPoint" {
        let (id, crs, g) = super::edit::point_geometry(s, p)?;
        return plan(s, id, crs, vec![g.label_point()]);
    }
    let id = s.layer_id(p)?;
    let l = s.map().layer(id).ok_or("no target layer")?;
    let points = match command {
        "edit.addFeature" => vec![super::edit::stored_geometry(s, id, super::edit::geometry_param(p)?)?.label_point()],
        "edit.traverse" => vec![super::design::traverse_geometry(s, p)?.1.label_point()],
        "edit.addBox" => vec![crate::box_edit::prospective(s, p)?.label_point()],
        "edit.addCircle" => vec![crate::circle_edit::prospective(s, p)?.label_point()],
        "edit.paste" => {
            let (_, seed) = super::clipboard_source::Seed::capture(s, p)?;
            let mut read = plan(s, Some(id), l.dataset.coord_crs(), Vec::new())?;
            read.paste = Some(seed);
            return Ok(read);
        }
        _ => return Err("this command does not prepare surface elevation".into()),
    };
    plan(s, Some(id), l.dataset.coord_crs(), points)
}
pub(super) fn ahead(s: &Session, command: &str, p: &Value) -> Result<Option<super::reads::ReadWork>, String> {
    if !reads_in_place(s, command, p) {
        return Ok(None);
    }
    let plan = prospective(s, command, p)?;
    #[cfg(not(target_arch = "wasm32"))]
    {
        Ok(Some(super::reads::ahead("Read Surface Elevation", KEY.into(), move || plan.read())))
    }
    #[cfg(target_arch = "wasm32")]
    {
        Ok(Some(super::reads::ahead_async("Read Surface Elevation", KEY.into(), move |done| plan.read_async(done))))
    }
}
/// A full-resolution landing must consume the admitted answer, never start a replacement read.
pub(crate) fn check_landing(s: &Session, command: &str, p: &Value) -> Result<(), String> {
    if reads_in_place(s, command, p) && !s.read_ahead.as_ref().is_some_and(|r| r.key == KEY && r.value.is::<Result<Prepared, String>>()) {
        return Err("the prepared surface heights are unavailable; try the edit again".into());
    }
    Ok(())
}
pub(crate) fn is_prepared_key(key: &str) -> bool {
    key == KEY
}

pub(crate) fn prepared_target(ready: Option<&super::reads::Ready>) -> Result<Option<Option<u32>>, String> {
    let Some(ready) = ready.filter(|r| r.key == KEY) else {
        return Ok(None);
    };
    let prepared = ready.value.downcast_ref::<Result<Prepared, String>>().ok_or("invalid prepared surface heights")?;
    let prepared = prepared.as_ref().map_err(Clone::clone)?;
    Ok(Some(prepared.target.as_ref().map(|t| t.id)))
}

/// A fallback admitted before a coordinate read stays a new layer even if the selection changes.
pub(super) fn coordinate_fallback(s: &Session) -> bool {
    s.read_ahead
        .as_ref()
        .filter(|r| r.key == KEY)
        .and_then(|r| r.value.downcast_ref::<Result<Prepared, String>>())
        .and_then(|r| r.as_ref().ok())
        .is_some_and(|p| p.target.is_none())
}
/// Held/constant elevation keeps its existing path without computing another label point.
pub(super) fn needs_points(s: &Session) -> bool {
    s.read_ahead.as_ref().is_some_and(|r| r.key == KEY)
        || source_layer(s).and_then(|l| l.raster.as_ref()).is_some_and(|r| r.reads_in_place())
}
/// Called before any target mutation. Window-thread callers must consume their admitted read;
/// headless native callers read on their calling worker, within the edit's transaction.
pub(super) fn sample(s: &mut Session, id: u32, points: Vec<Option<Coord>>) -> Result<Option<Samples>, String> {
    if let Some(ready) = super::reads::take::<Result<Prepared, String>>(s, KEY) {
        let mut prepared = ready?;
        prepared.check_source()?;
        let l = s.map().layer(id).ok_or("no target layer")?;
        if !prepared.source.current(s)
            || source_layer(s).is_none_or(|l| l.id != prepared.surface_id)
            || prepared.crs != l.dataset.coord_crs()
            || prepared.points != points
            || !prepared.target.as_ref().map_or(l.dataset.features.is_empty(), |t| t.current(s, id))
        {
            return Err("the edit target, geometry or elevation surface changed while reading; try the edit again".into());
        }
        if let Some(layer) = s.map().layer(prepared.surface_id) {
            prepared.samples.name.clone_from(&layer.name);
        }
        return Ok(Some(prepared.samples));
    }
    let Some(layer) = source_layer(s) else {
        return Ok(None);
    };
    if !layer.raster.as_ref().is_some_and(|r| r.reads_in_place()) {
        return Ok(None);
    }
    // The held-cell paste path deliberately prepares no points.
    if points.is_empty() {
        return Ok(None);
    }
    if !points.iter().any(Option::is_some) {
        return Ok(Some(Samples { values: vec![None; points.len()], rounded: 0, name: layer.name.clone(), scaled: Default::default() }));
    }
    if layer.raster.as_ref().is_some_and(|r| r.overview_reading()) {
        return Err(format!("{}: {}", layer.name, super::raster::OVERVIEW_PENDING));
    }
    if layer.raster.as_ref().and_then(|r| r.preview_ok("checking whether the layer has loaded")).is_none() {
        return Err("the elevation surface pixels are not loaded; reload it or choose another surface".into());
    }
    if !can_read_inline(s) {
        return Ok(None);
    }
    let crs = s.map().layer(id).ok_or("no target layer")?.dataset.coord_crs();
    let plan = plan(s, Some(id), crs, points)?;
    let prepared = plan.read()?;
    prepared.check_source()?;
    Ok(Some(prepared.samples))
}
/// Headless callers read original pixels; GUI script lines use held cells and the counted
/// overview notice, as spectral script lines do when they cannot prepare an asynchronous read.
pub(super) fn can_read_inline(s: &Session) -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    {
        s.statistics_window_thread != Some(std::thread::current().id())
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = s;
        false
    }
}
/// Takes the admitted copied rows before the executor would parse or convert them again.
pub(super) fn prepared_paste(s: &mut Session, p: &Value) -> Result<Option<(u32, super::clipboard_source::Pasted, Samples)>, String> {
    if let Some(ready) = super::reads::take::<Result<Prepared, String>>(s, KEY) {
        let read = ready?;
        read.check_source()?;
        let id = s.layer_id(p)?;
        let target = s.map().layer(id).ok_or("no target layer")?;
        if !read.source.current(s)
            || source_layer(s).is_none_or(|l| l.id != read.surface_id)
            || read.crs != target.dataset.coord_crs()
            || read.target.as_ref().is_none_or(|t| !t.current(s, id))
        {
            return Err("the paste target or elevation surface changed while reading; try the paste again".into());
        }
        let pasted = read.paste.ok_or("the admitted pasted features are unavailable; try the paste again")?;
        if target.geometry_type() != pasted.want {
            return Err("the paste target's geometry type changed; try the paste again".into());
        }
        let mut samples = read.samples;
        if let Some(layer) = s.map().layer(read.surface_id) {
            samples.name.clone_from(&layer.name);
        }
        return Ok(Some((id, pasted, samples)));
    }
    Ok(None)
}
impl Plan {
    fn original(&self) -> Result<&rustgis_data::raster::Raster, String> {
        self.raster.as_deref().ok_or_else(|| "the elevation surface pixels are not loaded; reload it or choose another surface".into())
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn check_file(&self) -> Result<(), String> {
        if cog::is_local_file(&self.path) {
            self.original()?.check_original_file(std::path::Path::new(&self.path))?;
        }
        Ok(())
    }
    fn complete(self, version: Option<cog::Version>) -> Result<Prepared, String> {
        if let Some(version) = &version {
            version.check()?;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let file = if version.is_some() {
                self.check_file()?;
                if cog::is_local_file(&self.path) {
                    let original = self.original()?;
                    let pam = original
                        .original_pam_revision()
                        .ok_or("the elevation surface has no verified .aux.xml snapshot. Use Reload Data")?;
                    Some((self.path.clone(), original.original_file_revision()?.clone(), pam.clone()))
                } else {
                    None
                }
            } else {
                None
            };
            let mut prepared = self.prepared;
            prepared.file = file;
            prepared.version = version;
            Ok(prepared)
        }
        #[cfg(target_arch = "wasm32")]
        {
            let mut prepared = self.prepared;
            prepared.version = version;
            Ok(prepared)
        }
    }
    fn operation(&self, info: &cog::Info) -> Result<rustgis_data::raster::Reprojection, String> {
        #[cfg(not(target_arch = "wasm32"))]
        self.check_file()?;
        let original = self.original()?;
        info.check_displayed(original)?;
        if info.layout.crs != original.crs {
            return Err("the elevation source coordinate system changed; reload it".into());
        }
        self.prepared.crs.to(original.crs)
    }
    fn accept(&mut self, point: Option<cog::Point>) {
        let point = point.map(|p| self.units.point(p));
        self.prepared.samples.scaled = self.units.counts();
        self.prepared.samples.rounded += usize::from(point.as_ref().and_then(|p| p.rounded.first()).copied().unwrap_or(false));
        self.prepared.samples.values.push(point.and_then(|p| p.values.first().copied().flatten()).filter(|z| z.is_finite()).map(f64::from));
    }
    /// Serial tile reads bound decoded scratch to one point's source tile, plus the shared cache.
    /// Cancel is checked between points and while waiting. One chunk decode is not interruptible.
    #[cfg(not(target_arch = "wasm32"))]
    fn read(self) -> Result<Prepared, String> {
        self.open_guard.clone().with(|| self.read_here())
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn read_here(mut self) -> Result<Prepared, String> {
        if let Some(seed) = self.paste.take() {
            let (pasted, points) = seed.read()?;
            self.prepared.points = points;
            self.prepared.paste = Some(pasted);
        }
        rustgis_data::progress::begin(self.prepared.points.len());
        if !self.prepared.points.iter().any(Option::is_some) {
            self.prepared.samples.values.resize(self.prepared.points.len(), None);
            rustgis_data::progress::step(self.prepared.points.len()).map_err(|e| e.to_string())?;
            return self.complete(None);
        }
        let info = cog::area::info_for_display_blocking(&self.path, self.original()?)?;
        let to = self.operation(&info)?;
        for i in 0..self.prepared.points.len() {
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
            let world = self
                .prepared
                .points
                .get(i)
                .copied()
                .flatten()
                .map(|at| to.point(at).ok_or("the feature cannot be placed in the elevation surface's system"))
                .transpose()?;
            self.accept(match world {
                Some(at) => cog::read_band_world_blocking(info.clone(), self.path.clone(), at, 0)?,
                None => None,
            });
            rustgis_data::progress::step(1).map_err(|e| e.to_string())?;
        }
        self.complete(Some(info.version()))
    }
    #[cfg(target_arch = "wasm32")]
    fn read(self) -> Result<Prepared, String> {
        Err("surface elevation must use the asynchronous background read in the browser".into())
    }
}

#[cfg(any(target_arch = "wasm32", test))]
impl Plan {
    fn read_async(self, done: Box<dyn FnOnce(Result<Prepared, String>) + Send>) {
        let Some(scheduler) = crate::cooperative::current() else {
            done(Err("surface elevation needs a browser turn scheduler".into()));
            return;
        };
        Pending::schedule(Pending {
            plan: self,
            info: None,
            to: None,
            scheduler,
            still: cache::current_still(),
            done: Some(done),
            paste: None,
        });
    }
}
#[cfg(any(target_arch = "wasm32", test))]
struct Pending {
    plan: Plan,
    info: Option<Arc<cog::Info>>,
    to: Option<rustgis_data::raster::Reprojection>,
    scheduler: crate::cooperative::Scheduler,
    still: Option<cache::Still>,
    done: Option<Box<dyn FnOnce(Result<Prepared, String>) + Send>>,
    paste: Option<super::clipboard_source::Preparing>,
}
#[cfg(any(target_arch = "wasm32", test))]
impl Pending {
    fn finish(mut self, error: Option<String>) {
        if let Some(done) = self.done.take() {
            done(match error {
                Some(error) => Err(error),
                None => self.plan.complete(self.info.as_ref().map(|info| info.version())),
            });
        }
    }
    fn schedule(self) {
        let scheduler = self.scheduler.clone();
        scheduler.resume(Box::new(move |turn| {
            if let Err(error) = turn.and_then(|()| cache::check_still(&self.still)) {
                self.finish(Some(error));
                return;
            }
            self.next();
        }));
    }
    fn next(mut self) {
        let preparing = (|| -> Result<bool, String> {
            if let Some(seed) = self.plan.paste.take() {
                self.paste = Some(seed.start()?);
            }
            if let Some(paste) = &mut self.paste {
                let started = web_time::Instant::now();
                for _ in 0..64 {
                    if paste.step()? {
                        let state = self.paste.take().ok_or("paste preparation disappeared")?;
                        let (pasted, points) = state.finish()?;
                        self.plan.prepared.points = points;
                        self.plan.prepared.paste = Some(pasted);
                        return Ok(true);
                    }
                    if started.elapsed() >= web_time::Duration::from_millis(4) {
                        break;
                    }
                }
                return Ok(true);
            }
            Ok(false)
        })();
        match preparing {
            Ok(true) => {
                self.schedule();
                return;
            }
            Ok(false) => {}
            Err(error) => {
                self.finish(Some(error));
                return;
            }
        }
        let Some(point) = self.plan.prepared.points.get(self.plan.prepared.samples.values.len()).copied() else {
            self.finish(None);
            return;
        };
        let Some(at) = point else {
            self.plan.accept(None);
            self.schedule();
            return;
        };
        if self.info.is_none() {
            if let Err(error) = self.plan.original() {
                self.finish(Some(error));
                return;
            }
            let path = self.plan.path.clone();
            cog::area::info(
                &path,
                Box::new(move |info| {
                    let setup = info.and_then(|info| self.plan.operation(&info).map(|to| (info, to)));
                    match setup {
                        Ok((info, to)) => {
                            self.info = Some(info);
                            self.to = Some(to);
                            self.read_point(at);
                        }
                        Err(error) => self.finish(Some(error)),
                    }
                }),
            );
            return;
        }
        self.read_point(at);
    }
    fn read_point(mut self, at: Coord) {
        if let Err(error) = cache::check_still(&self.still) {
            self.finish(Some(error));
            return;
        }
        let world = match self.to.as_ref().and_then(|to| to.point(at)) {
            Some(at) => at,
            None => {
                self.finish(Some("the feature cannot be placed in the elevation surface's system".into()));
                return;
            }
        };
        let Some(info) = self.info.clone() else {
            self.finish(Some("the elevation source header is unavailable".into()));
            return;
        };
        cog::read_band_world(
            info,
            self.plan.path.clone(),
            world,
            0,
            Box::new(move |answer| match answer {
                Ok(point) => {
                    self.plan.accept(point);
                    self.schedule();
                }
                Err(error) => self.finish(Some(error)),
            }),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_data::GeometryType;
    use serde_json::json;

    #[test]
    fn unloaded_overview_is_not_needed_for_null_geometry_pastes() {
        for worker in [false, true] {
            let (mut s, raster, _file) = crate::cmd::select::point_fixture().unwrap();
            s.map_mut().layer_mut(raster).unwrap().raster.as_mut().unwrap().data = None;
            s.run("layer.template", &json!({"template":"points"})).unwrap();
            let target = s.active_layer.unwrap();
            s.run("edit.elevation", &json!({"mode":"surface","surface":"image"})).unwrap();
            let mut copied = rustgis_data::Dataset::new("copied", GeometryType::Point, Vec::new());
            copied.push(None, Vec::new());
            s.clipboard = Some(super::super::clipboard::Clipboard { data: copied });
            let params = json!({"layer":target});
            if worker {
                let read = super::super::reads::read_ahead(&mut s, "edit.paste", &params)
                    .unwrap()
                    .run(&crate::analysis::control::Control::new())
                    .unwrap();
                super::super::reads::read_land(&mut s, read).unwrap();
            } else {
                s.run("edit.paste", &params).unwrap();
            }
            let ds = &s.map().layer(target).unwrap().dataset;
            assert_eq!(ds.features.len(), 1);
            assert!(ds.value(0, ds.field_index("z").unwrap()).is_null());
            assert!(
                s.run("edit.addPoint", &json!({"layer":target,"x":10.025,"y":45.995})).is_err(),
                "a real sample still needs verified pixels"
            );
        }
        no_geometry_paste_without_source(true, true);
    }
    #[test]
    fn removed_surface_without_a_prepared_answer_keeps_the_point_and_reports_loss() {
        let (mut s, raster, _file) = crate::cmd::select::point_fixture().unwrap();
        s.run("layer.template", &json!({"template":"points"})).unwrap();
        let target = s.active_layer.unwrap();
        s.run("edit.elevation", &json!({"mode":"surface","surface":"image"})).unwrap();
        s.run("layer.remove", &json!({"layer":raster})).unwrap();
        let mark = s.notice_mark();
        s.run("edit.addPoint", &json!({"x":1,"y":2})).unwrap();
        let ds = &s.map().layer(target).unwrap().dataset;
        assert_eq!(ds.features.len(), 1);
        assert!(ds.value(0, ds.field_index("z").unwrap()).is_null());
        assert!(s.notices_since(mark).iter().any(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedCalculationResult)));
    }
    #[test]
    fn retired_remote_surface_cannot_land_completed_heights() {
        if crate::tests::isolate_process_test("cmd::surface::tests::retired_remote_surface_cannot_land_completed_heights") {
            return;
        }
        use crate::render::rustgis_tiles::{address, cache};
        for paste in [false, true] {
            for changed in [false, true] {
                let (mut s, raster, _file) = crate::cmd::select::point_fixture().unwrap();
                let path = s.map().layer(raster).unwrap().raster.as_ref().unwrap().path.clone().unwrap();
                let bytes = std::fs::read(path).unwrap();
                let tag = Arc::new(std::sync::Mutex::new("\"one\""));
                let version = tag.clone();
                cache::set_fetcher_with_origin(move |url, ceiling, done, _| {
                    let (a, b) = cache::split_range(&url).1.unwrap();
                    done(Ok(cache::Fetched {
                        bytes: bytes.get(a as usize..((b + 1) as usize).min(bytes.len())).unwrap_or_default().to_vec(),
                        validators: cache::Validators::from_headers(Some(*version.lock().unwrap()), None),
                        origin: address::Origin::named(&url).narrow_reach(ceiling),
                    }));
                });
                let url = format!("https://surface-land-{paste}-{changed}.example/image.tif");
                s.map_mut().layer_mut(raster).unwrap().raster.as_mut().unwrap().path = Some(url.clone());
                s.run("layer.template", &json!({"template":"points"})).unwrap();
                let target = s.active_layer.unwrap();
                s.run("edit.elevation", &json!({"mode":"surface","surface":"image"})).unwrap();
                let mut copied = rustgis_data::Dataset::new("copied", GeometryType::Point, Vec::new());
                copied.push(Some(rustgis_data::Geometry::Point(Coord::new(10.025, 45.995))), Vec::new());
                s.clipboard = Some(super::super::clipboard::Clipboard { data: copied });
                let command = if paste { "edit.paste" } else { "edit.addPoint" };
                let params = if paste { json!({"layer":target}) } else { json!({"layer":target,"x":10.025,"y":45.995}) };
                let read = super::super::reads::read_ahead(&mut s, command, &params)
                    .unwrap()
                    .run(&crate::analysis::control::Control::new())
                    .unwrap();
                if changed {
                    *tag.lock().unwrap() = "\"two\"";
                }
                cache::held_to_public(true, || cog::area::info_blocking(&url)).unwrap();
                let undo = s.undo_depth();
                let result = super::super::reads::read_land(&mut s, read);
                if changed {
                    assert!(result.is_err(), "retired source heights must not land");
                    assert!(s.map().layer(target).unwrap().dataset.features.is_empty());
                    assert_eq!(s.undo_depth(), undo);
                } else {
                    result.unwrap();
                    assert_eq!(s.map().layer(target).unwrap().dataset.features.len(), 1);
                }
            }
        }
        cache::clear_fetcher();
    }

    #[test]
    fn local_replacement_or_pam_edit_after_worker_is_refused_before_landing() {
        for (paste, sidecar_only) in [(false, false), (true, false), (false, true), (true, true)] {
            let (mut s, raster, _file) = crate::cmd::select::point_fixture().unwrap();
            let path = std::path::PathBuf::from(s.map().layer(raster).unwrap().raster.as_ref().unwrap().path.as_ref().unwrap());
            s.run("layer.template", &json!({"template":"points","name":"Survey"})).unwrap();
            let target = s.active_layer.unwrap();
            s.run("edit.elevation", &json!({"mode":"surface","surface":"image"})).unwrap();
            let mut copied = rustgis_data::Dataset::new("copied", GeometryType::Point, Vec::new());
            copied.push(Some(rustgis_data::Geometry::Point(Coord::new(10.025, 45.995))), Vec::new());
            s.clipboard = Some(super::super::clipboard::Clipboard { data: copied });
            let command = if paste { "edit.paste" } else { "edit.addPoint" };
            let params = if paste { json!({"layer":target}) } else { json!({"layer":target,"x":10.025,"y":45.995}) };
            let read =
                super::super::reads::read_ahead(&mut s, command, &params).unwrap().run(&crate::analysis::control::Control::new()).unwrap();
            let sidecar = if sidecar_only {
                let sidecar = rustgis_data::raster::pam::sidecar_paths(&path).remove(usize::from(paste));
                std::fs::write(&sidecar, "<PAMDataset><GeoTransform>10,0.1,0,45,0,-0.1</GeoTransform></PAMDataset>").unwrap();
                Some(sidecar)
            } else {
                let replacement = path.with_extension("replacement.tif");
                std::fs::copy(&path, &replacement).unwrap();
                let modified = std::fs::metadata(&path).unwrap().modified().unwrap() + std::time::Duration::from_secs(2);
                std::fs::File::options()
                    .write(true)
                    .open(&replacement)
                    .unwrap()
                    .set_times(std::fs::FileTimes::new().set_modified(modified))
                    .unwrap();
                std::fs::remove_file(&path).unwrap();
                std::fs::rename(&replacement, &path).unwrap();
                None
            };
            let undo = s.undo_depth();
            let result = super::super::reads::read_land(&mut s, read);
            if let Some(sidecar) = sidecar {
                std::fs::remove_file(sidecar).unwrap();
            }
            let error = result.unwrap_err();
            assert!(error.contains("Reload Data"), "{error}");
            assert_eq!(error.contains(".aux.xml"), sidecar_only, "{error}");
            assert!(s.map().layer(target).unwrap().dataset.features.is_empty());
            assert!(s.map().layer(target).unwrap().dataset.field_index("z").is_none());
            assert_eq!(s.undo_depth(), undo);
        }
    }

    #[test]
    fn new_layer_read_without_surface_needs_no_existing_row_copy() {
        let mut s = Session::new(crate::Project::default());
        s.undo_memory.memory = None;
        s.run("layer.template", &json!({"template":"points","name":"Existing"})).unwrap();
        s.run("edit.addPoint", &json!({"x":1,"y":2})).unwrap();
        let existing = s.active_layer.unwrap();
        let undo = s.undo_depth();
        let ahead = super::super::reads::read_ahead(&mut s, "edit.addPoint", &json!({"x":1,"y":2,"newLayer":true})).unwrap();
        s.undo_memory.memory = Some(4);
        let ahead = ahead.refresh_table_input(&mut s).unwrap();
        assert_eq!(s.undo_depth(), undo);
        let read = ahead.run(&crate::analysis::control::Control::new()).unwrap();
        super::super::reads::read_land(&mut s, read).unwrap();
        assert_ne!(s.active_layer, Some(existing));
        assert_eq!(s.map().layer(existing).unwrap().dataset.features.len(), 1);
    }

    #[test]
    fn held_surface_without_pixels_reports_missing_height_and_keeps_edit() {
        let (mut s, raster, _file) = crate::cmd::select::point_fixture().unwrap();
        let r = s.map_mut().layer_mut(raster).unwrap().raster.as_mut().unwrap();
        r.in_place = false;
        r.data = None;
        s.run("layer.template", &json!({"template":"points"})).unwrap();
        let target = s.active_layer.unwrap();
        s.run("edit.elevation", &json!({"mode":"surface","surface":"image"})).unwrap();
        let mark = s.notice_mark();
        s.run("edit.addPoint", &json!({"x":10.025,"y":45.995})).unwrap();
        let ds = &s.map().layer(target).unwrap().dataset;
        assert_eq!(ds.features.len(), 1);
        assert!(ds.value(0, ds.field_index("z").unwrap()).is_null());
        assert_eq!(
            s.notices_since(mark).iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedCalculationResult)).count(),
            1
        );
    }

    #[test]
    fn traverse_rejects_generated_infinite_coordinates() {
        let mut s = Session::new(crate::Project::default());
        s.run("layer.template", &json!({"template":"lines"})).unwrap();
        let target = s.active_layer.unwrap();
        let undo = s.undo_depth();
        assert!(s.run("edit.traverse", &json!({"start":[1e308,0],"legs":[{"distance":1,"bearing":90}]})).is_err());
        assert!(s.map().layer(target).unwrap().dataset.features.is_empty());
        assert_eq!(s.undo_depth(), undo);
        s.run("edit.traverse", &json!({"start":[10,45],"legs":[{"distance":1,"bearing":90}]})).unwrap();
        assert!(s.map().layer(target).unwrap().dataset.features.row(0).unwrap().geometry().unwrap().is_finite());
    }

    fn no_geometry_paste_without_source(browser: bool, unloaded: bool) {
        enum Event {
            Turn(crate::cooperative::Resume),
            Done(Box<Result<Prepared, String>>),
        }
        let (mut s, raster, _file) = crate::cmd::select::point_fixture().unwrap();
        let path = s.map().layer(raster).unwrap().raster.as_ref().unwrap().path.clone().unwrap();
        if unloaded {
            s.map_mut().layer_mut(raster).unwrap().raster.as_mut().unwrap().data = None;
        }
        s.run("layer.template", &json!({"template":"points"})).unwrap();
        let target = s.active_layer.unwrap();
        s.run("edit.elevation", &json!({"mode":"surface","surface":"image"})).unwrap();
        let mut copied = rustgis_data::Dataset::new("copied", GeometryType::Point, Vec::new());
        copied.push(None, Vec::new());
        copied.push(None, Vec::new());
        s.clipboard = Some(super::super::clipboard::Clipboard { data: copied });
        std::fs::remove_file(path).unwrap();
        let params = json!({"layer":target});
        let mark = s.notice_mark();
        if browser {
            let (tx, rx) = std::sync::mpsc::channel();
            let put = tx.clone();
            let _scheduler = crate::cooperative::scoped(move |turn| put.send(Event::Turn(turn)).unwrap());
            prospective(&s, "edit.paste", &params).unwrap().read_async(Box::new(move |r| tx.send(Event::Done(Box::new(r))).unwrap()));
            let answer = loop {
                // test-wait: scheduled turns or the real completion drive the browser reduction.
                match rx.recv_timeout(std::time::Duration::from_secs(30)).unwrap() {
                    Event::Turn(turn) => turn(Ok(())),
                    Event::Done(answer) => break *answer,
                }
            };
            super::super::reads::taking(&mut s, KEY, answer, |s| s.run("edit.paste", &params)).unwrap();
        } else {
            s.run("edit.paste", &params).unwrap();
        }
        let ds = &s.map().layer(target).unwrap().dataset;
        assert_eq!(ds.features.len(), 2);
        let z = ds.field_index("z").unwrap();
        assert!(ds.value(0, z).is_null() && ds.value(1, z).is_null());
        assert!(
            s.notices_since(mark).iter().all(|n| n.loss().is_none()),
            "attribute-only rows lose no elevation: {:?}",
            s.notices_since(mark)
        );
    }
    #[test]
    fn no_geometry_paste_skips_native_source() {
        no_geometry_paste_without_source(false, false);
    }
    #[test]
    fn no_geometry_paste_skips_browser_source() {
        no_geometry_paste_without_source(true, false);
    }

    #[test]
    fn surface_landing_checks_current_copy_budget_with_or_without_worker_reservation() {
        for refresh in [false, true] {
            let (mut s, _, _file) = crate::cmd::select::point_fixture().unwrap();
            s.undo_memory.memory = None;
            s.run("layer.template", &json!({"template":"points","name":"Survey"})).unwrap();
            s.run("edit.addPoint", &json!({"x":10.025,"y":45.995})).unwrap();
            let id = s.active_layer.unwrap();
            s.run("edit.elevation", &json!({"mode":"surface","surface":"image"})).unwrap();
            let mut ahead = super::super::reads::read_ahead(&mut s, "edit.addPoint", &json!({"x":10.025,"y":45.995})).unwrap();
            if refresh {
                s.undo_memory.memory = Some(1 << 30);
                ahead = ahead.refresh_table_input(&mut s).unwrap();
                s.undo_memory.memory = None;
                s.run("edit.addPoint", &json!({"x":10.025,"y":45.995})).unwrap();
            }
            let read = ahead.run(&crate::analysis::control::Control::new()).unwrap();
            let before = s.map().layer(id).unwrap().dataset.features.len();
            let undo = s.undo_depth();
            s.undo_memory.memory = Some(4);
            let error = super::super::reads::read_land(&mut s, read).unwrap_err();
            assert!(error.contains("not enough memory"), "{error}");
            assert_eq!(s.map().layer(id).unwrap().dataset.features.len(), before);
            assert_eq!(s.undo_depth(), undo);
        }
    }

    #[test]
    fn missing_surface_sample_does_not_claim_to_erase_a_calculated_height() {
        let (mut s, _, _file) = crate::cmd::select::point_fixture().unwrap();
        s.run("layer.template", &json!({"template":"points","name":"Survey"})).unwrap();
        let id = s.active_layer.unwrap();
        s.run("edit.addField", &json!({"name":"z","type":"double"})).unwrap();
        s.run("data.attributeRule", &json!({"name":"Height","kind":"calculation","field":"z","expression":"42"})).unwrap();
        s.run("edit.elevation", &json!({"mode":"surface","surface":"image"})).unwrap();
        let mark = s.notice_mark();
        s.run("edit.addPoint", &json!({"x":0,"y":0})).unwrap();
        let ds = &s.map().layer(id).unwrap().dataset;
        assert_eq!(ds.value(0, ds.field_index("z").unwrap()).as_f64(), Some(42.));
        let notices: Vec<_> =
            s.notices_since(mark).iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedCalculationResult)).collect();
        assert_eq!(notices.len(), 1);
        assert!(!notices[0].text.contains("z is null"));
    }

    #[test]
    fn explicit_new_point_layer_ignores_the_selected_point_layer() {
        let (mut s, _, _file) = crate::cmd::select::point_fixture().unwrap();
        s.run("layer.template", &json!({"template":"points","name":"Other"})).unwrap();
        let other = s.active_layer.unwrap();
        s.undo_memory.memory = Some(4);
        let added = s.run("edit.addPoint", &json!({"x":10.025,"y":45.995,"newLayer":true})).unwrap();
        assert_ne!(added["layer"].as_u64().unwrap() as u32, other);
        assert!(s.map().layer(other).unwrap().dataset.features.is_empty());
    }

    #[test]
    fn surface_read_rejects_a_replaced_local_file() {
        let (mut s, raster, _file) = crate::cmd::select::point_fixture().unwrap();
        let path = std::path::PathBuf::from(s.map().layer(raster).unwrap().raster.as_ref().unwrap().path.as_ref().unwrap());
        let held = s.map_mut().layer_mut(raster).unwrap().raster.as_mut().unwrap().data.as_mut().unwrap();
        held.update("preparing raster test data", |raster| {
            raster.set_source_revision(rustgis_data::raster::FileRevision::of(&path).unwrap())
        });
        s.run("layer.template", &json!({"template":"points","name":"Survey"})).unwrap();
        s.run("edit.elevation", &json!({"mode":"surface","surface":"image"})).unwrap();
        let ahead = super::super::reads::read_ahead(&mut s, "edit.addPoint", &json!({"x":10.025,"y":45.995})).unwrap();
        let replacement = path.with_extension("replacement.tif");
        std::fs::copy(&path, &replacement).unwrap();
        // Copying and NTFS tunneling can preserve timestamps: make this replacement's
        // modification time distinct on every platform without a timer wait.
        let modified = std::fs::metadata(&path).unwrap().modified().unwrap() + std::time::Duration::from_secs(2);
        std::fs::File::options()
            .write(true)
            .open(&replacement)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(modified))
            .unwrap();
        std::fs::remove_file(&path).unwrap();
        std::fs::rename(&replacement, &path).unwrap();
        let read = ahead.run(&crate::analysis::control::Control::new()).unwrap();
        let error = super::super::reads::read_land(&mut s, read).unwrap_err();
        assert!(error.contains("Reload Data"), "{error}");
        assert!(s.map().layer_by_name("Survey").unwrap().dataset.features.is_empty());
    }

    #[test]
    fn surface_paste_keeps_the_clipboard_admitted_before_the_read() {
        let (mut s, _, _file) = crate::cmd::select::point_fixture().unwrap();
        s.run("layer.template", &json!({"template":"points","name":"Survey"})).unwrap();
        let id = s.active_layer.unwrap();
        let mut copied = rustgis_data::Dataset::new(
            "copied",
            GeometryType::Point,
            vec![rustgis_data::Field::new("name", rustgis_data::FieldType::Text)],
        );
        copied.push(Some(rustgis_data::Geometry::Point(Coord::new(10.025, 45.995))), vec![rustgis_data::Value::Text("Original".into())]);
        s.clipboard = Some(super::super::clipboard::Clipboard { data: copied });
        s.run("edit.elevation", &json!({"mode":"surface","surface":"image"})).unwrap();
        let params = json!({"layer":"Survey"});
        let ahead = super::super::reads::read_ahead(&mut s, "edit.paste", &params).unwrap();
        s.clipboard.as_mut().unwrap().data.features.set_value(0, 0, rustgis_data::Value::Text("Replacement".into()));
        let read = ahead.run(&crate::analysis::control::Control::new()).unwrap();
        super::super::reads::read_land(&mut s, read).unwrap();
        let l = s.map().layer(id).unwrap();
        assert_eq!(l.dataset.value(0, l.dataset.field_index("name").unwrap()), &rustgis_data::Value::Text("Original".into()));
        assert_eq!(l.dataset.value(0, l.dataset.field_index("z").unwrap()).as_f64(), Some(10602.));
    }

    #[test]
    fn surface_missing_height_is_counted_even_when_the_held_cell_is_also_missing() {
        let (mut s, raster, _file) = crate::cmd::select::point_fixture().unwrap();
        let held = s.map_mut().layer_mut(raster).unwrap().raster.as_mut().unwrap().data.as_mut().unwrap();
        held.update("preparing raster test data", |raster| raster.bands[0].data[0] = -999.);
        s.run("layer.template", &json!({"template":"points"})).unwrap();
        let id = s.active_layer.unwrap();
        s.run("edit.elevation", &json!({"mode":"surface","surface":"image"})).unwrap();
        let mark = s.notice_mark();
        s.run("edit.addFeature", &json!({"layer":id,"geometry":{"type":"Point","coordinates":[10.005,45.995]}})).unwrap();
        let l = s.map().layer(id).unwrap();
        assert!(l.dataset.value(0, l.dataset.field_index("z").unwrap()).is_null());
        let missing: Vec<_> =
            s.notices_since(mark).iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedCalculationResult)).collect();
        assert_eq!(missing.len(), 1);
        assert!(missing[0].text.contains("image") && missing[0].text.contains("1 added"));
        assert!(!s.notices_since(mark).iter().any(|n| n.loss() == Some(rustgis_data::loss::LossCode::ApproximatedOverview)));
    }

    #[test]
    fn surface_scoped_read_keeps_the_exact_approved_name_selector() {
        use crate::policy::{Call, Outcome, Scope};
        struct Live;
        impl crate::policy::Revocation for Live {
            fn allows(&self, _: crate::policy::Effects) -> bool {
                true
            }
        }
        let (mut s, _, _file) = crate::cmd::select::point_fixture().unwrap();
        s.run("layer.template", &json!({"template":"points","name":"Survey"})).unwrap();
        let id = s.active_layer.unwrap();
        s.run("edit.elevation", &json!({"mode":"surface","surface":"image"})).unwrap();
        let call = Call::command("edit.addFeature", json!({"layer":"Survey","geometry":{"type":"Point","coordinates":[10.025,45.995]}}));
        let scope = Scope::assistant(276102, Arc::new(Live));
        let Outcome::NeedsApproval(pending) = s.review(&scope, &call) else { panic!("surface pixels need file approval") };
        let read = s
            .start_scoped_archive_read(scope, &call, Some(pending.allow()))
            .unwrap()
            .run(&crate::analysis::control::Control::new())
            .unwrap();
        super::super::reads::read_land(&mut s, read).unwrap();
        let l = s.map().layer(id).unwrap();
        assert_eq!(l.dataset.value(0, l.dataset.field_index("z").unwrap()).as_f64(), Some(10602.));
    }

    #[test]
    fn surface_landing_refuses_a_missing_prepared_answer() {
        let (mut s, _, _file) = crate::cmd::select::point_fixture().unwrap();
        s.run("layer.template", &json!({"template":"points"})).unwrap();
        let id = s.active_layer.unwrap();
        s.run("edit.elevation", &json!({"mode":"surface","surface":"image"})).unwrap();
        let mut read = super::super::reads::read_ahead(&mut s, "edit.addPoint", &json!({"x":10.025,"y":45.995}))
            .unwrap()
            .run(&crate::analysis::control::Control::new())
            .unwrap();
        read.ready = None;
        assert!(super::super::reads::read_land(&mut s, read).unwrap_err().contains("prepared surface heights"));
        assert!(s.map().layer(id).unwrap().dataset.features.is_empty());
    }

    #[test]
    fn surface_paste_uses_held_cells_on_the_window_thread() {
        for ui in [false, true] {
            let (mut s, _, _file) = crate::cmd::select::point_fixture().unwrap();
            s.run("layer.template", &json!({"template":"points"})).unwrap();
            let target = s.active_layer.unwrap();
            s.run("edit.elevation", &json!({"mode":"surface","surface":"image"})).unwrap();
            let mut copied = rustgis_data::Dataset::new("copied", GeometryType::Point, Vec::new());
            copied.push(Some(rustgis_data::Geometry::Point(Coord::new(10.015, 45.995))), Vec::new());
            s.clipboard = Some(super::super::clipboard::Clipboard { data: copied });
            s.statistics_need_read_ahead(ui);
            let mark = s.notice_mark();
            s.run("script.run", &json!({"script":format!("edit.paste {}", json!({"layer":target}))})).unwrap();
            let ds = &s.map().layer(target).unwrap().dataset;
            assert_eq!(ds.features.len(), 1);
            assert_eq!(ds.value(0, ds.field_index("z").unwrap()).as_f64(), Some(if ui { 7. } else { 10601. }));
            let losses: Vec<_> = s.notices_since(mark).iter().filter_map(|n| n.loss()).collect();
            assert_eq!(losses, if ui { vec![rustgis_data::loss::LossCode::ApproximatedOverview] } else { Vec::new() });
        }
    }

    #[test]
    fn surface_scripts_read_original_pixels_headless_and_report_held_overviews_in_the_app() {
        for ui in [false, true] {
            let (mut s, _, _file) = crate::cmd::select::point_fixture().unwrap();
            s.run("layer.template", &json!({"template":"points","name":"Survey"})).unwrap();
            let id = s.active_layer.unwrap();
            let name = s.project.name.clone();
            let script = format!(
                "project.rename {}\nedit.elevation {}\nedit.addPoint {}\nedit.addFeature {}",
                json!({"name":"changed"}),
                json!({"mode":"surface","surface":"image"}),
                json!({"layer":id,"x":10.025,"y":45.995}),
                json!({"layer":id,"geometry":{"type":"Point","coordinates":[10.015,45.995]}})
            );
            s.statistics_need_read_ahead(ui);
            let mark = s.notice_mark();
            s.run("script.run", &json!({"script":script})).unwrap();
            let l = s.map().layer(id).unwrap();
            let z = l.dataset.field_index("z").unwrap();
            assert_eq!(
                (l.dataset.value(0, z).as_f64(), l.dataset.value(1, z).as_f64()),
                if ui { (None, Some(7.)) } else { (Some(10602.), Some(10601.)) }
            );
            let notices: Vec<_> =
                s.notices_since(mark).iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::ApproximatedOverview)).collect();
            assert_eq!(notices.len(), if ui { 2 } else { 0 });
            assert!(notices.iter().all(|n| n.text.contains("image") && n.text.contains("1 added")));
            s.run("edit.undo", &json!({})).unwrap();
            assert!(s.map().layer(id).unwrap().dataset.features.is_empty());
            assert_eq!(s.project.name, name);
        }
    }

    #[test]
    fn surface_anonymous_sources_do_not_use_session_logins() {
        for (layer_anonymous, raster_anonymous) in [(true, false), (false, true), (false, false)] {
            let (mut s, id, _file) = crate::cmd::select::point_fixture().unwrap();
            let l = s.map_mut().layer_mut(id).unwrap();
            l.anonymous = layer_anonymous;
            let r = l.raster.as_mut().unwrap();
            r.anonymous = raster_anonymous;
            r.path = Some("https://example.test/scene.tif".into());
            s.run("layer.template", &json!({"template":"points"})).unwrap();
            s.run("edit.elevation", &json!({"mode":"surface","surface":"image"})).unwrap();
            let plan = prospective(&s, "edit.addPoint", &json!({"x":10.025,"y":45.995})).unwrap();
            let request = crate::render::rustgis_tiles::s3::prepare(&plan.path).unwrap();
            assert_eq!(request.anonymous, layer_anonymous || raster_anonymous);
            assert!(!request.signed && request.headers.is_empty());
            assert_eq!(request.url, "https://example.test/scene.tif");
        }
    }

    #[test]
    fn surface_read_follows_layer_ids_through_renames_and_rejects_changed_settings() {
        for changed in [false, true] {
            let (mut s, raster, _file) = crate::cmd::select::point_fixture().unwrap();
            s.run("layer.template", &json!({"template":"points","name":"Survey"})).unwrap();
            let target = s.active_layer.unwrap();
            s.run("edit.elevation", &json!({"mode":"surface","surface":"image"})).unwrap();
            let params = json!({"layer":"Survey","geometry":{"type":"Point","coordinates":[10.025,45.995]}});
            let read = super::super::reads::read_ahead(&mut s, "edit.addFeature", &params)
                .unwrap()
                .run(&crate::analysis::control::Control::new())
                .unwrap();
            s.run("layer.rename", &json!({"layer":target,"name":"Renamed survey"})).unwrap();
            s.run("layer.rename", &json!({"layer":raster,"name":"Renamed DEM"})).unwrap();
            s.run("layer.template", &json!({"template":"points","name":"Survey"})).unwrap();
            if changed {
                s.run("edit.elevation", &json!({"mode":"constant","z":4.})).unwrap();
            }
            let result = super::super::reads::read_land(&mut s, read);
            if changed {
                assert!(result.unwrap_err().contains("changed"));
                assert!(s.map().layer(target).unwrap().dataset.features.is_empty());
            } else {
                result.unwrap();
                let l = s.map().layer(target).unwrap();
                assert_eq!(l.dataset.value(0, l.dataset.field_index("z").unwrap()).as_f64(), Some(10602.));
            }
            assert!(s.map().layer_by_name("Survey").unwrap().dataset.features.is_empty());
        }
    }

    #[test]
    fn surface_coordinate_fallback_and_height_are_one_undo_step() {
        let (mut s, _, _file) = crate::cmd::select::point_fixture().unwrap();
        s.run("edit.elevation", &json!({"mode":"surface","surface":"image"})).unwrap();
        let params = json!({"x":10.025,"y":45.995});
        let read = super::super::reads::read_ahead(&mut s, "edit.addPoint", &params)
            .unwrap()
            .run(&crate::analysis::control::Control::new())
            .unwrap();
        s.run("layer.template", &json!({"template":"points","name":"Other"})).unwrap();
        let other = s.active_layer.unwrap();
        let added = super::super::reads::read_land(&mut s, read).unwrap();
        let id = added["layer"].as_u64().unwrap() as u32;
        assert_ne!(id, other, "the pending fallback must not take a newly selected layer");
        assert!(s.map().layer(other).unwrap().dataset.features.is_empty());
        let l = s.map().layer(id).unwrap();
        assert_eq!(l.dataset.value(0, l.dataset.field_index("z").unwrap()).as_f64(), Some(10602.));
        s.run("edit.undo", &json!({})).unwrap();
        assert!(s.map().layer(id).is_none());
        s.run("edit.redo", &json!({})).unwrap();
        let l = s.map().layer(id).unwrap();
        assert_eq!(l.dataset.value(0, l.dataset.field_index("z").unwrap()).as_f64(), Some(10602.));
    }

    #[test]
    fn surface_callback_yields_between_cached_points_and_cancels_before_an_edit() {
        use std::sync::atomic::{AtomicBool, Ordering};
        enum Event {
            Turn(crate::cooperative::Resume),
            Done(Box<Result<Prepared, String>>),
        }
        let (mut s, _, _file) = crate::cmd::select::point_fixture().unwrap();
        s.run("layer.template", &json!({"template":"points"})).unwrap();
        let id = s.active_layer.unwrap();
        s.run("edit.elevation", &json!({"mode":"surface","surface":"image"})).unwrap();
        let crs = s.map().layer(id).unwrap().dataset.coord_crs();
        let points = vec![Some(Coord::new(10.025, 45.995)); 3];
        plan(&s, Some(id), crs, points.clone()).unwrap().read().unwrap();
        for paste in [false, true] {
            let count = if paste { 600 } else { 3 };
            let mut copied = rustgis_data::Dataset::new("copied", GeometryType::Point, Vec::new());
            for _ in 0..count {
                copied.push(Some(rustgis_data::Geometry::Point(Coord::new(10.025, 45.995))), Vec::new());
            }
            s.clipboard = Some(super::super::clipboard::Clipboard { data: copied });
            for cancel in [false, true] {
                let (tx, rx) = std::sync::mpsc::channel();
                let put = tx.clone();
                let _scheduler = crate::cooperative::scoped(move |turn| put.send(Event::Turn(turn)).unwrap());
                let live = Arc::new(AtomicBool::new(true));
                let held = live.clone();
                cache::with_still(Arc::new(move || held.load(Ordering::SeqCst)), || {
                    let read = if paste {
                        prospective(&s, "edit.paste", &json!({"layer":id})).unwrap()
                    } else {
                        plan(&s, Some(id), crs, points.clone()).unwrap()
                    };
                    read.read_async(Box::new(move |answer| tx.send(Event::Done(Box::new(answer))).unwrap()));
                });
                if cancel {
                    live.store(false, Ordering::SeqCst);
                }
                let mut turns = 0;
                let answer = loop {
                    // test-wait: a callback or scheduled host turn signals progress; the deadline catches a lost completion.
                    match rx.recv_timeout(std::time::Duration::from_secs(30)).unwrap() {
                        Event::Turn(turn) => {
                            turns += 1;
                            turn(Ok(()));
                        }
                        Event::Done(answer) => break *answer,
                    }
                };
                if cancel {
                    assert!(answer.err().unwrap().contains("cancelled"));
                    assert!(turns <= 1);
                } else {
                    assert_eq!(answer.unwrap().samples.values, vec![Some(10602.); count]);
                    if paste {
                        assert!(turns > count + 1, "paste planning must yield before its point reads");
                    } else {
                        assert_eq!(turns, 4, "even cached points must yield before each point and before completion");
                    }
                }
                assert!(s.map().layer(id).unwrap().dataset.features.is_empty());
            }
        }
    }

    #[test]
    fn surface_creation_reads_full_resolution_even_where_overview_is_no_data() {
        for command in ["edit.addFeature", "edit.addPoint", "edit.paste", "edit.traverse", "edit.addBox", "edit.addCircle"] {
            let (mut s, _, _file) = crate::cmd::select::point_fixture().unwrap();
            let template = match command {
                "edit.traverse" => "lines",
                "edit.addBox" | "edit.addCircle" => "polygons",
                _ => "points",
            };
            s.run("layer.template", &json!({"template":template,"name":"Survey"})).unwrap();
            let id = s.active_layer.unwrap();
            s.run("edit.elevation", &json!({"mode":"surface","surface":"image"})).unwrap();
            for (x, expected) in [(10.025, Some(10602.)), (10.005, None)] {
                let merc = rustgis_geom::lonlat_to_merc(Coord::new(x, 45.995));
                let p = match command {
                    "edit.traverse" => json!({"layer":id,"start":[x,45.995],"legs":[{"distance":1.,"bearing":90.}]}),
                    "edit.addBox" => json!({"layer":id,"box":{"center":[merc.x,-merc.y],"width":1.,"height":1.,"angle":0.}}),
                    "edit.addCircle" => json!({"layer":id,"circle":{"center":[merc.x,-merc.y],"radius":1.}}),
                    "edit.addPoint" => json!({"layer":id,"x":x,"y":45.995}),
                    "edit.paste" => {
                        json!({"layer":id,"text":json!({"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[x,45.995]},"properties":{}}]}).to_string()})
                    }
                    _ => json!({"layer":id,"geometry":{"type":"Point","coordinates":[x,45.995]}}),
                };
                let mark = s.notice_mark();
                let before = s.map().layer(id).unwrap().dataset.features.len();
                s.run(command, &p).unwrap();
                let l = s.map().layer(id).unwrap();
                let field = l.dataset.field_index("z").unwrap();
                assert_eq!(l.dataset.value(before, field).as_f64(), expected, "{command}: {x}");
                let notices = s.notices_since(mark);
                assert!(!notices.iter().any(|n| n.loss() == Some(rustgis_data::loss::LossCode::ApproximatedOverview)));
                if expected.is_none() {
                    let missing =
                        notices.iter().find(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedCalculationResult)).unwrap();
                    assert!(missing.text.contains("image") && missing.text.contains("1 added"), "{}", missing.text);
                }
                assert_eq!(
                    notices.iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedCalculationResult)).count(),
                    usize::from(expected.is_none())
                );
                s.run("edit.undo", &json!({})).unwrap();
                assert_eq!(s.map().layer(id).unwrap().dataset.features.len(), before);
                s.run("edit.redo", &json!({})).unwrap();
                assert_eq!(s.map().layer(id).unwrap().dataset.value(before, field).as_f64(), expected);
            }
        }
    }
}
