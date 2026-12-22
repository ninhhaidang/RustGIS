//! Browser surface edits use the engine's admitted read, yielding to the host between points.
//! Only the callback slot is filled asynchronously; the UI frame alone lands an edit.
use crate::RustGisApp;
use rustgis_engine::{analysis::control::Control, cmd::reads};
use serde_json::{Value, json};
use std::{collections::VecDeque, sync::Arc};

#[derive(Default)]
pub(crate) struct State {
    pending: VecDeque<Pending>,
}
struct Pending {
    command: &'static str,
    params: Value,
    opened: u64,
    map: u64,
    /// The layer (its live identity) its parameters name, for its failure.
    layer: Option<u64>,
    ahead: Option<reads::ReadAhead>,
    slot: crate::Slot<Result<reads::Read, String>>,
    control: Arc<Control>,
    completed: Option<crate::Slot<crate::Landed>>,
}
impl Drop for Pending {
    fn drop(&mut self) {
        self.control.cancel();
        if let Some(slot) = self.completed.take() {
            *slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some(crate::Landed::NotRun(tl!("Surface edit did not finish; try again.").to_string()));
        }
    }
}
pub(crate) fn busy(app: &RustGisApp) -> bool {
    !app.surface_reads.pending.is_empty()
}
pub(crate) fn start(app: &mut RustGisApp, command: &'static str, params: Value) -> Result<Value, String> {
    start_inner(app, command, params, None)
}
pub(crate) fn start_with_reply(
    app: &mut RustGisApp,
    command: &'static str,
    params: Value,
    completed: crate::Slot<crate::Landed>,
) -> Result<Value, String> {
    start_inner(app, command, params, Some(completed))
}
fn start_inner(
    app: &mut RustGisApp,
    command: &'static str,
    params: Value,
    completed: Option<crate::Slot<crate::Landed>>,
) -> Result<Value, String> {
    let mark = app.session.notice_mark();
    let params = if params.is_null() { json!({}) } else { params };
    let result = (|| {
        // A queue belongs to one project/map. Clear the old queue before admitting a new
        // request, so the old front's next frame cannot discard that new request with it.
        if app.surface_reads.pending.front().is_some_and(|p| p.opened != app.session.opened || p.map != app.session.map().instance_id()) {
            app.surface_reads.pending.clear();
            app.session.notify(tl!("Surface edits discarded: another project or map is open."), false);
        }
        if app.surface_reads.pending.len() >= 16 {
            return Err(tl!("Up to 16 surface edits can wait: let one finish or press Cancel.").to_string());
        }
        let ahead = reads::read_ahead(&mut app.session, command, &params)?;
        let params = ahead.command().map(|(_, p)| p.clone()).unwrap_or(params);
        let layer = params
            .get("layer")
            .filter(|layer| !layer.is_null())
            .and_then(|_| app.session.layer_id(&params).ok())
            .and_then(|id| app.session.map().layer(id))
            .map(|layer| layer.instance_id());
        app.surface_reads.pending.push_back(Pending {
            command,
            params,
            layer,
            opened: app.session.opened,
            map: app.session.map().instance_id(),
            ahead: Some(ahead),
            slot: crate::Slot::default(),
            control: Control::new(),
            completed,
        });
        launch(app);
        Ok(json!({"started":"Read Surface Elevation"}))
    })();
    result.inspect_err(|error| app.command_failed(command, error, mark))
}
fn launch(app: &mut RustGisApp) {
    let Some(pending) = app.surface_reads.pending.front_mut() else { return };
    let Some(ahead) = pending.ahead.take() else { return };
    let out = pending.slot.clone();
    let control = pending.control.clone();
    #[cfg(target_arch = "wasm32")]
    let ctx = app.frame_ctx.clone();
    #[cfg(target_arch = "wasm32")]
    rustgis_engine::render::rustgis_tiles::cache::with_still(Arc::new(move || !control.is_cancelled()), || {
        ahead.run_async(Box::new(move |answer| {
            *out.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(answer);
            if let Some(ctx) = ctx {
                ctx.request_repaint();
            }
        }));
    });
    // Native tests drive the same queue/landing with the tiny fixture's real admitted read.
    #[cfg(not(target_arch = "wasm32"))]
    {
        *out.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(ahead.run(&control));
    }
}
/// Run from every workspace frame, independently of which pane is open.
pub(crate) fn follow(app: &mut RustGisApp) -> bool {
    let Some(pending) = app.surface_reads.pending.front() else { return false };
    let changed = pending.opened != app.session.opened || pending.map != app.session.map().instance_id();
    let answer = pending.slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
    if changed {
        app.surface_reads.pending.clear();
        app.session.notify(tl!("Surface edits discarded: another project or map is open."), false);
        return false;
    }
    if pending.control.is_cancelled() {
        app.surface_reads.pending.pop_front();
        app.session.notify(crate::i18n::fmt("{n} surface edit cancelled.", &[("n", "1")]), false);
        launch(app);
        return busy(app);
    }
    let Some(answer) = answer else { return true };
    let Some(mut pending) = app.surface_reads.pending.pop_front() else { return false };
    let mark = app.session.notice_mark();
    let result = match answer {
        Ok(read) => {
            let result = app.run_read(pending.command, pending.params.clone(), read, None, None, pending.layer);
            if result.is_ok() {
                app.map.invalidate();
            }
            crate::Landed::Ran(result)
        }
        Err(error) => {
            app.command_failed(pending.command, &error, mark);
            let on = app.session.started_on(pending.opened, pending.map, pending.layer);
            let outcome = rustgis_engine::data::cmd_error::Outcome::NotStated;
            app.session.keep_failure_as(mark, pending.command, &error, on, None, outcome);
            crate::Landed::NotRun(error)
        }
    };
    if let Some(slot) = pending.completed.take() {
        *slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(result);
    }
    launch(app);
    busy(app)
}
pub(crate) fn status(app: &RustGisApp, ui: &mut egui::Ui) {
    let Some(pending) = app.surface_reads.pending.front() else { return };
    ui.spinner();
    if ui.button(tl!("Cancel")).clicked() {
        pending.control.cancel();
    }
    ui.label(tl!("Reading full-resolution surface elevations…"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster, cogwrite};

    #[test]
    fn cancelling_front_surface_edit_keeps_the_next_edit() {
        let file = tempfile::Builder::new().suffix(".tif").tempfile().unwrap();
        let mut full = Raster::new(
            "DEM",
            2,
            1,
            vec![vec![7., 9.]],
            GeoTransform { origin_x: 10., origin_y: 46., pixel_width: 0.01, pixel_height: -0.01 },
            Crs::LonLat,
            None,
            ColorHint::Gray,
            "Float32",
        )
        .unwrap();
        std::fs::write(file.path(), cogwrite::write(&full, 0).unwrap()).unwrap();
        full.set_embedded_source_revision(rustgis_engine::data::raster::FileRevision::of(file.path()).unwrap());
        let mut s = rustgis_engine::Session::new(rustgis_engine::Project::default());
        let mut raster = rustgis_engine::map::raster::RasterLayer::from_path(full, file.path().display().to_string());
        raster.in_place = true;
        s.map_mut().add_raster("DEM", raster);
        s.run("layer.template", &json!({"template":"points","name":"Survey"})).unwrap();
        let target = s.active_layer.unwrap();
        s.run("edit.elevation", &json!({"mode":"surface","surface":"DEM"})).unwrap();
        let mut app = RustGisApp::new(s);
        let first = crate::Slot::default();
        let second = crate::Slot::default();
        start_with_reply(&mut app, "edit.addPoint", json!({"layer":"Survey","x":10.005,"y":45.995}), first.clone()).unwrap();
        start_with_reply(&mut app, "edit.addPoint", json!({"layer":"Survey","x":10.015,"y":45.995}), second.clone()).unwrap();
        app.surface_reads.pending.front().unwrap().control.cancel();
        assert!(follow(&mut app), "the next edit must remain queued");
        assert!(matches!(first.lock().unwrap().take(), Some(crate::Landed::NotRun(_))));
        assert!(second.lock().unwrap().is_none());
        assert!(app.session.map().layer(target).unwrap().dataset.features.is_empty());
        assert!(!follow(&mut app));
        match second.lock().unwrap().take() {
            Some(crate::Landed::Ran(Ok(_))) => {}
            Some(crate::Landed::Ran(Err(e)) | crate::Landed::NotRun(e)) => panic!("second edit failed: {e}"),
            None => panic!("second edit did not complete"),
        }
        let layer = app.session.map().layer(target).unwrap();
        assert_eq!(layer.dataset.features.len(), 1);
        let z = layer.dataset.field_index("z").unwrap();
        assert_eq!(layer.dataset.value(0, z).as_f64(), Some(9.));
        assert!(app.session.notices.iter().any(|n| n.text == "1 surface edit cancelled."));
        app.session.run("edit.undo", &json!({})).unwrap();
        assert!(app.session.map().layer(target).unwrap().dataset.features.is_empty());

        // A read that fails before it lands says the edit asked for, and its layer.
        start(&mut app, "edit.addPoint", json!({"layer":"Survey","x":10.005,"y":45.995})).unwrap();
        *app.surface_reads.pending.front().unwrap().slot.lock().unwrap() = Some(Err("the surface couldn't be read".into()));
        let mark = app.session.notice_mark();
        assert!(!follow(&mut app));
        let errors: Vec<_> = app.session.notices_since(mark).iter().filter(|n| n.error).collect();
        assert_eq!(errors.len(), 1, "said once: {errors:?}");
        assert_eq!(errors[0].command(), Some("edit.addPoint"));
        let subject = errors[0].failed().and_then(|failed| failed.subject.clone());
        assert_eq!(subject, Some(rustgis_engine::data::subject::Subject::Layer { id: target }));
    }
}
