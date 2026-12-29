//! Extract a remote PMTiles layer from its Layers menu or command search.

use rustgis_engine::{
    Session,
    cmd::gp::extract,
    map::{TileKind, TileLayer, tiles::is_web},
};
use serde_json::{Value, json};

use crate::{
    RustGisApp,
    dialogs::{self, MapOwner},
    i18n,
};

pub(crate) struct Form {
    owner: MapOwner,
    instance: u64,
    url: String,
    pub(super) bounds: String,
    min: u8,
    max: u8,
    path: String,
    after: Option<bool>,
}

pub(crate) fn remote(tile: &TileLayer) -> bool {
    tile.kind == TileKind::PmTiles && is_web(&tile.url)
}

fn extent(s: &Session) -> Result<String, String> {
    // Display the precision the PMTiles header can keep.
    rustgis_engine::cmd::stac::view(s).map(|b| b.map(|x| ((x * 1e7).round() / 1e7).to_string()).join(", "))
}

impl Form {
    pub(crate) fn new(s: &Session, p: &Value) -> Result<Self, String> {
        let tiles = &s.map().tiles;
        let tile = match p.get("index") {
            Some(v) => v.as_u64().and_then(|i| usize::try_from(i).ok()).and_then(|i| tiles.get(i)).filter(|t| remote(t)),
            None => tiles.iter().find(|t| remote(t)),
        }
        .ok_or_else(|| tl!("Add a PMTiles layer by web address first.").to_string())?;
        Ok(Self {
            owner: MapOwner::of(s),
            instance: tile.instance_id(),
            url: tile.url.clone(),
            bounds: extent(s).unwrap_or_default(),
            min: 0,
            max: 5,
            path: String::new(),
            after: Some(tile.overlay),
        })
    }

    fn target(&self, s: &Session) -> Option<usize> {
        if !self.owner.in_view(s) {
            return None;
        }
        s.map().tiles.iter().position(|t| t.instance_id() == self.instance && t.url == self.url && remote(t))
    }
}

pub(crate) fn show(app: &mut RustGisApp, ui: &mut egui::Ui) -> bool {
    let Some(form) = app.dialogs.extract.as_mut() else { return true };
    let Some(tile) = form.target(&app.session).and_then(|i| app.session.map().tiles.get(i)) else {
        app.session.notify(tl!("The map or PMTiles layer changed. Open Extract PMTiles again."), true);
        return true;
    };
    ui.strong(&tile.name);
    ui.label(tl!("Whole tiles intersecting this area, including every source layer. Only download where the provider allows it."));
    let label = ui.label(tl!("West, south, east, north (degrees)"));
    let field_width = (ui.available_width() - 132.0).max(100.0);
    let bounds = ui.horizontal_wrapped(|ui| {
        let edit = ui.add(egui::TextEdit::singleline(&mut form.bounds).desired_width(field_width)).labelled_by(label.id);
        if ui.button(tl!("Use map view")).clicked() {
            match extent(&app.session) {
                Ok(b) => form.bounds = b,
                Err(e) => app.dialogs.error = Some(e),
            }
        }
        edit.id
    });
    ui.horizontal_wrapped(|ui| {
        let min = ui.label(tl!("Minimum zoom"));
        ui.add(egui::DragValue::new(&mut form.min).range(0..=24)).labelled_by(min.id);
        let max = ui.label(tl!("Maximum zoom"));
        ui.add(egui::DragValue::new(&mut form.max).range(0..=24)).labelled_by(max.id);
    });
    ui.weak(tl!("Up to 4,096 tile addresses. Split larger areas or reduce the maximum zoom."));
    let download = app.services.download.is_some();
    if download {
        ui.label(tl!("Downloads extract.pmtiles. Open it in RustGIS on desktop, or host it at a range-enabled web address. The web app cannot reopen local PMTiles files."));
    } else {
        let path = ui.label(tl!("Save as (.pmtiles, replaces an existing file)"));
        let browse = ui
            .horizontal_wrapped(|ui| {
                ui.add(egui::TextEdit::singleline(&mut form.path).desired_width(field_width)).labelled_by(path.id);
                ui.button(tl!("Browse…")).clicked()
            })
            .inner;
        ui.horizontal_wrapped(|ui| {
            ui.radio_value(&mut form.after, Some(false), tl!("Add as basemap"));
            ui.radio_value(&mut form.after, Some(true), tl!("Add as overlay"));
            ui.radio_value(&mut form.after, None, tl!("Save only"));
        });
        ui.weak(tl!("Adding the file leaves the online layer in place. Hide or remove it to work offline."));
        if browse {
            let opened = app.dialogs.opened;
            if let Err(e) = app.ask_save("extract.pmtiles", &["pmtiles"], tl!("PMTiles archive"), move |app, path| {
                if app.dialogs.opened == opened
                    && let Some(form) = &mut app.dialogs.extract
                    && let Some(path) = path
                {
                    form.path = path;
                }
                Ok(Value::Null)
            }) {
                app.dialogs.error = Some(e);
            }
            return false;
        }
    }
    let length = form.bounds.chars().count();
    dialogs::focus_dialog_text(app, ui, bounds.inner, length);
    dialogs::buttons(app, ui, if download { "Download" } else { "Extract" }, |app| {
        let form = app.dialogs.extract.as_ref().ok_or(tl!("Open Extract PMTiles again."))?;
        let index = form.target(&app.session).ok_or(tl!("The PMTiles layer changed."))?;
        let bounds = crate::parse_extent(&form.bounds).ok_or(tl!("Give west, south, east, north in degrees."))?;
        let mut p = json!({"index":index,"bounds":bounds,"minZoom":form.min,"maxZoom":form.max});
        if download {
            app.run_offering("map.extractTiles", "extract.pmtiles", p, None)?;
        } else {
            p["path"] = json!(form.path.trim());
            #[cfg(not(target_arch = "wasm32"))]
            {
                let add = form.after.map(|overlay| (form.owner.clone(), overlay));
                let answer = app.run("map.extractTiles", p)?;
                if let Some((owner, overlay)) = add {
                    crate::exportjob::add_extract_after(app, owner, overlay, &answer);
                }
            }
            #[cfg(target_arch = "wasm32")]
            return Err(tl!("This build has no download service.").into());
        }
        Ok(())
    })
}

