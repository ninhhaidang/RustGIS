//! Repair a layer's linked file or a local tile archive without replacing its configuration.
use crate::RustGisApp;
#[cfg(not(target_arch = "wasm32"))]
use crate::theme::Tokens;
use rustgis_engine::Session;
#[cfg(not(target_arch = "wasm32"))]
use serde_json::json;

/// The map-local item whose linked file is being repaired.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Layer(u32),
    Tiles(usize),
}

/// Captured source details and the replacement selected in Repair Data Source.
#[cfg_attr(target_arch = "wasm32", expect(dead_code, reason = "the browser can't pick a replacement file, so it reads less of the form"))]
pub struct Form {
    target: Target,
    owner: crate::dialogs::MapOwner,
    /// A layer id can be reused after Undo + Add Data: closing on a different incarnation prevents accidental retargeting.
    layer_instance: Option<u64>,
    /// An index is not an identity: closing on a different archive prevents accidental retargeting.
    archive: Option<(String, rustgis_engine::map::TileKind)>,
    name: String,
    saved: String,
    read_error: Option<String>,
    path: String,
    listed_for: String,
    #[cfg(not(target_arch = "wasm32"))]
    listing: Option<(String, crate::Slot<Result<serde_json::Value, String>>)>,
    tables: Vec<String>,
    table: String,
    error: Option<String>,
}

