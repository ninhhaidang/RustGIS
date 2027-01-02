//! Project items: folder connections, map and layer files, styles, project templates, packages,
//! empty and template layers, tasks, and 3D export (Home › Add; Data › Layer Templates and Styles; Publish ›
//! Package, Save As and Output; Command Search for map/template imports).

use std::borrow::Cow;
use std::path::Path;

use rustgis_data::error::ErrorCode;
use rustgis_data::loss::Note;
use rustgis_data::raster::grads;
use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType};
use rustgis_map::color::RampKind;
use rustgis_map::palette::{RampFormat, read_ramps};
use rustgis_map::{Layer, Map, Ramp};
use serde_json::{Value, json};

use super::exports::Output;
use super::{b, f, field_param, need_feature_layer, need_layer, ps};
use crate::project::{StyleItem, Task, TaskStep};
use crate::{CmdResult, CommandSpec as C, Project, Session};

/// Largest item file read: a project's ([`crate::project::max_bytes`]), for every kind of item
/// (maps, layers, styles, tasks, packages), as each was bounded like a project before and an
/// item file may be a whole project (Import Maps reads `.rgis` files).
fn max_file() -> u64 {
    crate::project::max_bytes()
}

/// Save Layer File saves the active layer, or a group (#2870) with none active: only a map with
/// neither has nothing to save. Saving a layer without one active is refused by its own step.
fn need_layer_or_group(s: &Session) -> Option<&'static str> {
    if s.map().groups.is_empty() { need_layer(s) } else { None }
}

/// The most steps a task takes (`task.new`).
pub(crate) const MAX_TASK_STEPS: usize = 200;

/// What an item past [`max_file`] is told.
fn too_large() -> String {
    format!("the file is too large (maximum {})", crate::project::limit_said(max_file()))
}

