//! Analyze tab: geoprocessing environments, models, scripts, tool galleries, raster functions
//! and the workflows (suitability, visibility, lines of sight, interpolation, network routes,
//! neighbourhoods, simulation, data profiles, exploration, similarity and format conversion).

use std::collections::HashMap;

use rustgis_analysis::{network, rasterops};
use rustgis_data::error::{ErrorCode, Fail};
use rustgis_data::raster::{Crs, Raster};
use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as Attr, ValueRef};
use rustgis_geom::{Coord, Extent};
use serde_json::{Value, json};

use super::{b, f, field_param, ps};
use crate::project::{Model, ModelStep};
use crate::{CmdResult, CommandSpec as C, OffTheWindow, OnACopy, Session};

#[cfg(target_arch = "wasm32")]
use super::reads::{no_read as prepare_model, no_read as prepare_script};

#[cfg(not(target_arch = "wasm32"))]
fn prepare_model(s: &mut Session, p: &Value, ctx: super::reads::ReadContext) -> Result<super::reads::Preparation, String> {
    // Scoped callers keep their admitted session: the copy has native authority.
    Ok(ctx.native.then(|| ahead_on_copy(s, ctx.command, p)).into())
}

#[cfg(not(target_arch = "wasm32"))]
fn prepare_script(s: &mut Session, p: &Value, ctx: super::reads::ReadContext) -> Result<super::reads::Preparation, String> {
    script_ahead(s, p, ctx.native).map(Into::into)
}

/// Registers workflow and raster commands with the parameter help used by command clients.
pub fn commands() -> Vec<C> {
    vec![
        C::new("gp.env", "Environments", "Analyze › Geoprocessing", environments).inputs(environment_inputs).roles(&[]).effects(crate::policy::Effects::NONE)
            .on_a_copy(OnACopy::UnlessItTouchesFiles)
            .params(
            r#"{"extent"?: "view"|"full"|layer name|[minLon, minLat, maxLon, maxLat]|null, "crs"?: projected coordinate system ("EPSG:32616") rasters are made in|null (none: the layer's projected system, else degrees), "cellSize"?: in degrees, or in the units of the crs when one is set|null}"#,
        ),
        // A setting of the whole process, not of the project: no undo step, and `Reserved`, so the
        // assistant asks first and agents, plugins and imported items can't change it.
        C::new("gp.threads", "Threads", "Analyze › Geoprocessing", threads).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Reserved)).view().params(
            r#"{"threads"?: the most threads one piece of work uses, 1–1024, for the whole process and not saved with the project (null: the default, the cores up to 16); without it, the setting is only said}"#,
        ),
        C::new("gp.readBudget", "Whole-Read Memory", "Settings › Performance", read_budget).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Reserved)).view().params(
            r#"{"mib"?: whole-read cap in MiB for the process (null: Automatic, a quarter of the memory up to 4 GiB), given up to three-quarters of the memory less what RustGIS holds and no more than is free (a cap of 256 MiB or less in full), with a notice when less; without it, reports the setting and current budget in bytes}"#,
        ),
        C::new("gp.gallery", "Tool Gallery", "Analyze › Portal", gallery).roles(&[]).effects(crate::policy::Effects::NONE).view().params(r#"{"kind": "ready"|"feature"|"raster"}"#),
        C::new("model.new", "Model Designer", "Analyze › Geoprocessing", new_model).roles(&[crate::ParamRole { key: "steps", role: crate::Role::ModelSteps }, crate::ParamRole { key: "graph", role: crate::Role::ModelGraph }]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Reserved).with(crate::policy::Effect::Files)).params(
            r#"{"name"?: string, "graph"?: {"nodes": [{"id", "kind": "input"|"tool"|"output", "x", "y" (optional), an input's "layer", a tool's "tool" and "params", an output's "name"}], "edges": [{"from", "fromPort": "out", "to", "toPort": a tool's layer parameter | "in" (output)}]}, "steps"?: [{"tool": id, "params": {…, "%1" for step 1's output}}], "fromHistory"?: bool, "imported"?: bool (from a file: its tools may not touch files)}"#,
        ),
        C::new("model.save", "Save Model", "Analyze › Geoprocessing", save_model).roles(&[crate::ParamRole { key: "graph", role: crate::Role::ModelGraph }]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Reserved))
            .params(r#"{"name": model (made if new), "graph": graph (as model.new), "rename"?: new name, "imported"?: bool (from a file: its tools may not touch files; a model from a file stays one)}"#),
        C::new("model.run", "Run Model", "Analyze › Geoprocessing", run_model).roles(&[crate::ParamRole { key: "graph", role: crate::Role::ModelGraph }]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Automation))
            .on_a_copy(OnACopy::Yes)
            .read_ahead("Run Model", false, prepare_model)
            .params(r#"{"name"?: model (default: the last), "graph"?: run this graph instead (as model.new)}"#),
        C::new("model.validate", "Validate Model", "Analyze › Geoprocessing", |s, p| {
            let (_, g, _) = model_graph(s, p)?;
            note_passed_graph(s, p);
            let problems = crate::model::validate(s, &g);
            // What the model does that it may not mean, which doesn't keep it from running.
            let warnings = crate::model::warnings(&g);
            Ok(json!({"ok": problems.is_empty(), "problems": problems, "warnings": warnings}))
        }).roles(&[crate::ParamRole { key: "graph", role: crate::Role::ModelGraph }]).effects(crate::policy::Effects::NONE)
        .view()
        .params(r#"{"name"?: model (default: the last), "graph"?: graph}"#),
        C::new("model.script", "Model to Script", "Analyze › Geoprocessing", model_script).roles(&[crate::ParamRole { key: "graph", role: crate::Role::ModelGraph }]).effects(crate::policy::Effects::NONE)
            .view()
            .params(r#"{"name"?: model to write as Script pane lines, one gp.run per tool, running nothing; not one saved as steps or from a file (default: the last), "graph"?: write this graph instead}"#),
        C::new("model.export", "Export Model", "Analyze › Geoprocessing", export_model).roles(&[crate::ParamRole { key: "graph", role: crate::Role::ModelGraph }]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
            .view()
            .params(r#"{"name"?: model (default: the last), "graph"?: export this graph instead, "path"?: "*.model.json" (else the file's text is returned)}"#),
        C::new("model.remove", "Delete Model", "Browser", |s, p| {
            let n = ps(p, "name").ok_or("name is required")?;
            let before = s.project.models.len();
            s.project.models.retain(|m| !m.name.eq_ignore_ascii_case(n));
            s.project.model_revisions.retain(|(name, _)| !name.eq_ignore_ascii_case(n));
            s.trusted_models.remove(&n.to_ascii_lowercase());
            if s.project.models.len() == before { Err(format!("no model '{n}'")) } else { Ok(Value::Null) }
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .params(r#"{"name": model}"#),
        C::new("script.run", "Run Script", "Analyze › Geoprocessing", run_script).roles(&[crate::ParamRole { key: "script", role: crate::Role::Script }]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Automation))
            .read_ahead("Run Script", true, prepare_script)
            .params(r#"{"script": "one command per line: id {json}; # comments"}"#),
        C::new("raster.function", "Raster Functions", "Analyze › Raster", raster_function).inputs(function_inputs).roles(&[]).effects(crate::policy::Effects::NONE)
            .raster("Raster Functions", function_work)
            .params(
            r#"{"layer": raster name|id, "function": "slope"|"aspect"|"hillshade"|"ndvi"|"bandMath"|"remap"|"threshold"|"resample", "units"?: "degrees"|"percent" (slope only; default degrees; percent is 100 × tan(angle in radians)), "method"?: "planar"|"ground" (slope, aspect, hillshade; default planar; ground scales each row's cell size by the Mercator ground scale at its row centre on Mercator DEMs), "computeEdges"?: bool (slope, aspect, hillshade; default true: a cell beside no-data takes the centre height for each missing neighbour and one on the raster's edge the clamped edge's, and a notice counts them; false leaves such cells without a value, as gdaldem does by default), "band"?: 1-based, "expression"?: "(b4-b3)/(b4+b3)" (bandMath's own raster calculator, not the field expression language: bands, functions, comparisons, con/setnull/isnull/nodata, 'layer', 'layer'.b2), "resampling"?: "nearest"|"bilinear"|"cubic"|"average"|"mode" (bandMath: how other layers on a different grid or coordinate system are resampled onto layer's grid; default nearest for integer rasters, bilinear otherwise), "ranges"?: [[lo, hi, value]] (lo inclusive, hi exclusive; [21, 22, 1] maps integer class 21 to 1), "value"?: number, "keep"?: bool (remap: keep unmatched cells), "nir"?, "red"?: band numbers (ndvi; default 4 and 3), "azimuth"?, "altitude"?, "zFactor"?, "target"?: raster (resample onto its grid), "name"?: output, "ran"?: (internal: a raster the app has worked out)}"#,
        ),
        C::new("raster.functionChain", "Function Editor", "Analyze › Raster", function_chain).inputs(chain_inputs).roles(&[]).effects(crate::policy::Effects::NONE)
            .raster("Function Editor", function_chain_work)
            .params(r#"{"layer": raster name|id, "steps": [{"function", "id"?: step output name (unique in chain), "input"?: earlier step id|raster name|id (default: previous step's output, or layer for step 1), … (as raster.function; slope units: "degrees" (default) or "percent"; terrain method: "planar" (default) or "ground"; "computeEdges": false leaves cells beside no-data or the raster's edge empty; bandMath quoted names resolve to earlier step ids before raster layers)}], "name"?: output, "ran"?: (internal: a raster the app has worked out)}"#),
        C::new("analysis.suitability", "Suitability Modeler", "Analyze › Workflows", suitability).inputs(suitability_inputs).roles(&[]).effects(crate::policy::Effects::NONE)
            .raster("Suitability Modeler", suitability_work)
            .params(
            r#"{"criteria": [{"layer": raster name|id, "band"?: 1-based, "ranges": [[lo, hi, score]] (lo inclusive, hi exclusive; [21, 22, 1] scores integer class 21 as 1), "weight": number}], "name"?: output, "ran"?: (internal: a raster the app has worked out)}"#,
        ),
        C::new("analysis.viewshed", "Visibility Analysis", "Analyze › Workflows", viewshed).roles(&[]).effects(crate::policy::Effects::NONE)
            .raster("Viewshed", viewshed_work)
            .params(r#"{"layer": elevation raster name|id, "lon", "lat", "band"?: 1-based, "height"?: observer metres, 0 to 10,000 (default 1.7), "radius"?: metres (default: the whole raster), "heights"?: "bilinear" (default) | "nearest" (the ground along each ray), "name"?: output, "ran"?: (internal: a viewshed the app has worked out)}"#),
        C::new("analysis.lineOfSight", "Line Of Sight", "Analyze › Workflows", line_of_sight)
            .read_ahead("Line Of Sight", true, |s, p, _| Ok(line_of_sight_ahead(s, p).into()))
            .roles(&[])
            .effects(crate::policy::Effects::NONE)
            .params(
            r#"{"layer": elevation raster name|id, "from": [lon, lat], "to": [lon, lat], "band"?: 1-based, "observerHeight"?: m, "targetHeight"?: m, "name"?: output}"#,
        ),
        C::new("analysis.interpolate", "Geostatistical Wizard", "Analyze › Workflows", interpolate).roles(&[]).effects(crate::policy::Effects::NONE)
            .raster("Interpolate (IDW)", interpolate_work)
            .params(
            r#"{"layer": points, "field": numeric field, "crs"?: projected coordinate system ("EPSG:32616") to make it in (default the environment's, else the layer's projected system, else degrees; "EPSG:4326" for degrees), "cellSize"?: in degrees, or in the units of the crs, "power"?: 0.5 to 10 (default 2: a value outside is set to the nearer end, with a notice), "neighbors"?: whole number 1 to 32 (default 12: above 32 is capped at 32, with a notice), "name"?: output, "ran"?: (internal: a surface the app has worked out)}"#,
        ),
        C::new("analysis.route", "Network Analysis", "Analyze › Workflows", route)
            .roles(&[])
            .effects(crate::policy::Effects::NONE)
            .on_a_copy(OnACopy::UnlessItTouchesFiles)
            .scoped_read(crate::ScopedRead::Native)
            .read_ahead("Network Analysis", true, |s, p, _| route_ahead(s, p).map(Into::into))
            .params(
                r#"{"layer": line network, "from": [lon, lat], "to": [lon, lat], "costField"?: field, "connect"?: "Any vertex" (default) | "Line ends" (lines join only where both end), "levelField"?: field (each line's level, 0 when empty: lines at different levels join only where both end), "snapDistance"?: metres, "name"?: output}"#,
            ),
        C::new("analysis.neighborhood", "Neighborhood Explorer", "Analyze › Workflows", neighborhood).roles(&[]).effects(crate::policy::Effects::NONE)
            .view()
            .params(r#"{"lon", "lat", "radius": metres, "layers"?: [names], "select"?: bool}"#),
        C::new("analysis.simulate", "Simulation", "Analyze › Workflows", simulate).roles(&[]).effects(crate::policy::Effects::NONE)
            .on_a_copy(OnACopy::UnlessItTouchesFiles)
            .scoped_read(crate::ScopedRead::Native)
            .read_ahead("Simulation", true, |s, p, _| simulate_ahead(s, p).map(Into::into))
            .params(
            r#"{"layer": polygons, "count"?: points per polygon (default 100: above 100000 is capped at 100000, with a notice), "seed"?: number, "field"?: numeric field (count per polygon from it, scaled by "rate", also at most 100000), "rate"?: number, "name"?: output}"#,
        ),
        C::new("data.profile", "Data Engineering", "Analyze › Workflows", |s, p| rows_read(s, "data.profile", p, profile_rows))
        .scoped_read(crate::ScopedRead::Native)
        .read_ahead("Data Engineering", true, |s, p, _| Ok(rows_ahead(s, "data.profile", "Data Engineering", p, profile_rows).into()))
        .roles(&[]).effects(crate::policy::Effects::NONE)
        .view()
        .params(r#"{"layer"?} → a notice when a numeric field's min, max and mean leave out values that aren't finite numbers: NaN, infinity, or text that isn't a number"#),
        C::new("data.explore", "Exploratory Analysis", "Analyze › Workflows", |s, p| rows_read(s, "data.explore", p, explore_rows))
            .scoped_read(crate::ScopedRead::Native)
            .read_ahead("Exploratory Analysis", true, |s, p, _| Ok(rows_ahead(s, "data.explore", "Exploratory Analysis", p, explore_rows).into()))
            .roles(&[]).effects(crate::policy::Effects::NONE)
            .view()
            .params(r#"{"layer"?, "fields"?: [numeric fields], "bins"?: number} → only the features the layer's definition query keeps, reporting rows, definitionQuery and hiddenByQuery (and a notice when rows are left out, or values that aren't finite numbers: NaN, infinity, or text that isn't a number)"#),
        C::new("data.similar", "Embeddings", "Analyze › Workflows", super::similar::run).roles(&[]).effects(crate::policy::Effects::NONE)
            .on_a_copy(OnACopy::UnlessItTouchesFiles)
            .scoped_read(crate::ScopedRead::Native)
            .read_ahead("Find Similar", true, |s, p, _| Ok(super::similar::ahead(s, p).into()))
            .params(r#"{"layer"?, "row"?: number (zero-based whole number; selected feature when omitted or null), "fields"?: [numeric fields], "count"?: number (whole number 1 to 1000; default 10), "select"?: bool}"#),
        C::new("data.convert", "Data Interop", "Analyze › Workflows", convert).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
            .export("Data Interop", convert_work)
            .view()
            .params(r#"{"layer"?, "format": "geojson"|"csv"|"kml"|"gpx"|"wkt", "path"?: file (the text is returned without one), "nameField"?: field}"#),
    ]
}

/// A value a numeric field's statistics leave out, by the rule of `table.statistics`' `skipped`:
/// NaN, infinity or text that isn't a number. Blank text is empty, as null is. A profile counts by
/// the same rule (`profile_fields` in the analysis crate): the two must stay the same.
fn left_out(v: ValueRef<'_>) -> bool {
    v.as_f64().is_none() && !v.is_null() && !super::table_stats::is_empty_text(v)
}

/// What Data Engineering or Exploratory Analysis found in a layer's rows, and what it says as it
/// lands: each notice with the loss it reports, if any.
struct RowsRead {
    answer: Value,
    notices: Vec<(Option<rustgis_data::loss::LossCode>, crate::notice_text::NoticeText)>,
    /// How the features looked at are said of a layer read in place, which holds only a part.
    checked: super::select::Checked,
}

/// Works out one of the two from a layer by itself, with progress and Cancel.
type RowsWork = fn(&rustgis_map::Layer, &Value) -> Result<RowsRead, String>;

/// One of the two made ahead: the layer it read, whose rows are shared with the map's, not copied,
/// and what it was asked.
struct RowsAhead {
    layer: rustgis_map::Layer,
    asked: Value,
    read: Result<RowsRead, String>,
    /// Keeps the rows in Undo's memory budget while the read holds them.
    _retained: crate::undo_memory::ReadRows,
}

/// The feature layer `p` names.
fn feature_layer<'a>(s: &'a Session, p: &Value) -> Result<&'a rustgis_map::Layer, String> {
    let l = s.map().layer(s.layer_id(p)?).ok_or("no such layer")?;
    if l.is_raster() { Err("this works on feature layers".into()) } else { Ok(l) }
}

/// The read `command` makes before it runs in the desktop app: on a thread of its own, with
/// progress and Cancel. A request that is wrong gives nothing: the command says why.
fn rows_ahead(s: &Session, command: &'static str, name: &'static str, p: &Value, work: RowsWork) -> Option<super::reads::ReadWork> {
    let layer = feature_layer(s, p).ok()?.clone();
    let retained = s.undo_memory.readers().retain(layer.dataset.features.pieces().collect());
    let p = p.clone();
    Some(super::reads::ahead(name, format!("{command}:{}", layer.id), move || {
        let read = work(&layer, &p);
        RowsAhead { layer, asked: p, read, _retained: retained }
    }))
}

/// Answers `command` with the read made ahead ([`rows_ahead`]), which the pane, MCP and the
/// Assistant ask for. Called any other way it reads the rows here, on the caller's thread: the
/// command line and Python have no window, the browser no thread, and a task, a notebook or a plugin
/// runs its commands in order (#5670).
fn rows_read(s: &mut Session, command: &'static str, p: &Value, work: RowsWork) -> CmdResult {
    let id = feature_layer(s, p)?.id;
    let ahead = super::reads::take::<RowsAhead>(s, &format!("{command}:{id}"));
    let l = feature_layer(s, p)?;
    let read = match ahead {
        Some(RowsAhead { layer: was, asked, read, .. })
            if asked == *p
                && was.name == l.name
                && was.dataset.features.shares(&l.dataset.features)
                && was.dataset.fields == l.dataset.fields
                // Define Projection changes no row, but a definition query may measure lengths.
                && was.dataset.coord_crs() == l.dataset.coord_crs()
                && was.definition_query == l.definition_query =>
        {
            read?
        }
        // Reading again here would hold the window: the read made on its thread is dropped.
        Some(RowsAhead { asked, .. }) if asked != *p => return Err(format!("{}: the read was asked for other values: ask again", l.name)),
        Some(_) => return Err(format!("{}: the layer changed while its values were read: ask again", l.name)),
        None => work(l, p)?,
    };
    for (loss, text) in read.notices {
        match loss {
            Some(code) => s.notify_loss(code, text),
            None => s.notify_text(text, false),
        }
    }
    super::select::say_streamed_checked(s, id, read.checked);
    Ok(read.answer)
}

/// Data Engineering: every row the layer holds, whatever its query, filters and selection.
fn profile_rows(l: &rustgis_map::Layer, _: &Value) -> Result<RowsRead, String> {
    use crate::notice_text::NoticeText;
    let ds = &l.dataset;
    let fields = network::profile_fields(ds)?;
    let affected: Vec<_> = fields.iter().filter(|f| f.left_out > 0).collect();
    let notices = if affected.is_empty() {
        Vec::new()
    } else {
        let count = affected.iter().map(|f| f.left_out).sum::<usize>().to_string();
        let names = NoticeText::list_capped(affected.iter().map(|f| format!("'{}'", f.name).into()).collect());
        vec![(
            Some(rustgis_data::loss::LossCode::DroppedValue),
            NoticeText::format(
                "{layer}: {count} value(s) in {fields} that aren't finite numbers (NaN, infinity or other text) left out of the min, max and mean",
                [("layer", l.name.clone().into()), ("count", count.into()), ("fields", names)],
            ),
        )]
    };
    let rows: Vec<Value> = fields
        .into_iter()
        .map(|f| json!({"field": f.name, "type": f.ty, "count": f.count, "nulls": f.nulls, "distinct": f.distinct, "truncated": f.truncated, "min": f.min, "max": f.max, "mean": f.mean, "top": f.top}))
        .collect();
    let answer = json!({"layer": ds.name, "features": ds.features.len(), "fields": rows});
    Ok(RowsRead { answer, notices, checked: super::select::Checked::Analysis })
}

fn feature_ds<'a>(s: &'a Session, p: &Value) -> Result<&'a Dataset, String> {
    let id = s.layer_id(p)?;
    let l = s.map().layer(id).ok_or("no such layer")?;
    if l.is_raster() {
        return Err("this works on feature layers".into());
    }
    Ok(&l.dataset)
}

/// The raster layer named `name`, as a command that makes a raster reads it ([`Input`]).
fn raster_of(s: &Session, name: &str) -> Result<Input, String> {
    Input::of(s, name)
}

/// A raster layer read by a command that makes a raster: the raster the layer
/// holds, which the command's start checks its parameters against, and for a layer read in place
/// from a file on this computer ([`rustgis_map::raster::RasterLayer::tiled`]), that file, read
/// again as the work runs ([`Input::read`]). Such a layer holds only the small overview the map
/// draws from zoomed out; the file has the same bands, extent and coordinate system, but more
/// pixels (#2761).
#[derive(Clone)]
pub(crate) struct Input {
    held: std::sync::Arc<Raster>,
    /// The layer's id, which stays as it is renamed.
    layer: u32,
    layer_name: String,
    /// The local file, for a raster read in place.
    file: Option<String>,
    /// The open guard the layer kept, which its file is read under (#4005).
    open_guard: rustgis_data::open_guard::Kept,
}

impl Input {
    fn from_layer(l: &rustgis_map::Layer, missing: impl Fn() -> String) -> Result<Input, String> {
        let rl = l.raster.as_ref().ok_or_else(&missing)?;
        let held =
            super::raster::pixels_of(Some(rl), &l.name, "planning the source read and keeping the displayed grid as a fallback", missing)?;
        let file = rl.path.clone().filter(|_| rl.tiled);
        Ok(Input { held, layer: l.id, layer_name: l.name.clone(), file, open_guard: rl.open_guard.clone() })
    }

    /// A layer whose file is read again at full size, whether or not it is read in place.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn of_file(
        layer: u32,
        layer_name: &str,
        held: std::sync::Arc<Raster>,
        path: &str,
        open_guard: rustgis_data::open_guard::Kept,
    ) -> Input {
        Input { held, layer, layer_name: layer_name.to_string(), file: Some(path.to_string()), open_guard }
    }

    /// The raster layer named `name`.
    pub(crate) fn of(input: &impl super::InputSource, name: &str) -> Result<Input, String> {
        let context = input.input_context();
        let l = context.map().layer_by_name(name).ok_or_else(|| format!("no raster layer '{name}'"))?;
        Self::from_layer(l, || format!("no raster layer '{name}'"))
    }

    /// The raster layer `l`, for a command given it by its id too, whatever other layers are named.
    pub(crate) fn of_layer(l: &rustgis_map::Layer) -> Result<Input, String> {
        Self::from_layer(l, || format!("no raster layer '{}'", l.name))
    }

    /// Whether `self` and `other` share one cached whole-file buffer in [`Input::read`]: same
    /// local path, same physical-unit scaling, and same original file revision and sidecar
    /// selection.
    #[cfg(not(target_arch = "wasm32"))]
    fn shares_file_read(&self, other: &Input) -> bool {
        let (Some((_, path_a)), Some((_, path_b))) = (self.file(), other.file()) else {
            return false;
        };
        path_a == path_b
            && self.held.applied_scales.is_empty() == other.held.applied_scales.is_empty()
            && self.held.matches_original_source(&other.held)
    }

    /// The raster the layer holds: for one read in place from a file, its overview, with the
    /// file's bands, extent and system but not its size. Checked as the command starts.
    pub(crate) fn held(&self) -> &Raster {
        &self.held
    }

    /// The layer's name, as the map has it.
    pub(crate) fn layer_name(&self) -> &str {
        &self.layer_name
    }

    /// The layer's name and its file, for a layer read in place from a file on this computer.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn file(&self) -> Option<(&str, &str)> {
        self.file.as_deref().map(|path| (self.layer_name.as_str(), path))
    }

    /// Whether [`Input::read`] can re-read a full-resolution raster from a local file on this
    /// computer instead of returning the held raster as-is.
    pub(crate) fn reads_local_file(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.file.is_some()
        }
        #[cfg(target_arch = "wasm32")]
        {
            false
        }
    }

    /// The open guard the layer kept, which its file is read under (#4005).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn open_guard(&self) -> &rustgis_data::open_guard::Kept {
        &self.open_guard
    }

    /// The local TIFF is already held at reduced resolution, outside the in-place reader.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn holds_local_tiff_overview(&self) -> bool {
        self.file.is_none()
            && self.held.overview.is_some()
            && self
                .held
                .source
                .as_deref()
                .is_some_and(|source| std::path::Path::new(source).is_absolute() && rustgis_data::raster::is_tiff_name(source))
    }

    /// Uses the held overview when a file is striped and cannot use the tiled block path.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn use_held_overview(mut self) -> Result<Self, String> {
        if let Some(path) = self.file.take() {
            self.held.check_original_file(std::path::Path::new(&path)).map_err(|e| format!("{}: {e}", self.layer_name))?;
        }
        let note = super::gp::ReadNote::of(&self.layer_name, &self.held);
        RUN_READS.with(|reads| {
            if let Some(reads) = reads.borrow_mut().as_mut() {
                reads.push(RunRead { path: None, kept: None, note });
            }
        });
        Ok(self)
    }

    /// The raster the work reads: within a run ([`reading_files`]), a layer read in place from a
    /// file on this computer is read again from it, at the finest level the run can hold (the
    /// full image when it fits), once for the run however many inputs name it; otherwise, and for
    /// any other layer, the raster the layer holds.
    pub(crate) fn read(&self) -> Result<Read, String> {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some((name, path)) = self.file()
            && RUN_READS.with(|r| r.borrow().is_some())
        {
            // In the units the layer holds: the file's read in those units is kept for the run.
            let scaled = !self.held.applied_scales.is_empty();
            let key = if scaled { format!("{path}#scaled") } else { path.to_owned() };
            let kept = RUN_READS.with(|r| {
                r.borrow().as_ref().and_then(|reads| {
                    reads
                        .iter()
                        .filter(|read| read.path.as_deref() == Some(key.as_str()))
                        .find_map(|read| read.kept.as_ref().filter(|(raster, _)| self.held.matches_original_source(raster)).cloned())
                })
            });
            let (raster, count) = match kept {
                Some(k) => {
                    self.held.check_original_file(std::path::Path::new(path)).map_err(|e| format!("{name}: {e}"))?;
                    k
                }
                None => {
                    let (raster, count, lost) = super::gp::read_tiled(name, path, &self.held, &self.open_guard)?;
                    let note = super::gp::ReadNote::of(name, &raster).losses(lost);
                    RUN_READS.with(|r| {
                        if let Some(read) = r.borrow_mut().as_mut() {
                            read.push(RunRead { path: Some(key), kept: Some((raster.clone(), count.clone())), note });
                        }
                    });
                    (raster, count)
                }
            };
            return Ok(Read { raster, _count: Some(count), place: None });
        }
        // The browser has no files to read by path: none is read in place from one there.
        #[cfg(target_arch = "wasm32")]
        let _ = (&self.file, &self.open_guard);
        Ok(Read {
            raster: self.held.clone(),
            _count: None,
            #[cfg(not(target_arch = "wasm32"))]
            place: None,
        })
    }

    /// The raster the work reads, for work that uses only `part` of it: within a run, a layer read
    /// in place from a GeoTIFF on this computer reads only that part of its file, out to whole
    /// pixels, at the finest level whose part fits `1 / share` of what the run can hold, decoding
    /// only the strips or tiles that hold it (`rustgis_data::raster::read_path_part`), with where
    /// it lies in the grid read ([`Read::place`]). A part isn't kept for the run's other inputs,
    /// and the run says what it says of it only once the work uses it ([`Read::used`]). A file
    /// that can't be read by part, or that is no longer the one the layer was read from, and any
    /// other layer, give [`Input::read`].
    pub(crate) fn read_part(&self, part: rustgis_data::raster::Part, share: usize) -> Result<Read, String> {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some((name, path)) = self.file()
            && RUN_READS.with(|r| r.borrow().is_some())
            && let Some((read, count, lost)) = super::gp::read_tiled_part(name, path, part, share, &self.held, &self.open_guard)?
        {
            let rustgis_data::raster::PartRead { raster, at, grid, bounds, full } = read;
            let note = super::gp::ReadNote::of_part(name, &raster, (grid.1, grid.2), full).losses(lost);
            return Ok(Read { raster: std::sync::Arc::new(raster), _count: Some(count), place: Some(Place { at, grid, bounds, note }) });
        }
        #[cfg(target_arch = "wasm32")]
        let _ = (part, share);
        self.read()
    }

    /// `read`, a part of this layer's file, with the other of the two columns that hold the same
    /// ground ([`Raster::repeats_column`]) read for the cells of the one it holds with no data, as
    /// the raster held whole reads it (#4853): one more read of the file, of that column along the
    /// part's rows, made only when a cell there has none. Only at the file's own size: the edge
    /// columns of an overview hold other ground too, and a part read every k-th pixel, whose last
    /// column can be the repeated one, isn't given the other.
    #[cfg(not(target_arch = "wasm32"))]
    fn with_repeated_column(&self, mut read: Read) -> Result<Read, String> {
        let (Some((name, path)), Some(place)) = (self.file(), read.place.as_mut()) else { return Ok(read) };
        let ((left, top), (_, w, h)) = (place.at, place.grid);
        let (cols, rows) = (read.raster.width, read.raster.height);
        if cols == 0 || rows == 0 || w < 2 || read.raster.overview.is_some() || !self.held.repeats_column() {
            return Ok(read);
        }
        let (col, other) = match (left == 0, left.saturating_add(cols) == w) {
            (true, false) => (0, w - 1),
            (false, true) => (cols - 1, 0),
            // Away from both, or holding both.
            _ => return Ok(read),
        };
        let empty: Vec<(usize, u32)> = (0..read.raster.bands.len())
            .flat_map(|band| (0..rows).map(move |row| (band, row)))
            .filter(|&(band, row)| read.raster.value(band, i64::from(col), i64::from(row)).is_none())
            .collect();
        let Some((min_row, max_row)) =
            empty.iter().fold(None, |acc: Option<(u32, u32)>, &(_, r)| Some(acc.map_or((r, r), |(lo, hi)| (lo.min(r), hi.max(r)))))
        else {
            return Ok(read);
        };
        let span_rows = max_row - min_row + 1;
        let Some(part) = rustgis_data::raster::Part::pixels(
            (other, other + 1),
            (top.saturating_add(min_row), top.saturating_add(max_row).saturating_add(1)),
            (w, h),
        ) else {
            return Ok(read);
        };
        let unexpected = || -> Result<Read, String> {
            self.held.check_original_file(std::path::Path::new(path)).map_err(|e| format!("{name}: {e}"))?;
            Err(format!("{name}: could not read its repeated edge column at full size; use Reload Data and retry"))
        };
        let Some((beside, _count)) = super::gp::read_tiled_part_raw(name, path, part, 1, &self.held, &self.open_guard)? else {
            return unexpected();
        };
        let mut beside = beside.raster;
        if beside.overview.is_some() || (beside.width, beside.height) != (1, span_rows) || beside.bands.len() != read.raster.bands.len() {
            return unexpected();
        }
        // Only cells that `read` lacks are candidates to take; mask the rest before scaling so
        // physical-unit losses count only those cells.
        let total = beside.bands.len().saturating_mul(span_rows as usize);
        let all_empty = empty.len() == total;
        if !all_empty {
            let mut want = vec![false; total];
            for &(band, row) in &empty {
                if let Some(slot) = want.get_mut(band.saturating_mul(span_rows as usize) + row.saturating_sub(min_row) as usize) {
                    *slot = true;
                }
            }
            for (band, b) in beside.bands.iter_mut().enumerate() {
                for (r, v) in b.data.iter_mut().enumerate() {
                    if !want.get(band.saturating_mul(span_rows as usize) + r).copied().unwrap_or(false) {
                        *v = f32::NAN;
                    }
                }
            }
        }
        let lost = rustgis_map::raster::physical_units(&mut beside, !self.held.applied_scales.is_empty());
        let raster = std::sync::Arc::make_mut(&mut read.raster);
        let mut taken = false;
        for (band, row) in empty {
            let at = row as usize * cols as usize + col as usize;
            if let Some(v) = beside.value(band, 0, i64::from(row.saturating_sub(min_row)))
                && let Some(cell) = raster.bands.get_mut(band).and_then(|b| b.data.get_mut(at))
            {
                *cell = v;
                taken = true;
            }
        }
        if taken || lost.removed() > 0 || lost.underflowed > 0 || lost.rounded > 0 {
            place.note.add_part(&beside, lost, !all_empty);
        }
        Ok(read)
    }
}

/// The part of a file read in place a command along a line reads ([`ground_along`]), with what
/// reading it says: read on a thread of the app's before the command runs ([`ground_ahead`]), or
/// as it runs.
pub(crate) struct Ground {
    /// `None` where the file isn't there now.
    #[cfg(not(target_arch = "wasm32"))]
    read: Result<Option<Read>, String>,
    #[cfg(not(target_arch = "wasm32"))]
    notes: Vec<super::gp::ReadNote>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Ground {
    /// [`ground_ahead`]'s read made here, on a worker that goes on to work with it.
    pub(crate) fn read(input: &Input, along: &Along) -> Option<Ground> {
        ground_part(input, along).map(|part| read_ground(input, part))
    }

    /// The raster the command reads: the file's, or `held` where the file isn't there now.
    pub(crate) fn raster<'a>(&'a self, held: &'a Raster) -> Result<&'a Raster, String> {
        Ok(self.read.as_ref().map_err(Clone::clone)?.as_deref().unwrap_or(held))
    }
}

/// The lines a command reads the ground along ([`ground_along`]): the longitude/latitude box of
/// their points, and whether a leg of them has ends more than 180° apart, which
/// [`rasterops::profile`] runs the short way round, across 180°, outside that box; and whether they
/// are more than one, read together.
#[derive(Clone, Copy)]
pub(crate) struct Along {
    extent: Extent,
    round: bool,
    several: bool,
}

impl Along {
    pub(crate) fn of(paths: &[&[Coord]]) -> Along {
        let mut along = Along { extent: Extent::EMPTY, round: false, several: paths.len() > 1 };
        for path in paths {
            for c in *path {
                along.extent.expand(*c);
            }
            along.round |= path.windows(2).any(|w| matches!(w, [a, c] if (c.x - a.x).abs() > 180.0));
        }
        along
    }
}

/// What a prepared read of `command`'s ground `along` is kept by: the layer (by its id, which stays
/// as it is renamed), its file, whether its scales are applied and the box, so a read of another,
/// or of the same in other units (`raster.scaled` meanwhile), is never taken for it.
#[cfg(not(target_arch = "wasm32"))]
fn ground_key(input: &Input, along: &Along, command: &str) -> String {
    let e = along.extent;
    let box_ = [e.min_x, e.min_y, e.max_x, e.max_y];
    let scaled = !input.held.applied_scales.is_empty();
    format!("ground:{command}:{}:{:?}:{scaled}:{box_:?}:{}", input.layer, input.file, along.round)
}

/// Whether the lines go across 180°, or lie across the own edge of a raster in degrees or in Web
/// Mercator, or within half a cell of it on one in degrees that goes all the way round, where the
/// raster held reads on round its columns and a part of the file, which stops at its edges, can't
/// ([`super::imagery::turns_onto`]).
#[cfg(not(target_arch = "wasm32"))]
fn goes_round(input: &Input, along: &Along) -> bool {
    along.round || super::imagery::turns_onto(&input.held, &along.extent).is_none()
}

/// The part of `input`'s file under `along` that [`ground_along`] reads, with pixels of the layer's
/// overview round it ([`super::imagery::extent_part_around`]): `None` for a layer not read in place
/// from a file, where the lines go round its edge ([`goes_round`]), and where the box has no part
/// of the raster. The file isn't looked at: this runs on the app's window thread too.
#[cfg(not(target_arch = "wasm32"))]
fn ground_part(input: &Input, along: &Along) -> Option<rustgis_data::raster::Part> {
    input.file()?;
    if along.round {
        return None;
    }
    super::imagery::extent_part_around(&input.held, &along.extent)
}

/// The part of `input`'s file under `part` read, at the finest level a run can hold
/// ([`Input::read_part`]), with what its run says of it. One read of the file, or two for a part at
/// 180° of a grid that repeats a column ([`Input::with_repeated_column`]): the GeoTIFF reader
/// looks at Cancel between the strips or tiles it decodes, through the progress probe of the run
/// it is read in (the app's read ahead, a tool's), and gives
/// [`rustgis_data::DataError::Cancelled`]; a strip or tile being decoded is finished first. A file
/// that isn't there now gives no read: the command reads the raster the layer holds, as before the
/// file was read (#4597).
#[cfg(not(target_arch = "wasm32"))]
fn read_ground(input: &Input, part: rustgis_data::raster::Part) -> Ground {
    if !input.file().is_some_and(|(_, path)| std::path::Path::new(path).is_file()) {
        return Ground { read: Ok(None), notes: Vec::new() };
    }
    let mut run = RunReads::start();
    // Share 1: this run's only read of the file, so the part may take all of what a run holds.
    let read = input.read_part(part, 1).and_then(|read| input.with_repeated_column(read));
    if let Ok(read) = &read {
        read.used();
    }
    Ground { read: read.map(Some), notes: run.end().into_iter().map(|r| r.note).collect() }
}

/// [`ground_along`]'s read of a layer read in place from a file, made by the desktop app on a
/// thread of its own before `command` runs on its window thread: `None` where there is no part of
/// a file to read ([`ground_part`]).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn ground_ahead(input: Input, along: Along, command: &'static str) -> Option<super::reads::ReadWork> {
    if drawing_refused(&input, command).is_err() {
        return None;
    }
    let part = ground_part(&input, &along)?;
    let key = ground_key(&input, &along, command);
    Some(super::reads::ahead(command, key, move || read_ground(&input, part)))
}

/// Why `command` can't read the ground of `input` along its lines: they are longitude/latitude,
/// measured on the ellipsoid, and a local engineering drawing has no place on the globe (#1971).
fn drawing_refused(input: &Input, command: &str) -> Result<(), String> {
    if input.held.crs != Crs::Engineering {
        return Ok(());
    }
    Err(format!("{command} works on the globe, where {}, a local engineering drawing, has no place", input.layer_name))
}

/// The ground a command reads along lines (Line Of Sight, the profiles), `along` them (#4597). A
/// layer read in place from a file on this computer has the part of its file under their box read
/// ([`ground_part`]), at the finest level a run can hold, as the tools that make a
/// raster read it: read before the command when the app prepared it ([`ground_ahead`]), else as it
/// runs, except on the app's window thread, which doesn't wait for a file. There, and for any other
/// layer, where the file isn't there now and where the lines go round the raster's edge
/// ([`goes_round`]), the raster the layer holds. Ground read coarser than its raster, an overview
/// the layer holds or a level of its file, is said by `command` under
/// [`rustgis_data::loss::LossCode::ApproximatedOverview`], with the size read and the raster's, as
/// are values rounded as the file was read.
pub(crate) fn ground_along(s: &mut Session, input: &Input, along: &Along, command: &str) -> Result<Read, String> {
    #[cfg(not(target_arch = "wasm32"))]
    let ready = super::reads::take::<Ground>(s, &ground_key(input, along, command));
    #[cfg(target_arch = "wasm32")]
    let ready = None;
    ground_prepared(s, input, along, command, ready)
}

/// [`ground_along`] with its read of the file already made, if it was.
pub(crate) fn ground_prepared(s: &mut Session, input: &Input, along: &Along, command: &str, ready: Option<Ground>) -> Result<Read, String> {
    drawing_refused(input, command)?;
    let held = &input.held;
    let full = held.overview;
    // The browser has no files to read by path.
    #[cfg(target_arch = "wasm32")]
    let _ = (along.extent, along.round, along.several, ready);
    #[cfg(target_arch = "wasm32")]
    let why = "";
    // Why the raster the layer holds is read and not its file, when it has one.
    #[cfg(not(target_arch = "wasm32"))]
    let why = if let Some(part) = ground_part(input, along) {
        let on_window = s.statistics_window_thread == Some(std::thread::current().id());
        match ready.or_else(|| (!on_window).then(|| read_ground(input, part))) {
            Some(Ground { read, notes }) => {
                if let Some(read) = read? {
                    // A level coarser than the file's is a loss here, not a note as a made raster's
                    // is: a line can miss what is narrower than its cells.
                    let (levels, losses) = super::gp::tiled_read_said(&notes, "its");
                    for level in levels {
                        s.notify_loss(
                            rustgis_data::loss::LossCode::ApproximatedOverview,
                            format!("{command}: {level}, so ground narrower than a cell of it can be missed").into(),
                        );
                    }
                    for lost in losses {
                        s.notify_loss(lost.code, format!("{command}: {}", lost.text).into());
                    }
                    return Ok(read);
                }
                ", as its file isn't there now"
            }
            None => ", as the app's window doesn't wait for its file",
        }
    } else if input.file.is_some() && goes_round(input, along) {
        if along.several {
            ", as the lines are read together and the part of its file holding them all would go across 180° or the raster's edge, where it stops"
        } else {
            ", as the line crosses 180° or lies at or past the raster's edge, where a part of its file stops"
        }
    } else {
        ""
    };
    if let Some((fw, fh)) = full {
        s.notify_loss(
            rustgis_data::loss::LossCode::ApproximatedOverview,
            format!(
                "{command}: {} read at the {} × {} overview the layer holds, not its {fw} × {fh} raster{why}, so ground narrower than a cell of it can be missed",
                input.layer_name, held.width, held.height
            )
            .into(),
        );
    }
    Ok(Read {
        raster: held.clone(),
        _count: None,
        #[cfg(not(target_arch = "wasm32"))]
        place: None,
    })
}

/// A raster a command's work reads ([`Input::read`]), counted in
/// [`rustgis_data::memory::held`] while it is held when it was read from its file.
pub(crate) struct Read {
    pub(crate) raster: std::sync::Arc<Raster>,
    _count: Option<std::sync::Arc<rustgis_data::memory::Holding>>,
    /// For a part of a file ([`Input::read_part`]), where it lies in the grid it was read from.
    #[cfg(not(target_arch = "wasm32"))]
    place: Option<Place>,
}

/// Where a part of a raster file lies in the grid it was read from ([`Read::place`]), and what
/// the run says of it once the work uses it ([`Read::used`]).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct Place {
    /// The part's first column and row in the grid.
    pub(crate) at: (u32, u32),
    /// The grid, whole: its transform, columns and rows.
    pub(crate) grid: (rustgis_data::raster::GeoTransform, u32, u32),
    /// The grid's longitude/latitude bounds.
    pub(crate) bounds: rustgis_geom::Extent,
    note: super::gp::ReadNote,
}

impl Read {
    /// Where the raster lies in the grid it was read from, for a part of a file
    /// ([`Input::read_part`]); `None` for a raster read whole.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn place(&self) -> Option<&Place> {
        self.place.as_ref()
    }

    /// Says, once the run's raster is added, what is said of a part of a file the work went on to
    /// use (read at a coarser level, values rounded as it was read): a part it put aside for the
    /// whole file says nothing. A raster read whole says its own as it is read.
    pub(crate) fn used(&self) {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(place) = &self.place {
            RUN_READS.with(|r| {
                if let Some(read) = r.borrow_mut().as_mut() {
                    read.push(RunRead { path: None, kept: None, note: place.note.clone() });
                }
            });
        }
    }
}

impl std::ops::Deref for Read {
    type Target = Raster;
    fn deref(&self) -> &Raster {
        &self.raster
    }
}

/// Counts for the run what putting a block of layer `name`'s file in physical units took away
/// (a reader a block at a time, [`super::in_blocks`]), and whether it rounded values it had
/// rounded as they were read (`some`: how many isn't known), said once for the run with what the
/// run says of the files it read ([`reading_files`]). Nothing outside a run, or when nothing was.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn scaled_in_run(name: &str, counts: rustgis_data::raster::ScaleCounts, some: bool) {
    if counts.notes().is_empty() && !some {
        return;
    }
    RUN_READS.with(|r| {
        if let Some(read) = r.borrow_mut().as_mut() {
            read.push(RunRead { path: None, kept: None, note: super::gp::ReadNote::rounded(name, 0).losses(counts).some(some) });
        }
    });
}

/// Adds `note`, of a file read a part at a time, to what the run says of the files it read
/// ([`noting_reads`]). Nothing outside a run.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn note_in_run(note: super::gp::ReadNote) {
    RUN_READS.with(|r| {
        if let Some(read) = r.borrow_mut().as_mut() {
            read.push(RunRead { path: None, kept: None, note });
        }
    });
}

/// A raster file read in place that a run read ([`RUN_READS`]): its path (`None` for a part of it,
/// [`Input::read_part`], which no other input takes), the raster read and its count in
/// [`rustgis_data::memory::held`], kept for the run's other inputs naming the file (not a part's),
/// and what the run says of it.
#[cfg(not(target_arch = "wasm32"))]
struct RunRead {
    /// The file's path, with `#scaled` for a read in physical units.
    path: Option<String>,
    kept: Option<(std::sync::Arc<Raster>, std::sync::Arc<rustgis_data::memory::Holding>)>,
    note: super::gp::ReadNote,
}

#[cfg(not(target_arch = "wasm32"))]
thread_local! {
    /// The raster files read in place that a run's work read on this thread ([`Input::read`]),
    /// each by its path with its layer's name and its count, kept while the run reads
    /// ([`reading_files`]); `None` otherwise.
    static RUN_READS: std::cell::RefCell<Option<Vec<RunRead>>> = const { std::cell::RefCell::new(None) };
}

/// [`RUN_READS`] for one run while it lives: put back as it was before when the run ends
/// ([`RunReads::end`]), or as it unwinds from a panic, so nothing a run read is kept, or read
/// from its file, past it.
#[cfg(not(target_arch = "wasm32"))]
struct RunReads(Option<Option<Vec<RunRead>>>);

#[cfg(not(target_arch = "wasm32"))]
impl RunReads {
    fn start() -> RunReads {
        RunReads(Some(RUN_READS.with(|r| r.borrow_mut().replace(Vec::new()))))
    }

    /// What the run read, [`RUN_READS`] put back as it was.
    fn end(&mut self) -> Vec<RunRead> {
        let outer = self.0.take().flatten();
        RUN_READS.with(|r| std::mem::replace(&mut *r.borrow_mut(), outer)).unwrap_or_default()
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for RunReads {
    fn drop(&mut self) {
        if self.0.is_some() {
            self.end();
        }
    }
}

/// Runs `work` so the files it reads are read at full size ([`Input::read`]), and gives what to
/// say of those reads.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn noting_reads<T>(work: impl FnOnce() -> T) -> (T, Vec<rustgis_data::loss::Note>) {
    let mut run = RunReads::start();
    let done = work();
    let read: Vec<super::gp::ReadNote> = run.end().into_iter().map(|r| r.note).collect();
    let (plain, losses) = super::gp::tiled_read_said(&read, "its");
    let plain = plain.into_iter().map(rustgis_data::loss::Note::plain);
    let losses = losses.into_iter().map(|lost| rustgis_data::loss::Note::loss(lost.code, lost.text));
    (done, plain.chain(losses).collect())
}

/// Runs `work` (command `name`'s) so the raster layers read in place it reads are read from their
/// file ([`Input::read`]), each file read once for the run, and, once its raster is added, says
/// which of them were read from an overview or with values rounded.
pub(crate) fn reading_files(name: &str, work: impl FnOnce() -> Result<Made, String>) -> Result<Made, String> {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = name;
        work()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let mut run = RunReads::start();
        let made = work();
        let read = run.end();
        let made = made?;
        let read: Vec<super::gp::ReadNote> = read.into_iter().map(|r| r.note).collect();
        let (notes, losses) = super::gp::tiled_read_said(&read, "its");
        if notes.is_empty() && losses.is_empty() {
            return Ok(made);
        }
        let name = name.to_string();
        let then = made.then;
        Ok(Made {
            then: Some(Box::new(move |s: &mut Session, v: &mut Value| {
                for note in notes {
                    s.notify(format!("{name}: {note}"), false);
                }
                for lost in losses {
                    s.notify_loss(lost.code, format!("{name}: {}", lost.text).into());
                }
                if let Some(then) = then {
                    then(s, v);
                }
            })),
            ..made
        })
    }
}

/// The 1-based `band` as a 0-based index, the first when it isn't given. One that isn't a whole
/// number from 1 to the raster's bands (2.5, -1, a bool) is refused, not read as band 1 (#4221).
fn band_of(p: &Value, r: &Raster) -> Result<usize, String> {
    if r.band_count() == 0 {
        return Err(format!("{} has no bands", r.name));
    }
    Ok(super::raster::band(p, "band", r).map_err(|e| format!("{}: {e}", r.name))?.unwrap_or(0))
}

fn point(p: &Value, k: &str) -> Result<Coord, String> {
    let a = p.get(k).and_then(Value::as_array).ok_or_else(|| format!("{k} is [lon, lat]"))?;
    let c = Coord::new(a.first().and_then(Value::as_f64).unwrap_or(f64::NAN), a.get(1).and_then(Value::as_f64).unwrap_or(f64::NAN));
    if c.is_finite() && c.y.abs() <= 90.0 { Ok(c) } else { Err(format!("{k} is [lon, lat]")) }
}

/// A raster a command made, as the layer it adds (its GeoTIFF embedded, so it saves with the
/// project), what the command says of it besides its layer, and what else the command does once
/// it is added: made on any thread, added by [`add_made`].
pub struct Made {
    inputs: Vec<rustgis_data::provenance::Fingerprint>,
    name: String,
    layer: rustgis_map::RasterLayer,
    extra: Option<Value>,
    then: Option<Then>,
    /// Made on another thread: the command's name and the map it was started on.
    ran: Option<(&'static str, u64)>,
    pub(crate) continuation: Option<crate::policy::Continuation>,
    /// The file the work wrote, put in its place as the raster is added: a run cancelled or
    /// abandoned before then leaves the file there as it was.
    staged: Option<(rustgis_data::io::StagedWrite, Vec<String>)>,
    /// Coordinate systems used and approximated on the worker thread, carried back to the landing command.
    crs_used: Vec<(String, String)>,
    crs_converted: Vec<(String, String)>,
}

impl Made {
    /// With `extra` added to the command's answer.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn with_extra(mut self, extra: Value) -> Made {
        self.extra = Some(extra);
        self
    }

    /// The layer it adds, to style.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn layer_mut(&mut self) -> &mut rustgis_map::RasterLayer {
        &mut self.layer
    }

    /// With `file` to commit as it is added; `said`, what the run had to say, goes with the
    /// error when it can't be (its `then` doesn't run).
    pub(crate) fn committing(mut self, file: rustgis_data::io::StagedWrite, said: Vec<String>) -> Made {
        self.staged = Some((file, said));
        self
    }
}

/// A workflow's work once its inputs are read: it reads nothing more of the session, so it runs on
/// any thread.
pub(crate) type Work = Box<dyn FnOnce() -> Result<Made, String> + Send>;

/// What a command does to the session once its raster is added (a trained model kept), and what it
/// adds to its answer.
pub(crate) type Then = Box<dyn FnOnce(&mut Session, &mut Value) + Send>;

/// A raster embedded as a GeoTIFF, as a layer of its own.
pub(crate) fn made(raster: Raster, extra: Option<Value>) -> Result<Made, String> {
    let bytes = rustgis_data::raster::geotiff::write_all(&raster).map_err(|e| e.to_string())?;
    let name = raster.name.clone();
    let layer = rustgis_map::RasterLayer::from_written(raster, format!("{name}.tif"), bytes);
    Ok(made_layer(name, layer, extra, None))
}

/// [`made`], with what is done once the layer is added (`then`).
pub(crate) fn made_then(raster: Raster, extra: Option<Value>, then: Option<Then>) -> Result<Made, String> {
    let mut m = made(raster, extra)?;
    m.then = then;
    Ok(m)
}

/// What to say of a made layer once it is added: each note, by the layer's name on the map
/// (`name` when the answer names no layer).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn noted(name: String, notes: Vec<rustgis_data::loss::Note>) -> Then {
    Box::new(move |s: &mut Session, v: &mut Value| {
        let id = v.get("layer").and_then(Value::as_u64).and_then(|i| u32::try_from(i).ok());
        let added = id.and_then(|id| s.map().layer(id)).map_or(name, |l| l.name.clone());
        for note in notes {
            s.say(note.prefixed(&added));
        }
    })
}

/// The made raster, kept as a GeoTIFF and styled by `style`, with what to say of it once it is
/// added ([`noted`]) and what the command answers besides (`extra`). The encode is one step with
/// no look inside it: Cancel is looked at before it.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn made_noted(
    raster: Raster,
    notes: Vec<rustgis_data::loss::Note>,
    extra: Value,
    style: impl FnOnce(&mut rustgis_map::RasterLayer),
) -> Result<Made, String> {
    rustgis_data::progress::check().map_err(|e| e.to_string())?;
    let bytes = rustgis_data::raster::geotiff::write_all(&raster).map_err(|e| e.to_string())?;
    let name = raster.name.clone();
    let mut layer = rustgis_map::RasterLayer::from_written(raster, format!("{name}.tif"), bytes);
    style(&mut layer);
    let then = noted(name.clone(), notes);
    Ok(made_layer(name, layer, Some(extra), Some(then)))
}

/// A layer made (styled, say), to be added as `name`.
pub(crate) fn made_layer(name: String, layer: rustgis_map::RasterLayer, extra: Option<Value>, then: Option<Then>) -> Made {
    Made {
        name,
        layer,
        extra,
        then,
        ran: None,
        continuation: None,
        inputs: Vec::new(),
        staged: None,
        crs_used: Vec::new(),
        crs_converted: Vec::new(),
    }
}

/// Adds a made raster as a layer: the command's answer is the layer's (its id, size and bands) and
/// what the command says besides (`extra`), and what it does then.
pub(crate) fn add_made(s: &mut Session, m: Made) -> CmdResult {
    let Made { name, layer, extra, then, inputs, staged, .. } = m;
    let layer = match staged {
        Some((file, said)) => {
            let dest = file.destination().to_path_buf();
            let path = dest.display().to_string();
            // What making it had to say goes with the error of one that isn't put in place.
            let with_said = |error: String| if said.is_empty() { error } else { format!("{error} ({})", said.join("; ")) };
            // Check again at installation because a companion can appear after staging.
            #[cfg(not(target_arch = "wasm32"))]
            super::exports::refuse_sidecar(&dest, true).map_err(with_said)?;
            file.commit().map_err(|e| with_said(super::exports::io_error(&e, &path)))?;
            #[cfg(not(target_arch = "wasm32"))]
            let layer = installed(layer, &dest);
            layer
        }
        None => layer,
    };
    rustgis_data::provenance::record(inputs);
    let mut v = super::raster::add_raster(s, &name, layer)?;
    if let (Some(Value::Object(more)), Some(o)) = (extra, v.as_object_mut()) {
        o.extend(more);
    }
    if let Some(then) = then {
        then(s, &mut v);
    }
    Ok(v)
}

/// Records the installed TIFF and the verified absence of companions for layers sourced from
/// that file. A layer with embedded bytes reads those bytes for its original grid.
#[cfg(not(target_arch = "wasm32"))]
fn installed(mut layer: rustgis_map::RasterLayer, dest: &std::path::Path) -> rustgis_map::RasterLayer {
    if layer.path.as_deref().map(std::path::Path::new) == Some(dest)
        && let (Some(revision), Some(data)) = (rustgis_data::raster::FileRevision::of(dest), layer.data.as_mut())
    {
        data.update("recording the installed file's revision", |raster| raster.set_embedded_source_revision(revision));
    }
    layer
}

/// Source identity of a raster resampled in `bandMath`, used to count distinct resampled rasters
/// rather than distinct `(target, method)` messages.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ResampledSource {
    Layer(u32),
    Step(usize),
}

/// One distinct `(target grid, method)` resampling applied to a source raster in `bandMath`.
struct ResampledDetail {
    target_layer_id: u32,
    target_name: String,
    method: &'static str,
}

/// One distinct raster resampled in `bandMath`, with every distinct `(target grid, method)` applied
/// to it in encounter order.
struct ResampledEntry {
    source: ResampledSource,
    name: String,
    details: Vec<ResampledDetail>,
}

impl ResampledEntry {
    fn format(&self, target_label: &impl Fn(&ResampledDetail) -> String) -> String {
        match self.details.as_slice() {
            [d] => format!("{} resampled onto {}'s grid, {}", self.name, target_label(d), d.method),
            details => {
                let ops: Vec<String> = details.iter().map(|d| format!("onto {}'s grid ({})", target_label(d), d.method)).collect();
                format!("{} resampled {}", self.name, ops.join(", "))
            }
        }
    }
}

/// What the remaps of a raster function, a chain or a suitability met: their ranges that match
/// nothing, with the raster each was given for, and the first raster a remap left without a
/// cell with a value.
#[derive(Default)]
struct Remaps {
    terrain: Vec<(String, rasterops::TerrainEdges)>,
    /// Each terrain step on a Mercator raster ([`mercator_cell_scale`]), with how many steps were
    /// the same; one notice says them all.
    cell_scale: Vec<(CellScale, usize)>,
    /// Each terrain step on a Mercator raster run with `"method": "ground"` (cells measured on the
    /// ground row by row); one plain notice says them all.
    ground_measured: Vec<(GroundStep, usize)>,
    /// Each terrain step run with `"method": "ground"` on a non-Mercator raster (ignored; planar
    /// used); one plain notice says them all.
    ground_ignored: Vec<(GroundStep, usize)>,
    empty: Vec<(String, f64, f64)>,
    emptied: Option<String>,
    /// Each raster whose cells came out past the range of 32-bit floats, with how many, and
    /// whether that count may include a block's margin cells counted again in the next block.
    past_f32: Vec<(String, usize, bool)>,
    /// Each distinct raster resampled onto a primary grid in `bandMath`, grouped by source identity.
    resampled: Vec<ResampledEntry>,
    /// Each `bandMath` that left cells without a value outside another raster it reads: the
    /// primary raster's name, the others' and how many.
    outside: Vec<(String, String, usize)>,
}

impl Remaps {
    fn record_resampled(&mut self, source: ResampledSource, name: String, target_layer_id: u32, target_name: &str, method: &'static str) {
        if let Some(entry) = self.resampled.iter_mut().find(|e| e.source == source) {
            if !entry.details.iter().any(|d| d.target_layer_id == target_layer_id && d.method == method) {
                entry.details.push(ResampledDetail { target_layer_id, target_name: target_name.to_string(), method });
            }
        } else {
            self.resampled.push(ResampledEntry {
                source,
                name,
                details: vec![ResampledDetail { target_layer_id, target_name: target_name.to_string(), method }],
            });
        }
    }

    /// Their notices, one of each kind, said when the result is added (after a background run
    /// too).
    fn then(self) -> Then {
        let mut notes: Vec<String> = rasterops::empty_ranges_note(&self.empty).into_iter().collect();
        notes.extend(self.emptied.map(|name| format!("{name}: the remap left no cells with values")));
        // One notice for the kind, over every step that lost cells.
        let mut past = (Vec::<String>::new(), 0usize, false);
        for (name, n, at_most) in self.past_f32.into_iter().filter(|(_, n, _)| *n > 0) {
            if !past.0.contains(&name) {
                past.0.push(name);
            }
            past.1 = past.1.saturating_add(n);
            past.2 |= at_most;
        }
        let past_note = rasterops::past_f32_note(past.1).map(|note| {
            let names = past.0.join(", ");
            if past.2 {
                format!("{names}: at most {note}; counts include repeated intermediate tile margins")
            } else {
                format!("{names}: {note}")
            }
        });
        for (stage, (name, edges)) in self.terrain.into_iter().enumerate() {
            if edges.clamped > 0 || edges.filled > 0 {
                let limit = if edges.at_most { "at most " } else { "" };
                let margin = if edges.at_most { "; counts include repeated intermediate tile margins" } else { "" };
                notes.push(format!("{name}, terrain step {}: {limit}{} output cells used clamped boundary neighbours; {limit}{} output cells used the centre height for invalid neighbours{margin}", stage + 1, edges.clamped, edges.filled));
            }
        }
        let cell_scale = cell_scale_note(&self.cell_scale);
        notes.extend(ground_measured_note(&self.ground_measured));
        notes.extend(ground_ignored_note(&self.ground_ignored));
        // One notice for every distinct raster resampled, naming each with its method(s).
        // When two distinct retained target grids share a display name, disambiguate with their layer id.
        let mut target_ids_by_name: std::collections::HashMap<String, Vec<u32>> = std::collections::HashMap::new();
        for entry in &self.resampled {
            for d in &entry.details {
                let ids = target_ids_by_name.entry(d.target_name.to_ascii_lowercase()).or_default();
                if !ids.contains(&d.target_layer_id) {
                    ids.push(d.target_layer_id);
                }
            }
        }
        let target_label = |d: &ResampledDetail| -> String {
            if target_ids_by_name.get(&d.target_name.to_ascii_lowercase()).is_some_and(|ids| ids.len() > 1) {
                format!("{} (layer {})", d.target_name, d.target_layer_id)
            } else {
                d.target_name.clone()
            }
        };
        let resampled = match self.resampled.len() {
            0 => None,
            1 => self.resampled.first().map(|e| e.format(&target_label)),
            n => Some(format!(
                "{n} layers resampled: {}",
                self.resampled.iter().map(|e| e.format(&target_label)).collect::<Vec<_>>().join("; ")
            )),
        };
        let outside = self
            .outside
            .iter()
            .map(|(primary, others, n)| {
                let cells = if *n == 1 { "1 cell".to_string() } else { format!("{n} cells") };
                format!("{primary}: {cells} outside {others} left without a value")
            })
            .collect::<Vec<_>>()
            .join("; ");
        Box::new(move |s, _| {
            for note in notes {
                s.notify(note, false);
            }
            // Cells past 32-bit floats are stored as no-data: values dropped.
            if let Some(note) = past_note {
                s.notify_loss(rustgis_data::loss::LossCode::DroppedValue, note.into());
            }
            if let Some(note) = cell_scale {
                s.notify_loss(rustgis_data::loss::LossCode::ApproximatedCellScale, note.into());
            }
            if let Some(note) = resampled {
                s.notify_loss(rustgis_data::loss::LossCode::ApproximatedResampled, note.into());
            }
            if !outside.is_empty() {
                s.notify_loss(rustgis_data::loss::LossCode::DroppedOutsideInput, outside.into());
            }
        })
    }
}

/// One terrain step on a Mercator raster whose cells are not as long on the ground as stored.
#[derive(Clone, PartialEq)]
struct CellScale {
    raster: String,
    crs: String,
    function: String,
    /// How long a cell is on the ground, over how long it is stored.
    scale: f64,
    /// The latitude it was measured at, as text (`38.5° N`).
    place: String,
    /// The Z factor the step ran with.
    zf: f64,
}

/// What slope, percent slope or hillshade of `r`, a Mercator raster, meets in its cells: they are
/// as long on the ground as stored times the scale at its centre's latitude (that of `ground`, the
/// whole raster's extent in longitude/latitude, for a block of a larger one), shorter (slopes come
/// out too low) or longer (too steep). `None` for another system, or where the difference is under
/// half a percent (a scale within 0.995 to 1.005). Aspect isn't affected (both axes stretch alike),
/// so it says nothing.
fn mercator_cell_scale(r: &Raster, function: &str, zf: f64, ground: Option<&rustgis_geom::Extent>) -> Option<CellScale> {
    let lat = match ground {
        Some(g) => g.center().y,
        None => r.extent().center().y,
    };
    let scale = r.crs.mercator_ground_scale(lat).filter(|k| *k > 0.0 && (*k < 0.995 || *k > 1.005))?;
    let place = format!("{:.1}° {}", lat.abs(), if lat < 0.0 { "S" } else { "N" });
    Some(CellScale { raster: r.name.clone(), crs: r.crs.label(), function: function.to_string(), scale, place, zf })
}

/// The zFactor terrain functions take; a value past it is clamped.
const ZFACTOR_RANGE: (f64, f64) = (0.0001, 100_000.0);

/// A Z factor with at least three significant figures (`1.28`, `0.580`, `0.00100`), so a small
/// one isn't rounded away.
fn zfactor_text(zf: f64) -> String {
    let decimals = if zf.is_finite() && zf > 0.0 && zf < 100.0 { (2.0 - zf.log10().floor()).clamp(2.0, 12.0) as usize } else { 2 };
    format!("{zf:.decimals$}")
}

/// The one notice for every step in `steps`, with how many: each raster and function, the factor,
/// and the Z factor that fits where it applies (a `zFactor` of 1 only; another one may already
/// make up for it).
fn cell_scale_note(steps: &[(CellScale, usize)]) -> Option<String> {
    if steps.is_empty() {
        return None;
    }
    let total: usize = steps.iter().map(|(_, n)| *n).sum();
    let items: Vec<String> = steps
        .iter()
        .map(|(c, _)| {
            let (what, flat, steep) =
                if c.function == "hillshade" { ("hillshade", "shaded too flat", "shaded too steep") } else { ("slope", "too low", "too steep") };
            let (place, scale) = (&c.place, c.scale);
            let effect = if scale < 1.0 { flat } else { steep };
            let head = format!("{} ({what}): {} cells are about {scale:.2} times as long on the ground here ({place})", c.raster, c.crs);
            let fit = 1.0 / scale;
            if (c.zf - 1.0).abs() >= 1e-9 {
                // Another zFactor may convert units as well, so the direction of what is left isn't known.
                format!(
                    "{head}, so the result is off unless the zFactor of {} in use already makes up for it; project the DEM to a local system first",
                    c.zf
                )
            } else if (ZFACTOR_RANGE.0..=ZFACTOR_RANGE.1).contains(&fit) {
                format!(
                    "{head}, so the result comes out {effect}; project the DEM to a local system first, or set zFactor {} (right only near {place})",
                    zfactor_text(fit)
                )
            } else {
                // The zFactor that fits is past what the parameter takes, so only projecting helps.
                format!("{head}, so the result comes out {effect}; project the DEM to a local system first")
            }
        })
        .collect();
    Some(format!(
        "{} terrain step{} took a Mercator elevation model's cells as stored, not as long as they are on the ground: {}",
        total,
        if total == 1 { "" } else { "s" },
        items.join("; ")
    ))
}

/// One terrain step that ran with `"method": "ground"`.
#[derive(Clone, PartialEq, Eq)]
struct GroundStep {
    raster: String,
    crs: String,
    function: String,
    /// Latitude or latitude span as text (`38.5° N`, or `30.0° N–60.0° N`), empty when not Mercator.
    place: String,
    /// Whether the Mercator raster's native first axis is north/south (`+axis=neu`), so scaling
    /// runs column by column instead of row by row.
    north_first: bool,
}

fn format_lat(lat: f64) -> String {
    format!("{:.1}° {}", lat.abs(), if lat < 0.0 { "S" } else { "N" })
}

fn mercator_ground_step(r: &Raster, function: &str, ground: Option<&rustgis_geom::Extent>) -> GroundStep {
    let ext = ground.copied().unwrap_or_else(|| r.extent());
    let lo = format_lat(ext.min_y);
    let hi = format_lat(ext.max_y);
    let place = if lo == hi { lo } else { format!("{lo}–{hi}") };
    GroundStep { raster: r.name.clone(), crs: r.crs.label(), function: function.to_string(), place, north_first: r.mercator_north_first() }
}

/// One plain notice for every Mercator terrain step measured on the ground along its northing axis.
fn ground_measured_note(steps: &[(GroundStep, usize)]) -> Option<String> {
    if steps.is_empty() {
        return None;
    }
    let total: usize = steps.iter().map(|(_, n)| *n).sum();
    let all_north_first = steps.iter().all(|(g, _)| g.north_first);
    let any_north_first = steps.iter().any(|(g, _)| g.north_first);
    let how = if all_north_first {
        "column by column"
    } else if any_north_first {
        "by latitude"
    } else {
        "row by row"
    };
    let items: Vec<String> = steps
        .iter()
        .map(|(g, _)| {
            let axis = if g.north_first { "column" } else { "row" };
            format!("{} ({}): {} scaled by {axis} latitude ({})", g.raster, g.function, g.crs, g.place)
        })
        .collect();
    Some(format!(
        "{} terrain step{} measured a Mercator elevation model's cells on the ground {how}: {}",
        total,
        if total == 1 { "" } else { "s" },
        items.join("; ")
    ))
}

/// One plain notice for every non-Mercator terrain step that asked for `"method": "ground"`.
fn ground_ignored_note(steps: &[(GroundStep, usize)]) -> Option<String> {
    if steps.is_empty() {
        return None;
    }
    let total: usize = steps.iter().map(|(_, n)| *n).sum();
    let items: Vec<String> =
        steps.iter().map(|(g, _)| format!("{} ({}): {} kept the default planar cell size", g.raster, g.function, g.crs)).collect();
    Some(format!(
        "{} terrain step{} requested method \"ground\", which only applies to Mercator DEMs: {}",
        total,
        if total == 1 { "" } else { "s" },
        items.join("; ")
    ))
}

/// Parses the optional terrain `"method"` parameter (`"planar"` default, or `"ground"`).
fn terrain_method(p: &Value) -> Result<rasterops::TerrainMethod, String> {
    match p.get("method") {
        None | Some(Value::Null) => Ok(rasterops::TerrainMethod::Planar),
        Some(Value::String(m)) => {
            rasterops::TerrainMethod::named(m).ok_or_else(|| format!("method must be \"planar\" or \"ground\", not \"{m}\""))
        }
        Some(other) => Err(format!("method must be \"planar\" or \"ground\", not {other}")),
    }
}

/// Says `notes` when the result is added.
pub(crate) fn notices(notes: Vec<String>) -> Then {
    Box::new(move |s, _| {
        for note in notes {
            s.notify(note, false);
        }
    })
}

/// What a command that makes its raster on another thread reads of the session, and the work
/// that makes it.
pub(crate) type Start = fn(&Session, &Value) -> Result<Work, String>;

fn background_raster(command: &str) -> Option<(&'static str, &'static str, Start)> {
    let spec = super::spec(command)?;
    let OffTheWindow::Raster { name, start } = spec.off_the_window else { return None };
    Some((spec.id, name, start))
}

/// `command` and what it is called, when it makes its raster on another thread from the app (see
/// [`raster_start`]).
pub fn runs_in_background(command: &str) -> Option<(&'static str, &'static str)> {
    background_raster(command).map(|(id, name, _)| (id, name))
}

/// `command`'s raster made here, or the one the app made on a thread
/// ([`raster_start`]) and handed over as `ran`: a raster another command made isn't taken.
pub(crate) fn made_or_ran(s: &mut Session, p: &Value, command: &str) -> CmdResult {
    let (_, name, work) = background_raster(command).ok_or_else(|| format!("{command} makes no raster"))?;
    if let Some(ran) = p.get("ran").filter(|v| !v.is_null()) {
        let id = ran.as_u64().ok_or("ran is the number of a run the app worked out")?;
        let at = s.work.raster_results.iter().position(|(k, _)| *k == id).ok_or("that run is no longer kept: run it again")?;
        if s.work.raster_results[at].1.ran.is_some_and(|(made_by, _)| made_by != name) {
            return Err(format!("that run made another command's raster, not {name}'s"));
        }
        let c = s.work.raster_results[at].1.continuation.clone().ok_or("the raster has no initiating authority")?;
        s.continuation_owner(&c)?;
        let (_, m) = s.work.raster_results.remove(at);
        s.crs_used_elsewhere.extend(m.crs_used.iter().cloned());
        s.crs_converted_elsewhere.extend(m.crs_converted.iter().cloned());
        return s.resume(&c, |s| add_made(s, m))?;
    }
    let owner = s.continuation()?;
    owner.check()?;
    let made = work(s, p)?;
    // Where a person at a terminal can stop it with Ctrl-C: no work cap, as on the app's thread.
    let control = if s.stoppable { rustgis_analysis::control::Control::stoppable() } else { rustgis_analysis::control::Control::new() };
    let made = rustgis_analysis::run_under(name, &control, || reading_files(name, made))?;
    s.check_continuation(&owner)?;
    add_made(s, made)
}

#[cfg(not(target_arch = "wasm32"))]
/// A command started to make its raster on another thread
/// ([`RasterRun::run`]) while the session goes on: its inputs are taken now (cheaply: the pixels
/// are shared), and a layer read in place from a file is read on the run's thread as the work
/// runs ([`reading_files`]); [`raster_land`] hands the raster to the command, which adds it with undo and
/// history when run again with `ran` (#1291 step 3).
pub struct RasterRun {
    pub id: u64,
    /// What the command is called, for a cancelled run's error.
    pub name: &'static str,
    work: Work,
    capture_inputs: bool,
    /// The map it started on, the one its raster is added to.
    map: u64,
    continuation: crate::policy::Continuation,
}

#[cfg(not(target_arch = "wasm32"))]
impl RasterRun {
    /// Makes the raster, blocking until it's made; `control` stops it and counts its progress (see
    /// [`rustgis_analysis::control`]).
    pub fn run(self, control: &std::sync::Arc<rustgis_analysis::control::Control>) -> Result<Made, String> {
        let inputs = self.capture_inputs.then(rustgis_data::provenance::Capture::start);
        let RasterRun { name, work, map, continuation, .. } = self;
        continuation.check()?;
        let current = continuation.clone();
        let still = std::sync::Arc::new(move || current.check().is_ok()) as crate::render::rustgis_tiles::cache::Still;
        // A bug in the work, as one in a tool, must not take the app down.
        let _ = rustgis_data::raster::crs::take_used();
        let _ = rustgis_data::raster::crs::take_approximated();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            rustgis_data::raster::crs::on_worker(|| {
                crate::render::rustgis_tiles::cache::with_still(still, || {
                    rustgis_analysis::run_under(name, control, || reading_files(name, work))
                })
            })
        }))
        .unwrap_or_else(|payload| {
            let incident = rustgis_data::incident::caught(payload.as_ref());
            Err(rustgis_data::incident::message(name, false, &incident.id))
        });
        let crs_used = rustgis_data::raster::crs::take_used();
        let crs_converted = rustgis_data::raster::crs::take_approximated();
        result.map(|m| Made {
            ran: Some((name, map)),
            continuation: Some(continuation),
            inputs: inputs.as_ref().map_or_else(Vec::new, rustgis_data::provenance::Capture::inputs),
            crs_used,
            crs_converted,
            ..m
        })
    }
}

#[cfg(not(target_arch = "wasm32"))]
/// Starts `command` (one of [`RasterRun`]'s) with `p` on the active map, as
/// it would run, to make its raster on another thread: its parameters checked and its inputs read
/// now. The run belongs to this project: [`raster_land`] refuses it once another project is open.
pub fn raster_start(s: &mut Session, command: &str, p: &Value) -> Result<RasterRun, String> {
    s.start_raster(command, p)
}

/// The most runs from [`raster_start`] waiting to land at once.
#[cfg(not(target_arch = "wasm32"))]
const MAX_RASTER_RUNS: usize = 8;

/// Raw preparation requires the engine's admission token and retains its initiating scope.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn raster_start_raw(s: &mut Session, op: crate::policy::Authorized<crate::policy::RasterOp>) -> Result<RasterRun, String> {
    let crate::policy::RasterOp { spec, params } = op.op();
    let (command, p) = (spec.id, params);
    let continuation = s.continuation()?;
    let (_, name, start) = background_raster(command).ok_or_else(|| format!("{command} doesn't run in the background"))?;
    continuation.check()?;
    // One runs at a time from the app; a few are kept, apart from the downloads' list, so no
    // number of downloads meanwhile pushes a run out. Past them a new run is refused before any
    // work is made for it, rather than forgetting an older one, whose landing would then be told
    // its project was closed.
    if s.work.raster_runs.len() >= MAX_RASTER_RUNS {
        return Err("too many Analysis runs are under way: wait for one to finish".into());
    }
    let current = continuation.clone();
    let still = std::sync::Arc::new(move || current.check().is_ok());
    let work = crate::render::rustgis_tiles::cache::with_still(still, || start(s, p))?;
    s.next_pending = s.next_pending.wrapping_add(1);
    let id = s.next_pending;
    s.work.raster_runs.push((id, continuation.clone()));
    Ok(RasterRun { id, name, work, map: s.map().instance_id(), continuation, capture_inputs: s.capture_project_inputs() })
}

#[cfg(not(target_arch = "wasm32"))]
/// Whether a run from [`raster_start`] still waits for its raster: opening or creating a project
/// drops the runs of the previous one.
pub fn raster_waiting(s: &Session, id: u64) -> bool {
    s.work.raster_runs.iter().any(|(n, c)| *n == id && s.check_continuation(c).is_ok())
}

#[cfg(not(target_arch = "wasm32"))]
/// Forgets a run from [`raster_start`] that won't land (it failed, or its thread couldn't start).
pub fn raster_abandon(s: &mut Session, id: u64) {
    s.work.raster_runs.retain(|(r, _)| *r != id);
}

#[cfg(not(target_arch = "wasm32"))]
/// Hands over a raster [`RasterRun::run`] made, for its command run again with `{"ran": id}`:
/// `Ok(false)` when the run was dropped (another project is open), and an error when another map
/// is active than the one it started on, as for a tool run in the background. A run that failed
/// is forgotten with [`raster_abandon`].
pub fn raster_land(s: &mut Session, id: u64, m: Made) -> Result<bool, String> {
    // A missing run was dropped; a present run with revoked authority or another map must
    // reach its owner/current check and report the refusal, not masquerade as missing.
    if !s.work.raster_runs.iter().any(|(n, _)| *n == id) {
        return Ok(false);
    }
    let c = m.continuation.as_ref().ok_or("the raster has no initiating authority")?;
    s.check_delivery(c)?;
    let owner = s.work.raster_runs.iter().find(|(n, _)| *n == id).map(|(_, c)| c).ok_or("no pending raster with that id")?;
    if !owner.same_run(c) {
        return Err("this raster result belongs to another run".into());
    }
    raster_abandon(s, id);
    if let Some((name, map)) = m.ran
        && map != s.map().instance_id()
    {
        return Err(format!("{name} wasn't added: another map was opened while it ran"));
    }
    // The last two are kept (each a full raster and its GeoTIFF).
    if s.work.raster_results.len() >= 2 {
        s.work.raster_results.remove(0);
    }
    s.work.raster_results.push((id, m));
    Ok(true)
}

/// The output's name the parameters give, else `default`; one over 200 characters is refused (#1888).
fn out_name(p: &Value, default: String) -> Result<String, String> {
    Ok(super::name_given(p, "the output's name", 200)?.unwrap_or(default))
}

/// `gp.env`: sets what it's given of the geoprocessing environment (the extent, the projected
/// system rasters are made in, the cell size in that system's units or in degrees), and answers
/// the whole environment with this computer's memory limits. A system and cell size given together
/// are both checked before either is set. The extent is in longitude/latitude: four numbers that
/// degrees can't hold are refused ([`rustgis_analysis::beyond_degrees`]); a view wider than a
/// turn of longitude is the whole world's, and one panned past ±360 is cut there.
fn environments(s: &mut Session, p: &Value) -> CmdResult {
    if let Some(v) = p.get("extent") {
        let e = match v {
            Value::Null => None,
            Value::String(t) if t == "view" => {
                let m = s.map();
                let (w, h) = s.view_size;
                let e = m.camera.extent(w, h);
                let flat = m.flat();
                let mut ll = Extent::EMPTY;
                for c in
                    [Coord::new(e.min_x, e.min_y), Coord::new(e.max_x, e.max_y), Coord::new(e.min_x, e.max_y), Coord::new(e.max_x, e.min_y)]
                {
                    if let Some(x) = flat.inverse(c) {
                        ll.expand(x);
                    }
                }
                // The view can show the world repeated (#4071). Wider than a turn of longitude it
                // is the whole world's longitudes. Otherwise it stays where it is, as the tools
                // compare longitudes without wrapping at ±180, cut only past ±360, where degrees
                // end. Latitude stays within ±90, which an inverse may pass by its rounding
                // tolerance.
                if !ll.is_empty() {
                    let (min_x, max_x) = if ll.width() > 360.0 { (-180.0, 180.0) } else { (ll.min_x.max(-360.0), ll.max_x.min(360.0)) };
                    ll = Extent::new(min_x, ll.min_y.max(-90.0), max_x, ll.max_y.min(90.0));
                }
                Some(ll)
            }
            Value::String(t) if t == "full" => Some(s.map().full_extent()),
            Value::String(t) => Some(s.map().layer_by_name(t).map(|l| l.extent()).ok_or_else(|| format!("no layer '{t}'"))?),
            Value::Array(a) if a.len() == 4 => {
                let n: Vec<f64> = a.iter().filter_map(Value::as_f64).collect();
                let e = match n.as_slice() {
                    [a, b, c, d] if a < c && b < d => Extent::new(*a, *b, *c, *d),
                    _ => return Err("extent is [minLon, minLat, maxLon, maxLat]".into()),
                };
                // Numbers in metres made the Geostatistical Wizard's grid far past the pole (#4071).
                if rustgis_analysis::beyond_degrees(&e) {
                    return Err(format!("extent is [minLon, minLat, maxLon, maxLat] in degrees ({})", rustgis_analysis::DEGREES_HOLD));
                }
                Some(e)
            }
            _ => return Err("extent is \"view\", \"full\", a layer name, four numbers or null".into()),
        };
        if e.as_ref().is_some_and(Extent::is_empty) {
            return Err("that extent is empty".into());
        }
        s.project.gp_env.extent = e;
    }
    // Both read before either is set, so a bad one changes nothing and says nothing; a cell size
    // given with a system is in its units.
    let mut note = None;
    // A cell size another system had, which a new one doesn't take (in that system's units).
    let mut dropped = None;
    let projected = match p.get("crs") {
        None => s.project.gp_env.projected,
        Some(Value::Null) => None,
        Some(Value::String(t)) if t.trim().is_empty() => None,
        Some(Value::String(t)) => {
            let (crs, compatibility) = rustgis_analysis::projected_crs(t.trim())?;
            note = compatibility;
            // The same system again keeps its cell size; another one starts without one.
            let cell_size = s.project.gp_env.projected.filter(|g| g.crs == crs).and_then(|g| g.cell_size);
            Some(crate::project::ProjectedCells { crs, cell_size })
        }
        Some(_) => return Err("crs is a projected coordinate system (such as \"EPSG:32616\"), or null".into()),
    };
    // Any change of system, to another or to none, drops the old one's cell size.
    if let Some(old) = s.project.gp_env.projected
        && let Some(cell) = old.cell_size
        && projected.is_none_or(|g| g.crs != old.crs)
    {
        dropped = Some((old.crs, cell, projected.is_none()));
    }
    let size = match p.get("cellSize") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(_) => Some(Some(f(p, "cellSize").filter(|c| c.is_finite() && *c > 0.0).ok_or("cellSize is a size above 0")?)),
    };
    if projected.is_none() && size.flatten().is_some_and(|c| c >= 10.0) {
        return Err("cellSize is degrees, above 0 and below 10, without a crs".into());
    }
    if let Some(note) = note {
        s.say(note.prefixed("Environments: its coordinate system"));
    }
    // Said (#2639): always when the system is cleared; on a change of system, unless this call
    // gives the new one its own cell size.
    match (dropped, size) {
        (Some((crs, cell, true)), _) => s.notify(
            format!("Environments: the cell size {cell} in {}'s units was dropped with that system", crs.label()),
            false,
        ),
        // (`cellSize: null` gives the new one none, so it is said too.)
        (Some((crs, cell, false)), None | Some(None)) => s.notify(
            format!(
                "Environments: the cell size {cell} was in {}'s units, so it was dropped with that system: give cellSize for the new one, or each run picks its own",
                crs.label()
            ),
            false,
        ),
        _ => {}
    }
    s.project.gp_env.projected = projected;
    if let Some(size) = size {
        match s.project.gp_env.projected.as_mut() {
            Some(g) => g.cell_size = size,
            None => s.project.gp_env.cell_size = size,
        }
    }
    let env = &s.project.gp_env;
    // The memory limits on this computer (#1291 step 2), so a script or model can see why a run
    // that passes elsewhere is refused here.
    let limits = json!({
        "memory": rustgis_data::memory::physical(),
        "rasterSamples": rustgis_data::raster::max_samples(),
        "outputPixels": rasterops::max_pixels(),
        "pagedFeatures": rustgis_data::ogc::max_paged_features(),
        "densityCells": rustgis_analysis::max_density_cells(),
        "bufferBytes": rustgis_analysis::max_buffer_bytes(),
        "threadScratchBytes": rustgis_analysis::scratch_budget(),
        "undoBytes": s.undo_memory.limit,
        // What the limits follow: the computer, a container's limit, or RUSTGIS_MEMORY_BYTES.
        "memorySource": rustgis_data::memory::source(),
        // What the process holds (layers, tables, rasters, Undo history, copies being made), as of
        // the last command: past half the memory, the limits that follow it plan for less (#2431).
        "heldBytes": rustgis_data::memory::held(),
        // What the computer has free now (null: not known, or RUSTGIS_MEMORY_BYTES is set): the
        // limits plan for no more than this, less what is kept for drawing (#2431).
        "freeBytes": rustgis_data::memory::available(),
        "projectBytes": crate::project::max_bytes(),
        "fileBytes": rustgis_data::io::max_bytes(),
        // The threads one piece of work uses now, and the cores they come from (#1562).
        "threads": rustgis_data::threads::max(),
        "cores": rustgis_data::threads::cores(),
    });
    let projected = env.projected.map(|g| json!({"crs": g.crs.code(), "label": g.crs.label(), "cellSize": g.cell_size}));
    Ok(
        json!({"extent": env.extent.map(|e| [e.min_x, e.min_y, e.max_x, e.max_y]), "cellSize": env.cell_size, "projected": projected, "limits": limits}),
    )
}

/// Parses and writes a process setting as its command does. A startup rollback supplies the
/// generation it wrote, so it can restore the setting only while that write is still current.
pub fn write_process_setting(command: &str, value: &Value, expected: Option<u64>) -> Result<Option<rustgis_data::SettingWrite>, String> {
    use rustgis_data::{source::read_budget, threads};
    match command {
        "gp.threads" => {
            if cfg!(target_arch = "wasm32") {
                return Err("the browser runs everything on one thread".into());
            }
            threads::write_setting(threads::parse(value)?, expected)
        }
        "gp.readBudget" => read_budget::write_setting(read_budget::parse(value)?, expected),
        _ => Err("unknown process setting".into()),
    }
}

/// `gp.threads`: sets the most threads one piece of work uses (#1562), for the whole process
/// (`null`: the default), and says the setting, the threads it gives now, the default's and the
/// cores. The browser runs on one thread, so there it can't be set.
fn threads(_: &mut Session, p: &Value) -> CmdResult {
    use rustgis_data::threads;
    if let Some(v) = p.get("threads") {
        write_process_setting("gp.threads", v, None)?;
    }
    Ok(json!({"threads": threads::setting(), "max": threads::max(), "default": threads::default_max(), "cores": threads::cores()}))
}

/// The cap for complete chunked feature reads, for the process and independent of the project.
/// A cap set that the memory can't give in full is said when it is set; asking gives the budget.
fn read_budget(s: &mut Session, p: &Value) -> CmdResult {
    use rustgis_data::source::read_budget;
    if let Some(value) = p.get("mib") {
        write_process_setting("gp.readBudget", value, None)?;
        if let Some(note) = read_budget::lowered_note() {
            s.notify(note, false);
        }
    }
    Ok(json!({"mib": read_budget::setting(), "bytes": read_budget::bytes()}))
}

/// Curated tool lists: everyday tools, feature analysis and raster analysis.
fn gallery(_: &mut Session, p: &Value) -> CmdResult {
    gallery_list(ps(p, "kind").unwrap_or("ready"))
}

/// A tool gallery's tools (no session needed, so menus can list them without running a command).
pub fn gallery_list(kind: &str) -> CmdResult {
    let ids: &[&str] = match kind {
        "ready" => &["buffer", "dissolve", "countPoints", "clip", "summaryStatistics", "selectByLocation"],
        "feature" => &[
            "buffer",
            "near",
            "clip",
            "erase",
            "intersect",
            "identity",
            "union",
            "symmetricalDifference",
            "update",
            "split",
            "dissolve",
            "convexHull",
            "featureToPoint",
            "simplify",
            "countPoints",
            "calculateGeometry",
        ],
        "raster" => &[],
        k => return Err(format!("unknown gallery '{k}'")),
    };
    let mut out: Vec<Value> = ids
        .iter()
        .filter_map(|id| rustgis_analysis::resolve_published(id).map(|r| r.spec()))
        .map(|t| json!({"id": t.id, "name": t.name, "summary": t.summary, "command": "gp.run"}))
        .collect();
    if kind == "raster" {
        for (id, name, summary) in [
            (
                "raster.function",
                "Raster Functions",
                "Slope (degrees or percent), aspect, hillshade, NDVI, band math, remap, threshold and resampling.",
            ),
            ("analysis.suitability", "Suitability Modeler", "Weighted overlay of scored rasters."),
            ("analysis.viewshed", "Viewshed", "The cells visible from an observer on a DEM."),
            ("analysis.interpolate", "Interpolate (IDW)", "A raster surface from point values."),
        ] {
            out.push(json!({"id": id, "name": name, "summary": summary, "command": id}));
        }
        out.extend(
            rustgis_analysis::published_tools()
                .filter(|t| t.toolbox.to_lowercase().contains("raster"))
                .take(40)
                .map(|t| json!({"id": t.id, "name": t.name, "summary": t.summary, "command": "gp.run"})),
        );
    }
    Ok(Value::Array(out))
}

/// Tells the user what a graph passed to a command lost or changed when it was read: one notice
/// per kind, each with a count.
fn notify_graph_dropped(s: &mut Session, dropped: crate::model::GraphDropped) {
    if dropped.nodes > 0 {
        s.notify(format!("model graph: {} node(s) left out: unreadable, without an id, or with the id of another", dropped.nodes), false);
    }
    if dropped.edges > 0 {
        s.notify(
            format!(
                "model graph: {} connection(s) left out: unreadable, to a missing node or itself, without an input port, or repeating another",
                dropped.edges
            ),
            false,
        );
    }
    if dropped.ids > 0 {
        s.notify(
            format!(
                "model graph: {} node id(s) changed: trimmed of spaces or cut to {} characters (connections naming the old id follow it)",
                dropped.ids,
                crate::model::MAX_NODE_ID
            ),
            false,
        );
    }
    if dropped.positions > 0 {
        s.notify(
            format!("model graph: {} node position(s) changed: not a number (moved to 0, 0) or out of range (clamped)", dropped.positions),
            false,
        );
    }
    if dropped.params > 0 {
        s.notify(format!("model graph: {} node(s) had parameters that were not an object; they were left out", dropped.params), false);
    }
}

/// Reads the `graph` a command was passed, if any, with what reading it left out or changed. The
/// command reports that once it succeeds, so a command that fails says nothing about it.
fn read_graph(p: &Value) -> Result<(Option<crate::project::ModelGraph>, crate::model::GraphDropped), String> {
    let Some(g) = p.get("graph").filter(|g| !g.is_null()) else { return Ok((None, Default::default())) };
    let (graph, dropped) = crate::model::graph_from_json_counted(g)?;
    Ok((Some(graph), dropped))
}

/// Says what the graph a command was passed (rather than a saved model's) lost when read.
fn note_passed_graph(s: &mut Session, p: &Value) {
    if let Some(Ok((_, dropped))) = p.get("graph").filter(|g| !g.is_null()).map(crate::model::graph_from_json_counted) {
        notify_graph_dropped(s, dropped);
    }
}

/// The most characters a model's name takes.
const MAX_MODEL_NAME: usize = 200;

/// Makes a model from a graph, steps or the run history. It stays on the UI thread (the Analyze
/// pane's "New Model From History" calls it there) because no tool runs here: each history run is
/// read once, so the work is linear in the history.
fn new_model(s: &mut Session, p: &Value) -> CmdResult {
    // A name given past its limit is refused, not cut.
    let base = ps(p, "name").map(str::trim).filter(|n| !n.is_empty()).unwrap_or("Model").to_string();
    let length = base.chars().count();
    if length > MAX_MODEL_NAME {
        return Err(format!("name is {length} characters: a model's name takes at most {MAX_MODEL_NAME}"));
    }
    // A graph, steps or the history is one way to make a model: given two, the other would be
    // dropped without a word, so that is refused.
    let given = |k: &str| p.get(k).is_some_and(|v| !v.is_null());
    let ways = usize::from(given("graph")) + usize::from(given("steps")) + usize::from(b(p, "fromHistory").unwrap_or(false));
    if ways > 1 {
        return Err("give a graph, steps or fromHistory, not more than one of them".into());
    }
    let (graph, dropped) = read_graph(p)?;
    // From the history: the successful runs left out for a tool that isn't available, and the
    // steps that read a layer one of them made.
    let (mut from_history, mut unavailable, mut unmade_at) = (false, 0usize, Vec::<usize>::new());
    // A null steps is none given, as the check for more than one way above takes it.
    let steps: Vec<ModelStep> = match p.get("steps").filter(|v| !v.is_null()) {
        _ if graph.is_some() => graph.as_ref().map(crate::model::graph_to_steps).unwrap_or_default(),
        // Steps given past a model's limit are refused, not cut.
        Some(v) => {
            let steps: Vec<ModelStep> = serde_json::from_value(v.clone()).map_err(|e| format!("steps: {e}"))?;
            if steps.len() > crate::model::MAX_NODES {
                return Err(format!("steps has {} entries: a model takes at most {}", steps.len(), crate::model::MAX_NODES));
            }
            steps
        }
        None if b(p, "fromHistory").unwrap_or(false) => {
            from_history = true;
            // Each successful run becomes a step; inputs naming an earlier run's output become
            // references to it, so the model re-runs as a chain.
            let mut steps: Vec<ModelStep> = Vec::new();
            // Each name holds the latest run that made it, with that run's step when it's replayed:
            // a run left out still made what it made, so a later step isn't wired to an older run's
            // output of the same name.
            let mut made: HashMap<&str, Option<usize>> = HashMap::new();
            for r in s.project.gp_history.iter().filter(|r| r.ok) {
                let Some(tool) = super::gp::tool_id(&r.tool) else {
                    unavailable += 1;
                    for name in r.outputs.iter() {
                        made.insert(name.as_str(), None);
                    }
                    continue;
                };
                let mut params = r.params.clone();
                // Only layer parameters can name an earlier output.
                let spec = rustgis_analysis::resolve_published(tool).map(|r| r.spec());
                let is_layer = |k: &str| {
                    spec.and_then(|t| t.params.iter().find(|p| p.name == k)).is_some_and(|p| {
                        matches!(
                            p.kind,
                            rustgis_analysis::ParamKind::Layer
                                | rustgis_analysis::ParamKind::PolygonLayer
                                | rustgis_analysis::ParamKind::LineLayer
                                | rustgis_analysis::ParamKind::PointLayer
                                | rustgis_analysis::ParamKind::RasterLayer
                                | rustgis_analysis::ParamKind::VectorLayer
                        )
                    })
                };
                let mut reads_unmade = false;
                if let Value::Object(o) = &mut params {
                    for (key, v) in o.iter_mut() {
                        if let Some(t) = v.as_str().filter(|_| is_layer(key))
                            // The latest run that made that name (names can be reused).
                            && let Some(&made_by) = made.get(t)
                        {
                            match made_by {
                                Some(k) => *v = json!(format!("%{}", k + 1)),
                                // Made by a run left out: the step reads the layer of that name,
                                // as the project has it, and that is said.
                                None => reads_unmade = true,
                            }
                        }
                    }
                }
                if reads_unmade {
                    unmade_at.push(steps.len());
                }
                for name in r.outputs.iter() {
                    made.insert(name.as_str(), Some(steps.len()));
                }
                steps.push(ModelStep { tool: tool.to_string(), params });
            }
            steps
        }
        None => Vec::new(),
    };
    // A history longer than a model takes keeps its first runs; that is said below. A graph's
    // steps are within the limit already (read_graph refuses a larger graph).
    let replayable = steps.len();
    let steps: Vec<ModelStep> = steps.into_iter().take(crate::model::MAX_NODES).collect();
    // A graph may name tools not installed here (its problems say so); steps may not.
    if graph.is_none() {
        for st in &steps {
            if super::gp::tool_id(&st.tool).is_none() {
                return Err(rustgis_data::error::ErrorCode::UnknownTool.message(format!(
                    "unknown tool '{}'{}",
                    crate::project_log::log_identifier(&st.tool),
                    rustgis_analysis::tool_suggestions(&st.tool)
                )));
            }
        }
    }
    // Steps stay steps (Model Designer shows them as a graph, and saves one).
    let mut name = base.clone();
    let mut i = 1;
    while s.project.models.iter().any(|m| m.name.eq_ignore_ascii_case(&name)) {
        i += 1;
        // The suffix that tells it apart fits within the name's limit: the name given gives way
        // to it, and that is said. A cut that lands on a space keeps no space before the suffix.
        let suffix = format!(" {i}");
        let head: String = base.chars().take(MAX_MODEL_NAME - suffix.chars().count()).collect();
        name = format!("{}{suffix}", head.trim_end());
    }
    let n = steps.len();
    // Of the steps the model keeps.
    let unmade = unmade_at.iter().filter(|&&i| i < n).count();
    s.project.models.push(Model { name: name.clone(), steps, graph });
    s.project.record_model_save(&name, &name);
    notify_graph_dropped(s, dropped);
    let kept = name.chars().count() - if i > 1 { format!(" {i}").chars().count() } else { 0 };
    // Said here, and in the result (`"cut"`), so a caller doesn't say it again.
    let cut = kept < length;
    if cut {
        s.notify(
            format!("Model Designer: a model has that name already, so the name given is cut to {kept} characters to fit \" {i}\""),
            false,
        );
    }
    // From the history: what it can't replay, and where it cuts, each said with its count.
    if unavailable > 0 {
        let said = if unavailable == 1 {
            "1 successful run in the history uses a tool that isn't available, so it's left out".to_string()
        } else {
            format!("{unavailable} successful runs in the history use a tool that isn't available, so they're left out")
        };
        s.notify(format!("{name}: {said}"), false);
    }
    if unmade > 0 {
        s.notify(
            format!("{name}: {unmade} step(s) read a layer made by a run that's left out, so they read the project's layer of that name"),
            false,
        );
    }
    if from_history && replayable > n {
        s.notify(
            format!("{name}: the model takes the first {n} of the {replayable} successful runs it can replay from the history"),
            false,
        );
    }
    let mut answer = json!({"model": name, "steps": n});
    if cut {
        answer["cut"] = json!(true);
    }
    Ok(answer)
}

/// The model a command names (or the last one), or the graph it passes: its name, graph and
/// whether it may touch files (a graph passed in is the caller's own).
pub(crate) fn model_graph(s: &Session, p: &Value) -> Result<(String, crate::project::ModelGraph, bool), String> {
    if let Some(g) = p.get("graph").filter(|g| !g.is_null()) {
        let name = super::within("name", "a model's name", ps(p, "name").unwrap_or("Model"), MAX_MODEL_NAME)?;
        return Ok((name, crate::model::graph_from_json(g)?, true));
    }
    let model = match ps(p, "name") {
        Some(n) => s.project.models.iter().find(|m| m.name.eq_ignore_ascii_case(n)).ok_or_else(|| format!("no model '{n}'"))?,
        None => s.project.models.last().ok_or("the project has no models")?,
    };
    let g = match &model.graph {
        Some(graph) => graph.clone(),
        None => crate::model::checked_steps_to_graph_in(s, &model.steps)?,
    };
    Ok((model.name.clone(), g, s.item_trusted("model", &model.name)))
}

/// Runs a model's graph, or the graph passed: taking the tools the app ran ahead
/// ([`ahead_on_copy`]) whose inputs are still the same.
fn run_model(s: &mut Session, p: &Value) -> CmdResult {
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(ran) = super::reads::take::<super::gp::RanAheads>(s, MODEL_AHEAD) {
        return super::gp::taking(s, ran, |s| run_model_here(s, p));
    }
    run_model_here(s, p)
}

#[cfg(not(target_arch = "wasm32"))]
/// The key of a model's tools run ahead ([`ahead_on_copy`]).
const MODEL_AHEAD: &str = "model.run";

#[cfg(not(target_arch = "wasm32"))]
/// A saved project model and its trust bit captured before background work runs (#5877).
#[derive(Clone, PartialEq)]
pub(crate) struct PreparedModel {
    model: Model,
    trusted: bool,
}

#[cfg(not(target_arch = "wasm32"))]
/// A saved-model snapshot recorded when `model.run` ran on a worker copy (#5877).
pub(crate) struct ModelAhead {
    params: Value,
    prepared: Option<PreparedModel>,
}

#[cfg(not(target_arch = "wasm32"))]
/// Saved-model snapshots recorded on a copy of the session and verified in order at landing,
/// independently of `tools_ahead` so an earlier tool's fallback does not drop the guard (#5877).
pub(crate) enum ModelsAhead {
    Recording(Vec<ModelAhead>),
    Taking(std::collections::VecDeque<ModelAhead>),
}

#[cfg(not(target_arch = "wasm32"))]
/// Resolves the saved project model targeted by `p` (ignoring inline `"graph"` runs).
pub(crate) fn resolved_project_model(s: &Session, p: &Value) -> Option<PreparedModel> {
    if p.get("graph").is_some_and(|g| !g.is_null()) {
        return None;
    }
    let model = match ps(p, "name") {
        Some(n) => s.project.models.iter().find(|m| m.name.eq_ignore_ascii_case(n))?,
        None => s.project.models.last()?,
    };
    Some(PreparedModel { model: model.clone(), trusted: s.item_trusted("model", &model.name) })
}

#[cfg(not(target_arch = "wasm32"))]
/// Explains why a prepared saved-model run can no longer land or start (#5877).
pub(crate) fn model_changed_error(prepared: Option<&PreparedModel>, live: Option<&PreparedModel>, models: &[Model]) -> String {
    match (prepared, live) {
        (Some(was), Some(now)) if !was.model.name.eq_ignore_ascii_case(&now.model.name) => {
            if models.iter().any(|m| m.name.eq_ignore_ascii_case(&was.model.name)) {
                format!(
                    "another model ('{}') is now the last model while '{}' was running: run the model again",
                    now.model.name, was.model.name
                )
            } else {
                format!(
                    "model '{}' is no longer the last model (now '{}') while its run was under way: run the model again",
                    was.model.name, now.model.name
                )
            }
        }
        (Some(was), None) => format!("model '{}' was removed or renamed while its run was under way: run it again", was.model.name),
        (Some(was), Some(_)) => format!("model '{}' changed while its run was under way: run it again", was.model.name),
        (None, Some(now)) => format!("model '{}' was added while its run was under way: run it again", now.model.name),
        (None, None) => "the model changed while its run was under way: run it again".into(),
    }
}

#[cfg(not(target_arch = "wasm32"))]
/// The key of a script's tools run ahead ([`ahead_on_copy`]).
const SCRIPT_AHEAD: &str = "script.run";

#[cfg(not(target_arch = "wasm32"))]
/// `command` (`model.run`, `script.run`, `task.run` or `notebook.run`) run on a copy of the
/// session, made on a thread of its own: it records what each tool it runs read and made, for the
/// command to take instead of running them again, so what the run adds, says, logs and puts in
/// Undo is the same as when it runs here. It stops at a tool that writes files, a plugin's or
/// GeoLibre's, and at a script's line, task's step or notebook's line that may reach outside the
/// session ([`runs_on_a_copy`]): from there the run here runs them as it always has. What it says
/// and how it ends are the run here's to say.
pub(crate) fn ahead_on_copy(s: &Session, command: &'static str, p: &Value) -> super::reads::ReadWork {
    ahead_on_copy_with_sql(s, command, p, Vec::new())
}

#[cfg(not(target_arch = "wasm32"))]
/// Like [`ahead_on_copy`], also preparing `trailing_sql` (`layer.addSql` lines or task steps
/// appearing past the copy-ahead prefix and before any external-file step, #4846).
pub(crate) fn ahead_on_copy_with_sql(
    s: &Session,
    command: &'static str,
    p: &Value,
    trailing_sql: Vec<(usize, super::layer::SqlSpec)>,
) -> super::reads::ReadWork {
    let name = match command {
        SCRIPT_AHEAD => "Run Script",
        "task.run" => "Run Task",
        "notebook.run" => "Run Cells",
        _ => "Run Model",
    };
    let (project, trusted) = (s.project.clone(), s.trusted_models.clone());
    // A task or notebook of the user's own stays one on the copy.
    let (trusted_tasks, trusted_notebooks) = (s.trusted_tasks.clone(), s.trusted_notebooks.clone());
    let item = item_snapshot(s, command, p);
    let readers = s.undo_memory.readers();
    let retained = readers.retain(crate::undo_memory::allocations(&project));
    // The copy takes and keeps the session's whole reads: a model's tools read a layer once.
    let kept_read = s.kept_read.clone();
    // The copy follows the extensions turned on or off here (#1752).
    let extensions = s.extensions().clone();
    let (view_size, active_layer, opened, p) = (s.view_size, s.active_layer, s.opened, p.clone());
    let point_scale = s.point_scale();
    let packages = s.packages_folder.clone();
    let selection_intent = s.selection_intent;
    let (selection_sequence, similar_selected) = (s.selection_sequence.clone(), s.similar_selected);
    // Reserve before the worker starts: its inner reads belong to this admission, even when
    // a newer UI request arrives while this script waits in the queue.
    let selection_admission = s.selection_admission.clone().unwrap_or_else(|| (s.selection_epoch(), Default::default()));
    // What its tools ask of servers and files goes in this session's Diagnostics, as when they
    // run here: the run here takes their results and asks nothing.
    let requests = s.diagnostics.capture();
    // Where a login would be sent, never the login: the copy asks nothing there without it.
    let logins = crate::service_logins::login_origins(s);
    super::reads::ahead(name, command.into(), move || {
        let mut copy = Session::new(project);
        copy.copied_rows = copy.project.maps.iter().flat_map(|m| &m.layers).map(|l| l.dataset.features.allocation_key()).collect();
        copy.requests_into = Some(requests);
        copy.trusted_models = trusted;
        copy.trusted_tasks = trusted_tasks;
        copy.trusted_notebooks = trusted_notebooks;
        copy.set_extensions(extensions);
        copy.view_size = view_size;
        // A zoom to one point on the copy goes where it goes here (Settings › Zoom › Point Scale).
        let _ = copy.set_point_scale(point_scale);
        // A package a script opens unpacks where it does here.
        copy.set_packages_folder(packages);
        copy.active_layer = active_layer;
        copy.opened = opened;
        copy.selection_intent = selection_intent;
        copy.selection_sequence = selection_sequence;
        copy.selection_admission = Some(selection_admission);
        copy.similar_selected = similar_selected;
        // The copy shares this session's rows, which this session already counts in what the
        // process holds (#2431): it neither measures nor adds them again.
        copy.undo_memory.memory = None;
        copy.undo_memory.use_readers(readers);
        copy.kept_read = kept_read;
        copy.sync_policy_generation();
        copy.tools_ahead = Some(super::gp::Ahead::Recording(Vec::new()));
        copy.files_ahead = Some(super::gp::FilesAhead::Recording(Vec::new()));
        copy.grids_ahead = Some(crate::image_grid::Ahead::Recording(Vec::new()));
        copy.zones_ahead = Some(super::imagery::ZonesAhead::Recording(Vec::new()));
        copy.points_ahead = Some(super::imagery::PointsAhead::Recording(Vec::new()));
        copy.models_ahead = Some(ModelsAhead::Recording(Vec::new()));
        copy.geocodes_ahead = Some(super::geocode::Ahead::Recording(Vec::new()));
        copy.searches_ahead = Some(super::stac::Ahead::Recording { answers: Vec::new(), logins });
        rustgis_data::source::duckdb::with_local_passwords(|| {
            let prefix = copy.run(command, &p);
            let mut ran = super::gp::ran_ahead(&mut copy);
            ran.retained = Some(retained);
            ran.item = item;
            // A script's trailing SQL is prepared only when the copy prefix finished cleanly or
            // stopped at the first non-copy line (`NOT_AHEAD`), never after an earlier prefix
            // error (#4846). A task's queries read nothing its other steps make, so those the
            // copy didn't run are prepared whatever stopped it, except after a failed one (#5670).
            let wanted = if command == "task.run" {
                !ran.sql_steps.iter().any(|(_, query)| query.is_err())
            } else {
                match &prefix {
                    Ok(_) => true,
                    Err(e) => e == super::gp::NOT_AHEAD,
                }
            };
            let left: Vec<_> = trailing_sql.into_iter().filter(|(n, _)| ran.sql_steps.iter().all(|(run, _)| run != n)).collect();
            if wanted && !left.is_empty() {
                let held = ran.sql_steps.iter().fold(0usize, |total, (_, query)| total.saturating_add(query.materialized_bytes()));
                ran.sql_steps.extend(prepare_sql_steps_holding(left, held));
            }
            ran
        })
    })
}

#[cfg(not(target_arch = "wasm32"))]
/// The task or notebook `command` runs with `p`, by name, and what it runs: compared when a run
/// ahead lands. `None` for another command, or an item that isn't there (the run says so).
pub(crate) fn item_snapshot(s: &Session, command: &str, p: &Value) -> Option<(String, Value)> {
    let kind = match command {
        "task.run" => "task",
        "notebook.run" => "notebook",
        _ => return None,
    };
    let name = s.item_name(kind, p).ok()?;
    let content = s.item_content(kind, &name)?;
    Some((name, content))
}

#[cfg(all(test, not(target_arch = "wasm32")))]
thread_local! {
    /// Memory budget override for queued SQL step preparation under test so small fixtures can
    /// exercise the cap without allocating tens of megabytes (#5201).
    pub(crate) static SQL_PREPARE_BUDGET: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

#[cfg(all(test, not(target_arch = "wasm32")))]
/// Runs `f` with the queued SQL preparation memory budget set to `limit` bytes on this thread;
/// restores the previous setting on return or unwind (#5201).
pub(crate) fn with_sql_prepare_budget<T>(limit: usize, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<usize>);
    impl Drop for Restore {
        fn drop(&mut self) {
            SQL_PREPARE_BUDGET.with(|cell| cell.set(self.0));
        }
    }
    let previous = SQL_PREPARE_BUDGET.with(|cell| cell.replace(Some(limit)));
    let _restore = Restore(previous);
    f()
}

/// Memory budget for materialized non-streamed `layer.addSql` datasets held simultaneously while
/// preparing queued script or task SQL steps off the window thread (#5201).
///
/// The check runs before each step without pre-estimating query output size, so the first step is
/// never capped and the step that crosses the budget is still kept in full: admitted materialized
/// data can reach the budget plus one step. Once the budget is reached, steps that explicitly pass
/// `"stream": false` are refused before running, while `"stream": true` and automatic-streaming
/// (omitted `"stream"`) steps still run; if one materializes anyway (for example, a small default
/// result or a local Engineering CRS source), its materialized data is dropped, its fresh output
/// files are removed, and that step is refused.
///
/// Uses a 64 MiB floor (enough for typical small multi-query scripts even under memory pressure)
/// and a 1 GiB ceiling (bounding queued worker retention on large machines so a script of many
/// non-streamed queries cannot exhaust RAM before landing).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn sql_prepare_budget() -> usize {
    #[cfg(test)]
    if let Some(limit) = SQL_PREPARE_BUDGET.with(std::cell::Cell::get) {
        return limit;
    }
    rustgis_data::memory::planned(64 << 20, 1 << 30, 1)
}

#[cfg(not(target_arch = "wasm32"))]
/// Runs prepared `layer.addSql` steps sequentially on a worker thread inside a worker-local
/// password scope, checking Cancel between steps, stopping after the first failing query, and
/// advancing progress when multiple queries are queued (#4846, #5201).
///
/// Before each step, once already-prepared materialized datasets reach [`sql_prepare_budget`] (so
/// the first step and the step that crosses the budget are still kept in full, up to the budget
/// plus one step), explicit `"stream": false` steps are refused with `MemoryBudgetExceeded`. Steps
/// with `"stream": true` or automatic streaming (omitted `"stream"`) still run and land if they
/// stream; if one materializes anyway (for example, a small default result or an Engineering CRS
/// source), its materialized data is dropped, its fresh output files are removed, and that step is
/// refused.
pub(crate) fn prepare_sql_steps(
    specs: Vec<(usize, super::layer::SqlSpec)>,
) -> std::collections::VecDeque<(usize, super::layer::PreparedSql)> {
    prepare_sql_steps_with(specs, super::layer::run_sql_spec)
}

#[cfg(not(target_arch = "wasm32"))]
/// [`prepare_sql_steps`] when earlier queries' results already hold `held` bytes of the budget.
fn prepare_sql_steps_holding(
    specs: Vec<(usize, super::layer::SqlSpec)>,
    held: usize,
) -> std::collections::VecDeque<(usize, super::layer::PreparedSql)> {
    prepare_sql_steps_after(specs, held, super::layer::run_sql_spec)
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn prepare_sql_steps_with(
    specs: Vec<(usize, super::layer::SqlSpec)>,
    run_spec: impl FnMut(super::layer::SqlSpec) -> super::layer::PreparedSql,
) -> std::collections::VecDeque<(usize, super::layer::PreparedSql)> {
    prepare_sql_steps_after(specs, 0, run_spec)
}

#[cfg(not(target_arch = "wasm32"))]
fn prepare_sql_steps_after(
    specs: Vec<(usize, super::layer::SqlSpec)>,
    held: usize,
    mut run_spec: impl FnMut(super::layer::SqlSpec) -> super::layer::PreparedSql,
) -> std::collections::VecDeque<(usize, super::layer::PreparedSql)> {
    rustgis_data::source::duckdb::with_local_passwords(|| {
        let total = if specs.len() > 1 { specs.len() } else { 0 };
        rustgis_data::progress::begin(total);
        let budget = sql_prepare_budget();
        let budget_error = |bytes: usize| {
            rustgis_data::error::ErrorCode::MemoryBudgetExceeded.message(format!(
                "queued SQL queries have already materialized {} MiB, at or past the {} MiB preparation limit (the query that crosses it is still kept); use \"stream\": true or filter the query first",
                super::exports::mib(bytes),
                super::exports::mib(budget),
            ))
        };
        let mut held_bytes = held;
        let mut done = std::collections::VecDeque::with_capacity(specs.len());
        for (idx, spec) in specs {
            if rustgis_data::progress::check().is_err() {
                break;
            }
            let budget_reached = held_bytes > 0 && held_bytes >= budget;
            if budget_reached && spec.declines_stream() {
                done.push_back((idx, super::layer::PreparedSql::refused(spec, budget_error(held_bytes))));
                break;
            }
            let refusal_spec = budget_reached.then(|| spec.for_refusal());
            let prepared = run_spec(spec);
            let failed = prepared.is_err();
            let added = prepared.materialized_bytes();
            held_bytes = held_bytes.saturating_add(added);
            if let Some(refusal_spec) = refusal_spec
                && added > 0
            {
                prepared.discard();
                done.push_back((idx, super::layer::PreparedSql::refused(refusal_spec, budget_error(held_bytes))));
                break;
            }
            done.push_back((idx, prepared));
            if failed {
                break;
            }
            if total > 0 && rustgis_data::progress::step(1).is_err() {
                break;
            }
        }
        done
    })
}

#[cfg(not(target_arch = "wasm32"))]
/// Collects `layer.addSql` lines past the script's copy-ahead prefix (`lines[from..]`), stopping
/// before any non-`layer.addSql` command that reaches outside the project (e.g. an export that a
/// later query could read from, #4846).
fn trailing_script_sql(s: &Session, lines: &[(usize, String, Value)], from: usize) -> Vec<(usize, super::layer::SqlSpec)> {
    let mut specs = Vec::new();
    for (line, id, params) in lines.iter().skip(from) {
        if id == "layer.addSql" {
            if let Some(spec) = super::layer::sql_spec_from_params(params) {
                specs.push((*line, spec));
            } else if params.get("ran").is_none_or(Value::is_null) {
                break;
            }
        } else if super::items::touches_files(s, id, params) {
            break;
        }
    }
    specs
}

#[cfg(not(target_arch = "wasm32"))]
struct ScriptPlan {
    prefix_end: usize,
    trailing_sql: Vec<(usize, super::layer::SqlSpec)>,
}

#[cfg(not(target_arch = "wasm32"))]
/// The file-free check used both before desktop dispatch and when preparing the worker.
/// A malformed script is diagnosed by ordinary dispatch. The only refusals here are for
/// queries or table writes that cannot be prepared.
fn script_plan(s: &Session, p: &Value, native: bool) -> Result<Option<ScriptPlan>, String> {
    let Some(script) = ps(p, "script") else { return Ok(None) };
    let Ok(lines) = script_commands(script) else { return Ok(None) };
    if lines.iter().any(needs_prepared_script_line) {
        if !native {
            return Err(
                "this script cannot prepare queries or table writes under its current permissions: run those commands directly".into()
            );
        }
        check_prepared_prefix(s, &lines)?;
    }
    if !native || lines.is_empty() {
        return Ok(None);
    }
    let prefix_end = lines.iter().position(|(_, id, params)| !runs_on_a_copy(s, id, params)).unwrap_or(lines.len());
    let trailing_sql = trailing_script_sql(s, &lines, prefix_end);
    Ok((prefix_end > 0 || !trailing_sql.is_empty()).then_some(ScriptPlan { prefix_end, trailing_sql }))
}

/// Whether a desktop ID call can start background work. A refusal here is determined before
/// admission, so the ordinary inline command can run without repeating any work.
#[cfg(not(target_arch = "wasm32"))]
pub fn script_has_worker(s: &Session, p: &Value) -> bool {
    script_plan(s, p, true).is_ok_and(|plan| plan.is_some())
}

/// Whether a script contains grid queries or table writes that need the background worker.
#[cfg(not(target_arch = "wasm32"))]
pub fn script_needs_worker(p: &Value) -> bool {
    ps(p, "script").and_then(|script| script_commands(script).ok()).is_some_and(|lines| lines.iter().any(needs_prepared_script_line))
}

#[cfg(not(target_arch = "wasm32"))]
fn needs_prepared_script_line((_, id, p): &(usize, String, Value)) -> bool {
    id == "raster.imageGrid" || (super::edit::table_edit_in_background(id).is_some() && p.get("table").is_some_and(|t| !t.is_null()))
}

/// Prepares a native script's replayable prefix and trailing queries (#4846).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn script_ahead(s: &Session, p: &Value, native: bool) -> Result<Option<super::reads::ReadWork>, String> {
    let Some(ScriptPlan { prefix_end, trailing_sql }) = script_plan(s, p, native)? else { return Ok(None) };
    if prefix_end > 0 {
        Ok(Some(ahead_on_copy_with_sql(s, SCRIPT_AHEAD, p, trailing_sql)))
    } else {
        Ok(Some(super::reads::ahead("Run Script", SCRIPT_AHEAD.into(), move || {
            super::gp::RanAheads::from_sql_steps(prepare_sql_steps(trailing_sql))
        })))
    }
}

#[cfg(not(target_arch = "wasm32"))]
/// Refuses an unrecordable prefix before live lines can precede a grid query or table write. Inspect
/// model tool metadata too: their command id alone does not reveal file-producing or plugin steps.
/// Recheck at landing, since a named model may have changed while the script worker ran.
fn check_prepared_prefix(s: &Session, lines: &[(usize, String, Value)]) -> Result<(), String> {
    let Some(last) = lines.iter().rposition(needs_prepared_script_line) else {
        return Ok(());
    };
    let recordable_tool = |id: &str| {
        rustgis_analysis::resolve_published(id)
            .is_some_and(|tool| tool.source() != Some(rustgis_plugins::tools::SOURCE) && !super::gp::writes_files(tool.spec()))
    };
    for (n, id, p) in lines.iter().take(last + 1) {
        let nested = match id.as_str() {
            "model.run" => model_graph(s, p).is_ok_and(|(_, graph, _)| {
                graph
                    .nodes
                    .iter()
                    .filter(|node| node.kind == crate::project::ModelNodeKind::Tool)
                    .all(|node| node.tool.as_deref().is_some_and(recordable_tool))
            }),
            "gp.batch" => ps(p, "tool").is_some_and(recordable_tool),
            _ => true,
        };
        if !nested || !runs_on_a_copy(s, id, p) {
            return Err(format!(
                "line {n} ({id}) cannot be prepared before the queries or table writes: run the setup and prepared commands as separate scripts"
            ));
        }
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
/// Whether a script line can run on a copy of the session ([`ahead_on_copy`]).
/// The first line ineligible for the copy runs on the live session.
pub(crate) fn runs_on_a_copy(s: &Session, id: &str, params: &Value) -> bool {
    if super::edit::table_edit_in_background(id).is_some() {
        return params.get("table").is_some_and(|t| !t.is_null()) && params.get("layer").is_none_or(Value::is_null);
    }
    // The copy is given no saved login.
    if id == "stac.search" && super::stac::sends_login(s, params) {
        return false;
    }
    // SQL pane results (`"ran"`) live on the live session, not on a copy (#4846).
    if id == "layer.addSql" && params.get("ran").is_some_and(|v| !v.is_null()) {
        return false;
    }
    match super::spec(id).map(|spec| spec.on_a_copy).unwrap_or(OnACopy::No) {
        OnACopy::No => false,
        // The nested tools of a model or batch are checked as they run. Grid headers and
        // batch input files are read on the copy and taken during replay.
        OnACopy::Yes => true,
        OnACopy::UnlessItTouchesFiles => !super::items::touches_files(s, id, params),
    }
}

fn run_model_here(s: &mut Session, p: &Value) -> CmdResult {
    #[cfg(not(target_arch = "wasm32"))]
    if p.get("graph").is_none_or(Value::is_null) {
        let current = resolved_project_model(s, p);
        match &mut s.models_ahead {
            Some(ModelsAhead::Recording(models)) => {
                models.push(ModelAhead { params: p.clone(), prepared: current });
            }
            Some(ModelsAhead::Taking(models)) => {
                if let Some(next) = models.pop_front() {
                    if next.params != *p {
                        return Err("the script's prepared model changed: run the script again".into());
                    }
                    if next.prepared != current {
                        return Err(model_changed_error(next.prepared.as_ref(), current.as_ref(), &s.project.models));
                    }
                }
            }
            None => {}
        }
    }
    // A model saved as steps runs as steps: `%n` may stand anywhere in them, and inputs may be files.
    if p.get("graph").is_none_or(Value::is_null) {
        let model = match ps(p, "name") {
            Some(n) => s.project.models.iter().find(|m| m.name.eq_ignore_ascii_case(n)),
            None => s.project.models.last(),
        };
        if let Some(m) = model.filter(|m| m.graph.is_none()).cloned() {
            let trusted = s.item_trusted("model", &m.name);
            if trusted {
                return run_steps(s, m);
            }
            let name = m.name.clone();
            return s.narrowed(crate::policy::Narrow::Item { kind: "model", name }, |s| run_steps(s, m))?;
        }
    }
    let (name, _, trusted) = model_graph(s, p)?;
    let op = s.authorize_model(p)?;
    let out = if trusted || p.get("graph").is_some_and(|g| !g.is_null()) {
        crate::model::run(s, op)?
    } else {
        s.narrowed(crate::policy::Narrow::Item { kind: "model", name }, |s| crate::model::run(s, op))??
    };
    // Said once the run went ahead, not for one that was refused.
    note_passed_graph(s, p);
    Ok(out)
}

/// The stored source and destination names used by graph saving and its provenance check. A name
/// over its limit is refused, not cut.
pub(crate) fn model_save_names(p: &Value) -> Result<(String, String), String> {
    let name = ps(p, "name").map(str::trim).filter(|n| !n.is_empty()).ok_or("name is required")?;
    let name = super::within("name", "a model's name", name, MAX_MODEL_NAME)?;
    let new_name = match ps(p, "rename").map(str::trim).filter(|n| !n.is_empty()) {
        Some(n) => super::within("rename", "a model's name", n, MAX_MODEL_NAME)?,
        None => name.clone(),
    };
    Ok((name, new_name))
}

/// Saves a graph as a model, replacing the one of that name (or adding it).
fn save_model(s: &mut Session, p: &Value) -> CmdResult {
    let (name, new_name) = model_save_names(p)?;
    let (g, dropped) = read_graph(p)?;
    let g = g.ok_or("graph is required")?;
    let i = s.project.models.iter().position(|m| m.name.eq_ignore_ascii_case(&name));
    if !new_name.eq_ignore_ascii_case(&name) && s.project.models.iter().any(|m| m.name.eq_ignore_ascii_case(&new_name)) {
        return Err(format!("a model named '{new_name}' already exists"));
    }
    let model = Model { name: new_name.clone(), steps: crate::model::graph_to_steps(&g), graph: Some(g) };
    // A model that came in a file stays one when saved over (or renamed): its tools still may not
    // touch files. So does a graph saved as `imported`.
    match i.and_then(|i| s.project.models.get_mut(i)) {
        Some(m) => *m = model,
        None => s.project.models.push(model),
    }
    s.project.record_model_save(&name, &new_name);
    s.trusted_models.remove(&name.to_ascii_lowercase());
    notify_graph_dropped(s, dropped);
    Ok(json!({"model": new_name}))
}

/// A model as Script pane lines ([`crate::model::script`]).
fn model_script(s: &mut Session, p: &Value) -> CmdResult {
    let (name, g, trusted) = model_graph(s, p)?;
    // A script is the user's own and may touch files, which a model from a file may not.
    // A graph passed is the caller's own, as `model.run` takes it, unless it goes by the name of
    // a model from a file.
    let from_file = |n: &str| s.project.models.iter().any(|m| m.name.eq_ignore_ascii_case(n)) && !s.item_trusted("model", n);
    if !trusted || ps(p, "name").is_some_and(from_file) {
        return Err(ErrorCode::OperationNotPermitted
            .message(format!("{name} came in a file, so it can't become a script; make a new model with its steps")));
    }
    // A run of steps reads `%n` and layers otherwise than a graph's connections do.
    if p.get("graph").is_none_or(Value::is_null) && s.project.models.iter().any(|m| m.name.eq_ignore_ascii_case(&name) && m.graph.is_none())
    {
        return Err(format!("{name} is saved as steps; open it in Model Designer and copy it from there"));
    }
    let script = crate::model::script(s, &g)?;
    if script.numbered > 0 {
        s.notify(format!("model.script: {} result name(s) already taken are written numbered", script.numbered), false);
    }
    note_passed_graph(s, p);
    Ok(json!({"model": name, "text": script.text, "layers": script.layers}))
}

/// A model as a `*.model.json` file: written to `path`, or its text returned.
fn export_model(s: &mut Session, p: &Value) -> CmdResult {
    if ps(p, "path").is_some() {
        return super::exports::file_command(s, "model.export", p, |s, out| {
            let (name, text) = model_file(s, p, out)?;
            // What the graph passed left out is said once the file is out, and not at all of one
            // that couldn't be written.
            let (_, left_out) = s.holding_notices(|s| note_passed_graph(s, p));
            let left_out = left_out.into_iter().map(|n| rustgis_data::loss::Note { loss: n.loss(), text: n.text, tally: None });
            let answer = json!({"model": name, "path": out.path});
            Ok(super::exports::Made { notes: left_out.collect(), ..super::exports::Made::new(text, answer) })
        });
    }
    let (name, text) = model_file(s, p, super::exports::Output::UNLIMITED)?;
    let text = String::from_utf8(text).map_err(|e| e.to_string())?;
    let file: String = name.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    note_passed_graph(s, p);
    Ok(json!({"model": name, "fileName": format!("{file}.model.json"), "text": text}))
}

/// The model `p` names, and its `*.model.json` file for `out`, with what writing it leaves out
/// said.
fn model_file(s: &mut Session, p: &Value, out: super::exports::Output<'_>) -> Result<(String, Vec<u8>), String> {
    let (name, g, _) = model_graph(s, p)?;
    let (text, report) = crate::durable::output_owned(g, |g| out.json_pretty(&crate::model::to_file(&name, g)))?;
    crate::durable::notify(s, &report);
    Ok((name, text))
}

/// Runs a model saved as steps (no graph) in order, putting each step's output layer name in place
/// of `%n` anywhere in the parameters, as models always ran before Model Designer drew graphs.
fn run_steps(s: &mut Session, model: Model) -> CmdResult {
    if model.steps.is_empty() {
        return Err(format!("{} has no steps", model.name));
    }
    // A model that came in a file (an opened project, or an imported tool) may not touch files.
    // Each step is checked as the `gp.run` it is, tool and all, as Model Designer's graphs are.
    if !s.item_trusted("model", &model.name)
        && let Some((i, st)) = model
            .steps
            .iter()
            .enumerate()
            .find(|(_, st)| super::items::touches_files(s, "gp.run", &json!({"tool": st.tool, "params": st.params})))
    {
        return Err(ErrorCode::OperationNotPermitted.message(format!(
            "step {} ({}) reads or writes files, uses the network or runs other software, which a model from a file can't do; make a new model with that step to run it",
            i + 1,
            st.tool
        )));
    }
    // The parameters the steps ignore are said once for the run, as a graph's run says them
    // (#2307). A failed run's error carries them, as its notices go back with its changes.
    let mut ignored = Vec::new();
    let res = run_step_list(s, &model, &mut ignored);
    let said = crate::model::ignored_summary(&ignored);
    match res {
        Err(e) if !said.is_empty() => Err(format!("{e}; {said}")),
        res => {
            if !said.is_empty() {
                s.warn(said);
            }
            res
        }
    }
}

/// Runs each of a model's steps in order ([`run_steps`]), collecting into `ignored` what each
/// step's tool ignores ([`super::gp::ignored_params`]).
fn run_step_list(s: &mut Session, model: &Model, ignored: &mut Vec<String>) -> CmdResult {
    let mut outputs: Vec<String> = Vec::new();
    let mut ran = Vec::new();
    for (i, st) in model.steps.iter().enumerate() {
        let mut params = st.params.clone();
        crate::model::resolve_step_inputs(&st.tool, &mut params, &outputs, i)?;
        let before = s.project.gp_history.len();
        let r =
            super::gp::run_step(s, &st.tool, &params).map_err(|e| ErrorCode::with_context(&e, format!("step {} ({})", i + 1, st.tool)))?;
        // Said once for the run; a failing step's error names its own keys already.
        if let Some(said) = rustgis_analysis::resolve_published(&st.tool).and_then(|r| super::gp::ignored_params(r.spec(), &params)) {
            ignored.push(said);
        }
        // A step that made no layer leaves nothing for a later %n to use.
        let out =
            (s.project.gp_history.len() > before).then(|| s.project.gp_history.last().and_then(|h| h.outputs.first().cloned())).flatten();
        outputs.push(out.unwrap_or_default());
        ran.push(json!({"step": i + 1, "tool": st.tool, "result": r}));
    }
    Ok(json!({"model": model.name, "ran": ran}))
}

/// Runs a script of commands, one per line (`id {json}`), stopping at the first error. Scripts
/// typed in the Script pane or passed on the command line are the user's own, so they may use
/// any command, files included; notebooks vet cells that came from files before running them.
/// The whole script is one undo step, none when no line changed what undo restores
/// ([`Session::shared_step`]): its lines only read the project, moved the view, wrote files
/// elsewhere, left a request, or said they changed nothing.
pub(crate) fn run_script(s: &mut Session, p: &Value) -> CmdResult {
    // Run by itself (not as a step of a task or another command), its lines are its caller's own.
    let asked = s.policy_top_level();
    run_script_as(s, p, asked)
}

/// [`run_script`], whose lines are the caller's own when `asked`: a model's line with a key its
/// command doesn't read is then refused ([`Session::unread_keys`]). A notebook's cells, saved by
/// whoever wrote them, are not.
pub(crate) fn run_script_as(s: &mut Session, p: &Value, asked: bool) -> CmdResult {
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(ran) = super::reads::take::<super::gp::RanAheads>(s, SCRIPT_AHEAD) {
        return super::gp::taking(s, ran, |s| run_script_here(s, p, true, asked));
    }
    run_script_here(s, p, false, asked)
}

/// Runs a script's lines in order ([`run_script`]); a prepared desktop run requires every table
/// write to consume its recorded worker result under the live line's ordinary authorization.
fn run_script_here(s: &mut Session, p: &Value, prepared: bool, asked: bool) -> CmdResult {
    let _ = prepared;
    let script = ps(p, "script").ok_or("script is required")?;
    let lines = script_commands(script)?;
    // A model's script is refused whole before its first line runs: an earlier line could
    // otherwise write a file, send a request or move Undo before a later line is refused.
    if asked
        && s.policy_model_written()
        && let Some(why) = s.unread_script_lines_refusal(&lines)
    {
        return Err(why);
    }
    #[cfg(not(target_arch = "wasm32"))]
    if prepared {
        check_prepared_prefix(s, &lines)?;
    }
    let mut out = Vec::new();
    for (n, id, params) in lines {
        let spec = *s.registry.get(&id).ok_or_else(|| {
            ErrorCode::UnknownCommand.message(format!(
                "line {n}: unknown command '{}'{}",
                crate::project_log::log_identifier(&id),
                s.command_suggestions(&id)
            ))
        })?;
        // On a copy of the session ([`ahead_on_copy`]): from a line that may reach outside it,
        // the run here runs the rest. A notebook's cell can't write a table, and the run here
        // takes no record of the try.
        #[cfg(not(target_arch = "wasm32"))]
        if matches!(s.tools_ahead, Some(super::gp::Ahead::Recording(_)))
            && (!runs_on_a_copy(s, &id, &params) || (s.notebook_running && super::edit::table_edit_in_background(&id).is_some()))
        {
            return Err(super::gp::NOT_AHEAD.into());
        }
        // Keys it doesn't read: a model's script stops here, anyone else's line runs without them.
        s.unread_keys(&spec, &params, asked)
            .map_err(|error| ErrorCode::with_context(&error, format!("line {n}: {}", crate::project_log::log_identifier(&id))))?;
        s.composite_conditions(&spec, &params)
            .map_err(|error| ErrorCode::with_context(&error, format!("line {n}: {}", crate::project_log::log_identifier(&id))))?;
        let op = s
            .authorize(&id, &params)
            .map_err(|e| ErrorCode::with_context(&e, format!("line {n} ({})", crate::project_log::log_identifier(&id))))?;
        let invoke = |s: &mut Session| steps_of(s, |s| s.invoke(op, crate::policy::Txn::Shared));
        #[cfg(not(target_arch = "wasm32"))]
        let r = if super::edit::table_edit_in_background(&id).is_some() && params.get("table").is_some_and(|t| !t.is_null()) {
            super::edit::script_table(s, &id, &params, prepared, invoke)
        } else if id == "layer.addSql"
            && let Some(sql_ready) = super::gp::take_script_sql(s, n)
        {
            super::reads::taking(s, super::layer::ADD_SQL_AHEAD, sql_ready, invoke)
        } else {
            invoke(s)
        };
        #[cfg(target_arch = "wasm32")]
        let r = invoke(s);
        let r = r.map_err(|e| ErrorCode::with_context(&e, format!("line {n}: {}", crate::project_log::log_identifier(&id))))?;
        out.push(json!({"line": n, "command": id, "result": r}));
    }
    // An undo step only when a line edited ([`Session::shared_step`]); run inside a task, the
    // task's account, earlier steps included, decides.
    s.request_only = !s.shared_steps.edited;
    Ok(json!({"ran": out}))
}

/// `run` as a step of the command running now ([`Session::steps_running`] counts it, on every
/// path, a panic included, which is raised again).
pub(crate) fn steps_of<T>(s: &mut Session, run: impl FnOnce(&mut Session) -> T) -> T {
    s.steps_running += 1;
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(s)));
    s.steps_running = s.steps_running.saturating_sub(1);
    r.unwrap_or_else(|p| std::panic::resume_unwind(p))
}

/// Maximum script lines: execution refuses longer input before any command runs.
/// The Script pane colors at most this many lines.
pub const MAX_SCRIPT_LINES: usize = 10_000;

/// Whether command `id` can't run in a script: scripts and notebooks (which would run scripts), and
/// the interface's `ui.*` commands. The Script pane marks such a line with the same rule.
pub fn refused_in_script(id: &str) -> bool {
    id.starts_with("script.") || id.starts_with("ui.") || id == "notebook.run"
}

/// A script's commands, as `(line, id, params)` with 1-based lines: one `id {json}` per line,
/// blank lines and `#` comments skipped. A line that isn't JSON, or a command that can't run in
/// a script (scripts, notebooks, `ui.*`), is an error naming its line.
pub fn script_commands(script: &str) -> Result<Vec<(usize, String, Value)>, String> {
    let mut out = Vec::new();
    for (n, line) in script.lines().enumerate().take(MAX_SCRIPT_LINES + 1) {
        if n == MAX_SCRIPT_LINES {
            return Err(format!("the script has more than {MAX_SCRIPT_LINES} lines; split it before running"));
        }
        if let Some(parsed) = crate::script_line(line) {
            let (id, params) = parsed.map_err(|e| format!("line {}: {e}", n + 1))?;
            out.push((n + 1, id, params));
        }
    }
    Ok(out)
}

/// Where in `script` a run stopped, from its `error`: the line (1-based) and, when that line's JSON
/// doesn't read, the column of its error in the line (1-based, in characters, as an editor counts).
/// `None` for an error that names no line of `script`. The Script pane marks the line and goes to
/// it (#2815). It reads the `line {n}` that `run_script`'s and [`script_commands`]' stops at a line
/// start with (or put after a coded primary paragraph), rather than returning a separate line, which would change the error type
/// every caller of a command shares; `a_scripts_error_says_where_it_stopped` pins the stops that start
/// with a line (except the `check_prepared_prefix` refusal) and the line cap.
/// Of the stops of a run of a script's lines, three name no line, so they leave no mark: the line
/// cap, `NOT_AHEAD`, and the refusal of a script that can't prepare its queries or table writes
/// under its permissions. The refusal of `check_prepared_prefix`, from a run ahead or the run that
/// uses it, does name its line and is marked like any other stop.
pub fn script_error_at(script: &str, error: &str) -> Option<(usize, Option<usize>)> {
    // Coded primary summaries keep the script wrapper at the start of technical context.
    let failure = Fail::from_legacy(error);
    let error = if failure.code().is_some() {
        let body = failure.body();
        if body.starts_with("line ") { body } else { body.split_once("\n\n")?.1 }
    } else {
        error
    };
    let rest = error.strip_prefix("line ")?;
    let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    if !rest[digits..].starts_with([':', ' ']) {
        return None;
    }
    let n: usize = rest[..digits].parse().ok()?;
    let line = script.lines().nth(n.checked_sub(1)?)?;
    Some((n, json_error_column(line)))
}

/// The column (1-based, in characters) where `line`'s JSON stops reading, read as
/// [`crate::script_line`] reads it; `None` when it reads or there is none. serde counts its column
/// in bytes from the JSON's start.
fn json_error_column(line: &str) -> Option<usize> {
    let (_, json, start) = crate::parameters::script_parts(line);
    if json.is_empty() {
        return None;
    }
    let e = serde_json::from_str::<Value>(json).err()?;
    let mut at = (start + e.column().saturating_sub(1)).min(line.len());
    while !line.is_char_boundary(at) {
        at -= 1;
    }
    Some(line[..at].chars().count() + 1)
}

/// One raster function's output pixels on `r`'s grid, or a resample's on `target`'s (from
/// [`resample_target`]). A remap adds its ranges that match nothing to `remaps`, and whether it
/// left any cell with a value.
/// `ground`, for `r` a part of a larger raster read a block at a time, is the whole's: a function
/// over a cell's neighbours measures its cells as on the whole (`rasterops::slope_on`).
fn apply_function(
    r: &Raster,
    p: &Value,
    target: Option<&Raster>,
    extras: &[rasterops::ExtraBand<'_>],
    remaps: &mut Remaps,
    ground: Option<&rustgis_geom::Extent>,
    core: Option<([usize; 4], bool)>,
) -> Result<Vec<f32>, String> {
    let band = band_of(p, r)?;
    let zf = f(p, "zFactor").unwrap_or(1.0).clamp(ZFACTOR_RANGE.0, ZFACTOR_RANGE.1);
    let function = ps(p, "function").ok_or("function is required")?;
    // Whether this input holds cells outside its block's own (margins its neighbours read too,
    // for this step or a later one): a count over all of it is then at most so many.
    let whole = [0, 0, r.width as usize, r.height as usize];
    let at_most = core.is_some_and(|(kept, later)| later || kept != whole);
    let terrain = match function {
        "slope" => Some(match p.get("units") {
            None => rasterops::TerrainFunction::Slope,
            Some(Value::String(units)) if units == "degrees" => rasterops::TerrainFunction::Slope,
            Some(Value::String(units)) if units == "percent" => rasterops::TerrainFunction::SlopePercent,
            _ => return Err("slope units must be degrees or percent".into()),
        }),
        "aspect" => Some(rasterops::TerrainFunction::Aspect),
        "hillshade" => Some(rasterops::TerrainFunction::Hillshade {
            azimuth: f(p, "azimuth").unwrap_or(315.0),
            altitude: f(p, "altitude").unwrap_or(45.0).clamp(0.0, 90.0),
        }),
        _ => None,
    };
    if let Some(terrain) = terrain {
        let method = terrain_method(p)?;
        let compute_edges = b(p, "computeEdges").unwrap_or(true);
        let (core, at_most) = core.unwrap_or(([0, 0, r.width as usize, r.height as usize], false));
        let zf = if function == "aspect" { 1.0 } else { zf };
        let (pixels, mut edges, overflow) = rasterops::terrain_reported(r, band, zf, ground, Some(core), method, terrain, compute_edges)?;
        if overflow > 0 && ground.is_none() {
            return Err(format!("{overflow} {}", rasterops::PERCENT_OVERFLOW));
        }
        edges.at_most = at_most;
        remaps.terrain.push((format!("{} ({function})", r.name), edges));
        match method {
            rasterops::TerrainMethod::Planar => {
                if function != "aspect"
                    && let Some(note) = mercator_cell_scale(r, function, zf, ground)
                {
                    // Every step counts, also one the same as an earlier step of the chain.
                    match remaps.cell_scale.iter_mut().find(|(c, _)| *c == note) {
                        Some((_, n)) => *n = n.saturating_add(1),
                        None => remaps.cell_scale.push((note, 1)),
                    }
                }
            }
            rasterops::TerrainMethod::Ground => {
                if r.crs.is_mercator() {
                    if function != "aspect" {
                        let note = mercator_ground_step(r, function, ground);
                        match remaps.ground_measured.iter_mut().find(|(c, _)| *c == note) {
                            Some((_, n)) => *n = n.saturating_add(1),
                            None => remaps.ground_measured.push((note, 1)),
                        }
                    }
                } else {
                    let note = GroundStep {
                        raster: r.name.clone(),
                        crs: r.crs.label(),
                        function: function.to_string(),
                        place: String::new(),
                        north_first: false,
                    };
                    match remaps.ground_ignored.iter_mut().find(|(c, _)| *c == note) {
                        Some((_, n)) => *n = n.saturating_add(1),
                        None => remaps.ground_ignored.push((note, 1)),
                    }
                }
            }
        }
        return Ok(pixels);
    }
    match function {
        "ndvi" => {
            let (nir, red) = (super::raster::band_number(p, "nir", 4)?, super::raster::band_number(p, "red", 3)?);
            let (cells, past) = rasterops::band_math_reported(r, &format!("(b{nir} - b{red}) / (b{nir} + b{red})"))?;
            remaps.past_f32.push((r.name.clone(), past, at_most));
            Ok(cells)
        }
        "bandMath" => {
            let expr = ps(p, "expression").ok_or("expression is required (b1, b2… with + - * /)")?;
            let (cells, past) = rasterops::band_math_with_extras(r, expr, extras)?;
            remaps.past_f32.push((r.name.clone(), past, at_most));
            Ok(cells)
        }
        "remap" | "threshold" => {
            let ranges: Vec<(f64, f64, f64)> = if ps(p, "function") == Some("threshold") {
                let v = f(p, "value").ok_or("value is required")?;
                vec![(f64::NEG_INFINITY, v, 0.0), (v, f64::INFINITY, 1.0)]
            } else {
                p.get("ranges")
                    .and_then(Value::as_array)
                    .ok_or("ranges is [[lo, hi, value], …]")?
                    .iter()
                    .take(1000)
                    .map(|x| {
                        let n: Vec<f64> = x.as_array().map(|a| a.iter().filter_map(Value::as_f64).collect()).unwrap_or_default();
                        match n.as_slice() {
                            [lo, hi, v] => Ok((*lo, *hi, *v)),
                            _ => Err("each range is [lo, hi, value]".to_string()),
                        }
                    })
                    .collect::<Result<_, _>>()?
            };
            let remap = rasterops::remap(r, band, &ranges, b(p, "keep").unwrap_or(false))?;
            remaps.empty.extend(remap.empty.into_iter().map(|(lo, hi)| (r.name.clone(), lo, hi)));
            remaps.past_f32.push((r.name.clone(), remap.past_f32, at_most));
            if !rasterops::has_values(&remap.cells, r.width as usize)? {
                remaps.emptied.get_or_insert_with(|| r.name.clone());
            }
            Ok(remap.cells)
        }
        "resample" => rasterops::resample_to(r, band, target.ok_or("target (a raster to match) is required")?),
        other => Err(format!("unknown raster function '{other}'")),
    }
}

/// The raster a resample step (`p`) takes the grid of: none for another function. Its size is
/// checked as it is read ([`read_target`]).
fn resample_target(s: &Session, p: &Value) -> Result<Option<Input>, String> {
    if ps(p, "function") != Some("resample") {
        return Ok(None);
    }
    Ok(Some(raster_of(s, resample_target_name(p)?.ok_or("target (a raster to match) is required")?)?))
}

/// A resample's target ([`resample_target`]) read for the work, refused past this computer's cells.
fn read_target(t: Option<&Input>) -> Result<Option<Read>, String> {
    let Some(t) = t else { return Ok(None) };
    let t = t.read()?;
    if t.width as usize * t.height as usize > rasterops::max_pixels() {
        return Err(rustgis_data::error::ErrorCode::MemoryBudgetExceeded
            .message(format!("the target grid is larger than this computer's {} cells", rasterops::max_pixels())));
    }
    Ok(Some(t))
}

fn raster_function(s: &mut Session, p: &Value) -> CmdResult {
    made_or_ran(s, p, "raster.function")
}

/// One extra raster layer referenced by a `bandMath` expression, with the distinct 0-based bands
/// it reads.
struct BandMathLayer {
    input: Input,
    bands: Vec<usize>,
}

/// One earlier step's output referenced by a `bandMath` expression in `raster.functionChain`.
struct BandMathStep {
    step: usize,
    id: String,
}

/// Identity and display name of the map layer whose grid a chain step currently uses.
#[derive(Clone)]
struct GridOrigin {
    layer_id: u32,
    name: String,
}

/// What a `bandMath` step's primary raster (its `b1`, `b2`…) is when planning quoted names.
enum BandMathPrimary<'a> {
    /// A map raster layer (`raster.function`, or a chain step reading a map layer), with an
    /// optional legacy held-raster alias (`src.held().name`) on step 1 of a legacy chain.
    Layer { src: &'a Input, legacy_held: Option<&'a str> },
    /// An earlier step's output in `raster.functionChain`: its 0-based index, optional legacy
    /// aliases (`(map_layer_name, held_raster_name)` in chains with no `id` or `input`), and the
    /// origin layer of its grid (for resampling notices and deduplication).
    Step { index: usize, legacy_aliases: Option<(&'a str, &'a str)>, grid: GridOrigin },
}

/// A declared step `id` in `raster.functionChain` with its 0-based step index: indices before the
/// current step resolve to that earlier step's output, while current or later indices are refused
/// as forward references before falling back to map layers.
struct DeclaredStepId<'a> {
    index: usize,
    id: &'a str,
}

/// What `function_work` or a `bandMath` step in `function_chain_work` reads of the session: any
/// quoted references to the primary raster itself, every distinct earlier step output referenced,
/// every distinct other map layer referenced with its bands, and any explicit resampling override.
struct BandMathPlan {
    /// Map layer id of the primary raster's grid (for resampling deduplication).
    primary_layer_id: u32,
    /// Display name of the primary raster's grid (for resampling notices).
    primary_name: String,
    /// Quoted `(layer_name, band)` pairs bound to the primary raster's own bands in
    /// [`collect_extra_bands`].
    primary_bands: Vec<(String, usize)>,
    step_extras: Vec<BandMathStep>,
    extras: Vec<BandMathLayer>,
    resampling: Option<rustgis_analysis::warp::Method>,
}

/// Owned pixel storage for extra `bandMath` bands: either borrowed from a same-grid `Read` raster
/// or earlier step output, or extracted from a resampled raster projected onto the primary grid.
enum ExtraStorage {
    SameGrid { layer: String, read: Read, bands: Vec<usize> },
    SameGridStep { layer: String, raster: std::sync::Arc<Raster> },
    Resampled { layer: String, source: ExtraSource, bands: Vec<(usize, Vec<f32>)>, nodata: Option<f64> },
}

/// Records the cells `pixels`, a `bandMath` over `input`, leaves empty outside one of the rasters
/// in `storage` that was resampled onto its grid (one on the same grid covers every cell).
fn record_outside(
    input: &Raster,
    p: &Value,
    pixels: &[f32],
    plan: Option<&BandMathPlan>,
    storage: &[ExtraStorage],
    remaps: &mut Remaps,
) -> Result<(), String> {
    let (Some(plan), Some(expr)) = (plan, ps(p, "expression")) else { return Ok(()) };
    let (mut names, mut others) = (Vec::<&str>::new(), Vec::<&Raster>::new());
    for item in storage {
        if let ExtraStorage::Resampled { layer, source, .. } = item {
            names.push(layer);
            others.push(source);
        }
    }
    let n = rasterops::count_outside(input, expr, &collect_extra_bands(input, Some(plan), storage), pixels, &others)?;
    if n > 0 {
        remaps.outside.push((plan.primary_name.clone(), names.join(" or "), n));
    }
    Ok(())
}

/// Resolves a quoted `bandMath` raster name across raster layers only, refusing when two or more
/// raster layers share `name`.
fn unique_quoted_raster<'a>(map: &'a rustgis_map::Map, name: &str) -> Result<Option<&'a rustgis_map::Layer>, String> {
    let mut matches = map.layers.iter().filter(|l| l.raster.is_some() && l.name.eq_ignore_ascii_case(name));
    let Some(first) = matches.next() else {
        return Ok(None);
    };
    if matches.next().is_some() {
        return Err(format!("two layers are named '{}': rename one", first.name));
    }
    Ok(Some(first))
}

/// Refuses a layer resolved by name in `raster.functionChain` if running under an approved plan
/// where that name was bound to a different layer instance (e.g., renamed and replaced).
fn check_bound_chain_target(
    s: &Session,
    bound_targets: Option<&(Vec<(u32, u64)>, Vec<String>)>,
    name: &str,
    layer_id: u32,
) -> Result<(), String> {
    if let Some((bound_ids, made_names)) = bound_targets {
        let instance = s.map().layer(layer_id).map(|l| l.instance_id());
        let allowed =
            instance.is_some_and(|inst| bound_ids.contains(&(layer_id, inst))) || made_names.iter().any(|n| n.eq_ignore_ascii_case(name));
        if !allowed {
            return Err(format!("layer '{name}' was replaced since the chain was set up: rerun or re-pick it"));
        }
    }
    Ok(())
}

fn band_math_plan(
    s: &Session,
    p: &Value,
    primary: BandMathPrimary<'_>,
    declared_ids: &[DeclaredStepId<'_>],
    current_step: usize,
    in_chain: bool,
    bound_targets: Option<&(Vec<(u32, u64)>, Vec<String>)>,
) -> Result<Option<BandMathPlan>, String> {
    if ps(p, "function") != Some("bandMath") {
        return Ok(None);
    }
    let resampling = match p.get("resampling") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            v.as_str().and_then(rustgis_analysis::warp::Method::parse).ok_or("resampling is nearest, bilinear, cubic, average or mode")?,
        ),
    };
    let expr = ps(p, "expression").ok_or("expression is required (b1, b2… with + - * /)")?;
    let refs = rasterops::band_math_refs(expr)?;
    let (primary_layer_id, primary_name) = match &primary {
        BandMathPrimary::Layer { src, .. } => (src.layer, src.layer_name.clone()),
        BandMathPrimary::Step { grid, .. } => (grid.layer_id, grid.name.clone()),
    };
    let mut primary_bands: Vec<(String, usize)> = Vec::new();
    let mut push_primary_band = |name: String, band: usize| {
        if !primary_bands.iter().any(|(n, b)| *b == band && n.eq_ignore_ascii_case(&name)) {
            primary_bands.push((name, band));
        }
    };
    let mut step_extras: Vec<BandMathStep> = Vec::new();
    let mut extras: Vec<BandMathLayer> = Vec::new();
    for r in refs {
        if let Some(decl) = declared_ids.iter().find(|c| c.id.eq_ignore_ascii_case(&r.layer)) {
            if decl.index >= current_step {
                return Err(format!("'{}' cannot reference step {}'s id before it runs", r.layer, decl.index + 1));
            }
            // Every function chain step produces a single-band raster.
            if r.band >= 1 {
                return Err(format!("layer '{}' has no band {}", decl.id, r.band + 1));
            }
            if matches!(primary, BandMathPrimary::Step { index, .. } if index == decl.index) {
                push_primary_band(r.layer, 0);
            } else if !step_extras.iter().any(|e| e.step == decl.index) {
                step_extras.push(BandMathStep { step: decl.index, id: decl.id.to_string() });
            }
            continue;
        }
        if let BandMathPrimary::Layer { src, legacy_held: Some(raster_alias) } = primary
            && !raster_alias.eq_ignore_ascii_case(&src.layer_name)
            && r.layer.eq_ignore_ascii_case(raster_alias)
        {
            // Legacy chain without `id` or `input`: on step 1, quoting the primary's held raster
            // name after a layer rename keeps reading the primary raster's bands.
            if r.band >= src.held().band_count() {
                return Err(format!("layer '{}' has no band {}", r.layer, r.band + 1));
            }
            push_primary_band(r.layer, r.band);
            continue;
        }
        if let BandMathPrimary::Step { legacy_aliases: Some((layer_alias, raster_alias)), .. } = primary
            && (r.layer.eq_ignore_ascii_case(layer_alias) || r.layer.eq_ignore_ascii_case(raster_alias))
        {
            // Legacy chain without `id` or `input`: quoting either the primary layer's name or its
            // held raster name keeps reading the previous step's single-band output.
            if r.band >= 1 {
                return Err(format!("layer '{}' has no band {}", r.layer, r.band + 1));
            }
            push_primary_band(r.layer, 0);
            continue;
        }
        // Standalone `raster.function` and legacy chain step 1: a quote naming the primary layer
        // itself resolves to the primary before the shared-name check (matching main's behaviour).
        if let BandMathPrimary::Layer { src, legacy_held } = primary
            && (!in_chain || legacy_held.is_some())
            && r.layer.eq_ignore_ascii_case(&src.layer_name)
        {
            check_bound_chain_target(s, bound_targets, &r.layer, src.layer)?;
            if r.band >= src.held().band_count() {
                return Err(format!("layer '{}' has no band {}", src.layer_name, r.band + 1));
            }
            push_primary_band(r.layer, r.band);
            continue;
        }
        let quoted = unique_quoted_raster(s.map(), &r.layer)?;
        if let BandMathPrimary::Layer { src, .. } = primary
            && quoted.is_some_and(|l| l.id == src.layer)
        {
            check_bound_chain_target(s, bound_targets, &r.layer, src.layer)?;
            if r.band >= src.held().band_count() {
                return Err(format!("layer '{}' has no band {}", src.layer_name, r.band + 1));
            }
            push_primary_band(r.layer, r.band);
            continue;
        }
        let Some(layer) = quoted else {
            return Err(if in_chain {
                format!("'{}' is neither an earlier step's id nor a raster layer", r.layer)
            } else {
                format!("no raster layer '{}'", r.layer)
            });
        };
        let pos = match extras.iter().position(|e| e.input.layer == layer.id) {
            Some(pos) => pos,
            None => {
                let input = Input::of_layer(layer)?;
                check_bound_chain_target(s, bound_targets, &r.layer, input.layer)?;
                extras.push(BandMathLayer { input, bands: Vec::new() });
                extras.len() - 1
            }
        };
        if let Some(entry) = extras.get_mut(pos) {
            if r.band >= entry.input.held().band_count() {
                return Err(format!("layer '{}' has no band {}", entry.input.layer_name, r.band + 1));
            }
            if !entry.bands.contains(&r.band) {
                entry.bands.push(r.band);
            }
        }
    }
    Ok(Some(BandMathPlan { primary_layer_id, primary_name, primary_bands, step_extras, extras, resampling }))
}

/// What an `approximated.resampled` notice says of `layer` resampled onto `primary`'s grid by
/// `method` (its id: `nearest`, `bilinear`…).
pub(crate) fn resampled_note(layer: &str, primary: &str, method: &str) -> String {
    format!("{layer} resampled onto {primary}'s grid, {method}")
}

fn band_math_method(method: Option<rustgis_analysis::warp::Method>, source: &Raster) -> rustgis_analysis::warp::Method {
    use rustgis_analysis::warp::{Method, Resampling};
    let default = if source.data_type.starts_with("Float") { Resampling::Bilinear } else { Resampling::Nearest };
    method.unwrap_or(Method::Sample(default)).used_on(source)
}

/// Takes band `band` out of `projected` (made by `warp::project_values` onto `Grid::of(primary)`,
/// so north-up), turned in place to `primary`'s row and column order when it isn't north-up: no
/// second buffer is held.
fn take_projected_band(projected: &mut Raster, band: usize, flip_x: bool, flip_y: bool) -> Result<Vec<f32>, String> {
    let w = projected.width as usize;
    let mut data = projected
        .bands
        .get_mut(band)
        .map(|b| std::mem::take(&mut b.data))
        .ok_or_else(|| format!("{} has no band {}", projected.name, band + 1))?;
    orient_projected_band(&mut data, w, flip_x, flip_y);
    Ok(data)
}

fn orient_projected_band(data: &mut [f32], w: usize, flip_x: bool, flip_y: bool) {
    if w == 0 {
        return;
    }
    // Reversing every cell turns both ways; reversing each row back leaves only the rows turned.
    if flip_y {
        data.reverse();
    }
    if flip_x != flip_y {
        for row in data.chunks_mut(w) {
            row.reverse();
        }
    }
}

/// Source raster for one extra `bandMath` input: either a map layer (`Read`) or an earlier step's
/// output (`Arc<Raster>`).
enum ExtraSource {
    Layer(Read),
    Step(std::sync::Arc<Raster>),
}

impl std::ops::Deref for ExtraSource {
    type Target = Raster;
    fn deref(&self) -> &Raster {
        match self {
            ExtraSource::Layer(r) => r,
            ExtraSource::Step(r) => r,
        }
    }
}

/// Total full-resolution sample count across file-backed `inputs`, counting inputs that share one
/// [`Input::read`] buffer only once.
#[cfg(not(target_arch = "wasm32"))]
fn distinct_whole_read_samples<'a>(inputs: impl IntoIterator<Item = &'a Input>) -> u64 {
    let mut seen: Vec<&'a Input> = Vec::new();
    let mut whole = 0u64;
    for input in inputs {
        if input.file().is_none() || seen.iter().any(|prev| prev.shares_file_read(input)) {
            continue;
        }
        seen.push(input);
        let held = input.held();
        let (w, h) = held.overview.unwrap_or((held.width, held.height));
        let samples = u64::from(w).saturating_mul(u64::from(h)).saturating_mul(held.band_count().max(1) as u64);
        whole = whole.saturating_add(samples);
    }
    whole
}

/// Total loaded sample count across distinct cached whole-file buffers (`RUN_READS` keeps each
/// file-backed [`Input::read`] buffer until the run ends), counting inputs that share one cached
/// buffer only once.
#[cfg(not(target_arch = "wasm32"))]
fn distinct_loaded_file_samples<'a>(reads: impl IntoIterator<Item = (&'a Input, &'a Read)>) -> usize {
    let mut seen: Vec<&'a Input> = Vec::new();
    let mut whole = 0u64;
    for (input, read) in reads {
        if input.file().is_none() || read._count.is_none() || seen.iter().any(|prev| prev.shares_file_read(input)) {
            continue;
        }
        seen.push(input);
        let samples = u64::from(read.width).saturating_mul(u64::from(read.height)).saturating_mul(read.band_count().max(1) as u64);
        whole = whole.saturating_add(samples);
    }
    usize::try_from(whole).unwrap_or(usize::MAX)
}

/// Loads extra layers and earlier step outputs for `bandMath`, reading same-grid inputs directly
/// and resampling inputs on another grid or coordinate system onto `src`'s grid with
/// `warp::project_values_on`. Checks total peak memory (including `budget_used` samples already
/// held by live step outputs and cached files) against `max` before allocating resampled bands,
/// capping `mode` resampling workers when needed so the admitted budget holds.
fn load_band_math_extras(
    src: &Raster,
    plan: &BandMathPlan,
    step_outputs: &[Option<std::sync::Arc<Raster>>],
    budget_used: usize,
    max: usize,
    remaps: &mut Remaps,
) -> Result<Vec<ExtraStorage>, String> {
    if plan.extras.is_empty() && plan.step_extras.is_empty() {
        return Ok(Vec::new());
    }
    // Layers read in place from files are read whole and kept for the run: their distinct full
    // sizes together must fit before the first is read. A layer held in memory is shared, not read
    // again, and layers sharing one cached file buffer count once.
    #[cfg(not(target_arch = "wasm32"))]
    {
        let whole = distinct_whole_read_samples(plan.extras.iter().map(|l| &l.input));
        if !super::in_blocks::holds(whole) {
            return Err(format!(
                "the other layers this expression reads hold {whole} samples at their full size, more than a run reads whole: clip them to a smaller extent first"
            ));
        }
    }
    let mut loaded: Vec<(ResampledSource, String, ExtraSource, Vec<usize>, bool)> =
        Vec::with_capacity(plan.step_extras.len() + plan.extras.len());
    for se in &plan.step_extras {
        let raster = step_outputs
            .get(se.step)
            .and_then(Option::as_ref)
            .ok_or_else(|| format!("step output '{}' is no longer available", se.id))?
            .clone();
        let same = rasterops::same_grid(&raster, src);
        loaded.push((ResampledSource::Step(se.step), se.id.clone(), ExtraSource::Step(raster), vec![0], same));
    }
    for layer in &plan.extras {
        let read = layer.input.read()?;
        if read.overview.is_some() {
            return Err(full_resolution_error(&layer.input.layer_name, BAND_MATH_FULL_RES_REASON));
        }
        let same = rasterops::same_grid(&read, src);
        loaded.push((
            ResampledSource::Layer(layer.input.layer),
            layer.input.layer_name.clone(),
            ExtraSource::Layer(read),
            layer.bands.clone(),
            same,
        ));
    }
    let mut mode_workers: Vec<Option<usize>> = vec![None; loaded.len()];
    let any_resampled = loaded.iter().any(|(_, _, _, _, same)| !*same);
    if any_resampled {
        // The limit falls as reads are held: take the live limit after extras are read,
        // keeping the caller's bound as a ceiling (for chain overrides and tests).
        let max = max.min(rustgis_data::raster::max_samples());
        let (w, h) = (src.width as usize, src.height as usize);
        let out_pixels = w.checked_mul(h).ok_or_else(|| format!("not enough memory for a {w} × {h} raster"))?;
        let src_grid = GridMeta::of(src);
        let mut kept_bands = 0usize;
        let mut step_peak = Some(0usize);
        let bump = |peak: &mut Option<usize>, samples: Option<usize>| {
            *peak = match (*peak, samples) {
                (Some(a), Some(b)) => Some(a.max(b)),
                _ => None,
            };
        };
        for (idx, (_, _, source, bands, same)) in loaded.iter().enumerate() {
            if !*same {
                // `warp::project_values_on` holds the layer's own bands, no alpha added, plus
                // per-worker cell scratch (lists and frequency table) when `mode` (or `average` on
                // a palette source) runs.
                let proj_bands = source.band_count();
                let uses_mode = plan.resampling.is_some_and(|m| matches!(m.used_on(source), rustgis_analysis::warp::Method::Mode));
                let base_proj = kept_bands.checked_add(proj_bands).and_then(|b| out_pixels.checked_mul(b));
                let (scratch, workers) = if uses_mode {
                    let avail = base_proj.and_then(|p| p.checked_add(budget_used)).map_or(0, |used| max.saturating_sub(used));
                    match mode_scratch_samples(GridMeta::of(source), src_grid, avail) {
                        Some((s, w)) => (Some(s), w),
                        None => (None, None),
                    }
                } else {
                    (Some(0), None)
                };
                if let Some(slot) = mode_workers.get_mut(idx) {
                    *slot = workers;
                }
                let proj = base_proj.and_then(|n| scratch.and_then(|s| n.checked_add(s)));
                bump(&mut step_peak, proj);
                kept_bands = kept_bands.saturating_add(bands.len());
            }
        }
        // Final evaluation holds all kept resampled bands plus the output band.
        bump(&mut step_peak, kept_bands.checked_add(1).and_then(|b| out_pixels.checked_mul(b)));
        match step_peak.and_then(|n| n.checked_add(budget_used)) {
            Some(total) if total <= max => {}
            Some(_) => {
                return Err(format!(
                    "bandMath needs {} × {} cells across {kept_bands} resampled band(s) plus the output, more than this computer's {max} samples: project or clip the inputs to a smaller grid first",
                    src.width, src.height
                ));
            }
            None => {
                return Err(format!(
                    "bandMath needs more than this computer's {max} samples (resampling scratch could not be bounded): project or clip the inputs to a smaller grid first"
                ));
            }
        }
        src.require_coordinates_coded()?;
    }
    let grid = rustgis_analysis::warp::Grid::of(src);
    let flip_x = src.transform.pixel_width < 0.0;
    let flip_y = src.transform.pixel_height > 0.0;
    let mut storage = Vec::with_capacity(loaded.len());
    for ((source_id, layer_name, source, bands, same), workers) in loaded.into_iter().zip(mode_workers) {
        if same {
            match source {
                ExtraSource::Layer(read) => storage.push(ExtraStorage::SameGrid { layer: layer_name, read, bands }),
                ExtraSource::Step(raster) => storage.push(ExtraStorage::SameGridStep { layer: layer_name, raster }),
            }
            continue;
        }
        let used = band_math_method(plan.resampling, &source);
        // NaN wherever the layer has no value (outside it, or in that band alone), whatever its type.
        let mut projected = rustgis_analysis::warp::project_values_on(workers, &source, &grid, used, layer_name.clone())?;
        let mut kept = Vec::with_capacity(bands.len());
        for b in bands {
            let data = take_projected_band(&mut projected, b, flip_x, flip_y)?;
            kept.push((b, data));
        }
        // `project_values` leaves every cell without a value NaN: a resampled value equal to the
        // source's no-data marker (one bilinear made) is a value.
        let nodata = None;
        remaps.record_resampled(source_id, layer_name.clone(), plan.primary_layer_id, &plan.primary_name, used.id());
        storage.push(ExtraStorage::Resampled { layer: layer_name, source, bands: kept, nodata });
    }
    Ok(storage)
}

fn collect_extra_bands<'a>(src: &'a Raster, plan: Option<&'a BandMathPlan>, storage: &'a [ExtraStorage]) -> Vec<rasterops::ExtraBand<'a>> {
    let mut out = Vec::new();
    if let Some(plan) = plan {
        for (layer, b) in &plan.primary_bands {
            if let Some(band) = src.bands.get(*b) {
                out.push(rasterops::ExtraBand { layer, band: *b, data: &band.data, nodata: src.nodata });
            }
        }
    }
    for item in storage {
        match item {
            ExtraStorage::SameGrid { layer, read, bands } => {
                for &b in bands {
                    if let Some(band) = read.bands.get(b) {
                        out.push(rasterops::ExtraBand { layer, band: b, data: &band.data, nodata: read.nodata });
                    }
                }
            }
            ExtraStorage::SameGridStep { layer, raster } => {
                if let Some(band) = raster.bands.first() {
                    out.push(rasterops::ExtraBand { layer, band: 0, data: &band.data, nodata: raster.nodata });
                }
            }
            ExtraStorage::Resampled { layer, bands, nodata, .. } => {
                for (b, data) in bands {
                    out.push(rasterops::ExtraBand { layer, band: *b, data, nodata: *nodata });
                }
            }
        }
    }
    out
}

const BAND_MATH_FULL_RES_REASON: &str = "band math reading other layers";
const RESAMPLE_TARGET_FULL_RES_REASON: &str = "resampling onto another layer";
const CHAIN_FULL_RES_REASON: &str = "a chain that reads another layer or resamples onto one";

/// Error message when `layer_name` cannot be read whole at its full resolution for `needed_by`.
fn full_resolution_error(layer_name: &str, needed_by: &str) -> String {
    format!("{layer_name}: too large to read whole at its full size, which {needed_by} needs: clip it to a smaller extent first")
}

/// Refuses `layer` when it cannot be read whole at its full size: either a local file too large to
/// read whole (`in_blocks::plan_read`) or a non-local layer holding an overview (such as a remote
/// COG opened in place).
fn require_full_resolution(layer: &Input, needed_by: &str) -> Result<(), String> {
    #[cfg(not(target_arch = "wasm32"))]
    let too_large = super::in_blocks::plan_read(layer).is_some();
    #[cfg(target_arch = "wasm32")]
    let too_large = false;
    if too_large || (!layer.reads_local_file() && layer.held().overview.is_some()) {
        return Err(full_resolution_error(&layer.layer_name, needed_by));
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) mod band_math_blocks;

/// What a raster function reads of the session, and the work that applies it.
fn function_work(s: &Session, p: &Value) -> Result<Work, String> {
    let bound_targets = s.bound_chain_targets();
    let primary_name = super::imagery::raster_name(s.map(), p)?;
    let src = raster_of(s, primary_name)?;
    check_bound_chain_target(s, bound_targets.as_ref(), primary_name, src.layer)?;
    let target = resample_target(s, p)?;
    if matches!(ps(p, "function"), Some("slope" | "aspect" | "hillshade")) {
        terrain_method(p)?;
    }
    let bm_plan = band_math_plan(s, p, BandMathPrimary::Layer { src: &src, legacy_held: None }, &[], 0, false, bound_targets.as_ref())?;
    let has_extras = bm_plan.as_ref().is_some_and(|plan| !plan.extras.is_empty());
    #[cfg(not(target_arch = "wasm32"))]
    if has_extras
        && (src.held().overview.is_some()
            || bm_plan.as_ref().is_some_and(|plan| plan.extras.iter().any(|l| l.input.held().overview.is_some())))
        && let Some(plan) = bm_plan
    {
        let name = out_name(p, format!("{}_bandMath", src.layer_name))?;
        return band_math_blocks::work(s, src, plan, p.clone(), name);
    }
    if let Some(plan) = &bm_plan
        && !plan.extras.is_empty()
    {
        require_full_resolution(&src, BAND_MATH_FULL_RES_REASON)?;
        for extra in &plan.extras {
            require_full_resolution(&extra.input, BAND_MATH_FULL_RES_REASON)?;
        }
    }
    if let Some(t) = &target {
        require_full_resolution(t, RESAMPLE_TARGET_FULL_RES_REASON)?;
    }
    let name = out_name(p, format!("{}_{}", src.layer_name, ps(p, "function").unwrap_or("")))?;
    let defaults = s.raster_defaults.clone();
    let mut p = p.clone();
    // Read here, on the command's thread, where an unreadable value is said (#1600).
    match ps(&p, "function") {
        Some("remap" | "threshold") => super::settle_bool(&mut p, "keep"),
        Some("slope" | "aspect" | "hillshade") => super::settle_bool(&mut p, "computeEdges"),
        _ => {}
    }
    // A file too large to read whole at its full size: a block at a time, with the cells around
    // each that a function over a cell's neighbours reads (#2865).
    #[cfg(not(target_arch = "wasm32"))]
    if bm_plan.as_ref().is_none_or(|plan| plan.extras.is_empty())
        && let Some(halo) = ps(&p, "function").and_then(super::in_blocks::function_halo)
        && let Some(blocks) = super::in_blocks::plan(s, &src, &name)?
    {
        let shape = function_shape(&p);
        return Ok(Box::new(move || {
            let met = std::cell::RefCell::new(BlockRemaps::default());
            let made = blocks.with_halo(halo).run_window(
                |block, ground, core| {
                    let mut remaps = Remaps::default();
                    let extras = collect_extra_bands(block, bm_plan.as_ref(), &[]);
                    let pixels = apply_function(block, &p, None, &extras, &mut remaps, Some(ground), Some((core, false)))?;
                    met.borrow_mut().add(remaps);
                    Ok(pixels)
                },
                shape,
            )?;
            let made = also(made, met.into_inner().met().then());
            Ok(if is_hillshade(&p) { hillshade_look(made, &defaults) } else { made })
        }));
    }
    Ok(Box::new(move || {
        let src_read = src.read()?;
        if has_extras && src_read.overview.is_some() {
            return Err(full_resolution_error(&src.layer_name, BAND_MATH_FULL_RES_REASON));
        }
        let target_read = read_target(target.as_ref())?;
        if let (Some(target_input), Some(read)) = (&target, &target_read)
            && read.overview.is_some()
        {
            return Err(full_resolution_error(&target_input.layer_name, RESAMPLE_TARGET_FULL_RES_REASON));
        }
        let mut remaps = Remaps::default();
        let storage = match &bm_plan {
            Some(plan) => load_band_math_extras(&src_read, plan, &[], 0, rustgis_data::raster::max_samples(), &mut remaps)?,
            None => Vec::new(),
        };
        let extras = collect_extra_bands(&src_read, bm_plan.as_ref(), &storage);
        let pixels = apply_function(&src_read, &p, target_read.as_deref(), &extras, &mut remaps, None, None)?;
        record_outside(&src_read, &p, &pixels, bm_plan.as_ref(), &storage, &mut remaps)?;
        // Only a resample takes another raster's grid.
        let raster = derive_function(target_read.as_deref().unwrap_or(&src_read), &name, &p, pixels)?;
        let made = made_then(raster, None, Some(remaps.then()))?;
        Ok(if is_hillshade(&p) { hillshade_look(made, &defaults) } else { made })
    }))
}

/// Wraps a function's pixels on its output grid, keeping a slope's unit in its band description
/// and a hillshade's byte storage. A later function starts with its own description.
fn derive_function(r: &Raster, name: &str, p: &Value, pixels: Vec<f32>) -> Result<Raster, String> {
    if is_hillshade(p) {
        return rasterops::derive_hillshade(r, name, pixels);
    }
    let mut out = rasterops::derive(r, name, vec![pixels])?;
    if let (Some(name), Some(band)) = (function_band(p), out.bands.first_mut()) {
        band.name = name;
    }
    Ok(out)
}

/// What a raster function step `p` makes, as a raster made a block at a time holds it: its band's
/// name, a hillshade's bytes, a threshold's classes and a remap's (not one that keeps the cells it
/// doesn't match, which keep their measures), and a percent slope's cells past Float32's range
/// counted.
#[cfg(not(target_arch = "wasm32"))]
fn function_shape(p: &Value) -> super::in_blocks::Shape {
    super::in_blocks::Shape {
        band: function_band(p),
        bytes: is_hillshade(p),
        classes: match ps(p, "function") {
            Some("threshold") => true,
            Some("remap") => !b(p, "keep").unwrap_or(false),
            _ => false,
        },
        overflow: (ps(p, "function") == Some("slope") && ps(p, "units") == Some("percent")).then_some(rasterops::PERCENT_OVERFLOW),
    }
}

/// The name a raster function step `p` gives its band: a slope's says its unit; none otherwise.
fn function_band(p: &Value) -> Option<String> {
    (ps(p, "function") == Some("slope"))
        .then(|| if ps(p, "units") == Some("percent") { "Slope (percent)" } else { "Slope (degrees)" }.to_string())
}

/// Whether raster function step `p` is a hillshade, whose pixels are bytes
/// ([`rasterops::derive_hillshade`]).
fn is_hillshade(p: &Value) -> bool {
    ps(p, "function") == Some("hillshade")
}

/// [`made`] for a hillshade, drawn as a stretch on the session's raster `defaults` however few
/// shades it holds: as whole numbers, 16 or fewer (a gentle slope) would otherwise be drawn as
/// classes (Unique Values).
fn made_hillshade(raster: Raster, defaults: &rustgis_map::RasterDefaults) -> Result<Made, String> {
    Ok(hillshade_look(made(raster, None)?, defaults))
}

/// A hillshade made, drawn as one: stretched in grey, as the raster defaults have it.
fn hillshade_look(mut m: Made, defaults: &rustgis_map::RasterDefaults) -> Made {
    let style = &mut m.layer.style;
    style.renderer = rustgis_map::RasterRenderer::Stretch { band: 0, ramp: defaults.ramp.clone(), invert: defaults.invert, stops: None };
    style.stretch = defaults.stretch;
    style.resampling = defaults.resampling;
    m
}

/// `m`, doing `then` too once it is added, after what it did already.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn also(mut m: Made, then: Then) -> Made {
    let before = m.then.take();
    m.then = Some(Box::new(move |s: &mut Session, v: &mut Value| {
        if let Some(before) = before {
            before(s, v);
        }
        then(s, v);
    }));
    m
}

/// What the remaps of a function made a block at a time met ([`Remaps`]), gathered block by
/// block: the ranges that match nothing (a low end not below its high end, the same in every
/// block), and a remap leaving no cell with a value only when it leaves none in every block.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct BlockRemaps {
    terrain: Vec<(String, rasterops::TerrainEdges)>,
    /// Their Mercator steps ([`Remaps::cell_scale`]), the same in every block: the most steps
    /// any block ran of each, not the sum.
    cell_scale: Vec<(CellScale, usize)>,
    ground_measured: Vec<(GroundStep, usize)>,
    ground_ignored: Vec<(GroundStep, usize)>,
    /// The ranges that match nothing, as every block so far found them; `None` before the first.
    empty: Option<Vec<(String, f64, f64)>>,
    /// Whether every block so far was left with no value, and the raster it was said of.
    emptied: Option<Option<String>>,
    /// Cells past the range of 32-bit floats, by step, added up over the blocks.
    past_f32: Vec<(String, usize, bool)>,
}

#[cfg(not(target_arch = "wasm32"))]
impl BlockRemaps {
    /// Adds what one block's remaps met.
    fn add(&mut self, r: Remaps) {
        for (note, n) in r.cell_scale {
            match self.cell_scale.iter_mut().find(|(c, _)| *c == note) {
                Some((_, total)) => *total = (*total).max(n),
                None => self.cell_scale.push((note, n)),
            }
        }
        for (note, n) in r.ground_measured {
            match self.ground_measured.iter_mut().find(|(c, _)| *c == note) {
                Some((_, total)) => *total = (*total).max(n),
                None => self.ground_measured.push((note, n)),
            }
        }
        for (note, n) in r.ground_ignored {
            match self.ground_ignored.iter_mut().find(|(c, _)| *c == note) {
                Some((_, total)) => *total = (*total).max(n),
                None => self.ground_ignored.push((note, n)),
            }
        }
        for (i, (name, edges)) in r.terrain.into_iter().enumerate() {
            if let Some((_, total)) = self.terrain.get_mut(i) {
                total.clamped = total.clamped.saturating_add(edges.clamped);
                total.filled = total.filled.saturating_add(edges.filled);
                total.at_most |= edges.at_most;
            } else {
                self.terrain.push((name, edges));
            }
        }
        for (i, (name, n, at_most)) in r.past_f32.into_iter().enumerate() {
            if let Some((_, total, any_at_most)) = self.past_f32.get_mut(i) {
                *total = total.saturating_add(n);
                *any_at_most |= at_most;
            } else {
                self.past_f32.push((name, n, at_most));
            }
        }
        self.empty = Some(match self.empty.take() {
            None => r.empty,
            Some(mut e) => {
                // Looked up by their bits, so a remap of many ranges isn't compared range by range.
                let key = |(name, lo, hi): &(String, f64, f64)| (name.clone(), lo.to_bits(), hi.to_bits());
                let here: std::collections::HashSet<_> = r.empty.iter().map(key).collect();
                e.retain(|x| here.contains(&key(x)));
                e
            }
        });
        self.emptied = Some(match self.emptied.take() {
            None => r.emptied,
            Some(all) => all.and(r.emptied),
        });
    }

    /// What every block's remaps met together.
    fn met(self) -> Remaps {
        Remaps {
            terrain: self.terrain,
            cell_scale: self.cell_scale,
            ground_measured: self.ground_measured,
            ground_ignored: self.ground_ignored,
            empty: self.empty.unwrap_or_default(),
            emptied: self.emptied.flatten(),
            past_f32: self.past_f32,
            resampled: Vec::new(),
            outside: Vec::new(),
        }
    }
}

/// Grid dimensions, transform, CRS and band count of a raster, used to simulate peak chain memory
/// before running any step.
#[derive(Clone, Copy)]
struct GridMeta {
    width: u32,
    height: u32,
    transform: rustgis_data::raster::GeoTransform,
    crs: Crs,
    bands: usize,
}

impl GridMeta {
    fn of(r: &Raster) -> Self {
        Self { width: r.width, height: r.height, transform: r.transform, crs: r.crs, bands: r.band_count() }
    }

    fn same_grid(self, other: Self) -> bool {
        self.width == other.width && self.height == other.height && self.transform == other.transform && self.crs == other.crs
    }

    fn pixels(self) -> Result<usize, String> {
        (self.width as usize)
            .checked_mul(self.height as usize)
            .ok_or_else(|| format!("not enough memory for a {} × {} raster", self.width, self.height))
    }

    /// Equivalent north-up [`rustgis_analysis::warp::Grid`] matching `Grid::of`.
    fn to_warp_grid(self) -> rustgis_analysis::warp::Grid {
        let t = self.transform;
        let (w, h) = (f64::from(self.width), f64::from(self.height));
        rustgis_analysis::warp::Grid {
            crs: self.crs,
            min_x: t.origin_x.min(t.origin_x + w * t.pixel_width),
            max_y: t.origin_y.max(t.origin_y + h * t.pixel_height),
            cell_x: t.pixel_width.abs(),
            cell_y: t.pixel_height.abs(),
            width: self.width as usize,
            height: self.height as usize,
        }
    }
}

/// Estimates the scratch samples (`values` and `weights` across all bands, plus one band's `shown`
/// list and `mode_of`'s frequency table of up to the covered cell's values) that `mode` resampling
/// (including `average` on a palette source) keeps across worker threads while projecting `src`
/// onto `dst`. Caps worker threads down to 1 so the run stays within `available_for_scratch`
/// whenever 1 worker fits; returns `None` when no conservative footprint bound is available or the
/// sample count overflows.
fn mode_scratch_samples(src: GridMeta, dst: GridMeta, available_for_scratch: usize) -> Option<(usize, Option<usize>)> {
    let default_workers = rustgis_analysis::warp::aggregated_threads(
        src.width as usize,
        src.height as usize,
        dst.width as usize,
        dst.height as usize,
        src.bands,
    )
    .max(1);
    mode_scratch_samples_for_workers(src, dst, default_workers, available_for_scratch)
}

/// [`mode_scratch_samples`] with an explicit default worker count (for testing multi-worker
/// scaling independently of host core count).
fn mode_scratch_samples_for_workers(
    src: GridMeta,
    dst: GridMeta,
    default_workers: usize,
    available_for_scratch: usize,
) -> Option<(usize, Option<usize>)> {
    if src.bands == 0 {
        return Some((0, None));
    }
    let dst_grid = dst.to_warp_grid();
    let covered_pixels = rustgis_analysis::warp::mode_max_covered_pixels(src.width, src.height, src.transform, src.crs, &dst_grid)?;
    if covered_pixels == 0 {
        return Some((0, None));
    }
    // Charge 2× capacity per growable `Vec<f32>` (`values` and `weights` per band, plus `shown`)
    // alongside the frequency table's growth peak.
    let per_pixel = rustgis_analysis::warp::mode_samples_per_pixel(src.bands);
    let per_worker = covered_pixels.checked_mul(per_pixel)?;
    let workers = (available_for_scratch / per_worker).clamp(1, default_workers.max(1));
    let total = per_worker.checked_mul(workers)?;
    Some((total, Some(workers)))
}

/// One step's grid and liveness metadata for [`chain_peak_samples`].
struct ChainMemStep {
    in_grid: GridMeta,
    out_grid: GridMeta,
    last_use: Option<usize>,
    /// Extra sources read by a `bandMath` step: `(source_grid, distinct_bands_needed, uses_mode)`.
    extras: Vec<(GridMeta, usize, bool)>,
}

#[cfg(test)]
thread_local! {
    /// Sample limit override for [`chain_sample_limit`] under test so small fixtures can exercise
    /// aggregate chain memory admission without allocating tens of millions of pixels.
    pub(crate) static CHAIN_SAMPLE_LIMIT: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

fn chain_sample_limit() -> usize {
    #[cfg(test)]
    if let Some(max) = CHAIN_SAMPLE_LIMIT.with(std::cell::Cell::get) {
        return max;
    }
    rustgis_data::raster::max_samples()
}

/// Computes the peak sample count held simultaneously by a function chain (live kept step outputs,
/// resampled extra bands, `mode` resampling scratch and the current step's output), returning
/// `Ok(peak)` when within `max`, `Err(Some(peak))` when over `max`, or `Err(None)` on overflow or
/// when a conservative `mode` scratch bound cannot be computed.
fn chain_peak_eval(steps: &[ChainMemStep], max: usize) -> Result<usize, Option<usize>> {
    let mut live_kept = 0usize;
    let mut step_pixels = Vec::with_capacity(steps.len());
    let mut peak = 0usize;
    for (i, st) in steps.iter().enumerate() {
        let out_pixels = st.out_grid.pixels().map_err(|_| None)?;
        let mut kept_resampled = 0usize;
        let mut step_peak = Some(0usize);
        let bump = |peak: &mut Option<usize>, samples: Option<usize>| {
            *peak = match (*peak, samples) {
                (Some(a), Some(b)) => Some(a.max(b)),
                _ => None,
            };
        };
        for &(extra_grid, needed_bands, uses_mode) in &st.extras {
            if !extra_grid.same_grid(st.in_grid) {
                // `warp::project_values_on` holds the source's bands transiently while projecting,
                // plus per-worker cell scratch (lists and frequency table) when `mode` resampling
                // (or `average` on a palette source) runs.
                let base_proj = kept_resampled.checked_add(extra_grid.bands).and_then(|b| out_pixels.checked_mul(b));
                let scratch = if uses_mode {
                    let avail = base_proj.and_then(|p| p.checked_add(live_kept)).map_or(0, |used| max.saturating_sub(used));
                    mode_scratch_samples(extra_grid, st.in_grid, avail).map(|(s, _)| s)
                } else {
                    Some(0)
                };
                let proj = base_proj.and_then(|n| scratch.and_then(|s| n.checked_add(s)));
                bump(&mut step_peak, proj);
                kept_resampled = kept_resampled.saturating_add(needed_bands);
            }
        }
        // Final step evaluation holds any kept resampled bands plus this step's output band.
        bump(&mut step_peak, kept_resampled.checked_add(1).and_then(|b| out_pixels.checked_mul(b)));
        let Some(total) = step_peak.and_then(|n| live_kept.checked_add(n)) else {
            return Err(None);
        };
        peak = peak.max(total);
        step_pixels.push(out_pixels);
        // Drop any earlier step outputs whose last use was this step.
        for (j, prev) in steps.iter().take(i).enumerate() {
            if prev.last_use == Some(i)
                && let Some(&px) = step_pixels.get(j)
            {
                live_kept = live_kept.saturating_sub(px);
            }
        }
        // Keep this step's output only if a later step references it.
        if st.last_use.is_some() {
            live_kept = live_kept.saturating_add(out_pixels);
        }
    }
    if peak > max {
        return Err(Some(peak));
    }
    Ok(peak)
}

/// Computes the peak sample count held simultaneously by a function chain (live kept step outputs,
/// resampled extra bands, `mode` resampling scratch and the current step's output), refusing past
/// `max` samples with advice to project or clip first.
#[cfg(test)]
fn chain_peak_samples(steps: &[ChainMemStep], max: usize) -> Result<usize, String> {
    chain_peak_eval(steps, max).map_err(|needed| match needed {
        Some(peak) => format!(
            "functionChain needs {peak} samples across kept step outputs, resampled bands and the current output, more than this computer's {max} samples: project or clip the inputs to a smaller grid first"
        ),
        None => format!(
            "functionChain needs more than this computer's {max} samples across kept step outputs, resampled bands and the current output: project or clip the inputs to a smaller grid first"
        ),
    })
}

/// Which raster feeds one step of `raster.functionChain`: a map layer (index into `chain_layers`)
/// or an earlier step's output (0-based step index).
#[derive(Clone, Copy)]
enum ChainStepInput {
    Layer(usize),
    Step(usize),
}

struct ChainStepPlan {
    step: Value,
    func: String,
    input: ChainStepInput,
    target: Option<Input>,
    bm_plan: Option<BandMathPlan>,
    last_use: Option<usize>,
}

/// Whether `steps` uses none of the multi-input chain fields (`id` or `input`): a legacy chain
/// whose later steps keep the primary layer's name, as before multi-input chains were added.
pub(crate) fn is_legacy_chain(steps: &[Value]) -> bool {
    !steps.iter().any(|st| st.get("id").is_some_and(|v| !v.is_null()) || st.get("input").is_some_and(|v| !v.is_null()))
}

/// Whether any step in `steps` reads another raster beyond the step's current input: an explicit
/// non-null `"input"` other than the immediately preceding step's `id`, a `bandMath` quoted reference
/// on step 1 to a layer other than `primary` (or `legacy_raster_name` in a legacy chain), or a
/// `bandMath` quoted reference on a later step other than the immediately preceding step's `id`
/// (or, in a legacy chain with no `id` or `input`, `primary` or `legacy_raster_name`, which both
/// bind to the previous step's output). Such chains read whole rasters and never run a block at a
/// time.
pub(crate) fn chain_has_multi_input(steps: &[Value], primary: &str, legacy_raster_name: Option<&str>) -> bool {
    let legacy = is_legacy_chain(steps);
    let prev_id = |i: usize| -> Option<&str> {
        (i > 0)
            .then(|| steps.get(i - 1).and_then(|prev| prev.get("id")).and_then(Value::as_str).filter(|id| !id.trim().is_empty()))
            .flatten()
    };
    steps.iter().enumerate().any(|(i, st)| {
        if let Some(v) = st.get("input")
            && !v.is_null()
        {
            let matches_prev = v.as_str().is_some_and(|name| prev_id(i).is_some_and(|id| name.eq_ignore_ascii_case(id)));
            if !matches_prev {
                return true;
            }
        }
        if st.get("function").and_then(Value::as_str) != Some("bandMath") {
            return false;
        }
        let Some(expr) = st.get("expression").and_then(Value::as_str) else {
            return false;
        };
        rasterops::band_math_refs(expr).is_ok_and(|refs| {
            if legacy {
                refs.iter()
                    .any(|r| !r.layer.eq_ignore_ascii_case(primary) && !legacy_raster_name.is_some_and(|n| r.layer.eq_ignore_ascii_case(n)))
            } else if i == 0 {
                refs.iter().any(|r| !r.layer.eq_ignore_ascii_case(primary))
            } else {
                let prev = prev_id(i);
                refs.iter().any(|r| !prev.is_some_and(|id| r.layer.eq_ignore_ascii_case(id)))
            }
        })
    })
}

/// Refuses a string step `input` that matches more than one layer by name; numeric layer ids
/// (given as a number or as text when no layer has that name) still identify one layer.
fn check_unique_step_input_name(
    map: &rustgis_map::Map,
    name: &str,
    layer: &rustgis_map::Layer,
    step: usize,
    func: &str,
) -> Result<(), String> {
    if map.layers.iter().filter(|l| l.name.eq_ignore_ascii_case(name)).count() > 1 {
        return Err(format!("step {step} ({func}): two layers are named '{}': rename one, or give the layer's id", layer.name));
    }
    Ok(())
}

/// Runs raster functions one after another, each on the previous one's output (or on a named
/// earlier step `id` or raster layer via `input`, with `bandMath` able to combine them).
fn function_chain(s: &mut Session, p: &Value) -> CmdResult {
    made_or_ran(s, p, "raster.functionChain")
}

/// What a chain of raster functions reads of the session (its raster, any step `input` layers,
/// `bandMath` extra layers, and each resample's target), and the work that applies them.
pub(crate) fn function_chain_work(s: &Session, p: &Value) -> Result<Work, String> {
    let bound_targets = s.bound_chain_targets();
    let primary_name = super::imagery::raster_name(s.map(), p)?;
    let src = raster_of(s, primary_name)?;
    check_bound_chain_target(s, bound_targets.as_ref(), primary_name, src.layer)?;
    let mut steps = p.get("steps").and_then(Value::as_array).ok_or("steps is required")?.clone();
    if steps.is_empty() || steps.len() > 20 {
        return Err("give 1 to 20 steps".into());
    }
    // Read here, on the command's thread, where an unreadable value is said (#1600).
    for st in &mut steps {
        match ps(st, "function") {
            Some("remap" | "threshold") => super::settle_bool(st, "keep"),
            Some("slope" | "aspect" | "hillshade") => super::settle_bool(st, "computeEdges"),
            _ => {}
        }
    }
    let legacy_chain = is_legacy_chain(&steps);
    let func = |st: &Value| st.get("function").and_then(Value::as_str).unwrap_or("?").to_string();
    let mut chain_layers: Vec<Input> = Vec::new();
    let add_layer = |layers: &mut Vec<Input>, input: Input| -> usize {
        if let Some(pos) = layers.iter().position(|l| l.layer == input.layer) {
            pos
        } else {
            layers.push(input);
            layers.len() - 1
        }
    };
    let mut step_ids: Vec<Option<String>> = Vec::with_capacity(steps.len());
    for (i, st) in steps.iter().enumerate() {
        let f = func(st);
        let id = match st.get("id") {
            None | Some(Value::Null) => None,
            Some(Value::String(id)) if !id.trim().is_empty() => {
                if let Some(prev) = step_ids.iter().position(|prev| prev.as_deref().is_some_and(|p| p.eq_ignore_ascii_case(id))) {
                    return Err(format!("step {} ({f}): id '{id}' is already used by step {}", i + 1, prev + 1));
                }
                Some(id.clone())
            }
            Some(_) => return Err(format!("step {} ({f}): id must be a non-empty string", i + 1)),
        };
        step_ids.push(id);
    }
    let declared_ids: Vec<DeclaredStepId<'_>> =
        step_ids.iter().enumerate().filter_map(|(idx, sid)| sid.as_deref().map(|id| DeclaredStepId { index: idx, id })).collect();
    let mut step_grids: Vec<GridOrigin> = Vec::with_capacity(steps.len());
    let mut planned: Vec<ChainStepPlan> = Vec::with_capacity(steps.len());
    for (i, st) in steps.iter().enumerate() {
        let f = func(st);
        let step_input = match st.get("input") {
            None | Some(Value::Null) => {
                if i == 0 {
                    ChainStepInput::Layer(add_layer(&mut chain_layers, src.clone()))
                } else {
                    ChainStepInput::Step(i - 1)
                }
            }
            Some(Value::String(name)) => {
                if let Some(decl) = declared_ids.iter().find(|c| c.id.eq_ignore_ascii_case(name)) {
                    if decl.index >= i {
                        return Err(format!(
                            "step {} ({f}): input '{name}' cannot reference step {}'s id before it runs",
                            i + 1,
                            decl.index + 1
                        ));
                    }
                    ChainStepInput::Step(decl.index)
                } else {
                    let layer = super::given_layer(s.map(), st, "input").and_then(Result::ok).ok_or_else(|| {
                        format!("step {} ({f}): input '{name}' is neither an earlier step's id nor a raster layer", i + 1)
                    })?;
                    check_unique_step_input_name(s.map(), name, layer, i + 1, &f)?;
                    check_bound_chain_target(s, bound_targets.as_ref(), name, layer.id)
                        .map_err(|e| ErrorCode::with_context(&e, format!("step {} ({f})", i + 1)))?;
                    let input = Input::from_layer(layer, || {
                        format!("step {} ({f}): input '{name}' is neither an earlier step's id nor a raster layer", i + 1)
                    })?;
                    ChainStepInput::Layer(add_layer(&mut chain_layers, input))
                }
            }
            Some(Value::Number(n)) => {
                let layer = super::given_layer(s.map(), st, "input")
                    .transpose()
                    .map_err(|e| ErrorCode::with_context(&e, format!("step {} ({f})", i + 1)))?
                    .ok_or_else(|| format!("step {} ({f}): input is a layer's name or id", i + 1))?;
                let input = Input::from_layer(layer, || {
                    format!("step {} ({f}): input '{n}' is neither an earlier step's id nor a raster layer", i + 1)
                })?;
                ChainStepInput::Layer(add_layer(&mut chain_layers, input))
            }
            Some(_) => return Err(format!("step {} ({f}): input is a layer's name or id", i + 1)),
        };
        let target = resample_target(s, st).map_err(|e| ErrorCode::with_context(&e, format!("step {} ({f})", i + 1)))?;
        if matches!(f.as_str(), "slope" | "aspect" | "hillshade") {
            terrain_method(st).map_err(|e| ErrorCode::with_context(&e, format!("step {} ({f})", i + 1)))?;
        }
        if let Some(t) = &target {
            check_bound_chain_target(s, bound_targets.as_ref(), &t.layer_name, t.layer)
                .map_err(|e| ErrorCode::with_context(&e, format!("step {} ({f})", i + 1)))?;
        }
        let (bm_primary, in_grid) = match step_input {
            ChainStepInput::Layer(idx) => {
                let layer = chain_layers.get(idx).ok_or("missing chain input layer")?;
                let legacy_held = (legacy_chain && i == 0).then_some(layer.held().name.as_str());
                (BandMathPrimary::Layer { src: layer, legacy_held }, GridOrigin { layer_id: layer.layer, name: layer.layer_name.clone() })
            }
            ChainStepInput::Step(prev) => {
                let grid =
                    step_grids.get(prev).cloned().unwrap_or_else(|| GridOrigin { layer_id: src.layer, name: src.layer_name.clone() });
                let legacy_aliases = legacy_chain.then_some((src.layer_name.as_str(), src.held().name.as_str()));
                (BandMathPrimary::Step { index: prev, legacy_aliases, grid: grid.clone() }, grid)
            }
        };
        let bm_plan = band_math_plan(s, st, bm_primary, &declared_ids, i, true, bound_targets.as_ref())
            .map_err(|e| ErrorCode::with_context(&e, format!("step {} ({f})", i + 1)))?;
        if let Some(bm) = &bm_plan {
            for extra in &bm.extras {
                add_layer(&mut chain_layers, extra.input.clone());
            }
        }
        let out_grid = target.as_ref().map(|t| GridOrigin { layer_id: t.layer, name: t.layer_name.clone() }).unwrap_or(in_grid);
        step_grids.push(out_grid);
        planned.push(ChainStepPlan { step: st.clone(), func: f, input: step_input, target, bm_plan, last_use: None });
    }
    // Track the last step index that reads each step's output so unreferenced outputs drop early.
    for i in 0..planned.len() {
        let input_prev = match planned.get(i).map(|st| st.input) {
            Some(ChainStepInput::Step(prev)) => Some(prev),
            _ => None,
        };
        let step_refs: Vec<usize> = planned
            .get(i)
            .and_then(|st| st.bm_plan.as_ref())
            .map(|bm| bm.step_extras.iter().map(|se| se.step).collect())
            .unwrap_or_default();
        for prev in input_prev.into_iter().chain(step_refs) {
            if let Some(slot) = planned.get_mut(prev) {
                slot.last_use = Some(slot.last_use.map_or(i, |m| m.max(i)));
            }
        }
    }
    let uses_chain_features = step_ids.iter().any(Option::is_some)
        || steps.iter().any(|st| st.get("input").is_some_and(|v| !v.is_null()))
        || planned.iter().any(|st| st.bm_plan.as_ref().is_some_and(|bm| !bm.extras.is_empty() || !bm.step_extras.is_empty()));
    let names: Vec<_> = steps.iter().map(func).collect();
    let out = out_name(p, format!("{}_{}", src.layer_name, names.join("_")))?;
    let defaults = s.raster_defaults.clone();
    // Multi-input chains (and chains using the new chain features with a resample target) read
    // whole rasters at full resolution, never a block at a time: any layer too large to read whole
    // or holding an overview that cannot be re-read at full resolution (such as a remote COG
    // opened in place) is refused rather than run on a coarser grid, including quoted extras and
    // resample targets. Legacy chains keep their previous admission.
    let multi_input = chain_has_multi_input(&steps, &src.layer_name, Some(&src.held().name));
    let full_res = multi_input || (uses_chain_features && planned.iter().any(|st| st.target.is_some()));
    if full_res {
        for layer in chain_layers.iter().chain(planned.iter().filter_map(|st| st.target.as_ref())) {
            require_full_resolution(layer, CHAIN_FULL_RES_REASON)?;
        }
    }
    // A file too large to read whole at its full size: a block at a time (#2865), with the cells
    // around each that its steps over a cell's neighbours read, one each; a chain that can't be
    // made so ([`super::in_blocks::chain_halo`]) reads the file as before.
    #[cfg(not(target_arch = "wasm32"))]
    if !multi_input
        && let Some(halo) = super::in_blocks::chain_halo(&steps, &src.layer_name, Some(&src.held().name))
        && let Some(blocks) = super::in_blocks::plan(s, &src, &out)?
    {
        let last = planned.last().map(|st| st.step.clone()).unwrap_or_default();
        let shape = function_shape(&last);
        return Ok(Box::new(move || {
            let met = std::cell::RefCell::new(BlockRemaps::default());
            let made = blocks.with_halo(halo).run_window(
                |block, ground, core| {
                    let mut remaps = Remaps::default();
                    let mut cur: Option<Raster> = None;
                    for (i, st) in planned.iter().enumerate() {
                        let input = cur.as_ref().unwrap_or(block);
                        // Earlier outputs in the remaining halo feed later terrain steps.
                        let halo: usize = planned
                            .iter()
                            .skip(i + 1)
                            .filter_map(|st| ps(&st.step, "function").and_then(super::in_blocks::function_halo))
                            .map(|v| v as usize)
                            .sum();
                        let kept = [
                            core[0].saturating_sub(halo),
                            core[1].saturating_sub(halo),
                            core[2].saturating_add(halo).min(input.width as usize),
                            core[3].saturating_add(halo).min(input.height as usize),
                        ];
                        let extras = collect_extra_bands(input, st.bm_plan.as_ref(), &[]);
                        let pixels = apply_function(input, &st.step, None, &extras, &mut remaps, Some(ground), Some((kept, halo > 0)))
                            .map_err(|e| ErrorCode::with_context(&e, format!("step {} ({})", i + 1, st.func)))?;
                        cur = Some(derive_function(input, &input.name, &st.step, pixels)?);
                    }
                    met.borrow_mut().add(remaps);
                    let cur = cur.ok_or("the chain made no raster")?;
                    Ok(cur.bands.into_iter().next().map(|b| b.data).unwrap_or_default())
                },
                shape,
            )?;
            let made = also(made, met.into_inner().met().then());
            Ok(if is_hillshade(&last) { hillshade_look(made, &defaults) } else { made })
        }));
    }
    Ok(Box::new(move || {
        // Multi-input chains reading file-backed layers whole check their combined distinct full
        // size (inputs and resample targets, counting shared cached buffers once) before reading
        // the first file.
        #[cfg(not(target_arch = "wasm32"))]
        if full_res {
            let full_whole = distinct_whole_read_samples(chain_layers.iter().chain(planned.iter().filter_map(|st| st.target.as_ref())));
            if !super::in_blocks::holds(full_whole) {
                return Err(format!(
                    "the layers this chain reads hold {full_whole} samples at their full size, more than a run reads whole: clip them to a smaller extent first"
                ));
            }
        }
        let mut loaded_layers: Vec<Read> = Vec::with_capacity(chain_layers.len());
        for layer in &chain_layers {
            let read = layer.read()?;
            if full_res && read.overview.is_some() {
                return Err(full_resolution_error(&layer.layer_name, CHAIN_FULL_RES_REASON));
            }
            loaded_layers.push(read);
        }
        let mut loaded_targets: Vec<Option<Read>> = Vec::with_capacity(planned.len());
        for (i, st) in planned.iter().enumerate() {
            let target =
                read_target(st.target.as_ref()).map_err(|e| ErrorCode::with_context(&e, format!("step {} ({})", i + 1, st.func)))?;
            if full_res
                && let Some(target_input) = &st.target
                && target.as_ref().is_some_and(|r| r.overview.is_some())
            {
                return Err(format!(
                    "step {} ({}): {}",
                    i + 1,
                    st.func,
                    full_resolution_error(&target_input.layer_name, CHAIN_FULL_RES_REASON)
                ));
            }
            loaded_targets.push(target);
        }
        // Chains using named outputs, explicit inputs or multi-input bandMath check peak memory
        // across cached whole-file buffers, kept outputs, resampled extras and the current step
        // output before step 1; legacy chains keep their per-step admission rules.
        let whole = if uses_chain_features {
            #[cfg(not(target_arch = "wasm32"))]
            {
                distinct_loaded_file_samples(
                    chain_layers
                        .iter()
                        .zip(&loaded_layers)
                        .chain(planned.iter().zip(&loaded_targets).filter_map(|(st, read)| st.target.as_ref().zip(read.as_ref()))),
                )
            }
            #[cfg(target_arch = "wasm32")]
            {
                0usize
            }
        } else {
            0usize
        };
        let step_budget_limit = if uses_chain_features { chain_sample_limit() } else { rustgis_data::raster::max_samples() };
        if uses_chain_features {
            let mut step_out_grids: Vec<GridMeta> = Vec::with_capacity(planned.len());
            let mut mem_steps: Vec<ChainMemStep> = Vec::with_capacity(planned.len());
            for (i, st) in planned.iter().enumerate() {
                let in_grid = match st.input {
                    ChainStepInput::Layer(idx) => GridMeta::of(loaded_layers.get(idx).ok_or("missing chain input layer")?),
                    ChainStepInput::Step(prev) => *step_out_grids.get(prev).ok_or("missing earlier step grid")?,
                };
                let out_grid = match loaded_targets.get(i).and_then(Option::as_ref) {
                    Some(t) => GridMeta { bands: 1, ..GridMeta::of(t) },
                    None => GridMeta { bands: 1, ..in_grid },
                };
                let mut extras = Vec::new();
                if let Some(bm) = &st.bm_plan {
                    let step_mode = matches!(bm.resampling, Some(rustgis_analysis::warp::Method::Mode));
                    for se in &bm.step_extras {
                        if let Some(&g) = step_out_grids.get(se.step) {
                            extras.push((g, 1, step_mode));
                        }
                    }
                    for layer in &bm.extras {
                        if let Some(pos) = chain_layers.iter().position(|l| l.layer == layer.input.layer)
                            && let Some(r) = loaded_layers.get(pos)
                        {
                            let uses_mode = bm.resampling.is_some_and(|m| matches!(m.used_on(r), rustgis_analysis::warp::Method::Mode));
                            extras.push((GridMeta::of(r), layer.bands.len(), uses_mode));
                        }
                    }
                }
                step_out_grids.push(out_grid);
                mem_steps.push(ChainMemStep { in_grid, out_grid, last_use: st.last_use, extras });
            }
            let limit = step_budget_limit;
            if let Err(needed) = chain_peak_eval(&mem_steps, limit.saturating_sub(whole)) {
                if whole > 0 {
                    let total = needed.and_then(|peak| peak.checked_add(whole));
                    return Err(match total {
                        Some(total) => format!(
                            "functionChain needs {total} samples across whole-read layers, kept step outputs, resampled bands and the current output, more than this computer's {limit} samples: project or clip the inputs to a smaller grid first"
                        ),
                        None => format!(
                            "functionChain needs more than this computer's {limit} samples across whole-read layers, kept step outputs, resampled bands and the current output: project or clip the inputs to a smaller grid first"
                        ),
                    });
                }
                return Err(match needed {
                    Some(peak) => format!(
                        "functionChain needs {peak} samples across kept step outputs, resampled bands and the current output, more than this computer's {limit} samples: project or clip the inputs to a smaller grid first"
                    ),
                    None => format!(
                        "functionChain needs more than this computer's {limit} samples across kept step outputs, resampled bands and the current output: project or clip the inputs to a smaller grid first"
                    ),
                });
            }
        }

        let mut step_outputs: Vec<Option<std::sync::Arc<Raster>>> = vec![None; planned.len()];
        let mut final_raster: Option<Raster> = None;
        let mut remaps = Remaps::default();
        let last_idx = planned.len().saturating_sub(1);
        for (i, st) in planned.iter().enumerate() {
            let target = loaded_targets.get_mut(i).and_then(Option::take);
            let input: &Raster = match st.input {
                ChainStepInput::Layer(idx) => loaded_layers.get(idx).ok_or("missing chain input layer")?,
                ChainStepInput::Step(prev) => step_outputs
                    .get(prev)
                    .and_then(Option::as_deref)
                    .ok_or_else(|| format!("step {} ({}): earlier step output is not available", i + 1, st.func))?,
            };
            let live_samples: usize = step_outputs.iter().flatten().map(|r| (r.width as usize).saturating_mul(r.height as usize)).sum();
            let storage = match &st.bm_plan {
                Some(plan) => {
                    let step_limit = if uses_chain_features { step_budget_limit } else { rustgis_data::raster::max_samples() };
                    load_band_math_extras(input, plan, &step_outputs, live_samples.saturating_add(whole), step_limit, &mut remaps)
                        .map_err(|e| ErrorCode::with_context(&e, format!("step {} ({})", i + 1, st.func)))?
                }
                None => Vec::new(),
            };
            let extras = collect_extra_bands(input, st.bm_plan.as_ref(), &storage);
            let pixels = apply_function(input, &st.step, target.as_deref(), &extras, &mut remaps, None, None)
                .map_err(|e| ErrorCode::with_context(&e, format!("step {} ({})", i + 1, st.func)))?;
            record_outside(input, &st.step, &pixels, st.bm_plan.as_ref(), &storage, &mut remaps)
                .map_err(|e| ErrorCode::with_context(&e, format!("step {} ({})", i + 1, st.func)))?;
            // Only a resample takes another raster's grid; otherwise the grid is the current one.
            let next = derive_function(target.as_deref().unwrap_or(input), &input.name, &st.step, pixels)?;
            drop(extras);
            drop(storage);
            drop(target);
            // Drop any earlier step outputs once nothing later references them.
            for (j, prev) in planned.iter().take(i).enumerate() {
                if prev.last_use == Some(i)
                    && let Some(slot) = step_outputs.get_mut(j)
                {
                    *slot = None;
                }
            }
            if i == last_idx {
                final_raster = Some(next);
            } else if st.last_use.is_some()
                && let Some(slot) = step_outputs.get_mut(i)
            {
                *slot = Some(std::sync::Arc::new(next));
            }
        }
        let mut cur = final_raster.ok_or("the chain made no raster")?;
        cur.name = out;
        // A chain that ends in a hillshade is drawn as one.
        let mut m = match planned.last() {
            Some(last) if is_hillshade(&last.step) => made_hillshade(cur, &defaults)?,
            _ => made(cur, None)?,
        };
        m.then = Some(remaps.then());
        Ok(m)
    }))
}

fn suitability(s: &mut Session, p: &Value) -> CmdResult {
    made_or_ran(s, p, "analysis.suitability")
}

/// What a weighted overlay reads of the session (each criterion's raster, band, ranges and
/// weight), and the work that scores and weighs them.
fn suitability_work(s: &Session, p: &Value) -> Result<Work, String> {
    let crit = p.get("criteria").and_then(Value::as_array).ok_or("criteria is required")?;
    if crit.is_empty() || crit.len() > 20 {
        return Err("give 1 to 20 criteria".into());
    }
    let first = raster_of(s, criterion_layer(s.map(), crit.first().ok_or("give 1 to 20 criteria")?)?)?;
    let mut criteria = Vec::new();
    for c in crit {
        let r = raster_of(s, criterion_layer(s.map(), c)?)?;
        let band = band_of(c, r.held())?;
        let ranges: Vec<(f64, f64, f64)> = c
            .get("ranges")
            .and_then(Value::as_array)
            .ok_or("each criterion has ranges [[lo, hi, score], …]")?
            .iter()
            .filter_map(|x| {
                let n: Vec<f64> = x.as_array()?.iter().filter_map(Value::as_f64).collect();
                if let [lo, hi, v] = n.as_slice() { Some((*lo, *hi, *v)) } else { None }
            })
            .collect();
        if ranges.is_empty() {
            return Err("each criterion has ranges [[lo, hi, score], …]".into());
        }
        criteria.push((r, band, ranges, c.get("weight").and_then(Value::as_f64).unwrap_or(1.0)));
    }
    let name = out_name(p, "Suitability".into())?;
    Ok(Box::new(move || {
        let first = first.read()?;
        let mut scored = Vec::new();
        let mut empty = Vec::new();
        // One notice for cells past the range of 32-bit floats, over every criterion that lost some.
        let (mut past_names, mut past_f32) = (Vec::<String>::new(), 0usize);
        for (r, band, ranges, weight) in &criteria {
            let r = r.read()?;
            let on_grid = rasterops::resample_to(&r, *band, &first)?;
            let remap = rasterops::remap(&rasterops::derive(&first, &r.name, vec![on_grid])?, 0, ranges, false)?;
            empty.extend(remap.empty.into_iter().map(|(lo, hi)| (r.name.clone(), lo, hi)));
            if remap.past_f32 > 0 {
                past_f32 = past_f32.saturating_add(remap.past_f32);
                if !past_names.contains(&r.name) {
                    past_names.push(r.name.clone());
                }
            }
            scored.push((remap.cells, *weight));
        }
        let out = rasterops::weighted_overlay(&scored)?;
        // A cell is scored only where every criterion scores it.
        let none = !rasterops::has_values(&out, first.width as usize)?;
        let mut notes: Vec<String> = rasterops::empty_ranges_note(&empty).into_iter().collect();
        notes.extend(rasterops::past_f32_note(past_f32).map(|note| format!("{}: {note}", past_names.join(", "))));
        if none {
            notes.push(format!("{name}: no cell is scored by every criterion, so the result has no cells with values"));
        }
        made_then(rasterops::derive(&first, &name, vec![out])?, None, Some(notices(notes)))
    }))
}

fn viewshed(s: &mut Session, p: &Value) -> CmdResult {
    made_or_ran(s, p, "analysis.viewshed")
}

/// What a viewshed reads of the session, and the work that makes it.
fn viewshed_work(s: &Session, p: &Value) -> Result<Work, String> {
    let dem = raster_of(s, super::imagery::raster_name(s.map(), p)?)?;
    let at = Coord::new(f(p, "lon").ok_or("lon is required")?, f(p, "lat").ok_or("lat is required")?);
    let band = band_of(p, dem.held())?;
    // A radius given is checked here; the raster's own reach is taken as the work reads it.
    let given = match p.get("radius") {
        None | Some(Value::Null) => None,
        Some(v) => Some(f(p, "radius").filter(|r| *r > 0.0).ok_or_else(|| format!("radius must be a number of metres above 0, not {v}"))?),
    };
    // Refused, naming it, when it isn't a height a viewshed takes: never another one used.
    let height = match p.get("height") {
        None | Some(Value::Null) => 1.7,
        Some(v) => f(p, "height")
            .filter(|h| (0.0..=10_000.0).contains(h))
            .ok_or_else(|| format!("height must be a number of metres from 0 to 10,000, not {v}"))?,
    };
    // How the ground along each ray is read: the cell a point falls in, or between cells.
    let heights = match p.get("heights") {
        None | Some(Value::Null) => rasterops::Heights::default(),
        Some(Value::String(h)) => {
            rasterops::Heights::named(h).ok_or_else(|| format!("heights must be \"nearest\" or \"bilinear\", not \"{h}\""))?
        }
        Some(other) => return Err(format!("heights must be \"nearest\" or \"bilinear\", not {other}")),
    };
    let name = out_name(p, format!("{}_viewshed", dem.layer_name))?;
    let dem_name = dem.layer_name.clone();
    Ok(Box::new(move || {
        let dem = dem.read()?;
        let (cx, cy) = dem.cell_size_ground_m();
        // The whole raster by default, however large: its diagonal reaches every cell from any
        // observer, and only the raster's cells are worked out. A radius given past the diagonal
        // covers the same cells, so it is taken as the diagonal: nothing is left out.
        let diagonal = (cx * dem.width as f64).hypot(cy * dem.height as f64).max(1.0);
        let radius = given.map_or(diagonal, |r| r.min(diagonal));
        // A raster around the whole Earth (in longitude/latitude) has its east and west edges side
        // by side, but rays don't cross from one to the other: said when the radius reaches an edge.
        // (Within half a cell of 360°: a cell size stored rounded falls a little short.)
        let pw = dem.transform.pixel_width.abs();
        let round_the_earth = dem.crs.is_geographic() && pw * f64::from(dem.width) >= 360.0 - pw / 2.0;
        let (oc, or) = dem.pixel_at(at).unwrap_or((0, 0));
        let (w, h) = (i64::from(dem.width), i64::from(dem.height));
        let (near, far) = (oc.min(w - 1 - oc), oc.max(w - 1 - oc));
        // Only when the way across the edge is shorter than the way through the raster: the cell
        // just across the near edge is `near + 1` cells away across it and `far` through the raster,
        // and with no shorter way (the observer within a cell of the middle column) every cell is
        // worked out as near as it is.
        let seam = round_the_earth && near + 1 < far && (near as f64 + 1.0) * cx <= radius;
        // The ground just across the edge is the far edge's column, reached only through the raster:
        // worked out the long way round in the rows where the radius reaches it (cell centres, as the
        // viewshed measures them). The rows with ground across the edge within the radius are those
        // where it reaches a cell one past the near edge. All of them are worked out when the radius
        // reaches the far column in the farthest of those rows, none when it doesn't reach the far
        // column even on the observer's row.
        let reaches = |dc: i64, dr: i64| (dc as f64 * cx).hypot(dr as f64 * cy) <= radius;
        // The rows are walked only on a raster round the Earth, at most its height.
        let last_row = if seam { (0..=or.max(h - 1 - or)).take_while(|dr| reaches(near + 1, *dr)).last().unwrap_or(0) } else { 0 };
        let across = if !reaches(far, 0) {
            "left out of the viewshed"
        } else if reaches(far, last_row) {
            "worked out the long way round"
        } else {
            "worked out the long way round near the observer's row and left out farther from it"
        };
        let vs = rasterops::viewshed(&dem, band, at, height, radius, heights)?;
        let seen = vs.cells.iter().filter(|v| **v == 1.0).count();
        let (through_gaps, read_nearest) = (vs.through_gaps, vs.read_nearest);
        let answer = json!({"visibleCells": seen, "acrossNoData": through_gaps, "readNearest": read_nearest});
        let m = made(rasterops::derive(&dem, &name, vec![vs.cells])?, Some(answer))?;
        if through_gaps == 0 && read_nearest == 0 && !seam {
            return Ok(m);
        }
        // Ground with no data hides nothing, and bilinear heights read the nearest cell beside
        // it: said, with how many cells it touched (in bilinear mode the reference-plane sweep
        // propagates these flags conservatively across predecessor dependencies). Rays that don't
        // cross the raster's east–west edge, said too.
        let bilinear = heights == rasterops::Heights::Bilinear;
        let then: Then = Box::new(move |s: &mut Session, _: &mut Value| {
            if seam {
                s.notify(
                    format!(
                        "{dem_name}: the raster goes round the Earth, but the viewshed's rays don't cross its east–west edge: ground just across it is {across}"
                    ),
                    false,
                );
            }
            if through_gaps > 0 {
                let msg = if bilinear {
                    format!(
                        "{dem_name}: up to {through_gaps} cell(s) of the viewshed may depend on ground with no data, taken as hiding nothing"
                    )
                } else {
                    format!(
                        "{dem_name}: {through_gaps} cell(s) of the viewshed were seen across ground with no data, taken as hiding nothing"
                    )
                };
                s.notify(msg, false);
            }
            if read_nearest > 0 {
                s.notify(
                    format!(
                        "{dem_name}: up to {read_nearest} cell(s) may have used the nearest cell's height next to ground with no data, not between cells"
                    ),
                    false,
                );
            }
        });
        Ok(Made { then: Some(then), ..m })
    }))
}

/// A spacing in metres as a notice gives it: whole metres from 10, a tenth from 1, and two
/// significant digits below, so a sub-metre spacing isn't said as 0. The bands are taken where
/// the value rounds, so a spacing a hair under 10 m reads "10", not "10.0". Zero, a negative and
/// NaN read "0"; infinity reads "inf".
fn metres_apart(m: f64) -> String {
    if m >= 9.95 {
        format!("{m:.0}")
    } else if m >= 0.995 {
        format!("{m:.1}")
    } else if m > 0.0 {
        let decimals = ((-m.log10().floor()) as usize + 1).min(9);
        format!("{m:.decimals$}")
    } else {
        "0".into()
    }
}

/// [`line_of_sight`]'s read of a layer read in place from a file, made before it runs on the app's
/// window thread ([`ground_ahead`]): `None` for any other layer, and in the browser.
fn line_of_sight_ahead(s: &Session, p: &Value) -> Option<super::reads::ReadWork> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let input = raster_of(s, super::imagery::raster_name(s.map(), p).ok()?).ok()?;
        let (a, b2) = (point(p, "from").ok()?, point(p, "to").ok()?);
        ground_ahead(input, Along::of(&[&[a, b2]]), "Line Of Sight")
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (s, p);
        None
    }
}

/// Whether the desktop app reads a file before `analysis.lineOfSight` with `p` ([`line_of_sight_ahead`]).
#[cfg(not(target_arch = "wasm32"))]
pub fn line_of_sight_reads_ahead(s: &Session, p: &Value) -> bool {
    line_of_sight_ahead(s, p).is_some()
}

/// `analysis.lineOfSight`: the line from `from` to `to` over the elevation raster, split where it
/// turns visible or hidden, with its profile. A layer read in place from a file has the part of its
/// file under the line read ([`ground_along`]), before the command when the app runs it; without
/// that read, on the app's window thread, the overview the layer holds, said (#4597).
fn line_of_sight(s: &mut Session, p: &Value) -> CmdResult {
    let input = raster_of(s, super::imagery::raster_name(s.map(), p)?)?;
    let name = out_name(p, "Line of Sight".into())?;
    let (a, b2) = (point(p, "from")?, point(p, "to")?);
    let band = band_of(p, input.held())?;
    let dem = ground_along(s, &input, &Along::of(&[&[a, b2]]), "Line Of Sight")?;
    let dem_name = input.layer_name.clone();
    let (seen, prof) =
        rasterops::line_of_sight(&dem, band, a, b2, f(p, "observerHeight").unwrap_or(1.7), f(p, "targetHeight").unwrap_or(0.0), 400)
            .ok_or("the observer is outside the raster or on no-data")?;
    // The ground is read at least once a cell, up to the profile's cap: a line more cells long on
    // the grid, as its points run, says how far apart they are, and so does one whose points the
    // cap leaves more than a cell apart where the grid's scale changes along it (Web Mercator
    // toward a pole), since a ridge between two of them can be missed (#4248). A hundredth of a cell
    // over is the scale's own drift along a line read at the cap (across a UTM zone, about a
    // thousandth), not a cell stepped over.
    let pts: Vec<_> = prof.iter().map(|p| p.1).collect();
    let cap = rasterops::MAX_PROFILE_SAMPLES;
    // Part of a line with no place in the raster's system (a transverse Mercator one 90° from its
    // meridian on the equator) has no ground there, so it counts as hidden, and the points along
    // it can't be measured on the grid: said too.
    let on_grid = rasterops::cells_on_path(&dem, &pts);
    // Points off the raster or on no-data count as hidden, and that is said (#4593): in one notice
    // with what is said of the points' spacing.
    let none = prof.iter().filter(|p| p.2.is_none()).count();
    let no_ground = (none > 0 && on_grid.is_some()).then(|| {
        format!(
            "{none} of the {} points Line Of Sight reads along the line are off the elevation raster or on no-data, so they have no ground: they count as hidden, and nothing there hides what is behind it",
            prof.len()
        )
    });
    let spacing = on_grid.map_or_else(|| Some(format!(
        "part of the line has no place in the elevation raster's coordinate system, so Line Of Sight reads no ground there and counts it hidden, and it can't measure the line on the grid: it reads the ground at {} points along the line, which can be more than a cell apart, and {none} of them have no ground, any off the raster or on no-data among them",
        prof.len()
    )), |(cells, widest)| {
        if cells >= cap as u64 {
            let apart = prof.last().map_or(0.0, |p| p.0) / prof.len().saturating_sub(1).max(1) as f64;
            Some(format!(
                "the line is {cells} cells long, but Line Of Sight reads the ground at no more than {cap} points along it, one for each {} m of its length, so a ridge narrower than that can be missed",
                metres_apart(apart)
            ))
        } else {
            (widest > 1.01).then(|| {
                format!(
                    "Line Of Sight reads the ground at no more than {cap} points along a line, spread evenly in longitude and latitude, and the elevation raster's scale changes so much along this one, {cells} cells long, that they are up to {widest:.2} cells apart in places, so a ridge narrower than that can be missed"
                )
            })
        }
    });
    let said: Vec<String> = no_ground.into_iter().chain(spacing).collect();
    if !said.is_empty() {
        s.notify_loss(rustgis_data::loss::LossCode::ApproximatedSightLine, format!("{dem_name}: {}", said.join("; ")).into());
    }
    // Visible and hidden stretches as separate lines.
    let mut ds = Dataset::new(name, GeometryType::Polyline, vec![Field::new("visible", FieldType::Boolean)]);
    let mut run: Vec<Coord> = Vec::new();
    let mut state: Option<bool> = None;
    for (_, c, _, vis) in &prof {
        if state.is_some_and(|st| st != *vis)
            && let Some(last) = run.last().copied()
        {
            if run.len() >= 2 {
                ds.push(Some(Geometry::Line(vec![std::mem::take(&mut run)])), vec![Attr::Bool(state.unwrap_or(false))]);
            }
            run = vec![last];
        }
        run.push(*c);
        state = Some(*vis);
    }
    if run.len() >= 2 {
        ds.push(Some(Geometry::Line(vec![run])), vec![Attr::Bool(state.unwrap_or(false))]);
    }
    let id = super::layer::add_dataset(s, ds);
    if let Some(l) = s.map_mut().layer_mut(id)
        && let Ok(r) = rustgis_map::Renderer::unique(&l.dataset, &[], "visible", rustgis_map::Ramp::default(), l.renderer.base_symbol())
    {
        l.renderer = r;
    }
    let profile: Vec<Value> = prof.iter().step_by(4).map(|(d, _, z, v)| json!({"distance": d, "elevation": z, "visible": v})).collect();
    Ok(json!({"layer": id, "visible": seen, "profile": profile}))
}

fn interpolate(s: &mut Session, p: &Value) -> CmdResult {
    made_or_ran(s, p, "analysis.interpolate")
}

/// How [`super::select::streamed_checked`] words what a run read of `l`: its definition query
/// filtering it or not.
fn checked_rows(l: &rustgis_map::Layer) -> super::select::Checked {
    let filtered = rustgis_data::rows::Query::compile(l.definition_query.as_deref(), &l.dataset).is_ok_and(|query| query.is_filtered());
    if filtered { super::select::Checked::FilteredAnalysis } else { super::select::Checked::Analysis }
}

/// What an IDW surface reads of the session, and the work that makes it.
fn interpolate_work(s: &Session, p: &Value) -> Result<Work, String> {
    let id = s.layer_id(p)?;
    let layer = s.map().layer(id).ok_or("no such layer")?;
    if layer.is_raster() {
        return Err("this works on feature layers".into());
    }
    let ds = &layer.dataset;
    let field = ps(p, "field").ok_or("field is required")?;
    // Read once, not kept by name: the field named exactly, else the only one so named ignoring
    // case (an ambiguous name is refused).
    let fi =
        super::edit::field_in(&ds.fields, field)?.ok_or_else(|| ErrorCode::FieldNotFound.message(format!("no field named '{field}'")))?;
    let name = out_name(p, format!("{}_{field}_idw", ds.name))?;
    // The run's system: the layer's own projected one it holds its coordinates in, as the
    // interpolation tools take it (`rustgis_analysis::works_in`), its places taken as they are; else
    // longitude/latitude, each place given there (one that can't be has no place). There a point
    // is converted alone; any other shape is converted first, so its label point (a polygon's
    // centroid) is the one it has in longitude/latitude. A shape with a place that can't be
    // converted gives its label point in its own system, converted, as long as that converts.
    let work = Some(ds.coord_crs()).filter(|c| rustgis_analysis::works_in(*c)).unwrap_or(Crs::LonLat);
    let (layer_name, field_name) = (layer.name.clone(), field.to_string());
    // The system: the one given, else the environment's, else the projected one the layer holds its
    // coordinates in, else the one it was read in, else degrees.
    let env = &s.project.gp_env;
    // An empty `crs` is none given, as `null` is: the environment's system still applies.
    let given = p.get("crs").is_some_and(|v| !v.is_null() && v.as_str().is_none_or(|t| !t.trim().is_empty()));
    let (crs, crs_note) = match env.projected {
        Some(g) if !given => (g.crs, None),
        _ => rustgis_analysis::raster_crs_in(ds, work, s.project.coordinate_system, p, "Geostatistical Wizard")?,
    };
    let crs_note = rustgis_analysis::in_its_units(p, crs, crs_note, &Extent::EMPTY, &[], &["cellSize"]);
    let env_extent = env.extent;
    // One saved before `gp.env` refused it would make the grid far past the pole (#4071).
    if env_extent.is_some_and(|e| rustgis_analysis::beyond_degrees(&e)) {
        return Err(format!(
            "the environment's extent is not in degrees ({}); if it was taken from a layer whose coordinates don't match its system (metres read as degrees), fix that layer with Define Projection first; then set it again with gp.env",
            rustgis_analysis::DEGREES_HOLD
        ));
    }
    let given_cell = f(p, "cellSize").or(env.cell_in(crs));
    // The environment's cell sizes this run doesn't use are said: the projected one when the run is
    // in another system, the degree one when it isn't in degrees. Run in the environment's own
    // system with its size, the degree size kept beside it (for older versions) goes unsaid.
    let own = env.projected.is_some_and(|g| g.crs == crs && g.cell_size.is_some());
    let unused: Vec<String> = [
        env.projected.filter(|g| g.crs != crs).and_then(|g| g.cell_size.map(|c| format!("{c}, in {}'s units", g.crs.label()))),
        env.cell_size.filter(|_| crs != Crs::LonLat && !own).map(|c| format!("{c}, in degrees")),
    ]
    .into_iter()
    .flatten()
    .collect();
    let cell_note = (f(p, "cellSize").is_none() && !unused.is_empty()).then(|| {
        let (what, verb) = if unused.len() > 1 { ("sizes", "weren't") } else { ("size", "wasn't") };
        let from_extent = if given_cell.is_none() { "; the cell size was set from the extent" } else { "" };
        format!(
            "Geostatistical Wizard: the environment's cell {what} ({}) {verb} used for a surface made in {}{from_extent}. Give cellSize, or set the environment's cell size in {}",
            unused.join("; "),
            crs.label(),
            if crs == Crs::LonLat { "degrees".to_string() } else { format!("{}'s units", crs.label()) }
        )
    });
    const MIN_POWER: f64 = 0.5;
    const MAX_POWER: f64 = 10.0;
    const MAX_NEIGHBORS: usize = 32;
    let given = |k: &str| p.get(k).filter(|v| !v.is_null() && v.as_str().is_none_or(|t| !t.trim().is_empty()));
    let (power, clamped_power) = match given("power") {
        Some(_) => {
            let given = f(p, "power").ok_or("power must be a number (0.5 to 10)")?;
            let given = if given == 0.0 { 0.0 } else { given };
            let kept = given.clamp(MIN_POWER, MAX_POWER);
            (kept, (kept != given).then_some((given, kept)))
        }
        None => (2.0, None),
    };
    let (neighbors, clamped_neighbors) = match given("neighbors") {
        Some(v) => {
            let asked = super::whole_u64(v)
                .filter(|&n| n >= 1)
                .ok_or_else(|| format!("neighbors must be a whole number from 1 to {MAX_NEIGHBORS}"))?;
            if asked > MAX_NEIGHBORS as u64 { (MAX_NEIGHBORS, Some(asked)) } else { (asked as usize, None) }
        }
        None => (12, None),
    };
    // Share the layer's row storage with the worker so definition-query filtering and point
    // collection run off the UI thread with Cancel checks (#5693).
    let dataset = ds.clone();
    let retained = s.undo_memory.readers().retain(dataset.features.pieces().collect());
    let selection = layer.selection.clone();
    let definition_query = layer.definition_query.clone();
    // The surface is made from the part of a layer read in place that was read for the view; a
    // selection is of rows the layer holds, and says nothing.
    let streamed = selection.is_empty().then(|| super::select::streamed_checked(layer, checked_rows(layer))).flatten();
    Ok(Box::new(move || {
        // Off the window's thread: filter rows, collect points, and make the grid in the system.
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        let to = if work == Crs::LonLat { Some(dataset.lonlat_conversion()?) } else { None };
        let place = |g: &Geometry| match (&to, g) {
            (None, g) => g.label_point(),
            (Some(to), Geometry::Point(c)) => to.point(*c),
            (Some(to), g) => match Dataset::converted_to_lonlat(to, g) {
                Some(g) => g.label_point(),
                None => g.label_point().and_then(|c| to.point(c)),
            },
        };
        // The rows the tools read: the selection, else every row, cut by the definition query (#5693).
        let (query, query_error) = match rustgis_data::rows::Query::compile(definition_query.as_deref(), &dataset) {
            Ok(query) if query.is_filtered() => (Some(query), None),
            Ok(_) => (None, None),
            Err(error) => (None, Some(error)),
        };
        let query_notice = query_error.and_then(|error| {
            use crate::notice_text::NoticeText;
            let detail = NoticeText::format("{layer}: {error}", [("layer", layer_name.clone().into()), ("error", error.into())]);
            NoticeText::unreadable_queries(1, vec![detail])
        });
        // Features without a place or a number are left out, and said (by kind, with a count).
        let (mut no_point, mut no_value) = (0usize, 0usize);
        let total = dataset.features.len();
        let mut pts: Vec<(Coord, f64)> = Vec::new();
        let mut kept_any = false;
        let query_env = rustgis_data::query::Env::default();
        let candidates: Box<dyn Iterator<Item = usize>> =
            if selection.is_empty() { Box::new(0..total) } else { Box::new(selection.into_iter()) };
        for (i, r) in candidates.enumerate() {
            if i.is_multiple_of(4096) {
                rustgis_data::progress::check().map_err(|e| e.to_string())?;
            }
            if let Some(q) = &query
                && r < total
                && !q.matches(&dataset, r, &query_env)
            {
                continue;
            }
            kept_any = true;
            let Some(ft) = dataset.features.row(r) else {
                continue;
            };
            let Some(c) = ft.geometry().and_then(|g| place(&g)).filter(|c| c.is_finite()) else {
                no_point += 1;
                continue;
            };
            let Some(v) = dataset.value(r, fi).as_f64().filter(|v| v.is_finite()) else {
                no_value += 1;
                continue;
            };
            pts.push((c, v));
        }
        drop((dataset, retained));
        if query.is_some() && !kept_any && total > 0 {
            return Err(format!("{layer_name}: its definition query hides every feature the tool would read"));
        }
        let (pts, beyond_note) = rustgis_analysis::points_from(work, crs, pts)?;
        let e = match env_extent {
            Some(e) if crs == Crs::LonLat => e,
            Some(e) => {
                let [x0, y0, x1, y1] = rustgis_analysis::warp::bounds_in([e.min_x, e.min_y, e.max_x, e.max_y], crs)?;
                Extent::new(x0, y0, x1, y1)
            }
            None => {
                let mut e = Extent::EMPTY;
                pts.iter().for_each(|(c, _)| e.expand(*c));
                rustgis_analysis::padded_around(&e, crs)
            }
        };
        let cell = given_cell.unwrap_or((e.width().max(e.height()) / 300.0).max(1e-5));
        // A surface that can't be made says what was left out of it, so the input can be fixed.
        let left_out = |e: String| {
            let mut why = Vec::new();
            if no_point > 0 {
                why.push(format!("{no_point} features with no geometry or no usable point"));
            }
            if no_value > 0 {
                why.push(format!("{no_value} whose value isn't a number"));
            }
            let e = if why.is_empty() { e } else { format!("{e} ({} left out)", why.join(", ")) };
            // A size read in the layer's system's units, or one the environment holds that wasn't
            // used, can be why it failed.
            let notes: Vec<&str> =
                [crs_note.as_ref().map(rustgis_data::loss::Note::as_str), cell_note.as_deref()].into_iter().flatten().collect();
            let e = if notes.is_empty() { e } else { format!("{e} ({})", notes.join("; ")) };
            // Points the system can't hold can be why there are too few.
            match &beyond_note {
                Some(note) => format!("{e}; {note}"),
                None => e,
            }
        };
        // In degrees, points degrees can't hold are refused (#4136), saying what else was left out.
        rustgis_analysis::points_held_in_degrees(crs, &pts, &layer_name).map_err(left_out)?;
        // The environment's extent cut at Web Mercator's limit is said with the surface's own
        // notes, such as rows left out past a pole, as it is added (#4592); one wholly past it is
        // refused before the surface is made.
        let cut = env_extent
            .map(|e| rustgis_analysis::mercator_cut("the environment's extent", e.min_y, e.max_y, crs))
            .transpose()
            .map_err(left_out)?
            .flatten();
        let mut r = rasterops::idw(&pts, &e, cell, power, neighbors, &name, crs).map_err(left_out)?;
        r.lost.extend(cut.map(|n| rustgis_data::loss::Note::loss(rustgis_data::loss::LossCode::DroppedCells, n)));
        let m = made(r, None)?;
        if query_notice.is_none()
            && no_point == 0
            && no_value == 0
            && beyond_note.is_none()
            && crs_note.is_none()
            && cell_note.is_none()
            && clamped_power.is_none()
            && clamped_neighbors.is_none()
            && streamed.is_none()
        {
            return Ok(m);
        }
        let then: Then = Box::new(move |s: &mut Session, v: &mut Value| {
            if let Some(notice) = query_notice {
                s.notify_loss(rustgis_data::loss::LossCode::AssumedNoQuery, notice);
            }
            if let Some(notice) = streamed {
                s.notify_loss(rustgis_data::loss::LossCode::DroppedUnreadFeature, notice);
            }
            let mut why = Vec::new();
            if no_point > 0 {
                why.push(format!("{no_point} with no geometry or no usable point"));
            }
            if no_value > 0 {
                why.push(format!("{no_value} whose {field_name} isn't a number"));
            }
            if !why.is_empty() {
                s.notify_loss(
                    rustgis_data::loss::LossCode::DroppedFeature,
                    format!("{layer_name}: features left out of the surface: {}", why.join(", ")).into(),
                );
                if let Some(o) = v.as_object_mut() {
                    o.insert("skipped".into(), json!({"noPoint": no_point, "noValue": no_value}));
                }
            }
            if let Some(note) = beyond_note {
                s.notify_loss(rustgis_data::loss::LossCode::DroppedFeature, format!("{layer_name}: {note}").into());
            }
            // It names the layer itself.
            if let Some(note) = crs_note {
                s.say(note);
            }
            if let Some(note) = cell_note {
                s.notify(note, false);
            }
            if let Some((asked, used)) = clamped_power {
                let key = if asked > MAX_POWER {
                    "Geostatistical Wizard: power {asked} is above the most it takes ({min} to {max}): using {used}"
                } else {
                    "Geostatistical Wizard: power {asked} is below the least it takes ({min} to {max}): using {used}"
                };
                s.notify_text(
                    crate::notice_text::NoticeText::format(
                        key,
                        [
                            ("asked", asked.to_string().into()),
                            ("min", MIN_POWER.to_string().into()),
                            ("max", MAX_POWER.to_string().into()),
                            ("used", used.to_string().into()),
                        ],
                    ),
                    false,
                );
            }
            if let Some(asked) = clamped_neighbors {
                s.notify_text(
                    crate::notice_text::NoticeText::format(
                        "Geostatistical Wizard: neighbors {asked} is above the most it takes (1 to {max}): using at most {max}",
                        [("asked", asked.to_string().into()), ("max", MAX_NEIGHBORS.to_string().into())],
                    ),
                    false,
                );
            }
        });
        Ok(Made { then: Some(then), ..m })
    }))
}

/// Captures the road layer's metadata and shared row storage without copying features, so graph
/// construction, definition-query filtering and shortest-path search run off the UI thread.
#[derive(Clone)]
struct RouteInput {
    opened: u64,
    map: u64,
    layer_id: u32,
    instance: u64,
    source_name: String,
    out_name: String,
    data: Dataset,
    definition_query: Option<String>,
    cost_field: Option<usize>,
    joins: network::Joins,
    from: Coord,
    to: Coord,
    snap_m: f64,
    project_crs: Option<rustgis_data::raster::Crs>,
    /// Effective output CRS chosen by [`made_in_by`], so unrelated project CRS changes do not
    /// invalidate a route whose source CRS determines its output.
    output_crs: (rustgis_data::raster::Crs, Option<rustgis_data::raster::Crs>),
    grid_generation: u64,
    _retained: crate::undo_memory::ReadRows,
}

impl RouteInput {
    fn resolve(s: &Session, p: &Value) -> Result<Self, String> {
        let id = s.layer_id(p)?;
        let l = s.map().layer(id).ok_or("no such layer")?;
        if l.geometry_type() != GeometryType::Polyline {
            return Err("routes run over a line layer".into());
        }
        let name = out_name(p, format!("Route on {}", l.name))?;
        let cost_name = field_param(p, "costField")?;
        let cost = cost_name
            .map(|n| l.dataset.field_index(n).ok_or_else(|| ErrorCode::FieldNotFound.message(format!("no field named '{n}'"))))
            .transpose()?;
        let joins = network::Joins::read(&l.dataset, p)?;
        let from = point(p, "from")?;
        let to = point(p, "to")?;
        let snap_m = f(p, "snapDistance").unwrap_or(1000.0).clamp(0.0, 1e6);
        let project_crs = s.project.coordinate_system;
        let output_crs = made_in_by(project_crs, (l.dataset.coord_crs(), l.dataset.crs));
        Ok(Self {
            opened: s.opened,
            map: s.map().instance_id(),
            layer_id: id,
            instance: l.instance_id(),
            source_name: l.name.clone(),
            out_name: name,
            data: l.dataset.clone(),
            definition_query: l.definition_query.clone(),
            cost_field: cost,
            joins,
            from,
            to,
            snap_m,
            project_crs,
            output_crs,
            grid_generation: rustgis_data::raster::crs::grid_generation(),
            _retained: s.undo_memory.readers().retain(l.dataset.features.pieces().collect()),
        })
    }

    /// Refuses stale results if the project, map, layer, rows, schema, query, CRS, effective
    /// output CRS or datum grids changed while the route ran.
    fn same(&self, now: &Self, s: &Session) -> bool {
        let layer_identity = self.layer_id == now.layer_id && self.instance == now.instance;
        #[cfg(not(target_arch = "wasm32"))]
        let layer_identity =
            layer_identity || super::gp::replayed_layer_matches(s, self.map, self.layer_id, self.instance, now.layer_id, now.instance);
        #[cfg(not(target_arch = "wasm32"))]
        let map_identity = super::gp::replayed_map_matches(s, self.map, now.map);
        #[cfg(target_arch = "wasm32")]
        let map_identity = self.map == now.map;
        #[cfg(target_arch = "wasm32")]
        let _ = s;
        self.opened == now.opened
            && map_identity
            && layer_identity
            && self.source_name == now.source_name
            && self.out_name == now.out_name
            && self.data.fields == now.data.fields
            && self.data.coord_crs() == now.data.coord_crs()
            && self.data.crs == now.data.crs
            && self.output_crs == now.output_crs
            && self.definition_query == now.definition_query
            && self.cost_field == now.cost_field
            && self.joins == now.joins
            && self.from.x.to_bits() == now.from.x.to_bits()
            && self.from.y.to_bits() == now.from.y.to_bits()
            && self.to.x.to_bits() == now.to.x.to_bits()
            && self.to.y.to_bits() == now.to.y.to_bits()
            && self.snap_m.to_bits() == now.snap_m.to_bits()
            && self.grid_generation == now.grid_generation
            // By value, and last: a script's copy and this map each convert an update made in
            // longitude/latitude to the layer's own system, into rows of their own. There is no
            // Cancel check: shared rows aren't visited, a changed row ends it, and only a
            // script's equal copies are walked whole (0.47 s for 500,000 lines of 100 fields in a
            // release build), once.
            && self.data.features == now.data.features
    }
}

#[derive(Clone)]
struct RouteOutcome {
    dataset: Dataset,
    hold_note: Option<String>,
    length_m: f64,
    cost: f64,
    segments: usize,
    skipped_segments: usize,
    overflowing: usize,
    join_notes: Vec<String>,
    query_notice: Option<crate::notice_text::NoticeText>,
}

#[derive(Clone)]
struct RouteAhead {
    input: RouteInput,
    done: Result<RouteOutcome, String>,
    /// The systems a missing datum grid placed the lines through, for the landing to say.
    converted: Vec<(String, String)>,
    /// Worker-created `(layer_id, instance)` when recorded in a script, bound to the live layer
    /// installed at replay so follow-up lines tolerate shifted numeric layer IDs.
    #[cfg(not(target_arch = "wasm32"))]
    created_layer: Option<(u32, u64)>,
}

/// Evaluates the definition query and computes the shortest route off the session, checking Cancel
/// in the query scan, graph construction and search. The lines are converted to longitude/latitude on this thread and the build's helpers: what a
/// missing datum grid placed is given back with the route, for the command to say, wherever it ran.
fn compute_route(input: &RouteInput) -> (Result<RouteOutcome, String>, Vec<(String, String)>) {
    let done = rustgis_data::raster::crs::on_worker(|| route_here(input));
    (done, rustgis_data::raster::crs::take_approximated())
}

fn route_here(input: &RouteInput) -> Result<RouteOutcome, String> {
    rustgis_data::progress::check().map_err(|e| e.to_string())?;
    let mut query_error = None;
    let rows: Vec<usize> = match rustgis_data::rows::Query::compile(input.definition_query.as_deref(), &input.data) {
        Ok(query) if query.is_filtered() => {
            let env = rustgis_data::query::Env::default();
            let mut kept = Vec::new();
            for r in 0..input.data.features.len() {
                if r & 4095 == 0 {
                    rustgis_data::progress::check().map_err(|e| e.to_string())?;
                }
                if query.matches(&input.data, r, &env) {
                    kept.push(r);
                }
            }
            kept
        }
        Ok(_) => (0..input.data.features.len()).collect(),
        Err(error) => {
            query_error = Some(error);
            (0..input.data.features.len()).collect()
        }
    };
    let query_notice = query_error.and_then(|error| {
        use crate::notice_text::NoticeText;
        let detail = NoticeText::format("{layer}: {error}", [("layer", input.source_name.clone().into()), ("error", error.into())]);
        NoticeText::unreadable_queries(1, vec![detail])
    });
    // The network in longitude/latitude, as `from` and `to` are, whatever system the layer holds
    // its coordinates in: each line given there as its graph is built, which is kept for the
    // layer's rows, so routes over a held network reuse it as they do over one in
    // longitude/latitude. A line with a place that can't be given there is left out of it, its
    // segments counted with those with invalid coordinates, rather than the route refused.
    let r = network::shortest_route_held(&input.data, &rows, input.from, input.to, input.cost_field, input.joins, input.snap_m)?;
    let system = (input.data.coord_crs(), input.data.crs);
    let mut dataset = Dataset::new(
        input.out_name.clone(),
        GeometryType::Polyline,
        vec![Field::new("length_km", FieldType::Double), Field::new("cost", FieldType::Double)],
    );
    dataset.push(Some(Geometry::Line(vec![r.path])), vec![Attr::Float(r.length_m / 1000.0), Attr::Float(r.cost)]);
    let hold_note = hold_as_in(input.project_crs, &mut dataset, system)?;
    Ok(RouteOutcome {
        dataset,
        hold_note,
        length_m: r.length_m,
        cost: r.cost,
        segments: r.rows.len(),
        skipped_segments: r.skipped_segments,
        overflowing: r.overflowing,
        join_notes: input.joins.notes(&input.data, r.crossings, r.unlevelled),
        query_notice,
    })
}

/// Prepares desktop routing on shared rows with progress and Cancel. Invalid requests fail at
/// admission so they are never admitted empty or computed on the window thread.
fn route_ahead(s: &Session, p: &Value) -> Result<Option<super::reads::ReadWork>, String> {
    let input = RouteInput::resolve(s, p)?;
    Ok(Some(super::reads::ahead("Network Analysis", "analysis.route".into(), move || {
        // A thread of its own: nothing it converted before is this route's.
        let _ = rustgis_data::raster::crs::take_approximated();
        let (done, converted) = compute_route(&input);
        RouteAhead {
            input,
            done,
            converted,
            #[cfg(not(target_arch = "wasm32"))]
            created_layer: None,
        }
    })))
}

/// Routes over the query-visible resident network, independently of selection. Desktop UI, MCP,
/// Assistant and scripts prepare the graph build and search on a background thread and land the
/// result here; CLI, Python and browser callers compute inline. Invalid source segments and
/// unreadable-query fallback are reported after a successful route.
fn route(s: &mut Session, p: &Value) -> CmdResult {
    let input = RouteInput::resolve(s, p)?;
    let ahead = super::reads::take::<RouteAhead>(s, "analysis.route");
    #[cfg(not(target_arch = "wasm32"))]
    let ahead = match ahead {
        Some(ahead) => Some(ahead),
        None => super::gp::take_read::<RouteAhead>(s, "analysis.route", p)?,
    };
    #[cfg(not(target_arch = "wasm32"))]
    let worker_map = ahead.as_ref().map(|a| a.input.map);
    let (done, converted, worker_created) = match ahead {
        Some(a) if a.input.same(&input, s) => {
            #[cfg(not(target_arch = "wasm32"))]
            let created = a.created_layer;
            #[cfg(target_arch = "wasm32")]
            let created: Option<(u32, u64)> = None;
            (a.done, a.converted, created)
        }
        Some(_) => return Err("the layer, its rows or its query changed while the route was computed: ask again".into()),
        None => {
            let (done, converted) = compute_route(&input);
            (done, converted, None)
        }
    };
    #[cfg(target_arch = "wasm32")]
    let _ = worker_created;
    s.crs_converted_elsewhere.extend(converted.iter().cloned());
    #[cfg(not(target_arch = "wasm32"))]
    let recording = matches!(s.tools_ahead, Some(super::gp::Ahead::Recording(_)));
    let outcome = match done {
        Ok(outcome) => outcome,
        Err(err) => {
            #[cfg(not(target_arch = "wasm32"))]
            if recording {
                super::gp::record_read(
                    s,
                    "analysis.route",
                    p,
                    RouteAhead { input, done: Err(err.clone()), converted, created_layer: None },
                );
            }
            return Err(err);
        }
    };
    if let Some(note) = &outcome.hold_note {
        s.notify(note.clone(), false);
    }
    let nid = super::layer::add_dataset(s, outcome.dataset.clone());
    #[cfg(not(target_arch = "wasm32"))]
    if let (Some((worker_id, worker_instance)), Some(live_instance)) =
        (worker_created, s.map().layer(nid).map(rustgis_map::Layer::instance_id))
    {
        super::gp::bind_replayed_layer(s, worker_map.unwrap_or(input.map), worker_id, worker_instance, nid, live_instance);
    }
    #[cfg(not(target_arch = "wasm32"))]
    if recording {
        let created_layer = s.map().layer(nid).map(|l| (nid, l.instance_id()));
        let created = created_layer.map(|(lid, inst)| (input.map, lid, inst)).into_iter().collect();
        super::gp::record_read_with_layers(
            s,
            "analysis.route",
            p,
            RouteAhead { input: input.clone(), done: Ok(outcome.clone()), converted, created_layer },
            created,
        );
    }
    let source_name = input.source_name;
    if let Some(notice) = outcome.query_notice {
        s.notify_loss(rustgis_data::loss::LossCode::AssumedNoQuery, notice);
    }
    if outcome.skipped_segments > 0 {
        s.say(rustgis_data::loss::Note::loss(
            rustgis_data::loss::LossCode::DroppedGeometry,
            format!("{source_name}: {} segments with invalid coordinates were omitted from the route network", outcome.skipped_segments),
        ));
    }
    if outcome.overflowing > 0 {
        s.notify(
            format!(
                "{source_name}: {} line(s) cost so much that a segment's cost is past the largest number, and were closed in the route network",
                outcome.overflowing
            ),
            false,
        );
    }
    for note in outcome.join_notes {
        s.notify(format!("Network Analysis: {note}"), false);
    }
    // The network of a layer read in place is the part read for the view, whatever is selected.
    if let Some(l) = s.map().layer(input.layer_id) {
        let what = checked_rows(l);
        super::select::say_streamed_checked(s, input.layer_id, what);
    }
    Ok(json!({"layer": nid, "lengthKm": outcome.length_m / 1000.0, "cost": outcome.cost, "segments": outcome.segments}))
}

/// Searches query-visible resident rows independently of selection, replacing selection only
/// when requested. Unreadable-query fallbacks are counted after a successful search.
fn neighborhood(s: &mut Session, p: &Value) -> CmdResult {
    let at = Coord::new(f(p, "lon").ok_or("lon is required")?, f(p, "lat").ok_or("lat is required")?);
    if !(at.x.is_finite() && at.y.abs() <= 90.0) {
        return Err("lon must be a finite number and lat within -90 to 90".into());
    }
    let radius = f(p, "radius").filter(|r| *r > 0.0).ok_or("radius is required (metres)")?.min(5e6);
    // Its place is longitude/latitude, which a local engineering drawing's map has none of (#1971).
    if s.map().projection == rustgis_map::Projection::Engineering {
        return Err("Neighborhood Explorer works on the globe, where a local engineering drawing has no place: use Select Layer By Location with a buffer instead".into());
    }
    let only: Option<Vec<String>> =
        p.get("layers").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_ascii_lowercase)).collect());
    let mut out = Vec::new();
    let mut found: Vec<(u32, Vec<usize>)> = Vec::new();
    let mut bounded = Vec::new();
    let mut invalid = Vec::new();
    let mut query_errors = Vec::new();
    let mut query_error_count = 0;
    let mut partly = Vec::new();
    // The last partly-read layer a definition query filters.
    let mut filtered = None;
    for l in s.map().layers.iter().filter(|l| s.map().shows(l) && !l.is_raster() && !l.graphics) {
        if only.as_ref().is_some_and(|o| !o.contains(&l.name.to_ascii_lowercase())) {
            continue;
        }
        if let Some(read) = super::select::partly_read(l) {
            partly.push(read);
            if matches!(checked_rows(l), super::select::Checked::FilteredAnalysis) {
                filtered = Some(l.id);
            }
        }
        let resolved = l.resolve_rows(&l.dataset, rustgis_map::rows::Policy::Query, None)?;
        if let Some(error) = resolved.query_error {
            query_error_count += 1;
            // NoticeText::list nests entries; keep its depth independent of the layer count.
            if query_errors.len() < 5 {
                query_errors.push(crate::notice_text::NoticeText::format(
                    "{layer}: {error}",
                    [("layer", l.name.clone().into()), ("error", error.into())],
                ));
            }
        }
        let rows: Vec<usize> = match resolved.rows {
            rustgis_map::rows::Rows::All => (0..l.dataset.features.len()).collect(),
            rustgis_map::rows::Rows::Subset(rows) => rows,
        };
        let report = network::within_report(&l.dataset, &rows, at, radius);
        // A search cancelled inside the layer gave an empty report: never answer or select from it.
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        let (near, n) = (report.rows, report.bounded);
        invalid.push((l.name.clone(), report.invalid_latitudes, report.missing_coordinates));
        if n > 0 {
            bounded.push((l.name.clone(), n));
        }
        if near.is_empty() {
            continue;
        }
        // Numeric fields summed over the neighbourhood.
        let sums: serde_json::Map<String, Value> = l
            .dataset
            .fields
            .iter()
            .enumerate()
            .filter(|(_, fd)| fd.ty.is_numeric())
            .map(|(fi, fd)| (fd.name.clone(), json!(near.iter().filter_map(|(r, _)| l.dataset.value(*r, fi).as_f64()).sum::<f64>())))
            .collect();
        out.push(json!({"layer": l.name, "count": near.len(), "nearestKm": near.first().map(|x| x.1 / 1000.0), "sums": sums}));
        found.push((l.id, near.into_iter().map(|x| x.0).collect()));
    }
    super::select::warn_bounded(s, &bounded);
    super::select::warn_radius_input(s, &invalid);
    if b(p, "select").unwrap_or(false) {
        s.map_mut().clear_selection();
        for (id, rows) in found {
            super::select::set(s, id, rows, super::select::Mode::Add);
        }
    }
    if let Some(notice) = crate::notice_text::NoticeText::unreadable_queries(query_error_count, query_errors) {
        s.notify_loss(rustgis_data::loss::LossCode::AssumedNoQuery, notice);
    }
    // One notice for them all. A filtered layer on its own isn't said as searched in every row read.
    match filtered {
        Some(id) if partly.len() == 1 => super::select::say_streamed_checked(s, id, super::select::Checked::FilteredAnalysis),
        _ => super::select::say_searched(s, partly),
    }
    Ok(json!({"radiusKm": radius / 1000.0, "layers": out}))
}

/// The most points a polygon gets: a `count` above it is held to it, as is a field's.
const MOST_EACH: f64 = 100_000.0;

/// What [`simulate`] makes its points from, captured so that they can be made off the session. The
/// layer shares its rows with the map's, and carries the selection and query that keep some.
#[derive(Clone)]
struct SimulateInput {
    opened: u64,
    map: u64,
    layer: rustgis_map::Layer,
    out_name: String,
    /// The field each polygon's number of points is read from, and the rate it is multiplied by;
    /// `count` points in each when none.
    field: Option<(usize, f64)>,
    count: f64,
    seed: u64,
    project_crs: Option<Crs>,
    _retained: crate::undo_memory::ReadRows,
}

impl SimulateInput {
    fn resolve(s: &Session, p: &Value) -> Result<Self, String> {
        let l = s.map().layer(s.layer_id(p)?).ok_or("no such layer")?;
        if l.geometry_type() != GeometryType::Polygon {
            return Err("points are simulated inside polygons".into());
        }
        let field = field_param(p, "field")?
            .map(|n| l.dataset.field_index(n).ok_or_else(|| ErrorCode::FieldNotFound.message(format!("no field named '{n}'"))))
            .transpose()?
            .map(|i| (i, f(p, "rate").unwrap_or(1.0).max(0.0)));
        Ok(Self {
            opened: s.opened,
            map: s.map().instance_id(),
            out_name: out_name(p, format!("{}_simulated", l.name))?,
            field,
            count: f(p, "count").unwrap_or(100.0),
            seed: f(p, "seed").map_or(42, |v| v.max(0.0) as u64),
            project_crs: s.project.coordinate_system,
            _retained: s.undo_memory.readers().retain(l.dataset.features.pieces().collect()),
            layer: l.clone(),
        })
    }

    fn system(&self) -> (Crs, Option<Crs>) {
        (self.layer.dataset.coord_crs(), self.layer.dataset.crs)
    }

    /// Whether points made from this are still the ones asked for: the same project, map and layer,
    /// with the same name, rows, fields, selection, query and systems. The parameters aren't
    /// compared, as an answer only lands on the request it was made for; nor are the datum grids, as
    /// points already made keep their places when one comes, as a layer's do ([`simulate_here`]).
    fn same(&self, now: &Self, s: &Session) -> bool {
        let (a, b) = (&self.layer, &now.layer);
        #[cfg(not(target_arch = "wasm32"))]
        let (same_map, same_layer) = (
            super::gp::replayed_map_matches(s, self.map, now.map),
            super::gp::replayed_layer_matches(s, self.map, a.id, a.instance_id(), b.id, b.instance_id()),
        );
        #[cfg(target_arch = "wasm32")]
        let (same_map, same_layer) = {
            let _ = s;
            (self.map == now.map, false)
        };
        self.opened == now.opened
            && same_map
            && (same_layer || (a.id, a.instance_id()) == (b.id, b.instance_id()))
            && a.name == b.name
            && self.out_name == now.out_name
            // The same values are the same rows too: a script's copy and this map each convert an
            // update made in longitude/latitude to the layer's own system. Only rows that aren't
            // shared are compared, up to the first that differs: a small part of the time that
            // conversion took here.
            && a.dataset.features == b.dataset.features
            && a.dataset.fields == b.dataset.fields
            && a.definition_query == b.definition_query
            && a.selection == b.selection
            && self.system() == now.system()
            && made_in_by(self.project_crs, self.system()) == made_in_by(now.project_crs, now.system())
    }
}

/// The points [`simulate`] adds, with what it says of the polygons that got none or fewer.
#[derive(Clone)]
struct Simulated {
    points: Dataset,
    hold_note: Option<String>,
    query_notice: Option<crate::notice_text::NoticeText>,
    /// Polygons with a place that can't be given in longitude/latitude.
    unplaced: usize,
    /// Polygons [`network::random_points`] skips for an empty, zero-area or non-finite extent.
    unusable: usize,
    /// Rows that points were asked for in and that hold no polygon.
    no_polygon: usize,
    /// Polygons whose field asks for more than [`MOST_EACH`].
    over_limit: usize,
    /// Polygons whose random tries ran out, with the points made and tried for in them.
    tried_out: (usize, u64, u64),
}

#[derive(Clone)]
struct SimulateAhead {
    input: SimulateInput,
    done: Result<Simulated, String>,
    /// The systems a missing datum grid placed the polygons through, for the landing to say.
    converted: Vec<(String, String)>,
    /// The `(layer id, instance)` the points were added as on a script's copy, bound to the layer
    /// its replay adds so that later lines find it.
    #[cfg(not(target_arch = "wasm32"))]
    created_layer: Option<(u32, u64)>,
}

#[cfg(test)]
thread_local! {
    /// How often this thread made a Simulation's points, for a test that a run ahead takes them.
    pub(crate) static POINTS_MADE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl SimulateAhead {
    fn make(input: SimulateInput) -> Self {
        #[cfg(test)]
        POINTS_MADE.with(|made| made.set(made.get() + 1));
        let done = rustgis_data::raster::crs::on_worker(|| simulate_here(&input));
        Self {
            input,
            done,
            converted: rustgis_data::raster::crs::take_approximated(),
            #[cfg(not(target_arch = "wasm32"))]
            created_layer: None,
        }
    }
}

/// Makes the points off the session, with progress and Cancel.
fn simulate_here(input: &SimulateInput) -> Result<Simulated, String> {
    let l = &input.layer;
    let mut rows = if l.selection.is_empty() { (0..l.dataset.features.len()).collect() } else { l.selection.clone() };
    let mut query_error = None;
    match rustgis_data::rows::Query::compile(l.definition_query.as_deref(), &l.dataset) {
        Ok(query) if query.is_filtered() => {
            let env = rustgis_data::query::Env::default();
            let mut kept = Vec::new();
            for (i, r) in rows.into_iter().enumerate() {
                if i & 4095 == 0 {
                    rustgis_data::progress::check().map_err(|e| e.to_string())?;
                }
                // A row the layer doesn't have is kept, to be said among those without a polygon.
                if r >= l.dataset.features.len() || query.matches(&l.dataset, r, &env) {
                    kept.push(r);
                }
            }
            rows = kept;
        }
        other => query_error = other.err(),
    }
    let query_notice = query_error.and_then(|error| {
        use crate::notice_text::NoticeText;
        let detail = NoticeText::format("{layer}: {error}", [("layer", l.name.clone().into()), ("error", error.into())]);
        NoticeText::unreadable_queries(1, vec![detail])
    });
    // Placed in the polygons' own coordinates when their layer holds them in a projected system,
    // spread evenly there (#2032 C2e-5), as the analysis tools work in it
    // ([`rustgis_analysis::works_in`]); else in longitude/latitude, then held in the layer's
    // system, as the polygons are.
    let system = input.system();
    let own = rustgis_analysis::works_in(system.0);
    // Either conversion below may wait for a datum grid: both wait here, so that only a grid that
    // comes from elsewhere is a change between them.
    if !own {
        let _ = system.0.to(Crs::LonLat);
        let _ = Crs::LonLat.to(made_in_by(input.project_crs, system).0);
    }
    let grids = rustgis_data::raster::crs::grid_generation();
    // A polygon with a place that can't be given in longitude/latitude gets no points, and is
    // said, rather than the run refused.
    let polygons = if own { std::borrow::Cow::Borrowed(&l.dataset) } else { l.dataset.in_lonlat_leaving_out()?.0 };
    // Polygons left out for their place, and those `random_points` skips for an empty, zero-area or
    // non-finite extent, counted to be said; the scan looks at Cancel as it goes.
    let (mut unplaced, mut unusable) = (0usize, 0usize);
    for (i, &r) in rows.iter().enumerate() {
        if i & 1023 == 0 {
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
        }
        match polygons.features.row(r).filter(|f| f.has_geometry()) {
            Some(f) => {
                unusable +=
                    usize::from(f.kind() == Some(rustgis_data::GeometryType::Polygon) && !network::usable_polygon_extent(f.extent()))
            }
            None => unplaced += usize::from(l.dataset.features.has_geometry(r)),
        }
    }
    // Whether `random_points` makes points in row `r`: only in a polygon with an extent it can use.
    let takes_points = |r: usize| {
        polygons
            .features
            .row(r)
            .is_some_and(|f| f.kind() == Some(rustgis_data::GeometryType::Polygon) && network::usable_polygon_extent(f.extent()))
    };
    // Rows that points were asked for in and that hold no polygon, and polygons whose random tries
    // ran out, with the points made and tried for in them.
    let (mut no_polygon, mut over_limit, mut tried_out) = (0usize, 0usize, (0usize, 0u64, 0u64));
    let mut tally = |r: usize, wanted: usize, made: usize| {
        if made >= wanted {
            return;
        }
        match polygons.features.geometry(r).as_deref() {
            Some(Geometry::Polygon(_)) if takes_points(r) => {
                tried_out = (tried_out.0 + 1, tried_out.1 + made as u64, tried_out.2 + wanted as u64);
            }
            // A polygon with an extent that can't be used is counted above.
            Some(Geometry::Polygon(_)) => {}
            // A point or line, which a layer of polygons can hold.
            Some(_) => no_polygon += 1,
            // No geometry of its own: a polygon left out for its place is counted above.
            None => no_polygon += usize::from(!l.dataset.features.has_geometry(r)),
        }
    };
    let pts: Vec<(usize, Coord)> = match input.field {
        Some((fi, rate)) => {
            // A count per polygon from a field (e.g. population × rate).
            let asked = |r: usize| (l.dataset.value(r, fi).as_f64().unwrap_or(0.0) * rate).round();
            let mut out = Vec::new();
            rustgis_data::progress::begin(rows.len());
            for rows in rows.chunks(65_536) {
                let wanted: Vec<_> = rows.iter().map(|&r| (r, asked(r).clamp(0.0, MOST_EACH) as usize)).collect();
                let made = network::random_points_each(&polygons, &wanted, network::MAX_POINTS - out.len(), input.seed)
                    .map_err(String::from)?
                    .ok_or("that would make more than a million points; lower the rate")?;
                for ((r, n), made) in wanted.into_iter().zip(made) {
                    // Held to the limit only where points are made: a row left without any is said as that.
                    over_limit += usize::from(asked(r) > MOST_EACH && !made.is_empty());
                    tally(r, n, made.len());
                    out.extend(made);
                }
            }
            out
        }
        None => {
            let per = input.count.clamp(1.0, MOST_EACH) as usize;
            if rows.len().saturating_mul(per) > 1_000_000 {
                return Err("that would make more than a million points; lower the count".into());
            }
            let out = network::random_points(&polygons, &rows, per, input.seed);
            // The points come polygon by polygon, in the order of `rows`, which names each row once
            // (all of them, or a selection as `Layer::normalize_selection` leaves it). A cancel stops
            // `random_points` with the points made so far, so the count looks at Cancel before its
            // first row and as it goes.
            let mut left = out.iter().peekable();
            for (i, &r) in rows.iter().enumerate() {
                if i & 1023 == 0 {
                    rustgis_data::progress::check().map_err(|e| e.to_string())?;
                }
                let made = std::iter::from_fn(|| left.next_if(|pt| pt.0 == r)).take(per).count();
                tally(r, per, made);
            }
            out
        }
    };
    let mut ds = Dataset::new(input.out_name.clone(), GeometryType::Point, vec![Field::new("polygon", FieldType::Integer)]);
    for (i, (r, c)) in pts.into_iter().enumerate() {
        if i & 4095 == 0 {
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
        }
        ds.push(Some(Geometry::Point(c)), vec![Attr::Int(r as i64)]);
    }
    // A cancel stops the sampling with the points made so far: none of them is added.
    rustgis_data::progress::check().map_err(|e| e.to_string())?;
    let hold_note = if own {
        (ds.held_in, ds.crs) = system;
        None
    } else {
        // Polygons in longitude/latitude or Web Mercator took no grid on their way: only the points do.
        let took_none = matches!(system.0, Crs::LonLat | Crs::WebMercator);
        let grids = if took_none { rustgis_data::raster::crs::grid_generation() } else { grids };
        let note = hold_as_in(input.project_crs, &mut ds, system)?;
        // Some places went without the grid and others with it: the points could lie beside their polygons.
        if grids != rustgis_data::raster::crs::grid_generation() {
            return Err("a datum grid arrived while the points were simulated: ask again".into());
        }
        note
    };
    Ok(Simulated { points: ds, hold_note, query_notice, unplaced, unusable, no_polygon, over_limit, tried_out })
}

/// Prepares the points on a thread of its own on the desktop, with progress and Cancel. A request
/// that can't run fails here, before the thread starts.
fn simulate_ahead(s: &Session, p: &Value) -> Result<Option<super::reads::ReadWork>, String> {
    let input = SimulateInput::resolve(s, p)?;
    Ok(Some(super::reads::ahead("Simulation", "analysis.simulate".into(), move || {
        // A thread of its own: nothing it converted before is this run's.
        let _ = rustgis_data::raster::crs::take_approximated();
        SimulateAhead::make(input)
    })))
}

/// Generate points in resident polygons kept by the selection and definition query: of a layer
/// read in place, those read for the view, which is said (#4940) unless a selection names the
/// polygons, as it is of ones the layer holds. An unreadable saved query leaves those polygons
/// unfiltered and is reported once.
///
/// The pane, MCP, the Assistant, scripts, tasks and notebooks make the points on a background
/// thread ([`simulate_ahead`], [`ahead_on_copy`]) and add them here. Called any other way, it makes
/// them inline on the caller's thread: the command line and Python have no window, the browser no
/// thread, and a plugin runs its commands in order, where the next may depend on this one.
fn simulate(s: &mut Session, p: &Value) -> CmdResult {
    let input = SimulateInput::resolve(s, p)?;
    let id = input.layer.id;
    let ahead = super::reads::take::<SimulateAhead>(s, "analysis.simulate");
    #[cfg(not(target_arch = "wasm32"))]
    let ahead = match ahead {
        Some(ahead) => Some(ahead),
        None => super::gp::take_read::<SimulateAhead>(s, "analysis.simulate", p)?,
    };
    let ahead = match ahead {
        Some(ahead) if ahead.input.same(&input, s) => ahead,
        Some(_) => {
            return Err("another project or map was opened, or the project's coordinate system or the layer (its name, rows, fields, selection, query or coordinate system) changed, while the points were simulated: ask again".into());
        }
        None => SimulateAhead::make(input),
    };
    #[cfg(not(target_arch = "wasm32"))]
    let (created_layer, record) =
        (ahead.created_layer, matches!(s.tools_ahead, Some(super::gp::Ahead::Recording(_))).then(|| ahead.clone()));
    let SimulateAhead { input, done, converted, .. } = ahead;
    s.crs_converted_elsewhere.extend(converted);
    #[cfg(not(target_arch = "wasm32"))]
    if let (Some(failed), Err(_)) = (&record, &done) {
        super::gp::record_read(s, "analysis.simulate", p, failed.clone());
    }
    let made = done?;
    let ds = made.points;
    let source = input.layer.name.clone();
    if let Some(note) = made.hold_note {
        s.notify(note, false);
    }
    if let Some(notice) = made.query_notice {
        s.notify_loss(rustgis_data::loss::LossCode::AssumedNoQuery, notice);
    }
    // One notice for the rows left without points, whichever the reason. No row is counted twice:
    // an unplaced polygon has no geometry left to measure, and only a polygon has its extent
    // counted. The rows are called polygons unless one of them holds none.
    let Simulated { unplaced, unusable, no_polygon, over_limit, .. } = made;
    let dropped = unplaced + unusable + no_polygon;
    if dropped > 0 {
        use crate::notice_text::NoticeText;
        let reasons = [
            (unplaced, "a place that can't be given in longitude/latitude"),
            (unusable, "an empty, zero-area or non-finite extent"),
            (no_polygon, "no geometry, or a point or line rather than a polygon"),
        ];
        let found: Vec<_> = reasons.into_iter().filter(|(n, _)| *n > 0).collect();
        let why = match found.as_slice() {
            [(_, only)] => NoticeText::format("have {only}", [("only", NoticeText::term(only))]),
            several => {
                let each = NoticeText::list(several.iter().map(|(n, reason)| {
                    NoticeText::format("{n} with {reason}", [("n", n.to_string().into()), ("reason", NoticeText::term(reason))])
                }));
                NoticeText::format("can't be used ({each})", [("each", each)])
            }
        };
        let template = if no_polygon > 0 {
            "{name}: {dropped} feature(s) of {source} {why}, so no points are simulated in them"
        } else {
            "{name}: {dropped} polygon(s) of {source} {why}, so no points are simulated in them"
        };
        s.notify_loss(
            rustgis_data::loss::LossCode::DroppedFeature,
            NoticeText::format(
                template,
                [
                    ("name", ds.name.clone().into()),
                    ("dropped", dropped.to_string().into()),
                    ("source", source.clone().into()),
                    ("why", why),
                ],
            ),
        );
    }
    // The polygons looked at are the part of a layer read in place that was read for the view, worded
    // as Exploratory Analysis words it; nothing for a selection.
    if input.layer.selection.is_empty() {
        super::select::say_streamed_checked(s, id, checked_rows(&input.layer));
    }
    // A capped `count` is a parameter held to its range, not a loss (#4849).
    let asked = input.count;
    if input.field.is_none() && asked > MOST_EACH {
        s.notify_text(
            crate::notice_text::NoticeText::format(
                "Simulation: count {asked} is above the most points a polygon takes ({max}): using {max}",
                [("asked", asked.to_string().into()), ("max", MOST_EACH.to_string().into())],
            ),
            false,
        );
    }
    // One `DroppedOverLimit` notice per run, carrying both causes when a field exceeds the cap and
    // random tries also run out.
    let (short, placed, wanted) = made.tried_out;
    match (over_limit > 0, short > 0) {
        (true, true) => {
            s.notify_loss(
                rustgis_data::loss::LossCode::DroppedOverLimit,
                crate::notice_text::NoticeText::format(
                    "{name}: {over} polygon(s) of {source} have a count from the field above the most points a polygon takes ({max}) (each gets at most {max}), and the random tries ran out for {short} polygon(s), with {made} of {wanted} points made: polygons that fill little of their extent use them up fastest",
                    [
                        ("name", ds.name.clone().into()),
                        ("over", over_limit.to_string().into()),
                        ("source", source.into()),
                        ("max", MOST_EACH.to_string().into()),
                        ("short", short.to_string().into()),
                        ("made", placed.to_string().into()),
                        ("wanted", wanted.to_string().into()),
                    ],
                ),
            );
        }
        (true, false) => {
            s.notify_loss(
                rustgis_data::loss::LossCode::DroppedOverLimit,
                crate::notice_text::NoticeText::format(
                    "{name}: {n} polygon(s) of {source} have a count from the field above the most points a polygon takes ({max}): each gets at most {max}",
                    [
                        ("name", ds.name.clone().into()),
                        ("n", over_limit.to_string().into()),
                        ("source", source.into()),
                        ("max", MOST_EACH.to_string().into()),
                    ],
                ),
            );
        }
        (false, true) => {
            s.notify_loss(
                rustgis_data::loss::LossCode::DroppedOverLimit,
                crate::notice_text::NoticeText::format(
                    "{name}: the random tries ran out for {n} polygon(s) of {source}, with {made} of {wanted} points made: polygons that fill little of their extent use them up fastest",
                    [
                        ("name", ds.name.clone().into()),
                        ("n", short.to_string().into()),
                        ("source", source.into()),
                        ("made", placed.to_string().into()),
                        ("wanted", wanted.to_string().into()),
                    ],
                ),
            );
        }
        (false, false) => {}
    }
    let n = ds.features.len();
    let nid = super::layer::add_dataset(s, ds);
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(instance) = s.map().layer(nid).map(rustgis_map::Layer::instance_id) {
        if let Some((worker, worker_instance)) = created_layer {
            super::gp::bind_replayed_layer(s, input.map, worker, worker_instance, nid, instance);
        }
        if let Some(record) = record {
            let made = SimulateAhead { created_layer: Some((nid, instance)), ..record };
            super::gp::record_read_with_layers(s, "analysis.simulate", p, made, vec![(input.map, nid, instance)]);
        }
    }
    Ok(json!({"layer": nid, "points": n}))
}

/// Holds `ds`, a layer made in longitude/latitude from another, as that layer is
/// ([`Dataset::hold_as`]; `system` is its [`Dataset::coord_crs`] and [`Dataset::crs`]), or in the
/// `project`'s system ([`made_in_by`]): what to say when it can't be, as it stays in
/// longitude/latitude then, as it was made. A cancel stops the work, which adds nothing.
pub(crate) fn hold_as_in(
    project: Option<rustgis_data::raster::Crs>,
    ds: &mut Dataset,
    system: (rustgis_data::raster::Crs, Option<rustgis_data::raster::Crs>),
) -> Result<Option<String>, String> {
    let (held, crs) = made_in_by(project, system);
    match ds.hold_as(held, crs) {
        Err(e) if matches!(rustgis_data::DataError::of_conversion(e.clone()), rustgis_data::DataError::Cancelled) => Err(e),
        Err(e) => {
            // Its refusal starts with the layer's name, named once here.
            let why = e.strip_prefix(&format!("{}: ", ds.name)).unwrap_or(&e);
            let whose = if held == system.0 { String::new() } else { "the project's ".to_string() };
            Ok(Some(format!("{}: kept in longitude/latitude, as it was made, not in {whose}{}: {why}", ds.name, held.label())))
        }
        Ok(()) => Ok(None),
    }
}

/// The system a layer made in longitude/latitude from another, held in `system` (its
/// [`Dataset::coord_crs`] and [`Dataset::crs`]), is held in: the other's, unless that is one tools
/// don't work in ([`rustgis_analysis::works_in`]: longitude/latitude, Web Mercator, a geographic
/// one) and the project has a system of its own (#2032 C3a), which it then takes, as a tool's
/// output does. A geocentric project system holds no map coordinates, so it is passed over.
pub(crate) fn made_in_by(
    project: Option<rustgis_data::raster::Crs>,
    system: (rustgis_data::raster::Crs, Option<rustgis_data::raster::Crs>),
) -> (rustgis_data::raster::Crs, Option<rustgis_data::raster::Crs>) {
    use rustgis_data::raster::Crs;
    match project.filter(|c| *c != Crs::LonLat && !c.is_geocentric()) {
        Some(p) if !rustgis_analysis::works_in(system.0) => (p, Some(p)),
        _ => system,
    }
}

/// Numeric fields requested by name, or all numeric fields when omitted; invalid names fail.
pub(super) fn numeric_fields(ds: &Dataset, p: &Value) -> Result<Vec<usize>, String> {
    match p.get("fields").and_then(Value::as_array) {
        Some(a) => a
            .iter()
            .map(|v| {
                let n = v.as_str().ok_or("fields are names")?;
                ds.field_index(n)
                    .filter(|i| ds.fields.get(*i).is_some_and(|f| f.ty.is_numeric()))
                    .ok_or_else(|| format!("no numeric field '{n}'"))
            })
            .collect(),
        None => Ok(ds.fields.iter().enumerate().filter(|(_, f)| f.ty.is_numeric()).map(|(i, _)| i).collect()),
    }
}

/// Histograms and correlations over the rows the layer's definition query keeps (#4518), read
/// through `Layer::query_rows` as the map reads them. On a layer that holds all its rows this
/// matches `table.statistics`; on a windowed layer a query on `@row_number` counts from the
/// window's source offset here, as on the map, while `table.statistics` counts resident rows.
fn explore_rows(l: &rustgis_map::Layer, p: &Value) -> Result<RowsRead, String> {
    use rustgis_data::progress;
    let cancelled = |e: rustgis_data::DataError| e.to_string();
    let mut notices = Vec::new();
    let ds = &l.dataset;
    let fields = numeric_fields(ds, p)?;
    if fields.is_empty() {
        return Err("the layer has no numeric fields".into());
    }
    let bins = p.get("bins").and_then(Value::as_u64).unwrap_or(10).clamp(2, 100) as usize;
    let total_rows = ds.features.len();
    let (has_query, query_error) = match rustgis_data::rows::Query::compile(l.definition_query.as_deref(), ds) {
        Ok(query) => (query.is_filtered(), None),
        Err(error) => (false, Some(error)),
    };
    // Usually found already: the map keeps the rows it drew the layer by, which this copy of it
    // shares. When it has to be worked out here, Cancel is looked at only once that is done.
    let kept = if has_query { l.query_rows(ds) } else { None };
    progress::check().map_err(cancelled)?;
    let mut hidden = 0usize;
    let mut cols: Vec<Vec<Option<f64>>> = fields.iter().map(|_| Vec::new()).collect();
    let mut skipped = vec![0usize; fields.len()];
    progress::begin(total_rows);
    for r in 0..total_rows {
        if r % 1024 == 0 {
            progress::step((total_rows - r).min(1024)).map_err(cancelled)?;
        }
        if !kept.as_deref().is_none_or(|k| k.get(r).copied().unwrap_or(false)) {
            hidden += 1;
            continue;
        }
        for ((fi, col), skipped) in fields.iter().zip(&mut cols).zip(&mut skipped) {
            let v = ds.value(r, *fi);
            let x = v.as_f64().filter(|v| v.is_finite());
            if left_out(v) {
                *skipped += 1;
            }
            col.push(x);
        }
    }
    let kept_rows = total_rows.saturating_sub(hidden);
    let field_names: Vec<String> = fields.iter().filter_map(|fi| ds.fields.get(*fi).map(|f| f.name.clone())).collect();
    let hist: Vec<Value> = fields
        .iter()
        .zip(&cols)
        .map(|(fi, c)| {
            progress::check().map_err(cancelled)?;
            let v: Vec<f64> = c.iter().flatten().copied().collect();
            let (lo, hi) = v.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), x| (a.min(*x), b.max(*x)));
            let mut counts = vec![0usize; bins];
            for x in &v {
                let i = if hi > lo { (((x - lo) / (hi - lo)) * bins as f64) as usize } else { 0 };
                if let Some(c) = counts.get_mut(i.min(bins - 1)) {
                    *c += 1;
                }
            }
            Ok(json!({"field": ds.fields.get(*fi).map(|f| f.name.clone()), "min": lo, "max": hi, "counts": counts}))
        })
        .collect::<Result<_, String>>()?;
    let corr = |a: &[Option<f64>], b: &[Option<f64>]| -> Option<f64> {
        let pairs: Vec<(f64, f64)> = a.iter().zip(b).filter_map(|(x, y)| Some(((*x)?, (*y)?))).collect();
        let n = pairs.len() as f64;
        if n < 3.0 {
            return None;
        }
        let (mx, my) = (pairs.iter().map(|p| p.0).sum::<f64>() / n, pairs.iter().map(|p| p.1).sum::<f64>() / n);
        let (sxy, sxx, syy) =
            pairs.iter().fold((0.0, 0.0, 0.0), |(a, b, c), (x, y)| (a + (x - mx) * (y - my), b + (x - mx).powi(2), c + (y - my).powi(2)));
        (sxx > 0.0 && syy > 0.0).then(|| sxy / (sxx * syy).sqrt())
    };
    // Cancel is looked at between two fields: one pair is a single pass over the rows.
    progress::begin(cols.len().saturating_mul(cols.len()));
    let pair = |a: &[Option<f64>], b: &[Option<f64>]| -> Result<Option<f64>, String> {
        progress::step(1).map_err(cancelled)?;
        Ok(corr(a, b))
    };
    let matrix: Vec<Vec<Option<f64>>> = cols.iter().map(|a| cols.iter().map(|b| pair(a, b)).collect()).collect::<Result<_, _>>()?;
    let layer_name = l.name.clone();
    // A field asked for twice is counted once.
    let counted = fields.iter().zip(field_names.iter().zip(&skipped)).enumerate();
    let affected: Vec<(&String, usize)> = counted
        .filter(|(i, (f, (_, n)))| **n > 0 && !fields.iter().take(*i).any(|earlier| earlier == *f))
        .map(|(_, (_, (name, n)))| (name, *n))
        .collect();
    if !affected.is_empty() {
        use crate::notice_text::NoticeText;
        let count = affected.iter().map(|(_, n)| n).sum::<usize>().to_string();
        let names = NoticeText::list_capped(affected.iter().map(|(name, _)| format!("'{name}'").into()).collect());
        notices.push((
            Some(rustgis_data::loss::LossCode::DroppedValue),
            NoticeText::format(
                "{layer}: {count} value(s) in {fields} that aren't finite numbers (NaN, infinity or other text) left out of the exploration",
                [("layer", layer_name.clone().into()), ("count", count.into()), ("fields", names)],
            ),
        ));
    }
    if let Some(error) = query_error {
        use crate::notice_text::NoticeText;
        let detail = NoticeText::format("{layer}: {error}", [("layer", layer_name.clone().into()), ("error", error.into())]);
        if let Some(notice) = NoticeText::unreadable_queries(1, vec![detail]) {
            notices.push((Some(rustgis_data::loss::LossCode::AssumedNoQuery), notice));
        }
    }
    if hidden > 0 {
        use crate::notice_text::NoticeText;
        let (template, fields_arg) = if field_names.len() <= 3 {
            (
                "{layer}: the exploration of {fields} leaves out the {count} feature(s) its definition query hides",
                field_names.iter().map(|name| format!("'{name}'")).collect::<Vec<_>>().join(", "),
            )
        } else {
            (
                "{layer}: the exploration of {fields} fields leaves out the {count} feature(s) its definition query hides",
                field_names.len().to_string(),
            )
        };
        notices.push((
            None,
            NoticeText::format(
                template,
                [("layer", layer_name.into()), ("fields", fields_arg.into()), ("count", hidden.to_string().into())],
            ),
        ));
    }
    let answer = json!({
        "histograms": hist,
        "fields": field_names,
        "correlation": matrix,
        "rows": kept_rows,
        "definitionQuery": has_query,
        "hiddenByQuery": hidden,
    });
    let checked = if has_query { super::select::Checked::FilteredAnalysis } else { super::select::Checked::Analysis };
    Ok(RowsRead { answer, notices, checked })
}

/// Converts text on the caller's thread for scripts and browser downloads. A streamed layer
/// needs a file path so its full source can be read off the desktop frame, rather than returning
/// only its loaded view. File conversions use the shared export lifecycle.
fn convert(s: &mut Session, p: &Value) -> CmdResult {
    use std::borrow::Cow;

    if ps(p, "path").is_some() {
        return super::exports::write_here(s, p, "data.convert");
    }
    let id = s.layer_id(p)?;
    let layer = s.map().layer(id).ok_or("no such layer")?;
    if layer.is_streamed() {
        return Err("a streamed layer needs a path to convert its whole source; text conversion would contain only the loaded view".into());
    }
    let construction_notes = s.constructions.export_notes(s.map().instance_id(), layer)?;
    let mut ds = Cow::Borrowed(feature_ds(s, p)?);
    let report = rustgis_data::export::filter_dataset(&mut ds, layer.definition_query.as_deref()).map_err(|e| e.to_string())?;
    let (text, notes) = converted(&ds, p, None)?;
    let text = String::from_utf8(text).map_err(|e| e.to_string())?;
    let null_numbers = rustgis_data::export::numbers_written_as_null(&ds.features, &ds.fields, conversion_format(p)?);
    let target = ds.name.clone();
    let query_note = super::share::query_export_note(&target, &layer.name, &report);
    drop(ds);
    for note in notes.into_iter().chain(construction_notes) {
        s.say(note);
    }
    super::share::notify_null_numbers(s, &target, null_numbers);
    super::share::notify_query_note(s, query_note);
    Ok(json!({"text": text}))
}

/// Captures a conversion's layer and parameters without reading its source on the UI thread.
/// GeoJSON and CSV use the chunk writer; KML, GPX and WKT read whole within the existing memory
/// limits, then check Cancel between features (one geometry's serialization is indivisible).
pub(crate) fn convert_work(s: &Session, p: &Value) -> Result<super::exports::Work, String> {
    use std::borrow::Cow;

    feature_ds(s, p)?;
    let id = s.layer_id(p)?;
    let layer = s.map().layer(id).ok_or("no such layer")?.clone();
    let path = ps(p, "path").ok_or("path is required")?.to_string();
    conversion_format(p)?;
    // Refused before the work starts: a chunked conversion never reaches `converted`.
    let _name_field = field_param(p, "nameField")?;
    let params = p.clone();
    let (constructions, map) = (s.constructions.clone(), s.map().instance_id());
    let download = s.download_room()?;
    Ok(Box::new(move || {
        let construction_notes = constructions.export_notes(map, &layer)?;
        let format = conversion_format(&params)?;
        // A download is made whole, in memory.
        let chunks =
            if download.is_none() && layer.is_streamed() && matches!(format, "geojson" | "csv") { layer.chunk_export()? } else { None };
        let mut held = None;
        let query = layer.definition_query.as_deref();
        let (mut notes, null_numbers, query_report) = if let Some((source, ds)) = chunks {
            let result = rustgis_data::export::write_source_as_filtered(
                source.as_ref(),
                &ds,
                std::path::Path::new(&path),
                rustgis_data::raster::Crs::LonLat,
                format,
                query,
            )
            .map_err(|e| e.to_string())?;
            let mut notes: rustgis_data::loss::Notes = rustgis_data::export_notes_holding(
                [(&ds, layer.extent())],
                &path,
                rustgis_data::raster::Crs::LonLat,
                rustgis_data::ZmHeld::of(format),
            );
            if format == "csv" {
                notes.extend(result.csv.notes(&ds.fields, &path));
                notes.extend(result.csv.coordinates_note(&ds.fields, &path));
                notes.extend(result.text.notes(&ds.fields, &path));
            }
            notes.extend(result.format_notes);
            if result.skipped > 0 {
                notes.push(super::whole::unread_note(&path, result.skipped));
            }
            notes.extend(rustgis_data::io::unplaced_export_note(&path, &ds.name, result.unplaced, rustgis_data::raster::Crs::LonLat));
            notes.extend(
                rustgis_data::source::unread_dates_note(&ds.fields, &result.unread_dates)
                    .map(|n| n.map_text(|n| format!("{path}: {}: {n} (empty in the export)", ds.name))),
            );
            notes.extend(
                rustgis_data::source::rounded_dates_note(&ds.fields, &result.rounded_dates)
                    .map(|n| n.map_text(|n| format!("{path}: {}: {n} when read for the export", ds.name))),
            );
            notes.extend(
                rustgis_data::source::null_text_note(&ds.fields, &result.null_text)
                    .map(|n| n.map_text(|n| format!("{path}: {}: {n} (empty in the export)", ds.name))),
            );
            notes.extend(
                result.read_notes.iter().map(|n| n.clone().map_text(|t| format!("{path}: {}: {t} when read for the export", ds.name))),
            );
            notes.extend(
                rustgis_data::source::not_utf8_note(&ds.fields, &result.not_utf8, result.not_utf8_in)
                    .map(|n| n.prefixed(&format!("{path}: {}", ds.name))),
            );
            (notes, result.null_numbers, result.query)
        } else {
            let (mut ds, unreadable) = if layer.is_streamed() {
                let (ds, unreadable) = match download {
                    Some(room) => super::exports::read_for_download(&layer, room)?,
                    None => layer.load_all_counted()?,
                };
                (Cow::Owned(ds), unreadable)
            } else {
                (Cow::Borrowed(&layer.dataset), rustgis_map::Unreadable::default())
            };
            let report = rustgis_data::export::filter_dataset(&mut ds, query).map_err(|e| e.to_string())?;
            rustgis_data::progress::begin(ds.features.len());
            let (text, notes) = converted(&ds, &params, download)?;
            let mut notes: rustgis_data::loss::Notes = notes;
            super::share::coalesce_read_zm(&mut notes, &path, &ds, &unreadable);
            held = super::exports::place(download.is_some(), &path, text)?;
            if unreadable.rows > 0 {
                notes.push(super::whole::unread_note(&path, unreadable.rows));
            }
            notes.extend(super::share::read_notes(&path, &ds.name, &unreadable));
            (notes, rustgis_data::export::numbers_written_as_null(&ds.features, &ds.fields, format), report)
        };
        let bytes = match &held {
            Some(bytes) => bytes.len() as u64,
            None => std::fs::metadata(&path).map_err(|e| format!("{path}: {e}"))?.len(),
        };
        notes.extend(construction_notes);
        notes.push(format!("Exported {path}"));
        let target = path.clone();
        let query_note = super::share::query_export_note(&target, &layer.name, &query_report);
        let refused_notes = super::share::null_numbers_note(&target, null_numbers)
            .iter()
            .map(|text| rustgis_data::loss::Note::loss(rustgis_data::loss::LossCode::DroppedValue, text.english()))
            .chain(query_note.iter().map(super::share::QueryExportNote::note))
            .collect();
        let then = (null_numbers > 0 || query_note.is_some()).then(|| {
            Box::new(move |s: &mut Session, _: &mut Value| {
                super::share::notify_null_numbers(s, &target, null_numbers);
                super::share::notify_written_query(s, query_note);
                Ok(())
            }) as super::exports::Then
        });
        Ok(super::exports::Wrote {
            answer: json!({"path": path, "bytes": bytes}),
            notes,
            diagnostics: Vec::new(),
            refused_notes,
            written_path: Some(path),
            download: held,
            then,
            #[cfg(not(target_arch = "wasm32"))]
            owner: None,
            #[cfg(not(target_arch = "wasm32"))]
            crs_used: Vec::new(),
            #[cfg(not(target_arch = "wasm32"))]
            crs_converted: Vec::new(),
        })
    }))
}

/// Validates the existing case-sensitive format parameter before starting background work.
fn conversion_format(p: &Value) -> Result<&str, String> {
    match ps(p, "format").ok_or("format is required")? {
        f @ ("geojson" | "csv" | "kml" | "gpx" | "wkt") => Ok(f),
        f => Err(format!("unknown format '{f}'")),
    }
}

/// Serializes a complete dataset and collects its loss notices for delivery after success. For a
/// `download`, the text is stopped as soon as it passes that room.
fn converted(ds: &Dataset, p: &Value, download: Option<super::exports::Room>) -> Result<(Vec<u8>, rustgis_data::loss::Notes), String> {
    let name_field = field_param(p, "nameField")?
        .and_then(|n| ds.field_index(n))
        .or_else(|| ds.fields.iter().position(|f| f.name.eq_ignore_ascii_case("name")));
    let format = conversion_format(p)?;
    // Every format here is longitude/latitude, whatever system the layer holds its coordinates
    // in: each feature is converted as it is written, with no converted copy of the layer. One
    // with a place that can't be given there is written without its geometry, and said.
    // (A system that can't be converted at all is refused in its own words, not as the file's.)
    ds.lonlat_conversion()?;
    let encode = |limit: &rustgis_data::capped::Limit| rustgis_data::io::text_bytes_in_lonlat_within(ds, format, name_field, limit);
    let made = match download {
        Some(room) => room.encode(ps(p, "path").unwrap_or(&ds.name), encode)?,
        None => encode(&rustgis_data::capped::Limit::none()).map_err(|e| e.to_string())?,
    };
    let target = ps(p, "path").unwrap_or(&ds.name);
    let lonlat = ds.lonlat_extent_checked().map_err(|e| e.to_string())?;
    let mut notes =
        rustgis_data::export_notes_holding([(ds, lonlat)], target, rustgis_data::raster::Crs::LonLat, rustgis_data::ZmHeld::of(format));
    notes.extend(rustgis_data::unplaced_note(target, &ds.name, made.unplaced));
    // CSV holds a point a row, GPX a name for each feature and no areas; reading text back, CSV reads blanks as null and KML and GPX trim it.
    notes.extend(rustgis_data::io::export_losses_notes_in_lonlat(ds, format, name_field, target).map_err(|e| e.to_string())?);
    // KML and GPX hold features with geometry only: counted in what is written, so a feature
    // whose geometry is left out above is counted as left out too.
    if let ext @ ("kml" | "gpx") = format {
        let without = if ext == "gpx" { made.gpx_left_out } else { made.without_geometry };
        notes.extend(rustgis_data::io::left_out_note(target, ext, without));
    }
    Ok((made.bytes, notes))
}

/// Binds the extent layer, or all full-extent layers, without computing a view or loading pixels.
fn environment_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    let s = input;
    match ps(p, "extent") {
        Some("full") => Ok(super::Inputs::layers(s.map().layers.iter().map(|l| (s.map(), l)))),
        Some(n) if n != "view" => super::Inputs::named(s.map(), [n]),
        _ => Ok(super::Inputs::layers(std::iter::empty())),
    }
}
/// Only resampling consumes a required target raster; all other functions return no target.
fn resample_target_name(p: &Value) -> Result<Option<&str>, String> {
    if ps(p, "function") == Some("resample") {
        Ok(Some(ps(p, "target").ok_or("target (a raster to match) is required")?))
    } else {
        Ok(None)
    }
}
/// Binds the actual primary raster, conditional resampling template, and any raster layers quoted
/// in a `bandMath` expression (using raster-only lookup, matching `band_math_plan`).
fn function_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    let map = input.map();
    let map_id = map.instance_id();
    let primary = super::imagery::raster_name(map, p)?;
    let mut out = super::Inputs::named(map, [primary])?;
    let push_layer = |out: &mut super::Inputs, id: u32| {
        let key = (map_id, id);
        if !out.layers.contains(&key) {
            out.layers.push(key);
        }
    };
    let push_future = |out: &mut super::Inputs, name: &str| {
        if !out.future_layers.iter().any(|n| n.eq_ignore_ascii_case(name)) {
            out.future_layers.push(name.to_string());
        }
    };
    if let Some(target) = resample_target_name(p)? {
        match map.layer_by_name(target) {
            Some(l) => push_layer(&mut out, l.id),
            None => push_future(&mut out, target),
        }
    }
    if ps(p, "function") == Some("bandMath")
        && let Some(expr) = ps(p, "expression")
        && let Ok(refs) = rasterops::band_math_refs(expr)
    {
        for r in refs {
            if r.layer.eq_ignore_ascii_case(primary) {
                continue;
            }
            match unique_quoted_raster(map, &r.layer)? {
                Some(l) => push_layer(&mut out, l.id),
                None => push_future(&mut out, &r.layer),
            }
        }
    }
    Ok(out)
}
/// Collects the primary raster and every layer each step reads by `input`, resample `target` or
/// `bandMath` quoted reference (excluding earlier step `id`s) in step order, preserving resolved
/// layer identities for numeric selectors.
fn chain_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    let map = input.map();
    let map_id = map.instance_id();
    let mut out = super::Inputs::layers(std::iter::empty());
    let push_layer = |out: &mut super::Inputs, id: u32| {
        let key = (map_id, id);
        if !out.layers.contains(&key) {
            out.layers.push(key);
        }
    };
    let push_named = |out: &mut super::Inputs, name: &str| match map.layer_by_name(name) {
        Some(l) => push_layer(out, l.id),
        None => {
            if !out.future_layers.iter().any(|n| n.eq_ignore_ascii_case(name)) {
                out.future_layers.push(name.to_string());
            }
        }
    };
    let primary = super::imagery::raster_name(map, p)?;
    push_named(&mut out, primary);
    let primary_held_name = map
        .layer_by_name(primary)
        .and_then(|l| l.raster.as_ref())
        .and_then(|rl| rl.preview_ok("finding the name of the source raster"))
        .map(|r| r.name.as_str());
    let steps = p.get("steps").and_then(Value::as_array).ok_or("steps is required")?;
    if steps.is_empty() || steps.len() > 20 {
        return Err("give 1 to 20 steps".into());
    }
    let legacy_chain = is_legacy_chain(steps);
    let mut declared_ids: Vec<(usize, &str)> = Vec::new();
    for (i, step) in steps.iter().enumerate() {
        if let Some(id) = ps(step, "id").filter(|id| !id.trim().is_empty()) {
            declared_ids.push((i, id));
        }
    }
    for (i, step) in steps.iter().enumerate() {
        let f = step.get("function").and_then(Value::as_str).unwrap_or("?");
        match step.get("input") {
            None | Some(Value::Null) => {}
            Some(Value::String(name)) => {
                if let Some((decl_idx, _)) = declared_ids.iter().find(|(_, id)| id.eq_ignore_ascii_case(name)) {
                    if *decl_idx >= i {
                        return Err(format!(
                            "step {} ({f}): input '{name}' cannot reference step {}'s id before it runs",
                            i + 1,
                            decl_idx + 1
                        ));
                    }
                } else {
                    match super::given_layer(map, step, "input") {
                        Some(Ok(l)) => {
                            check_unique_step_input_name(map, name, l, i + 1, f)?;
                            push_layer(&mut out, l.id);
                        }
                        _ => push_named(&mut out, name),
                    }
                }
            }
            Some(Value::Number(_)) => {
                let layer = super::given_layer(map, step, "input")
                    .transpose()
                    .map_err(|e| ErrorCode::with_context(&e, format!("step {} ({f})", i + 1)))?
                    .ok_or_else(|| format!("step {} ({f}): input is a layer's name or id", i + 1))?;
                push_layer(&mut out, layer.id);
            }
            Some(_) => return Err(format!("step {} ({f}): input is a layer's name or id", i + 1)),
        }
        if let Some(target) = resample_target_name(step)? {
            push_named(&mut out, target);
        }
        if ps(step, "function") == Some("bandMath")
            && let Some(expr) = ps(step, "expression")
            && let Ok(refs) = rasterops::band_math_refs(expr)
        {
            for r in refs {
                if let Some((decl_idx, _)) = declared_ids.iter().find(|(_, id)| id.eq_ignore_ascii_case(&r.layer)) {
                    if *decl_idx >= i {
                        return Err(format!(
                            "step {} ({f}): '{}' cannot reference step {}'s id before it runs",
                            i + 1,
                            r.layer,
                            decl_idx + 1
                        ));
                    }
                    continue;
                }
                if legacy_chain
                    && (r.layer.eq_ignore_ascii_case(primary) || primary_held_name.is_some_and(|n| r.layer.eq_ignore_ascii_case(n)))
                {
                    continue;
                }
                match unique_quoted_raster(map, &r.layer).map_err(|e| ErrorCode::with_context(&e, format!("step {} ({f})", i + 1)))? {
                    Some(l) => push_layer(&mut out, l.id),
                    None => {
                        if !out.future_layers.iter().any(|n| n.eq_ignore_ascii_case(&r.layer)) {
                            out.future_layers.push(r.layer);
                        }
                    }
                }
            }
        }
    }
    Ok(out)
}
/// Parses the literal raster selector used by each suitability criterion.
fn criterion_layer<'a>(map: &'a rustgis_map::Map, p: &'a Value) -> Result<&'a str, String> {
    super::given_layer_name(map, p, "layer")?.ok_or_else(|| "each criterion names a raster layer".into())
}
/// Binds the same ordered criterion raster names used by the suitability executor.
fn suitability_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    let s = input;
    let names = p
        .get("criteria")
        .and_then(Value::as_array)
        .ok_or("criteria is required")?
        .iter()
        .map(|c| criterion_layer(s.map(), c))
        .collect::<Result<Vec<_>, _>>()?;
    super::Inputs::named(s.map(), names)
}

#[cfg(test)]
mod tests {
    use super::{ChainMemStep, Crs, GridMeta, chain_peak_samples, metres_apart, mode_scratch_samples_for_workers};
    use rustgis_data::raster::GeoTransform;

    #[test]
    fn simulate_field_parameter_type_is_checked() {
        use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as Attr};
        use rustgis_geom::Coord;
        use serde_json::{Value, json};

        let mut s = crate::Session::new(crate::Project::default());
        let mut areas = Dataset::new("Areas", GeometryType::Polygon, vec![Field::new("n", FieldType::Integer)]);
        areas.push(
            Some(Geometry::Polygon(vec![vec![vec![
                Coord::new(0.0, 0.0),
                Coord::new(1.0, 0.0),
                Coord::new(1.0, 1.0),
                Coord::new(0.0, 1.0),
                Coord::new(0.0, 0.0),
            ]]])),
            vec![Attr::Int(2)],
        );
        crate::cmd::layer::add_dataset(&mut s, areas);
        for bad in [json!(5), json!(true)] {
            assert_eq!(
                s.run("analysis.simulate", &json!({"layer": "Areas", "field": bad})).unwrap_err(),
                format!("[error.invalid-parameter] field must be text, not {bad}")
            );
        }
        assert!(s.run("analysis.simulate", &json!({"layer": "Areas", "field": Value::Null, "count": 1})).is_ok());
    }

    #[test]
    fn convert_name_field_parameter_type_is_checked() {
        use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as Attr};
        use rustgis_geom::Coord;
        use serde_json::{Value, json};

        let mut ds = Dataset::new("Places", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        ds.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Attr::Text("A".into())]);
        for bad in [json!(5), json!(true)] {
            assert_eq!(
                super::converted(&ds, &json!({"format": "geojson", "nameField": bad}), None).unwrap_err(),
                format!("[error.invalid-parameter] nameField must be text, not {bad}")
            );
        }
        assert!(super::converted(&ds, &json!({"format": "geojson", "nameField": Value::Null}), None).is_ok());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn missing_analysis_fields_keep_the_code_and_project_unchanged() {
        use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as Attr};
        use rustgis_geom::Coord;
        use serde_json::json;
        let mut s = crate::Session::new(crate::Project::default());
        let mut points = Dataset::new("Sites", GeometryType::Point, vec![Field::new("n", FieldType::Double)]);
        for c in [Coord::new(0.0, 0.0), Coord::new(1.0, 0.0), Coord::new(0.0, 1.0)] {
            points.push(Some(Geometry::Point(c)), vec![Attr::Float(2.0)]);
        }
        crate::cmd::layer::add_dataset(&mut s, points);
        let mut areas = Dataset::new("Areas", GeometryType::Polygon, vec![Field::new("n", FieldType::Integer)]);
        areas.push(
            Some(Geometry::Polygon(vec![vec![vec![
                Coord::new(0.0, 0.0),
                Coord::new(1.0, 0.0),
                Coord::new(1.0, 1.0),
                Coord::new(0.0, 1.0),
                Coord::new(0.0, 0.0),
            ]]])),
            vec![Attr::Int(2)],
        );
        crate::cmd::layer::add_dataset(&mut s, areas);
        s.run("layer.rename", &json!({"layer":"Sites", "name":"Renamed"})).unwrap();
        assert!(s.undo());
        let before = serde_json::to_value(&s.project).unwrap();
        let history = (s.undo.len(), s.redo.len(), s.dirty());
        let mut errors = Vec::new();
        for prepared in [false, true] {
            let p = json!({"layer":"Sites", "field":"absent", "cellSize":1});
            let error = if prepared {
                match super::raster_start(&mut s, "analysis.interpolate", &p) {
                    Err(error) => error,
                    Ok(_) => panic!("a missing field started a raster run"),
                }
            } else {
                s.run("analysis.interpolate", &p).unwrap_err()
            };
            errors.push(error);
            assert_eq!(serde_json::to_value(&s.project).unwrap(), before);
            assert_eq!((s.undo.len(), s.redo.len(), s.dirty()), history);
        }
        errors.push(s.run("analysis.simulate", &json!({"layer":"Areas", "field":"absent"})).unwrap_err());
        assert_eq!(serde_json::to_value(&s.project).unwrap(), before);
        assert_eq!((s.undo.len(), s.redo.len(), s.dirty()), history);
        // Correcting the name still runs both commands and each result can be undone.
        s.run("analysis.interpolate", &json!({"layer":"Sites", "field":"N", "cellSize":1})).unwrap();
        assert_eq!(s.map().layers.len(), 3);
        assert!(s.undo());
        let made = s.run("analysis.simulate", &json!({"layer":"Areas", "field":"n", "seed":3})).unwrap();
        let id = made["layer"].as_u64().unwrap() as u32;
        assert_eq!(s.map().layer(id).unwrap().dataset.features.len(), 2);
        assert!(s.undo());
        assert_eq!(s.map().layers.len(), 2);
        assert_eq!(errors, ["[error.field-not-found] no field named 'absent'"; 3]);
    }

    #[test]
    fn a_spacing_below_a_metre_is_not_said_as_zero() {
        let said: Vec<String> = [0.012, 0.5, 0.999, 2.54, 9.999_999, 10.0, 123.4, 0.0].into_iter().map(metres_apart).collect();
        assert_eq!(said, ["0.012", "0.50", "1.0", "2.5", "10", "10", "123", "0"]);
    }

    #[test]
    fn chain_peak_samples_accounts_for_kept_outputs_resampled_extras_and_early_drops() {
        let g1 = GridMeta {
            width: 100,
            height: 100,
            transform: GeoTransform { origin_x: 0.0, origin_y: 100.0, pixel_width: 1.0, pixel_height: -1.0 },
            crs: Crs::Epsg(32628),
            bands: 1,
        };
        let g2 = GridMeta {
            width: 50,
            height: 50,
            transform: GeoTransform { origin_x: 0.0, origin_y: 100.0, pixel_width: 2.0, pixel_height: -2.0 },
            crs: Crs::Epsg(32628),
            bands: 1,
        };
        // Step 0 kept until step 1 (dropped after step 1); step 1 kept until step 3;
        // step 2 kept until step 3; step 3 resamples one extra (g2 -> g1).
        // Peak at step 3 = 2 kept (steps 1 & 2) + 1 resampled + 1 current = 4 * 10_000 = 40_000.
        // Without dropping step 0 after step 1, peak would be 50_000.
        let steps = vec![
            ChainMemStep { in_grid: g1, out_grid: g1, last_use: Some(1), extras: vec![] },
            ChainMemStep { in_grid: g1, out_grid: g1, last_use: Some(3), extras: vec![] },
            ChainMemStep { in_grid: g1, out_grid: g1, last_use: Some(3), extras: vec![] },
            ChainMemStep { in_grid: g1, out_grid: g1, last_use: None, extras: vec![(g1, 1, false), (g2, 1, false)] },
        ];
        assert_eq!(chain_peak_samples(&steps, 40_000).unwrap(), 40_000);
        let err = chain_peak_samples(&steps, 39_999).unwrap_err();
        assert!(err.contains("40000") && err.contains("39999") && err.contains("project or clip"), "{err}");

        // Independent whole-read steps (no kept outputs, no resampled extras) still enforce peak <= max.
        let independent = vec![
            ChainMemStep { in_grid: g1, out_grid: g1, last_use: None, extras: vec![] },
            ChainMemStep { in_grid: g2, out_grid: g2, last_use: None, extras: vec![] },
        ];
        assert_eq!(chain_peak_samples(&independent, 10_000).unwrap(), 10_000);
        let err = chain_peak_samples(&independent, 9_999).unwrap_err();
        assert!(err.contains("10000") && err.contains("9999") && err.contains("project or clip"), "{err}");

        // Mode resampling charges per worker: (4 * bands + 2 + 15) = 21 samples per covered source
        // pixel for a 1-band source (`values`, `weights`, `shown` with doubling capacity, and
        // `mode_of`'s frequency table during growth), bounded by the source size; non-mode (e.g.
        // non-palette average) stays unchanged.
        let coarse = GridMeta {
            width: 10,
            height: 10,
            transform: GeoTransform { origin_x: 0.0, origin_y: 100.0, pixel_width: 10.0, pixel_height: -10.0 },
            crs: Crs::Epsg(32628),
            bands: 1,
        };
        let huge_cell = GridMeta {
            width: 1,
            height: 1,
            transform: GeoTransform { origin_x: 0.0, origin_y: 100.0, pixel_width: 500.0, pixel_height: -500.0 },
            crs: Crs::Epsg(32628),
            bands: 1,
        };
        // Non-mode resampling of 100×100 (1m) onto 10×10 (10m): peak = 100 * (1 kept + 1 out) = 200.
        let avg_step = vec![ChainMemStep { in_grid: coarse, out_grid: coarse, last_use: None, extras: vec![(g1, 1, false)] }];
        assert_eq!(chain_peak_samples(&avg_step, 200).unwrap(), 200);
        // Mode resampling onto 10×10 (10m), 1 worker (work < MIN_ROW_WORK): one target cell can
        // cover up to 11×11 = 121 source pixel centres -> 2541 scratch + 100 projected = 2641.
        let mode_step = vec![ChainMemStep { in_grid: coarse, out_grid: coarse, last_use: None, extras: vec![(g1, 1, true)] }];
        assert_eq!(chain_peak_samples(&mode_step, 2_641).unwrap(), 2_641);
        assert!(chain_peak_samples(&mode_step, 2_640).is_err());
        // Single 500m target cell covers more than the 100×100 (1m) source: bounded by 21× 10_000 =
        // 210_000 scratch + 1 projected = 210_001.
        let bounded_step = vec![ChainMemStep { in_grid: huge_cell, out_grid: huge_cell, last_use: None, extras: vec![(g1, 1, true)] }];
        assert_eq!(chain_peak_samples(&bounded_step, 210_001).unwrap(), 210_001);
        assert!(chain_peak_samples(&bounded_step, 210_000).is_err());

        // 6a. Disjoint same-CRS non-wrapping grids charge no mode scratch: a 7,000×7,000 1m raster
        // and a one-cell grid wholly east of it only needs the projected sample + output (2 samples).
        let big_src = GridMeta {
            width: 7_000,
            height: 7_000,
            transform: GeoTransform { origin_x: 0.0, origin_y: 7_000.0, pixel_width: 1.0, pixel_height: -1.0 },
            crs: Crs::Epsg(32628),
            bands: 1,
        };
        let east_cell = GridMeta {
            width: 1,
            height: 1,
            transform: GeoTransform { origin_x: 8_000.0, origin_y: 7_000.0, pixel_width: 7_000.0, pixel_height: -7_000.0 },
            crs: Crs::Epsg(32628),
            bands: 1,
        };
        let disjoint_step =
            vec![ChainMemStep { in_grid: east_cell, out_grid: east_cell, last_use: None, extras: vec![(big_src, 1, true)] }];
        assert_eq!(chain_peak_samples(&disjoint_step, 2).unwrap(), 2);

        // 6b. Cross-CRS near the North Pole: a global 0.5° geographic raster projected onto a 50 km
        // EPSG:3413 cell near the pole spans hundreds of longitude columns in source pixels (the old
        // equatorial ground-size ratio would have underestimated it as 1 pixel).
        let global_geo = GridMeta {
            width: 720,
            height: 360,
            transform: GeoTransform { origin_x: -180.0, origin_y: 90.0, pixel_width: 0.5, pixel_height: -0.5 },
            crs: Crs::LonLat,
            bands: 1,
        };
        let polar_cell = GridMeta {
            width: 1,
            height: 1,
            transform: GeoTransform { origin_x: 10_000.0, origin_y: 60_000.0, pixel_width: 50_000.0, pixel_height: -50_000.0 },
            crs: Crs::Epsg(3413),
            bands: 1,
        };
        let (polar_scratch, _) = mode_scratch_samples_for_workers(global_geo, polar_cell, 1, usize::MAX).unwrap();
        // Corners span > 70° of longitude (> 140 source columns) -> far above 21 samples (1 pixel).
        assert!(polar_scratch >= 140 * 21, "expected polar corner footprint, got {polar_scratch}");
        let polar_step =
            vec![ChainMemStep { in_grid: polar_cell, out_grid: polar_cell, last_use: None, extras: vec![(global_geo, 1, true)] }];
        assert!(chain_peak_samples(&polar_step, 500).is_err());

        // Cross-CRS with no conservative bound available (unsupported EPSG code) refuses rather than
        // underestimating.
        let bad_crs = GridMeta { crs: Crs::Epsg(9999), ..coarse };
        assert!(mode_scratch_samples_for_workers(global_geo, bad_crs, 1, usize::MAX).is_none());
        let bad_step = vec![ChainMemStep { in_grid: bad_crs, out_grid: bad_crs, last_use: None, extras: vec![(global_geo, 1, true)] }];
        assert!(chain_peak_samples(&bad_step, usize::MAX).is_err());

        // 6c. Multi-worker scaling: charges scratch × workers when the budget allows, caps workers
        // down to 1 when only 1 worker fits, and still refuses below 1 worker's scratch.
        // 100×100 (1m) -> 10×10 (10m) has per_worker = 121 * 21 = 2541 samples.
        assert_eq!(mode_scratch_samples_for_workers(g1, coarse, 4, 20_000), Some((10_164, Some(4))));
        assert_eq!(mode_scratch_samples_for_workers(g1, coarse, 4, 6_000), Some((5_082, Some(2))));
        assert_eq!(mode_scratch_samples_for_workers(g1, coarse, 4, 2_541), Some((2_541, Some(1))));
        assert_eq!(mode_scratch_samples_for_workers(g1, coarse, 4, 2_540), Some((2_541, Some(1))));

        // End-to-end `chain_peak_samples` on a grid large enough to run multiple workers
        // (`500×500` -> `10×10`, work = 500,200 >= MIN_ROW_WORK, per_worker = 51*51 * 21 = 54,621):
        // 1 worker fits at 54,721 (54,621 + 100), and 54,720 refuses.
        let big_src_mw = GridMeta {
            width: 500,
            height: 500,
            transform: GeoTransform { origin_x: 0.0, origin_y: 500.0, pixel_width: 1.0, pixel_height: -1.0 },
            crs: Crs::Epsg(32628),
            bands: 1,
        };
        let dst_mw = GridMeta {
            width: 10,
            height: 10,
            transform: GeoTransform { origin_x: 0.0, origin_y: 500.0, pixel_width: 50.0, pixel_height: -50.0 },
            crs: Crs::Epsg(32628),
            bands: 1,
        };
        let mw_step = vec![ChainMemStep { in_grid: dst_mw, out_grid: dst_mw, last_use: None, extras: vec![(big_src_mw, 1, true)] }];
        assert_eq!(chain_peak_samples(&mw_step, 54_721).unwrap(), 54_721);
        assert!(chain_peak_samples(&mw_step, 54_720).is_err());
    }
}