impl Form {
    /// Opens on a specific item, retaining its project and map rather than the current selection.
    pub fn new(s: &Session, target: Target) -> Result<Self, String> {
        let (layer_instance, archive, name, saved, read_error, table) = match target {
            Target::Layer(id) => {
                let l = s.map().layer(id).ok_or_else(|| tl!("Layer not found").to_string())?;
                let saved = l.linked_file().ok_or_else(|| {
                    tl!("This layer's data is kept in the project or read from a database or web address: there's no file to repair.")
                        .to_string()
                })?;
                let read_error =
                    l.raster.as_ref().and_then(|r| r.error.clone()).or_else(|| l.source.as_ref().and_then(|s| s.error.clone()));
                (
                    Some(l.instance_id()),
                    None,
                    l.name.clone(),
                    saved.to_string(),
                    read_error,
                    l.linked_table().unwrap_or_default().to_string(),
                )
            }
            Target::Tiles(index) => {
                let t = s.map().tiles.get(index).ok_or_else(|| tl!("Tile layer not found").to_string())?;
                let saved = t
                    .archive_file()
                    .ok_or_else(|| tl!("Only a tile archive read from a file (PMTiles or MBTiles) can be repaired.").to_string())?;
                (None, Some((t.id.clone(), t.kind)), t.name.clone(), saved.to_string(), t.error.clone(), String::new())
            }
        };
        Ok(Self {
            target,
            owner: crate::dialogs::MapOwner::of(s),
            layer_instance,
            archive,
            name,
            saved,
            read_error,
            path: String::new(),
            listed_for: String::new(),
            #[cfg(not(target_arch = "wasm32"))]
            listing: None,
            tables: Vec::new(),
            table,
            error: None,
        })
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Form {
    /// Editing only invalidates discovery; reading the file requires an explicit action.
    fn reset_listing(&mut self) {
        if self.path != self.listed_for {
            self.listed_for.clone_from(&self.path);
            self.tables.clear();
            self.error = None;
            // A worker owns only its old slot, so even changing back to this path cannot revive it.
            self.listing = None;
        }
    }

    fn list_datasets(&mut self, ctx: &egui::Context) {
        let path = self.path.clone();
        let slot = crate::Slot::default();
        let (out, ctx) = (slot.clone(), ctx.clone());
        self.error = None;
        self.listing = Some((path.clone(), slot.clone()));
        crate::work_off_frame("rustgis-list-datasets", &slot, move || {
            let mut session = Session::new(rustgis_engine::Project::default());
            let result = session.run("info.fileLayers", &json!({"path": path.trim()}));
            *out.lock().unwrap_or_else(|e| e.into_inner()) = Some(result);
            ctx.request_repaint();
        });
    }

    fn poll_listing(&mut self) {
        let Some((path, slot)) = &self.listing else { return };
        if path != &self.path {
            self.listing = None;
            return;
        }
        let result = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
        let Some(result) = result else { return };
        self.listing = None;
        match result {
            Ok(result) => {
                self.tables.clear();
                if result["count"].as_u64().is_some_and(|n| n > 1) {
                    self.tables = result["layers"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect();
                    // A geodatabase past its table limit lists the first 512 only; the saved
                    // table may be one it left out, which is still read by its name (#4585).
                    let left_out = result["leftOut"].as_u64().is_some_and(|n| n > 0);
                    if !self.tables.contains(&self.table) && !left_out {
                        self.table.clear();
                    }
                }
            }
            Err(error) => self.error = Some(error),
        }
    }

    fn can_repair(&self) -> bool {
        !self.path.trim().is_empty() && self.listing.is_none() && (self.tables.is_empty() || !self.table.is_empty())
    }
}

/// The form's item is no longer where it was opened on: another project or map (a moved map is the
/// same one), or its layer or tile layer gone or replaced.
fn gone(app: &RustGisApp, f: &Form) -> bool {
    !f.owner.holds(&app.session)
        || match f.target {
            Target::Layer(id) => app.session.map().layer(id).is_none_or(|l| f.layer_instance != Some(l.instance_id())),
            Target::Tiles(index) => app.session.map().tiles.get(index).is_none_or(|t| {
                t.archive_file() != Some(f.saved.as_str()) || f.archive.as_ref().is_none_or(|(id, kind)| t.id != *id || t.kind != *kind)
            }),
        }
}

/// Sets the chosen replacement on the repair form, or keeps it for the frame's local form while
/// the dialog is drawn (a synchronous test picker answers while the form is taken out). A stale
/// answer for a closed or replaced form is dropped with a notice.
#[cfg(not(target_arch = "wasm32"))]
fn repair_path_picked(
    app: &mut RustGisApp,
    picked: Option<String>,
    slot: &std::rc::Rc<std::cell::RefCell<Option<String>>>,
    opened: u64,
    owner: &crate::dialogs::MapOwner,
    target: Target,
    saved: &str,
) -> Result<serde_json::Value, String> {
    let Some(path) = picked else { return Ok(serde_json::Value::Null) };
    let open = app.dialogs.open == Some("repairSource") && app.dialogs.opened == opened;
    let matched =
        app.dialogs.repair.as_ref().is_some_and(|form| open && form.owner == *owner && form.target == target && form.saved == saved);
    if matched {
        if let Some(form) = app.dialogs.repair.as_mut() {
            form.path = path;
            form.reset_listing();
        }
    } else if app.dialogs.repair.is_none() && open {
        // The form is taken out of the app while this frame draws it (sync test picker).
        *slot.borrow_mut() = Some(path);
    } else {
        crate::stale_pick(app, crate::tl!("the repair dialog"));
    }
    Ok(serde_json::Value::Null)
}

/// Opens the replacement file or folder picker for the repair form.
#[cfg(not(target_arch = "wasm32"))]
fn choose_repair_path(
    app: &mut RustGisApp,
    folder: bool,
    slot: &std::rc::Rc<std::cell::RefCell<Option<String>>>,
    opened: u64,
    owner: &crate::dialogs::MapOwner,
    target: Target,
    saved: &str,
) {
    let slot = slot.clone();
    let owner = owner.clone();
    let saved = saved.to_string();
    let then = move |app: &mut RustGisApp, picked: Option<String>| repair_path_picked(app, picked, &slot, opened, &owner, target, &saved);
    let _ = if folder { app.ask_folder(None, then) } else { app.ask_open_file(None, &[], Some(tl!("Data")), then) };
}

/// Shows the captured source and runs the appropriate undoable repair command.
pub fn show(app: &mut RustGisApp, ctx: &egui::Context) {
    #[cfg(not(target_arch = "wasm32"))]
    let opened = app.dialogs.opened;
    let Some(f) = app.dialogs.repair.take() else {
        app.dialogs.open = None;
        return;
    };
    if gone(app, &f) {
        app.dialogs.open = None;
        return;
    }
    #[cfg(not(target_arch = "wasm32"))]
    let mut f = f;
    let mut open = true;
    let mut close = false;
    #[cfg(not(target_arch = "wasm32"))]
    let t = Tokens::get(ctx);
    egui::Window::new(tl!("Repair Data Source"))
        .id(egui::Id::unique("repair_source"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .pivot(egui::Align2::CENTER_CENTER)
        .default_pos(ctx.content_rect().center() + egui::vec2(0.0, -40.0))
        .show(ctx, |ui| {
            ui.set_width(440.0);
            ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
            #[cfg(target_arch = "wasm32")]
            {
                ui.label(tl!("The web app can't link to files on this computer: add the file again with Add Data."));
                close = crate::widgets::dialog_button(ui, tl!("Close"), None, egui::vec2(84.0, 28.0)).clicked();
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                egui::Grid::new("repair_source_details").num_columns(2).spacing(egui::vec2(8.0, 8.0)).show(ui, |ui| {
                    ui.label(tl!("Layer"));
                    ui.add(egui::Label::new(crate::i18n::shaped(&f.name)).wrap());
                    ui.end_row();
                    ui.label(tl!("Saved location"));
                    ui.add(egui::Label::new(egui::RichText::new(&f.saved).monospace()).wrap().selectable(true));
                    ui.end_row();
                    if let Some(error) = &f.read_error {
                        ui.label(tl!("Read error"));
                        ui.push_id("read_error", |ui| {
                            ui.vertical(|ui| crate::diagnosticlog::error_line(ui, error, |text| text.color(t.red)))
                        });
                        ui.end_row();
                    }
                });
                ui.separator();
                let replacement_label = ui.label(tl!("Replacement"));
                ui.add(egui::TextEdit::singleline(&mut f.path).desired_width(f32::INFINITY)).labelled_by(replacement_label.id);
                let picked = std::rc::Rc::new(std::cell::RefCell::new(None::<String>));
                let owner = f.owner.clone();
                let target = f.target;
                let saved = f.saved.clone();
                ui.horizontal(|ui| {
                    if ui.button(tl!("Choose File…")).clicked() {
                        choose_repair_path(app, false, &picked, opened, &owner, target, &saved);
                    }
                    if ui.button(tl!("Choose Folder…")).clicked() {
                        choose_repair_path(app, true, &picked, opened, &owner, target, &saved);
                    }
                });
                if let Some(path) = picked.borrow_mut().take() {
                    f.path = path;
                }
                f.reset_listing();
                f.poll_listing();
                if matches!(f.target, Target::Layer(_)) {
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(!f.path.trim().is_empty() && f.listing.is_none(), egui::Button::new(tl!("List Datasets")))
                            .clicked()
                        {
                            f.list_datasets(ctx);
                        }
                        if f.listing.is_some() {
                            ui.spinner();
                            ui.label(tl!("Listing datasets…"));
                        }
                    });
                }
                if !f.tables.is_empty() {
                    let dataset_label = ui.label(tl!("Dataset"));
                    egui::ComboBox::from_id_salt("repair_source_dataset")
                        .selected_text(&f.table)
                        .width(ui.available_width())
                        .show_ui(ui, |ui| {
                            for table in &f.tables {
                                ui.selectable_value(&mut f.table, table.clone(), table);
                            }
                        })
                        .response
                        .labelled_by(dataset_label.id);
                }
                if let Some(error) = &f.error {
                    crate::diagnosticlog::error_line(ui, error, |text| text.color(t.red));
                }
                ui.separator();
                let mut repair = false;
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                        repair = ui
                            .add_enabled_ui(f.can_repair(), |ui| {
                                crate::widgets::dialog_button(ui, tl!("Repair"), Some(t.accent), egui::vec2(84.0, 28.0)).clicked()
                            })
                            .inner;
                        close = crate::widgets::dialog_button(ui, tl!("Cancel"), None, egui::vec2(84.0, 28.0)).clicked();
                    });
                });
                if repair {
                    let result = match f.target {
                        Target::Layer(id) => {
                            let mut p = json!({"layer": id, "path": f.path.trim()});
                            if !f.table.is_empty() {
                                p["table"] = json!(f.table);
                            }
                            app.run("layer.repairSource", p)
                        }
                        Target::Tiles(index) => app.run("map.repairTiles", json!({"index": index, "path": f.path.trim()})),
                    };
                    match result {
                        Ok(result) => {
                            if result.get("started").is_none() && result.get("waiting").is_none() {
                                app.session.notify(crate::i18n::fmt("Repaired {name}", &[("name", &f.name)]), false);
                            }
                            close = true;
                        }
                        Err(error) => f.error = Some(error),
                    }
                }
            }
        });
    if !open || close {
        app.dialogs.open = None;
    } else {
        app.dialogs.repair = Some(f);
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    fn form() -> Form {
        Form {
            target: Target::Layer(1),
            owner: crate::dialogs::MapOwner::of(&rustgis_engine::Session::new(rustgis_engine::Project::default())),
            layer_instance: None,
            archive: None,
            name: "Cities".into(),
            saved: "old.gpkg".into(),
            read_error: None,
            path: "replacement.gpkg".into(),
            listed_for: String::new(),
            listing: None,
            tables: Vec::new(),
            table: "cities".into(),
            error: None,
        }
    }

    fn pending(f: &mut Form) -> crate::Slot<Result<serde_json::Value, String>> {
        let slot = crate::Slot::default();
        f.listing = Some((f.path.clone(), slot.clone()));
        slot
    }

    /// The form stays for its map when that map moves among the maps; another map, or a layer that
    /// is gone, closes it (#2959).
    #[test]
    fn the_form_follows_its_map_when_the_map_moves() {
        let mut app = RustGisApp::with_sample();
        let layer = app.session.map().layers[0].id;
        let instance = app.session.map().layers[0].instance_id();
        let first = app.session.map().name.clone();
        let mut f = form();
        f.target = Target::Layer(layer);
        f.layer_instance = Some(instance);
        f.owner = crate::dialogs::MapOwner::of(&app.session);
        assert!(!gone(&app, &f));
        app.run("map.new", json!({"name": "Second"})).unwrap();
        assert!(gone(&app, &f), "another map is in view");
        app.run("map.activate", json!({"name": first})).unwrap();
        app.run("map.move", json!({"name": first, "to": 1})).unwrap();
        assert_eq!(app.session.project.active_map, 1, "the map in view moved to the end");
        assert!(!gone(&app, &f), "the same map, moved");
        app.run("project.new", json!({})).unwrap();
        assert!(gone(&app, &f), "another project");
    }

    #[test]
    fn editing_only_invalidates_discovery_and_keeps_the_table_default() {
        let mut f = form();
        f.reset_listing();
        let old = pending(&mut f);
        f.tables = vec!["cities".into(), "roads".into()];
        f.path = "another.gpkg".into();
        f.reset_listing();
        assert!(f.listing.is_none(), "typing must not start another lookup");
        assert!(f.tables.is_empty(), "the old file's list must disappear immediately");
        assert_eq!(f.table, "cities");

        // An old worker finishing after a path edit (even an A -> B -> A edit) is discarded.
        f.path = "replacement.gpkg".into();
        f.reset_listing();
        *old.lock().unwrap() = Some(Ok(json!({"count": 2, "layers": ["stale", "other"]})));
        f.poll_listing();
        assert!(f.tables.is_empty());
        assert_eq!(f.table, "cities");
        assert!(f.can_repair());
    }

    #[test]
    fn discovery_keeps_an_available_default_and_requires_a_known_multi_table_selection() {
        let mut f = form();
        f.reset_listing();
        let slot = pending(&mut f);
        assert!(!f.can_repair(), "Repair is disabled while discovery is in flight");
        *slot.lock().unwrap() = Some(Ok(json!({"count": 2, "layers": ["cities", "roads"]})));
        f.poll_listing();
        assert_eq!(f.table, "cities");
        assert!(f.can_repair());

        let slot = pending(&mut f);
        *slot.lock().unwrap() = Some(Ok(json!({"count": 2, "layers": ["towns", "roads"]})));
        f.poll_listing();
        assert!(f.table.is_empty(), "only a discovered list can invalidate the saved table");
        assert!(!f.can_repair());
        f.table = "towns".into();
        assert!(f.can_repair());

        // A geodatabase that left tables out of its listing keeps a saved table it doesn't list,
        // as one past its limit is still read by name (#4585).
        f.table = "t600".into();
        let slot = pending(&mut f);
        *slot.lock().unwrap() = Some(Ok(json!({"count": 512, "layers": ["t000", "t001"], "leftOut": 89})));
        f.poll_listing();
        assert_eq!(f.table, "t600");
        assert!(f.can_repair());
    }

    #[test]
    fn stale_result_cannot_replace_a_new_paths_discovery() {
        let mut f = form();
        f.reset_listing();
        let old = pending(&mut f);
        f.path = "another.gpkg".into();
        f.reset_listing();
        let current = pending(&mut f);
        *old.lock().unwrap() = Some(Ok(json!({"count": 2, "layers": ["stale", "other"]})));
        f.poll_listing();
        assert!(!f.can_repair());
        assert!(f.tables.is_empty());
        *current.lock().unwrap() = Some(Ok(json!({"count": 2, "layers": ["cities", "current"]})));
        f.poll_listing();
        assert_eq!(f.tables, ["cities", "current"]);
        assert_eq!(f.table, "cities");
    }

    /// Undoing an Add Data and adding another layer reuses the numeric layer id; the open form
    /// must close rather than retarget the new layer (#4963).
    #[test]
    fn a_reused_layer_id_closes_the_form() {
        let dir = tempfile::tempdir().unwrap();
        let write_point = |name: &str, x: f64| {
            let path = dir.path().join(name);
            std::fs::write(
                &path,
                json!({
                    "type": "FeatureCollection",
                    "features": [{
                        "type": "Feature",
                        "properties": {},
                        "geometry": {"type": "Point", "coordinates": [x, 47.0]}
                    }]
                })
                .to_string(),
            )
            .unwrap();
            path
        };
        let first_path = write_point("first.geojson", 1.0);
        let second_path = write_point("second.geojson", 2.0);
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let first_id = app.run("layer.addData", json!({"path": first_path, "stream": true})).unwrap()["layer"].as_u64().unwrap() as u32;
        let first_instance = app.session.map().layer(first_id).unwrap().instance_id();

        app.run("ui.dialog", json!({"name": "repairSource", "layer": first_id})).unwrap();
        assert_eq!(app.dialogs.open, Some("repairSource"));

        app.run("edit.undo", serde_json::Value::Null).unwrap();
        let second_id = app.run("layer.addData", json!({"path": second_path, "stream": true})).unwrap()["layer"].as_u64().unwrap() as u32;
        let second_instance = app.session.map().layer(second_id).unwrap().instance_id();
        assert_eq!(second_id, first_id, "undo + add must reuse the numeric layer id");
        assert_ne!(second_instance, first_instance, "the new layer must have a distinct instance id");

        assert!(gone(&app, app.dialogs.repair.as_ref().unwrap()), "form must see the replaced layer as gone");
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ctx| show(&mut app, ctx));
        output.textures_delta.clear();
        assert_eq!(app.dialogs.open, None);
        assert!(app.dialogs.repair.is_none());
    }
}