pub fn commands() -> Vec<C> {
    vec![
        // Folder connections.
        C::new("project.addFolder", "Add Folder", "Home › Add › Add Data", |s, p| {
            let path = ps(p, "path").map(str::trim).filter(|p| !p.is_empty()).ok_or("path is required")?;
            if !cfg!(target_arch = "wasm32") && !Path::new(path).is_dir() {
                return Err(format!("{path} isn't a folder"));
            }
            if !s.project.folders.iter().any(|f| f == path) {
                s.project.folders.push(path.to_string());
            }
            Ok(json!({"folders": s.project.folders}))
        }).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
        .params(r#"{"path": folder}"#),
        C::new("project.removeFolder", "Remove Folder", "Browser", |s, p| {
            let path = ps(p, "path").ok_or("path is required")?;
            let before = s.project.folders.len();
            s.project.folders.retain(|f| f != path);
            if s.project.folders.len() == before { Err(format!("{path} isn't connected")) } else { Ok(Value::Null) }
        }).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
        .params(r#"{"path": folder}"#),
        C::new("project.connections", "Connections", "Browser", |s, _| {
            let folders: Vec<Value> = s.project.folders.iter().map(|f| json!({"path": f, "available": Path::new(f).is_dir()})).collect();
            Ok(json!({
                "folders": folders,
                "maps": s.project.maps.iter().map(|m| m.name.clone()).collect::<Vec<_>>(),
                "layouts": s.project.layouts.iter().map(|l| l.name.clone()).collect::<Vec<_>>(),
                "tables": s.project.tables.iter().map(|t| t.name.clone()).collect::<Vec<_>>(),
                "styles": s.project.styles.iter().map(|t| t.name.clone()).collect::<Vec<_>>(),
                "ramps": s.project.ramps.iter().map(|r| r.name().to_string()).collect::<Vec<_>>(),
                "tasks": s.project.tasks.iter().map(|t| t.name.clone()).collect::<Vec<_>>(),
            }))
        }).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
        .view(),
        // Map and layer files.
        C::new("map.save", "Save Map File", "Publish › Save As", |s, p| super::exports::write_here(s, p, "map.save"))
            .export("Save Map File", |s, p| item_work(s, "map", p)).inputs(map_save_inputs).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
        .view()
        .params(r#"{"path": "*.rgismap", "map"?: name}"#),
        C::new("map.import", "Import", "Command Search", import_maps).roles(&[crate::ParamRole { key: "text", role: crate::Role::Document(crate::Document::Map) }]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files)).params(r#"{"path": "*.rgismap|*.rgis|*.rgispkg" | "text": map file JSON | "data": base64 file}"#),
        C::new("layer.save", "Save Layer File", "Publish › Save As", |s, p| super::exports::write_here(s, p, "layer.save"))
            .export("Save Layer File", |s, p| item_work(s, "layer", p)).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
        .view()
        .when(need_layer_or_group)
        .params(r#"{"layer"?, "group"?: name|id (the group with its subgroups and their layers, in place of a layer), "path": "*.rgislyr"}"#),
        C::new("layer.addLayerFile", "Add Layer File", "Home › Add", |s, p| {
            let text = read_text(p)?;
            let reach = s.file_reach(p);
            // A file holding a group places it as Paste Layers does (#2870).
            if super::group_file::holds_group(&text) {
                return super::group_file::add_within(s, &text, reach, p);
            }
            if ["group", "to"].iter().any(|k| p.get(k).is_some_and(|v| !v.is_null())) {
                return Err("group and to place the layers of a layer file that holds a group; this one holds one layer".into());
            }
            super::layer::add_layer_text_within(s, &text, reach)
        }).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
        .params(r#"{"path"?: "*.rgislyr", "text"?: layer file JSON, "data"?: base64 file, "group"?: name|id (a file holding a group: into that group, at its top), "to"?: position (a file holding a group: 0 = top, the default)}"#),
        // Styles.
        C::new("style.new", "New Style", "Style › Styles", |s, p| {
            let id = s.layer_id(p)?;
            let l = s.map().layer(id).ok_or("no such layer")?;
            // A name given past the limit is refused, not cut (#1972). Without one, the
            // style takes the layer's name, the first of it when that's longer, and says so.
            let given = ps(p, "name").map(str::trim).filter(|n| !n.is_empty());
            if let Some(n) = given {
                let length = n.chars().count();
                if length > MAX_STYLE_NAME {
                    return Err(format!("name is {length} characters: a style's name takes at most {MAX_STYLE_NAME}"));
                }
            }
            let name = given.map(String::from).unwrap_or_else(|| l.name.clone());
            let (renderer, left_out) = super::layer::renderer_with_fills(l);
            let layer = l.name.clone();
            let item = StyleItem { name, geometry: l.geometry_type(), renderer, labels: l.labels.clone(), transparency: l.transparency, stroke_repairs: Default::default(), levels_unread: Default::default() };
            let (name, cut) = add_style(s, item);
            if cut {
                s.notify(format!("New Style: the style takes the first {MAX_STYLE_NAME} characters of the layer's name"), false);
            }
            if left_out > 0 {
                s.notify(format!("Style {name} from {layer}: {left_out} fill(s) No Fill hid couldn't be put back in it, as their classes have fills of their own now, are gone or their opacity wasn't kept; the style is saved without them"), false);
            }
            Ok(json!({"style": name}))
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .when(need_feature_layer)
        .params(r#"{"layer"?, "name"?: string}"#),
        C::new("style.add", "Add Style", "Style › Styles", |s, p| {
            let text = read_text(p)?;
            let items = crate::project::style_file_items(&text)?;
            // What the label settings of the styles added lose as they are read, as a project's
            // styles say (#4706); not of those left out or replaced.
            let added = added_file_styles(&items);
            for notice in crate::project::label_losses::style_file_notices(&text, &items, &added, "Add Style") {
                s.say_read(notice);
            }
            for notice in crate::project::picture_notices([], items.iter().map(|i| (i.name.as_str(), &i.renderer))) {
                s.notify_text(notice, false);
            }
            Ok(json!({"added": add_file_styles(s, "Add Style", items)}))
        }).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
        .params(r#"{"path"?: "*.rgisstyle", "text"?: style file JSON, "data"?: base64 file}"#),
        C::new("style.import", "Import Styles", "Style › Styles", import_styles).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files)).params(r#"{"path"?: "*.rgislyr|*.rgismap|*.rgis", "text"?: JSON, "data"?: base64 file}"#),
        C::new("style.apply", "Apply Style", "Style › Styles", |s, p| {
            let measured = super::design::install_measured_areas(s)?;
            let name = ps(p, "name").ok_or("name is required")?;
            let st = s.project.styles.iter().find(|t| t.name.eq_ignore_ascii_case(name)).cloned().ok_or_else(|| format!("no style '{name}'"))?;
            let id = s.layer_id(p)?;
            {
                let l = s.map().layer(id).ok_or("no such layer")?;
                if st.geometry != l.geometry_type() {
                    return Err(format!("{name} is a {} style; {} is a {} layer", st.geometry.label(), l.name, l.geometry_type().label()));
                }
                if measured.is_some()
                    && super::design::has_area_display_with(l, &st.renderer, &st.labels, &l.symbol_by)
                    && l.ambiguous_areas_measure().is_some()
                {
                    return Err(format!("{} changed while checking polygon areas; retry", l.name));
                }
            }
            let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
            l.renderer = st.renderer;
            // The style's fills are drawn, as with a new symbology (#1301).
            let no_fill_dropped = super::layer::end_no_fill_for_new_renderer(l);
            // Saved moves name features by id: the style's belong to the layer it was made from,
            // so this layer keeps its own, in the class of the same name (Default in Default).
            let put = put_labels(l, st.labels, false);
            l.transparency = st.transparency;
            let area_notice = super::design::display_area_message(l);
            super::layer::notify_no_fill_dropped(s, no_fill_dropped);
            if let Some(notice) = area_notice { s.notify(notice,false); }
            put.say(s, &format!("style {name}"), "the layer the style was made from");
            Ok(Value::Null)
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .when(need_feature_layer)
        .scoped_read(crate::ScopedRead::AmbiguousAreas)
        .read_ahead("Apply Style", true, |s, p, _| Ok(super::design::areas_ahead(s, "style.apply", p).into()))
        .params(r#"{"layer"?, "name": style}"#),
        C::new("style.remove", "Delete Style", "Browser", |s, p| {
            let name = ps(p, "name").ok_or("name is required")?;
            let before = s.project.styles.len();
            s.project.styles.retain(|t| !t.name.eq_ignore_ascii_case(name));
            if s.project.styles.len() == before { Err(format!("no style '{name}'")) } else { Ok(Value::Null) }
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .params(r#"{"name": style}"#),
        C::new("style.save", "Save Style Items", "Publish › Save As", |s, p| save_item(s, "style.save", "styles", p)).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
        .view()
        .params(r#"{"path": "*.rgisstyle"}"#),
        // Custom colour ramps.
        C::new("ramp.add", "Add Color Ramps", "Style › Styles", |s, p| {
            let text = read_text(p)?;
            // RustGIS's own files, QGIS styles, GDAL colour-relief text and GMT palettes.
            let format = match ps(p, "format") {
                Some(f) => Some(RampFormat::from_name(f).ok_or_else(|| format!("unknown colour ramp format '{f}'"))?),
                None => None,
            };
            let kind = match ps(p, "kind") {
                Some(k) => Some(
                    serde_json::from_value::<RampKind>(json!(k.trim().to_ascii_lowercase())).map_err(|_| format!("unknown ramp kind '{k}'"))?,
                ),
                None => None,
            };
            let file = ps(p, "path").or(ps(p, "file"));
            if format.unwrap_or_else(|| RampFormat::detect(file, &text)) == RampFormat::Json {
                crate::project::check_format(text.trim_start_matches('\u{feff}'), "colour ramp file")?;
            }
            let ramps = read_ramps(&text, file, format, ps(p, "name"), kind)?;
            if let Some(r) = ramps.iter().find(|r| Ramp::from_name(r.name()).is_some()) {
                return Err(format!("'{}' is the name of a built-in colour scheme; rename the ramp", r.name()));
            }
            let names: Vec<String> = ramps.iter().map(|r| r.name().to_string()).collect();
            let new = names.iter().filter(|n| !s.project.ramps.iter().any(|r| r.name().eq_ignore_ascii_case(n))).count();
            if s.project.ramps.len() + new > crate::project::MAX_ITEMS {
                return Err(format!("a project holds at most {} colour ramps; delete some first", crate::project::MAX_ITEMS));
            }
            for r in ramps {
                // A ramp with the same name is replaced.
                s.project.ramps.retain(|t| !t.name().eq_ignore_ascii_case(r.name()));
                s.project.ramps.push(r);
            }
            Ok(json!({"added": names}))
        }).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
        .params(
            r#"{"path"?: "*.rgisramp|*.xml|*.qml|*.txt|*.cpt", "text"?: file contents, "data"?: base64 file, "file"?: file name for "text" or "data", "format"?: "rgisramp"|"qgis"|"gdal"|"cpt", "name"?: name for a single ramp, "kind"?: "sequential"|"diverging"|"qualitative"}"#,
        ),
        C::new("ramp.remove", "Delete Color Ramp", "Browser", |s, p| {
            let name = ps(p, "name").ok_or("name is required")?;
            let before = s.project.ramps.len();
            s.project.ramps.retain(|r| !r.name().eq_ignore_ascii_case(name.trim()));
            if s.project.ramps.len() == before { Err(format!("no colour ramp '{name}'")) } else { Ok(Value::Null) }
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .params(r#"{"name": colour ramp}"#),
        C::new("ramp.save", "Save Color Ramps", "Publish › Save As", |s, p| save_item(s, "ramp.save", "ramps", p)).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
        .view()
        .params(r#"{"path": "*.rgisramp"}"#),
        // Project templates.
        C::new("project.saveTemplate", "Save Project Template", "Publish › Save As", |s, p| save_item(s, "project.saveTemplate", "template", p)).inputs(project_inputs).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
        .view()
        .params(r#"{"path": "*.rgistemplate", "name"?: template name}"#),
        C::new("project.newTemplate", "New Custom Template", "Publish › Save As", |s, p| save_item(s, "project.newTemplate", "template", p)).inputs(project_inputs).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
        .view()
        .params(r#"{"path": "*.rgistemplate", "name"?: template name}"#),
        C::new("project.fromTemplate", "Open Custom Template", "Command Search", |s, p| {
            let name = ps(p, "name").map(str::trim).filter(|n| !n.is_empty()).unwrap_or("Untitled");
            let name = super::within("name", "a project's name", name, 200)?;
            let text = read_text(p)?;
            super::connections::clear_active();
            // What it names is held within this as it is read, before anything it names is read.
            let reach = s.file_reach(p);
            let (mut proj, named) = match Project::from_import_json_within(&text, None, reach, super::project::defer_point_clouds(s)) {
                Ok(proj) => proj,
                Err(error) => {
                    super::connections::restore_active(s);
                    return Err(error.replace("RustGIS project", "RustGIS template").replace("this project ", "this template "));
                }
            };
            proj.name = name;
            super::project::reset_to(s, proj)?;
            named.say(s, "the template");
            s.path = None;
            super::connections::resolve_project(s);
            super::connections::note_waiting(s);
            Ok(Value::Null)
        }).roles(&[crate::ParamRole { key: "text", role: crate::Role::Document(crate::Document::Project) }]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Replaces).with(crate::policy::Effect::Files))
        .view()
        .params(r#"{"path"?: "*.rgistemplate", "text"?: template JSON, "data"?: base64 file, "name"?: new project name}"#),
        // Packages.
        C::new("project.package", "Package Project", "Publish › Package", |s, p| super::exports::write_here(s, p, "project.package"))
            .export("Package Project", |s, p| item_work(s, "projectPackage", p)).inputs(project_inputs).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
        .view()
        .params(r#"{"path": "*.rgispkg"}"#),
        C::new("map.package", "Package Map", "Publish › Package", |s, p| super::exports::write_here(s, p, "map.package"))
            .export("Package Map", |s, p| item_work(s, if b(p, "mobile").unwrap_or(false) { "mobilePackage" } else { "mapPackage" }, p)).inputs(map_package_inputs).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
        .view()
        .params(r#"{"path": "*.rgismpk", "mobile"?: bool (simplify geometry for phones and tablets, keeping hidden inputs to terrain, labels and masks), "tolerance"?: degrees}"#),
        C::new("gp.package", "Package Results", "Publish › Package", |s, p| super::exports::write_here(s, p, "gp.package"))
            .export("Package Results", |s, p| item_work(s, "gpPackage", p)).inputs(gp_package_inputs).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
        .view()
        .params(r#"{"path": "*.rgisgpk"}"#),
        // Empty feature layers.
        C::new("layer.new", "New Layer", "Data", layer_new).roles(&[]).effects(crate::policy::Effects::NONE)
            // An empty layer needs no input layer, even after a script removes the last one.
            .inputs(|_, _| Ok(super::Inputs::layers([])))
            .params(r#"{"geometry": "point"|"line"|"polygon", "name"?: string (default: Points, Lines or Polygons; a repeated name gets a suffix such as (2); at most 200 characters including the suffix), "crs"?: EPSG:…|ESRI:…|WKT|PROJ|ENGINEERING (default: the project's coordinate system; null or empty also uses it; when the project has none, WGS 84), "fields"?: [{"name": string, "type": "long"|"double"|"text"|"boolean"|"date"|"datetime"}] (none by default; no template fields; at most 4096). Project-only: path, layer, z, m, field length and precision aren't supported"#),
        // Layer templates.
        C::new("layer.template", "Layer Template", "Data › Layer Templates", layer_template).roles(&[]).effects(crate::policy::Effects::NONE)
            .params(r#"{"template": "points"|"lines"|"polygons"|"places"|"routes"|"areas"|"observations"|"annotationPoints"|"annotationPolygons", "name"?: string}"#),
        // Tasks.
        C::new("task.new", "New Task", "Analyze › Tasks", |s, p| {
            let name = ps(p, "name").map(str::trim).filter(|n| !n.is_empty()).unwrap_or("Task");
            let name = super::within("name", "a task's name", name, 200)?;
            let description = super::within("description", "a task's description", ps(p, "description").unwrap_or(""), 2000)?;
            // The successful runs in the history left out for a tool that isn't available.
            let mut unavailable = 0;
            let steps: Vec<TaskStep> = match p.get("steps") {
                Some(v) => {
                    let steps: Vec<TaskStep> = serde_json::from_value(v.clone()).map_err(|e| format!("steps: {e}"))?;
                    super::at_most("steps", "a task", &steps, MAX_TASK_STEPS)?;
                    steps
                }
                // A task can replay the geoprocessing history, one step per successful run.
                None if b(p, "fromHistory").unwrap_or(false) => {
                    let mut steps = Vec::new();
                    for r in s.project.gp_history.iter().filter(|r| r.ok) {
                        match super::gp::tool_id(&r.tool) {
                            Some(tool) => steps.push(TaskStep { title: r.tool.clone(), instructions: r.messages.first().cloned().unwrap_or_default(), command: "gp.run".into(), params: json!({"tool": tool, "params": r.params}) }),
                            None => unavailable += 1,
                        }
                    }
                    steps
                }
                None => Vec::new(),
            };
            for st in &steps {
                if s.registry.get(&st.command).is_none() {
                    return Err(ErrorCode::UnknownCommand.message(format!(
                        "step '{}' runs an unknown command '{}'{}",
                        st.title,
                        crate::project_log::log_identifier(&st.command),
                        s.command_suggestions(&st.command)
                    )));
                }
            }
            // A task from the history leaves out the runs it can't replay, and keeps its first
            // runs when there are more than a task takes; each is said, with its count.
            if unavailable > 0 {
                let said = if unavailable == 1 {
                    "1 successful run in the history uses a tool that isn't available, so it's left out".to_string()
                } else {
                    format!("{unavailable} successful runs in the history use a tool that isn't available, so they're left out")
                };
                s.notify(format!("{name}: {said}"), false);
            }
            let mut steps = steps;
            if steps.len() > MAX_TASK_STEPS {
                s.notify(format!("{name}: the task takes the first {MAX_TASK_STEPS} of the {} successful runs it can replay from the history", steps.len()), false);
                steps.truncate(MAX_TASK_STEPS);
            }
            let mut name = name;
            let base = name.clone();
            let mut i = 1;
            while s.project.tasks.iter().any(|t| t.name.eq_ignore_ascii_case(&name)) {
                i += 1;
                // The suffix that tells it apart fits within the name's 200 characters: the name
                // given gives way to it, and that is said.
                let suffix = format!(" {i}");
                name = base.chars().take(200 - suffix.chars().count()).chain(suffix.chars()).collect();
            }
            let kept = name.chars().count() - if i > 1 { format!(" {i}").chars().count() } else { 0 };
            if kept < base.chars().count() {
                // `task.import` adds its task through this command, and is named as itself.
                let title = if b(p, "imported").unwrap_or(false) { "Import Task" } else { "New Task" };
                s.notify(format!("{title}: a task has that name already, so the name given is cut to {kept} characters to fit \" {i}\""), false);
            }
            s.project.tasks.push(Task { name: name.clone(), description, steps });
            Ok(json!({"task": name}))
        }).roles(&[crate::ParamRole { key: "steps", role: crate::Role::TaskSteps }]).effects(crate::policy::Effects::NONE)
        .params(r#"{"name"?: string, "description"?: string, "steps"?: [{"title", "instructions"?, "command": id, "params"?: {}}], "fromHistory"?: bool (one step per geoprocessing run), "imported"?: bool (from a file: its steps may not touch files)}"#),
        C::new("task.addStep", "Add Task Step", "Tasks", |s, p| {
            let step: TaskStep = serde_json::from_value(p.clone()).map_err(|e| format!("a step needs a title and a command: {e}"))?;
            if !can_be_step(s, &step.command) {
                return Err(format!("'{}' can't be a task step", step.command));
            }
            let t = task_mut(s, p)?;
            if t.steps.len() >= MAX_TASK_STEPS {
                return Err(format!("a task has at most {MAX_TASK_STEPS} steps"));
            }
            t.steps.push(step);
            Ok(json!({"steps": t.steps.len()}))
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .params(r#"{"task"?: name, "title": string, "instructions"?: string, "command": id, "params"?: {}}"#),
        // Editing a step's words, its place or the step itself. Its command and parameters stay
        // as they were, so a task from a file stays as untrusted as it came.
        C::new("task.editStep", "Edit Task Step", "Tasks", |s, p| {
            let (title, instructions) = (ps(p, "title"), ps(p, "instructions"));
            if title.is_some_and(|t| t.trim().is_empty()) {
                return Err("a step needs a title".into());
            }
            let title = title.map(|t| super::within("title", "a step's title", t.trim(), 200)).transpose()?;
            let instructions = instructions.map(|t| super::within("instructions", "a step's instructions", t, 4000)).transpose()?;
            if title.is_none() && instructions.is_none() {
                return Err("title or instructions is required".into());
            }
            let step = step_index(p)?;
            let t = task_mut(s, p)?;
            let n = t.steps.len();
            let st = t.steps.get_mut(step).ok_or_else(|| format!("{} has {n} steps", t.name))?;
            let title = title.unwrap_or_else(|| st.title.clone());
            let instructions = instructions.unwrap_or_else(|| st.instructions.clone());
            // Changing nothing would still leave an undo step.
            if title == st.title && instructions == st.instructions {
                return Err(format!("step {step} already reads so"));
            }
            st.title = title;
            st.instructions = instructions;
            Ok(json!({"step": step}))
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .params(r#"{"task"?: name, "step": number (from 0), "title"?: string, "instructions"?: string}"#),
        C::new("task.moveStep", "Move Task Step", "Tasks", |s, p| {
            let to = match p.get("to") {
                None | Some(Value::Null) => return Err("to is required".into()),
                Some(v) => v.as_u64().and_then(|i| usize::try_from(i).ok()).ok_or_else(|| format!("to must be a whole number from 0, not {v}"))?,
            };
            let step = step_index(p)?;
            let t = task_mut(s, p)?;
            if step >= t.steps.len() || to >= t.steps.len() {
                return Err(format!("{} has {} steps", t.name, t.steps.len()));
            }
            if step == to {
                return Err(format!("step {step} is already there"));
            }
            let st = t.steps.remove(step);
            t.steps.insert(to, st);
            Ok(json!({"step": to}))
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .params(r#"{"task"?: name, "step": number (from 0), "to": number (from 0)}"#),
        C::new("task.removeStep", "Delete Task Step", "Tasks", |s, p| {
            let step = step_index(p)?;
            let t = task_mut(s, p)?;
            if step >= t.steps.len() {
                return Err(format!("{} has {} steps", t.name, t.steps.len()));
            }
            t.steps.remove(step);
            Ok(json!({"steps": t.steps.len()}))
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .params(r#"{"task"?: name, "step": number (from 0)}"#),
        C::new("task.run", "Run Task", "Tasks", run_task)
            .roles(&[])
            .effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Automation))
            .read_ahead("Run Task", false, prepare_task)
            .params(r#"{"task"?: name, "step"?: number (one step; all when omitted)}"#),
        C::new("task.remove", "Delete Task", "Tasks", |s, p| {
            let name = ps(p, "task").ok_or("task is required")?;
            let before = s.project.tasks.len();
            s.project.tasks.retain(|t| !t.name.eq_ignore_ascii_case(name));
            // A later task by this name isn't the user's just because of its name.
            s.trusted_tasks.remove(&name.to_ascii_lowercase());
            if s.project.tasks.len() == before { Err(format!("no task '{name}'")) } else { Ok(Value::Null) }
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .params(r#"{"task": name}"#),
        C::new("task.save", "Save Task Item", "Publish › Save As", |s, p| save_item(s, "task.save", "task", p)).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
        .view()
        .params(r#"{"task"?: name, "path": "*.rgistask"}"#),
        C::new("task.import", "Import Task", "Analyze › Tasks", |s, p| {
            let text = read_text(p)?;
            // A newer format, or a capability this release doesn't know, is refused by name rather
            // than read without what it adds (#2818); before the steps are read, so a newer file is
            // told to update RustGIS. A file without a header is a legacy task.
            crate::project::check_format(&text, "task")?;
            let t: Task = serde_json::from_str(&text).map_err(|e| format!("not a RustGIS task: {e}"))?;
            // A task from a file is someone else's: it may not read or write files, or run scripts.
            if let Some((i, st)) = t.steps.iter().enumerate().find(|(_, st)| touches_files(s, &st.command, &st.params)) {
                return Err(ErrorCode::OperationNotPermitted.message(format!("step {} ({}) reads or writes files, uses the network or runs other software or reserved actions, which imported tasks can't do", i + 1, st.command)));
            }
            let steps = serde_json::to_value(&t.steps).map_err(|e| e.to_string())?;
            s.run("task.new", &json!({"name": t.name, "description": t.description, "steps": steps, "imported": true}))
        }).roles(&[crate::ParamRole { key: "text", role: crate::Role::Document(crate::Document::Task) }]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
        .params(r#"{"path"?: "*.rgistask", "text"?: task JSON, "data"?: base64 file}"#),
        // 3D export.
        C::new("share.export3d", "Export To 3D File", "Publish › Output", |s, p| super::exports::write_here(s, p, "share.export3d"))
            .export("Export To 3D File", export_3d_work).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
            .view()
            .when(need_feature_layer)
            .params(r#"{"layer"?, "path": "*.obj|*.stl" (STL is triangles only: no lines; metres, no CRS), "format"?: "obj"|"stl" (default as the path ends), "heightField"?: field (extrusion height in metres), "height"?: metres, "zScale"?: number}"#),
    ]
}

/// A task's file: the task, with `requires` listing what its steps need when they need anything
/// (as a model's file does). A RustGIS that checks `requires` (#2867 on) refuses what it would run
/// without; one that doesn't ignores the key, as it does for any task file today (#2818).
fn task_json(t: &Task, out: Output<'_>) -> Result<Vec<u8>, String> {
    // A struct, not a `serde_json::Value`, which would sort the task's keys.
    #[derive(serde::Serialize)]
    struct TaskFile<'a> {
        #[serde(flatten)]
        task: &'a Task,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        requires: Vec<&'static str>,
    }
    let requires = crate::project::task_capabilities(&t.steps);
    out.json(&TaskFile { task: t, requires })
}

/// Whether command `id` can be added as a task's step (`task.addStep`): a built-in command, and
/// not a task's own (a step doesn't run a task).
pub fn can_be_step(s: &Session, id: &str) -> bool {
    s.registry.get(id).is_some() && !id.starts_with("task.")
}

/// The JSON of an item from `text`, or the file at `path`.
pub(crate) fn read_text(p: &Value) -> Result<String, String> {
    if let Some(text) = inline_text(p)? {
        return Ok(text.into_owned());
    }
    match (ps(p, "text"), ps(p, "path")) {
        (Some(t), _) if t.len() as u64 <= max_file() => Ok(t.to_string()),
        (Some(_), _) => Err(too_large()),
        (None, Some(path)) => {
            let bytes = crate::project::read_file(Path::new(path), max_file())?;
            // Packages are zip archives holding the project.
            if bytes.starts_with(b"PK") {
                return package_text(&bytes);
            }
            String::from_utf8(bytes).map_err(|_| format!("{path} isn't a RustGIS file"))
        }
        (None, None) => Err("path or text is required".into()),
    }
}

/// The project JSON inside a package.
pub fn package_text(bytes: &[u8]) -> Result<String, String> {
    package_text_within(bytes, rustgis_data::zip::MAX_TOTAL)
}

/// [`package_text`] inflating at most `budget` bytes (and never more than [`rustgis_data::zip::MAX_TOTAL`]).
pub fn package_text_within(bytes: &[u8], budget: usize) -> Result<String, String> {
    package_text_within_counted(bytes, budget).map(|(text, _)| text).map_err(InlineTextError::into_message)
}

/// Failure kind for [`inline_text_within_counted`], distinguishing malformed payloads from
/// walk-budget cutoffs without matching on error text.
pub(crate) enum InlineTextError {
    Invalid(String),
    Budget(String),
}

impl InlineTextError {
    fn into_message(self) -> String {
        match self {
            Self::Invalid(msg) | Self::Budget(msg) => msg,
        }
    }
}

/// [`package_text_within`] returning both the first matching member's text and the total bytes
/// inflated across all matching members in the package.
pub(crate) fn package_text_within_counted(bytes: &[u8], budget: usize) -> Result<(String, u64), InlineTextError> {
    let entries = rustgis_data::zip::read_matching_within_kind(
        bytes,
        |n| crate::project::is_project_file(n) || n.ends_with(".rgismap"),
        budget.min(rustgis_data::zip::MAX_TOTAL),
    )
    .map_err(|e| match e {
        rustgis_data::zip::ReadWithinError::Budget(m) => InlineTextError::Budget(m),
        rustgis_data::zip::ReadWithinError::Other(m) => InlineTextError::Invalid(m),
    })?;
    let total_inflated = entries.iter().map(|(_, d)| d.len() as u64).fold(0u64, u64::saturating_add);
    let (_, data) = entries
        .into_iter()
        .find(|(n, _)| crate::project::is_project_file(n) || n.ends_with(".rgismap"))
        .ok_or_else(|| InlineTextError::Invalid("the package holds no project or map".into()))?;
    let text = String::from_utf8(data).map_err(|_| InlineTextError::Invalid("the package's project is damaged".into()))?;
    Ok((text, total_inflated))
}

/// Most raster bytes embedded in one map, layer or package file, all rasters together. They're
/// base64'd into JSON (a third larger), which must stay within what packages can be read back
/// with (`zip::MAX_TOTAL`).
pub(crate) const MAX_EMBED: u64 = rustgis_data::zip::MAX_TOTAL as u64 / 2;

/// A raster layer with its file embedded (so the copy stands alone), within what's left of
/// `budget`. A file that doesn't fit stays linked by its path, as does one the open guard the
/// layer kept refuses (#4005). So does a GrADS descriptor, which alone wouldn't open: it names a
/// data file beside it (#6434).
pub(crate) fn embed_layer(mut l: Layer, budget: &mut u64) -> Layer {
    if let Some(rl) = &mut l.raster
        && rl.embedded.is_none()
        && let Some(path) = rl.path.clone()
        && !grads::is_descriptor_name(&path)
        && let Ok(bytes) = rl.open_guard.with(|| crate::project::read_file(Path::new(&path), *budget))
    {
        *budget -= bytes.len() as u64;
        rl.file_name = Path::new(&path).file_name().map(|n| n.to_string_lossy().to_string());
        rl.embedded = Some(std::sync::Arc::new(bytes));
        rl.path = None;
    }
    l
}

fn embedded_map(m: &Map, budget: &mut u64) -> Map {
    let mut m = m.clone();
    m.layers = m.layers.into_iter().map(|l| embed_layer(l, budget)).collect();
    m
}

/// What a map or layer file says of the GrADS layers among `layers`, once embedded, which
/// [`embed_layer`] leaves linked; `None` when there are none.
fn grads_linked<'a>(what: &str, holder: &str, layers: impl Iterator<Item = &'a Layer>) -> Option<String> {
    let names: Vec<&str> = layers.filter(|l| l.linked_file().is_some_and(grads::is_descriptor_name)).map(|l| l.name.as_str()).collect();
    linked_said(what, holder, &names, &[])
}

/// Most names a package's notice of what it left linked lists; the rest are counted.
const MAX_LINKED_NAMED: usize = 5;

/// What a package leaves outside it (#2350): the layers of `maps`, once embedded, that are still
/// read from a local file (a streamed layer, a raster past the budget or whose file is gone) and
/// their local tile archives. The package holds only their paths, so on another computer it
/// opens without them. `None` when everything is inside. A note for the caller to say once the
/// package is delivered: the desktop app builds it before its Save dialog, the browser before its
/// download.
fn left_linked<'a>(what: &str, maps: impl IntoIterator<Item = &'a Map>) -> Option<String> {
    let (mut names, mut edited) = (Vec::new(), Vec::new());
    for m in maps {
        names.extend(m.layers.iter().filter(|l| l.linked_file().is_some()).map(|l| l.name.as_str()));
        names.extend(m.tiles.iter().filter(|t| t.local_file().is_some()).map(|t| t.name.as_str()));
        edited.extend(m.layers.iter().filter(|l| l.edits_saved_outside()).map(|l| l.name.as_str()));
    }
    linked_said(what, "the package", &names, &edited)
}

/// `names`, at most [`MAX_LINKED_NAMED`] of them listed and the rest counted.
pub(super) fn listed(names: &[&str]) -> String {
    let mut listed = names[..names.len().min(MAX_LINKED_NAMED)].join(", ");
    if names.len() > MAX_LINKED_NAMED {
        listed.push_str(&format!(" and {} more", names.len() - MAX_LINKED_NAMED));
    }
    listed
}

/// Says the joins of `layers` whose table or layer the file doesn't hold, as `saved` tells
/// (#4161): the file keeps such a join, not its values.
pub(super) fn unsaved_joins<'a>(
    layers: impl Iterator<Item = &'a rustgis_map::Layer>,
    saved: impl Fn(&rustgis_map::Layer, &rustgis_map::join::Join) -> bool,
) -> Option<rustgis_data::loss::Note> {
    said_unsaved(&unsaved(layers, saved))
}

/// The joins of `layers` that `saved` says the file doesn't hold, as `layer (source)`.
fn unsaved<'a>(
    layers: impl Iterator<Item = &'a rustgis_map::Layer>,
    saved: impl Fn(&rustgis_map::Layer, &rustgis_map::join::Join) -> bool,
) -> Vec<String> {
    layers.flat_map(|l| l.joins.iter().filter(|j| !saved(l, j)).map(move |j| format!("{} ({})", l.name, j.from))).collect()
}

/// One notice for the joins `lost`, with how many.
fn said_unsaved(lost: &[String]) -> Option<rustgis_data::loss::Note> {
    let names: Vec<&str> = lost.iter().map(String::as_str).collect();
    let said =
        || format!("{} join(s) saved without their values, as what they read isn't saved with them: {}", names.len(), listed(&names));
    (!names.is_empty()).then(|| rustgis_data::loss::Note::loss(rustgis_data::loss::LossCode::DroppedJoin, said()))
}

/// What [`left_linked`] says of the layers `names` left linked to files outside `holder` (the
/// package, or a layer file holding a group, #2870), and of those `edited` that hold their
/// features but save their edits to a GeoPackage outside it ([`rustgis_map::Layer::edits_saved_outside`]);
/// `None` when there are none.
pub(crate) fn linked_said(what: &str, holder: &str, names: &[&str], edited: &[&str]) -> Option<String> {
    let linked = (!names.is_empty()).then(|| {
        format!(
            "{} layer(s) stay linked to files outside {holder}, so it opens without them on another computer: {}",
            names.len(),
            listed(names)
        )
    });
    let saved = (!edited.is_empty()).then(|| {
        format!(
            "{} layer(s) edited from a GeoPackage keep their features but save their edits to a file outside {holder}, so Save Edits needs that file on another computer: {}",
            edited.len(),
            listed(edited)
        )
    });
    match (linked, saved) {
        (None, None) => None,
        (Some(one), None) | (None, Some(one)) => Some(format!("{what}: {one}")),
        (Some(linked), Some(saved)) => Some(format!("{what}: {linked}; {saved}")),
    }
}

/// The most maps one `map.import` adds.
const MAX_IMPORTED_MAPS: usize = 100;

/// Adds maps from a map file, project or package.
fn import_maps(s: &mut Session, p: &Value) -> CmdResult {
    let text = read_text(p)?;
    let names_columns = crate::project::requires(&text, "map file, project or package", crate::project::PARQUET_GEOMETRY_COLUMN)?;
    let dir = ps(p, "path").and_then(|path| std::path::absolute(path).ok()).and_then(|p| p.parent().map(Path::to_path_buf));
    super::connections::clear_active();
    // What they name is held within this before anything they name is read: a map file's before
    // its maps are added, a project's as it is read.
    let reach = s.file_reach(p);
    // In a window, their saved database layers open off the frame once they are in, as a
    // project's do (`connections::resolve_project`).
    let defer_databases = super::project::defer_point_clouds(s);
    let map = crate::project::parsed::<Map>(&text, "map file").inspect_err(|_| super::connections::restore_active(s))?;
    let mut converted = crate::project::Tally::default();
    let (maps, named): (Vec<Map>, _) = match map {
        Ok(mut m) => {
            if crate::project::ensure_map_imports_complete(&m).is_err() {
                super::connections::restore_active(s);
                return Err("a map file cannot contain runtime GeoLibre download reservations".into());
            }
            if !names_columns {
                crate::project::clear_legacy_parquet_tables(&mut m.layers);
            }
            if let Some(d) = dir.as_deref().and_then(Path::to_str) {
                crate::project::resolve_file_paths(d, m.file_paths_mut());
            }
            // Bound and normalize themes and all tile names before turning plain COG tile layers
            // into raster layers, matching project loading so trimmed tile names still match and
            // ambiguity across COG and non-COG tiles is preserved.
            let mut theme_repairs = m.repair_themes();
            // While its ids are the file's own, before tile layers become layers below (#6383).
            super::join::bind_saved_layers(&mut m);
            let mut tile_names_cut = 0usize;
            for t in &mut m.tiles {
                let trimmed = t.name.trim();
                tile_names_cut += usize::from(trimmed.chars().nth(120).is_some());
                t.name = trimmed.chars().take(120).collect();
            }
            if tile_names_cut > 0 {
                let text = crate::notice_text::NoticeText::format(
                    "{n} tile layer name(s) cut to 120 characters while importing the map (in {map})",
                    [("n", tile_names_cut.to_string().into()), ("map", m.name.clone().into())],
                );
                s.notify_loss(rustgis_data::loss::LossCode::ChangedTruncated, text);
            }
            // The settings that didn't read of the tile layers about to become raster layers, said with
            // those of the ones that stay tile layers.
            for t in m.tiles.iter().filter(|t| super::tiles::cog_tile_is_raster(t)) {
                converted.add(usize::try_from(t.unread).unwrap_or(usize::MAX), &t.name);
            }
            // An older map file's plain COG tile layers open as raster layers read in place, as a
            // project's do (a project imported had them opened as it was read).
            theme_repairs.entries_removed += super::tiles::cog_tiles_to_rasters(&mut m, |text| s.notify(text, false));
            for notice in crate::project::theme_repair_notices(&s.project.name, &m.name, "while importing the map", theme_repairs) {
                s.say_read(notice);
            }
            for notice in crate::project::label_losses::map_notices(&text, &m, true, false) {
                s.say_read(notice);
            }
            for (code, text) in crate::project::label_losses::effect_notices(m.layers.iter()) {
                s.notify_loss(code, text);
            }
            if let Some((code, text)) = crate::project::label_losses::unmasked_tones(std::iter::once(&m)) {
                s.notify_loss(code, text);
            }
            if let Some(text) = crate::project::shared_files_lost(std::iter::once(&mut m)) {
                s.notify_loss(rustgis_data::loss::LossCode::DroppedReference, text);
            }
            for notice in crate::project::picture_notices(&m.layers, []) {
                s.notify_text(notice, false);
            }
            for (code, text) in crate::style_read_notices(&m.layers, []) {
                s.notify_loss(code, text);
            }
            if let Some((code, text)) = crate::vertical_unread_notice(m.layers.iter().map(|l| (l.name.as_str(), &l.dataset))) {
                s.notify_loss(code, text);
            }
            if let Some((code, text)) = crate::attention::exclusions::read_notices(m.layers.iter()) {
                s.notify_loss(code, text);
            }
            m.layers.iter_mut().for_each(rustgis_map::Layer::clear_read_counts);
            let named = crate::received::hold(m.addresses_mut(), reach);
            (vec![m], named)
        }
        Err(_) => match Project::from_import_maps_json_within(&text, dir.as_deref(), MAX_IMPORTED_MAPS, reach, defer_databases) {
            Ok((mut project, named)) => {
                // Only its first maps are imported: the levels read elsewhere in it go unsaid.
                project.styles.iter_mut().for_each(crate::project::StyleItem::clear_read_counts);
                let left = project.maps.iter_mut().skip(MAX_IMPORTED_MAPS).chain(project.offline_areas.iter_mut().map(|a| &mut a.data));
                left.flat_map(|m| m.layers.iter_mut()).for_each(rustgis_map::Layer::clear_read_counts);
                let parts = [crate::project::ReadPart::Labels, crate::project::ReadPart::Diagrams, crate::project::ReadPart::Maps];
                for notice in project.take_read_notices(&parts) {
                    s.say_read(notice);
                }
                // Hidden diagrams of the maps imported only.
                let imported = project.maps.iter().take(MAX_IMPORTED_MAPS).flat_map(|m| &m.layers);
                for (_, notice) in crate::project::label_losses::hidden(imported) {
                    s.notify(notice, false);
                }
                (project.maps, named)
            }
            Err(error) => {
                super::connections::restore_active(s);
                return Err(not_a(error, "map file, project or package"));
            }
        },
    };
    named.say(s, "the map file");
    let mut names = Vec::new();
    let first_map = s.project.maps.len();
    let mut detached_offline = 0;
    let mut renamed_offline = 0;
    for mut m in maps.into_iter().take(MAX_IMPORTED_MAPS) {
        // A map imported without its home area becomes an independent copy.
        detached_offline += usize::from(m.offline_area_id.take().is_some());
        // Nor may its title make it one: an older project matches its offline copy by the name
        // "<area> (offline)", and syncing an unrelated map would delete what it lacks.
        let suffix = super::field::OFFLINE;
        if m.name.len() > suffix.len()
            && m.name.is_char_boundary(m.name.len() - suffix.len())
            && m.name[m.name.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
        {
            m.name = format!("{} (imported)", &m.name[..m.name.len() - suffix.len()]);
            renamed_offline += 1;
        }
        // A binding in a file is no authority to use a login here.
        crate::s3_connections::clear_bindings(m.addresses_mut());
        crate::project::clear_login_bindings(m.addresses_mut());
        let base = m.name.clone();
        let mut i = 1;
        while s.project.maps.iter().any(|o| o.name.eq_ignore_ascii_case(&m.name)) {
            i += 1;
            m.name = format!("{base} ({i})");
        }
        names.push(m.name.clone());
        m.renew_instance_id();
        s.project.maps.push(m);
    }
    if detached_offline > 0 {
        s.notify(
            format!("{detached_offline} imported map(s) were detached from their offline areas, which aren't imported with maps"),
            false,
        );
    }
    if renamed_offline > 0 {
        s.notify(
            format!("{renamed_offline} imported map(s) titled as offline copies were renamed \"… (imported)\", so they aren't taken for this project's offline maps"),
            false,
        );
    }
    if let Some(message) = super::design::display_area_messages(s.project.maps.iter().skip(first_map).flat_map(|map| map.layers.iter())) {
        s.notify(message, false);
    }
    // Repair what was read (rasters reopen, cameras clamp); the sources that read S3 wait for
    // the saved connection that is to read them.
    let when = if s.project.maps.len().saturating_sub(first_map) == 1 { "while importing the map" } else { "while importing the maps" };
    s.project.converted_tile_settings = converted;
    for notice in s.project.normalize_after(when, defer_databases) {
        s.say_read(notice);
    }
    // Both a single map file and a project's maps pass here. Leave the maps already open alone.
    let added = s.project.maps.iter().skip(first_map).flat_map(|m| &m.tiles);
    for notice in added.filter_map(super::tiles::ignored_tms).collect::<Vec<_>>() {
        s.notify(notice, false);
    }
    #[cfg(not(target_arch = "wasm32"))]
    if defer_databases && s.project.maps.iter().flat_map(|m| &m.layers).any(super::project::database_needs_open) {
        // The command's own authority: nothing is replaced. With none, a still that never
        // stops, as no authority restricts nothing.
        s.deferred_databases = Some(rustgis_data::source::remote::current_still().unwrap_or_else(|| std::sync::Arc::new(|| true)));
    }
    super::connections::restore_active(s);
    super::connections::resolve_project(s);
    crate::s3_connections::resolve_project_s3(s);
    s.wait_in_place_reads()?;
    super::project::settle_saved_conversions(s);
    // What the imported maps' block diagrams can't draw their walls, top band or water bed
    // from, as when a project opens.
    super::project::say_block_layers(s, first_map..s.project.maps.len());
    super::project::clamp_opened_terrain_exaggeration(s, first_map..s.project.maps.len());
    super::raster::say_relief_out_of_range(s, first_map..s.project.maps.len(), |_| true);
    super::connections::note_waiting(s);
    if let Some(n) = names.last()
        && let Some(i) = s.project.maps.iter().position(|m| &m.name == n)
    {
        s.project.active_map = i;
        s.active_layer = s.map().layers.first().map(|l| l.id);
    }
    Ok(json!({"maps": names}))
}

/// A project read's refusal for an import that also takes `kinds`: text that is none of them is
/// said to be none of them, not only a failed project. Other refusals (such as "Update RustGIS")
/// are kept as they are.
fn not_a(error: String, kinds: &str) -> String {
    match error.strip_prefix("not a RustGIS project: ") {
        Some(why) => format!("not a RustGIS {kinds}: {why}"),
        None => error,
    }
}

/// The most characters a style's name takes.
const MAX_STYLE_NAME: usize = 200;
/// The most styles one file adds.
const MAX_FILE_STYLES: usize = 1000;

/// A style's name as it is kept, and whether it was cut to fit.
fn kept_style_name(name: &str) -> (String, bool) {
    let name = name.trim();
    let cut = name.chars().nth(MAX_STYLE_NAME).is_some();
    let kept: String = name.chars().take(MAX_STYLE_NAME).collect();
    if kept.is_empty() { ("Style".into(), cut) } else { (kept, cut) }
}

/// Which of a file's styles [`add_file_styles`] adds: the first [`MAX_FILE_STYLES`], less those a
/// later one of the same name replaces.
fn added_file_styles(items: &[StyleItem]) -> Vec<bool> {
    let mut seen = std::collections::HashSet::new();
    let mut added = vec![false; items.len()];
    for (i, item) in items.iter().enumerate().take(MAX_FILE_STYLES).rev() {
        if seen.insert(kept_style_name(&item.name).0.to_ascii_lowercase())
            && let Some(a) = added.get_mut(i)
        {
            *a = true;
        }
    }
    added
}

/// Keeps a style, in place of any of its name: its name as kept, and whether it was cut to fit.
fn add_style(s: &mut Session, mut item: StyleItem) -> (String, bool) {
    let (name, cut) = kept_style_name(&item.name);
    item.name = name;
    let kept = item.name.clone();
    s.project.styles.retain(|t| !t.name.eq_ignore_ascii_case(&item.name));
    s.project.styles.push(item);
    (kept, cut)
}

/// A file's styles, as many as one file adds. A file isn't refused for what it holds: what it
/// loses is said, one notice a kind with its count (#1972). The number of styles the
/// project gains or has replaced, one a name.
fn add_file_styles(s: &mut Session, what: &str, items: Vec<StyleItem>) -> usize {
    let total = items.len();
    let mut names = std::collections::HashSet::new();
    let (mut cut, mut replaced) = (0usize, 0usize);
    for item in items.into_iter().take(MAX_FILE_STYLES) {
        let (name, was_cut) = add_style(s, item);
        cut += usize::from(was_cut);
        // A later style of the same name takes the place of an earlier one from the file.
        replaced += usize::from(!names.insert(name.to_ascii_lowercase()));
    }
    if total > MAX_FILE_STYLES {
        s.notify(format!("{what}: the first {MAX_FILE_STYLES} of the file's {total} styles are added"), false);
    }
    if cut > 0 {
        s.notify(format!("{what}: {cut} style name(s) cut to {MAX_STYLE_NAME} characters"), false);
    }
    if replaced > 0 {
        s.notify(format!("{what}: {replaced} style(s) replaced by a later one of the same name in the file"), false);
    }
    // The levels read otherwise of the styles added, not of those left out or replaced; said once.
    let added = |t: &StyleItem| names.contains(&t.name.to_ascii_lowercase());
    for (code, text) in crate::style_read_notices([], s.project.styles.iter().filter(|t| added(t))) {
        s.notify_loss(code, text);
    }
    s.project.styles.iter_mut().filter(|t| added(t)).for_each(crate::project::StyleItem::clear_read_counts);
    names.len()
}

/// Styles from every feature layer of a layer file, map file or project.
fn import_styles(s: &mut Session, p: &Value) -> CmdResult {
    let text = read_text(p)?;
    crate::project::check_format(&text, "layer file, map file or project")?;
    let layers: Vec<Layer> = if super::group_file::holds_group(&text) {
        super::group_file::layers_for_styles(s, &text)?
    } else if let Ok(l) = crate::project::parsed::<Layer>(&text, "layer file")? {
        for notice in crate::project::label_losses::layer_notices(&text, &l, false, true) {
            s.say_read(notice);
        }
        for notice in crate::project::picture_notices([&l], []) {
            s.notify_text(notice, false);
        }
        vec![l]
    } else if let Ok(m) = crate::project::parsed::<Map>(&text, "map file")? {
        for notice in crate::project::label_losses::map_notices(&text, &m, false, true) {
            s.say_read(notice);
        }
        for notice in crate::project::picture_notices(&m.layers, []) {
            s.notify_text(notice, false);
        }
        m.layers
    } else {
        // A project parse opens sources even though this import only takes their styles: held
        // within where the file came from first ([`Session::file_reach`]).
        super::connections::clear_active();
        let project = Project::from_import_styles_json_within(&text, None, s.file_reach(p), false);
        super::connections::restore_active(s);
        let (mut project, named) = project.map_err(|e| not_a(e, "layer file, map file or project"))?;
        named.say(s, "the style file");
        // Styles take the layers' renderers and labels, not their diagrams or the layouts.
        for notice in project.take_read_notices(&[crate::project::ReadPart::Labels]) {
            s.say_read(notice);
        }
        for notice in crate::project::picture_notices(project.maps.iter().flat_map(|m| &m.layers), []) {
            s.notify_text(notice, false);
        }
        project.maps.into_iter().flat_map(|m| m.layers).collect()
    };
    let items: Vec<StyleItem> = layers
        .into_iter()
        .filter(|l| !l.is_raster() && l.geometry_type() != GeometryType::None)
        .map(|l| StyleItem {
            name: l.name.clone(),
            geometry: l.geometry_type(),
            renderer: l.renderer,
            labels: l.labels,
            transparency: l.transparency,
            // A style keeps the layer's renderer: its levels, not the layer's own fills' or outlines'.
            levels_unread: l.levels_unread.in_renderer,
            stroke_repairs: l.stroke_reads.renderer,
        })
        .collect();
    if items.is_empty() {
        return Err("no feature layers to take styles from".into());
    }
    Ok(json!({"imported": add_file_styles(s, "Import Styles", items)}))
}

/// What putting a style's labels on a layer, or on several, left to say.
#[derive(Default)]
pub(super) struct LabelsPut {
    foreign: usize,
    lost: usize,
    relock: bool,
    /// Classes whose field the layer doesn't have, labelling another of its fields instead: the
    /// class, the field it named and the field it labels (#4382).
    repointed: Vec<(String, String, String)>,
    /// Classes whose callout lines started at fields the layer doesn't have: the setting is
    /// dropped (#4558).
    callout_lines: usize,
    /// Classes whose priority the layer can't rank by: dropped too (#4826).
    priorities: usize,
}

/// Gives `l` the labels `labels` (a style's, or a copied layer's), keeping its own saved moves, which name
/// its own features, in the class of the same name (Default in Default). Unless `as_given` (a
/// pasted symbology, whose fields were checked against the layer), the label field stays if the
/// new one isn't in the layer, and classes on a missing field move to another; each class whose
/// text that changes is returned to be said.
pub(super) fn put_labels(l: &mut Layer, mut labels: rustgis_map::symbology::Labeling, as_given: bool) -> LabelsPut {
    let field = l.labels.default.field.clone();
    let (foreign, lost) = carry_moves(&l.labels, &mut labels);
    // Compared with the layer as it stands, its moves still in it.
    let relock = !super::labels::lock_holds(l, &labels);
    l.labels = labels;
    let mut put = LabelsPut { foreign, lost, relock, repointed: Vec::new(), callout_lines: 0, priorities: 0 };
    // Callout lines from fields the layer can't give come from another layer, so they can't come
    // back: the setting goes whatever state the layer's labels are in (kept, it would name fields
    // that aren't there), and is said, as saved data (#4558). Pasted symbology is
    // dropped here too: the paste refuses a missing field only when the copied labels are on.
    // (A layer whose fields come later, from its source, as when opening: nothing is dropped.)
    if !l.fields_come_later() {
        put.callout_lines = l.labels.drop_callout_lines(|f| !rustgis_map::symbology::callout_fields_read(&l.dataset, f)).len();
        // So does a priority that doesn't read here, or gives no number, as when one is set.
        for c in std::iter::once(&mut l.labels.default).chain(&mut l.labels.classes) {
            let ranks = |by: &str| {
                rustgis_data::query::parse_fields(by, &l.dataset)
                    .is_ok_and(|e| !matches!(super::effects::weighs_nothing(by, &e, &l.dataset), super::effects::Weighing::Nothing(_)))
            };
            if c.priority.as_deref().is_some_and(|by| !ranks(by)) {
                (c.priority, c.priority_reversed) = (None, false);
                put.priorities += 1;
            }
        }
    }
    if as_given {
        return put;
    }
    let default = &mut l.labels.default;
    if l.dataset.field_index(&default.field).is_none() {
        let named = std::mem::replace(&mut default.field, field);
        // A class labelling by an expression that reads shows the same text, so it isn't named; one
        // that named no field labels the layer's now, and is.
        if !rustgis_map::symbology::labels_by_text(default, &l.dataset) && named != default.field {
            put.repointed.push((default.name.clone(), named, default.field.clone()));
        }
    }
    put.repointed.extend(l.labels.repoint_missing_fields(&l.dataset));
    // A field the layer doesn't have either (its own label field deleted) labels nothing.
    for (_, _, now) in &mut put.repointed {
        if l.dataset.field_index(now).is_none() {
            now.clear();
        }
    }
    put
}

/// `t` with its brackets turned into look-alikes: the redactor reads `<Null>` or `{"a":1}` as the
/// start of a body and cuts a notice there (#4220).
fn turned_brackets(t: &str) -> String {
    t.chars()
        .map(|c| match c {
            '<' => '\u{2039}',
            '>' => '\u{203a}',
            '{' => '\u{ff5b}',
            '}' => '\u{ff5d}',
            '[' => '\u{ff3b}',
            ']' => '\u{ff3d}',
            c => c,
        })
        .collect()
}

/// The notice, coded [`LossCode::ChangedLabelField`](rustgis_data::loss::LossCode::ChangedLabelField),
/// for label classes in `what` ("style Roads") on a field the layer doesn't have (or on none):
/// each class, the field it named and the field it labels now (blank: none). Names are said with
/// their brackets turned, as the redactor reads `<Null>` or `{"a":1}` as the start of a body and
/// cuts a notice there (#4220); the first [`CLASSES_SAID`] classes are named, each name cut to 180
/// characters (a class) or 100 (a field, longer than any a layer gets), and the rest counted, so
/// the notice stays within what a notice keeps.
pub(crate) fn label_field_notice(what: &str, repointed: &[(String, String, String)]) -> String {
    let safe = |t: &str| turned_brackets(&crate::clip(t, 100));
    let field = |f: &str| if f.is_empty() { "no field".to_string() } else { format!("'{}'", safe(f)) };
    let mut classes: Vec<String> = repointed
        .iter()
        .take(CLASSES_SAID)
        .map(|(class, named, now)| {
            format!("{} labels {} in place of {}", turned_brackets(&crate::clip(class, 180)), field(now), field(named))
        })
        .collect();
    let more = repointed.len().saturating_sub(CLASSES_SAID);
    if more > 0 {
        classes.push(format!("and {more} more"));
    }
    format!("{} label class(es) in {} name a field the layer doesn't have, or none: {}", repointed.len(), safe(what), classes.join("; "))
}

/// The most label classes [`label_field_notice`] names.
const CLASSES_SAID: usize = 4;

/// Class names for a notice's argument: the first few, each clipped, and how many more.
pub(crate) fn class_names_said(names: &[String]) -> String {
    let mut said: Vec<String> = names.iter().take(CLASSES_SAID).map(|n| turned_brackets(&crate::clip(n, 100))).collect();
    if names.len() > CLASSES_SAID {
        said.push(format!("and {} more", names.len() - CLASSES_SAID));
    }
    said.join(", ")
}

impl LabelsPut {
    /// Put back on the layer they were copied from: the moves left out name its own features,
    /// which keep theirs, so there is nothing to say of them.
    pub(super) fn on_its_own_layer(mut self) -> LabelsPut {
        self.foreign = 0;
        self
    }

    /// Adds what putting labels on another layer left to say, to be said once for all. The moves
    /// left out are the copied labels' own, the same on every layer, so they are counted once.
    pub(super) fn add(&mut self, other: LabelsPut) {
        self.foreign = self.foreign.max(other.foreign);
        self.lost = self.lost.saturating_add(other.lost);
        self.relock |= other.relock;
        self.repointed.extend(other.repointed);
        self.callout_lines = self.callout_lines.saturating_add(other.callout_lines);
        self.priorities = self.priorities.saturating_add(other.priorities);
    }

    /// Says what couldn't be carried over, and frees the label lock if the moves no longer hold
    /// it; `what` names where the labels came from ("style Roads") and `origin` the layer they
    /// were made on ("the layer the style was made from").
    pub(super) fn say(self, s: &mut Session, what: &str, origin: &str) {
        if self.relock {
            s.map_mut().label_lock = None;
            s.map_mut().label_lock_line_anchors.clear();
        }
        if self.foreign > 0 {
            s.notify(format!("{} saved label move(s) in {what} not applied: they name the features of {origin}", self.foreign), false);
        }
        if self.lost > 0 {
            let text = format!("{} saved label move(s) dropped with label classes {what} doesn't have", self.lost);
            s.notify_loss(rustgis_data::loss::LossCode::DroppedLabelMove, text.into());
        }
        if !self.repointed.is_empty() {
            let text = label_field_notice(what, &self.repointed);
            s.notify_loss(rustgis_data::loss::LossCode::ChangedLabelField, text.into());
        }
        if self.callout_lines > 0 {
            let text = crate::notice_text::NoticeText::format(
                "{n} label class(es) in {what} had callout line settings that start at fields the layer doesn't give as numbers, so they are dropped",
                [("n", self.callout_lines.to_string().into()), ("what", turned_brackets(&crate::clip(what, 100)).into())],
            );
            s.notify_loss(rustgis_data::loss::LossCode::DroppedCalloutLine, text);
        }
        if self.priorities > 0 {
            let text = crate::notice_text::NoticeText::format(
                "{n} label class(es) in {what} had a priority field the layer doesn't have or that gives no number in it, so it is dropped",
                [("n", self.priorities.to_string().into()), ("what", turned_brackets(&crate::clip(what, 100)).into())],
            );
            s.notify_loss(rustgis_data::loss::LossCode::DroppedLabelPriority, text);
        }
    }
}

/// Copies `old`'s saved label moves into the class of the same name in `new` (Default into
/// Default), after dropping `new`'s own; returns how many of `new`'s were dropped, and how many
/// of `old`'s had no class to go to.
fn carry_moves(old: &rustgis_map::symbology::Labeling, new: &mut rustgis_map::symbology::Labeling) -> (usize, usize) {
    let mut foreign = 0usize;
    for c in new.classes.iter_mut().chain(std::iter::once(&mut new.default)) {
        foreign = foreign.saturating_add(c.moved.len());
        c.moved.clear();
    }
    new.default.moved.clone_from(&old.default.moved);
    let mut lost = 0usize;
    for c in old.classes.iter().filter(|c| !c.moved.is_empty()) {
        match new.classes.iter_mut().find(|n| n.name.eq_ignore_ascii_case(&c.name) && n.moved.is_empty()) {
            Some(n) => n.moved.clone_from(&c.moved),
            None => lost = lost.saturating_add(c.moved.len()),
        }
    }
    (foreign, lost)
}

/// Data removed from a feature-less project template.
struct TemplateLosses {
    label_moves: usize,
    offline_areas: usize,
    archived_edits: usize,
    source_references: usize,
}

/// The project without features or sources that would reload them; schemas and styles stay.
fn template(p: &Project) -> (Project, TemplateLosses) {
    let mut t = p.clone();
    t.gp_history.clear();
    // Saved label moves name features, and a template has none: the layers', the saved styles'
    // and the offline snapshots' all go.
    let mut moves = 0usize;
    let labels = t
        .maps
        .iter_mut()
        .chain(t.offline_areas.iter_mut().map(|a| &mut a.data))
        .flat_map(|m| m.layers.iter_mut().map(|l| &mut l.labels))
        .chain(t.styles.iter_mut().map(|s| &mut s.labels));
    for labels in labels {
        for c in labels.classes.iter_mut().chain(std::iter::once(&mut labels.default)) {
            moves = moves.saturating_add(c.moved.len());
            c.moved.clear();
        }
    }
    let offline_areas = t.offline_areas.len();
    let archived_edits = t
        .maps
        .iter()
        .chain(t.offline_areas.iter().map(|a| &a.data))
        .flat_map(|m| &m.layers)
        .filter_map(|l| l.design.archive.as_ref())
        .fold(0usize, |count, archive| count.saturating_add(archive.len()));
    t.offline_areas.clear();
    let source_references = t
        .maps
        .iter()
        .flat_map(|m| &m.layers)
        .fold(0usize, |count, l| {
            count
                .saturating_add(usize::from(l.dataset.source.is_some()))
                .saturating_add(usize::from(l.source.is_some()))
                .saturating_add(usize::from(l.postgis.is_some()))
                .saturating_add(usize::from(l.gpkg.is_some()))
        })
        .saturating_add(t.tables.iter().filter(|table| table.source.is_some()).count());
    for m in &mut t.maps {
        m.offline_area_id = None;
        for l in &mut m.layers {
            l.dataset.features.truncate_rows(0);
            l.selection.clear();
            l.dataset.source = None;
            l.source = None;
            if let Some(archive) = &mut l.design.archive {
                archive.clear();
            }
            // A feature-less template has no loaded rows to save back to a source.
            l.postgis = None;
            l.gpkg = None;
            l.synced = None;
            if let Some(rl) = &mut l.raster {
                rl.embedded = None;
            }
        }
        let dropped: Vec<u32> =
            m.layers.iter().filter(|l| l.is_raster() && l.raster.as_ref().is_none_or(|r| r.path.is_none())).map(|l| l.id).collect();
        m.release_tiles(&dropped);
        m.layers.retain(|l| !dropped.contains(&l.id));
    }
    for t in &mut t.tables {
        t.features.truncate_rows(0);
        t.source = None;
    }
    (t, TemplateLosses { label_moves: moves, offline_areas, archived_edits, source_references })
}

/// Packages only completed imports; runtime download reservations cannot be reopened.
/// Refuses JSON beyond the project or ZIP inflation limit before creating the archive.
fn package_project(s: &mut Session, notes: &mut rustgis_data::loss::Notes, out: Output<'_>) -> Result<Vec<u8>, String> {
    s.project.ensure_imports_complete()?;
    let mut p = s.project.clone();
    let mut budget = MAX_EMBED;
    for m in &mut p.maps {
        *m = embedded_map(m, &mut budget);
    }
    // Offline areas are maps too, and their copies keep a streamed layer's source and the tiles.
    let linked = left_linked("Package Project", p.maps.iter().chain(p.offline_areas.iter().map(|a| &a.data)));
    let name = p.name.clone();
    let mut lost = Vec::new();
    for m in p.maps.iter().chain(p.offline_areas.iter().map(|a| &a.data)) {
        // The package holds the tables, and every layer of the map.
        let held =
            |l: &rustgis_map::Layer, join: &rustgis_map::join::Join| super::join::reads_from(&m.layers, &p.tables, l, join).is_some();
        lost.extend(unsaved(m.layers.iter(), held));
    }
    notes.extend(said_unsaved(&lost));
    let readme = format!("{} — a RustGIS project package.\nOpen it with RustGIS (Project › Open), or unzip it for {}.rgis.\n", name, name);
    // The package as unzipped, the README with it, within what a zip and a project may hold.
    let limit = crate::project::max_bytes().min(rustgis_data::zip::MAX_TOTAL as u64);
    let room = limit.saturating_sub(readme.len() as u64);
    let package_too_large = || format!("the project is too large to package (maximum {} MiB)", limit >> 20);
    let most = usize::try_from(room).unwrap_or(usize::MAX);
    let (text, report) = crate::durable::output_owned(p, |p| {
        crate::project::within_geometry_limit_to("package", || {
            out.file_up_to(most, package_too_large, |w| serde_json::to_writer(w, p).map_err(|e| e.to_string()))
        })?
    })?;
    crate::durable::notify(s, &report);
    notes.extend(linked);
    let mut parts = out.parts();
    parts.push(format!("{}.{}", safe(&name), crate::project::EXTENSION), text)?;
    parts.push("README.txt".into(), readme.into_bytes())?;
    parts.zip()
}

pub(crate) fn safe(name: &str) -> String {
    let s: String = name.chars().map(|c| if c.is_alphanumeric() || matches!(c, '-' | '_' | ' ') { c } else { '_' }).collect();
    if s.trim().is_empty() { "project".into() } else { s }
}

/// Hidden drawing inputs stay hidden in a mobile map. Look up sources on the original
/// stack, before filtering can change which layer a name selects.
fn drawing_inputs(m: &Map) -> std::collections::HashSet<u32> {
    use rustgis_map::view::{BlockShape, TerrainSource};

    let mut ids = std::collections::HashSet::new();
    if let Some(t) = &m.view.terrain {
        if let TerrainSource::Layer(name) = &t.source {
            ids.extend(m.layer_by_name(name).map(|l| l.id));
        }
        if let Some(water) = &t.water {
            ids.extend(m.layer_by_name(&water.layer).map(|l| l.id));
        }
        if let Some(block) = &t.block {
            // Walls, their top band, the cut and the bed require unambiguous names.
            // Keep ties together so filtering cannot make an ambiguous source take effect.
            let cut = match &block.shape {
                BlockShape::Polygon { layer, .. } => Some(layer),
                _ => None,
            };
            let top = block.walls_top.as_ref().map(|t| &t.layer);
            let bed = block.water.as_ref().and_then(|w| w.bed.as_ref());
            // The surface takes the first water layer, but the walls need a unique one.
            let water = block.water.as_ref().and(t.water.as_ref()).map(|w| &w.layer);
            for name in [block.walls_layer.as_ref(), top, cut, bed, water].into_iter().flatten() {
                ids.extend(m.layers.iter().filter(|l| l.name.eq_ignore_ascii_case(name)).map(|l| l.id));
            }
        }
    }
    for l in m.layers.iter().filter(|l| l.visible && l.labels.enabled) {
        // A package can be viewed at any scale.
        for class in l.labels.in_order().filter(|c| c.visible) {
            if class.placement == rustgis_map::LabelPlacement::Perpendicular
                && let Some(to) = &class.square_to
            {
                ids.extend(m.layer_by_name(&to.layer).map(|l| l.id));
            }
            if let Some(guide) = &class.guide {
                ids.extend(m.layer_by_name(&guide.layer).map(|l| l.id));
            }
        }
    }
    // Retain the masks of the kept layers and tiles, including masks on their tones.
    let kept = || m.layers.iter().filter(|l| l.visible || ids.contains(&l.id));
    let names = kept().flat_map(Layer::mask_names).chain(m.tiles.iter().flat_map(rustgis_map::tiles::TileLayer::mask_names));
    let mut masks = m.masks_named(names);
    for l in kept() {
        if let Some(mask) = &l.raster_mask
            && let Some(source) = rustgis_render::value_mask_layer(m, l.id, &mask.raster)
        {
            masks.insert(source.id);
        }
    }
    ids.extend(masks);
    ids
}

/// Fold group visibility and keep exactly the layers a mobile package includes. The source
/// used for construction notices must use this same rule before geometry is simplified.
fn mobile_map(mut m: Map) -> Map {
    // Groups folded into their layers: a hidden group's layers are dropped with the others.
    m.bake_groups();
    let inputs = drawing_inputs(&m);
    let kept = |l: &Layer| l.visible || inputs.contains(&l.id);
    let hidden: Vec<u32> = m.layers.iter().filter(|l| !kept(l)).map(|l| l.id).collect();
    m.release_tiles(&hidden);
    m.layers.retain(|l| kept(l));
    // A theme may show one of the layers just dropped: left out rather than kept in part.
    m.themes.clear();
    m
}

/// Every row of `features` simplified within `tol` degrees, in longitude/latitude, for a mobile map
/// package; what Simplify said of them added to `notes`. A piece of storage's rows at a time,
/// written together (`set_shapes`), so the layer's vertices after each simplified row aren't moved
/// along for every row, and no more than a piece's simplified shapes are held.
fn simplify_rows(features: &mut rustgis_data::Features, tol: f64, notes: &mut rustgis_analysis::SimplifyNotes) -> Result<(), String> {
    let mut row = 0;
    while row < features.len() {
        let end = features.rows_stored_with(row).end.max(row + 1);
        let mut simple = Vec::new();
        for r in row..end {
            let Some(g) = features.geometry(r) else { continue };
            let zm = features.zm(r);
            let (shape, said) = rustgis_analysis::simplify_shape(&g, zm.as_deref(), tol * 111_320.0, "Mobile map package")?;
            notes.add(&said);
            simple.push((r, shape));
        }
        // It has its heights and measures, so there are none to drop.
        features.set_shapes(simple, &mut rustgis_data::ZmDrops::default());
        row = end;
    }
    Ok(())
}

/// A package of the active map; `mobile` drops hidden layers that nothing drawn needs and
/// simplifies geometry.
fn package_map(
    s: &mut Session,
    mobile: bool,
    tol: f64,
    linked: &mut rustgis_data::loss::Notes,
    out: Output<'_>,
) -> Result<Vec<u8>, String> {
    let mut m = embedded_map(s.map(), &mut MAX_EMBED.clone());
    let themes = m.themes.len();
    // Before the joins are said: a mobile package leaves hidden layers out, joins and all.
    if mobile {
        m = mobile_map(m);
    }
    // A map package holds no standalone tables, so what was joined goes as fields (#4161).
    let baked: Vec<&str> =
        m.layers.iter().filter(|l| l.joins.iter().any(|j| !j.applied.fields.is_empty())).map(|l| l.name.as_str()).collect();
    let baked = (!baked.is_empty()).then(|| {
        let said = format!("{}: joined fields are packaged as fields of their own, without the join", listed(&baked));
        rustgis_data::loss::Note::loss(rustgis_data::loss::LossCode::ChangedJoin, said)
    });
    // A join with no fields now has nothing to bake: said, as its definition goes too.
    let gone: Vec<String> = m
        .layers
        .iter()
        .flat_map(|l| l.joins.iter().filter(|j| j.applied.fields.is_empty()).map(move |j| format!("{} ({})", l.name, j.from)))
        .collect();
    let gone: Vec<&str> = gone.iter().map(String::as_str).collect();
    let gone = (!gone.is_empty()).then(|| {
        let said = format!("Joins with no fields now are left out of the package: {}", listed(&gone));
        rustgis_data::loss::Note::loss(rustgis_data::loss::LossCode::DroppedJoin, said)
    });
    m.layers.iter_mut().for_each(|l| l.joins.clear());
    // What Simplify left alone or changed beyond simplifying (a latitude past a pole taken as the
    // pole, a one-vertex line part left out, a feature left as it was or too intricate, a valid
    // polygon made invalid, #4520), over all the layers: said once the package is made, one notice
    // per kind (#1811).
    let mut notes = rustgis_analysis::SimplifyNotes::default();
    // Features with a place that can't be given in longitude/latitude, packaged without their
    // geometry: one notice for all the layers.
    let mut unplaced = (0usize, Vec::new());
    if mobile {
        if tol > 0.0 && out.downloads() {
            simplified_copies_fit(&m, out.most())?;
        }
        for l in &mut m.layers {
            if l.is_raster() || tol <= 0.0 {
                continue;
            }
            // Simplified in longitude/latitude, as the tolerance is in degrees, whatever system
            // the layer holds its coordinates in; the package saves it there.
            let (lonlat, lost) = l.dataset.in_lonlat_leaving_out()?;
            if let std::borrow::Cow::Owned(ds) = lonlat {
                l.dataset = ds;
            }
            if lost > 0 {
                unplaced.0 += lost;
                unplaced.1.push(l.name.clone());
            }
            simplify_rows(&mut l.dataset.features, tol, &mut notes)?;
            l.touch_geometry();
        }
    }
    crate::project::ensure_map_imports_complete(&m)?;
    // After mobile_map: a hidden layer it drops isn't in the package.
    linked.extend(left_linked("Package Map", [&m]));
    let name = m.name.clone();
    // With the map file's header, so an older reader refuses what it can't draw.
    let (bytes, report) = crate::durable::output_owned(m, |m| crate::project::map_file_within(m, out))?;
    crate::durable::notify(s, &report);
    let kind = if mobile { "mobile map package" } else { "map package" };
    let readme = format!("{} — a RustGIS {kind}.\nAdd it to a project with Data › Import.\n", name);
    let mut parts = out.parts();
    parts.push(format!("{}.rgismap", safe(&name)), bytes)?;
    parts.push("README.txt".into(), readme.into_bytes())?;
    let archive = parts.zip()?;
    for said in baked.into_iter().chain(gone) {
        s.say(said);
    }
    for said in notes.without_polar().notes("Mobile map package, simplifying") {
        s.say(said);
    }
    if mobile && themes > 0 {
        let text = "Mobile map package: {themes} map theme(s) left out, as it drops the hidden layers they may show";
        let text = crate::notice_text::NoticeText::format(text, [("themes", themes.to_string().into())]);
        s.notify_loss(rustgis_data::loss::LossCode::DroppedReference, text);
    }
    if let Some(said) = rustgis_data::unplaced_note("Mobile map package", &unplaced.1.join(", "), unplaced.0) {
        s.say(said);
    }
    Ok(archive)
}

/// Refuses a mobile package, before any layer is copied, when the copies simplifying takes (one of
/// each feature layer's features, all held until the package is made) are more than the `most`
/// bytes its download has room for.
fn simplified_copies_fit(m: &Map, most: usize) -> Result<(), String> {
    let mut needs = 0usize;
    for l in m.layers.iter().filter(|l| !l.is_raster()) {
        let before = needs;
        needs = needs.saturating_add(l.dataset.features.held_bytes());
        if needs > most {
            let with = if before == 0 { "simplifying it takes" } else { "with the layers before it, simplifying it takes" };
            let (needs, room) = rustgis_data::io::sizes_apart(needs, most);
            return Err(format!(
                "{}: {with} a copy of {needs} of features, more than the {room} this download has room for; hide the layers you don't need, select the features you need and use Make Layer From Selected Features, give \"tolerance\": 0 to package without simplifying, or use the desktop app",
                l.name
            ));
        }
    }
    Ok(())
}

/// The geoprocessing history with the layers its runs made, as GeoJSON.
fn package_gp(s: &mut Session, out: Output<'_>) -> Result<Vec<u8>, String> {
    if s.project.gp_history.is_empty() {
        return Err("no geoprocessing has been run yet".into());
    }
    let (history, report) = crate::durable::output(&mut s.project.gp_history, None, |h| out.json_pretty(h))?;
    crate::durable::notify(s, &report);
    let mut parts = out.parts();
    parts.push("history.json".to_string(), history)?;
    let mut files = std::collections::HashSet::new();
    let mut unplaced = (0usize, Vec::new());
    let mut renames = rustgis_data::io::FieldRenames::default();
    for (_, l) in gp_result_layers(s) {
        // Names that clean up to the same file name get a number.
        let base = safe(&l.name);
        let mut file = format!("results/{base}.geojson");
        let mut k = 1;
        while !files.insert(file.to_ascii_lowercase()) {
            k += 1;
            file = format!("results/{base}_{k}.geojson");
        }
        // GeoJSON is longitude/latitude, whatever system the result holds its coordinates in; a
        // feature with a place that can't be given there is written without its geometry. Each
        // is converted as it is written, with no converted copy of the layer.
        let mut lost = 0;
        parts.make(file, |w| {
            lost = rustgis_data::io::write_geojson_in_lonlat(&l.dataset, w).map_err(|e| e.to_string())?;
            Ok(())
        })?;
        renames.add_geojson(&l.dataset);
        if lost > 0 {
            unplaced.0 += lost;
            unplaced.1.push(l.name.clone());
        }
    }
    let archive = parts.zip()?;
    let without_zm = rustgis_data::zm_left_out_note(
        gp_result_layers(s).into_iter().map(|(_, l)| &l.dataset),
        "Geoprocessing package",
        rustgis_data::ZmHeld::Heights,
    );
    let without_zones =
        rustgis_data::zones_left_out_note(gp_result_layers(s).into_iter().map(|(_, l)| &l.dataset), "Geoprocessing package");
    if let Some(note) = renames.geojson_note("Geoprocessing package") {
        s.say(note);
    }
    for note in without_zm.into_iter().chain(without_zones) {
        s.say(note);
    }
    if let Some(said) = rustgis_data::unplaced_note("Geoprocessing package", &unplaced.1.join(", "), unplaced.0) {
        s.say(said);
    }
    Ok(archive)
}

const MAX_NEW_LAYER_FIELDS: usize = 4096;

/// Geometry and base name shared by the command and the approval planner.
pub(crate) fn new_layer_spec(p: &Value) -> Result<(GeometryType, String), String> {
    let (geometry, default_name) = match p.get("geometry") {
        Some(Value::String(text)) if text.trim().len() <= 7 => match text.trim().to_ascii_lowercase().as_str() {
            "point" => (GeometryType::Point, "Points"),
            "line" => (GeometryType::Polyline, "Lines"),
            "polygon" => (GeometryType::Polygon, "Polygons"),
            _ => return Err("geometry must be point, line or polygon".into()),
        },
        Some(Value::String(_)) => return Err("geometry must be point, line or polygon".into()),
        None | Some(Value::Null) => return Err("geometry is required: point, line or polygon".into()),
        Some(_) => return Err("geometry is text: point, line or polygon".into()),
    };
    let name = match p.get("name") {
        None | Some(Value::Null) => default_name.to_string(),
        Some(Value::String(text)) => {
            let text = text.trim();
            if text.is_empty() {
                default_name.to_string()
            } else {
                super::within("name", "a layer's name", text, super::layer::MAX_LAYER_NAME)?
            }
        }
        Some(_) => return Err("name is text".into()),
    };
    Ok((geometry, name))
}

/// Check the spelling the layer will actually receive, including a duplicate's suffix.
pub(crate) fn new_layer_name(base: &str, taken: impl Fn(&str) -> bool) -> Result<String, String> {
    let unique = super::layer::available_name(base, taken);
    super::within("name", "a layer's name including its suffix", &unique, super::layer::MAX_LAYER_NAME)
}

/// Creates an editable project layer. Only bounded schema metadata is built on the
/// command thread, with no feature rows to read or write.
fn layer_new(s: &mut Session, p: &Value) -> CmdResult {
    let params = p.as_object().ok_or("parameters must be an object")?;
    const KEYS: &[&str] = &["geometry", "name", "crs", "fields"];
    if let Some(key) = params.iter().find_map(|(key, value)| (!KEYS.contains(&key.as_str()) && !value.is_null()).then_some(key)) {
        let shown: String = key.chars().take(40).map(|c| if c.is_control() { '?' } else { c }).collect();
        return Err(format!("layer.new: unsupported option '{shown}'; it creates a project-only point, line or polygon layer"));
    }

    let (geometry, name) = new_layer_spec(p)?;
    let fields = match p.get("fields") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(fields)) => {
            super::at_most("fields", "a new layer", fields, MAX_NEW_LAYER_FIELDS)?;
            let mut definitions = Vec::with_capacity(fields.len());
            let mut names = std::collections::HashSet::with_capacity(fields.len());
            for (index, value) in fields.iter().enumerate() {
                let object = value.as_object().ok_or_else(|| format!("fields[{index}] is an object with name and type"))?;
                if let Some(key) =
                    object.iter().find_map(|(key, value)| (!matches!(key.as_str(), "name" | "type") && !value.is_null()).then_some(key))
                {
                    let shown: String = key.chars().take(40).map(|c| if c.is_control() { '?' } else { c }).collect();
                    return Err(format!("fields[{index}]: unsupported option '{shown}'; only name and type are supported"));
                }
                let field_name = match object.get("name") {
                    None | Some(Value::Null) => return Err(format!("fields[{index}].name is required")),
                    Some(Value::String(name)) => name,
                    Some(_) => return Err(format!("fields[{index}].name is text")),
                };
                let field_type = match object.get("type") {
                    None | Some(Value::Null) => return Err(format!("fields[{index}].type is required")),
                    Some(Value::String(ty)) => ty,
                    Some(_) => return Err(format!("fields[{index}].type is text")),
                };
                let field_type = super::within(&format!("fields[{index}].type"), "a field type", field_type, 64)?;
                let field = super::edit::field_definition(field_name, &field_type).map_err(|error| format!("fields[{index}]: {error}"))?;
                if !names.insert(field.name.to_ascii_lowercase()) {
                    return Err(ErrorCode::InvalidParameter.message(format!("a field named '{}' already exists", field.name)));
                }
                definitions.push(field);
            }
            definitions
        }
        Some(_) => return Err("fields is a list of {name, type} definitions".into()),
    };
    let crs = match p.get("crs") {
        None | Some(Value::Null) => s.project.coordinate_system,
        Some(Value::String(text)) if text.trim().is_empty() => s.project.coordinate_system,
        Some(Value::String(text)) => {
            let text = super::within("crs", "a coordinate system", text, 64 * 1024)?;
            Some(super::parse_crs(s, &text)?)
        }
        Some(_) => return Err("crs is a coordinate system's code, WKT or PROJ string, or null".into()),
    };

    let mut dataset = Dataset::new(name, geometry, fields);
    if let Some(crs) = crs {
        dataset.hold_as(crs, (crs != rustgis_data::raster::Crs::LonLat).then_some(crs))?;
    }
    // A drawing and a georeferenced layer go on separate maps. Only a name on
    // the destination map can force a suffix. Check it before adding the layer.
    let drawing = dataset.coord_crs() == rustgis_data::raster::Crs::Engineering;
    if drawing == (s.map().projection == rustgis_map::Projection::Engineering) {
        dataset.name = new_layer_name(&dataset.name, |name| s.map().layer_by_name(name).is_some())?;
    }
    let id = super::layer::add_dataset(s, dataset);
    let name = s.map().layer(id).map(|layer| layer.name.clone()).ok_or("new layer wasn't added")?;
    Ok(json!({"layer": id, "name": name}))
}

pub(super) fn layer_template(s: &mut Session, p: &Value) -> CmdResult {
    let t = ps(p, "template").ok_or("template is required")?;
    let text = |n: &str| Field::new(n, FieldType::Text);
    let annotation_fields = || vec![text("name"), text("notes"), text("class")];
    let (gt, title, fields) = match t {
        "points" => (GeometryType::Point, "Points", vec![text("name"), text("notes")]),
        "lines" => (GeometryType::Polyline, "Lines", vec![text("name"), text("notes")]),
        "polygons" => (GeometryType::Polygon, "Polygons", vec![text("name"), text("notes")]),
        "annotationPoints" => (GeometryType::Point, "Annotations", annotation_fields()),
        "annotationPolygons" => (GeometryType::Polygon, "Annotations", annotation_fields()),
        "places" => {
            (GeometryType::Point, "Places", vec![text("name"), text("category"), text("address"), Field::new("rating", FieldType::Double)])
        }
        "routes" => (GeometryType::Polyline, "Routes", vec![text("name"), text("surface"), Field::new("length_km", FieldType::Double)]),
        "areas" => (GeometryType::Polygon, "Areas", vec![text("name"), text("land_use"), Field::new("area_km2", FieldType::Double)]),
        "observations" => (
            GeometryType::Point,
            "Observations",
            vec![text("observer"), text("date"), text("species"), Field::new("count", FieldType::Integer)],
        ),
        o => return Err(format!("unknown layer template '{o}'")),
    };
    let name = ps(p, "name").map(str::trim).filter(|n| !n.is_empty()).unwrap_or(title);
    let mut ds = Dataset::new(name, gt, fields);
    // Held in the project's coordinate system, when it has one (#2032 C3a), named as its own
    // unless that is longitude/latitude, which a dataset names as none (`Dataset::crs`).
    // One that doesn't convert to longitude/latitude, which the map draws through, is said.
    if let Some(crs) = s.project.coordinate_system
        && let Err(e) = ds.hold_as(crs, (crs != rustgis_data::raster::Crs::LonLat).then_some(crs))
    {
        s.notify(format!("Layer '{name}' is held in longitude/latitude, not the project's coordinate system: {e}"), false);
    }
    let id = super::layer::add_dataset(s, ds);
    if let Some(l) = s.map_mut().layer_mut(id) {
        l.labels.default.field = "name".into();
    }
    Ok(json!({"layer": id}))
}

pub(crate) fn task_ref<'a>(s: &'a Session, p: &Value) -> Result<&'a Task, String> {
    match ps(p, "task") {
        Some(n) => s.project.tasks.iter().find(|t| t.name.eq_ignore_ascii_case(n)).ok_or_else(|| format!("no task '{n}'")),
        None => s.project.tasks.last().ok_or_else(|| "the project has no tasks".to_string()),
    }
}

/// A step's index from `step` (from 0).
fn step_index(p: &Value) -> Result<usize, String> {
    // Checked: on wasm32 `as usize` would wrap a large number round to a small, valid index.
    match p.get("step") {
        None | Some(Value::Null) => Err("step is required".to_string()),
        Some(v) => v.as_u64().and_then(|i| usize::try_from(i).ok()).ok_or_else(|| format!("step must be a whole number from 0, not {v}")),
    }
}

fn task_mut<'a>(s: &'a mut Session, p: &Value) -> Result<&'a mut Task, String> {
    match ps(p, "task") {
        Some(n) => s.project.tasks.iter_mut().find(|t| t.name.eq_ignore_ascii_case(n)).ok_or_else(|| format!("no task '{n}'")),
        None => s.project.tasks.last_mut().ok_or_else(|| "the project has no tasks".to_string()),
    }
}

/// Key for `task.run`'s prepared SQL step results (#4846).
#[cfg(not(target_arch = "wasm32"))]
const TASK_AHEAD: &str = "task.run";

/// Prepared `layer.addSql` step results carried from `prepare_task` to `run_task_steps`,
/// bound to the task name and selected step definitions, ordered by task step index (#4846).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct PreparedTaskSql {
    pub(crate) task_name: String,
    pub(crate) selected_steps: Vec<(usize, TaskStep)>,
    pub(crate) steps: std::collections::VecDeque<(usize, super::layer::PreparedSql)>,
}

/// Resolves the task and selected steps (either one `"step"` or all steps) for `task.run` (#4846).
fn selected_task_steps(s: &Session, p: &Value) -> Result<(Task, Vec<(usize, TaskStep)>), String> {
    let t = task_ref(s, p)?.clone();
    // `"step": null` runs them all, as no step does.
    let steps: Vec<(usize, TaskStep)> = match p.get("step").filter(|v| !v.is_null()) {
        Some(_) => {
            let i = step_index(p)?;
            vec![(i, t.steps.get(i).cloned().ok_or_else(|| format!("{} has {} steps", t.name, t.steps.len()))?)]
        }
        None => t.steps.iter().cloned().enumerate().collect(),
    };
    Ok((t, steps))
}

/// How many of `steps` can run on a copy of the session ([`super::workflows::ahead_on_copy`]):
/// those before the first that runs a task, is unknown, edits a table (a task can't) or may reach
/// outside the session (#5670).
#[cfg(not(target_arch = "wasm32"))]
fn copy_prefix(s: &Session, steps: &[(usize, TaskStep)]) -> usize {
    steps
        .iter()
        .position(|(_, st)| {
            st.command.starts_with("task.")
                || s.registry.get(&st.command).is_none()
                || super::edit::table_edit_in_background(&st.command).is_some()
                || !super::workflows::runs_on_a_copy(s, &st.command, &st.params)
        })
        .unwrap_or(steps.len())
}

/// The task's name and selected steps, when its prefix on a copy has a step to work out there.
/// One of only SQL queries is left to [`preparable_task_sql`], which bounds what the queries hold
/// (#5201).
#[cfg(not(target_arch = "wasm32"))]
fn copyable_task(s: &Session, p: &Value) -> Option<(String, Vec<(usize, TaskStep)>)> {
    let (t, steps) = selected_task_steps(s, p).ok()?;
    let prefix = copy_prefix(s, &steps);
    let works = steps.iter().take(prefix).any(|(_, st)| st.command != "layer.addSql");
    works.then_some((t.name, steps))
}

/// Collects the task name, selected steps snapshot, and preparable `layer.addSql` steps for a
/// trusted native `task.run`, stopping before any non-`layer.addSql` step that reaches outside
/// the project (e.g. writing a file a later query might read), or an invalid/nested task step (#4846).
#[cfg(not(target_arch = "wasm32"))]
fn preparable_task_sql(s: &Session, p: &Value) -> Option<(String, Vec<(usize, TaskStep)>, Vec<(usize, super::layer::SqlSpec)>)> {
    let (t, steps) = selected_task_steps(s, p).ok()?;
    if !s.item_trusted("task", &t.name) {
        return None;
    }
    let specs = task_sql_specs(s, &steps);
    (!specs.is_empty()).then_some((t.name, steps, specs))
}

/// The `layer.addSql` queries among `steps` that can run before the steps do.
#[cfg(not(target_arch = "wasm32"))]
fn task_sql_specs(s: &Session, steps: &[(usize, TaskStep)]) -> Vec<(usize, super::layer::SqlSpec)> {
    let mut specs = Vec::new();
    for &(i, ref st) in steps {
        if st.command.starts_with("task.") || s.registry.get(&st.command).is_none() {
            break;
        }
        if st.command == "layer.addSql" {
            if let Some(spec) = super::layer::sql_spec_from_params(&st.params) {
                specs.push((i, spec));
            } else if st.params.get("ran").is_none_or(Value::is_null) {
                break;
            }
        } else if touches_files(s, &st.command, &st.params) {
            break;
        }
    }
    specs
}

/// Whether `task.run` with `p` works on a thread of its own on the desktop (#4846, #5670).
#[cfg(not(target_arch = "wasm32"))]
pub fn task_reads_ahead(s: &Session, p: &Value) -> bool {
    copyable_task(s, p).is_some() || preparable_task_sql(s, p).is_some()
}

/// Works out a native task's steps on a worker thread, with progress and Cancel, then lands them
/// in step order inside the task's transaction (#4846, #5670). The steps that can run on a copy of
/// the session do, as a script's lines do ([`super::workflows::ahead_on_copy`]). Its `layer.addSql`
/// steps are kept by step, run by the copy or else prepared after it, so what stops the copy or a
/// tool that isn't taken doesn't send them to the window. A task of only SQL queries just prepares
/// them.
///
/// Steps that must stay inline (and why, per AGENTS.md "Never hold the window"):
/// 1. Any `layer.addSql` step at or after a file-writing step (`touches_files`) cannot run before
///    the earlier step creates or updates its output file; when all SQL steps sit after such a
///    barrier and no step runs on a copy, `task_reads_ahead` returns `false` and the task runs
///    inline.
/// 2. When a task mixes SQL steps before and after a file-writing barrier, only the pre-barrier
///    SQL steps prepare ahead; post-barrier SQL steps run inline inside [`run_task_steps`].
/// 3. An untrusted task (`!s.item_trusted`) prepares no SQL, because [`run_task_steps`] refuses
///    every `layer.addSql` step (`touches_files` is true) with `OperationNotPermitted` before
///    DuckDB ever runs. Its other steps still run on a copy, under its narrowed authority.
#[cfg(not(target_arch = "wasm32"))]
fn prepare_task(s: &mut Session, p: &Value, ctx: super::reads::ReadContext) -> Result<super::reads::Preparation, String> {
    if !ctx.native {
        return Ok(super::reads::Preparation::default());
    }
    if let Some((name, steps)) = copyable_task(s, p) {
        // An untrusted task's queries are refused, so none are run for it.
        let sql = if s.item_trusted("task", &name) { task_sql_specs(s, &steps) } else { Vec::new() };
        return Ok(Some(super::workflows::ahead_on_copy_with_sql(s, TASK_AHEAD, p, sql)).into());
    }
    let Some((task_name, selected_steps, specs)) = preparable_task_sql(s, p) else {
        return Ok(super::reads::Preparation::default());
    };
    let work = super::reads::ahead("Run Task", TASK_AHEAD.into(), move || PreparedTaskSql {
        task_name,
        selected_steps,
        steps: super::workflows::prepare_sql_steps(specs),
    });
    Ok(Some(work).into())
}

#[cfg(target_arch = "wasm32")]
fn prepare_task(s: &mut Session, p: &Value, c: super::reads::ReadContext) -> Result<super::reads::Preparation, String> {
    super::reads::no_read(s, p, c)
}

/// Runs a task without allowing its steps to re-enter tasks indirectly through scripts or
/// notebooks. Clear the session marker on errors and caught panics as well as success.
fn run_task(s: &mut Session, p: &Value) -> CmdResult {
    if s.task_running {
        return Err("a task is already running (a step can't run tasks, even through a script or notebook)".into());
    }
    s.task_running = true;
    let mut ignored = Vec::new();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_task_taking(s, p, &mut ignored)))
        .unwrap_or_else(|payload| Err(crate::bug("The task", payload.as_ref())));
    s.task_running = false;
    // The copy's stop is read as it is ([`super::workflows::ahead_on_copy`]).
    #[cfg(not(target_arch = "wasm32"))]
    if result.as_ref().is_err_and(|e| e == super::gp::NOT_AHEAD) {
        return result;
    }
    // A failed task rolls back its notices with its changes, so the error carries the summary.
    let said = crate::model::ignored_summary(&ignored);
    if said.is_empty() {
        return result;
    }
    match result {
        Ok(value) => {
            s.warn(said);
            Ok(value)
        }
        Err(error) => Err(format!("{error}; {said}")),
    }
}

/// The queries a task's run on a copy of the session prepared past its prefix, by step.
#[cfg(not(target_arch = "wasm32"))]
type CopiedSql = std::collections::VecDeque<(usize, super::layer::PreparedSql)>;

/// [`run_task_steps`], taking what [`prepare_task`] worked out on a copy of the session, when it
/// did: its tools' runs, and the queries past them.
fn run_task_taking(s: &mut Session, p: &Value, ignored: &mut Vec<String>) -> CmdResult {
    // Looked at before it's taken: the queries of a task of only those are under the same key.
    #[cfg(not(target_arch = "wasm32"))]
    if super::reads::peek::<super::gp::RanAheads>(s, TASK_AHEAD).is_some()
        && let Some(mut ran) = super::reads::take::<super::gp::RanAheads>(s, TASK_AHEAD)
    {
        task_ref(s, p)?;
        if ran.item != super::workflows::item_snapshot(s, TASK_AHEAD, p) {
            return Err("the task changed since it was prepared: run it again".into());
        }
        // Handed to the steps, so a script among them can't take one by its line's number.
        let sql = std::mem::take(&mut ran.sql_steps);
        return super::gp::taking(s, ran, |s| run_task_trusted(s, p, ignored, sql));
    }
    run_task_trusted(
        s,
        p,
        ignored,
        #[cfg(not(target_arch = "wasm32"))]
        CopiedSql::new(),
    )
}

/// [`run_task_steps`], under the narrowed authority of a task that isn't the user's own.
fn run_task_trusted(
    s: &mut Session,
    p: &Value,
    ignored: &mut Vec<String>,
    #[cfg(not(target_arch = "wasm32"))] copied_sql: CopiedSql,
) -> CmdResult {
    let name = task_ref(s, p)?.name.clone();
    // Written out in both arms: a closure called in one and handed on in the other would have to
    // be `mut` on wasm32 only.
    if s.item_trusted("task", &name) {
        run_task_steps(
            s,
            p,
            ignored,
            #[cfg(not(target_arch = "wasm32"))]
            copied_sql,
        )
    } else {
        s.narrowed(crate::policy::Narrow::Item { kind: "task", name }, |s| {
            run_task_steps(
                s,
                p,
                ignored,
                #[cfg(not(target_arch = "wasm32"))]
                copied_sql,
            )
        })?
    }
}

/// Executes the selected task steps inside the caller's transaction and re-entry guard,
/// retaining the existing direct task ban and imported-task restrictions. Any `layer.addSql`
/// step before a file-writing barrier in a native trusted task is prepared off the window thread
/// by [`prepare_task`] and lands in step order when the task and query are unchanged; SQL steps
/// after a file-writing barrier run inline because they depend on the written file, and untrusted
/// tasks refuse `layer.addSql` with `OperationNotPermitted` before running DuckDB (#4846).
fn run_task_steps(
    s: &mut Session,
    p: &Value,
    ignored: &mut Vec<String>,
    #[cfg(not(target_arch = "wasm32"))] copied_sql: CopiedSql,
) -> CmdResult {
    let (t, steps) = selected_task_steps(s, p)?;
    #[cfg(not(target_arch = "wasm32"))]
    let (had_prepared, mut prepared_sql) = match super::reads::take::<PreparedTaskSql>(s, TASK_AHEAD) {
        Some(ready) => {
            if !ready.task_name.eq_ignore_ascii_case(&t.name) || ready.selected_steps != steps {
                return Err("the task changed since it was prepared: run it again".into());
            }
            (true, ready.steps)
        }
        None => (false, copied_sql),
    };
    #[cfg(not(target_arch = "wasm32"))]
    let mut past_barrier = false;
    // What the queries a copy of the session has run hold (#5201).
    #[cfg(not(target_arch = "wasm32"))]
    let mut held_sql = 0usize;
    let mut done = Vec::new();
    for (i, st) in steps {
        if st.command.starts_with("task.") {
            return Err(format!("step {} would run another task", i + 1));
        }
        // Tasks that came in a file (imported, or inside an opened project) can't reach outside the project.
        if !s.item_trusted("task", &t.name) && touches_files(s, &st.command, &st.params) {
            return Err(ErrorCode::OperationNotPermitted.message(format!(
                "step {} ({}) reads or writes files, uses the network or runs other software or reserved actions, which a task from a file can't do; make a new task with that step to run it",
                i + 1,
                st.command
            )));
        }
        let spec = *s.registry.get(&st.command).ok_or_else(|| {
            ErrorCode::UnknownCommand.message(format!(
                "step {} runs an unknown command '{}'{}",
                i + 1,
                crate::project_log::log_identifier(&st.command),
                s.command_suggestions(&st.command)
            ))
        })?;
        s.composite_conditions(&spec, &st.params)
            .map_err(|error| ErrorCode::with_context(&error, format!("step {} ({})", i + 1, st.title)))?;
        // On a copy of the session: from a step that may reach outside it, or a query past the
        // memory budget for them, the run here runs the rest. Cancel is looked at between steps.
        #[cfg(not(target_arch = "wasm32"))]
        if matches!(s.tools_ahead, Some(super::gp::Ahead::Recording(_))) {
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
            let over = st.command == "layer.addSql" && held_sql > 0 && held_sql >= super::workflows::sql_prepare_budget();
            if over
                || super::edit::table_edit_in_background(&st.command).is_some()
                || !super::workflows::runs_on_a_copy(s, &st.command, &st.params)
            {
                return Err(super::gp::NOT_AHEAD.into());
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        let step_sql = {
            if st.command != "layer.addSql" && touches_files(s, &st.command, &st.params) {
                past_barrier = true;
            }
            let taken = prepared_sql.front().is_some_and(|(idx, _)| *idx == i).then(|| prepared_sql.pop_front()).flatten();
            if had_prepared
                && !past_barrier
                && st.command == "layer.addSql"
                && super::layer::sql_spec_from_params(&st.params).is_some()
                && taken.is_none()
            {
                return Err(ErrorCode::with_context(
                    "the task changed since it was prepared: run it again",
                    format!("step {} ({})", i + 1, st.title),
                ));
            }
            taken
        };
        #[cfg(not(target_arch = "wasm32"))]
        let recorded = super::gp::recorded_len(s);
        // A step that panics fails the task instead of the app (the whole task is one undo step).
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut invoke = |s: &mut Session| {
                let op = s.authorize(&st.command, &st.params)?;
                if let Some(warning) = crate::command_ignored_params(&spec, &st.params) {
                    ignored.push(warning);
                }
                s.invoke(op, crate::policy::Txn::Shared)
            };
            #[cfg(not(target_arch = "wasm32"))]
            if st.command == "layer.addSql"
                && let Some((_, prepared)) = step_sql
            {
                return super::reads::taking(s, super::layer::ADD_SQL_AHEAD, prepared, invoke);
            }
            invoke(s)
        }));
        // A failed query is kept by its step too, for the run here to fail with it.
        #[cfg(not(target_arch = "wasm32"))]
        if st.command == "layer.addSql" {
            held_sql = held_sql.saturating_add(super::gp::keep_step_query(s, recorded, i));
        }
        let r = r
            .unwrap_or_else(|payload| Err(crate::bug(&st.command, payload.as_ref())))
            .map_err(|e| ErrorCode::with_context(&e, format!("step {} ({})", i + 1, st.title)))?;
        done.push(json!({"step": i, "title": st.title, "result": r}));
    }
    // An undo step only when a step edited ([`Session::shared_step`]); run inside a script, the
    // script's account, earlier steps included, decides.
    s.request_only = !s.shared_steps.edited;
    Ok(json!({"task": t.name, "ran": done}))
}

/// Whether an imported step needs authority beyond in-project work. Reuse the shared command
/// and tool classifier, including network, reserved and plugin actions, while retaining the
/// conservative legacy prefix, verb and parameter checks. Undo/redo keep their existing behavior.
pub(crate) fn touches_files(s: &Session, command: &str, params: &Value) -> bool {
    let e = s.registry.get(command).map(|spec| crate::policy::command_effects(spec, params)).unwrap_or(crate::policy::Effects::UNREVIEWED);
    e.reaches_outside_project() || crate::policy::imported_heuristic(command, params)
}

/// Parameters without a built-in tool's output layer name, which stays in the session, so a task
/// (or a model, or a notebook) from a file, or a plugin without `files`, may set it: only
/// `gp.run`'s `{"tool", "params"}` shape, only `params.output`, only for the tools in
/// `rustgis_analysis::TOOLS`, which name their output layer and never a file through it (see
/// `out_name` there), not GeoLibre or plugin tools, which may write theirs as files; and
/// `gp.spatialJoin`'s and `gp.zonalStats`'s `output`, the same built-in tools run with their
/// parameters flat. Only a plain name, with no `/`, `\`, `.` or `:`. Anything else stays a place.
pub(crate) fn layer_name_left_out<'a>(command: &str, params: &'a Value) -> std::borrow::Cow<'a, Value> {
    use std::borrow::Cow;
    // Resolved as gp.run resolves it (by id or name, a built-in tool first), then held to the
    // built-in list, so the two can't drift: an external tool of a built-in's name isn't let in.
    let built_in = || {
        params
            .get("tool")
            .and_then(Value::as_str)
            .and_then(|id| rustgis_analysis::resolve_published(id).map(|r| r.spec()))
            .is_some_and(|spec| !super::gp::writes_files(spec) && rustgis_analysis::TOOLS.iter().any(|b| std::ptr::eq(b, spec)))
    };
    let plain = |t: &str| !t.trim().is_empty() && !t.contains(['/', '\\', '.', ':']) && !looks_like_path(t);
    let named = || params.pointer("/params/output").and_then(Value::as_str).is_some_and(plain);
    // Spatial Join and Zonal Statistics run their built-in tool with the parameters flat.
    if matches!(command, "gp.spatialJoin" | "gp.zonalStats") && params.get("output").and_then(Value::as_str).is_some_and(plain) {
        let mut out = params.clone();
        if let Some(p) = out.as_object_mut() {
            p.remove("output");
        }
        return Cow::Owned(out);
    }
    // Copied only when there is a name to leave out: other commands' parameters (a file's
    // contents, say) are read as they are.
    if command != "gp.run" || !built_in() || !named() {
        return Cow::Borrowed(params);
    }
    let mut out = params.clone();
    if let Some(p) = out.get_mut("params").and_then(Value::as_object_mut) {
        p.remove("output");
    }
    Cow::Owned(out)
}

/// Whether a string looks like a file path or an address.
pub(crate) fn looks_like_path(t: &str) -> bool {
    let t = t.trim();
    let b = t.as_bytes();
    t.contains("://")
        || t.starts_with(['/', '\\', '~'])
        || t.starts_with("./")
        || t.starts_with(".\\")
        || t.contains("../")
        || t.contains("..\\")
        || (b.get(1) == Some(&b':') && b.first().is_some_and(u8::is_ascii_alphabetic))
}

/// Whether parameters name a file, folder or address: a key in `keys` anywhere in them, or a
/// string that looks like a path or URL. Too deep a nesting counts as yes.
pub(crate) fn names_place(v: &Value, keys: &[&str], depth: usize) -> bool {
    match v {
        Value::Object(o) if depth < 16 => {
            o.iter().any(|(k, v)| keys.contains(&k.to_ascii_lowercase().as_str()) || names_place(v, keys, depth + 1))
        }
        Value::Array(a) if depth < 16 => a.iter().any(|v| names_place(v, keys, depth + 1)),
        Value::Object(_) | Value::Array(_) => true,
        Value::String(t) => looks_like_path(t),
        _ => false,
    }
}

/// Writes a layer as a 3D model: Wavefront OBJ, or binary STL when `format` says so or, without
/// one, `path` ends in `.stl`. Polygons are extruded to a height, lines are polylines (OBJ only),
/// points are small cubes. Coordinates are metres east and north of the layer's south-west corner.
fn export_3d_work(s: &Session, p: &Value) -> Result<super::exports::Work, String> {
    let l = s.map().layer(s.layer_id(p)?).ok_or("no such layer")?;
    height_field(l, p)?;
    let stl = match ps(p, "format") {
        None => ps(p, "path").is_some_and(|path| path.to_ascii_lowercase().ends_with(".stl")),
        Some(format) if format.eq_ignore_ascii_case("stl") => true,
        Some(format) if format.eq_ignore_ascii_case("obj") => false,
        Some(_) => return Err("format is obj or stl".into()),
    };
    super::exports::copied_export(s, p, &[], move |s, p, out| {
        let path = out.path;
        let (bytes, answer, notes) = if stl {
            let (bytes, report, notes) = stl_bytes(s, p, out)?;
            let answer = json!({
                "path": path, "bytes": bytes.len(), "triangles": report.triangles,
                "skippedDegenerate": report.degenerate, "linesDropped": report.lines, "capsFanned": report.fanned,
            });
            (bytes, answer, notes)
        } else {
            let (obj, notes) = obj_text(s, p, out)?;
            let answer = json!({"path": path, "bytes": obj.len()});
            (obj, answer, notes)
        };
        Ok(super::exports::Made { notes: notes.into(), ..super::exports::Made::new(bytes, answer) })
    })
}

/// Largest OBJ text or STL file written (512 MiB).
const MAX_OBJ: usize = 512 << 20;

/// Largest estimated mesh held while it is built. Above the file caps: a file that is too large is
/// refused by its exact size, and this only bounds memory.
const MAX_MESH: usize = 2 * MAX_OBJ;

/// How a face is turned into triangles for STL, as OBJ's winding is not always outward.
#[derive(Clone, Copy, PartialEq)]
enum Orient {
    /// Wound outward already.
    Keep,
    /// Wound inward: reverse.
    Flip,
    /// A top cap: the normal must point up.
    Up,
    /// A bottom cap: the normal must point down.
    Down,
}

/// One line of the mesh, in the order OBJ writes it. Vertex numbers start at 0.
enum Item {
    /// A vertex; `bare` writes a zero height as `0`, not `0.00`.
    Vertex([f64; 3], bool),
    Tri([usize; 3], Orient),
    Quad([usize; 4], Orient),
    Poly(Vec<usize>, Orient),
    Polyline(Vec<usize>),
}

/// A layer's 3D mesh, shared by the OBJ and STL exports.
#[derive(Default)]
struct Mesh {
    constructions: crate::construction::Counts,
    items: Vec<Item>,
    vertices: usize,
    /// Rough size of the file, to stop a runaway export early.
    bytes: usize,
    /// Polylines, which STL can't hold.
    lines: usize,
    /// Caps that couldn't be triangulated (or were left with a fan by the triangulator) and are
    /// fanned from their first vertex.
    fanned: usize,
    /// Whether polylines are kept (OBJ) or only counted (STL, which can't hold them).
    keep_lines: bool,
    /// The estimated size it stops at, and why.
    most: (usize, String),
    /// Polygon parts with coordinates left out because their outer ring has fewer than 3 vertices.
    skipped: usize,
    /// Nonempty holes left out because they have fewer than 3 vertices.
    holes_dropped: usize,
    /// Polygons and points of zero height left out of STL, which holds solids, not flat sheets,
    /// that had an area or a point to lose.
    flat: usize,
    /// Every feature of zero height STL left out, with an area or not: what a layer of them alone
    /// is refused for.
    flat_seen: usize,
    /// Features whose height field isn't a finite number, so they took the default height.
    default_heights: usize,
    /// Features left out, as a place of each can't be given in longitude/latitude.
    unplaced: usize,
    /// The layer's name, for what is said of it.
    layer: String,
    /// Line parts left out because they have a single vertex.
    short_lines: usize,
    /// Every line part of two vertices or more, with a length or not: what a layer of lines alone
    /// is refused for in STL.
    lines_seen: usize,
}

impl Orient {
    /// The other way round, for a solid extruded below its base.
    fn reversed(self) -> Orient {
        match self {
            Orient::Keep => Orient::Flip,
            Orient::Flip => Orient::Keep,
            Orient::Up => Orient::Down,
            Orient::Down => Orient::Up,
        }
    }
}

impl Mesh {
    // Each push checks the size first, so one huge feature can't build past it.
    fn vertex(&mut self, x: f64, y: f64, z: f64, bare: bool) -> Result<(), String> {
        // STL stores no shared vertices: its size is all in the triangles.
        self.grow(if self.keep_lines { 36 } else { 0 })?;
        self.items.push(Item::Vertex([x, y, z], bare));
        self.vertices += 1;
        Ok(())
    }

    fn face(&mut self, item: Item) -> Result<(), String> {
        // STL writes 50 bytes a triangle: a quad is two, and an n-gon is a fan of n - 2.
        let bytes = match &item {
            Item::Tri(..) if !self.keep_lines => 50,
            Item::Quad(..) if !self.keep_lines => 100,
            Item::Poly(v, _) if !self.keep_lines => 50 * v.len().saturating_sub(2),
            _ => 24,
        };
        self.grow(bytes)?;
        self.items.push(item);
        Ok(())
    }

    /// Counts `bytes` more of the file's estimated size, refused past what the mesh may come to.
    fn grow(&mut self, bytes: usize) -> Result<(), String> {
        self.bytes += bytes;
        if self.bytes > self.most.0 { Err(self.most.1.clone()) } else { Ok(()) }
    }
}

/// The longitude/latitude box of a held layer's features without those with a place that can't
/// be given there, when it has any (`None` otherwise, and for a layer in longitude/latitude,
/// whose box is the layer's). It converts each geometry once more than the mesh does, rather than
/// keep a converted copy of the layer.
fn placed_extent(ds: &Dataset, to: &rustgis_data::raster::Reprojection) -> Result<Option<rustgis_geom::Extent>, String> {
    if to.is_identity() {
        return Ok(None);
    }
    let (mut kept, mut left_out) = (rustgis_geom::Extent::EMPTY, false);
    for (row, g) in ds.features.rows().filter_map(|r| r.geometry()).enumerate() {
        if row.is_multiple_of(256) {
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
        }
        match Dataset::geometry_to_lonlat_by(to, &g) {
            Ok(g) => g.for_each_coord(|c| {
                if c.is_finite() {
                    kept.expand(c);
                }
            }),
            Err(_) => left_out = true,
        }
    }
    Ok(left_out.then_some(kept))
}

/// Why a 3D export past its own limits is refused.
const TOO_LARGE_3D: &str = "the 3D file would be too large; export fewer features";

/// The field a 3D export's heights are taken from, if one is given.
fn height_field(l: &Layer, p: &Value) -> Result<Option<usize>, String> {
    field_param(p, "heightField")?.map(|n| l.dataset.field_index(n).ok_or_else(|| format!("no field '{n}'"))).transpose()
}

/// A feature layer as a mesh, for the file `out`: one for a download stops once it is estimated
/// past what a file that fits can be.
fn layer_mesh(s: &Session, p: &Value, keep_lines: bool, out: Output<'_>) -> Result<Mesh, String> {
    let id = s.layer_id(p)?;
    let l = s.map().layer(id).ok_or("no such layer")?;
    let hf = height_field(l, p)?;
    let base_h = f(p, "height").unwrap_or(1000.0).clamp(0.0, 1e7);
    let zs = f(p, "zScale").unwrap_or(1.0).clamp(0.0, 1e6);
    // A local engineering drawing as its map draws it, its metres on Web Mercator's plane (#1971).
    let engineering = l.dataset.coord_crs() == rustgis_data::raster::Crs::Engineering;
    let to = l.dataset.drawn_conversion().map_err(|e| format!("{}: {e}", l.name))?;
    // Placed by the features it holds: a feature left out below (a place that can't be given in
    // longitude/latitude) doesn't move the origin or the scale, through a place of it that can.
    let e = match placed_extent(&l.dataset, &to)? {
        Some(kept) if kept.is_empty() => {
            return Err(format!("no feature of {} has a place that can be given in longitude/latitude", l.name));
        }
        Some(kept) => kept,
        None => l.extent(),
    };
    if e.is_empty() {
        return Err("the layer has no geometry".into());
    }
    let to_plane = if engineering { rustgis_geom::lonlat_to_merc_unclamped } else { rustgis_geom::lonlat_to_merc };
    let origin = to_plane(rustgis_geom::Coord::new(e.min_x, e.min_y));
    // Web Mercator stretches distances by 1/cos(latitude); shrink back at the layer's centre. A
    // drawing's plane is its own metres.
    let k = if engineering { 1.0 } else { e.center().y.to_radians().cos().abs().max(0.01) };
    let xy = |c: rustgis_geom::Coord| {
        let m = to_plane(c);
        ((m.x - origin.x) * k, (m.y - origin.y) * k)
    };
    // A download's mesh is held to the most it can be estimated at when its file fits the room,
    // and at least 16 MiB, so one far past the room is refused before much is built; the writer
    // holds the file to the room itself. OBJ's estimate runs up to 3 times over (36 bytes for a
    // vertex of 14, 24 for a face of 8). STL's counts the zero-area sides of a flat solid, which
    // its writer leaves out: up to 4 times over, a triangle's 8 for the 2 kept. A layer of shapes
    // with no area at all can be estimated further over still, so the refusal speaks of the model
    // and not of the file.
    const FLOOR: usize = 16 << 20;
    let own = if keep_lines { MAX_MESH } else { MAX_OBJ };
    let room = out.most().saturating_mul(if keep_lines { 3 } else { 4 }).max(FLOOR);
    let most = if room < own {
        (room, format!("{}: the 3D model is too large to build for a download; {}", out.path, super::exports::SMALLER))
    } else {
        (own, TOO_LARGE_3D.to_string())
    };
    let mut mesh = Mesh { keep_lines, most, layer: l.name.clone(), ..Mesh::default() };
    let rows = l.visible_rows();
    for (row, ft) in l.dataset.features.rows().enumerate() {
        if row.is_multiple_of(256) {
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
        }
        // A feature with no geometry draws nothing, so its height is neither used nor reported.
        let Some(g) = ft.geometry().filter(|_| rows.get(row) == Some(&true)) else { continue };
        // Placed from longitude/latitude, whatever system the layer holds its coordinates in.
        // One with a place that can't be given there is left out, and counted.
        let Ok(g) = rustgis_data::Dataset::geometry_to_lonlat_by(&to, &g) else {
            mesh.unplaced += 1;
            continue;
        };
        // A height that isn't a finite number takes the default, and is counted.
        let height = match hf {
            Some(fi) => match l.dataset.value(row, fi).as_f64().filter(|h| h.is_finite()) {
                Some(h) => h,
                None => {
                    mesh.default_heights += 1;
                    base_h
                }
            },
            None => base_h,
        };
        let h = height * zs;
        // A negative height builds the solid below its base, so its STL facets turn inside out
        // unless reversed.
        let below = h < 0.0;
        let orient = |o: Orient| if below { o.reversed() } else { o };
        // A solid of zero height would be two coincident caps facing apart: STL leaves it out.
        // Counted as lost only when it had an area or a point to give: a polygon whose every outer
        // ring encloses nothing (fewer than 3 vertices, or all on one line) has neither.
        if !mesh.keep_lines && h == 0.0 && !matches!(&*g, Geometry::Line(_)) {
            let shaped = match &*g {
                Geometry::Polygon(polys) => polys.iter().any(|rings| {
                    rings.first().is_some_and(|r| {
                        // Twice the ring's signed area (the shoelace sum), taken from its first
                        // vertex so that coordinates far from the origin don't cancel a small
                        // area out; a closing vertex adds nothing. Against the rounding its terms
                        // can carry (a few ulps each), so rounding on a ring along a slanted line
                        // isn't taken for an area, and a real one past it is.
                        let Some(o) = r.first() else { return false };
                        let (mut twice, mut terms) = (0.0f64, 0.0f64);
                        for (a, b) in r.iter().zip(r.iter().cycle().skip(1)) {
                            let (ax, ay, bx, by) = (a.x - o.x, a.y - o.y, b.x - o.x, b.y - o.y);
                            twice += ax * by - bx * ay;
                            terms += (ax * by).abs() + (bx * ay).abs();
                        }
                        // A coordinate that isn't finite gives no sum, but a place to lose all the same.
                        let rounding = 4.0 * f64::EPSILON * terms * r.len() as f64;
                        !twice.is_finite() || twice.abs() > rounding
                    })
                }),
                Geometry::MultiPoint(points) => !points.is_empty(),
                _ => true,
            };
            mesh.flat += usize::from(shaped);
            mesh.flat_seen += 1;
            continue;
        }
        let before = mesh.vertices;
        match &*g {
            Geometry::Polygon(polys) => {
                for rings in polys {
                    // Each ring open (no closing vertex), outer first then holes.
                    let mut open: Vec<Vec<(f64, f64)>> = rings
                        .iter()
                        // Drop a ring's closing vertex only when it repeats the first.
                        .map(|r| {
                            let n = if r.len() > 1 && r.first() == r.last() { r.len() - 1 } else { r.len() };
                            r.iter().take(n).map(|c| xy(*c)).collect::<Vec<_>>()
                        })
                        .collect();
                    // A degenerate outer ring drops the polygon (a hole mustn't become solid);
                    // degenerate holes are left out.
                    if open.first().is_none_or(|r| r.len() < 3) {
                        mesh.skipped += usize::from(open.iter().any(|r| !r.is_empty()));
                        continue;
                    }
                    mesh.holes_dropped += open.iter().skip(1).filter(|r| !r.is_empty() && r.len() < 3).count();
                    let mut k = 0;
                    open.retain(|r| {
                        k += 1;
                        k == 1 || r.len() >= 3
                    });
                    let Some(outer) = open.first() else { continue };
                    let n: usize = open.iter().map(Vec::len).sum();
                    let v = mesh.vertices;
                    for (x, y) in open.iter().flatten() {
                        mesh.vertex(*x, 0.0, -y, false)?;
                    }
                    for (x, y) in open.iter().flatten() {
                        mesh.vertex(*x, h, -y, false)?;
                    }
                    // Walls round every ring, holes included. The OBJ winding faces right of the
                    // ring's direction: outward for a counter-clockwise outer ring or a clockwise
                    // hole, so the other way round is flipped for STL.
                    let mut first = 0;
                    for (ri, r) in open.iter().enumerate() {
                        let m = r.len();
                        let counter_clockwise = ring_area(r) > 0.0;
                        let wall = orient(if counter_clockwise == (ri == 0) { Orient::Keep } else { Orient::Flip });
                        for i in 0..m {
                            let (a, b) = (first + i, first + (i + 1) % m);
                            mesh.face(Item::Quad([v + a, v + b, v + n + b, v + n + a], wall))?;
                        }
                        first += m;
                    }
                    // Caps as triangles (concave shapes and holes would fan wrongly as n-gons).
                    match rustgis_geom::triangulate::triangulate_reporting(outer, open.get(1..).unwrap_or(&[])) {
                        Some((tris, fanned)) => {
                            mesh.fanned += usize::from(fanned);
                            for [a, b, c] in tris {
                                mesh.face(Item::Tri([v + n + a, v + n + b, v + n + c], orient(Orient::Up)))?;
                                mesh.face(Item::Tri([v + c, v + b, v + a], orient(Orient::Down)))?;
                            }
                        }
                        None => {
                            let m = outer.len();
                            mesh.face(Item::Poly((0..m).map(|i| v + n + i).collect(), orient(Orient::Up)))?;
                            mesh.face(Item::Poly((0..m).rev().map(|i| v + i).collect(), orient(Orient::Down)))?;
                            mesh.fanned += 1;
                        }
                    }
                }
            }
            Geometry::Line(parts) => {
                for part in parts {
                    let n = part.len();
                    if n < 2 {
                        mesh.short_lines += usize::from(n == 1);
                        continue;
                    }
                    // A part with all its vertices in one place has no length to lose.
                    let long = part.first().is_some_and(|f| part.iter().any(|c| c != f));
                    mesh.lines += usize::from(long);
                    mesh.lines_seen += 1;
                    if !mesh.keep_lines {
                        continue;
                    }
                    let v = mesh.vertices;
                    for c in part {
                        let (x, y) = xy(*c);
                        mesh.vertex(x, h, -y, false)?;
                    }
                    mesh.face(Item::Polyline((0..n).map(|i| v + i).collect()))?;
                }
            }
            g @ (Geometry::Point(_) | Geometry::MultiPoint(_)) => {
                let pts: Vec<rustgis_geom::Coord> = match g {
                    Geometry::Point(c) => vec![*c],
                    Geometry::MultiPoint(c) => c.clone(),
                    _ => Vec::new(),
                };
                // Each point's cube is a twentieth as wide as it is tall.
                let r = (h * 0.05).max(1.0);
                for c in pts {
                    let (x, y) = xy(c);
                    let v = mesh.vertices;
                    for (dx, dz) in [(-r, -r), (r, -r), (r, r), (-r, r)] {
                        mesh.vertex(x + dx, 0.0, -y + dz, true)?;
                    }
                    for (dx, dz) in [(-r, -r), (r, -r), (r, r), (-r, r)] {
                        mesh.vertex(x + dx, h, -y + dz, false)?;
                    }
                    // The OBJ cube is wound inward, so STL flips every face.
                    for [a, b, c, d] in [[1, 2, 6, 5], [2, 3, 7, 6], [3, 4, 8, 7], [4, 1, 5, 8], [5, 6, 7, 8], [4, 3, 2, 1]] {
                        mesh.face(Item::Quad([v + a - 1, v + b - 1, v + c - 1, v + d - 1], orient(Orient::Flip)))?;
                    }
                }
            }
        }
        if mesh.vertices > before {
            s.constructions.count_feature(s.map().instance_id(), l, ft, &mut mesh.constructions);
        }
    }
    if mesh.vertices == 0 {
        if mesh.flat_seen > 0 && !mesh.keep_lines {
            return Err("nothing to export: every polygon and point has zero height, and STL holds solids, not flat sheets".into());
        }
        if mesh.lines_seen + mesh.short_lines > 0 && !mesh.keep_lines {
            return Err("nothing to export: STL holds polygons and points, not lines".into());
        }
        return Err("nothing to export".into());
    }
    Ok(mesh)
}

/// A ring's signed area (positive counter-clockwise).
fn ring_area(r: &[(f64, f64)]) -> f64 {
    let mut a = 0.0;
    for (i, p) in r.iter().enumerate() {
        let q = r.get((i + 1) % r.len()).unwrap_or(p);
        a += p.0 * q.1 - q.0 * p.1;
    }
    a / 2.0
}

/// A feature layer as Wavefront OBJ text, written for the file `out`.
fn obj_text(s: &mut Session, p: &Value, out: Output<'_>) -> Result<(Vec<u8>, Vec<rustgis_data::loss::Note>), String> {
    let mesh = layer_mesh(s, p, true, out)?;
    mesh_notices(s, &mesh);
    let l = s.layer_id(p).ok().and_then(|id| s.map().layer(id));
    let name = l.map(|l| l.name.replace(char::is_whitespace, "_")).unwrap_or_default();
    let too_large = || TOO_LARGE_3D.to_string();
    let obj = out.file_up_to(MAX_OBJ, too_large, |w| write_obj(w, &name, &mesh).map_err(|e| e.to_string()))?;
    Ok((obj, mesh.constructions.notes()))
}

/// `mesh` as the OBJ object `name`, written to `w` a line at a time.
fn write_obj(w: &mut dyn std::io::Write, name: &str, mesh: &Mesh) -> std::io::Result<()> {
    write!(w, "# {name} exported by RustGIS\no {name}\n")?;
    let ids = |v: &[usize]| v.iter().map(|i| (i + 1).to_string()).collect::<Vec<_>>().join(" ");
    for item in &mesh.items {
        match item {
            Item::Vertex([x, y, z], false) => writeln!(w, "v {x:.2} {y:.2} {z:.2}")?,
            Item::Vertex([x, y, z], true) => {
                if *y == 0.0 {
                    writeln!(w, "v {x:.2} 0 {z:.2}")?;
                } else {
                    writeln!(w, "v {x:.2} {y:.2} {z:.2}")?;
                }
            }
            Item::Tri(v, _) => writeln!(w, "f {}", ids(v))?,
            Item::Quad(v, _) => writeln!(w, "f {}", ids(v))?,
            Item::Poly(v, _) => writeln!(w, "f {}", ids(v))?,
            Item::Polyline(v) => writeln!(w, "l {}", ids(v))?,
        }
    }
    Ok(())
}

/// What an STL export left out or approximated.
struct StlReport {
    triangles: usize,
    /// Zero-area triangles skipped.
    degenerate: usize,
    /// Polylines dropped.
    lines: usize,
    /// Caps fanned from their first vertex.
    fanned: usize,
}

/// Most triangles in an STL file: 50 bytes each, within [`MAX_OBJ`].
const MAX_STL_TRIANGLES: usize = (MAX_OBJ - 84) / 50;

/// [`stl_bytes`] with a smaller triangle cap, to test the size guard.
#[cfg(test)]
pub(crate) fn stl_with_cap(s: &Session, p: &Value, cap: usize) -> Result<usize, String> {
    mesh_stl(&layer_mesh(s, p, false, Output::UNLIMITED)?, cap, Output::UNLIMITED).map(|(_, r)| r.triangles)
}

/// Says what a layer's mesh left out, or used in place of a feature's own value.
fn mesh_notices(s: &mut Session, mesh: &Mesh) {
    use rustgis_data::loss::LossCode;
    if mesh.skipped > 0 {
        s.notify_loss(
            LossCode::DroppedGeometry,
            format!("Skipped {} polygon(s) whose outer ring has fewer than 3 vertices", mesh.skipped).into(),
        );
    }
    if mesh.holes_dropped > 0 {
        s.notify_loss(LossCode::DroppedRing, format!("Dropped {} hole(s) with fewer than 3 vertices", mesh.holes_dropped).into());
    }
    if mesh.short_lines > 0 {
        s.notify_loss(LossCode::DroppedGeometry, format!("Skipped {} line part(s) with a single vertex", mesh.short_lines).into());
    }
    if let Some(note) = rustgis_data::unplaced_note("The 3D model", &mesh.layer, mesh.unplaced) {
        s.say(note);
    }
    if mesh.default_heights > 0 {
        s.notify(format!("{} feature(s) without a numeric height used the default height instead", mesh.default_heights), false);
    }
    // OBJ and STL alike: the caps the triangulator gave up on and the ones it could only fan.
    if mesh.fanned > 0 {
        s.notify(fanned_caps_note(mesh.fanned), false);
    }
}

/// The notice for `n` polygon caps finished as fans, in the 3D exports and the web scene: past the
/// triangulator's limits a cap is fanned over its outer ring (holes filled), and a ring it can't
/// cut an ear from is fanned as it stands; either can spill outside a concave shape.
pub(crate) fn fanned_caps_note(n: usize) -> String {
    format!(
        "{n} polygon cap(s) couldn't be triangulated exactly and are approximated by fans: holes may be filled, and concave parts may spill outside"
    )
}

/// A feature layer as binary STL, noting what it leaves out.
fn stl_bytes(s: &mut Session, p: &Value, out: Output<'_>) -> Result<(Vec<u8>, StlReport, Vec<rustgis_data::loss::Note>), String> {
    let mesh = layer_mesh(s, p, false, out)?;
    let (bytes, report) = mesh_stl(&mesh, MAX_STL_TRIANGLES, out)?;
    mesh_notices(s, &mesh);
    if mesh.flat > 0 {
        s.say(rustgis_data::loss::Note::loss(
            rustgis_data::loss::LossCode::DroppedFeature,
            format!("Left out {} polygon(s) and point(s) of zero height: STL holds solids, not flat sheets", mesh.flat),
        ));
    }
    if report.lines > 0 {
        s.say(rustgis_data::loss::Note::loss(
            rustgis_data::loss::LossCode::DroppedFeature,
            format!("STL holds triangles only: left out {} polyline(s)", report.lines),
        ));
    }
    if report.degenerate > 0 {
        s.notify(
            format!("Skipped {} zero-area triangle(s), such as edges too short to tell apart in 32-bit floats", report.degenerate),
            false,
        );
    }
    // Said on every export, as an assumed coordinate system is: STL can't record its unit.
    s.notify(
        "STL has no units: coordinates are metres east and north of the model's south-west corner and up from the features' base (below 0 for a negative height), in 32-bit floats",
        false,
    );
    Ok((bytes, report, mesh.constructions.notes()))
}

/// A mesh as binary STL: an 80-byte header, the triangle count, then per triangle a normal and
/// three vertices as little-endian f32 and a zero attribute. Written for the file `out`: it stops
/// at the first triangle kept that would pass its room.
fn mesh_stl(mesh: &Mesh, max_triangles: usize, out: Output<'_>) -> Result<(Vec<u8>, StlReport), String> {
    // The mesh is east, up and south; STL is written east, north and up, as slicers expect.
    let mut verts: Vec<[f64; 3]> =
        mesh.items.iter().filter_map(|it| if let Item::Vertex([x, y, z], _) = it { Some([*x, -*z, *y]) } else { None }).collect();
    // Point cubes reach past the layer's corner: start east and north at the model's own corner.
    let low = |k: usize| verts.iter().map(|v| v[k]).fold(f64::INFINITY, f64::min);
    let (x0, y0) = (low(0), low(1));
    for v in &mut verts {
        v[0] -= x0;
        v[1] -= y0;
    }
    let at = |n: usize| verts.get(n).copied();
    // Each triangle is written as it comes (50 bytes), and the count filled in at the end.
    let mut file = b"RustGIS binary STL, metres, Z up".to_vec();
    file.resize(84, 0);
    let mut count = 0usize;
    let mut degenerate = 0;
    let mut add = |ids: [usize; 3], orient: Orient| -> Result<(), String> {
        let (Some(a), Some(b), Some(c)) = (at(ids[0]), at(ids[1]), at(ids[2])) else {
            return Err("the 3D mesh refers to a missing vertex".into());
        };
        // The file stores f32: judge and orient the triangle as written.
        let [a, b, c] = [a, b, c].map(|v| v.map(|x| f64::from(x as f32)));
        if [a, b, c].iter().flatten().any(|x| !x.is_finite()) {
            return Err("a coordinate is too large for a 32-bit STL file".into());
        }
        let n = normal(a, b, c);
        let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        if len < 1e-9 {
            degenerate += 1;
            return Ok(());
        }
        let flip = match orient {
            Orient::Keep => false,
            Orient::Flip => true,
            Orient::Up => n[2] < 0.0,
            Orient::Down => n[2] > 0.0,
        };
        count += 1;
        if count > max_triangles || count > u32::MAX as usize {
            return Err("the STL file would be too large; export fewer features".into());
        }
        out.check(file.len() + 50)?;
        let (b, c, n) = if flip { (c, b, [-n[0], -n[1], -n[2]]) } else { (b, c, n) };
        for x in n {
            file.extend_from_slice(&((x / len) as f32).to_le_bytes());
        }
        for v in [a, b, c] {
            for x in v {
                file.extend_from_slice(&(x as f32).to_le_bytes());
            }
        }
        file.extend_from_slice(&0u16.to_le_bytes());
        Ok(())
    };
    for item in &mesh.items {
        match item {
            Item::Tri(v, o) => add(*v, *o)?,
            Item::Quad([a, b, c, d], o) => {
                add([*a, *b, *c], *o)?;
                add([*a, *c, *d], *o)?;
            }
            Item::Poly(v, o) => {
                if let Some(first) = v.first() {
                    for w in v.get(1..).unwrap_or(&[]).windows(2) {
                        if let [b, c] = w {
                            add([*first, *b, *c], *o)?;
                        }
                    }
                }
            }
            Item::Vertex(..) | Item::Polyline(_) => {}
        }
    }
    if count == 0 {
        return Err(if degenerate > 0 {
            "nothing to export: every triangle has zero area".into()
        } else {
            "nothing to export: the layer has no polygons or points".into()
        });
    }
    let n = u32::try_from(count).map_err(|_| "the STL file would be too large; export fewer features".to_string())?;
    if let Some(slot) = file.get_mut(80..84) {
        slot.copy_from_slice(&n.to_le_bytes());
    }
    let report = StlReport { triangles: count, degenerate, lines: mesh.lines, fanned: mesh.fanned };
    Ok((file, report))
}

/// The (unnormalised) normal of a triangle, counter-clockwise from the side it faces.
fn normal(a: [f64; 3], b: [f64; 3], c: [f64; 3]) -> [f64; 3] {
    let (u, v) = ([b[0] - a[0], b[1] - a[1], b[2] - a[2]], [c[0] - a[0], c[1] - a[1], c[2] - a[2]]);
    [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]]
}

/// The kinds of item [`item_bytes`] writes: (kind, extension, label).
pub const ITEMS: &[(&str, &str, &str)] = &[
    ("map", "rgismap", "RustGIS map file"),
    ("layer", "rgislyr", "RustGIS layer file"),
    ("styles", "rgisstyle", "RustGIS styles"),
    ("ramps", "rgisramp", "RustGIS colour ramps"),
    ("template", "rgistemplate", "RustGIS project template"),
    ("projectPackage", "rgispkg", "RustGIS project package"),
    ("fieldPackage", "rgisfield", "RustGIS field package"),
    ("mapPackage", "rgismpk", "RustGIS map package"),
    ("mobilePackage", "rgismpk", "RustGIS mobile map package"),
    ("gpPackage", "rgisgpk", "RustGIS results package"),
    ("task", "rgistask", "RustGIS task"),
    ("bookmarks", "rgisbookmarks", "RustGIS bookmarks"),
    ("obj", "obj", "Wavefront OBJ"),
    ("stl", "stl", "STL 3D model"),
    ("report", "rgisreport", "RustGIS report"),
    ("reportTemplate", "rgisrpttemplate", "RustGIS report template"),
    ("presentation", "rgispres", "RustGIS presentation"),
    ("notebook", "rgisnb", "RustGIS notebook"),
    ("jupyter", "ipynb", "Jupyter notebook"),
    ("dlPackage", "rgisdlpk", "RustGIS deep learning package"),
    ("hostedImagery", "zip", "Web map tiles"),
    ("webMap", "html", "Web map"),
    ("webLayer", "zip", "Web layer"),
    ("webStyle", "json", "Web style"),
    ("locator", "rgisloc", "Locator"),
    ("geodataService", "zip", "Geodata service"),
    ("webTool", "rgistool", "Web tool"),
    ("webScene", "gltf", "Web scene"),
    ("linkChart", "html", "Web link chart"),
    ("toneCurve", "acv", "Photoshop curves"),
    ("qgisStyle", "qml", "QGIS layer style"),
];

/// The command that saves an item of `kind` to a file in the background, for the kinds that hold
/// layers' features or are drawn, so grow with the project: the command, its parameters without
/// the path (the layer named by its id, as the active one may change while the file is asked for)
/// and a suggested file name. `None` for a small item. Refused as the command would refuse it where
/// that needs no work.
pub fn saved_by(s: &Session, kind: &str, p: &Value) -> Option<Result<(&'static str, Value, String), String>> {
    let command = match kind {
        "map" => "map.save",
        "layer" => "layer.save",
        "projectPackage" => "project.package",
        "mapPackage" | "mobilePackage" => "map.package",
        "gpPackage" => "gp.package",
        "hostedImagery" => "imagery.hostedImagery",
        "obj" | "stl" => "share.export3d",
        _ => return None,
    };
    let mut params = p.as_object().cloned().unwrap_or_default();
    params.remove("kind");
    let name = (|| {
        Ok::<_, String>(match kind {
            "map" => saved_map(s, p)?.name.clone(),
            "layer" if super::group_file::saves_group(p) => super::group_file::saved_name(s, p)?,
            "projectPackage" => s.project.name.clone(),
            "mapPackage" => s.map().name.clone(),
            "mobilePackage" => {
                params.insert("mobile".into(), json!(true));
                s.map().name.clone()
            }
            "gpPackage" if s.project.gp_history.is_empty() => return Err("no geoprocessing has been run yet".into()),
            "gpPackage" => "results".to_string(),
            _ => {
                let l = s.map().layer(s.layer_id(p)?).ok_or("no such layer")?;
                params.insert("layer".into(), json!(l.id));
                if kind == "hostedImagery" {
                    format!("{}_tiles", l.name)
                } else {
                    if command == "share.export3d" {
                        // Whatever name its file is given.
                        params.insert("format".into(), json!(kind));
                    }
                    l.name.clone()
                }
            }
        })
    })();
    let ext = ITEMS.iter().find(|i| i.0 == kind).map_or("json", |i| i.1);
    Some(name.map(|name| (command, Value::Object(params), format!("{}.{ext}", safe(&name)))))
}

/// What `command` with `p` would save now, told apart from another of the same name or id: its map,
/// its layer, or its groups and their layers. Empty for the project's own files, and for what isn't
/// there.
pub fn saves(s: &Session, command: &str, p: &Value) -> Vec<u64> {
    let layer = |id: u32| s.map().layer(id).map(|l| l.instance_id());
    match command {
        "map.save" => saved_map(s, p).map(|m| vec![m.instance_id()]).unwrap_or_default(),
        "layer.save" if super::group_file::saves_group(p) => super::group_file::saved_ids(s, p)
            .map(|(layers, groups)| {
                // A group read from a file is told by its id alone, one added since by its instance too.
                let instances = s.map().group_instances();
                let mut saved = vec![groups.len() as u64];
                saved.extend(groups.iter().flat_map(|g| [u64::from(*g), instances.get(g).copied().unwrap_or_default()]));
                saved.extend(layers.into_iter().filter_map(layer));
                saved
            })
            .unwrap_or_default(),
        "layer.save" | "share.export3d" | "imagery.hostedImagery" | "imagery.mesh" => {
            s.layer_id(p).ok().and_then(layer).into_iter().collect()
        }
        _ => Vec::new(),
    }
}

/// An item as file bytes, with a suggested file name.
pub fn item_bytes(s: &mut Session, kind: &str, p: &Value) -> Result<(String, Vec<u8>), String> {
    let (name, bytes, notes) = item_output(s, kind, p)?;
    for note in notes {
        s.say(note);
    }
    Ok((name, bytes))
}

/// Builds an item and returns construction-loss notes for publication only after delivery. In the
/// browser, where it is downloaded, it is stopped as it passes the room a download has.
pub fn item_output(s: &mut Session, kind: &str, p: &Value) -> Result<(String, Vec<u8>, rustgis_data::loss::Notes), String> {
    let what = ITEMS.iter().find(|i| i.0 == kind).map_or("the file", |i| i.2);
    let out = Output::here(s, what)?;
    item_output_within(s, kind, p, out)
}

/// [`item_output`] for the file `out` describes: a downloaded one is stopped as it passes its room.
fn item_output_within(
    s: &mut Session,
    kind: &str,
    p: &Value,
    out: Output<'_>,
) -> Result<(String, Vec<u8>, rustgis_data::loss::Notes), String> {
    let mut construction_notes: rustgis_data::loss::Notes = (match kind {
        "map" => {
            let m = saved_map(s, p)?;
            s.constructions.output_notes(m.layers.iter().map(|l| (m.instance_id(), l)))?
        }
        "layer" if super::group_file::saves_group(p) => super::group_file::construction_notes(s, p)?,
        "layer" => {
            let id = s.layer_id(p)?;
            s.constructions.export_notes(s.map().instance_id(), s.map().layer(id).ok_or("no such layer")?)?
        }
        "template" | "projectPackage" => s.construction_output_notes()?,
        "mobilePackage" if s.constructions.len > 0 => {
            let m = mobile_map(s.map().clone());
            s.constructions.output_notes(m.layers.iter().map(|l| (m.instance_id(), l)))?
        }
        "mapPackage" | "fieldPackage" => s.constructions.output_notes(s.map().layers.iter().map(|l| (s.map().instance_id(), l)))?,
        "gpPackage" => s.constructions.output_notes(gp_result_layers(s).into_iter().map(|(m, l)| (m.instance_id(), l)))?,
        _ => Vec::new(),
    })
    .into();
    let (name, bytes) = match kind {
        "map" => {
            let map = saved_map(s, p)?;
            crate::project::ensure_map_imports_complete(map)?;
            let map = embedded_map(map, &mut MAX_EMBED.clone());
            let held = |l: &rustgis_map::Layer, join: &rustgis_map::join::Join| {
                let read = super::join::reads_from(&map.layers, &s.project.tables, l, join).flatten();
                read.is_some_and(|id| map.layers.iter().any(|x| x.id == id))
            };
            construction_notes.extend(unsaved_joins(map.layers.iter(), held));
            construction_notes.extend(grads_linked("Save Map File", "the map file", map.layers.iter()).map(Note::plain));
            let name = map.name.clone();
            (name, durable_bytes_with(s, map, |map| crate::project::map_file_within(map, out))?)
        }
        "layer" if super::group_file::saves_group(p) => {
            let (name, bytes, linked) = super::group_file::output_within(s, p, out)?;
            construction_notes.extend(linked);
            (name, bytes)
        }
        "layer" => {
            let id = s.layer_id(p)?;
            let l = s.map().layer(id).ok_or("no such layer")?.clone();
            if l.dataset.source.as_deref().is_some_and(|source| source.starts_with("geolibre-pending:")) {
                return Err("this layer is still downloading; wait for it to finish before saving".into());
            }
            let layer = embed_layer(l, &mut MAX_EMBED.clone());
            construction_notes.extend(unsaved_joins(std::iter::once(&layer), |_, _| false));
            construction_notes.extend(grads_linked("Save Layer File", "the layer file", std::iter::once(&layer)).map(Note::plain));
            let name = layer.name.clone();
            (name, durable_bytes_with(s, layer, |layer| crate::project::layer_file_within(layer, out))?)
        }
        "toneCurve" => super::raster::curve_file(s, p)?,
        "qgisStyle" => {
            let (name, bytes, notes) = super::qgis::style_file(s, p, out)?;
            construction_notes.extend(notes);
            (name, bytes)
        }
        "styles" => {
            if s.project.styles.is_empty() {
                return Err("the project has no styles; make one with New Style".into());
            }
            ("styles".to_string(), crate::project::style_file_within(&s.project.styles, out)?)
        }
        "ramps" => {
            if s.project.ramps.is_empty() {
                return Err("the project has no custom colour ramps; add some with Add Color Ramp File".into());
            }
            ("ramps".to_string(), out.json(&s.project.ramps)?)
        }
        "template" => {
            s.project.ensure_imports_complete()?;
            // A template keeps no rows, of layers or of tables.
            construction_notes.extend(unsaved_joins(s.project.maps.iter().flat_map(|m| &m.layers), |_, _| false));
            let (mut t, TemplateLosses { label_moves, offline_areas, archived_edits, source_references }) = template(&s.project);
            if let Some(n) = ps(p, "name").map(str::trim).filter(|n| !n.is_empty()) {
                t.name = super::within("name", "a template's name", n, 200)?;
            }
            let name = t.name.clone();
            let bytes = durable_bytes_with(s, t, |t| out.json(t))?;
            if source_references > 0 {
                s.notify(format!("{source_references} data source reference(s) left out of the template, which keeps no features"), false);
            }
            if label_moves > 0 {
                s.notify(format!("{label_moves} saved label move(s) left out of the template, which keeps no features"), false);
            }
            if offline_areas > 0 {
                s.notify(format!("{offline_areas} offline area(s) left out of the template, which keeps no features"), false);
            }
            if archived_edits > 0 {
                s.notify(format!("{archived_edits} archived edit record(s) left out of the template, which keeps no features"), false);
            }
            (name, bytes)
        }
        "projectPackage" => (s.project.name.clone(), package_project(s, &mut construction_notes, out)?),
        "fieldPackage" => {
            let (name, bytes, notes) = super::field::package_output_within(s, p, out)?;
            construction_notes.extend(notes);
            (name, bytes)
        }
        "mapPackage" | "mobilePackage" => {
            let tol = f(p, "tolerance").unwrap_or(0.001).clamp(0.0, 1.0);
            (s.map().name.clone(), package_map(s, kind == "mobilePackage", tol, &mut construction_notes, out)?)
        }
        "gpPackage" => ("results".to_string(), package_gp(s, out)?),
        "bookmarks" => (format!("{} bookmarks", s.map().name), super::navigate::bookmarks_file(s.map())?),
        "task" => {
            let t = task_mut(s, p)?;
            let name = t.name.clone();
            let (bytes, report) = crate::durable::output(t, None, |t| task_json(t, out))?;
            crate::durable::notify(s, &report);
            (name, bytes)
        }
        "obj" => {
            let id = s.layer_id(p)?;
            let name = s.map().layer(id).map(|l| l.name.clone()).unwrap_or_default();
            let (bytes, notes) = obj_text(s, p, out)?;
            construction_notes = notes.into();
            (name, bytes)
        }
        "stl" => {
            let id = s.layer_id(p)?;
            let name = s.map().layer(id).map(|l| l.name.clone()).unwrap_or_default();
            let (bytes, _, notes) = stl_bytes(s, p, out)?;
            construction_notes = notes.into();
            (name, bytes)
        }
        "report" | "reportTemplate" => {
            let i = super::report::index(s, p)?;
            let name = s.project.reports.get(i).map(|r| r.name.clone()).unwrap_or_default();
            (name, super::report::report_within(s, i, kind == "reportTemplate", out)?)
        }
        "presentation" => {
            let i = super::presentation::index(s, p)?;
            let name = s.project.presentations.get(i).map(|r| r.name.clone()).unwrap_or_default();
            (name, super::presentation::presentation_within(s, i, out)?)
        }
        "notebook" | "jupyter" => {
            let i = super::notebook::index(s, p)?;
            let name = s.project.notebooks.get(i).map(|r| r.name.clone()).unwrap_or_default();
            (name, super::notebook::notebook_within(s, i, kind == "jupyter", out)?)
        }
        "dlPackage" => {
            let name = match ps(p, "model") {
                Some(n) => n.to_string(),
                None => s.project.dl_models.last().map(|m| m.name.clone()).ok_or("train a model first")?,
            };
            (name.clone(), super::deeplearning::package_within(s, &json!({"model": name}), out)?)
        }
        "hostedImagery" => {
            let name = super::given_layer_name(s.map(), p, "layer")?.unwrap_or("tiles").to_string();
            (format!("{name}_tiles"), super::deeplearning::hosted_within(s, p, out)?.0)
        }
        k if super::sharing::KINDS.iter().any(|x| x.0 == k) => {
            let (name, bytes, _, notes) = super::sharing::share_output(s, k, p, out)?;
            construction_notes = notes.into();
            super::sharing::note_label_classes(s, k, p);
            super::sharing::note_export(s, k, p, &name);
            (name, bytes)
        }
        k => return Err(format!("unknown item '{k}'")),
    };
    // A small file's writer, such as the bookmarks', takes no limit.
    out.check(bytes.len())?;
    let ext = ITEMS.iter().find(|i| i.0 == kind).map_or("json", |i| i.1);
    Ok((format!("{}.{ext}", safe(&name)), bytes, construction_notes))
}

/// The work of a command that saves an item holding layers' features, which grows with them: made
/// from a copy of the session ([`super::exports::copied_export`]).
fn item_work(s: &Session, kind: &'static str, p: &Value) -> Result<super::exports::Work, String> {
    super::exports::copied_export(s, p, &[], move |s, p, out| {
        let (_, bytes, notes) = item_output_within(s, kind, p, out)?;
        let answer = json!({"path": out.path, "bytes": bytes.len()});
        Ok(super::exports::Made { notes, ..super::exports::Made::new(bytes, answer) })
    })
}

/// Writes a small item (one of the project's lists or documents, without layers' features) to
/// `path`, or downloads it in the browser, as `command`. It is made where the command runs.
pub(crate) fn save_item(s: &mut Session, command: &str, kind: &str, p: &Value) -> CmdResult {
    super::exports::file_command(s, command, p, |s, out| {
        let (_, bytes, notes) = item_output_within(s, kind, p, out)?;
        let answer = json!({"path": out.path, "bytes": bytes.len()});
        Ok(super::exports::Made { notes, ..super::exports::Made::new(bytes, answer) })
    })
}

/// Serializes an item through its document writer, after the same durable-field transaction.
pub(crate) fn durable_bytes_with<T: crate::durable::Durable>(
    s: &mut Session,
    value: T,
    write: impl FnOnce(&T) -> Result<Vec<u8>, String>,
) -> Result<Vec<u8>, String> {
    let (bytes, report) = crate::durable::output_owned(value, write)?;
    crate::durable::notify(s, &report);
    Ok(bytes)
}

/// Decodes the same data-before-text choice without opening a path. `text` is lent, not copied:
/// every save asks each capability check about it.
pub(crate) fn inline_text(p: &Value) -> Result<Option<Cow<'_, str>>, String> {
    inline_text_within(p, max_file(), rustgis_data::zip::MAX_TOTAL)
}

/// [`inline_text`] with the sizes given: `limit` for the text, or for the base64 of `data`, and
/// `inflated` for what a package inflates to (at most [`rustgis_data::zip::MAX_TOTAL`]).
/// [`inline_text`] passes this computer's file limit and the zip limit; the project walk passes its
/// own budget for both.
pub(crate) fn inline_text_within(p: &Value, limit: u64, inflated: usize) -> Result<Option<Cow<'_, str>>, String> {
    inline_text_within_counted(p, limit, inflated).map(|opt| opt.map(|(text, _)| text)).map_err(InlineTextError::into_message)
}

/// [`inline_text_within`] returning both the decoded text and the total bytes inflated across all
/// matching package members (or the decoded text length for plain base64/text payloads).
pub(crate) fn inline_text_within_counted(p: &Value, limit: u64, inflated: usize) -> Result<Option<(Cow<'_, str>, u64)>, InlineTextError> {
    if let Some(d) = ps(p, "data") {
        use base64::Engine;
        let trimmed = d.trim();
        if trimmed.len() as u64 > limit.div_ceil(3).saturating_mul(4) {
            return Err(InlineTextError::Budget(too_large()));
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(trimmed)
            .map_err(|_| InlineTextError::Invalid("data must be base64".into()))?;
        if bytes.starts_with(b"PK") {
            return package_text_within_counted(&bytes, inflated.min(rustgis_data::zip::MAX_TOTAL))
                .map(|(t, total)| Some((t.into(), total)));
        }
        if bytes.len() as u64 > limit {
            return Err(InlineTextError::Budget(too_large()));
        }
        let text = String::from_utf8(bytes).map_err(|_| InlineTextError::Invalid("not a RustGIS file".into()))?;
        let len = text.len() as u64;
        return Ok(Some((text.into(), len)));
    }
    match ps(p, "text") {
        Some(t) if t.len() as u64 <= limit => Ok(Some((t.into(), t.len() as u64))),
        Some(_) => Err(InlineTextError::Budget(too_large())),
        None => Ok(None),
    }
}

/// Saved map files accept a string name, otherwise the active map.
fn saved_map<'a>(input: &'a impl super::InputSource, p: &Value) -> Result<&'a Map, String> {
    let context = input.input_context();
    let s = &context;
    match ps(p, "map") {
        Some(n) => s.project.maps.iter().find(|m| m.name.eq_ignore_ascii_case(n)).ok_or_else(|| format!("no map '{n}'")),
        None => Ok(s.map()),
    }
}
/// Binds the saved map's layers before optional raster embedding.
fn map_save_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    let m = saved_map(input, p)?;
    {
        let mut inputs = super::Inputs::layers(m.layers.iter().map(|l| (m, l)));
        inputs.maps.push(m.instance_id());
        Ok(inputs)
    }
}
/// Packages consume the active map and all raster paths before mobile filtering.
fn map_package_inputs(input: &super::InputContext<'_>, _: &Value) -> Result<super::Inputs, String> {
    let s = input;
    let m = s.map();
    {
        let mut inputs = super::Inputs::layers(m.layers.iter().map(|l| (m, l)));
        inputs.maps.push(m.instance_id());
        Ok(inputs)
    }
}
/// Exact-case output names, with the first feature layer in project order for each name.
fn gp_result_layers(input: &impl super::InputSource) -> Vec<(&Map, &Layer)> {
    let context = input.input_context();
    let s = &context;
    let mut seen = std::collections::HashSet::new();
    s.project
        .gp_history
        .iter()
        .filter(|r| r.ok)
        .flat_map(|r| &r.outputs)
        .flat_map(|name| {
            s.project.maps.iter().flat_map(move |m| m.layers.iter().filter(move |l| !l.is_raster() && l.name == *name).map(move |l| (m, l)))
        })
        .filter(|(_, l)| seen.insert(l.name.clone()))
        .collect()
}
/// Binds only the exact-case, first project result layers emitted by the package iterator.
fn gp_package_inputs(input: &super::InputContext<'_>, _: &Value) -> Result<super::Inputs, String> {
    Ok(super::Inputs::layers(gp_result_layers(input)))
}

/// Whole-project exports own all exported map/layer/table identities, unlike unrelated commands.
pub(crate) fn project_inputs(input: &super::InputContext<'_>, _: &Value) -> Result<super::Inputs, String> {
    let s = input;
    let mut inputs = super::Inputs::layers(s.project.maps.iter().flat_map(|m| m.layers.iter().map(move |l| (m, l))));
    inputs.maps.extend(s.project.maps.iter().map(|m| m.instance_id()));
    inputs.tables.extend(s.project.tables.iter().map(|t| t.id));
    Ok(inputs)
}

#[cfg(test)]
mod local_style_tests {
    use super::*;

    #[test]
    fn packages_name_local_style_files_left_outside_and_web_styles_need_no_notice() {
        let mut map = Map::new("Map");
        map.tiles.push(rustgis_map::tiles::TileLayer::new("Local style", rustgis_map::tiles::TileKind::Style, "/data/maps/style.json"));
        let notice = left_linked("Package Project", [&map]).unwrap();
        assert!(notice.contains("1 layer(s)"), "{notice}");
        assert!(notice.contains("Local style"), "{notice}");
        let paths = map.file_paths_mut();
        assert_eq!(paths.len(), 1);
        assert_eq!(paths[0].0, "/data/maps/style.json");
        map.tiles[0].url = "https://example.test/style.json".into();
        assert!(left_linked("Package Project", [&map]).is_none());
    }
}

#[cfg(test)]
mod simplify_rows_tests {
    use super::*;
    use rustgis_data::{Coord, Feature, Features, Geometry, Shape, Zm, ZmDrops};

    /// A mobile package's rows, simplified a piece of storage at a time, are what simplifying and
    /// writing each in turn gave, with the same notes: over a layer of several pieces, with heights
    /// on some lines, rows without a geometry, and lines Simplify leaves as they are.
    #[test]
    fn rows_simplified_together_are_those_simplified_one_at_a_time() {
        let line = |i: usize| {
            Geometry::Line(vec![
                (0..50).map(|v| Coord::new(10.0 + v as f64 * 1e-4, 45.0 + (i % 97) as f64 * 1e-3 + ((v * 7) % 5) as f64 * 1e-6)).collect(),
            ])
        };
        let rows: Vec<Feature> = (0..9_000usize)
            .map(|i| {
                let shape = match i % 5 {
                    0 => None,
                    1 => Some(Shape::with_zm(line(i), Zm::new(Some((0..50).map(|v| v as f64).collect()), None).unwrap()).unwrap()),
                    // Two vertices: nothing to simplify.
                    2 => Some(Shape::flat(Geometry::Line(vec![vec![Coord::new(10.0, 45.0), Coord::new(10.1, 45.0)]]))),
                    _ => Some(Shape::flat(line(i))),
                };
                Feature::with_shape(i as u64 + 1, shape, vec![rustgis_data::Value::Int(i as i64)])
            })
            .collect();
        let tol = 1e-5;
        let mut want = Features::from(rows.clone());
        let mut want_notes = rustgis_analysis::SimplifyNotes::default();
        for row in 0..want.len() {
            let Some(g) = want.geometry(row) else { continue };
            let zm = want.zm(row);
            let (simple, said) = rustgis_analysis::simplify_shape(&g, zm.as_deref(), tol * 111_320.0, "Mobile map package").unwrap();
            want_notes.add(&said);
            want.set_shape(row, simple, &mut ZmDrops::default());
        }
        let mut got = Features::from(rows.clone());
        let mut notes = rustgis_analysis::SimplifyNotes::default();
        simplify_rows(&mut got, tol, &mut notes).unwrap();
        assert_eq!(notes, want_notes);
        assert_eq!(got.to_rows(), want.to_rows());
        assert_ne!(got.to_rows(), rows, "simplified");
    }
}