/// The usual download queue takes the completed file on this same frame.
pub(crate) fn poll(app: &mut RustGisApp, ctx: &egui::Context) {
    if extract::progress(&app.session).is_none() {
        return;
    }
    if let Err(e) = extract::advance(&mut app.session, false) {
        app.session.notify(e, true);
    }
    ctx.request_repaint_after(std::time::Duration::from_millis(50));
}

/// Hidden tabs run logic without a paint pass to drain the shapes.
pub(crate) fn progress(app: &mut RustGisApp, ctx: &egui::Context) {
    let Some((at, total)) = extract::progress(&app.session) else { return };
    let mut cancel = false;
    egui::Window::new(tl!("Extracting PMTiles")).resizable(false).collapsible(false).show(ctx, |ui| {
        let text = i18n::fmt("{at} of {total} tile addresses", &[("at", &at.to_string()), ("total", &total.to_string())]);
        ui.add(egui::ProgressBar::new(at as f32 / total.max(1) as f32).text(text));
        cancel = ui.button(tl!("Cancel")).clicked();
    });
    if cancel && let Err(e) = extract::advance(&mut app.session, true) {
        app.session.notify(e, false);
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn pmtiles_extract_paints_only_when_a_hidden_tab_resumes() {
    // Keep the header pending so neither completion nor failure closes the window.
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/world.pmtiles", server.local_addr().unwrap());
    let mut app = RustGisApp::new(Session::new(rustgis_engine::Project::default()));
    app.session.run("map.addTiles", &json!({"id":"atlas","url":url,"visible":false})).unwrap();
    let ctx = egui::Context::default();
    let frame = |app: &mut RustGisApp| {
        let mut output = ctx.run_ui(Default::default(), |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        output.textures_delta.clear();
    };
    for _ in 0..3 {
        frame(&mut app);
    }
    app.run_offering("map.extractTiles", "east.pmtiles", json!({"index":0,"minZoom":1,"maxZoom":1,"bounds":[0,0,12,45]}), None).unwrap();
    let window = egui::Id::unique(Some(tl!("Extracting PMTiles")));
    for _ in 0..8 {
        let _ = ctx.run_logic(&Default::default(), |ctx| app.logic(ctx));
    }
    assert!(ctx.memory(|m| m.area_rect(window)).is_none());
    assert_eq!(extract::progress(&app.session), Some((0, 1)));
    frame(&mut app);
    assert!(ctx.memory(|m| m.area_rect(window)).is_some());
    assert!(extract::advance(&mut app.session, true).unwrap_err().contains("cancelled"));
}
