//! Analyze tab, imagery groups: georeferencing, change detection, spectral profiles, classification (k-means and
//! minimum distance), indices, processing (clip, resample), the pixel editor, mensuration, and
//! ortho and reality mapping workspaces (mosaics of georeferenced images, DSM meshes).

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use rustgis_analysis::georef::{self, Gcp, Kind};
use rustgis_analysis::rasterops::{self, NODATA, Overlap};
use rustgis_analysis::warp;
use rustgis_data::loss::LossCode;
use rustgis_data::raster::{self, ColorHint, Crs, GeoTransform, Raster};
use rustgis_data::{FieldType, Geometry, GeometryType};
use rustgis_geom::{Coord, Extent};
use rustgis_map::RasterLayer;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{b, f, ps, uint};
use crate::{CmdResult, CommandSpec as C, OnACopy, Session};

/// An imagery workspace: images mosaicked into one product.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Workspace {
    pub name: String,
    /// "ortho" (an orthomosaic of images) or "reality" (a surface model from elevation rasters).
    pub kind: String,
    pub images: Vec<String>,
    /// Output cell size in degrees (the finest image's when unset), for a mosaic made in degrees.
    #[serde(default)]
    pub cell_size: Option<f64>,
    /// The coordinate system the mosaic is made in: a projected one, or longitude/latitude for
    /// degrees. `None`: the projected system all its images are in, else degrees. An older
    /// version reads only `cell_size` and makes the mosaic in degrees.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crs: Option<Crs>,
    /// The output cell size in `crs`'s units when it is projected (the finest image's when unset).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projected_cell_size: Option<f64>,
    /// Where images overlap: "first" (the first image wins) or "mean".
    #[serde(default = "first")]
    pub method: String,
}

fn first() -> String {
    "first".into()
}

pub fn commands() -> Vec<C> {
    vec![
        C::new("raster.georeference", "Georeference", "Imagery › Alignment", georeference).inputs(raster_inputs).roles(&[]).effects(crate::policy::Effects::NONE).param_effects(|p| {
            if p.get("keepSource") == Some(&Value::Bool(true)) {
                crate::policy::Effects::NONE.with(crate::policy::Effect::Files)
            } else {
                crate::policy::Effects::NONE
            }
        }).null_path_in_memory()
            .read_ahead("Georeference", true, |s, p, _| georeference_ahead(s, p).map(Into::into))
            // The Assistant and MCP ask for a warp on a thread too, as the pane does; a file it writes needs their approval first (#4735).
            .scoped_read(crate::ScopedRead::Native)
            .params(
            r#"{"layer": raster name|id, "points"?: [[column, row, lon, lat], …] (column and row in the file's pixels, also for a raster read reduced; two or more; each may end with on?: false to leave that point out; with "transform": [column, row, x, y, on?]), "extent"?: [minX, minY, maxX, maxY] in degrees, or in crs when given, | "view" (the map view, in the map's own system on a flat map of the Earth, so the raster fills the view as drawn); not with transform, "transform"?: "similarity"|"affine"|"projective"|"polynomial2"|"polynomial3"|"spline" (fits the points and warps the raster onto a north-up grid covering the warped image; without it the points and extent only shift and scale the grid), "pointsCrs"?: EPSG code or "EPSG:n" of the points' x and y (default 4326; with transform only, not with an extent), "crs"?: the output's (default pointsCrs); with an extent of four numbers, their system and the result's, "resampling"?: "nearest"|"bilinear"|"cubic" (default bilinear), "cellSize"?: output units (default about the source pixel's size on the ground), "name"?: new layer for the result (default replaces the layer's raster; on a fitted scan, with transform and no keepSource, the new layer is made from its file and the scan stays as it is), "path"?: "*.tif" (also writes the warp as a cloud-optimised GeoTIFF; on a fitted scan with a name, the file is the new layer's), "cog"?: false for a plain GeoTIFF instead (needed if the cloud-optimised file would leave out bands, default true, with path only), "keepSource"?: true (a scan with no coordinates, with transform: the layer keeps its file and the fit and is warped from them again, so a second fit starts from the file and the project saves the fit, not the warped pixels; not with name or path); resampling, cellSize, name, path, cog and keepSource with transform only; with keepSource, or a name on a fitted scan, the answer carries rmse and residuals as raster.gcpFit gives them}"#,
        ),
        // A scan laid over another box stays a scan: `raster.georeference` with an extent makes a raster with coordinates of its own.
        C::new("raster.moveScan", "Move Scan", "Imagery › Alignment", move_scan).inputs(raster_inputs).roles(&[]).effects(crate::policy::Effects::NONE)
            .read_ahead("Move Scan", true, |s, p, _| move_scan_ahead(s, p).map(Into::into))
            .params(
            r#"{"layer": raster name|id (a scan laid over the map: with no coordinates of its own and not fitted to control points), "extent": [west, south, east, north] in degrees, the box to lay it over (each west below its east, each south below its north, latitudes within ±90, longitudes within ±720), "turn"?: degrees clockwise as seen on the map (Web Mercator), about the centre of the box (default: the angle the scan has, so a move keeps it; 0 turns it back; any number, taken from 0 up to 360). A turned scan is made from its file's pixels each time, never from an earlier turn, so a scan read from a file on this computer or held in the project} Answers the layer and the box. The scan stays a scan: it reopens in the box and angle, and Apply Control Points fits it again from its file."#,
        ),
        C::new("raster.project", "Project Raster", "Analyze › Raster", project_raster).inputs(project_inputs).roles(&[]).effects(crate::policy::Effects::NONE).null_path_in_memory()
            .raster("Project Raster", project_work)
            .params(
            r#"{"layer": raster name|id, "crs"?: EPSG code or "EPSG:n" of the output (default the layer's), "cellSize"?: number or [x, y] in the output's units (default about the layer's pixel there), "origin"?: [x, y] a cell corner falls on (default [0, 0], so grids of the same cellSize line up), "extent"?: polygon layer (its selected or all features' bounds) | [west, south, east, north] in degrees | "view" (default the layer's footprint), "grid"?: raster layer whose coordinate system, cells and extent are taken exactly (instead of crs, cellSize, origin and extent), "resampling"?: "nearest" (default) | "bilinear" | "cubic" | "average" (the mean of the pixels whose centres fall in a cell) | "mode" (their most frequent value, the least of those tied), "name"?: new layer (default "<layer> projected"), "path"?: GeoTIFF to write it to, "ran"?: (internal: a raster the app has worked out)}. nearest, bilinear and cubic place cells by interpolating between exact positions, checked to about 0.0005 of a raster pixel"#,
        ),
        C::new("raster.rasterize", "Polygons to Raster", "Analyze › Raster", rasterize).inputs(rasterize_inputs).roles(&[]).effects(crate::policy::Effects::NONE).null_path_in_memory()
            .raster("Polygons to Raster", rasterize_work)
            .params(
            r#"{"layer": polygon layer name|id (its selected or all features, less those its definition query hides; a later one over an earlier), "field"?: numeric field (its values) or text field (codes 1 to n in sorted order of its values, listed in a table named after the result with classes), "value"?: number every polygon gives when there is no field (default 1), "nodata"?: number of the cells under no polygon (default 0), "crs"?: EPSG code or "EPSG:n" of the output (default the projected system the layer holds its coordinates in, else the one it was read in; degrees for a layer in degrees with neither), "cellSize"?: number or [x, y] in the output's units (required without grid), "origin"?: [x, y] a cell corner falls on (default [0, 0], so grids of the same cellSize line up), "extent"?: polygon layer (its selected or all features' bounds, including any its definition query hides) | [west, south, east, north] in degrees | "view"; default the polygons' bounds, "grid"?: raster layer whose coordinate system, cells and extent are taken exactly (instead of crs, cellSize, origin and extent), "name"?: new layer (default "<layer> raster"), "path"?: GeoTIFF to write it to, "ran"?: (internal: a raster the app has worked out)}"#,
        ),
        // A fit is a measurement of the points, not a project change: no undo step.
        C::new("raster.gcpFit", "Control Point Fit", "Imagery › Alignment", gcp_fit).roles(&[]).effects(crate::policy::Effects::NONE).view().read_ahead("Control Point Fit", true, |s, p, _| gcp_fit_ahead(s, p).map(Into::into))
            // The Assistant and MCP ask for a fit on a thread too, as the pane does: it reads no layer and asks for nothing (#4735).
            .scoped_read(crate::ScopedRead::Native).params(
            r#"{"points": [[column, row, x, y, on?], …] (column and row in the file's pixels; on: 1/0 or true/false, default on), "transform"?: "similarity"|"affine"|"projective"|"polynomial2"|"polynomial3"|"spline" (default: similarity under 3 points, else affine), "compare"?: bool (fit every transform and recommend one; transform and leaveOneOut are then ignored), "leaveOneOut"?: bool (default true)}"#,
        ),
        // Where a place on a fitted scan lies in its file: a reading of the layer's kept fit, no project change.
        C::new("raster.georefPixel", "Georeference Pixel", "Imagery › Alignment", georef_pixel).roles(&[]).effects(crate::policy::Effects::NONE).view().params(
            r#"{"layer": raster name|id (a scan with its fit kept by keepSource), "lon": longitude in degrees, "lat": latitude in degrees; answers {column, row} in the file's pixels (the pixels the points are given in), taken back through the layer's own fit, or an error when the place is outside the image}"#,
        ),
        // Reading and writing a control point file is text in, text out: the program picks the file.
        C::new("raster.gcpRead", "Read Control Points", "Imagery › Alignment", gcp_read).roles(&[]).effects(crate::policy::Effects::NONE).view().params(
            r#"{"text": the file's text (QGIS .points, an IIIF Georeference Annotation, or CSV/TXT; up to 8 MB and 1000 points), "format"?: "points"|"iiif"|"csv" (default: what the text looks like), "offset"?: zero-based first point, "limit"?: 1..100 points}. Answers the file's format, count, target (the width and height in pixels of the image an IIIF annotation was made for, or null), points ([[column, row, x, y, on], …], as raster.gcpFit takes them), crs (the system of x and y when the file gives one; an IIIF annotation: EPSG:4326) and transformation (the transform the file names, as raster.gcpFit calls it, or null); rows it can't read are said, with their lines. With neither offset nor limit the full, backwards-compatible answer is returned. MCP's default result budget is 40,000 bytes: give either paging parameter for at most 100 points and total_points, offset, truncated and next_offset continuation metadata"#,
        ),
        C::new("raster.gcpWrite", "Write Control Points", "Imagery › Alignment", gcp_write).roles(&[]).effects(crate::policy::Effects::NONE).view().params(
            r#"{"points": [[column, row, x, y, on?], …] (as raster.gcpFit), "crs": the system of x and y (EPSG code, "EPSG:n" or WKT), "format": "points"|"iiif"|"csv", "transform"?: as raster.gcpFit, or "shift" (Shift and scale only, which makes no fit: a .points file then has 0 for its residuals, and says so); named in an IIIF annotation; a .points file gets the pixel residuals of its fit when it can be made, those of raster.gcpFit's default fit (similarity under 3 points switched on, else affine) when none is given, "target"?: {"id": the image's address, "width", "height"} (required for iiif: an annotation names the image it georeferences), "offset"?: zero-based UTF-8 byte offset, "limit"?: 1..6000 bytes}. Answers text (the file's text), format and count; what the format can't hold is said. With neither offset nor limit the full, backwards-compatible answer is returned. MCP's default result budget is 40,000 bytes: give either slicing parameter for a bounded text slice and total_bytes, offset, truncated and next_offset continuation metadata; continue at next_offset, which is always a UTF-8 character boundary"#,
        ),
        C::new("raster.change", "Change Detection", "Imagery › Image Analysis", change).inputs(change_inputs).roles(&[]).effects(crate::policy::Effects::NONE)
            .raster("Change Detection", change_work)
            .params(r#"{"before": raster, "after": raster, "band"?: 1-based, "method"?: "difference"|"ratio"|"percent", "name"?, "ran"?: (internal: a raster the app has worked out)}"#),
        C::new("raster.spectral", "Spectral Analysis", "Imagery › Image Analysis", spectral).inputs(spectral_inputs).roles(&[]).effects(crate::policy::Effects::NONE)
            .on_a_copy(OnACopy::UnlessItTouchesFiles)
            .scoped_read(crate::ScopedRead::Spectral)
            .read_ahead("Read Spectral Points", true, |s, p, _| spectral_ahead(s, p).map(Into::into))
            .view()
            .params(r#"{"layer": raster name|id, "lon"?, "lat"?, "points"?: [[lon, lat], …] (up to 1000: full-resolution pixels for in-place rasters; a profile each, in "profiles"; one off the raster has a null pixel and values, and is said), "zone"?: polygon layer name|id (the mean of the full-resolution pixels for in-place rasters, in every part of its selected or first polygon); a synchronous browser script without a prepared read uses the held overview of an in-place raster for points and zone, and says so}"#),
        C::new("raster.classify", "Classification Wizard", "Imagery › Image Classification", |s, p| {
            super::workflows::made_or_ran(s, p, "raster.classify")
        }).inputs(raster_inputs).roles(&[]).effects(crate::policy::Effects::NONE)
            .raster("Classification Wizard", classify_work)
        .params(r#"{"layer": raster name|id, "classes"?: 2..50, "bands"?: [1-based], "name"?: output, "ran"?: (internal: classes the app has worked out)}"#),
        C::new("raster.classifySupervised", "Classification Tools", "Imagery › Image Classification", supervised).inputs(supervised_inputs).roles(&[]).effects(crate::policy::Effects::NONE)
            .raster("Classification Tools", supervised_work)
            .params(r#"{"layer": raster name|id, "training": polygon layer, "classField": field, "bands"?: [1-based], "name"?: output, "ran"?: (internal: a raster the app has worked out)}"#),
        C::new("raster.index", "Indices", "Imagery › Imagery Tools", index).inputs(raster_inputs).roles(&[]).effects(crate::policy::Effects::NONE)
            .raster("Indices", index_work)
            .params(
            r#"{"layer": raster name|id, "index": "ndvi"|"ndwi"|"savi"|"nbr"|"ndbi"|"evi"|"ci" (CIgreen: nir / green - 1; cells with green 0 or below have no value)|"gemi" (needs reflectance from 0 to 1; cells with red 1 or above, or near infrared plus red -0.5, have no value), "red"?, "green"?, "blue"?, "nir"?, "swir"?: band numbers, "name"?: output, "ran"?: (internal: a raster the app has worked out)}"#,
        ),
        C::new("raster.process", "Process", "Analyze › Raster", process).inputs(process_inputs).roles(&[]).effects(crate::policy::Effects::NONE)
            .raster("Process", process_work)
            .params(r#"{"layer": raster name|id, "operation": "clip"|"resample", "extent"?: [minLon, minLat, maxLon, maxLat] (clip; the view when omitted), "polygon"?: polygon layer (clip to its selected or all polygons, less those its definition query hides; cells outside become no-data, or see-through in a raster with alpha or a three-band colour one without no-data), "selectedOnly"?: bool (clip to selected polygons when true, all when false), "factor"?: a whole number from 2 to 64 (resample: factor × factor pixels become one; one above the raster's smaller side in pixels is taken as that side; default 2; for another cell size use raster.project with cellSize), "name"?: output, "ran"?: (internal: a raster the app has worked out)}"#),
        C::new("raster.mosaic", "Mosaic Rasters", "Analyze › Raster", raster_mosaic).inputs(mosaic_inputs).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files)).stays_in_project(mosaic_stays_in_project)
            .raster("Mosaic Rasters", mosaic_rasters_work)
            .params(
            r#"{"inputs": [raster layer or file path, …] (two or more, in one coordinate system and cell size), "operator"?: "first"|"last"|"mean"|"min"|"max" (where they overlap, what a cell takes of the inputs with data there, band by band: the first input's value, the default, the last one's, or their mean (refused for a colour table or class names), least or greatest; with alpha, a see-through cell counts as no data, and a three-band colour input beside ones with alpha is opaque; an operator but first takes inputs of one pixel type, and rounds to whole numbers in an integer one, saying how many), "name"?: output, "path"?: GeoTIFF to write the mosaic to, "ran"?: (internal: a raster the app has worked out)}"#,
        ),
        C::new("raster.editPixels", "Pixel Editor", "Imagery › Imagery Tools", edit_pixels).inputs(raster_inputs).roles(&[]).effects(crate::policy::Effects::NONE)
            .params(r#"{"layer": raster name|id, "polygon": [[lon, lat], …], "value"?: number (no-data when omitted), "band"?: 1-based (all when omitted)}"#),
        // Measurements are session results, not project changes: no undo step.
        C::new("raster.measure", "Mensuration Tools", "Imagery › Mensuration", measure).inputs(measure_inputs).roles(&[]).effects(crate::policy::Effects::NONE).view()
            .scoped_read(crate::ScopedRead::Native)
            .read_ahead("Mensuration Tools", true, |s, p, _| Ok(measure_ahead(s, p).into()))
            .params(
            r#"{"layer"?: elevation raster name|id, "kind": "distance"|"area"|"height"|"volume", "points": [[lon, lat], …], "base"?: metres (volume)}"#,
        ),
        C::new("raster.measurements", "Results", "Imagery › Mensuration", |s, p| {
            if b(p, "clear").unwrap_or(false) {
                s.measurements.clear();
            }
            Ok(Value::Array(s.measurements.clone()))
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .view()
        .params(r#"{"clear"?: bool}"#),
        C::new("imagery.workspace", "New Workspace", "Imagery › Ortho Mapping", new_workspace).inputs(workspace_inputs).roles(&[]).effects(crate::policy::Effects::NONE).params(
            r#"{"kind": "ortho"|"reality", "name"?: string, "images": [raster layers], "crs"?: projected coordinate system ("EPSG:32616") to make the mosaic in or "EPSG:4326" for degrees (default the projected system all the images are in, else degrees), "cellSize"?: in the crs's units or degrees without a crs (default the finest image's), "method"?: "first"|"mean"}"#,
        ),
        C::new("imagery.workspaceOptions", "Workspace Options", "Imagery › Ortho Mapping", |s, p| {
            let n = ps(p, "name").ok_or("name is required")?;
            let (at, mut w) = s
                .project
                .workspaces
                .iter()
                .enumerate()
                .find(|(_, w)| w.name.eq_ignore_ascii_case(n))
                .map(|(at, w)| (at, w.clone()))
                .ok_or_else(|| format!("no workspace '{n}'"))?;
            if ps(p, "method").is_some() {
                w.method = method(p, "first")?;
            }
            let note = set_grid(p, &mut w)?;
            let v = serde_json::to_value(&w).map_err(|e| e.to_string())?;
            if let Some(note) = note {
                s.say(note.prefixed(&format!("{}: its coordinate system", w.name)));
            }
            if let Some(slot) = s.project.workspaces.get_mut(at) {
                *slot = w;
            }
            Ok(v)
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .params(r#"{"name": workspace, "crs"?: projected coordinate system ("EPSG:32616") or "EPSG:4326" for degrees|null (none: the images' projected system, else degrees), "cellSize"?: in the crs's units or degrees without a crs|null, "method"?: "first"|"mean"}"#),
        C::new("imagery.mosaic", "Build Mosaic", "Imagery › Ortho Mapping", mosaic).inputs(workspace_mosaic_inputs).roles(&[]).effects(crate::policy::Effects::NONE)
            .raster("Build Mosaic", mosaic_work)
            .params(r#"{"name": workspace, "ran"?: (internal: a raster the app has worked out)}"#),
        C::new("imagery.mesh", "Export Mesh", "Imagery › Reality Mapping", mesh)
            .export("Export Mesh", mesh_work).inputs(raster_inputs).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
            .view()
            .params(r#"{"layer": elevation raster name|id, "path"?: "*.obj" (the text is returned without one), "step"?: pixels between vertices}"#),
    ]
}

fn raster_named(input: &impl super::InputSource, n: &str, reason: &'static str) -> Result<Arc<Raster>, String> {
    let context = input.input_context();
    let s = &context;
    let layer = s.map().layer_by_name(n).and_then(|l| l.raster.as_ref());
    super::raster::pixels_of(layer, n, reason, || format!("no raster layer '{n}'"))
}

pub(crate) fn raster(s: &Session, p: &Value, reason: &'static str) -> Result<Arc<Raster>, String> {
    raster_named(s, raster_name(s.map(), p)?, reason)
}

/// The raster layer `p` names, for a command that makes its raster in the background: a layer
/// read in place from a file is read from it as the work runs ([`super::workflows::Input`]).
pub(crate) fn input(s: &Session, p: &Value) -> Result<super::workflows::Input, String> {
    super::workflows::Input::of(s, raster_name(s.map(), p)?)
}

/// The output's name the parameters give, else `d`; one over 200 characters is refused (#1888).
pub(crate) fn name(p: &Value, d: String) -> Result<String, String> {
    match ps(p, "name").map(str::trim).filter(|n| !n.is_empty()) {
        Some(n) => super::within("name", "the output's name", n, 200),
        None => Ok(d),
    }
}

pub(crate) fn bands_param(p: &Value, r: &Raster) -> Result<Vec<usize>, String> {
    match p.get("bands").and_then(Value::as_array) {
        Some(a) => a
            .iter()
            .map(|v| {
                v.as_u64()
                    .map(|b| b as usize)
                    .filter(|b| *b >= 1 && *b <= r.band_count())
                    .map(|b| b - 1)
                    .ok_or_else(|| format!("{} has bands 1 to {}", r.name, r.band_count()))
            })
            .collect(),
        None => Ok((0..r.band_count().min(4)).collect()),
    }
}

/// Embeds a raster as GeoTIFF bytes holding every band, so the project keeps them all.
fn layer_of(r: Raster) -> Result<rustgis_map::RasterLayer, String> {
    let bytes = rustgis_data::raster::geotiff::write_all(&r).map_err(|e| e.to_string())?;
    let fname = format!("{}.tif", r.name);
    Ok(rustgis_map::RasterLayer::from_written(r, fname, bytes))
}

/// A raster of classes as a layer, each class a colour of its own.
pub(crate) fn class_layer(r: Raster) -> Result<rustgis_map::RasterLayer, String> {
    let mut layer = layer_of(r)?;
    if let Some(d) = layer.preview_ok("preparing the scan for georeferencing").cloned() {
        layer.style.renderer = rustgis_map::raster::unique_values(&d, 0, rustgis_map::Ramp::Harbour);
    }
    Ok(layer)
}

/// What the Classification Wizard (k-means) reads of the session, and the work that makes its
/// classes.
pub(crate) fn classify_work(s: &Session, p: &Value) -> Result<super::workflows::Work, String> {
    let r = input(s, p)?;
    let bands = bands_param(p, r.held())?;
    if bands.is_empty() {
        return Err("give at least one band".into());
    }
    let k = match p.get("classes") {
        None => 5,
        Some(_) => uint(p, "classes").filter(|k| (2..=50).contains(k)).ok_or("classes is 2 to 50")? as usize,
    };
    let out = name(p, format!("{}_classes", r.held().name))?;
    Ok(Box::new(move || {
        let r = r.read()?;
        let classes = rasterops::kmeans(&r, &bands, k, 20)?;
        let layer = class_layer(rasterops::derive(&r, &out, vec![classes])?)?;
        Ok(super::workflows::made_layer(out, layer, None, None))
    }))
}

/// Replaces a raster layer's pixels, keeping its look.
fn replace(s: &mut Session, layer: &str, r: Raster) -> CmdResult {
    replace_layer(s, layer, layer_of(r)?)
}

/// A replacement stays on its map: a local engineering drawing and a raster with a place on
/// the globe never go together, nor the other way round (#1971).
fn check_replacement_system(s: &Session, layer: &str, system: Crs) -> Result<(), String> {
    let engineering = s.map().projection == rustgis_map::Projection::Engineering;
    if (system == Crs::Engineering) != engineering {
        let why = if engineering {
            "a local engineering drawing's map, with no place on the globe, can't show it placed by longitude/latitude or another georeferenced system: add it to a map of its own"
        } else {
            "a local engineering drawing has no place on the globe, and this map shows layers with one: place it in the map's system, or add it to a map of its own"
        };
        return Err(format!("{layer}: {why}"));
    }
    Ok(())
}

/// [`replace`], with the new pixels already in a layer (kept in a file, say, not embedded).
fn replace_layer(s: &mut Session, layer: &str, mut new: rustgis_map::RasterLayer) -> CmdResult {
    let id = s.map().layer_by_name(layer).map(|l| l.id).ok_or_else(|| format!("no raster layer '{layer}'"))?;
    if let Some(system) = super::navigate::raster_system(&new) {
        check_replacement_system(s, layer, system)?;
    }
    let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
    if let Some(old) = &l.raster {
        new.style = old.style.clone();
    }
    let old = l.raster.replace(new);
    if let Some(old) = old {
        s.settle_replaced_raster(old, "replaced before it landed");
    }
    Ok(json!({"layer": id}))
}

/// A copy of `r`'s bands, whole, their memory reserved first: a raster the machine can't hold
/// twice is an error, not a crash (#1291). A band of the wrong length is copied as it is, for
/// `Raster::new` to refuse.
fn copied(r: &Raster) -> Result<Vec<Vec<f32>>, String> {
    let (w, h) = (r.width as usize, r.height as usize);
    r.bands
        .iter()
        .map(|b| {
            let mut copy = raster::room(b.data.len(), w, h)?;
            for chunk in b.data.chunks(8192) {
                rustgis_data::progress::check()?;
                copy.extend_from_slice(chunk);
            }
            Ok(copy)
        })
        .collect::<Result<_, rustgis_data::DataError>>()
        .map_err(|e| e.to_string())
}

/// Rebuild a north-up placement. An extent stretches the visible image, but
/// control points place the file grid. Undo and the current layer share the
/// source. Write directly into the result (two band sets in total), without
/// an intermediate raster for the turn.
fn rebuild(r: &Raster, transform: GeoTransform, crs: Crs, points: bool) -> Result<Raster, String> {
    let stored = points && r.scan_exif();
    let grid = r.file_grid();
    let (w, h) = if stored { grid.size() } else { (r.width, r.height) };
    let bands = if stored {
        let mut bands = Vec::with_capacity(r.bands.len());
        for b in &r.bands {
            let mut band = raster::grid(w as usize, h as usize).map_err(|e| e.to_string())?;
            for row in 0..h as usize {
                rustgis_data::progress::check().map_err(|e| e.to_string())?;
                for col in 0..w as usize {
                    let value = grid.index(col, row).and_then(|i| b.data.get(i)).ok_or("the scan's bands don't match its size")?;
                    band.push(*value);
                }
            }
            bands.push(band);
        }
        bands
    } else {
        copied(r)?
    };
    let out = Raster::new(r.name.clone(), w, h, bands, transform, crs, r.nodata, r.color.clone(), r.data_type.clone())
        .map_err(|e| e.to_string())?;
    let mut out = if stored { out.with_stored_grid_of(r) } else { out.with_file_grid_of(r) };
    for (o, i) in out.bands.iter_mut().zip(&r.bands) {
        o.copy_identity_from(i);
    }
    out.white_is_zero = r.white_is_zero;
    out.sample_bits = r.sample_bits;
    Ok(out)
}

/// Fits a north-up longitude/latitude grid to control points (least squares, separately in x
/// and y), or stretches the raster over an extent.
fn georeference(s: &mut Session, p: &Value) -> CmdResult {
    let layer = raster_name(s.map(), p)?.to_string();
    refuse_fitted(s, p, &layer)?;
    let r = raster(s, p, "mapping an image point to the original grid")?;
    if p.get("transform").is_some_and(|v| !v.is_null()) {
        // A transform fits control points: an extent given beside it would be passed over.
        if p.get("extent").is_some_and(|e| !e.is_null()) {
            return Err("give either a transform with control points or an extent, not both".into());
        }
        return warp_to_fit(s, p, &layer, &r);
    }
    let (placement, warning) = placement_plan(s, p, &r)?;
    if let Some(note) = warning {
        s.say_warning(note);
    }
    let ready = match super::reads::take::<PreparedPlacement>(s, &warp_key(p)) {
        Some(job) if !Arc::ptr_eq(&job.source, &r) => return Err(format!("{layer}: the layer changed during placement; try again")),
        Some(job) if job.placement != placement => return Err("the map view changed during placement; fit the raster again".into()),
        Some(job) => job.done?,
        None => placement.run(&r, p)?,
    };
    let e = ready.preview_ok("finding the bounds of the placed scan").ok_or("the placed raster has no pixels")?.extent();
    let v = replace_layer(s, &layer, ready)?;
    Ok(json!({"layer": v["layer"], "extent": [e.min_x, e.min_y, e.max_x, e.max_y]}))
}

/// The box `raster.moveScan` lays a scan over: four finite degrees, each west below its east and south below its north,
/// latitudes within ±90 (a scan can't lie past a pole).
fn scan_box_param(p: &Value) -> Result<[f64; 4], String> {
    let a = p.get("extent").and_then(Value::as_array).ok_or("extent is [west, south, east, north] in degrees")?;
    let [w, south, e, north] = a
        .iter()
        .map(|v| v.as_f64().filter(|v| v.is_finite()))
        .collect::<Option<Vec<f64>>>()
        .and_then(|n| <[f64; 4]>::try_from(n).ok())
        .ok_or("extent is four numbers: [west, south, east, north] in degrees")?;
    if !(w < e && south < north) {
        return Err("extent is [west, south, east, north]: each west below its east and each south below its north".into());
    }
    if south < -90.0 || north > 90.0 {
        return Err("extent's latitudes are within -90 and 90".into());
    }
    // The map repeats the world: a box across the antimeridian reads past 180, but never by many worlds.
    if w < -720.0 || e > 720.0 {
        return Err("extent's longitudes are within -720 and 720".into());
    }
    Ok([w, south, e, north])
}

/// What a `raster.moveScan` asks for: the box and the angle, read once, as the command, its read-ahead, the policy and the pane's
/// queue all read them (#5932).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScanMove {
    pub bbox: [f64; 4],
    turn: AskedTurn,
}

/// What a move's `turn` says.
#[derive(Clone, Copy, Debug, PartialEq)]
enum AskedTurn {
    /// None given (absent or null): the scan keeps the angle it has.
    Kept,
    /// 0, or a whole number of turns: the scan as the file has it.
    File,
    /// An angle, from 0 (not included) up to 360.
    Degrees(f64),
}

impl ScanMove {
    /// Refuses what the command refuses: a box that isn't one, a `turn` that isn't a number.
    pub fn parse(p: &Value) -> Result<Self, String> {
        let bbox = scan_box_param(p)?;
        let turn = match p.get("turn") {
            None | Some(Value::Null) => AskedTurn::Kept,
            Some(Value::Number(n)) => {
                let degrees = n.as_f64().filter(|t| t.is_finite()).ok_or("turn is a number of degrees clockwise")?;
                match turn_degrees(degrees) {
                    0.0 => AskedTurn::File,
                    degrees => AskedTurn::Degrees(degrees),
                }
            }
            Some(_) => return Err("turn is a number of degrees clockwise".into()),
        };
        Ok(Self { bbox, turn })
    }

    /// The angle the scan is at after the move, given the one it has `before`: the one asked, or with no `turn` the one it has, so
    /// a move keeps the angle (no command reports it, so a caller could not give it back); `turn: 0` turns it back.
    pub fn turn_after(&self, before: Option<f64>) -> Option<f64> {
        match self.turn {
            AskedTurn::Kept => before,
            AskedTurn::File => None,
            AskedTurn::Degrees(degrees) => Some(degrees),
        }
    }
}

pub use rustgis_map::raster::turn_degrees;

/// The pixels of a scan laid over `bbox` and turned by `turn`, made from its file (`layer.read_source`), never from an earlier
/// turn: the same scan turned twice by the same angle is the same pixels. Slow with the size of the scan: run off the window.
fn turned_scan(layer: &RasterLayer, bbox: [f64; 4], turn: Option<f64>) -> Result<Raster, String> {
    rustgis_data::progress::check().map_err(|e| e.to_string())?;
    // A picture read reduced is refused for its size, with the way out the guide names, before the check of where it came from.
    if layer.data.as_ref().is_some_and(|d| d.whole().is_none()) {
        return Err("a picture too large to read whole (read at reduced size) can't be turned: crop the file first".into());
    }
    if !layer.is_keepable_scan() {
        return Err("only a scan read from a file on this computer or held in the project is turned: it is made from its file".into());
    }
    // The layer's pixels, the file's beside them and a turned copy at once. The copy is never over the sample limit (`max_samples`:
    // a turn that would need more is made with larger pixels and says so), so only the file's read is planned here.
    // The pixels it holds give the file's size: with none held there is nothing to plan the file's read from, so none is made.
    let held = layer.data.as_ref().ok_or("its pixels aren't loaded")?.preview_ok("sizing the turned scan");
    // The file is read whole, whatever size the picture now held is (a turned one is the size of its bounding box).
    let (w, h) = held.turned_from().unwrap_or((held.width, held.height));
    let bytes = u64::from(w) * u64::from(h) * held.bands.len() as u64 * 4;
    refuse_unplanned(bytes, 4, "turn")?;
    // A turned scan is made again from its file for every move, so a file that is gone fails a plain move too: say how out.
    let mut source = layer
        .read_source()
        .map_err(|e| format!("{e}: a turned scan is made again from its file each time it is moved, so put the file back, or Undo"))?;
    source.place(bbox).map_err(|e| e.to_string())?;
    match turn {
        Some(turn) => source.turn_scan(bbox, turn, rustgis_data::raster::max_samples()).map_err(|e| e.to_string()),
        None => Ok(source),
    }
}

/// What a background `raster.moveScan` hands the command: the pixels it started from, to tell the layer didn't change meanwhile.
type TurnedScan = (Arc<Raster>, Result<Raster, String>);

fn move_scan_key(p: &Value) -> String {
    format!("raster.moveScan {p}")
}

/// Whether the move turns pixels: the scan is to be turned, or is turned now and goes back to the file's.
pub(crate) fn moves_pixels(rl: &RasterLayer, turn: Option<f64>) -> bool {
    turn.is_some() || rl.turn.is_some()
}

/// [`moves_pixels`] for the move `p` asks, `false` for one the command refuses.
pub(crate) fn asked_moves_pixels(rl: &RasterLayer, p: &Value) -> bool {
    ScanMove::parse(p).is_ok_and(|m| moves_pixels(rl, m.turn_after(rl.turn)))
}

/// Whether `raster.moveScan` with `p` makes pixels again (a turn, or going back from one): the desktop runs it off the window.
pub fn move_scan_makes_pixels(s: &Session, p: &Value) -> bool {
    raster_name(s.map(), p)
        .ok()
        .and_then(|n| s.map().layer_by_name(n))
        .and_then(|l| l.raster.as_ref())
        .is_some_and(|rl| asked_moves_pixels(rl, p))
}

/// The turn on a thread of its own, with Cancel (#5932). A move of a scan that is not turned and is not to be copies no pixel and runs where it is called.
pub(crate) fn move_scan_ahead(s: &Session, p: &Value) -> Result<Option<super::reads::ReadWork>, String> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let asked = ScanMove::parse(p)?;
        let bbox = asked.bbox;
        let name = raster_name(s.map(), p)?.to_string();
        let Some(rl) = s.map().layer_by_name(&name).and_then(|l| l.raster.as_ref()) else { return Ok(None) };
        let turn = asked.turn_after(rl.turn);
        // The command refuses these itself.
        if rl.georef.is_some() || !moves_pixels(rl, turn) || rl.data.is_none() {
            return Ok(None);
        }
        let layer = rl.clone();
        let held = raster(s, p, "turning a scan")?;
        Ok(Some(super::reads::ahead("Move Scan", move_scan_key(p), move || -> TurnedScan { (held, turned_scan(&layer, bbox, turn)) })))
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (s, p);
        Ok(None)
    }
}

/// `raster.moveScan`: lays a scan over another longitude/latitude box (#5876), turned about its centre if asked (#5932). It
/// stays a scan: its placement is the new box (and angle), so it reopens there and a fit starts again from its file, which
/// `raster.georeference` with an extent doesn't leave.
/// Of a scan that is not turned, with no turn asked, no pixel is copied: the raster that describes where the scan lies is a new one, and it shares its bands with
/// the one Undo holds (`Bands` is copy on write), so the command is a few field writes and runs on the UI thread with nothing
/// to cancel. A turn makes new pixels from the file: the desktop app does it off the window ([`move_scan_ahead`]).
fn move_scan(s: &mut Session, p: &Value) -> CmdResult {
    let name = raster_name(s.map(), p)?.to_string();
    let asked = ScanMove::parse(p)?;
    let bbox = asked.bbox;
    let id = s.map().layer_by_name(&name).map(|l| l.id).ok_or_else(|| format!("no raster layer '{name}'"))?;
    let rl = s.map().layer(id).and_then(|l| l.raster.as_ref()).ok_or_else(|| format!("no raster layer '{name}'"))?;
    let turn = asked.turn_after(rl.turn);
    if rl.georef.is_some() {
        return Err(format!(
            "{name} is fitted to its control points: Apply Control Points fits it again from its file, and Undo puts it back where it was"
        ));
    }
    let held = rl.data.as_ref().ok_or_else(|| format!("{name}: its pixels aren't loaded"))?.preview_ok("moving the scan");
    if rl.placement.is_none() || held.georeferenced {
        return Err(format!("{name} is not a scan laid over the map: only one with no coordinates of its own is moved"));
    }
    let heavy = moves_pixels(rl, turn);
    let made = if heavy {
        let held = held.clone();
        let layer = rl.clone();
        let made = match super::reads::take::<TurnedScan>(s, &move_scan_key(p)) {
            Some((source, _)) if !Arc::ptr_eq(&source, &held) => {
                return Err(format!("{name}: the layer changed during the turn; try again"));
            }
            Some((_, done)) => done,
            // No read-ahead was taken: the window's own panes send a turn to the read queue, but the Assistant, MCP, a script line and
            // the file bridge reach this on their caller's thread (a scoped read is a reviewed list, and this command isn't on it).
            None => turned_scan(&layer, bbox, turn),
        };
        Some(made.map_err(|e| format!("{name}: {e}"))?)
    } else {
        None
    };
    // A turn made coarser to fit the computer's limit says so (the note rides on the raster, which also reopens with it).
    let coarser = made.as_ref().and_then(|r| {
        r.lost.iter().rev().find(|n| n.loss == Some(rustgis_data::loss::LossCode::ApproximatedScanTurn)).map(|n| n.text.clone())
    });
    let rl = s.map_mut().layer_mut(id).and_then(|l| l.raster.as_mut()).ok_or("no such layer")?;
    match made {
        Some(raster) => rl.data = Some(raster::LayerPixels::new(Arc::new(raster))),
        None => {
            let (data, placed) = rl
                .data
                .take()
                .ok_or("the scan's pixels aren't loaded")?
                .updated_anew("laying the scan over its new box", |scan| scan.place(bbox));
            rl.data = Some(data);
            placed.map_err(|e| format!("{name}: {e}"))?;
        }
    }
    rl.placement = Some(bbox);
    rl.turn = turn;
    if let Some(text) = coarser {
        s.notify_loss(rustgis_data::loss::LossCode::ApproximatedScanTurn, format!("{name}: {text}").into());
    }
    Ok(json!({"layer": id, "extent": bbox}))
}

/// A pan or zoom during Fit To Map View can change the placement even
/// when the raster is unchanged.
#[derive(Clone, Copy, PartialEq)]
enum Placement {
    Extent(GeoTransform, Crs),
    Points,
}

impl Placement {
    fn run(self, r: &Raster, p: &Value) -> Result<rustgis_map::RasterLayer, String> {
        match self {
            Self::Extent(gt, crs) => placed_layer(r, gt, crs, false),
            Self::Points => shift_layer(r, p),
        }
    }
}

struct PreparedPlacement {
    source: Arc<Raster>,
    placement: Placement,
    done: Result<rustgis_map::RasterLayer, String>,
}

fn placement_plan(s: &Session, p: &Value, r: &Raster) -> Result<(Placement, Option<rustgis_data::loss::Note>), String> {
    // An extent is placed in crs (or the map's system for "view"): pointsCrs, the control
    // points' system, would be passed over.
    if p.get("extent").is_some_and(|e| !e.is_null()) && crs_param_read(p, "pointsCrs")?.0.is_some() {
        return Err("pointsCrs goes with control points and a transform, not with an extent (one of four numbers takes crs)".into());
    }
    let mut crs = Crs::LonLat;
    let mut warning = None;
    let extent = match p.get("extent") {
        None | Some(Value::Null) => None,
        Some(Value::String(v)) if v == "view" => {
            if crs_param_read(p, "crs")?.0.is_some() {
                return Err("crs goes with an extent of four numbers; \"view\" is in the map's own system".into());
            }
            let (e, view_crs) = view_in_map_system(s)?;
            crs = view_crs;
            Some([e.min_x, e.min_y, e.max_x, e.max_y])
        }
        Some(Value::Array(e)) => {
            // Exactly four numbers: an entry that isn't one is refused, not passed over.
            let n: Vec<f64> = e.iter().map_while(|v| v.as_f64().filter(|v| v.is_finite())).collect();
            let (given, note) = crs_param_read(p, "crs")?;
            warning = note;
            let ([x0, y0, x1, y1], 4) = (n.as_slice(), e.len()) else {
                return Err("extent is [minX, minY, maxX, maxY] (degrees, or in crs)".into());
            };
            crs = given.unwrap_or(Crs::LonLat);
            Some([*x0, *y0, *x1, *y1])
        }
        Some(_) => return Err("extent is [minX, minY, maxX, maxY] (degrees, or in crs) or \"view\"".into()),
    };
    // An extent places the raster on its own: control points beside it would be passed over.
    if extent.is_some() && p.get("points").is_some_and(|v| !v.is_null()) {
        return Err("give either an extent or control points, not both".into());
    }
    if p.get("keepSource").is_some_and(|v| !v.is_null() && v != &Value::Bool(false)) {
        return Err(if p.get("keepSource") == Some(&Value::Bool(true)) {
            "keepSource goes with a transform, which fits the control points to the scan; without one the layer itself is placed".into()
        } else {
            "keepSource is true or false".into()
        });
    }
    // Without a transform the raster is placed where it is, its pixels kept: what only a warp
    // uses (a new layer or file for its result, a cell size, a resampling) would be passed over,
    // and the layer placed in place of a new one. Refused before anything is copied.
    if let Some(key) = ["name", "path", "cog", "cellSize", "resampling"].into_iter().find(|k| p.get(*k).is_some_and(|v| !v.is_null())) {
        return Err(format!("{key} goes with a transform, which warps the raster into a new grid; without one the layer itself is placed"));
    }
    if let Some([x0, y0, x1, y1]) = extent {
        if !(x0 < x1 && y0 < y1) {
            return Err("extent is [minX, minY, maxX, maxY]: each min below its max".into());
        }
        let gt = GeoTransform {
            origin_x: x0,
            origin_y: y1,
            pixel_width: (x1 - x0) / r.width as f64,
            pixel_height: -(y1 - y0) / r.height as f64,
        };
        return Ok((Placement::Extent(gt, crs), warning));
    }
    // Without a transform the points are degrees, placed as such.
    if crs_param_read(p, "crs")?.0.is_some() || crs_param_read(p, "pointsCrs")?.0.is_some() {
        return Err("control points without a transform are longitude and latitude: give transform to use pointsCrs and crs".into());
    }
    Ok((Placement::Points, None))
}

/// Shift and scale the file grid. On a turned scan this also reorders the pixels.
fn shift_layer(r: &Raster, p: &Value) -> Result<rustgis_map::RasterLayer, String> {
    if p.get("points").is_none_or(Value::is_null) {
        return Err("give control points or an extent".into());
    }
    // The points in use, read as a transform reads them: one left out ([…, false]) isn't used.
    let pts: Vec<[f64; 4]> = gcps(p)?.into_iter().filter(|g| g.on).map(|g| [g.col, g.row, g.x, g.y]).collect();
    if pts.len() < 2 {
        return Err("give at least two control points [column, row, lon, lat]".into());
    }
    // The points are in the file's pixels, as a transform's are; the layer may hold bigger ones.
    let ((sx, sy), (ox, oy)) = (r.file_pixels(), r.file_origin());
    let pts: Vec<[f64; 4]> = pts.into_iter().map(|[c, row, x, y]| [(c - ox) / sx, (row - oy) / sy, x, y]).collect();
    // y = a·t + b by least squares.
    let fit = |ts: &[f64], ys: &[f64]| -> Option<(f64, f64)> {
        let n = ts.len() as f64;
        let (mt, my) = (ts.iter().sum::<f64>() / n, ys.iter().sum::<f64>() / n);
        let stt: f64 = ts.iter().map(|t| (t - mt).powi(2)).sum();
        if stt < 1e-12 {
            return None;
        }
        let a = ts.iter().zip(ys).map(|(t, y)| (t - mt) * (y - my)).sum::<f64>() / stt;
        Some((a, my - a * mt))
    };
    let (cols, lons): (Vec<f64>, Vec<f64>) = pts.iter().map(|p| (p[0], p[2])).unzip();
    let (rows, lats): (Vec<f64>, Vec<f64>) = pts.iter().map(|p| (p[1], p[3])).unzip();
    let (ax, bx) = fit(&cols, &lons).ok_or("the control points need different columns")?;
    let (ay, by) = fit(&rows, &lats).ok_or("the control points need different rows")?;
    if !(ax > 0.0 && ay < 0.0) {
        return Err("the points must keep north up (longitude rising with columns, latitude falling with rows)".into());
    }
    let gt = GeoTransform { origin_x: bx, origin_y: by, pixel_width: ax, pixel_height: ay };
    placed_layer(r, gt, Crs::LonLat, true)
}

fn placed_layer(r: &Raster, gt: GeoTransform, crs: Crs, points: bool) -> Result<rustgis_map::RasterLayer, String> {
    let mut out = rebuild(r, gt, crs, points)?;
    // The same pixels, so the same values rounded when the file was read.
    out.rounded = r.rounded.clone();
    out.rounded_some = r.rounded_some.clone();
    layer_of(out)
}

/// The map view's rectangle and the system it is in, for fitting a raster to it: on a flat map of
/// the Earth, the view in the map's own units and system (Web Mercator's EPSG:3857, the map's EPSG
/// or ESRI code, or the definition of a preset or local view), so the raster fills the view as
/// drawn; on the globe and another body's map, the longitude and latitude box the view shows.
fn view_in_map_system(s: &Session) -> Result<(rustgis_geom::Extent, Crs), String> {
    let m = s.map();
    let (w, h) = s.view_size;
    // A turned or tilted view isn't a north-up rectangle a raster's grid can fill.
    if m.camera.bearing != 0.0 || m.camera.pitch != 0.0 {
        return Err("the map is turned or tilted: face north and look straight down (Reset North) to fit a raster to the view".into());
    }
    let flat_earth = m.body().is_earth() && !m.projection.is_globe();
    if flat_earth {
        let e = m.camera.extent(w, h);
        let crs = match &m.projection {
            rustgis_map::Projection::Custom(code) => match rustgis_map::projection::Projector::new(code)?.crs() {
                Some(c) => c,
                None => Crs::parse(&rustgis_map::projection::lookup(code)?.0)?,
            },
            // A local engineering drawing's view is in its own metres (#1971).
            rustgis_map::Projection::Engineering => Crs::Engineering,
            _ => Crs::WebMercator,
        };
        if [e.min_x, e.min_y, e.max_x, e.max_y].iter().any(|v| !v.is_finite()) || e.is_empty() {
            return Err("the map view shows no area to fit to".into());
        }
        // A world copy past the antimeridian is the same place within the world's ±180°; a view
        // wider than the world has no single place.
        if matches!(m.projection, rustgis_map::Projection::WebMercator) {
            let world = 2.0 * std::f64::consts::PI * rustgis_geom::MERCATOR_R;
            if e.width() > world || e.height() > world {
                return Err("the map view is wider than the world: zoom in to fit a raster to it".into());
            }
            let shift = ((e.min_x + world / 2.0) / world).floor() * world;
            let shift = if e.max_x - shift > world / 2.0 + 1e-6 { shift + world } else { shift };
            if e.min_x - shift < -world / 2.0 - 1e-6 {
                return Err("the map view crosses the antimeridian: pan it to one side to fit a raster to it".into());
            }
            return Ok((rustgis_geom::Extent::new(e.min_x - shift, e.min_y, e.max_x - shift, e.max_y), crs));
        }
        return Ok((e, crs));
    }
    let e = super::workspace::view_extent_of(m, (w, h));
    if e.is_empty() {
        return Err("the map view shows no part of the map to fit to".into());
    }
    Ok((e, Crs::LonLat))
}

/// A coordinate system given as an EPSG code or any text [`Crs::parse`] reads.
pub(crate) fn crs_param(s: &mut Session, p: &Value, key: &str) -> Result<Option<Crs>, String> {
    let (crs, warning) = crs_param_read(p, key)?;
    if let Some(w) = warning {
        s.say_warning(w);
    }
    Ok(crs)
}

/// [`crs_param`] without the session: the system, and the warning to give of a typed one
/// ([`super::parse_crs`]'s).
pub(crate) fn crs_param_read(p: &Value, key: &str) -> Result<(Option<Crs>, Option<rustgis_data::loss::Note>), String> {
    let bad = || format!("{key} is an EPSG code such as 32613 or \"EPSG:32613\"");
    match p.get(key) {
        None | Some(Value::Null) => Ok((None, None)),
        Some(Value::String(t)) => {
            let crs = Crs::parse_coded(t)?;
            let warning = rustgis_data::raster::wkt::typed_crs_note(t, crs).map(|note| note.prefixed("crs"));
            Ok((Some(crs), warning))
        }
        Some(v) => {
            let code = v
                .as_u64()
                .filter(|c| *c <= u64::from(u32::MAX))
                .ok_or_else(|| rustgis_data::error::ErrorCode::InvalidParameter.message(bad()))?;
            Crs::from_epsg(code as u32).map(|c| (Some(c), None)).ok_or_else(|| format!("unknown coordinate system EPSG:{code}"))
        }
    }
}

/// What a warp takes of the session, worked out as the command starts: the raster to warp, the
/// control points and the output's choices. [`WarpPlan::run`] needs nothing more of the
/// session, so it runs on any thread.
struct WarpPlan {
    source: Arc<Raster>,
    /// A scan kept adjustable (`keepSource`): its pixels are read from its file as the warp runs,
    /// not taken from the layer, whose own are an earlier fit's.
    from_file: Option<Box<RasterLayer>>,
    /// `keepSource`: the result stays the layer's own raster, with the fit kept (no layer is made).
    keep: bool,
    kind: Kind,
    points: Vec<Gcp>,
    options: warp::Options,
}

/// The warped raster: kept as a layer (its GeoTIFF bytes made) when no file is written, else as it
/// is, for the file to be written from.
enum WarpOut {
    Layer(Box<RasterLayer>),
    Raster(Box<Raster>),
}

/// How many warps and fits this thread has made, for the tests to tell a landing that took what was made
/// ahead from one that made it again (the answer is the same).
#[cfg(test)]
pub(crate) mod made {
    thread_local! {
        static COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }
    pub(super) fn note() {
        COUNT.with(|c| c.set(c.get() + 1));
    }
    pub(crate) fn count() -> usize {
        COUNT.with(std::cell::Cell::get)
    }
}

/// A warp's result, made by [`WarpPlan::run`] on any thread and taken by the command in the session.
struct Warped {
    out: WarpOut,
    /// The resampling used (a class raster is sampled by nearest, whatever was asked).
    used: String,
    /// What the command answers of the warp: its transform, systems, size, cell and extent.
    info: Value,
    /// The systems a warp made on a thread asked for and converted through (a missing datum grid
    /// placed some less accurately): its own thread's, said by the command as it lands.
    crs_used: Vec<(String, String)>,
    crs_converted: Vec<(String, String)>,
    /// A warp asked to write a file, made on a thread: the file staged beside its place (put there as the layer
    /// lands, so a Cancel leaves what was there), what its writer says, and what it answers of the file.
    written: Option<Staged>,
    /// The warped pixels, counted in what RustGIS holds until the result lands or is dropped, so a
    /// job that plans meanwhile plans around them (#6156).
    held: rustgis_data::memory::Holding,
}

/// A file written beside its place, to be put there once the layer that reads it is added.
struct Staged {
    file: rustgis_data::io::StagedWrite,
    notes: rustgis_data::loss::Notes,
    cog: Value,
    all_band_type: Option<raster::PixelType>,
}

impl WarpPlan {
    /// Warps the raster, looking at Cancel as it goes. Without a `path`, keep the result as a layer, its
    /// GeoTIFF made here (the encode is one step with no look inside it: Cancel is looked at before).
    /// The fit of the points is one step too, with no look inside it: it is bounded by the 1000
    /// points a fit takes (a spline's is cubic in them), and Cancel is looked at from the warp on.
    fn run(self, path: Option<&str>, cog: bool) -> Result<Warped, String> {
        #[cfg(test)]
        made::note();
        // The fit grows with the points (a spline's is cubic): made here, off the window.
        let fit = georef::fit(self.kind, &self.points)?;
        let warped = self.run_with_fit(fit, path.is_none())?;
        // The file becomes the layer's source. Check the actual warp (which can add alpha) before either writer starts.
        if cog && let (Some(path), WarpOut::Raster(out)) = (path, &warped.out) {
            let kept = raster::cogwrite::bands_written(out, 0).map_err(|e| super::exports::data_error(&e, path))?.len();
            if kept < out.band_count() {
                let code = rustgis_data::error::ErrorCode::CogBandLimit;
                return Err(code.message(format!(
                    "{path}: a cloud-optimised GeoTIFF would keep only {kept} of the warped layer's {} bands. {}",
                    out.band_count(),
                    code.spec().action
                )));
            }
        }
        Ok(warped)
    }

    fn run_with_fit(self, fit: georef::Fit, encode: bool) -> Result<Warped, String> {
        let source = match &self.from_file {
            // One step with no look inside it: Cancel is looked at before.
            Some(layer) => {
                rustgis_data::progress::check().map_err(|e| e.to_string())?;
                // The layer holds an earlier fit's pixels, and the file's are read beside them and the output:
                // refused, with a way out, where the memory planned for a job can't hold them.
                let made_on = layer.georef.as_ref().and_then(fit_source_size).or_else(|| {
                    // A turned scan (#5932) holds the turned picture of the file's pixels, of the size it was turned from.
                    let (w, h) = layer.turn.and(layer.data.as_ref()?.preview_ok("sizing a turned scan").turned_from())?;
                    Some((u64::from(w), u64::from(h)))
                });
                // A fit without its size (a hand-edited project) is refused before the file is read, not after.
                let Some((w, h)) = made_on else {
                    return Err("the fit has no valid picture size: Repair Data Source to the picture its fit was made on".into());
                };
                if let Some(data) = layer.preview_ok("checking source revision for georeferencing") {
                    // The encoded copy a new layer is made as is compressed, and not counted.
                    let (fw, fh) = layer.scan_exif.map_or((w, h), |exif| exif.file_size(w, h));
                    let requested = warp::requested_output_size(fw, fh, &fit, &self.options);
                    refuse_unplanned(
                        held_by_a_refit(w, h, data, requested),
                        1,
                        if self.keep { "fit again" } else { "make a layer from its file" },
                    )?;
                }
                let source = layer.read_source()?;
                // The file may have been replaced since the fit: its points are not in another picture's pixels.
                if made_on != Some((u64::from(source.width), u64::from(source.height))) {
                    return Err("the file is not the size its fit was made on: Repair Data Source to the picture it was made on".into());
                }
                Arc::new(source)
            }
            None => self.source.clone(),
        };
        if self.keep && self.from_file.is_none() {
            // As on open, the scan and the output are alive together: a first fit that would be refused there is
            // refused now, with the layer as it was.
            let (fw, fh) = source.file_grid().size();
            let requested = warp::requested_output_size(u64::from(fw), u64::from(fh), &fit, &self.options);
            refuse_unplanned(held_by_a_fit(&source, requested), 1, "fit")?;
        }
        if self.keep || self.from_file.is_some() {
            // A file's own scale is applied after a read: the warp a project makes as it opens, before that,
            // would not equal the one made here.
            // (keep_source_check and refuse_fitted already turn such a layer away; this stays as the last look at the file.)
            if source.in_physical_units {
                return Err(
                    "a scan fitted to its control points is not for a raster read in physical units (its file gives a scale and offset)"
                        .into(),
                );
            }
            // Past the memory budget a picture is read at reduced size: a fit kept on it would be made from
            // those pixels, and the project would make it so again on open, with no notice.
            if source.overview.is_some() {
                return Err(
                    "a scan fitted to its control points is not for a picture too large to read whole (it is read at reduced size): close other layers or crop the file first".into()
                );
            }
        }
        let (mut out, held) = warp::warp_holding(&source, &fit, &self.options)?;
        // What the file's read lost is the layer's too, as when the project opens it again.
        if self.keep || self.from_file.is_some() {
            after_source_losses(&mut out, source.lost.clone());
        }
        let used = warp::Method::Sample(self.options.resampling).used_on(&source).id().to_string();
        // Resampled from values rounded when the file was read, some or all of them.
        out.keep_rounded_mark(&source);
        let e = out.extent();
        let mut info = json!({
            "transform": self.kind.id(), "crs": self.options.crs.label(), "pointsCrs": self.options.points_crs.label(),
            "resampling": used, "width": out.width, "height": out.height, "bands": out.band_count(),
            "cellSize": out.transform.pixel_width, "extent": [e.min_x, e.min_y, e.max_x, e.max_y],
        });
        if self.keep {
            info["sourceSize"] = json!([source.width, source.height]);
            // The same in the file's own order: a scan turned by its EXIF orientation has its sides the other way round, and
            // the control points (and a click taken back through the fit) are in the file's pixels.
            let (file_width, file_height) = source.file_size();
            info["sourceFileSize"] = json!([file_width, file_height]);
        }
        if self.keep || self.from_file.is_some() {
            // The fit's misses, as the pane's own fit gives them for these points, for the pane to show after Apply.
            let per_point = georef::residuals(&fit, &self.points);
            info["rmse"] = pair(georef::rmse_of(&self.points, &per_point));
            info["residuals"] = per_point
                .into_iter()
                .map(|res| {
                    res.map_or(Value::Null, |x| json!({"pixels": [x.pixels.0, x.pixels.1], "map": [x.map.0, x.map.1], "leaveOneOut": null}))
                })
                .collect();
        }
        // The file's read is not needed past the warp: freed before the result is encoded.
        drop(source);
        // A kept scan's pixels are not encoded: only the raster is held.
        let encode = encode && !self.keep;
        let out = if encode {
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
            WarpOut::Layer(Box::new(layer_of(out)?))
        } else {
            WarpOut::Raster(Box::new(out))
        };
        Ok(Warped { out, used, info, crs_used: Vec::new(), crs_converted: Vec::new(), written: None, held })
    }
}

/// What reading the source lost, then what the warp says of its own output (#6156).
fn after_source_losses(out: &mut Raster, mut lost: rustgis_data::loss::Notes) {
    lost.extend(std::mem::take(&mut out.lost));
    out.lost = lost;
}

/// `keepSource` asked: only a scan with no coordinates, from a file or held bytes it is read from
/// again, fitted into its own layer.
fn keep_source_check(s: &Session, p: &Value) -> Result<(), String> {
    if p.get("keepSource").is_none_or(|v| v.is_null() || v == &Value::Bool(false)) {
        return Ok(());
    }
    if p.get("keepSource") != Some(&Value::Bool(true)) {
        return Err("keepSource is true or false".into());
    }
    if ["name", "path"].iter().any(|k| p.get(k).is_some_and(|v| !v.is_null())) {
        return Err("keepSource fits the layer itself: give no name or path".into());
    }
    let scan = raster_name(s.map(), p).ok().and_then(|n| s.map().layer_by_name(n)).and_then(|l| l.raster.as_ref());
    if !scan.is_some_and(RasterLayer::is_keepable_scan) {
        return Err(
            "keepSource is for a scan with no coordinates, read from a file on this computer or held in the project: this layer is not one"
                .into(),
        );
    }
    Ok(())
}

/// The layer's own raster with the warped pixels in it and the fit kept: what replaces it.
fn kept_source(
    s: &Session,
    layer: &str,
    warped: Arc<Raster>,
    p: &Value,
    source_size: Option<Value>,
    file_size: Option<Value>,
) -> Result<RasterLayer, String> {
    let mut kept = s.map().layer_by_name(layer).and_then(|l| l.raster.clone()).ok_or_else(|| format!("no raster layer '{layer}'"))?;
    // A read still under way for the old fit must not land over this one.
    kept.reset_replacement_read();
    kept.data = Some(raster::LayerPixels::new(warped));
    let mut fit = fit_of(p);
    // The size of the picture the points are in, to tell it from another when the file is read again.
    if let (Some(size), Some(fit)) = (source_size, fit.as_object_mut()) {
        fit.insert("sourceSize".into(), size);
    }
    if let (Some(size), Some(fit)) = (file_size, fit.as_object_mut()) {
        fit.insert("sourceFileSize".into(), size);
    }
    kept.georef = Some(fit);
    // A fitted scan is not turned: its fit starts from the file's pixels (#5932).
    kept.turn = None;
    Ok(kept)
}

/// What a layer keeps of a fit to make it again: the points and the choices that shape the warp.
fn fit_of(p: &Value) -> Value {
    let kept = ["points", "transform", "pointsCrs", "crs", "resampling", "cellSize"];
    Value::Object(kept.iter().filter_map(|k| p.get(*k).filter(|v| !v.is_null()).map(|v| ((*k).to_string(), v.clone()))).collect())
}

/// Lets the map crate warp a scan onto its fit as it is read: set again by every project read and session,
/// so no read runs before it.
pub(crate) fn register_georef() {
    rustgis_map::raster::set_georef_applier(warp_fitted_scan);
}

/// The width and height of the picture a saved fit was made on, when it holds two whole numbers for them.
fn fit_source_size(fit: &Value) -> Option<(u64, u64)> {
    match fit.get("sourceSize")?.as_array()?.as_slice() {
        [w, h] => Some((w.as_u64()?, h.as_u64()?)),
        _ => None,
    }
}

/// The width and height of the picture a saved fit was made on, in the file's own pixels (the sides swapped for a scan turned by
/// its EXIF orientation); a fit saved before that was kept has only the displayed size, which is the file's only for a square
/// picture (turning it changes nothing), so any other is refused and fitted again.
fn fit_file_size(fit: &Value) -> Option<(u64, u64)> {
    match fit.get("sourceFileSize").and_then(Value::as_array).map(Vec::as_slice) {
        Some([w, h]) => Some((w.as_u64()?, h.as_u64()?)),
        _ => fit_source_size(fit).filter(|(w, h)| w == h),
    }
}

/// What a refit holds together: the layer's own pixels (an earlier fit's, on the warp's grid, held until the warp
/// ends), the file's read (on the file's) and the output (from the requested `cellSize` grid when given, else
/// about as large as the larger of the file and held grids).
fn held_by_a_refit(file_width: u64, file_height: u64, own: &Raster, requested_output: Option<(u64, u64)>) -> u64 {
    let bands = own.band_count() as u64;
    let file = file_width.saturating_mul(file_height).saturating_mul(bands).saturating_mul(4);
    let held = u64::from(own.width).saturating_mul(u64::from(own.height)).saturating_mul(bands).saturating_mul(4);
    let out = match requested_output {
        Some((ow, oh)) => ow.saturating_mul(oh).saturating_mul(bands).saturating_mul(4),
        None => file.max(held),
    };
    file.saturating_add(held).saturating_add(out)
}

/// What a first fit or a project reopen holds together: the scan's pixels and the warped output
/// (from the requested `cellSize` grid when given, else about as large as the scan).
fn held_by_a_fit(source: &Raster, requested_output: Option<(u64, u64)>) -> u64 {
    let file =
        u64::from(source.width).saturating_mul(u64::from(source.height)).saturating_mul(source.band_count() as u64).saturating_mul(4);
    let out = match requested_output {
        Some((ow, oh)) => ow.saturating_mul(oh).saturating_mul(warp::output_band_count(source) as u64).saturating_mul(4),
        None => file,
    };
    file.saturating_add(out)
}

/// Refuses a fit that holds `copies` times `file_bytes` where the memory planned for a job can't hold them, with
/// a way out.
fn refuse_unplanned(file_bytes: u64, copies: u64, what: &str) -> Result<(), String> {
    refuse_over(file_bytes.saturating_mul(copies), rustgis_data::memory::planned(256 << 20, usize::MAX, 1) as u64, what)
}

/// The refusal for `need` bytes held together where `planned` can be held: what it says and the way out.
fn refuse_over(need: u64, planned: u64, what: &str) -> Result<(), String> {
    if need > planned {
        return Err(format!(
            "this scan is too large to {what} with the memory free now ({} MiB for its pixels held together): close other layers or crop the file first",
            need >> 20
        ));
    }
    Ok(())
}

/// A scan warped onto the fit its layer keeps ([`rustgis_map::RasterLayer::georef`]), as its file is
/// read: on the reader's thread, with Cancel looked at as the warp goes. Registered with the map crate.
pub(crate) fn warp_fitted_scan(r: Raster, fit: &Value) -> Result<Raster, String> {
    // Read at a reduced size (over this machine's memory budget, which can differ from the one that saved the
    // fit), the saved points are in pixels the picture doesn't have: refused, not warped.
    if r.overview.is_some() {
        return Err("the picture is too large to read whole here: its fit is in the pixels of the whole picture".into());
    }
    // The points are in the pixels of the file the fit was made on: another size is another picture. A fit
    // without its size, or with one that isn't two whole numbers, is refused too, not warped unchecked.
    if fit_source_size(fit) != Some((u64::from(r.width), u64::from(r.height))) {
        return Err(format!(
            "the file is {} × {} pixels, not the size its fit was made on: Repair Data Source to the picture it was made on",
            r.width, r.height
        ));
    }
    let (plan, _, _, notes) = warp_plan_of(fit, &Arc::new(r))?;
    let fitted = georef::fit(plan.kind, &plan.points)?;
    // The scan as read and the warped output are alive together: refused, with the layer opening with no pixels
    // and its notice, where the memory planned for a job can't hold them.
    let (fw, fh) = plan.source.file_grid().size();
    let requested = warp::requested_output_size(u64::from(fw), u64::from(fh), &fitted, &plan.options);
    refuse_unplanned(held_by_a_fit(&plan.source, requested), 1, "fit as the project opens")?;
    let lost = plan.source.lost.clone();
    #[cfg(test)]
    made::note();
    match plan.run_with_fit(fitted, false)?.out {
        WarpOut::Raster(out) => {
            let mut out = *out;
            after_source_losses(&mut out, lost);
            // What the Apply said of the systems it was given, said again as the project opens.
            for note in notes {
                out.lost.push(note);
            }
            Ok(out)
        }
        WarpOut::Layer(_) => Err("the warp made a layer, not a raster".into()),
    }
}

/// The key a warp made ahead is kept under, for the command to take it as it lands.
fn warp_key(p: &Value) -> String {
    format!("raster.georeference {p}")
}

/// The warp `p` asks for, its parameters checked: the plan, the file to write if any and the
/// layer to add the result as, if any.
fn warp_plan(
    s: &mut Session,
    p: &Value,
    r: &Arc<Raster>,
) -> Result<(WarpPlan, Option<String>, Option<String>, Vec<rustgis_data::loss::Note>), String> {
    super::exports::no_layer_file(s, p)?;
    keep_source_check(s, p)?;
    let (mut plan, path, new_layer, notes) = warp_plan_of(p, r)?;
    let layer = raster_name(s.map(), p)?;
    // Refuse before a warp writes or commits its file. A named result can get a map of its own (#6201).
    if new_layer.is_none() {
        check_replacement_system(s, layer, plan.options.crs)?;
    }
    if p.get("keepSource") == Some(&Value::Bool(true)) {
        // Never the layer's own warped pixels: a missing layer is an error, not a second warp over the first.
        let raster = s.map().layer_by_name(layer).and_then(|l| l.raster.clone()).ok_or("keepSource: no such raster layer")?;
        plan.keep = true;
        // A first fit warps the layer's own pixels (the file's, as it was read); a later one, or one of a turned scan (#5932),
        // reads the file again.
        if raster.georef.is_some() || raster.turn.is_some() {
            plan.from_file = Some(Box::new(raster));
        }
    } else if let Some(raster) = s.map().layer_by_name(layer).and_then(|l| l.raster.clone()) {
        // A fit with no keepSource of a fitted or turned scan (a new layer, or the layer's own raster replaced) is made from its
        // file, not from the pixels of its fit or turn.
        // A turn is only stored for a scan read from a file here or held in the project: one in a hand-edited project that isn't
        // is not read, as a keepSource's file isn't.
        if raster.turn.is_some() && !raster.is_keepable_scan() {
            return Err(format!(
                "{layer}: it is turned but is not a scan read from a file on this computer or held in the project: it is not fitted from its file"
            ));
        }
        if raster.georef.is_some() || raster.turn.is_some() {
            plan.from_file = Some(Box::new(raster));
        }
    }
    // What the session reads is never what is written: the layer's own file (the warp reads it, and a fit made again would read
    // the warp), another layer's or table's source, the open project. Said before anything is warped, ahead and here alike.
    super::exports::not_own_source(s, path.as_deref())?;
    super::exports::no_old_sidecar(path.as_deref())?;
    Ok((plan, path, new_layer, notes))
}

/// Whether the file a warp writes is a cloud-optimised GeoTIFF (the default) or a plain one (`cog` false).
fn cog_of(p: &Value) -> Result<bool, String> {
    match p.get("cog") {
        None | Some(Value::Null) => Ok(true),
        Some(v) => v.as_bool().ok_or_else(|| "cog is true or false".into()),
    }
}

/// [`warp_plan`] with nothing of the session: what a layer's kept fit is made again from.
fn warp_plan_of(p: &Value, r: &Arc<Raster>) -> Result<(WarpPlan, Option<String>, Option<String>, Vec<rustgis_data::loss::Note>), String> {
    let kind = ps(p, "transform")
        .and_then(Kind::parse)
        .ok_or("transform is similarity, affine, projective, polynomial2, polynomial3 or spline")?;
    let points = gcps(p)?;
    // Points are longitude/latitude unless said otherwise, and the output stays in their system
    // unless asked to reproject.
    // Their notes are the command's to say, once: the plan is made twice for a warp made ahead.
    let (points_crs, points_note) = crs_param_read(p, "pointsCrs")?;
    let points_crs = points_crs.unwrap_or(Crs::LonLat);
    let (crs, crs_note) = crs_param_read(p, "crs")?;
    let crs = crs.unwrap_or(points_crs);
    let notes: Vec<_> = points_note.into_iter().chain(crs_note).collect();
    let resampling = match p.get("resampling") {
        None | Some(Value::Null) => warp::Resampling::Bilinear,
        Some(v) => v.as_str().and_then(warp::Resampling::parse).ok_or("resampling is nearest, bilinear or cubic")?,
    };
    let cell = match p.get("cellSize") {
        None | Some(Value::Null) => None,
        Some(v) => Some(v.as_f64().filter(|c| c.is_finite() && *c > 0.0).ok_or("cellSize is a positive number, in the output's units")?),
    };
    let path = match p.get("path") {
        None | Some(Value::Null) => None,
        Some(v) => Some(v.as_str().filter(|t| is_tif(t)).ok_or("path is a *.tif or *.tiff file")?.to_string()),
    };
    // A cloud-optimised file unless `cog` says a plain one; it is the file's, so it needs a path.
    let cog = cog_of(p)?;
    if path.is_none() && p.get("cog").is_some_and(|v| !v.is_null()) {
        return Err(format!(
            "cog goes with path: it chooses the {} the warp is written as",
            if cog { "cloud-optimised GeoTIFF" } else { "plain GeoTIFF" }
        ));
    }
    let new_layer =
        ps(p, "name").map(str::trim).filter(|n| !n.is_empty()).map(|n| super::within("name", "a layer's name", n, 200)).transpose()?;
    let name = new_layer.clone().unwrap_or_else(|| r.name.clone());
    let options = warp::Options { crs, points_crs, resampling, cell, name };
    Ok((WarpPlan { source: r.clone(), from_file: None, keep: false, kind, points, options }, path, new_layer, notes))
}

/// On desktop, prepare a warp, a shift or an extent placement on a
/// worker with Cancel. The command accepts the result only while the source is
/// current. A warp that writes a file stages it beside the file's place, and the command puts it in place as the
/// layer lands (#4735). The browser has no worker.
pub(crate) fn georeference_ahead(s: &mut Session, p: &Value) -> Result<Option<super::reads::ReadWork>, String> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let asked = |k: &str| p.get(k).is_some_and(|v| !v.is_null());
        // Refused here too, so a read isn't started for a command that will refuse.
        if let Ok(name) = raster_name(s.map(), p) {
            refuse_fitted(s, p, name)?;
        }
        // A `path` with no transform is refused by the command.
        if (asked("path") && !asked("transform")) || (asked("extent") && asked("transform")) {
            return Ok(None);
        }
        if !asked("transform") {
            if !asked("points") && !asked("extent") {
                return Ok(None);
            }
            let source = raster(s, p, "checking the source coordinate system for a saved georeferencing fit")?;
            let (placement, _) = placement_plan(s, p, &source)?;
            let p = p.clone();
            return Ok(Some(super::reads::ahead("Georeference", warp_key(&p), move || {
                let done = placement.run(&source, &p);
                PreparedPlacement { source, placement, done }
            })));
        }
        let r = raster(s, p, "warping the held grid and reporting overview loss")?;
        let (plan, path, ..) = warp_plan(s, p, &r)?;
        let cog = cog_of(p)?;
        let source = plan.source.clone();
        Ok(Some(super::reads::ahead("Georeference", warp_key(p), move || {
            // The conversions this thread makes are its own: taken here, said by the command as it lands.
            let _ = rustgis_data::raster::crs::take_used();
            let _ = rustgis_data::raster::crs::take_approximated();
            // With a file to write the pixels are kept as they are warped, and written beside their place.
            let mut done = rustgis_data::raster::crs::on_worker(|| plan.run(path.as_deref(), cog));
            if let Ok(warped) = &mut done {
                warped.crs_used = rustgis_data::raster::crs::take_used();
                warped.crs_converted = rustgis_data::raster::crs::take_approximated();
                if let (Some(path), WarpOut::Raster(out)) = (&path, &warped.out) {
                    match stage_warp(out, path, cog) {
                        Ok(file) => warped.written = Some(file),
                        Err(e) => done = Err(e),
                    }
                }
            }
            (source, done)
        })))
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (s, p);
        Ok(None)
    }
}

/// A new layer made from a fitted scan's file with the points given (Generate Result): a transform, a name that is
/// text with something in it (a blank or other value names no layer, and would replace the scan) and no `keepSource`; a
/// `path` writes the layer's file as it is made (#6172). One rule for the refusal and for the effect the policy declares.
pub(crate) fn is_named_copy(p: &Value) -> bool {
    let given = |k: &str| p.get(k).is_some_and(|v| !v.is_null());
    given("transform") && ps(p, "name").is_some_and(|n| !n.trim().is_empty()) && p.get("keepSource") != Some(&Value::Bool(true))
}

/// Its pixels are an earlier fit's and the points are in the file's: only keepSource fits it again, from the file,
/// or a name with a transform makes a new layer from it (Generate Result).
fn refuse_fitted(s: &Session, p: &Value, layer: &str) -> Result<(), String> {
    let fitted = s.map().layer_by_name(layer).and_then(|l| l.raster.as_ref()).is_some_and(|r| r.georef.is_some());
    // A new layer made from its file with the points given (Generate Result) leaves the scan as it is.
    let copy = is_named_copy(p);
    // Its file is read as a keepSource's is: a layer fitted in a hand-edited project with a web address or no file is not one.
    if copy && fitted && !s.map().layer_by_name(layer).and_then(|l| l.raster.as_ref()).is_some_and(RasterLayer::is_keepable_scan) {
        return Err(format!(
            "{layer} is fitted to its control points but is not a scan read from a file on this computer or held in the project: no new layer is made from it"
        ));
    }
    if fitted && p.get("keepSource") != Some(&Value::Bool(true)) && !copy {
        return Err(format!(
            "{layer} is fitted to its control points: Apply Control Points (keepSource with a transform) fits it again from its file, and a name with a transform makes a new layer from it"
        ));
    }
    // Its points are in the file's pixels and its own are the turned picture's: a fit starts again from the file, a shift and
    // scale by points would not (#5932). Here, so the read made ahead of the command isn't started for what it refuses.
    let turned = s.map().layer_by_name(layer).and_then(|l| l.raster.as_ref()).is_some_and(|r| r.turn.is_some());
    if turned && p.get("transform").is_none_or(Value::is_null) && p.get("points").is_some_and(|v| !v.is_null()) {
        return Err(format!(
            "{layer} is turned: its points are in the file's pixels, so give a transform (the fit starts again from the file), or turn it back to 0 with raster.moveScan"
        ));
    }
    Ok(())
}

/// Writes a warp's file beside its place, on the thread it was made on: [`warp_to_fit`] puts it there.
fn stage_warp(out: &Raster, path: &str, cog: bool) -> Result<Staged, String> {
    use super::raster::{RESULT_BAND, plain_bytes, plain_room, write_cog_staged, write_plain_staged};
    let mut all_band_type = None;
    let (wrote, file) = if cog {
        write_cog_staged(out, 0, path, RESULT_BAND)?
    } else {
        let (bytes, kind) = plain_bytes(out, path, plain_room())?;
        all_band_type = kind;
        write_plain_staged(out, 0, kind.is_some(), path, RESULT_BAND, Some(&bytes))?
    };
    let cog = wrote.answer.get("cog").cloned().unwrap_or(Value::Null);
    Ok(Staged { file, notes: wrote.notes, cog, all_band_type })
}

/// `raster.georeference` with a transform: fits the control points and warps the raster onto a
/// north-up grid in the output coordinate system (see `rustgis_analysis::warp`). The warp is the
/// work that grows with the raster: the desktop app makes it ahead on a thread ([`georeference_ahead`]),
/// and what is done here is putting its layer in the session.
fn warp_to_fit(s: &mut Session, p: &Value, layer: &str, r: &Arc<Raster>) -> CmdResult {
    let (plan, path, new_layer, notes) = warp_plan(s, p, r)?;
    let cog = cog_of(p)?;
    for note in notes {
        s.say_warning(note);
    }
    // Taken only if it was made from the raster the layer holds now: its pixels can be replaced while the
    // warp runs (an Undo, a shift and scale). That is said, not warped again here: the work that grows
    // with the raster stays off the window, and the request is made again as it stands.
    let warped = match super::reads::take::<(Arc<Raster>, Result<Warped, String>)>(s, &warp_key(p)) {
        Some((source, done)) if Arc::ptr_eq(&source, r) => done?,
        Some(_) => return Err(format!("{layer}: the layer changed while the warp ran; apply the control points again")),
        None => plan.run(path.as_deref(), cog)?,
    };
    // Held until the command returns, when the session counts the layer itself.
    let Warped { out, used, mut info, crs_used, crs_converted, written, held: _held } = warped;
    s.crs_used_elsewhere.extend(crs_used);
    s.crs_converted_elsewhere.extend(crs_converted);
    {
        let held = match &out {
            WarpOut::Layer(rl) => rl.preview_ok("reporting the warp's overview loss").map(std::sync::Arc::as_ref),
            WarpOut::Raster(raster) => Some(raster.as_ref()),
        };
        if let Some(held) = held {
            report_resampled_classes(s, r, held, &used);
        }
    }
    // A kept scan is warped from its whole file, not from the overview its layer may hold.
    let keep = p.get("keepSource") == Some(&Value::Bool(true));
    if let Some((fw, fh)) = r.overview.filter(|_| !keep) {
        s.notify_loss(
            rustgis_data::loss::LossCode::ApproximatedOverview,
            crate::notice_text::NoticeText::format(
                "{name}: warped at reduced resolution, from its {width} × {height} overview of the {full_width} × {full_height} raster",
                [
                    ("name", r.name.clone().into()),
                    ("width", r.width.to_string().into()),
                    ("height", r.height.to_string().into()),
                    ("full_width", fw.to_string().into()),
                    ("full_height", fh.to_string().into()),
                ],
            ),
        );
        info["warpedFromOverview"] = json!({"width": r.width, "height": r.height, "of": [fw, fh]});
    }
    // A kept scan holds only the warp's pixels (no GeoTIFF is made of them); its file and the fit stay.
    // A file written is the layer's source; without one the pixels are kept in the project.
    let rl = match (out, &path) {
        (WarpOut::Raster(out), None) if keep => {
            kept_source(s, layer, Arc::new(*out), p, info.get("sourceSize").cloned(), info.get("sourceFileSize").cloned())?
        }
        // The plan makes no layer for a kept scan.
        (WarpOut::Layer(_), None) if keep => return Err("the warp was made for a layer; ask again".into()),
        (WarpOut::Raster(out), Some(path)) => {
            // A warp made ahead wrote its file beside its place, the source being the one it was made from; one made here
            // writes it now. Either is put in place the same way, with what its writer said joined to a failure.
            let Staged { file, notes, cog: details, all_band_type } = match written {
                Some(staged) => staged,
                None => stage_warp(&out, path, cog)?,
            };
            let said: Vec<String> = notes.texts().map(str::to_string).collect();
            let with_said = |error: String| if said.is_empty() { error } else { format!("{error} ({})", said.join("; ")) };
            // Again now that it is written: a sidecar can appear while the warp runs.
            #[cfg(not(target_arch = "wasm32"))]
            super::exports::refuse_sidecar(file.destination(), true).map_err(with_said)?;
            file.commit().map_err(|e| with_said(super::exports::io_error(&e, path)))?;
            for note in notes {
                s.say_written(note);
            }
            info["cog"] = details;
            if all_band_type == Some(raster::PixelType::Float32) && out.data_type != "Float32" {
                report_float_warp(s, path, &out);
            }
            info["path"] = json!(path);
            RasterLayer::from_path(*out, path.clone())
        }
        (WarpOut::Layer(rl), None) => *rl,
        // The warp was made for the other case (the plan asked for): not one the command takes.
        (WarpOut::Raster(out), None) => layer_of(*out)?,
        (WarpOut::Layer(_), Some(_)) => return Err("the warp was made for a layer; ask again".into()),
    };
    let v = match new_layer {
        Some(n) => super::raster::add_raster(s, &n, rl)?,
        None => replace_layer(s, layer, rl)?,
    };
    if let (Some(o), Some(i)) = (info.as_object_mut(), v.as_object()) {
        for (k, val) in i {
            o.entry(k.clone()).or_insert_with(|| val.clone());
        }
    }
    Ok(info)
}

/// What an `extent` that isn't one is told.
const EXTENT: &str = "extent is a polygon layer's name, [west, south, east, north] in degrees, or \"view\"";

/// `raster.project`: the layer on a grid of another coordinate system, cell size, origin and
/// extent, or on another raster's grid, each cell sampled at its centre or taken from every
/// pixel whose centre falls in it (see `rustgis_analysis::warp::project`). A new layer.
///
/// Made on another thread from the app, with progress and Cancel ([`project_work`]).
fn project_raster(s: &mut Session, p: &Value) -> CmdResult {
    super::workflows::made_or_ran(s, p, "raster.project")
}

#[cfg(not(target_arch = "wasm32"))]
#[path = "project_blocks.rs"]
mod project_blocks;

/// What `raster.project` reads of the session (the raster, shared, and the grid as its parameters
/// give it), and the work that sizes the grid, projects the raster, writes the GeoTIFF to `path`
/// when given and makes the layer; its notices are said once the layer is added.
pub(crate) fn project_work(s: &Session, p: &Value) -> Result<super::workflows::Work, String> {
    super::exports::no_layer_file(s, p)?;
    let r = raster(s, p, "projecting the held grid and reporting overview loss")?;
    r.require_coordinates_coded()?;
    let method = match p.get("resampling") {
        None | Some(Value::Null) => warp::Method::Sample(warp::Resampling::Nearest),
        Some(v) => v.as_str().and_then(warp::Method::parse).ok_or("resampling is nearest, bilinear, cubic, average or mode")?,
    };
    // Before the grid, which has notices to give.
    let path = tif_path(p)?;
    super::exports::not_own_source(s, path.as_deref())?;
    super::exports::no_old_sidecar(path.as_deref())?;
    let out_name = name(p, format!("{} projected", r.name))?;
    let (spec, notes) = grid_spec(s, p, r.crs)?;
    #[cfg(not(target_arch = "wasm32"))]
    let streaming = super::in_blocks::project_candidate(&input(s, p)?).map(|reading| {
        let allowed = reading.refused_in_script(s);
        let folder = if path.is_none() { super::in_blocks::results_folder(s).map(Some) } else { Ok(None) };
        (reading, allowed, folder)
    });

    Ok(Box::new(move || {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some((reading, allowed, folder)) = streaming
            && let Some(chunk) = super::in_blocks::project_read(&reading).map_err(|e| with_notes(e, &notes))?
        {
            allowed?;
            return project_blocks::run(&reading, chunk, spec, notes, method, out_name, path, folder?);
        }

        let mut notes = notes;
        // Kept apart from the other notes: their texts are translated where they are shown.
        let mut losses = Vec::new();
        // What a run that fails had to say goes with its error.
        let made = (|| -> Result<super::workflows::Made, String> {
            let grid = spec.finish(&mut notes, |crs| warp::footprint_in(&r, crs).map(|(bounds, pixel)| (bounds, Some(pixel))))?;
            let out = warp::project(&r, &grid, method, out_name.clone())?;
            let used = method.used_on(&r);
            let e = out.extent();
            let mut info = json!({
                "name": out_name, "crs": grid.crs.label(), "resampling": used.id(), "width": out.width, "height": out.height, "bands": out.band_count(),
                "cellSize": [grid.cell_x, grid.cell_y], "corner": [grid.min_x, grid.max_y], "extent": [e.min_x, e.min_y, e.max_x, e.max_y],
            });
            losses.extend(resampled_classes(&r, &out, used.id()).map(|text| (rustgis_data::loss::LossCode::DroppedClassNames, text)));
            if let Some((fw, fh)) = r.overview {
                losses.push((
                    rustgis_data::loss::LossCode::ApproximatedOverview,
                    crate::notice_text::NoticeText::format(
                        "{name}: projected at reduced resolution, from its {width} × {height} overview of the {full_width} × {full_height} raster",
                        [
                            ("name", r.name.clone().into()),
                            ("width", r.width.to_string().into()),
                            ("height", r.height.to_string().into()),
                            ("full_width", fw.to_string().into()),
                            ("full_height", fh.to_string().into()),
                        ],
                    ),
                ));
                info["projectedFromOverview"] = json!({"width": r.width, "height": r.height, "of": [fw, fh]});
            }
            // A file written is the layer's source; without one the pixels are kept in the project.
            // Written beside it, the file is put in its place as the layer is added: a run cancelled
            // before then leaves the file there as it was.
            let (mut written, mut staged) = (rustgis_data::loss::Notes::new(), None);
            let rl = match &path {
                Some(path) => {
                    let (wrote, file) = super::raster::write_cog_staged(&out, 0, path, super::raster::RESULT_BAND)?;
                    written = wrote.notes;
                    staged = Some(file);
                    info["path"] = json!(path);
                    info["cog"] = wrote.answer.get("cog").cloned().unwrap_or(Value::Null);
                    RasterLayer::from_path(out, path.clone())
                }
                None => layer_of(out)?,
            };
            let (notes, losses) = (std::mem::take(&mut notes), std::mem::take(&mut losses));
            // Said with the error should its file not go in place.
            let said: Vec<String> = notes
                .iter()
                .map(|(n, _)| n.text.clone())
                .chain(losses.iter().map(|(_, text)| text.english()))
                .chain(written.texts().map(str::to_string))
                .collect();
            let asked = out_name.clone();
            let then: super::workflows::Then = Box::new(move |s: &mut Session, v: &mut Value| {
                say(s, notes);
                for (code, text) in losses {
                    s.notify_loss(code, text);
                }
                for note in written {
                    s.say_written(note);
                }
                // The name the layer got (another may hold the one asked for: "… projected (2)").
                let id = v.get("layer").and_then(Value::as_u64).and_then(|id| u32::try_from(id).ok());
                v["name"] = json!(id.and_then(|id| s.map().layer(id)).map_or(asked, |l| l.name.clone()));
            });
            let made = super::workflows::made_layer(out_name.clone(), rl, Some(info), Some(then));
            Ok(match staged {
                Some(file) => made.committing(file, said),
                None => made,
            })
        })();
        notes.extend(losses.into_iter().map(|(code, text)| (rustgis_data::loss::Note::loss(code, text.english()), false)));
        made.map_err(|e| with_notes(e, &notes))
    }))
}

/// The file has been committed. Its Float32 alpha has the same opacity but a different numeric
/// scale on reopen. A type change alone (e.g. to keep empty corners) doesn't change the samples.
fn report_float_warp(s: &mut Session, path: &str, out: &Raster) {
    use crate::notice_text::NoticeText;
    let mark = s.notice_mark();
    let path = ("path", path.to_string().into());
    let source = ("type", out.data_type.clone().into());
    let opaque = raster::alpha_max(&out.data_type);
    if let Some(i) = alpha_band(out).filter(|_| opaque > 1.0) {
        s.notify_loss(
            LossCode::ChangedAlphaScale,
            NoticeText::format(
                "{path}: {type} pixels written as Float32, with alpha in band {band} divided by {divisor} to keep its opacity",
                [path, source, ("band", (i + 1).to_string().into()), ("divisor", opaque.to_string().into())],
            ),
        );
    } else {
        s.notify_text(NoticeText::format("{path}: {type} pixels written as Float32", [path, source]), false);
    }
    s.retain_written_notices(mark);
}

/// Report categorical labels removed by value-mixing resampling, with bounded band numbers.
fn report_resampled_classes(s: &mut Session, source: &Raster, out: &Raster, method: &str) {
    if let Some(text) = resampled_classes(source, out, method) {
        s.notify_loss(rustgis_data::loss::LossCode::DroppedClassNames, text);
    }
}

/// What [`report_resampled_classes`] says, if any label was removed.
fn resampled_classes(source: &Raster, out: &Raster, method: &str) -> Option<crate::notice_text::NoticeText> {
    let mut count = 0usize;
    let mut bands = Vec::new();
    for (i, band) in source.bands.iter().enumerate() {
        if band.classes.iter().any(|name| !name.is_empty()) && out.bands.get(i).is_some_and(|b| b.classes.is_empty()) {
            count += 1;
            if bands.len() < 16 {
                bands.push((i + 1).to_string());
            }
        }
    }
    (count > 0).then(|| {
        let named = bands.len();
        let bands = crate::notice_text::NoticeText::list(bands.into_iter().map(Into::into));
        let bands = if count > named {
            crate::notice_text::NoticeText::format(
                "{bands}, … ({count} more)",
                [("bands", bands), ("count", (count - named).to_string().into())],
            )
        } else {
            bands
        };
        crate::notice_text::NoticeText::format(
            "{name}: class names of {count} band(s) ({bands}) not kept under {method}: resampling can mix their values",
            [
                ("name", source.name.clone().into()),
                ("count", count.to_string().into()),
                ("bands", bands),
                ("method", method.to_string().into()),
            ],
        )
    })
}

/// The largest whole number a raster's 32-bit float pixels hold exactly.
const EXACT_WHOLE: f64 = 16_777_216.0;

/// `raster.rasterize`: a polygon layer's selected (or all) features, less those its definition query
/// hides, burned onto a grid given as `raster.project`'s is, each cell whose centre falls in a
/// polygon taking its field's value, a text field's code or one `value` (see
/// `rustgis_analysis::warp::rasterize`). A new layer, and for a text field a table of its codes.
///
/// Made on another thread from the app, with progress and Cancel:
/// its grid's sizing and the burn look at Cancel ([`rasterize_work`]).
fn rasterize(s: &mut Session, p: &Value) -> CmdResult {
    super::workflows::made_or_ran(s, p, "raster.rasterize")
}

/// What `raster.rasterize` reads of the session (the polygons and their values, the grid as its
/// parameters give it), and the work that sizes the grid, burns the polygons, writes the GeoTIFF to
/// `path` when given and makes the layer; once it is added, its notices are said and a text
/// field's class table is added.
pub(crate) fn rasterize_work(s: &Session, p: &Value) -> Result<super::workflows::Work, String> {
    super::exports::no_layer_file(s, p)?;
    let ln = rasterize_name(s.map(), p)?;
    let l = s.map().layer_by_name(ln).filter(|l| l.raster.is_none()).ok_or_else(|| format!("no vector layer '{ln}'"))?;
    let ds = &l.dataset;
    if ds.geometry_type != GeometryType::Polygon {
        return Err(format!("{ln} is not a polygon layer"));
    }
    if ds.windowed {
        return Err(format!("{ln}: load all its features first (Layers › Load All Features)"));
    }
    // What a polygon gives: a field's value (the field and its type), or one value.
    let (field, value) = match (p.get("field").filter(|v| !v.is_null()), p.get("value").filter(|v| !v.is_null())) {
        (Some(_), Some(_)) => return Err("give a field or a value, not both".into()),
        (Some(f), None) => {
            let f = f.as_str().ok_or("field is a field's name")?;
            let i = ds.field_index(f).ok_or_else(|| format!("{ln}: no field '{f}'"))?;
            let ty = ds.fields.get(i).map(|f| f.ty).ok_or_else(|| format!("{ln}: no field '{f}'"))?;
            (Some((i, ty)), 1.0)
        }
        (None, Some(v)) => (None, v.as_f64().filter(|v| v.is_finite() && v.abs() <= f64::from(f32::MAX)).ok_or("value is a number")?),
        (None, None) => (None, 1.0),
    };
    let nodata = match p.get("nodata") {
        None | Some(Value::Null) => 0.0,
        Some(v) => v.as_f64().filter(|v| v.is_finite() && v.abs() <= f64::from(f32::MAX)).ok_or("nodata is a number")?,
    };
    let path = tif_path(p)?;
    super::exports::not_own_source(s, path.as_deref())?;
    super::exports::no_old_sidecar(path.as_deref())?;
    let out_name = name(p, format!("{ln} raster"))?;
    let selection = l.selection.clone();
    let query = l.definition_query.clone();
    // Burned from the system the layer holds its coordinates in (none of it converted when the
    // grid is in it too), by default onto a grid in it when it is a projected one: a geographic or
    // geocentric one (an ECEF layer) has no plane for a grid, so it takes the one the layer was read
    // in. Web Mercator and the world projections are planes a grid is laid on, unlike the analysis
    // plane `works_in` excludes them from.
    let held = ds.coord_crs();
    let projected = held != Crs::LonLat && !held.is_geographic() && !held.is_geocentric();
    let crs = if projected { held } else { ds.crs.unwrap_or(Crs::LonLat) };
    let (spec, notes) = grid_spec(s, p, crs)?;
    // Without a grid, its cells are given: no polygon sets a cell size.
    if matches!(spec, GridSpec::Build { cell: None, .. }) {
        return Err(with_notes("cellSize is required: a number, or [x, y], in the output's units, or a grid".into(), &notes));
    }
    let extent_given = p.get("extent").is_some_and(|v| !v.is_null());
    // The layer's rows are shared, not copied: every pass over the polygons runs on the work's
    // thread, which looks at Cancel every few thousand features or vertices in each, and between
    // shapes as it burns.
    let ds = ds.clone();
    let ln = ln.to_string();
    Ok(Box::new(move || {
        // Kept apart from the other notes: its text is translated where it is shown.
        let mut query_notice = None;
        let mut notes = notes;
        // What a run that fails had to say goes with its error.
        // Taken by the work, so the layer's rows are let go of once its polygons are collected
        // (an edit meanwhile then copies them only while they're still read).
        let mut ds = Some(ds);
        let made = (|| -> Result<super::workflows::Made, String> {
            let ds = ds.take().ok_or("the work ran twice")?;
            // The features burned: the selection, else all, less those the layer's definition query
            // hides, in the layer's order (a later one wins).
            let mut rows: Vec<usize> = if selection.is_empty() { (0..ds.features.len()).collect() } else { selection };
            rows.sort_unstable();
            rows.dedup();
            // Matched a row at a time in the loop below, which looks at Cancel, with the matcher the
            // tools' [`rustgis_map::Layer::resolve_rows`] uses. A query that can't be read isn't applied,
            // as on the map and in the tools, and is said.
            let query = match rustgis_data::rows::Query::compile(query.as_deref(), &ds) {
                Ok(query) => Some(query),
                Err(e) => {
                    query_notice = unreadable_query(&ln, e);
                    None
                }
            };
            let env = rustgis_data::query::Env::default();
            let (mut no_value, mut no_polygon, mut hidden) = (0, 0, 0usize);
            let mut burns: Vec<(Vec<Vec<Vec<Coord>>>, rustgis_data::Value)> = Vec::new();
            for (k, row) in rows.into_iter().enumerate() {
                // Each checked and copied: Cancel is looked at every few thousand.
                if k % 4096 == 0 {
                    rustgis_data::progress::check().map_err(|e| e.to_string())?;
                }
                let Some(feature) = ds.features.row(row) else { continue };
                if query.as_ref().is_some_and(|q| !q.matches(&ds, row, &env)) {
                    hidden += 1;
                    continue;
                }
                let parts = match feature.geometry().as_deref() {
                    Some(Geometry::Polygon(polys)) => rasterops::validated_polygon_parts(polys).ok(),
                    _ => None,
                };
                let Some(parts) = parts else {
                    no_polygon += 1;
                    continue;
                };
                let v = match field {
                    Some((i, _)) => ds.value(row, i).to_value(),
                    None => rustgis_data::Value::Float(value),
                };
                burns.push((parts, v));
            }
            if hidden > 0 && burns.is_empty() && no_polygon == 0 {
                return Err(format!("{ln}: its definition query hides every feature the tool would read"));
            }
            // Of the values burned alone: a feature left out doesn't change how they compare.
            let zone = field.and_then(|(i, _)| ds.zone_of(i)).filter(|_| rustgis_data::zone::mixed(burns.iter().map(|(_, v)| v.view())));
            // A text or date field's values become codes 1 to n, in sorted order: text by its text, dates
            // and date-times by instant (one moment at two offsets is one class, labelled as first seen).
            let text = field.is_some_and(|(_, ty)| ty == FieldType::Text || ty.is_temporal());
            let temporal = field.is_some_and(|(_, ty)| ty.is_temporal());
            #[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
            enum ClassKey {
                Instant(rustgis_data::Moment),
                Text(String),
            }
            let key = |v: &rustgis_data::Value| {
                if temporal { v.view().same_moment_key(zone).map(ClassKey::Instant) } else { text_of(v).map(ClassKey::Text) }
            };
            let mut labels = std::collections::BTreeMap::new();
            // Each pass over the features looks at Cancel every few thousand, as the first.
            let look = |k: usize| if k.is_multiple_of(4096) { rustgis_data::progress::check().map_err(|e| e.to_string()) } else { Ok(()) };
            if text {
                for (n, (_, v)) in burns.iter().enumerate() {
                    look(n)?;
                    if let (Some(k), Some(label)) = (key(v), text_of(v)) {
                        labels.entry(k).or_insert(label);
                    }
                }
            }
            let keys: Vec<ClassKey> = labels.keys().cloned().collect();
            let classes: Vec<String> = labels.into_values().collect();
            // Whole numbers: codes, one value, or a field that isn't a floating-point one.
            let whole_field = field.is_none_or(|(_, ty)| ty != FieldType::Double);
            let what = field.and_then(|(i, _)| ds.fields.get(i)).map_or("value", |f| f.name.as_str()).to_string();
            drop(ds);
            let mut shapes = Vec::with_capacity(burns.len());
            let mut rounded = 0;
            for (k, (parts, v)) in burns.into_iter().enumerate() {
                look(k)?;
                let x = if text { key(&v).and_then(|k| keys.binary_search(&k).ok()).map(|i| i as f64 + 1.0) } else { v.as_f64() };
                let Some(x) = x else {
                    no_value += 1;
                    continue;
                };
                if x.abs() > f64::from(f32::MAX) {
                    return Err(format!("{ln}: {what} {x} is past the range of a raster's 32-bit pixels"));
                }
                if whole_field && x.fract() == 0.0 && x.abs() > EXACT_WHOLE {
                    // Only a numeric field's numbers can be given as text instead.
                    let hint = if field.is_some() && !text { "; a text field gives codes instead" } else { "" };
                    return Err(format!("{ln}: {what} {x} is more than a raster's pixels hold exactly ({EXACT_WHOLE}){hint}"));
                }
                // As a pixel holds them: a value that rounds to the no-data value would be lost.
                if x as f32 == nodata as f32 {
                    let of = if text { format!(", the code of {:?},", text_of(&v).unwrap_or_default()) } else { String::new() };
                    return Err(format!("{ln}: {what} {x}{of} is the no-data value: give another nodata"));
                }
                rounded += usize::from(f64::from(x as f32) != x);
                shapes.push(warp::Shape { parts, value: x as f32 });
            }
            if shapes.is_empty() {
                return Err(format!("{ln} has no polygons with a value to burn"));
            }
            // By default, the projected system the layer holds its coordinates in (else the one it was read in) and
            // the polygons' bounds.
            let mut unsized_by = 0usize;
            let grid = spec.finish(&mut notes, |crs| {
                // (Asked for only when the grid's bounds aren't given.)
                if crs == held && projected {
                    let mut held_bounds = Extent::EMPTY;
                    for (k, c) in shapes.iter().flat_map(|s| s.parts.iter().flatten().flatten()).enumerate() {
                        look(k)?;
                        held_bounds.expand(*c);
                    }
                    return Ok(([held_bounds.min_x, held_bounds.min_y, held_bounds.max_x, held_bounds.max_y], None));
                }
                // Otherwise the bounds of the polygons' box in longitude/latitude, as before. A place the
                // layer's system can't give there (a missing one aside) doesn't size the grid, and is
                // said when the grid takes these bounds (no extent given).
                let to = held.to(Crs::LonLat).map_err(|e| format!("{ln}: {e}"))?;
                let mut lonlat = Extent::EMPTY;
                // A conversion a vertex: Cancel is looked at every few thousand (once a probe is
                // installed, see above).
                for (i, c) in shapes.iter().flat_map(|s| s.parts.iter().flatten().flatten()).filter(|c| c.is_finite()).enumerate() {
                    if i % 4096 == 0 {
                        rustgis_data::progress::check().map_err(|e| e.to_string())?;
                    }
                    match to.point(*c) {
                        Some(c) => lonlat.expand(c),
                        None => unsized_by += 1,
                    }
                }
                let mut b =
                    warp::bounds_in([lonlat.min_x, lonlat.min_y, lonlat.max_x, lonlat.max_y], crs).map_err(|e| format!("{ln}: {e}"))?;
                // Taking in the vertices as the burn places them: between two datums the direct operation
                // lands apart from the route through WGS 84 (half a metre for DHDN and ETRS89).
                if held != Crs::LonLat
                    && let Some(q) = warp::placed_bounds(held, crs, &shapes).map_err(|e| format!("{ln}: {e}"))?
                {
                    b = [b[0].min(q[0]), b[1].min(q[1]), b[2].max(q[2]), b[3].max(q[3])];
                }
                Ok((b, None))
            })?;
            if unsized_by > 0 && !extent_given {
                notes.push((
                    rustgis_data::loss::Note::loss(
                        rustgis_data::loss::LossCode::DroppedGeometry,
                        format!(
                        "{ln}: {unsized_by} {} that can't be placed in longitude/latitude {} left out of the grid's extent: check {} coordinates and the layer's coordinate system",
                        if unsized_by == 1 { "vertex" } else { "vertices" },
                        if unsized_by == 1 { "was" } else { "were" },
                        if unsized_by == 1 { "its" } else { "their" }
                    ),
                    ),
                    false,
                ));
            }
            // The smallest pixel type the GeoTIFF writer keeps that holds every value and the no-data.
            let whole =
                |max: f64| shapes.iter().map(|s| f64::from(s.value)).chain([nodata]).all(|v| v.fract() == 0.0 && (0.0..=max).contains(&v));
            let data_type = if whole(255.0) {
                "UInt8"
            } else if whole(65_535.0) {
                "UInt16"
            } else {
                "Float32"
            };
            let burned = warp::rasterize_in(&grid, held, &shapes, nodata as f32)
                .map_err(|e| rustgis_data::error::ErrorCode::with_context(&e, &ln))?;
            if burned.cells == 0 {
                return Err(format!(
                    "no cell centre of the grid falls inside {ln}'s polygons: give a smaller cellSize, or a grid over them"
                ));
            }
            let (w, h) = (u32::try_from(grid.width).map_err(|e| e.to_string())?, u32::try_from(grid.height).map_err(|e| e.to_string())?);
            let out = Raster::new(&out_name, w, h, vec![burned.data], grid.transform(), grid.crs, Some(nodata), ColorHint::Gray, data_type)
                .map_err(|e| e.to_string())?;
            let mut info = json!({
                "name": out_name, "crs": grid.crs.label(), "width": out.width, "height": out.height, "dataType": data_type, "nodata": nodata,
                "cellSize": [grid.cell_x, grid.cell_y], "corner": [grid.min_x, grid.max_y], "features": burned.burned, "cells": burned.cells,
            });
            if rounded > 0 {
                notes.push((
                    rustgis_data::loss::Note::loss(
                        rustgis_data::loss::LossCode::ChangedRounded,
                        format!("{ln}: {rounded} value(s) of {what} rounded to the raster's 32-bit pixels"),
                    ),
                    false,
                ));
            }
            let skipped =
                [("noValue", no_value), ("noPolygon", no_polygon), ("unplaced", burned.unplaced.len()), ("noCell", burned.missed)];
            if skipped.iter().any(|(_, n)| *n > 0) {
                info["skipped"] = skipped
                    .iter()
                    .filter(|(_, n)| *n > 0)
                    .map(|(k, n)| (k.to_string(), json!(n)))
                    .collect::<serde_json::Map<_, _>>()
                    .into();
                let mut why = Vec::new();
                if no_value > 0 {
                    why.push(format!("{no_value} with no value"));
                }
                if no_polygon > 0 {
                    why.push(format!("{no_polygon} with no valid polygon"));
                }
                // A feature with a part that can't be placed lost that part when its other parts
                // were burned, and the whole feature when none was.
                let part_only = burned.unplaced.len().saturating_sub(burned.unplaced_whole);
                if burned.unplaced_whole > 0 {
                    why.push(format!("{} with a part that can't be placed on the grid and no other part burned", burned.unplaced_whole));
                }
                if burned.missed > 0 {
                    why.push(format!("{} that hold no cell centre (narrower than a cell, or off the grid)", burned.missed));
                }
                if !why.is_empty() {
                    notes.push((
                        rustgis_data::loss::Note::loss(
                            rustgis_data::loss::LossCode::DroppedFeature,
                            format!("{ln}: features skipped: {}", why.join(", ")),
                        ),
                        false,
                    ));
                }
                if part_only > 0 {
                    notes.push((
                        rustgis_data::loss::Note::loss(
                            rustgis_data::loss::LossCode::DroppedGeometry,
                            format!("{ln}: {part_only} feature(s) with a part that can't be placed on the grid, left out; their other parts were burned"),
                        ),
                        false,
                    ));
                }
            }
            // Whole numbers few enough to list are classes, drawn with unique values.
            let distinct = out.bands.first().is_some_and(|b| b.stats.categories.is_some());
            let e = out.extent();
            info["extent"] = json!([e.min_x, e.min_y, e.max_x, e.max_y]);
            // A file written is the layer's source; without one the pixels are kept in the project.
            // Written beside it, the file is put in its place as the layer is added: a run cancelled
            // before then leaves the file there as it was.
            let (mut written, mut staged) = (rustgis_data::loss::Notes::new(), None);
            let mut rl = match &path {
                Some(path) => {
                    let (wrote, file) = super::raster::write_cog_staged(&out, 0, path, super::raster::RESULT_BAND)?;
                    written = wrote.notes;
                    staged = Some(file);
                    info["path"] = json!(path);
                    info["cog"] = wrote.answer.get("cog").cloned().unwrap_or(Value::Null);
                    RasterLayer::from_path(out, path.clone())
                }
                None => layer_of(out)?,
            };
            if whole_field
                && distinct
                && let Some(d) = rl.preview_ok("styling rasterized classes").cloned()
            {
                rl.style.renderer = rustgis_map::raster::unique_values(&d, 0, rustgis_map::Ramp::Harbour);
            }
            // A text field's table of codes, made here (one row a class); named as it is added.
            let table = if text {
                let mut table = rustgis_data::Dataset::new(
                    String::new(),
                    GeometryType::None,
                    vec![rustgis_data::Field::new("code", FieldType::Integer), rustgis_data::Field::new("value", FieldType::Text)],
                );
                for (i, c) in classes.iter().enumerate() {
                    look(i)?;
                    table.push_next(None, vec![rustgis_data::Value::Int(i as i64 + 1), rustgis_data::Value::Text(c.clone())]);
                }
                Some(table)
            } else {
                None
            };
            // All the codes are in the table; in the answer, as many as a unique-value legend shows.
            let listed: Vec<Value> = classes.iter().take(256).enumerate().map(|(i, c)| json!({"code": i + 1, "value": c})).collect();
            let class_count = classes.len();
            let notes = std::mem::take(&mut notes);
            let query_notice = query_notice.take();
            // Said with the error should its file not go in place.
            let said: Vec<String> = query_notice
                .iter()
                .map(crate::notice_text::NoticeText::english)
                .chain(notes.iter().map(|(n, _)| n.text.clone()))
                .chain(written.texts().map(str::to_string))
                .collect();
            let then: super::workflows::Then = Box::new(move |s: &mut Session, v: &mut Value| {
                if let Some(notice) = query_notice {
                    s.notify_loss(rustgis_data::loss::LossCode::AssumedNoQuery, notice);
                }
                say(s, notes);
                for note in written {
                    s.say_written(note);
                }
                // The name the layer got (another may hold the one asked for: "… raster (2)").
                let id = v.get("layer").and_then(Value::as_u64).and_then(|id| u32::try_from(id).ok());
                let layer = id.and_then(|id| s.map().layer(id)).map(|l| l.name.clone()).unwrap_or(out_name.clone());
                v["name"] = json!(layer);
                if let Some(mut table) = table {
                    table.name = free_table_name(s, &format!("{layer} classes"));
                    v["classTable"] = json!(table.name);
                    s.project.add_table(table);
                    v["classCount"] = json!(class_count);
                    v["classes"] = listed.into();
                }
            });
            let name = info.get("name").and_then(Value::as_str).unwrap_or_default().to_string();
            let made = super::workflows::made_layer(name, rl, Some(info), Some(then));
            Ok(match staged {
                Some(file) => made.committing(file, said),
                None => made,
            })
        })();
        if let Some(notice) = query_notice {
            notes.push((rustgis_data::loss::Note::loss(rustgis_data::loss::LossCode::AssumedNoQuery, notice.english()), false));
        }
        made.map_err(|e| with_notes(e, &notes))
    }))
}

/// `base`, or `base (2)`, `base (3)`… : the first no table of the project has (whatever its case).
fn free_table_name(s: &Session, base: &str) -> String {
    let taken = |n: &str| s.project.tables.iter().any(|t| t.name.eq_ignore_ascii_case(n));
    let mut name = base.to_string();
    let mut i = 1;
    while taken(&name) {
        i += 1;
        name = format!("{base} ({i})");
    }
    name
}

/// A text field's value, `None` for null or blank.
fn text_of(v: &rustgis_data::Value) -> Option<String> {
    let t = match v {
        rustgis_data::Value::Null => return None,
        rustgis_data::Value::Text(t) => t.clone(),
        rustgis_data::Value::Int(i) => i.to_string(),
        rustgis_data::Value::Float(f) => f.to_string(),
        rustgis_data::Value::Bool(b) => b.to_string(),
        rustgis_data::Value::Date(_) | rustgis_data::Value::DateTime(_) => v.to_string(),
    };
    (!t.trim().is_empty()).then_some(t)
}

/// A `path` to write a GeoTIFF to, if one is given.
fn tif_path(p: &Value) -> Result<Option<String>, String> {
    match p.get("path") {
        None | Some(Value::Null) => Ok(None),
        Some(v) => Ok(Some(v.as_str().filter(|t| is_tif(t)).ok_or("path is a *.tif or *.tiff file")?.to_string())),
    }
}

/// What a run says of `layer`'s definition query when it can't be read, so isn't applied.
fn unreadable_query(layer: &str, error: String) -> Option<crate::notice_text::NoticeText> {
    use crate::notice_text::NoticeText;
    let detail = NoticeText::format("{layer}: {error}", [("layer", layer.to_string().into()), ("error", error.into())]);
    NoticeText::unreadable_queries(1, vec![detail])
}

/// What to say: a notice, or a warning (`true`).
type Notes = Vec<(rustgis_data::loss::Note, bool)>;

/// `error`, with what a run had to say before it failed (`notes`).
fn with_notes(error: String, notes: &Notes) -> String {
    if notes.is_empty() {
        return error;
    }
    let said: Vec<&str> = notes.iter().map(|(n, _)| n.as_str()).collect();
    format!("{error} ({})", said.join("; "))
}

/// Says `notes`.
fn say(s: &mut Session, notes: Notes) {
    for (note, warning) in notes {
        if warning {
            s.say_warning(note);
        } else {
            s.say(note);
        }
    }
}

/// A grid as its parameters give it, read of the session ([`grid_spec`]); what isn't given (the
/// bounds without an extent, the cell size without a cellSize) is worked out by [`GridSpec::finish`],
/// which reads nothing of the session, so a command can do it where its work runs.
enum GridSpec {
    /// Another raster's grid, taken exactly.
    Fixed(warp::Grid),
    Build {
        crs: Crs,
        cell: Option<(f64, f64)>,
        origin: (f64, f64),
        bounds: Option<Box<Bounds>>,
    },
}

/// A grid's extent as given: a box in its system, or a polygon layer's features, whose bounds are
/// worked out by [`GridSpec::finish`] (where the command's work runs: they grow with the layer).
enum Bounds {
    Given([f64; 4]),
    /// Its selected features (`rows`), or all of them (`None`).
    Layer {
        name: String,
        dataset: Box<rustgis_data::Dataset>,
        rows: Option<Vec<usize>>,
    },
}

impl Bounds {
    /// In `crs`; what it has to say (an extent layer's vertices that can't be placed) goes to
    /// `notes`.
    fn in_crs(self, crs: Crs, notes: &mut Notes) -> Result<[f64; 4], String> {
        match self {
            Bounds::Given(b) => Ok(b),
            Bounds::Layer { name, dataset, rows } => {
                let rows: Box<dyn Iterator<Item = usize>> = match rows {
                    Some(rows) => Box::new(rows.into_iter()),
                    None => Box::new(0..dataset.features.len()),
                };
                // Each vertex converted as `lonlat_extent_of` does it, Cancel looked at every few
                // thousand features and vertices (in longitude/latitude already, a feature's box is
                // taken whole, so there between features only).
                let to = dataset.lonlat_conversion()?;
                let (mut e, mut seen, mut unplaced) = (Extent::EMPTY, 0usize, 0usize);
                let mut cancelled = None;
                for row in rows {
                    if seen.is_multiple_of(4096) {
                        rustgis_data::progress::check().map_err(|e| e.to_string())?;
                    }
                    seen += 1;
                    let Some(g) = dataset.features.geometry(row) else { continue };
                    if to.is_identity() {
                        e = e.union(&g.extent());
                        continue;
                    }
                    g.for_each_coord(|c| {
                        seen += 1;
                        if cancelled.is_some()
                            || (seen.is_multiple_of(4096)
                                && rustgis_data::progress::check().map_err(|e| cancelled = Some(e.to_string())).is_err())
                        {
                            return;
                        }
                        // A missing coordinate (NaN) is no vertex to place.
                        match to.point(c) {
                            Some(l) => e.expand(l),
                            None if c.is_finite() => unplaced += 1,
                            None => {}
                        }
                    });
                    if let Some(c) = cancelled {
                        return Err(c);
                    }
                }
                if unplaced > 0 {
                    notes.push((
                        rustgis_data::loss::Note::loss(
                            rustgis_data::loss::LossCode::DroppedGeometry,
                            format!(
                            "{name}: {unplaced} {} that can't be placed in longitude/latitude {} left out of the grid's extent: check {} coordinates and the layer's coordinate system",
                            if unplaced == 1 { "vertex" } else { "vertices" },
                            if unplaced == 1 { "was" } else { "were" },
                            if unplaced == 1 { "its" } else { "their" }
                        ),
                        ),
                        false,
                    ));
                }
                if e.is_empty() {
                    return Err(if unplaced > 0 {
                        format!("{name} has no vertex that can be placed in longitude/latitude to take an extent from")
                    } else {
                        format!("{name} has no features to take an extent from")
                    });
                }
                warp::bounds_in([e.min_x, e.min_y, e.max_x, e.max_y], crs)
            }
        }
    }
}

impl GridSpec {
    /// The grid: `natural` gives, in its system, the bounds taken without an extent and the cell
    /// size taken without a cellSize (`None`: a cellSize is required); it is asked only when one of
    /// them is missing.
    fn finish(self, notes: &mut Notes, natural: impl FnOnce(Crs) -> Result<([f64; 4], Option<f64>), String>) -> Result<warp::Grid, String> {
        self.finish_on(notes, natural, warp::Grid::snapped)
    }

    fn finish_on(
        self,
        notes: &mut Notes,
        natural: impl FnOnce(Crs) -> Result<([f64; 4], Option<f64>), String>,
        snap: impl FnOnce(Crs, [f64; 4], (f64, f64), (f64, f64)) -> Result<warp::Grid, String>,
    ) -> Result<warp::Grid, String> {
        match self {
            GridSpec::Fixed(g) => Ok(g),
            GridSpec::Build { crs, cell, origin, bounds } => {
                let bounds = bounds.map(|b| (*b).in_crs(crs, notes)).transpose()?;
                let (bounds, cell) = match (bounds, cell) {
                    (Some(b), Some(c)) => (b, c),
                    (b, c) => {
                        let (footprint, pixel) = natural(crs)?;
                        let cell = c
                            .or(pixel.map(|c| (c, c)))
                            .ok_or("cellSize is required: a number, or [x, y], in the output's units, or a grid")?;
                        (b.unwrap_or(footprint), cell)
                    }
                };
                snap(crs, bounds, cell, origin)
            }
        }
    }
}

/// The grid of `raster.project` and `raster.rasterize`: another raster's (`grid`), taken exactly,
/// or one of `crs` (by default `crs`), `cellSize`, `origin` and `extent`; with what to say of it (a template read from its overview).
fn grid_spec(s: &Session, p: &Value, crs: Crs) -> Result<(GridSpec, Notes), String> {
    let mut notes = Vec::new();
    // A refusal says what was to be said before it (a typed system's warning).
    match grid_spec_noting(s, p, crs, &mut notes) {
        Ok(spec) => Ok((spec, notes)),
        Err(e) => Err(with_notes(e, &notes)),
    }
}

fn grid_spec_noting(s: &Session, p: &Value, crs: Crs, notes: &mut Notes) -> Result<GridSpec, String> {
    // A grid named as anything but a raster layer's name is refused rather than ignored.
    let template = project_grid(p)?;
    let spec = match template {
        Some(template) => {
            if ["crs", "cellSize", "origin", "extent"].iter().any(|k| p.get(*k).is_some_and(|v| !v.is_null())) {
                return Err(
                    "grid takes that raster's coordinate system, cells and extent: leave out crs, cellSize, origin and extent".into()
                );
            }
            let t = raster_named(s, template, "using the template's displayed grid")?;
            t.require_coordinates_coded()?;
            if let Some((fw, fh)) = t.overview {
                notes.push((
                    format!("{template}: the grid is its {} × {} overview's, of the {fw} × {fh} raster", t.width, t.height).into(),
                    false,
                ));
            }
            GridSpec::Fixed(warp::Grid::of(&t))
        }
        None => {
            let (given, warning) = crs_param_read(p, "crs")?;
            notes.extend(warning.map(|w| (w, true)));
            let crs = given.unwrap_or(crs);
            let positive = |v: &Value| v.as_f64().filter(|c| c.is_finite() && *c > 0.0);
            let bad_cell = "cellSize is a positive number, or [x, y], in the output's units";
            let cell = match p.get("cellSize") {
                None | Some(Value::Null) => None,
                Some(Value::Array(a)) => match a.as_slice() {
                    [x, y] => Some((positive(x).ok_or(bad_cell)?, positive(y).ok_or(bad_cell)?)),
                    _ => return Err(bad_cell.into()),
                },
                Some(v) => Some(positive(v).map(|c| (c, c)).ok_or(bad_cell)?),
            };
            let origin = match p.get("origin") {
                None | Some(Value::Null) => (0.0, 0.0),
                Some(v) => {
                    // Every entry a number: one that isn't refuses the origin rather than drop out.
                    let n: Option<Vec<f64>> = v.as_array().map(|a| a.iter().map(Value::as_f64).collect()).unwrap_or_default();
                    match n.as_deref().unwrap_or_default() {
                        [x, y] if x.is_finite() && y.is_finite() => (*x, *y),
                        _ => return Err("origin is [x, y] in the output's units".into()),
                    }
                }
            };
            let bounds = match p.get("extent") {
                None | Some(Value::Null) => None,
                Some(Value::String(_)) if project_extent_name(p).is_some() => {
                    let l = project_extent_name(p).ok_or("extent layer is required")?;
                    let layer = s.map().layer_by_name(l).filter(|l| l.raster.is_none()).ok_or_else(|| format!("no vector layer '{l}'"))?;
                    // Read in place, it holds only the part in view: its bounds wouldn't be the layer's.
                    if layer.dataset.windowed {
                        return Err(format!("{l}: load all its features first (Layers › Load All Features)"));
                    }
                    let rows = (!layer.selection.is_empty()).then(|| layer.selection.clone());
                    // Its rows shared, not copied ([`Bounds::in_crs`] reads them).
                    Some(Box::new(Bounds::Layer { name: l.to_string(), dataset: Box::new(layer.dataset.clone()), rows }))
                }
                Some(v @ (Value::Array(_) | Value::String(_))) => {
                    let area = super::catalogs::area(s, &json!({"bbox": v})).map_err(|e| e.replacen("bbox", "extent", 1))?;
                    if area[0] > area[2] {
                        return Err("an extent across the antimeridian: give it one side at a time".into());
                    }
                    Some(Box::new(Bounds::Given(warp::bounds_in(area, crs)?)))
                }
                // A number, a flag or an object isn't an extent: refused, not read as the view.
                Some(_) => return Err(EXTENT.into()),
            };
            GridSpec::Build { crs, cell, origin, bounds }
        }
    };
    Ok(spec)
}

fn is_tif(path: &str) -> bool {
    std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("tif") || e.eq_ignore_ascii_case("tiff"))
}

/// Control points from `[column, row, x, y, on?]` entries.
fn gcps(p: &Value) -> Result<Vec<Gcp>, String> {
    const SHAPE: &str = "each control point is [column, row, x, y] or [column, row, x, y, on], on being true, false, 1 or 0";
    let a = p.get("points").and_then(Value::as_array).ok_or("points is required: [[column, row, x, y], …]")?;
    if a.len() > georef::MAX_POINTS {
        return Err(format!("a fit takes at most {} control points", georef::MAX_POINTS));
    }
    a.iter()
        .map(|v| {
            let e = v.as_array().filter(|e| e.len() == 4 || e.len() == 5).ok_or(SHAPE)?;
            let num = |i: usize| e.get(i).and_then(Value::as_f64).filter(|x| x.is_finite()).ok_or(SHAPE);
            let on = match e.get(4) {
                None => true,
                Some(Value::Bool(b)) => *b,
                // A switch is true/false or 1/0: another number isn't read as "on".
                Some(v) => match v.as_f64() {
                    Some(x) if x == 0.0 || x == 1.0 => x == 1.0,
                    _ => return Err(SHAPE.into()),
                },
            };
            Ok(Gcp { col: num(0)?, row: num(1)?, x: num(2)?, y: num(3)?, on })
        })
        .collect()
}

fn pair(e: (f64, f64)) -> Value {
    json!({"pixels": e.0, "map": e.1})
}

/// A report's errors (no per-point residuals).
fn errors(r: &georef::Report) -> Value {
    json!({
        "transform": r.fit.kind.id(),
        "used": r.used,
        "minimum": r.minimum,
        "rmse": pair(r.rmse),
        "meanError": pair(r.mean_error),
        "leaveOneOut": r.leave_one_out_rmse.map(pair),
        "leaveOneOutNote": r.leave_one_out_note,
    })
}

/// Fits a transform to control points and reports how well it holds: each point's residual in
/// pixels and map units, the RMSE and QGIS's mean error, and each point's error when left out.
/// The work grows with the points (a spline fit is cubic, Compare All makes seven fits), so the
/// desktop app makes it ahead on a thread with Cancel ([`gcp_fit_ahead`]) and what is done here is
/// taking its answer; where nothing was made ahead (the browser, a script) it is made here, bounded
/// by the 1000 points a fit takes (the spline's leave-one-out only up to 250). Cancel is looked at
/// where the work grows, the leave-one-out refits (`parallel::try_map_on`, a look at each point);
/// one fit has no look inside it, and what bounds it is those 1000 points.
fn gcp_fit(s: &mut Session, p: &Value) -> CmdResult {
    let (pts, kind, leave_one_out) = fit_request(p)?;
    match super::reads::take::<CmdResult>(s, &fit_key(p)) {
        Some(done) => done,
        None => fit_answer(&pts, kind, leave_one_out),
    }
}

/// The key a fit made ahead is kept under, for the command to take it as it lands.
fn fit_key(p: &Value) -> String {
    format!("raster.gcpFit {p}")
}

/// The points and the transform `p` asks for (none to compare them all), checked: a request that is
/// wrong is refused here, as it starts and as the command runs.
fn fit_request(p: &Value) -> Result<(Vec<Gcp>, Option<Kind>, bool), String> {
    let pts = gcps(p)?;
    if b(p, "compare").unwrap_or(false) {
        return Ok((pts, None, true));
    }
    // Read here, as the request starts, for a single fit (Compare All ignores it): a value that can't be read
    // is said by the command, not by a thread.
    let leave_one_out = b(p, "leaveOneOut").unwrap_or(true);
    let kind = match ps(p, "transform") {
        Some(t) => Kind::parse(t).ok_or_else(|| format!("unknown transform '{t}'"))?,
        None if pts.iter().filter(|g| g.on).count() < 3 => Kind::Similarity,
        None => Kind::Affine,
    };
    Ok((pts, Some(kind), leave_one_out))
}

/// `raster.gcpFit` made ahead on a thread of its own, with Cancel, for the command to take as it
/// lands. A request whose parameters are wrong is refused as it starts; a fit that fails is the
/// command's error, as it lands. Not in the browser, which has no thread.
pub(super) fn gcp_fit_ahead(_: &mut Session, p: &Value) -> Result<Option<super::reads::ReadWork>, String> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let (pts, kind, leave_one_out) = fit_request(p)?;
        Ok(Some(super::reads::ahead("Control Point Fit", fit_key(p), move || fit_answer(&pts, kind, leave_one_out))))
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = p;
        Ok(None)
    }
}

/// The fit of `pts` under `kind`, or of every transform when `kind` is none.
fn fit_answer(pts: &[Gcp], kind: Option<Kind>, leave_one_out: bool) -> CmdResult {
    #[cfg(test)]
    made::note();
    let Some(kind) = kind else {
        return compare_answer(pts);
    };
    let r = georef::assess(kind, pts, leave_one_out)?;
    fit_report(&r)
}

/// The fit a scan layer keeps ([`rustgis_map::RasterLayer::georef`]) made again, to place its file's pixels on the map and
/// to take a place on the map back to them: the same placement the warp samples through.
pub struct KeptFit {
    placement: warp::Placement,
    /// The width and height of the file's picture, which the points are in.
    pub size: (u64, u64),
}

impl KeptFit {
    /// Fits the saved points again (at most [`georef::MAX_POINTS`]): no wait worth a Cancel, but not for every frame.
    pub fn of(saved: &Value) -> Result<KeptFit, String> {
        let size = fit_file_size(saved).ok_or("the kept fit doesn't say the size of its picture: fit it again")?;
        let kind = ps(saved, "transform").and_then(Kind::parse).ok_or("the kept fit has no transform")?;
        let points_crs = crs_param_read(saved, "pointsCrs")?.0.unwrap_or(Crs::LonLat);
        let crs = crs_param_read(saved, "crs")?.0.unwrap_or(points_crs);
        let points = gcps(saved)?;
        // A spline solves two dense systems: past this the fit is not made for a click or a frame.
        if kind == Kind::Spline && points.iter().filter(|g| g.on).count() > georef::MAX_SPLINE_LEAVE_ONE_OUT {
            return Err(format!(
                "a spline of more than {} points is not taken back for a click: use another transformation",
                georef::MAX_SPLINE_LEAVE_ONE_OUT
            ));
        }
        let fit = georef::fit(kind, &points)?;
        Ok(KeptFit { placement: warp::Placement::new(fit, points_crs, crs)?, size })
    }

    /// Where the warped image shows the file's pixel position (`col`, `row`), in longitude and latitude.
    pub fn lonlat_of(&self, col: f64, row: f64) -> Option<Coord> {
        self.placement.lonlat_of(col, row)
    }

    /// The file's pixel position under a place on the warped image, or why there is none (off the image). A longitude is
    /// also tried a turn either side: a globe reports it within ±180° where the image lies past it.
    pub fn file_of(&self, lon: f64, lat: f64) -> Result<(f64, f64), String> {
        let mut found = false;
        for at in [lon, lon + 360.0, lon - 360.0] {
            let Some((column, row)) = self.placement.file_of(at, lat) else { continue };
            found = true;
            if (0.0..self.size.0 as f64).contains(&column) && (0.0..self.size.1 as f64).contains(&row) {
                return Ok((column, row));
            }
        }
        Err(if found { "that place is outside the image" } else { "that place can't be taken back to the file's pixels" }.into())
    }
}

/// `raster.georefPixel`: the file's pixel under a place on a fitted scan. The scan shows the warp's pixels, so a click on
/// it is taken back through the fit it was warped by: the layer's kept one. It runs on the window's thread, with no
/// background path: the fit is made from at most [`georef::MAX_POINTS`] points (a spline from at most
/// `MAX_SPLINE_LEAVE_ONE_OUT` switched on) and no pixels are read, so there is no wait worth a Cancel.
fn georef_pixel(s: &mut Session, p: &Value) -> CmdResult {
    let name = raster_name(s.map(), p)?;
    let layer = s.map().layer_by_name(name).and_then(|l| l.raster.as_ref()).ok_or_else(|| format!("no raster layer '{name}'"))?;
    let saved = layer.georef.as_ref().ok_or("this layer has no fit kept: fit it with keepSource first")?;
    let (lon, lat) = match (f(p, "lon"), f(p, "lat")) {
        (Some(lon), Some(lat)) => (lon, lat),
        _ => return Err("lon and lat are required: numbers, in degrees".into()),
    };
    let (column, row) = KeptFit::of(saved)?.file_of(lon, lat)?;
    Ok(json!({"column": column, "row": row}))
}

/// `raster.gcpRead`: the control points a file's text holds (see [`rustgis_data::gcp_file`]). Bounded by its 8 MB and
/// 1000 points; no Cancel, as nothing in it waits. It runs on the window's thread because the pane needs its answer in
/// the frame that picked the file: one pass over at most 8 MB. A table stops at the 1001st point (a few milliseconds); an
/// annotation is parsed whole first (some tens of milliseconds at that size).
fn gcp_read(s: &mut Session, p: &Value) -> CmdResult {
    use rustgis_data::gcp_file;
    let text = ps(p, "text").ok_or("text is required: the file's text")?;
    let format = match ps(p, "format") {
        Some(f) => Some(gcp_file::Format::parse(f).ok_or_else(|| format!("unknown format '{f}': give points, iiif or csv"))?),
        None => None,
    };
    const MAX_PAGE_POINTS: usize = 100;
    let page = if paging_requested(p) {
        let offset = page_number(p, "offset", 0, usize::MAX, "a whole number (zero-based point offset)")?;
        let limit = page_number(p, "limit", MAX_PAGE_POINTS, MAX_PAGE_POINTS, "a whole number from 1 to 100")?;
        if limit == 0 {
            return Err("limit must be a whole number from 1 to 100".into());
        }
        Some((offset, limit))
    } else {
        None
    };
    let loaded = if s.picked_file_text { gcp_file::read(text, format) } else { gcp_file::read_typed(text, format) }?;
    for note in loaded.notes {
        s.say(note);
    }
    // The command can't tell which system the points are then read in: the caller does, and says it too if it wants.
    if loaded.crs.is_none() {
        s.say(rustgis_data::loss::Note::loss(
            LossCode::AssumedCrs,
            "the file gives no coordinate system: its numbers are read in the system the points are given in",
        ));
    }
    let total_points = loaded.points.len();
    let target = loaded.target_size.map(|(width, height)| json!({"width": width, "height": height}));
    let (slice, page_bounds) = match page {
        None => (&loaded.points[..], None),
        Some((offset, limit)) => {
            let offset = offset.min(total_points);
            let end = offset.saturating_add(limit).min(total_points);
            (&loaded.points[offset..end], Some((offset, end)))
        }
    };
    let points: Vec<Value> = slice.iter().map(|g| json!([g.col, g.row, g.x, g.y, g.on])).collect();
    let mut out = json!({
        "format": loaded.format.id(),
        "count": total_points,
        "points": points,
        // A system built from a definition is answered as the definition it was read from, which `Crs::parse` reads back as
        // that system: its PROJ string has lost the units and axes, and `Crs::parse` refuses one that names a grid.
        "crs": loaded.crs.map(Crs::definition_or_code),
        "transformation": loaded.transformation,
        "target": target,
    });
    if let Some((offset, end)) = page_bounds {
        out["offset"] = json!(offset);
        out["total_points"] = json!(total_points);
        out["truncated"] = json!(offset > 0 || end < total_points);
        if end < total_points {
            out["next_offset"] = json!(end);
        }
    }
    Ok(out)
}

fn paging_requested(p: &Value) -> bool {
    ["offset", "limit"].iter().any(|key| p.get(key).is_some_and(|value| !value.is_null()))
}

fn page_number(p: &Value, key: &str, default: usize, max: usize, range: &str) -> Result<usize, String> {
    let Some(value) = p.get(key).filter(|value| !value.is_null()) else {
        return Ok(default);
    };
    let Some(number) = uint(p, key).and_then(|number| usize::try_from(number).ok()).filter(|number| *number <= max) else {
        return Err(format!("{key} {value}: {range}"));
    };
    Ok(number)
}

/// `raster.gcpWrite`: the text of a control point file (see [`rustgis_data::gcp_file`]). A fit for the residuals of a
/// `.points` file is one fit of at most 1000 points (a spline's, cubic in its points, only up to 250 of them), with no
/// leave-one-out. It runs on the window's thread because the pane saves the file as it is asked.
fn gcp_write(s: &mut Session, p: &Value) -> CmdResult {
    use rustgis_data::gcp_file;
    let pts = gcps(p)?;
    let format = ps(p, "format").ok_or("format is required: points, iiif or csv")?;
    let format = gcp_file::Format::parse(format).ok_or_else(|| format!("unknown format '{format}': give points, iiif or csv"))?;
    // The system as a typed definition is read with the note it keeps (a shift it can't apply, a datum with no conversion).
    // JSON can escape one input byte as six output bytes. Keeping a page at 6,000 bytes leaves room for the
    // result envelope under MCP's 40,000-byte default even for text made entirely of escaped control characters.
    const MAX_PAGE_BYTES: usize = 6_000;
    let page = if paging_requested(p) {
        let offset = page_number(p, "offset", 0, usize::MAX, "a whole number (zero-based UTF-8 byte offset)")?;
        let limit = page_number(p, "limit", MAX_PAGE_BYTES, MAX_PAGE_BYTES, "a whole number from 1 to 6000")?;
        if limit == 0 {
            return Err("limit must be a whole number from 1 to 6000".into());
        }
        Some((offset, limit))
    } else {
        None
    };
    let (crs, crs_note) = crs_param_read(p, "crs")?;
    let crs = crs.ok_or("crs is required: the system of x and y")?;
    if let Some(note) = crs_note {
        s.say(note);
    }
    let transform = ps(p, "transform");
    let target = match p.get("target") {
        None | Some(Value::Null) => None,
        Some(t) => {
            let side = |k: &str| {
                t.get(k).and_then(Value::as_u64).filter(|v| (1..=u64::from(u32::MAX)).contains(v)).and_then(|v| u32::try_from(v).ok())
            };
            match (t.get("id").and_then(Value::as_str).filter(|i| !i.is_empty()), side("width"), side("height")) {
                (Some(id), Some(width), Some(height)) => Some((id.to_string(), width, height)),
                _ => return Err("target is {\"id\": the image's address, \"width\": pixels, \"height\": pixels}".into()),
            }
        }
    };
    let points: Vec<gcp_file::Point> = pts.iter().map(|g| gcp_file::Point { col: g.col, row: g.row, x: g.x, y: g.y, on: g.on }).collect();
    // "shift" is Shift and scale only, which makes no fit. With no `transform` the residuals are those of `raster.gcpFit`'s
    // default fit (similarity under 3 points switched on, else affine), and no transformation is named.
    let shift = transform == Some("shift");
    let named =
        if shift { None } else { transform.map(|t| Kind::parse(t).ok_or_else(|| format!("unknown transform '{t}'"))).transpose()? };
    let default = if pts.iter().filter(|g| g.on).count() < 3 { Kind::Similarity } else { Kind::Affine };
    let kind = if shift { None } else { Some(named.unwrap_or(default)) };
    // The residuals are the fit's, where one can be made: a file without them says 0, as QGIS does with no fit.
    // A spline's fit is cubic in the points it uses (the pane's fit makes it on a thread of its own). This is one fit, on the
    // window's thread: past the size the pane's fit bounds its spline work at, the file says 0 and the answer says so, rather
    // than hold the window on one solve of that size.
    const MAX_SPLINE_RESIDUALS: usize = georef::MAX_SPLINE_LEAVE_ONE_OUT;
    let too_big = kind == Some(Kind::Spline) && pts.iter().filter(|g| g.on).count() > MAX_SPLINE_RESIDUALS;
    if too_big && format == gcp_file::Format::Points {
        s.say(rustgis_data::loss::Note::loss(
            LossCode::DroppedValue,
            format!("the residuals of a thin plate spline fit over {MAX_SPLINE_RESIDUALS} points aren't written: they are 0"),
        ));
    }
    // Only a `.points` file holds them: the other formats don't fit anything.
    let residuals: Vec<Option<(f64, f64)>> =
        match kind.filter(|_| !too_big && format == gcp_file::Format::Points).map(|k| georef::assess(k, &pts, false)) {
            Some(Ok(r)) => {
                // A point the fit can't take through (a position on its horizon) has no residual: it is written as 0, said.
                let missing = r.residuals.iter().filter(|x| x.is_none()).count();
                if missing > 0 {
                    s.say(rustgis_data::loss::Note::loss(
                        LossCode::DroppedValue,
                        format!("{missing} point(s) have no residual this fit can give: they are written as 0"),
                    ));
                }
                r.residuals.iter().map(|x| x.map(|x| x.pixels)).collect()
            }
            Some(Err(e)) => {
                if format == gcp_file::Format::Points {
                    s.say(rustgis_data::loss::Note::loss(
                        LossCode::DroppedValue,
                        format!("the residuals are written as 0: the fit can't be made ({e})"),
                    ));
                }
                Vec::new()
            }
            None => {
                // Shift and scale only is no fit here: a file with offsets says 0, and that is said. (A spline too big
                // to fit, or a format with no residuals, has said its own.)
                if shift && format == gcp_file::Format::Points {
                    s.say(rustgis_data::loss::Note::loss(
                        LossCode::DroppedValue,
                        "the residuals are written as 0: Shift and scale only makes no fit",
                    ));
                }
                Vec::new()
            }
        };
    let out = gcp_file::Out {
        points: &points,
        residuals: &residuals,
        crs,
        transformation: named.map(Kind::id),
        target: target.as_ref().map(|(id, width, height)| gcp_file::Target { id, width: *width, height: *height }),
    };
    let (text, notes) = gcp_file::write(format, &out)?;
    for note in notes {
        s.say(note);
    }
    // The points the file holds: IIIF leaves out those switched off.
    let written = if format == gcp_file::Format::Iiif { points.iter().filter(|g| g.on).count() } else { points.len() };
    let Some((offset, limit)) = page else {
        return Ok(json!({"text": text, "format": format.id(), "count": written}));
    };
    let offset = offset.min(text.len());
    if !text.is_char_boundary(offset) {
        return Err(format!("offset {offset}: must be a UTF-8 character boundary (continue at next_offset)"));
    }
    let wanted_end = offset.saturating_add(limit).min(text.len());
    let mut end = wanted_end;
    while end > offset && !text.is_char_boundary(end) {
        end -= 1;
    }
    // A positive limit always makes progress, including when it lands inside the first multi-byte character.
    if end == offset && end < text.len() {
        end += 1;
        while end < text.len() && !text.is_char_boundary(end) {
            end += 1;
        }
    }
    let mut out = json!({
        "text": &text[offset..end],
        "format": format.id(),
        "count": written,
        "offset": offset,
        "total_bytes": text.len(),
        "truncated": offset > 0 || end < text.len(),
    });
    if end < text.len() {
        out["next_offset"] = json!(end);
    }
    Ok(out)
}

fn compare_answer(pts: &[Gcp]) -> CmdResult {
    let (reports, best) = georef::compare(pts);
    if reports.iter().all(|(_, r)| r.is_err()) {
        return Err("the points can't fix any transform: give at least two, not on top of each other".into());
    }
    let transforms: Vec<Value> = reports
        .iter()
        .map(|(k, r)| match r {
            Ok(r) => errors(r),
            Err(e) => json!({"transform": k.id(), "error": e}),
        })
        .collect();
    Ok(json!({"recommended": best.map(Kind::id), "transforms": transforms}))
}

fn fit_report(r: &georef::Report) -> CmdResult {
    let mut out = errors(r);
    out["residuals"] = r
        .residuals
        .iter()
        .enumerate()
        .map(|(i, res)| {
            let left_out = r.leave_one_out.as_ref().and_then(|l| l.get(i).copied().flatten());
            res.map_or(
                Value::Null,
                |x| json!({"pixels": [x.pixels.0, x.pixels.1], "map": [x.map.0, x.map.1], "leaveOneOut": left_out.map(pair)}),
            )
        })
        .collect();
    out["affine"] = json!(r.fit.affine());
    Ok(out)
}

fn change(s: &mut Session, p: &Value) -> CmdResult {
    super::workflows::made_or_ran(s, p, "raster.change")
}

/// What a change detection reads of the session, and the work that compares the rasters.
pub(crate) fn change_work(s: &Session, p: &Value) -> Result<super::workflows::Work, String> {
    let [before, after] = change_names(p)?;
    let a = super::workflows::Input::of(s, before)?;
    let bfr = super::workflows::Input::of(s, after)?;
    // The method is checked before any pixels are resampled.
    let method = ps(p, "method").unwrap_or("difference").to_string();
    if !matches!(method.as_str(), "difference" | "ratio" | "percent") {
        return Err(format!("unknown method '{method}'"));
    }
    // One that isn't a whole number from 1 to the bands is refused, not read as band 1 (#4221).
    let band = super::raster::band(p, "band", a.held()).map_err(|e| format!("{}: {e}", a.held().name))?.unwrap_or(0);
    a.held().bands.get(band).ok_or("no such band")?;
    bfr.held().bands.get(band).ok_or_else(|| format!("{} has no band {}", bfr.held().name, band + 1))?;
    let out_name = name(p, format!("{}_change", a.held().name))?;
    let (first, second) = (a.layer_name().to_string(), bfr.layer_name().to_string());
    Ok(Box::new(move || {
        let (a, bfr) = (a.read()?, bfr.read()?);
        let av = &a.bands.get(band).ok_or("no such band")?.data;
        let same = rasterops::same_grid(&bfr, &a);
        let bv = rasterops::resample_to(&bfr, band, &a)?;
        // A cell either raster draws see-through has no colour to compare (#1810): the first's by
        // its alpha band, the second's by its alpha band resampled onto the first's grid as its
        // band is (a cell outside it, or of no alpha value, is see-through).
        let a_hidden = a.see_through_cells(band);
        let b_alpha = match bfr.color.alpha(bfr.band_count()) {
            Some((alpha, colour)) if colour.contains(&band) => Some(rasterops::resample_to(&bfr, alpha, &a)?),
            _ => None,
        };
        let b_opaque = raster::alpha_max(&bfr.data_type);
        let b_hidden =
            |i: usize| b_alpha.as_ref().is_some_and(|al| al.get(i).is_none_or(|&v| raster::see_through(v, bfr.is_valid(v), b_opaque)));
        // Cells of the first with a value that the result leaves empty, by why (#4580).
        let (outside, zero, past) = (AtomicUsize::new(0), AtomicUsize::new(0), AtomicUsize::new(0));
        let width = a.width as usize;
        let n = width * a.height as usize;
        let out = rasterops::per_index(
            n,
            width,
            1,
            || (),
            |_, i| {
                let (Some(x), Some(y)) = (av.get(i).copied(), bv.get(i).copied()) else { return NODATA };
                if !a.is_valid(x) || a_hidden.as_ref().is_some_and(|h| h(i)) {
                    return NODATA;
                }
                if y == NODATA || b_hidden(i) {
                    // On one grid every cell of the first is a cell of the second.
                    let (col, row) = ((i % width) as i64, (i / width) as i64);
                    if !same && rasterops::source_cell(&bfr, &a, col, row).is_none() {
                        outside.fetch_add(1, Ordering::Relaxed);
                    }
                    return NODATA;
                }
                let (x, y) = (f64::from(x), f64::from(y));
                let v = match method.as_str() {
                    "ratio" | "percent" if x == 0.0 => {
                        zero.fetch_add(1, Ordering::Relaxed);
                        return NODATA;
                    }
                    "ratio" => y / x,
                    "percent" => (y - x) / x * 100.0,
                    _ => y - x,
                };
                rasterops::stored_counting(v, &past)
            },
        )?;
        let mut notes = Vec::new();
        if !same {
            let note = super::workflows::resampled_note(&second, &first, warp::Resampling::Nearest.id());
            notes.push((LossCode::ApproximatedResampled, note));
        }
        let cells = |n: usize| if n == 1 { "1 cell".to_string() } else { format!("{n} cells") };
        let (outside, zero) = (outside.into_inner(), zero.into_inner());
        if outside > 0 {
            notes.push((LossCode::DroppedOutsideInput, format!("{first}: {} outside {second} left without a value", cells(outside))));
        }
        // Both kinds of dropped values in one notice (one per kind).
        let what = if method == "ratio" { "a ratio" } else { "a percent change" };
        let dropped: Vec<String> = (zero > 0)
            .then(|| format!("{} left without a value where {first} is 0, as {what} has no answer there", cells(zero)))
            .into_iter()
            .chain(rasterops::past_f32_note(past.into_inner()))
            .collect();
        if !dropped.is_empty() {
            notes.push((LossCode::DroppedValue, format!("{first} {method} {second}: {}", dropped.join("; "))));
        }
        // A result with no cell is no use: say why instead of adding it.
        if !rasterops::has_values(&out, width)? {
            let why: Vec<&str> = notes.iter().map(|(_, note)| note.as_str()).collect();
            let why = if why.is_empty() { String::new() } else { format!(" ({})", why.join("; ")) };
            return Err(format!("{first} {method} {second} leaves no cell with a value{why}"));
        }
        let then: Option<super::workflows::Then> = (!notes.is_empty()).then(|| {
            Box::new(move |s: &mut Session, _: &mut Value| {
                for (code, note) in notes {
                    s.notify_loss(code, note.into());
                }
            }) as super::workflows::Then
        });
        super::workflows::made_then(rasterops::derive(&a, &out_name, vec![out])?, None, then)
    }))
}

/// The most points `raster.spectral` reads in one run.
const MAX_SPECTRAL_POINTS: usize = 1000;

/// `raster.spectral`'s `points`: every band's value at each, in their order. A point off the
/// raster keeps its place with null values and is said; when every point is off, it's an error.
fn spectral_points(s: &mut Session, r: &Raster, points: &Value) -> Result<Vec<Value>, String> {
    let points = points.as_array().ok_or("points is a list of [lon, lat]")?;
    if points.is_empty() {
        return Err("points is empty: give at least one [lon, lat]".into());
    }
    if points.len() > MAX_SPECTRAL_POINTS {
        return Err(format!("{} points given: at most {MAX_SPECTRAL_POINTS} are read in one run", points.len()));
    }
    let bands = r.band_count();
    let mut profiles = Vec::with_capacity(points.len());
    let mut outside = 0usize;
    for (i, pt) in points.iter().enumerate() {
        let xy = pt
            .as_array()
            .filter(|a| a.len() == 2)
            .and_then(|a| Some((a.first()?.as_f64()?, a.get(1)?.as_f64()?)))
            .filter(|(x, y)| x.is_finite() && y.is_finite())
            .ok_or_else(|| format!("point {} isn't [lon, lat]", i + 1))?;
        profiles.push(match r.pixel_at(Coord::new(xy.0, xy.1)) {
            Some((col, row)) => {
                let vals: Vec<Option<f32>> = (0..bands).map(|b| r.value(b, col, row)).collect();
                json!({"lon": xy.0, "lat": xy.1, "pixel": [col, row], "values": vals})
            }
            None => {
                outside += 1;
                json!({"lon": xy.0, "lat": xy.1, "pixel": null, "values": vec![Value::Null; bands]})
            }
        });
    }
    if outside == points.len() {
        return Err(if outside == 1 { "the point is outside the raster".into() } else { "every point is outside the raster".into() });
    }
    if outside > 0 {
        s.notify(format!("{}: {outside} of {} points fall outside the raster: their values are null", r.name, points.len()), false);
    }
    Ok(profiles)
}

#[path = "spectral_point.rs"]
mod spectral_point;
#[path = "spectral_zone.rs"]
mod spectral_zone;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use spectral_point::{PointRead, PointsAhead};

/// The polygon identity of a spectral zone answer, without retaining its row storage.
#[derive(Clone)]
pub struct SpectralZoneSource(spectral_zone::Identity);
impl SpectralZoneSource {
    /// Captures the selected polygon's source before a query.
    pub fn capture(s: &Session, name: &str) -> Result<Self, String> {
        spectral_zone::Identity::capture(s, name).map(Self)
    }
    /// Captures a polygon by its admitted id, independently of later name reuse.
    pub fn capture_id(s: &Session, id: u32) -> Result<Self, String> {
        spectral_zone::Identity::capture_id(s, id).map(Self)
    }
    /// Whether the map, polygon data, CRS and selected row still match.
    pub fn current(&self, s: &Session) -> bool {
        self.0.current(s)
    }
    /// Its current name, including a rename, only while the result remains current.
    pub fn name<'a>(&self, s: &'a Session) -> Option<&'a str> {
        self.0.name(s)
    }
}

/// Whether spectral sampling needs the original source rather than held pixels.
/// The UI and Assistant use this pure selector for both points and zones.
pub fn spectral_reads_in_place(s: &Session, p: &Value) -> bool {
    raster_name(s.map(), p).ok().and_then(|n| s.map().layer_by_name(n)).and_then(|l| l.raster.as_ref()).is_some_and(|r| r.reads_in_place())
}

pub(super) fn spectral_ahead(s: &mut Session, p: &Value) -> Result<Option<super::reads::ReadWork>, String> {
    if !spectral_reads_in_place(s, p) {
        return Ok(None);
    }
    let plan = spectral_point::prepare(s, p)?;
    let key = spectral_point::key(s, p)?;
    let name = if spectral_zone(s.map(), p)?.is_some() { "Read Spectral Zone" } else { "Read Spectral Points" };
    #[cfg(not(target_arch = "wasm32"))]
    {
        Ok(Some(super::reads::ahead(name, key, move || plan.read())))
    }
    #[cfg(target_arch = "wasm32")]
    {
        Ok(Some(super::reads::ahead_async(name, key, move |done| plan.read_async(done))))
    }
}

/// A landing must consume its prepared points, never start source I/O on the window thread.
pub(crate) fn check_spectral_landing(s: &Session, p: &Value) -> Result<(), String> {
    if spectral_reads_in_place(s, p) || s.read_ahead.is_some() {
        let key = spectral_point::key(s, p)?;
        if !s.read_ahead.as_ref().is_some_and(|ready| ready.key == key && ready.value.is::<Result<spectral_point::Prepared, String>>()) {
            return Err(if spectral_zone(s.map(), p)?.is_some() {
                "the prepared spectral zone is missing or changed; run the zone query again"
            } else {
                "the prepared spectral points are missing or changed; pick the point again"
            }
            .into());
        }
    }
    Ok(())
}

/// Every band's value at a point, at several points (`points`, a profile each), or their mean
/// in a polygon (`zone`), with the bands' names and wavelengths.
///
/// In-place points and zones use the admitted background queue on desktop and asynchronous
/// reads in the browser. Headless callers wait on their thread. Zones reduce bounded tiles;
/// native script workers record the result for replay without source I/O on the window thread.
/// Synchronous browser scripts and desktop script suffixes keep the reported held overview.
fn spectral(s: &mut Session, p: &Value) -> CmdResult {
    spectral_with_source_reads(s, p, cfg!(not(target_arch = "wasm32")))
}

fn spectral_with_source_reads(s: &mut Session, p: &Value, synchronous_source_reads: bool) -> CmdResult {
    let r = raster(s, p, "spectral sampling reads source cells or reports the overview")?;
    // A zone is read before points, and points before one point: what isn't read is said, once
    // what is read has been.
    let given = |k: &str| p.get(k).is_some_and(|v| !v.is_null());
    let zone = spectral_zone(s.map(), p)?.map(str::to_owned);
    let point = given("lon") || given("lat");
    let left_out = match (zone.is_some() && given("points"), (zone.is_some() || given("points")) && point) {
        (true, true) => Some("points, lon and lat"),
        (true, false) => Some("points"),
        (false, true) => Some("lon and lat"),
        (false, false) => None,
    };
    let ready = super::reads::take::<Result<spectral_point::Prepared, String>>(s, &spectral_point::key(s, p)?);
    // Synchronous browser calls and UI script suffixes cannot await source I/O. Keep their
    // reported overview answer; app, Assistant and MCP reads arrive with a prepared result.
    let full_resolution =
        ready.is_some() || (synchronous_source_reads && spectral_point::synchronous_available(s) && spectral_reads_in_place(s, p));
    let v = if full_resolution { spectral_point::query(s, p, ready)?.land(s)? } else { spectral_read(s, p, &r, zone.as_deref())? };
    let count = v
        .get("profiles")
        .and_then(Value::as_array)
        .map_or(1, |profiles| profiles.iter().filter(|profile| profile.get("pixel").is_some_and(|pixel| !pixel.is_null())).count());
    if count > 0 && r.overview.is_some() && !full_resolution {
        let kind = if zone.is_some() { "spectral zone" } else { "spectral point" };
        s.notify_loss(
            rustgis_data::loss::LossCode::ApproximatedOverview,
            crate::notice_text::NoticeText::format(
                if count == 1 {
                    "{layer}: {count} {kind} read uses the overview's values, not full-resolution samples"
                } else {
                    "{layer}: {count} {kind} reads use the overview's values, not full-resolution samples"
                },
                [
                    ("layer", s.map().layer(s.layer_id(p)?).map(|l| l.name.clone()).unwrap_or_else(|| r.name.clone()).into()),
                    ("kind", crate::notice_text::NoticeText::term(kind)),
                    ("count", count.to_string().into()),
                ],
            ),
        );
    }
    if let Some(what) = left_out {
        let read = if zone.is_some() { "the zone's mean is read" } else { "points are read" };
        s.notify(format!("{}: {what} left out: {read}", r.name), false);
    }
    Ok(v)
}

/// [`spectral`]'s answer: the mean in the polygon layer `zone` when given, else the points'
/// profiles, else one point's.
/// Values use `Raster::value`: non-finite measurements are excluded, unlike Identify's raw pixel text.
fn spectral_read(s: &mut Session, p: &Value, r: &Arc<Raster>, zone: Option<&str>) -> CmdResult {
    let all: Vec<usize> = (0..r.band_count()).collect();
    let names: Vec<String> = r.bands.iter().map(|b| b.name.clone()).collect();
    // The bands' wavelengths, when the file gives any (`null` for a band without one).
    let wavelengths: Vec<Option<f64>> = r.bands.iter().map(|b| b.wavelength).collect();
    let answer = |mut v: Value| {
        if wavelengths.iter().any(Option::is_some) {
            v["wavelengths"] = json!(wavelengths);
            v["wavelengthUnit"] = json!("nm");
        }
        Ok(v)
    };
    if let Some(points) = p.get("points").filter(|v| !v.is_null() && zone.is_none()) {
        let profiles = spectral_points(s, r, points)?;
        return answer(json!({"bands": names, "profiles": profiles}));
    }
    if let Some(z) = zone {
        let (crs, rings) = zone_rings(s, z)?;
        // Read on a thread of its own as the app sent the command, when still of this raster and
        // this polygon; here otherwise.
        let (means, n) = zone_means(s, r, crs, rings).map_err(|e| format!("{z}: {e}"))?.ok_or("no pixels fall in the zone")?;
        return answer(json!({"bands": names, "values": means, "pixels": n}));
    }
    let c = Coord::new(f(p, "lon").ok_or("give lon and lat, points or a zone")?, f(p, "lat").ok_or("lat is required")?);
    let (col, row) = r.pixel_at(c).ok_or("the point is outside the raster")?;
    let vals: Vec<Option<f32>> = all.iter().map(|b| r.value(*b, col, row)).collect();
    answer(json!({"bands": names, "values": vals, "pixel": [col, row]}))
}

/// The polygon a spectral zone names, every part of it (each its rings): the polygon layer `z`'s
/// selected feature, or its first, in the system the layer holds its coordinates in.
fn zone_rings(s: &Session, z: &str) -> Result<(Crs, Vec<Vec<Vec<Coord>>>), String> {
    let l =
        s.map().layer_by_name(z).filter(|l| l.geometry_type() == GeometryType::Polygon).ok_or_else(|| format!("no polygon layer '{z}'"))?;
    let row = l.selection.first().copied().unwrap_or(0);
    let Some(g) = l.dataset.features.geometry(row) else {
        return Err("the zone has no polygon".into());
    };
    let Geometry::Polygon(polys) = &*g else {
        return Err("the zone has no polygon".into());
    };
    if polys.is_empty() {
        return Err("the zone has no polygon".into());
    }
    // An asynchronous query needs its own selected shape, not a strong reference to every
    // polygon row. Bound that snapshot before cloning it, including empty parts and rings.
    let bytes = polys.iter().fold(0u64, |bytes, rings| {
        rings
            .iter()
            .fold(bytes.saturating_add(24), |bytes, ring| bytes.saturating_add(24).saturating_add((ring.len() as u64).saturating_mul(16)))
    });
    let limit = rustgis_data::memory::planned(1 << 20, 16 << 20, 1) as u64;
    if bytes > limit {
        return Err(format!(
            "{z}: the zone polygon needs {bytes} bytes for its snapshot; this memory budget allows {limit}; simplify or split the polygon first"
        ));
    }
    Ok((l.dataset.coord_crs(), polys.clone()))
}

/// A zone's means, every band's, over all its parts (a pixel in two parts counted once): those a
/// script's copy of the session read, when of this raster and this polygon; read here otherwise
/// (and recorded, on that copy, for the script's run here to take). A raster a tool made earlier in
/// the script is decoded apart on each side, so its zones are read again here.
#[cfg_attr(target_arch = "wasm32", expect(unused_variables, reason = "zones are read ahead on the desktop only"))]
fn zone_means(s: &mut Session, r: &Arc<Raster>, crs: Crs, rings: Vec<Vec<Vec<Coord>>>) -> Result<Option<(Vec<f64>, usize)>, String> {
    #[cfg(not(target_arch = "wasm32"))]
    let same = |z: &ZoneMeans| Arc::ptr_eq(&z.raster, r) && z.crs == crs && z.rings == rings;
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(ZonesAhead::Taking(zones)) = &mut s.zones_ahead {
        match zones.pop_front() {
            Some(next) if same(&next) => {
                #[cfg(test)]
                {
                    s.zones_taken += 1;
                }
                return next.means;
            }
            _ => s.zones_ahead = None,
        }
    }
    let all: Vec<usize> = (0..r.band_count()).collect();
    // The cells are tested in the zone's own system: none of it converted when it is the raster's.
    let means = rasterops::zonal_means_in(r, crs, &all, &rings);
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(ZonesAhead::Recording(zones)) = &mut s.zones_ahead {
        zones.push(ZoneMeans { raster: r.clone(), crs, rings, means: means.clone() });
    }
    means
}

#[cfg(not(target_arch = "wasm32"))]
/// The zones' means a script's run on a copy of the session read: recorded on the copy, then
/// taken in order by the run here, as its tools' results are ([`super::gp::Ahead`]).
pub(crate) enum ZonesAhead {
    Recording(Vec<ZoneMeans>),
    Taking(std::collections::VecDeque<ZoneMeans>),
}

/// A zone's means read on a script's copy of the session, with what they were read from, so the
/// run here takes them only for the same raster and polygon.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct ZoneMeans {
    raster: Arc<Raster>,
    crs: Crs,
    rings: Vec<Vec<Vec<Coord>>>,
    means: Result<Option<(Vec<f64>, usize)>, String>,
}

fn supervised(s: &mut Session, p: &Value) -> CmdResult {
    super::workflows::made_or_ran(s, p, "raster.classifySupervised")
}

/// What a classification from training polygons reads of the session (the raster, and each
/// polygon with its class), and the work that classifies it.
pub(crate) fn supervised_work(s: &Session, p: &Value) -> Result<super::workflows::Work, String> {
    let r = input(s, p)?;
    // Training polygons on the map mean nothing on a scan laid there to look at.
    r.held().require_coordinates_coded()?;
    let bands = bands_param(p, r.held())?;
    // With none, every pixel would be equally near every class.
    if bands.is_empty() {
        return Err("give at least one band".into());
    }
    let tl = training_name(p)?;
    let l = s
        .map()
        .layer_by_name(tl)
        .filter(|l| l.geometry_type() == GeometryType::Polygon)
        .ok_or_else(|| format!("no polygon layer '{tl}'"))?;
    let fi = l.dataset.field_index(ps(p, "classField").ok_or("classField is required")?).ok_or("no such class field")?;
    // All the training polygons: a layer read in place is read whole as the work runs.
    let rows = super::whole::Whole::of(l);
    let out = name(p, format!("{}_classified", r.held().name))?;
    // A file too large to read whole at its full size: each class's mean summed from rows of the
    // file under the training polygons, as the whole raster's are, then each block classified
    // (#2865).
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(blocks) = super::in_blocks::plan(s, &r, &out)? {
        return Ok(Box::new(move || {
            let (ds, unread) = rows.read()?;
            let explain = |e: String| unread.explain(e);
            let polygons = training_polygons(&ds, fi)?;
            let reading = blocks.reading();
            // Each polygon's window found on the file's full grid, as on the whole raster.
            let grid = reading.grid()?;
            let mut means = rasterops::ClassMeans::on_grid(reading.held(), &grid, reading.full(), ds.coord_crs(), &bands, &polygons)
                .map_err(explain)?;
            let (cols, under) = means.window();
            // Whole rows of the window's columns, in order, a row of the file's tiles at a time
            // where the computer can give them ([`training_strips`]).
            let width = cols.end.saturating_sub(cols.start).max(1);
            let row = u64::from(width).saturating_mul(reading.held().band_count().max(1) as u64).saturating_mul(4);
            // Within what the computer can give, and what a part read reads at full size.
            let fits = |rows: u32| {
                super::in_blocks::affordable(row.saturating_mul(u64::from(rows)).saturating_mul(2)) && reading.part_fits(width, rows)
            };
            let (top, strip) = training_strips(under.start, reading.chunk().map(|c| c.1), fits);
            reading
                .each_block::<String>((cols.start, cols.end), (top, under.end), (width, strip), |_, _, read| {
                    means.add(&read.raster, read.at, &read.grid.0).map_err(String::from)
                })
                .map_err(explain)?;
            let classes = means.means();
            if classes.len() < 2 {
                return Err(explain("the training polygons need at least two classes with pixels under them".into()));
            }
            // The means go to the classifying, the names and counts to the legend; what the means
            // hold is counted while the blocks are classified.
            let (legend, ids): (Vec<Value>, Vec<(f32, Vec<f64>)>) = classes
                .into_iter()
                .enumerate()
                .map(|(i, (class, m, pixels))| (json!({"value": i + 1, "class": class, "pixels": pixels}), ((i + 1) as f32, m)))
                .unzip();
            let _means = rustgis_data::memory::Holding::of(ids.iter().map(|(_, m)| m.len() as u64 * 8 + 32).sum());
            let shape = super::in_blocks::Shape { classes: true, ..Default::default() };
            // The classes some pixel takes, which the whole raster's are drawn by.
            let present = std::cell::RefCell::new(vec![false; ids.len()]);
            let mut made = blocks.run(
                |block, _| {
                    let v = rasterops::classify_min_distance(block, &bands, &ids)?;
                    let mut present = present.borrow_mut();
                    for c in &v {
                        if let Some(p) = (c.is_finite() && *c >= 1.0).then(|| present.get_mut(*c as usize - 1)).flatten() {
                            *p = true;
                        }
                    }
                    Ok(v)
                },
                shape,
            )?;
            // Drawn by class, as the whole raster's: each class some pixel takes, in order, while
            // its statistics keep them (at most 256 classes), whatever an overview of it holds.
            let taken: Vec<f64> = present.into_inner().iter().enumerate().filter(|(_, p)| **p).map(|(i, _)| (i + 1) as f64).collect();
            let ramp = rustgis_map::Ramp::Harbour;
            let n = if taken.len() <= 256 { taken.len().min(rustgis_map::raster::MAX_UNIQUE_VALUES) } else { 0 };
            made.layer_mut().style.renderer = rustgis_map::RasterRenderer::UniqueValues {
                band: 0,
                ramp: ramp.clone(),
                values: taken.into_iter().take(n).enumerate().map(|(i, v)| (v, ramp.pick(i, n))).collect(),
                class_labels: Default::default(),
            };
            let made = super::workflows::also(made, Box::new(move |s: &mut Session, _: &mut Value| unread.say(s)));
            Ok(made.with_extra(json!({"classes": legend})))
        }));
    }
    Ok(Box::new(move || {
        let r = r.read()?;
        let (ds, unread) = rows.read()?;
        let explain = |e: String| unread.explain(e);
        let polygons = training_polygons(&ds, fi)?;
        // Mean of each class's training pixels, tested in the system the polygons are held in.
        let classes = rasterops::class_means_in(&r, ds.coord_crs(), &bands, &polygons).map_err(explain)?;
        if classes.len() < 2 {
            return Err(explain("the training polygons need at least two classes with pixels under them".into()));
        }
        let means: Vec<(f32, Vec<f64>)> = classes.iter().enumerate().map(|(i, c)| ((i + 1) as f32, c.1.clone())).collect();
        let pixels = rasterops::classify_min_distance(&r, &bands, &means)?;
        let layer = class_layer(rasterops::derive(&r, &out, vec![pixels])?)?;
        let legend: Vec<Value> = classes.iter().enumerate().map(|(i, c)| json!({"value": i + 1, "class": c.0, "pixels": c.2})).collect();
        let then: Option<super::workflows::Then> = Some(Box::new(move |s: &mut Session, _: &mut Value| unread.say(s)));
        Ok(super::workflows::made_layer(out, layer, Some(json!({"classes": legend})), then))
    }))
}

fn index(s: &mut Session, p: &Value) -> CmdResult {
    super::workflows::made_or_ran(s, p, "raster.index")
}

/// The band math of a spectral index, over the numbers of the bands it reads (the Indices section's
/// formulas, and a STAC item's: `stac.addIndex` puts its bands at these numbers).
pub(crate) fn index_expression(idx: &str, blue: u64, green: u64, red: u64, nir: u64, swir: u64) -> Result<String, String> {
    Ok(match idx {
        "ndvi" => format!("(b{nir} - b{red}) / (b{nir} + b{red})"),
        "ndwi" => format!("(b{green} - b{nir}) / (b{green} + b{nir})"),
        "savi" => format!("(b{nir} - b{red}) * 1.5 / (b{nir} + b{red} + 0.5)"),
        "nbr" => format!("(b{nir} - b{swir}) / (b{nir} + b{swir})"),
        "ndbi" => format!("(b{swir} - b{nir}) / (b{swir} + b{nir})"),
        "evi" => format!("2.5 * (b{nir} - b{red}) / (b{nir} + 6 * b{red} - 7.5 * b{blue} + 1)"),
        // CIgreen: Gitelson et al., "Remote estimation of chlorophyll content in higher plant leaves", Int. J. Remote Sens. 1997 (and
        // Gitelson, Gritz and Merzlyak 2003): near infrared over green, less one. Not bounded to -1..1.
        "ci" => format!("b{nir} / b{green} - 1"),
        // GEMI: Pinty and Verstraete, "GEMI: a non-linear index to monitor global vegetation from satellites", Vegetatio 1992:
        // eta (1 - 0.25 eta) - (red - 0.125) / (1 - red), with eta = (2 (nir^2 - red^2) + 1.5 nir + 0.5 red) / (nir + red + 0.5).
        // It reads reflectance from 0 to 1 (scale and offset applied first).
        "gemi" => {
            let eta = format!("((2 * (b{nir} * b{nir} - b{red} * b{red}) + 1.5 * b{nir} + 0.5 * b{red}) / (b{nir} + b{red} + 0.5))");
            format!("{eta} * (1 - 0.25 * {eta}) - (b{red} - 0.125) / (1 - b{red})")
        }
        o => return Err(format!("unknown index '{o}'")),
    })
}

/// Where an index can't be worked out, which `raster.index` and `stac.addIndex` leave without a
/// value and say so: CIgreen divides by green (so green at or below 0), GEMI by one less red
/// (so red at or above 1) and by near infrared plus red plus 0.5 (so the two adding up to -0.5).
/// `green`, `red` and `nir` are the bands' numbers in the expression; none: the index is defined
/// everywhere its bands have values.
pub(crate) fn index_undefined(idx: &str, green: u64, red: u64, nir: u64) -> Vec<rasterops::Undefined> {
    use rasterops::Undefined;
    let band = |b: u64| usize::try_from(b).ok();
    match idx {
        "ci" => band(green).map(|g| Undefined::AtMost(g, 0.0)).into_iter().collect(),
        "gemi" => match (band(red), band(nir)) {
            (Some(r), Some(n)) => vec![Undefined::AtLeast(r, 1.0), Undefined::SumIs(n, r, -0.5)],
            (Some(r), None) => vec![Undefined::AtLeast(r, 1.0)],
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}

/// What to say of the `n` cells of index `idx` left without a value where it is undefined
/// ([`index_undefined`]); none when there are none.
pub(crate) fn index_undefined_note(idx: &str, n: usize) -> Option<rustgis_data::loss::Note> {
    let (name, cells, why) = match idx {
        "ci" => ("CIgreen", "where green is 0 or below", "it divides by green"),
        "gemi" => (
            "GEMI",
            "where red is 1 or above, or near infrared plus red is -0.5,",
            "it divides by 1 minus red and by near infrared plus red plus 0.5, and needs reflectance from 0 to 1",
        ),
        _ => return None,
    };
    let text = match n {
        0 => return None,
        1 => format!("1 cell {cells} has no {name} value ({why})"),
        n => format!("{n} cells {cells} have no {name} value ({why})"),
    };
    Some(rustgis_data::loss::Note::loss(rustgis_data::loss::LossCode::DroppedValue, text))
}

/// The cells of index `idx` left without a value, as one `dropped.value` loss (one notice per
/// kind): those `past` the range of 32-bit floats, then the `undefined` ones where the index can't
/// be worked out ([`index_undefined_note`]). `None` when there are neither.
pub(crate) fn index_value_loss(idx: &str, past: usize, undefined: usize) -> Option<rustgis_data::loss::Note> {
    let texts: Vec<String> =
        rasterops::past_f32_note(past).into_iter().chain(index_undefined_note(idx, undefined).map(|n| n.text)).collect();
    (!texts.is_empty()).then(|| rustgis_data::loss::Note::loss(rustgis_data::loss::LossCode::DroppedValue, texts.join("; ")))
}

/// What to say once an index is made: a band left aside (`aside`), and the cells left without a
/// value ([`index_value_loss`]: a loss, as `stac.addIndex` says it), by the output's name.
fn index_notes(idx: &str, out: &str, aside: Option<String>, past: usize, undefined: usize) -> super::workflows::Then {
    let loss = index_value_loss(idx, past, undefined).map(|n| n.prefixed(out));
    Box::new(move |s: &mut Session, _: &mut Value| {
        if let Some(a) = aside {
            s.notify(a, false);
        }
        if let Some(note) = loss {
            s.say(note);
        }
    })
}

/// The refusal of an index with no value in any cell, by what the run counted: the `undefined`
/// cells where the index can't be worked out ([`index_undefined`]) and those `past` the range of
/// 32-bit floats. When neither explains it, the bands have no value here.
fn no_value(idx: &str, undefined: usize, past: usize) -> String {
    let why: Vec<String> = index_undefined_note(idx, undefined).map(|n| n.text).into_iter().chain(rasterops::past_f32_note(past)).collect();
    let why = if why.is_empty() { "its bands are zero or empty here".to_string() } else { why.join("; ") };
    format!("the {idx} index has no value in any cell: {why}, so it can't be worked out")
}

/// What a spectral index reads of the session, and the work that makes it.
pub(crate) fn index_work(s: &Session, p: &Value) -> Result<super::workflows::Work, String> {
    let r = input(s, p)?;
    let idx = ps(p, "index").ok_or("index is required")?.to_string();
    // A band the index reads that isn't a whole number from 1 is refused, not read as the default
    // (#4221); one it doesn't read is left aside, with a notice unless it is its own default (the
    // desktop sends all five). With each key at its own default (1 to 5), the expression names the
    // bands it reads.
    let reads = index_expression(&idx, 1, 2, 3, 4, 5)?;
    let read = |d: u64| reads.contains(&format!("b{d}"));
    let bn = |k: &str, d: u64| if read(d) { super::raster::band_number(p, k, d) } else { Ok(d) };
    let (blue, green, red, nir, swir) = (bn("blue", 1)?, bn("green", 2)?, bn("red", 3)?, bn("nir", 4)?, bn("swir", 5)?);
    let unread: Vec<&str> = [("blue", 1), ("green", 2), ("red", 3), ("nir", 4), ("swir", 5)]
        .into_iter()
        .filter(|(k, d)| !read(*d) && p.get(*k).is_some_and(|v| !v.is_null()) && f(p, k) != Some(*d as f64))
        .map(|(k, _)| k)
        .collect();
    let aside = (!unread.is_empty()).then(|| {
        let it = if unread.len() == 1 { "it" } else { "them" };
        format!("{} left aside: the {} index doesn't read {it}", unread.join(", "), idx.to_uppercase())
    });
    let expr = index_expression(&idx, blue, green, red, nir, swir)?;
    let out = name(p, format!("{}_{idx}", r.held().name))?;
    // An index that is undefined in places ([`index_undefined`]) and has no value anywhere is no result.
    let undefined_where = index_undefined(&idx, green, red, nir);
    let guarded = !undefined_where.is_empty();
    // A file too large to read whole at its full size: a block at a time (#2865).
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(blocks) = super::in_blocks::plan(s, &r, &out)? {
        return Ok(Box::new(move || {
            // Cells past the range of 32-bit floats, and cells where the index is undefined, added up over the blocks and said once.
            let (past, undefined) = (std::cell::Cell::new(0usize), std::cell::Cell::new(0usize));
            // Whether any block has a cell with a value: the result is judged whole, not block by block.
            let any = std::cell::Cell::new(false);
            let made = blocks.run(
                |block, _| {
                    let (cells, n, u) = rasterops::band_math_guarded(block, &expr, &undefined_where)?;
                    past.set(past.get().saturating_add(n));
                    undefined.set(undefined.get().saturating_add(u));
                    if guarded && !any.get() && rasterops::has_values(&cells, block.width as usize)? {
                        any.set(true);
                    }
                    Ok(cells)
                },
                super::in_blocks::Shape::default(),
            )?;
            if guarded && !any.get() {
                return Err(no_value(&idx, undefined.get(), past.get()));
            }
            Ok(super::workflows::also(made, index_notes(&idx, &out, aside, past.get(), undefined.get())))
        }));
    }
    Ok(Box::new(move || {
        let r = r.read()?;
        let (cells, past, undefined) = rasterops::band_math_guarded(&r, &expr, &undefined_where)?;
        if guarded && !rasterops::has_values(&cells, r.width as usize)? {
            return Err(no_value(&idx, undefined, past));
        }
        super::workflows::made_then(rasterops::derive(&r, &out, vec![cells])?, None, Some(index_notes(&idx, &out, aside, past, undefined)))
    }))
}

/// Processes a raster via clipping or resampling.
///
/// ### Polygon Clipping Semantics (`operation: "clip"`, `"polygon": "<layer>"`)
/// - **Selection Propagation (`selectedOnly`)**:
///   - When `Some(true)`: Clips strictly using features currently selected in the polygon layer.
///     If the selection is empty, returns an actionable error (`"<layer>: no features are selected"`).
///   - When `Some(false)`: Clips using all features in the polygon layer, ignoring any selection.
///   - When omitted (`None` or `null`): For backward compatibility, clips to the selection if non-empty,
///     otherwise clips using all features.
///   - Non-boolean values are rejected with an explicit validation error.
///   - Each of them less the features the layer's definition query hides; when it hides every one
///     the tool would read, the run is refused.
/// - **Per-Zone and Overlap Semantics**:
///   - Every polygon geometry (including multipart geometries) is already WGS 84 lon/lat.
///   - Polygon exterior rings and interior holes are strictly validated; invalid or failed holes reject
///     the containing polygon rather than distorting the boundary.
///   - Polygons are combined into a composite scanline mask over the raster. Holes cut out cells using the
///     even-odd rule within each polygon. Where multiple polygons overlap, their coverage is combined
///     (union: any cell falling inside at least one polygon is retained).
///   - The raster is cropped to the tight bounding box of valid selected polygons, and cells outside the
///     polygons receive NoData; in a raster with alpha, or a three-band colour one without NoData (which
///     gains an alpha band), they are see-through, 0 in every band, so its pixel type is kept.
/// - **Partial Failure Reporting**:
///   - Features with invalid geometry are skipped and reported in the result messages.
///   - Polygon parts that cannot be projected onto the raster grid are reported separately.
///   - If all features fail, the operation fails and reports the specific failure cause of the first feature.
fn process(s: &mut Session, p: &Value) -> CmdResult {
    super::workflows::made_or_ran(s, p, "raster.process")
}

#[cfg(not(target_arch = "wasm32"))]
#[path = "clip_blocks.rs"]
mod clip_blocks;

/// Whether an extent clip may need a results file. Planning uses the displayed grid alone
/// and pads the window before scaling it to the full grid. Execution checks the admitted
/// effect before writing, in case the exact window or available memory differs.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn clip_may_write(reading: &super::in_blocks::Reading, p: &Value) -> bool {
    if clip_polygon(p).is_some() {
        return true;
    }
    let Some(extent) = p.get("extent").and_then(Value::as_array) else { return true };
    let bounds: Vec<_> = extent.iter().filter_map(Value::as_f64).collect();
    let [x0, y0, x1, y1] = bounds.as_slice() else { return true };
    let r = reading.held();
    let Ok((cols, rows)) = extent_window(r, &Extent::new(*x0, *y0, *x1, *y1)) else { return true };
    let (w, h) = reading.full();
    let scale = |size: usize, held: u32, full: u32| {
        (size as u64 + 2).saturating_mul(u64::from(full)).div_ceil(u64::from(held.max(1))).min(u64::from(full))
    };
    let samples = scale(cols.len(), r.width, w).saturating_mul(scale(rows.len(), r.height, h)).saturating_mul(r.band_count() as u64);
    let limit = rustgis_data::raster::max_samples();
    #[cfg(test)]
    let limit = super::gp::PART_SAMPLES.with(std::cell::Cell::get).unwrap_or(limit);
    samples.saturating_mul(2) > limit as u64 || !super::in_blocks::affordable(samples.saturating_mul(12))
}

/// What a clip or resample reads of the session (the raster, and the polygons or extent it is
/// clipped to), and the work that makes it.
pub(crate) fn process_work(s: &Session, p: &Value) -> Result<super::workflows::Work, String> {
    let r = input(s, p)?;
    #[cfg(not(target_arch = "wasm32"))]
    let tiled_clip = (ps(p, "operation") == Some("clip")).then(|| clip_blocks::Clip::plan(s, &r)).flatten();
    match ps(p, "operation").ok_or("operation is required")? {
        "clip" if p.get("polygon").is_some_and(|v| !v.is_null()) => {
            // Before the mask, which places the polygons on the raster's coordinates.
            r.held().require_coordinates_coded()?;
            // A name over the limit is refused before any feature is transformed.
            let out = name(p, format!("{}_clip", r.held().name))?;
            let pl = clip_polygon(p).ok_or("polygon is a polygon layer's name")?;
            let l = s
                .map()
                .layer_by_name(pl)
                .filter(|l| l.geometry_type() == GeometryType::Polygon)
                .ok_or_else(|| format!("no polygon layer '{pl}'"))?;
            let selection = match p.get("selectedOnly") {
                Some(Value::Bool(true)) if l.selection.is_empty() => return Err(format!("{pl}: no features are selected")),
                // Backward-compatible default: if features are selected, clip to selection; otherwise clip all.
                Some(Value::Bool(true) | Value::Null) | None => l.selection.clone(),
                Some(Value::Bool(false)) => Vec::new(),
                Some(_) => {
                    return Err("parameter 'selectedOnly' must be a boolean (true or false)".into());
                }
            };
            if l.dataset.features.is_empty() {
                return Err(format!("{pl}: has no features to clip by"));
            }
            // The layer's rows are shared, not copied: the work reads them on its own thread, where it
            // looks at Cancel.
            let (ds, query, pl) = (l.dataset.clone(), l.definition_query.clone(), pl.to_string());
            Ok(Box::new(move || {
                // Matched a row at a time, as the tools' [`rustgis_map::Layer::resolve_rows`] does. A query
                // that can't be read isn't applied, as on the map and in the tools, and is said.
                let (query, query_notice) = match rustgis_data::rows::Query::compile(query.as_deref(), &ds) {
                    Ok(query) => (Some(query), None),
                    Err(e) => (None, unreadable_query(&pl, e)),
                };
                let env = rustgis_data::query::Env::default();
                let mut hidden = false;
                let mut polygons: Vec<Vec<Vec<Coord>>> = Vec::new();
                let mut failed_features = Vec::new();
                // In the system the layer holds its coordinates in, converted onto the raster's grid
                // (none of it when it is the raster's own).
                let held = ds.coord_crs();
                let rows: Vec<usize> = if selection.is_empty() { (0..ds.features.len()).collect() } else { selection };
                for (k, row) in rows.into_iter().enumerate() {
                    if k.is_multiple_of(4096) {
                        rustgis_data::progress::check().map_err(|e| e.to_string())?;
                    }
                    let Some(f) = ds.features.row(row) else { continue };
                    if query.as_ref().is_some_and(|q| !q.matches(&ds, row, &env)) {
                        hidden = true;
                        continue;
                    }
                    match f.geometry().as_deref() {
                        Some(Geometry::Polygon(polys)) => match rasterops::validated_polygon_parts(polys) {
                            Ok(transformed) => {
                                polygons.extend(transformed);
                            }
                            Err(e) => {
                                failed_features.push((f.id(), e));
                            }
                        },
                        _ => {
                            failed_features.push((
                                f.id(),
                                rasterops::PolygonTransformError::InvalidExterior("missing or non-polygon geometry".into()),
                            ));
                        }
                    }
                }
                // Let go of once its polygons are collected, so an edit meanwhile doesn't copy them.
                drop(ds);
                if polygons.is_empty() {
                    if let Some((first_id, first_err)) = failed_features.first() {
                        return Err(format!("{pl}: has no valid polygon geometries (feature {first_id}: {first_err})"));
                    }
                    if hidden {
                        return Err(format!("{pl}: its definition query hides every feature the tool would read"));
                    }
                    return Err(format!("{pl}: has no valid polygon geometries"));
                }
                if !failed_features.is_empty() {
                    log::warn!("{pl}: {} feature(s) failed polygon validation during clipping", failed_features.len());
                }
                let skipped = failed_features.len();
                #[cfg(not(target_arch = "wasm32"))]
                let (r, source) = clip_source(r, tiled_clip)?;
                #[cfg(not(target_arch = "wasm32"))]
                if let Some(source) = source {
                    let mut failed = Vec::new();
                    let placed = source.polygon(held, &polygons, &mut failed).map_err(|e| format!("{pl}: {e}"))?;
                    let Some(placed) = placed else {
                        return Err(no_clip_cells(r.held(), &pl, failed.len()));
                    };
                    source.check_scan(placed.window())?;
                    let window = placed.covered_window()?.ok_or_else(|| no_clip_cells(r.held(), &pl, failed.len()))?;
                    let (extra, then) = clip_notes(&pl, skipped, failed.len(), query_notice);
                    return match source.read_clip(&r, &window, Some(&placed), &out)? {
                        Some(clipped) => super::workflows::made_then(clipped, extra, then),
                        None => source.write(out, window, Some(&placed), extra, then),
                    };
                }
                // Only the part of a file read in place under the polygons is read (#2865).
                let mut input = match polygon_part(&r, held, &polygons).map_err(|e| format!("{pl}: {e}"))? {
                    Some((part, share)) => r.read_part(part, share)?,
                    None => r.read()?,
                };
                let mut failed_parts = Vec::new();
                let mut found = polygon_window(&input, held, &polygons, &mut failed_parts).map_err(|e| format!("{pl}: {e}"))?;
                // A part that doesn't hold all of the polygons' window: the whole file, as before.
                if matches!(found, Some((None, _))) {
                    drop(input);
                    input = r.read()?;
                    failed_parts.clear();
                    found = polygon_window(&input, held, &polygons, &mut failed_parts).map_err(|e| format!("{pl}: {e}"))?;
                }
                let Some((Some((cols, rows, corner)), mask)) = found else {
                    return Err(no_clip_cells(&input, &pl, failed_parts.len()));
                };
                input.used();
                let clipped = clip_window(&input, cols, rows, Some(&mask), corner, out)?;
                // The part goes before the clip is written as a file.
                drop(input);
                // Each a loss with its code: said as a notice once the clip is added, and kept in the
                // answer's `messages` for a script.
                let (extra, then) = clip_notes(&pl, skipped, failed_parts.len(), query_notice);
                super::workflows::made_then(clipped, extra, then)
            }))
        }
        "clip" => {
            // Before the extent is placed on the raster's coordinates.
            r.held().require_coordinates_coded()?;
            let e = match p.get("extent").and_then(Value::as_array) {
                Some(a) => {
                    let n: Vec<f64> = a.iter().filter_map(Value::as_f64).collect();
                    let [x0, y0, x1, y1] = n.as_slice() else { return Err("extent is [minLon, minLat, maxLon, maxLat]".into()) };
                    Extent::new(*x0, *y0, *x1, *y1)
                }
                None => {
                    let m = s.map();
                    let (w, h) = s.view_size;
                    let ce = m.camera.extent(w, h);
                    let mut e = Extent::EMPTY;
                    for c in [Coord::new(ce.min_x, ce.min_y), Coord::new(ce.max_x, ce.max_y)] {
                        if let Some(ll) = m.to_lonlat(c) {
                            e.expand(ll);
                        }
                    }
                    e
                }
            };
            // Checked on the raster the layer holds, which covers the same ground as its file:
            // only that part of the file is read (#2865).
            extent_window(r.held(), &e)?;
            let part = extent_part(r.held(), &e);
            let out = name(p, format!("{}_clip", r.held().name))?;
            Ok(Box::new(move || {
                #[cfg(not(target_arch = "wasm32"))]
                let (r, source) = clip_source(r, tiled_clip)?;
                #[cfg(not(target_arch = "wasm32"))]
                if let Some(source) = source {
                    let window = source.extent(&e)?;
                    return match source.read_clip(&r, &window, None, &out)? {
                        Some(clipped) => super::workflows::made(clipped, None),
                        None => source.write(out, window, None, None, None),
                    };
                }
                // A third of what a run holds: the part, its clip, and the clip's file at once.
                let input = match part {
                    Some(part) => r.read_part(part, 3)?,
                    None => r.read()?,
                };
                // The part goes before the clip is written as a file.
                let clipped = match part_window(&input, &e)? {
                    Some((cols, rows, corner)) => {
                        input.used();
                        let clipped = clip_window(&input, cols, rows, None, corner, out)?;
                        drop(input);
                        clipped
                    }
                    // A part that doesn't hold all of the window (the file isn't as the layer
                    // found it): the whole file, as before.
                    None => {
                        drop(input);
                        let whole = r.read()?;
                        let (cols, rows) = extent_window(&whole, &e)?;
                        clip_window(&whole, cols, rows, None, None, out)?
                    }
                };
                super::workflows::made(clipped, None)
            }))
        }
        "resample" => {
            // Never coarser than the raster itself; trailing columns and rows short of a full
            // block are left out.
            r.held().require_coordinates_coded()?;
            let factor = resample_factor(p)?;
            let out = name(p, format!("{}_resampled", r.held().name))?;
            // A file too large to read whole at its full size: made from the file a block at a
            // time (#2865), held when it can be, else written to the results folder. One this
            // computer can't give the memory for now, or of more bands than a file written a row
            // of tiles at a time takes, reads the finest level of the file that fits, as before,
            // and says so.
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(reading) = super::in_blocks::plan_read(&r) {
                let (k, w, h) = super::in_blocks::resample_size(reading.full(), factor);
                let bands = r.held().band_count();
                let held = super::in_blocks::holds(super::in_blocks::resample_samples(reading.full(), factor, bands));
                // Planned with blocks of the factor alone; the file's tiles, which the work reads
                // as it runs (not here, on the window's thread), choose the blocks it reads.
                let plain = resample_block(k, None, |_, _| true);
                // One too large to hold needs a folder to write to: without one, it reads the
                // file as before.
                let folder = (!held).then(|| super::in_blocks::results_folder(s).ok()).flatten();
                if (held || (super::in_blocks::streams(bands) && folder.is_some()))
                    && super::in_blocks::affordable(resample_need(w, h, bands, held, plain, k))
                {
                    reading.refused_in_script(s)?;
                    return Ok(Box::new(move || {
                        // Blocks of whole tiles where the part reader reads them at full size and
                        // the computer can give them now, else of the factor alone; the memory
                        // planned for is the blocks read.
                        let fits = |cols: u32, rows: u32| reading.part_fits(cols, rows);
                        let blocks = [resample_block(k, reading.chunk(), fits), resample_block(k, None, fits)];
                        let block = blocks
                            .into_iter()
                            .find(|b| fits(b.0, b.1) && super::in_blocks::affordable(resample_need(w, h, bands, held, *b, k)));
                        match block {
                            Some(block) => resample_in_blocks(&reading, k, out, folder, block),
                            // Short of it since then: the file read as before.
                            None => resample_whole(&r, factor, out),
                        }
                    }));
                }
            }
            Ok(Box::new(move || resample_whole(&r, factor, out)))
        }
        o => Err(format!("unknown operation '{o}'")),
    }
}

/// The factor a resample is by: `factor`, a whole number from 2 to 64 (as [`uint`] reads it: a
/// float with no fraction or a numeric string too), 2 when not given or null. Any other value is
/// refused, not taken as 2 or held to 2 or 64 (#4238).
pub(crate) fn resample_factor(p: &Value) -> Result<u32, String> {
    match p.get("factor").filter(|v| !v.is_null()) {
        None => Ok(2),
        Some(v) => uint(p, "factor").filter(|k| (2..=64).contains(k)).map(|k| k as u32).ok_or_else(|| {
            format!("factor {v}: resample takes a whole number from 2 to 64; for another cell size use raster.project with cellSize")
        }),
    }
}

/// What a resample `w` × `h` of `bands` bands made a block at a time holds, planned before it is
/// set aside. `held`: its bands and its file, and for several bands the copy of them interleaved
/// that the file is made from (one band is written from itself). Written: a row of blocks of the
/// result (blocks of `block` of the file, `k` times the result's), and its file's levels' rows as
/// they are written, with the tables of its tiles and the overview kept. Either way, a block of the
/// file as it is read: its samples, and its tiles as decoded, about as many again.
#[cfg(not(target_arch = "wasm32"))]
fn resample_need(w: u32, h: u32, bands: usize, held: bool, block: (u32, u32), k: u32) -> u64 {
    // 4 bytes a sample, twice: as held, and as its tiles are decoded.
    let input = u64::from(block.0).saturating_mul(u64::from(block.1)).saturating_mul(bands as u64).saturating_mul(4 * 2);
    if held {
        let copies = if bands > 1 { 3 } else { 2 };
        return u64::from(w).saturating_mul(u64::from(h)).saturating_mul(bands as u64).saturating_mul(4 * copies).saturating_add(input);
    }
    let rows = block.1 / k.max(1);
    let row = u64::from(w).saturating_mul(u64::from(rows)).saturating_mul(bands as u64).saturating_mul(4);
    super::in_blocks::stream_peak(w, h, bands).saturating_add(row).saturating_add(input)
}

/// The columns and rows of the blocks a resample by `k` reads of a file whose tiles are `chunk`:
/// whole multiples of `k` near [`super::in_blocks::BLOCK`]'s size, and of the tiles too where a
/// common multiple stays within four blocks' columns or rows, so that no tile is decoded for two
/// blocks, and `fits` says the part reader reads a block that size at full size
/// ([`super::in_blocks::Reading::part_fits`]).
#[cfg(not(target_arch = "wasm32"))]
fn resample_block(k: u32, chunk: Option<(u32, u32)>, fits: impl Fn(u32, u32) -> bool) -> (u32, u32) {
    let k = k.max(1);
    let side = |block: u32, tile: Option<u32>| {
        let plain = (block / k).max(1) * k;
        let Some(tile) = tile.filter(|t| *t > 0) else { return plain };
        let gcd = |mut a: u64, mut b: u64| {
            while b != 0 {
                (a, b) = (b, a % b);
            }
            a
        };
        let lcm = u64::from(k) / gcd(u64::from(k), u64::from(tile)) * u64::from(tile);
        match u32::try_from(lcm) {
            Ok(lcm) if lcm <= block.saturating_mul(4) => (block / lcm).max(1) * lcm,
            _ => plain,
        }
    };
    let (bw, bh) = super::in_blocks::BLOCK;
    let (aligned, plain) = ((side(bw, chunk.map(|c| c.0)), side(bh, chunk.map(|c| c.1))), (side(bw, None), side(bh, None)));
    // Whole tiles each way the part reader reads at full size, else one way, else neither.
    [aligned, (aligned.0, plain.1), (plain.0, aligned.1)].into_iter().find(|(c, r)| fits(*c, *r)).unwrap_or(plain)
}

/// A resample by `factor` of `r` read whole (the finest level of a file read in place that
/// fits), called `out`: each output pixel the mean of the valid pixels of the block it covers.
fn resample_whole(r: &super::workflows::Input, factor: u32, out: String) -> Result<super::workflows::Made, String> {
    let r = r.read()?;
    let k = factor.min(r.width.min(r.height)).max(1);
    let (w, h) = ((r.width / k).max(1), (r.height / k).max(1));
    // Each output pixel is the mean of the valid pixels it covers; one covering none
    // takes the result's no-data value (the raster's, else the one cells with no value
    // take).
    let (empty, alpha) = (resample_empty(&r), alpha_band(&r));
    let bands = (0..r.band_count())
        .map(|b| {
            // A cell reads its k × k block; the cells are counted and cancellable.
            let cost = (k * k) as usize;
            rasterops::per_index(
                w as usize * h as usize,
                w as usize,
                cost,
                || (),
                |_, i| {
                    let (row, col) = ((i / w as usize) as u32, (i % w as usize) as u32);
                    let cells = (0..k)
                        .flat_map(|dy| (0..k).map(move |dx| (col * k + dx, row * k + dy)))
                        .filter(|(x, y)| *x < r.width && *y < r.height)
                        .map(|(x, y)| (y * r.width + x) as usize);
                    resample_mean(&r, b, alpha, cells, empty)
                },
            )
        })
        .collect::<Result<Vec<_>, _>>()?;
    let gt =
        GeoTransform { pixel_width: r.transform.pixel_width * k as f64, pixel_height: r.transform.pixel_height * k as f64, ..r.transform };
    let nodata = r.nodata.or(Some(NODATA as f64));
    let color = if matches!(r.color, ColorHint::Palette(_)) { ColorHint::Gray } else { r.color.clone() };
    let mut out = Raster::new(out, w, h, bands, gt, r.crs, nodata, color, r.data_type.clone()).map_err(|e| e.to_string())?;
    out.white_is_zero = r.white_is_zero;
    out.sample_bits = r.sample_bits;
    // A block's mean is of the same band, so it keeps the input's band identity.
    out.bands.iter_mut().zip(&r.bands).for_each(|(o, i)| {
        o.copy_identity_from(i);
    });
    // The blocks average values rounded when the file was read, some or all of them.
    out.keep_rounded_mark(&r);
    let notes: Vec<rustgis_data::loss::Note> = resample_palette_note(&r, &r.name).into_iter().collect();
    let then: super::workflows::Then = Box::new(move |s: &mut Session, _: &mut Value| {
        for note in notes {
            s.say(note);
        }
    });
    super::workflows::made_then(out, None, Some(then))
}

/// What a resample `out` of `source` written to a file says it leaves out: with alpha, the file
/// says which pixels have a value by alpha, not by the no-data value `source` has, which a held
/// resample keeps (`cogwrite::TileStream`).
#[cfg(not(target_arch = "wasm32"))]
fn alpha_nodata_note(source: &Raster, out: &str) -> Option<String> {
    let alpha = match source.color {
        ColorHint::Rgb { alpha } => alpha && source.band_count() >= 4,
        ColorHint::GrayAlpha => source.band_count() >= 2,
        _ => false,
    };
    let d = source.nodata.filter(|_| alpha)?;
    Some(format!("{out}: its no-data value {d} isn't written to its file: alpha says which of its pixels have a value"))
}

/// What a resample of `r` (layer `layer`) says it leaves out: a palette's colour table, whose
/// indexes it averages as grey values (a mean of indexes is no colour of the table), as a loss.
fn resample_palette_note(r: &Raster, layer: &str) -> Option<rustgis_data::loss::Note> {
    matches!(r.color, ColorHint::Palette(_)).then(|| {
        rustgis_data::loss::Note::loss(
            rustgis_data::loss::LossCode::DroppedColorTable,
            format!("{layer}: its colour table isn't kept: its colour indexes are resampled as grey values"),
        )
    })
}

/// A resample by `k` of a large file read in place, made a block at a time from the file at its
/// full size ([`super::in_blocks::Reading::each_block`]): each output pixel the mean of the valid
/// pixels of the `k` × `k` it covers, as a whole raster's resample makes it, its trailing columns
/// and rows short of a full block left out. Blocks are whole multiples of `k` each way, so no
/// output pixel spans two. Its memory ([`resample_need`]) is planned by the caller, which reads
/// the file as before when the computer can't give it.
#[cfg(not(target_arch = "wasm32"))]
fn resample_in_blocks(
    reading: &super::in_blocks::Reading,
    k: u32,
    out: String,
    folder: Option<std::path::PathBuf>,
    size: (u32, u32),
) -> Result<super::workflows::Made, String> {
    let (fw, fh) = reading.full();
    let (w, h) = ((fw / k).max(1), (fh / k).max(1));
    let need = resample_need(w, h, reading.held().band_count(), folder.is_none(), size, k);
    let _held = rustgis_data::memory::Holding::of(need);
    let note = |rounded: u64| {
        let mut notes = super::gp::tiled_read_notes(&[super::gp::ReadNote::rounded(reading.layer(), rounded)], "its");
        notes.extend(resample_palette_note(reading.held(), reading.layer()));
        notes
    };
    let Some(folder) = folder else {
        let mut res: Vec<Vec<f32>> = Vec::new();
        let mut first: Option<Raster> = None;
        let mut marks: Vec<bool> = Vec::new();
        let rounded = reading.each_block::<String>((0, w * k), (0, h * k), size, |cols, rows, read| {
            let r = &read.raster;
            if res.is_empty() {
                res = (0..r.band_count())
                    .map(|_| rasterops::new_band(w as usize, h as usize, resample_empty(r)))
                    .collect::<Result<_, _>>()?;
                marks = vec![false; r.band_count()];
            }
            marks.iter_mut().enumerate().for_each(|(b, m)| *m |= r.band_rounded(b));
            let (ox0, oy0) = (cols.0 / k, rows.0 / k);
            for (means, dst) in block_means(read, k, cols, rows)?.iter().zip(res.iter_mut()) {
                let ow = ((cols.1 - cols.0) / k) as usize;
                for (row, line) in means.chunks(ow.max(1)).enumerate() {
                    let at = (oy0 as usize + row) * w as usize + ox0 as usize;
                    let d = dst
                        .get_mut(at..at + line.len())
                        .ok_or_else(|| format!("{}: a block's means don't fit the result", reading.layer()))?;
                    d.copy_from_slice(line);
                }
            }
            if first.is_none() {
                first = Some(resampled_as(read, k, &out)?);
            }
            Ok(())
        })?;
        let t = first.ok_or_else(|| format!("{}: it has no pixels", reading.layer()))?;
        let mut res =
            Raster::new(out, w, h, res, t.transform, t.crs, t.nodata, t.color.clone(), t.data_type.clone()).map_err(|e| e.to_string())?;
        res.white_is_zero = t.white_is_zero;
        res.sample_bits = t.sample_bits;
        res.bands.iter_mut().zip(&t.bands).for_each(|(o, i)| {
            o.copy_identity_from(i);
        });
        // The blocks average values rounded when the file was read, some or all of them.
        res.rounded = Vec::new();
        res.rounded_some = if marks.contains(&true) { marks } else { Vec::new() };
        let notes = note(rounded);
        let then: super::workflows::Then = Box::new(move |s: &mut Session, _: &mut Value| {
            for note in notes {
                s.say(note);
            }
        });
        return super::workflows::made_then(res, None, Some(then));
    };
    // Too large to hold: written a row of blocks at a time to the results folder, read in place.
    let (oh, row_len) = (size.1 / k, w as usize * (size.1 / k) as usize);
    let (dest, staged, (overview, rounded)) = super::in_blocks::write_new(&folder, &out, |sink| {
        let (mut sink, mut stream, mut row) = (Some(sink), None, Vec::new());
        let mut marks: Vec<bool> = Vec::new();
        let rounded = reading
            .each_block::<super::in_blocks::BlockError>((0, w * k), (0, h * k), size, |cols, rows, read| {
                marks.resize(read.raster.band_count(), false);
                marks.iter_mut().enumerate().for_each(|(b, m)| *m |= read.raster.band_rounded(b));
                if stream.is_none() {
                    // Placed, named and coloured as a resample held is, its bands floats.
                    let t = resampled_as(read, k, &out)?;
                    let sink = sink.take().ok_or_else(|| "the result's file was started twice".to_string())?;
                    stream = Some(
                        super::in_blocks::stream(&t, w, h, raster::cogwrite::Samples::Floats, sink)
                            .map_err(super::in_blocks::BlockError::Data)?,
                    );
                    let empty = resample_empty(&read.raster);
                    row = (0..t.band_count()).map(|_| rasterops::new_band(w as usize, oh as usize, empty)).collect::<Result<_, _>>()?;
                }
                let ox0 = (cols.0 / k) as usize;
                let ow = ((cols.1 - cols.0) / k) as usize;
                for (means, dst) in block_means(read, k, cols, rows)?.iter().zip(row.iter_mut()) {
                    for (y, line) in means.chunks(ow.max(1)).enumerate() {
                        let at = y * w as usize + ox0;
                        let d = dst
                            .get_mut(at..at + line.len())
                            .ok_or_else(|| format!("{}: a block's means don't fit the result", reading.layer()))?;
                        d.copy_from_slice(line);
                    }
                }
                // A row of blocks done: its rows of the result written.
                if cols.1 == w * k {
                    let n = ((rows.1 - rows.0) / k) as usize * w as usize;
                    let rows: Vec<&[f32]> = row.iter().map(|b| b.get(..n.min(row_len)).unwrap_or_default()).collect();
                    stream.as_mut().map_or(Ok(()), |s: &mut raster::cogwrite::TileStream<_>| {
                        s.put_bands(&rows).map_err(super::in_blocks::BlockError::Data)
                    })?;
                }
                Ok(())
            })
            // A Cancel stays one; a writer's error keeps its cause.
            .map_err(super::in_blocks::BlockError::into_data)?;
        let stream = stream.ok_or_else(|| rustgis_data::DataError::Format(format!("{}: it has no pixels", reading.layer())))?;
        let (_, mut overview) = stream.finish()?;
        // The blocks average values rounded when the file was read, some or all of them, as a
        // held resample says of its bands.
        if let Some(o) = overview.as_mut().filter(|_| marks.contains(&true)) {
            o.rounded = Vec::new();
            o.rounded_some = marks;
        }
        Ok((overview, rounded))
    })?;
    let made = format!("resampled by {k} from {} at its full {fw} × {fh}", reading.layer());
    let mut notes = note(rounded);
    let source = reading.held();
    notes.extend(alpha_nodata_note(source, &out).map(rustgis_data::loss::Note::plain));
    let mut made = super::in_blocks::file_layer(out, &dest, staged, overview, &made, notes)?;
    // A byte colour image's resample is drawn on its 0 to 255, as one held is, not stretched as
    // the floats its file holds would be.
    if source.data_type == "UInt8" && matches!(source.color, ColorHint::Rgb { .. }) && source.band_count() >= 3 {
        made.layer_mut().style.stretch = rustgis_map::Stretch::Custom { min: 0.0, max: 255.0, bands: None };
    }
    Ok(made)
}

/// The means of a block of a resample by `k` (`read`, holding columns `cols` and rows `rows` of
/// the full image, whole multiples of `k`), a band each: each output pixel the mean of the valid
/// pixels of the `k` × `k` it covers, row by row, as a whole raster's resample makes it, and one
/// covering none the result's no-data value ([`resample_empty`]).
#[cfg(not(target_arch = "wasm32"))]
fn block_means(read: &rustgis_data::raster::PartRead, k: u32, cols: (u32, u32), rows: (u32, u32)) -> Result<Vec<Vec<f32>>, String> {
    let r = &read.raster;
    let (empty, alpha) = (resample_empty(r), alpha_band(r));
    let (ax, ay) = read.at;
    let (ox0, ox1, oy0, oy1) = (cols.0 / k, cols.1 / k, rows.0 / k, rows.1 / k);
    let ow = (ox1 - ox0) as usize;
    (0..r.band_count())
        .map(|b| {
            rasterops::per_index(
                ow * (oy1 - oy0) as usize,
                ow,
                (k * k) as usize,
                || (),
                |_, i| {
                    let (ox, oy) = (ox0 + (i % ow.max(1)) as u32, oy0 + (i / ow.max(1)) as u32);
                    let cells = (0..k).flat_map(|dy| (0..k).map(move |dx| ((oy * k + dy - ay) * r.width + (ox * k + dx - ax)) as usize));
                    resample_mean(r, b, alpha, cells, empty)
                },
            )
        })
        .collect()
}

/// The band of `r` that says which of its pixels have a value: an RGB raster's fourth when it
/// says it is alpha, grey and alpha's second.
fn alpha_band(r: &Raster) -> Option<usize> {
    r.color.alpha(r.band_count()).map(|(band, _)| band)
}

/// One resampled pixel of band `b` of `r`, from its pixels at `cells` (indexes into a band's
/// values): the mean of those with a value, `empty` for none. With `alpha`, which says which
/// pixels have a value, alpha's own mean counts a pixel with none as see-through (0), and the
/// colours before it are weighted by alpha, so a see-through pixel counts for nothing and a black
/// one is black (the plain mean where all are see-through).
fn resample_mean(r: &Raster, b: usize, alpha: Option<usize>, cells: impl Iterator<Item = usize> + Clone, empty: f32) -> f32 {
    let value = |band: usize, i: usize| r.bands.get(band).and_then(|x| x.data.get(i)).copied();
    let mean = |(sum, n): (f64, u32)| if n > 0 { (sum / f64::from(n)) as f32 } else { empty };
    let plain =
        || mean(cells.clone().filter_map(|i| value(b, i).filter(|v| r.is_valid(*v))).fold((0.0, 0), |(s, n), v| (s + f64::from(v), n + 1)));
    match alpha {
        Some(a) if b == a => mean(
            cells
                .clone()
                .filter_map(|i| value(b, i).map(|v| if r.is_valid(v) { v } else { 0.0 }))
                .fold((0.0, 0), |(s, n), v| (s + f64::from(v), n + 1)),
        ),
        Some(a) if b < a => {
            let (sum, weight) =
                cells.clone().fold((0.0f64, 0.0f64), |(s, w), i| match (value(b, i), value(a, i).filter(|v| r.is_valid(*v))) {
                    (Some(v), Some(al)) if v.is_finite() && al > 0.0 => (s + f64::from(v) * f64::from(al), w + f64::from(al)),
                    _ => (s, w),
                });
            if weight > 0.0 { (sum / weight) as f32 } else { plain() }
        }
        _ => plain(),
    }
}

/// The value a resampled pixel covering no pixel of `r` with a value takes: the result's no-data
/// value, `r`'s, else the one cells with no value take.
fn resample_empty(r: &Raster) -> f32 {
    r.nodata.map_or(NODATA, |d| d as f32)
}

/// A raster of one pixel of each band of a resample by `k` of the file `read` is a part of,
/// called `out`: placed on the resample's grid (the file's, `k` times coarser), with its system,
/// no-data value (the file's, else the one cells with no value take), colour (grey for a palette's
/// indexes, which a mean isn't), type and bands' names and wavelengths, as a whole raster's
/// resample makes them.
#[cfg(not(target_arch = "wasm32"))]
fn resampled_as(read: &rustgis_data::raster::PartRead, k: u32, out: &str) -> Result<Raster, String> {
    let r = &read.raster;
    let grid = read.grid.0;
    let gt = GeoTransform { pixel_width: grid.pixel_width * f64::from(k), pixel_height: grid.pixel_height * f64::from(k), ..grid };
    let nodata = r.nodata.or(Some(NODATA as f64));
    let color = if matches!(r.color, ColorHint::Palette(_)) { ColorHint::Gray } else { r.color.clone() };
    let mut t = Raster::new(out.to_string(), 1, 1, vec![vec![0.0]; r.band_count()], gt, r.crs, nodata, color, r.data_type.clone())
        .map_err(|e| e.to_string())?;
    t.bands.iter_mut().zip(&r.bands).for_each(|(o, i)| {
        o.copy_identity_from(i);
    });
    t.white_is_zero = r.white_is_zero;
    t.sample_bits = r.sample_bits;
    Ok(t)
}

/// The pixel window of `r` covering extent `e`'s edges (columns, rows); an error when it can't be
/// placed on the raster or doesn't overlap it.
fn extent_window(r: &Raster, e: &Extent) -> Result<(std::ops::Range<u32>, std::ops::Range<u32>), String> {
    grid_window(r, &r.transform, (r.width, r.height), r.extent(), e)
}

/// [`extent_window`] on a grid of `r`'s system: its transform `gt` and size, its ground `bounds`.
fn grid_window(
    r: &Raster,
    gt: &GeoTransform,
    (w, h): (u32, u32),
    bounds: Extent,
    e: &Extent,
) -> Result<(std::ops::Range<u32>, std::ops::Range<u32>), String> {
    let px = edge_pixels_on(r, gt, bounds, e).ok_or("the extent can't be placed on the raster")?;
    let c0 = px.iter().map(|p| p.0).fold(f64::INFINITY, f64::min).floor().max(0.0) as u32;
    let c1 = px.iter().map(|p| p.0).fold(f64::NEG_INFINITY, f64::max).ceil().min(f64::from(w)) as u32;
    let r0 = px.iter().map(|p| p.1).fold(f64::INFINITY, f64::min).floor().max(0.0) as u32;
    let r1 = px.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max).ceil().min(f64::from(h)) as u32;
    if c1 <= c0 || r1 <= r0 {
        return Err("the extent doesn't overlap the raster".into());
    }
    Ok((c0..c1, r0..r1))
}

/// [`extent_window`] of a part of a file ([`super::workflows::Input::read_part`]), found on the
/// whole grid it was read from, as a whole read finds it, then moved onto the part in whole
/// pixels, with its corner on that grid: `None` when the part doesn't hold all of it. A raster
/// read whole gives its own, and no corner.
fn part_window(r: &super::workflows::Read, e: &Extent) -> Result<Option<PartWindow>, String> {
    // Only the desktop reads a part of a file.
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(place) = r.place() {
        let (gt, w, h) = place.grid;
        let (cols, rows) = grid_window(r, &gt, (w, h), place.bounds, e)?;
        return Ok(onto_part(r, place, cols, rows));
    }
    extent_window(r, e).map(|(cols, rows)| Some((cols, rows, None)))
}

/// A window found on the whole grid `r`, a part of a file, was read from, moved onto the part in
/// whole pixels, with its corner on that grid: `None` when the part doesn't hold all of it.
#[cfg(not(target_arch = "wasm32"))]
fn onto_part(r: &Raster, place: &super::workflows::Place, cols: std::ops::Range<u32>, rows: std::ops::Range<u32>) -> Option<PartWindow> {
    let (c, row) = place.at;
    let inside = cols.start >= c && rows.start >= row && cols.end <= c + r.width && rows.end <= row + r.height;
    let corner = place.grid.0.to_world(f64::from(cols.start), f64::from(rows.start));
    inside.then(|| (cols.start - c..cols.end - c, rows.start - row..rows.end - row, Some(corner)))
}

/// The cells of `r` inside `polygons` (in `from`) and their window, as [`part_window`] gives an
/// extent's: a part of a file's found on the whole grid it was read from, so they are the cells a
/// whole read finds. A part that doesn't hold all of the polygons' window gives no window, and no
/// mask is made: on the whole grid it could be far larger than the part. `None` when no cell's
/// centre is inside.
pub(crate) fn polygon_window(
    r: &super::workflows::Read,
    from: Crs,
    polygons: &[Vec<Vec<Coord>>],
    failed_parts: &mut Vec<usize>,
) -> Result<Option<(Option<PartWindow>, Vec<bool>)>, String> {
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(place) = r.place() {
        let (gt, w, h) = &place.grid;
        let Some(placed) = rasterops::place_polygons(r, (gt, (*w, *h)), from, polygons, failed_parts)? else { return Ok(None) };
        let (cols, rows) = placed.window();
        if onto_part(r, place, cols, rows).is_none() {
            return Ok(Some((None, Vec::new())));
        }
        return Ok(placed.mask()?.map(|(cols, rows, mask)| (onto_part(r, place, cols, rows), mask)));
    }
    let Some(placed) = rasterops::place_polygons(r, (&r.transform, (r.width, r.height)), from, polygons, failed_parts)? else {
        return Ok(None);
    };
    Ok(placed.mask()?.map(|(cols, rows, mask)| (Some((cols, rows, None)), mask)))
}

/// The part of a layer's file under `polygons` (in `from`), for one read in place: their window on
/// the overview the layer holds, a pixel of it wider each way, as the overview's pixels can lie a
/// little off the file's. With the share of what a run holds to read it within: a third, as a clip
/// by extent, when the part is at most a third of the raster, so that it fits at the level the
/// whole file would be read at; else all of it, as the whole file is, so it is never read coarser
/// than that. `None` for a layer held whole, or when none reaches it.
pub(crate) fn polygon_part(
    input: &super::workflows::Input,
    from: Crs,
    polygons: &[Vec<Vec<Coord>>],
) -> Result<Option<(rustgis_data::raster::Part, usize)>, String> {
    if !input.reads_local_file() {
        return Ok(None);
    }
    let r = input.held();
    let placed = rasterops::place_polygons(r, (&r.transform, (r.width, r.height)), from, polygons, &mut Vec::new())?;
    Ok(placed.and_then(|placed| {
        let (cols, rows) = placed.window();
        let wider = |v: std::ops::Range<u32>| (v.start.saturating_sub(1), v.end.saturating_add(1));
        // Two pixels more each way: the part is read out to whole pixels.
        let area = (cols.len() as u64 + 4) * (rows.len() as u64 + 4);
        let share = if area * 3 <= u64::from(r.width) * u64::from(r.height) { 3 } else { 1 };
        Some((rustgis_data::raster::Part::pixels(wider(cols), wider(rows), (r.width, r.height))?, share))
    }))
}

/// A window of a raster's columns and rows, and its corner when found on another grid
/// ([`part_window`]).
type PartWindow = (std::ops::Range<u32>, std::ops::Range<u32>, Option<Coord>);

/// The part of a raster's ground under a longitude/latitude box ([`extent_window`]), as fractions
/// of its width and height, a pixel of its file wider each way so a file read at a finer level
/// than `r` still holds every pixel the box touches: the part a clip of it reads.
pub(super) fn extent_part(r: &Raster, e: &Extent) -> Option<rustgis_data::raster::Part> {
    let px = edge_pixels(r, e)?;
    let (w, h) = (f64::from(r.width.max(1)), f64::from(r.height.max(1)));
    let (fw, fh) = r.overview.map_or((w, h), |(fw, fh)| (f64::from(fw.max(1)), f64::from(fh.max(1))));
    let (x0, x1) = px.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), p| (a.min(p.0), b.max(p.0)));
    let (y0, y1) = px.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), p| (a.min(p.1), b.max(p.1)));
    rustgis_data::raster::Part::new(x0 / w - 1.0 / fw, y0 / h - 1.0 / fh, x1 / w + 1.0 / fw, y1 / h + 1.0 / fh)
}

/// [`extent_part`] for points read between cell centres (bilinear: a line's ground, #4597): wider
/// each way by pixels of `r`, not of its file, two or a 64th of the part's longer side, so that a
/// part read at `r`'s level or a finer one, at the next coarser one, or at any coarser one where it
/// is still 64 cells long, holds both cells either side of every point under the box. The box is
/// taken where `r` has it, whole turns round ([`turns_onto`]): `None` where no part of it has it all.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn extent_part_around(r: &Raster, e: &Extent) -> Option<rustgis_data::raster::Part> {
    let turns = turns_onto(r, e)?;
    let px = edge_pixels(r, e)?;
    let (w, h) = (f64::from(r.width.max(1)), f64::from(r.height.max(1)));
    let (x0, x1) = px.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), p| (a.min(p.0), b.max(p.0)));
    let (y0, y1) = px.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), p| (a.min(p.1), b.max(p.1)));
    let (x0, x1) = (x0 + turns, x1 + turns);
    let pad = ((x1 - x0).max(y1 - y0) / 64.0).max(2.0);
    rustgis_data::raster::Part::new((x0 - pad) / w, (y0 - pad) / h, (x1 + pad) / w, (y1 + pad) / h)
}

/// The whole turns of 360°, in columns of `r` ([`Raster::turn_cols`]: a geographic raster, or one
/// in Web Mercator), that bring the box `e` onto its own columns, as [`Raster::bilinear`] brings a
/// point: -100° to the 260° column of a grid from 0 to 360°, 190° to the -170° one of a world Web
/// Mercator grid (#4593). 0 for a box already there or nowhere on `r`, and in any other system.
/// `None` where the raster held reads on round its columns and a part of its file can't: the box
/// lies across the grid's own edge, on both its sides a turn round, or fits a turn round but has a
/// point on the grid's own columns, its edge with them (180° to 185° on a world Web Mercator one,
/// whose 180° is its last column's); or, on a geographic grid spanning a whole turn, on it or less
/// than half a cell of `r` from it, between its last column's centre and its first's
/// ([`Raster::bilinear`]).
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn turns_onto(r: &Raster, e: &Extent) -> Option<f64> {
    let Some(turn) = r.turn_cols() else { return Some(0.0) };
    let Some(px) = edge_pixels(r, e) else { return Some(0.0) };
    let (x0, x1) = px.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), p| (a.min(p.0), b.max(p.0)));
    let w = f64::from(r.width);
    let round = r.full_turn_width().is_some();
    // A box up to the edge of a grid not read on round its columns, or past it by a rounding (180°
    // on a world Web Mercator one), is on it.
    let edge = r.edge_cols();
    let (first, last) = if round { (0.5, w - 0.5) } else { (-edge, w + edge) };
    let turns = [0.0, -turn, turn, -2.0 * turn, 2.0 * turn];
    if let Some(t) = turns.iter().find(|t| x0 + **t >= first && x1 + **t <= last) {
        // A point the grid has is read there, not a turn round, so a box with one isn't turned: but
        // on a grid whose last column repeats its first ([`Raster::repeats_column`]), whose ground
        // there is the same.
        let on_it = !r.repeats_column() && x0 <= w + edge && x1 >= -edge;
        return (*t == 0.0 || !on_it).then_some(*t);
    }
    // Partly off the grid: on one side of it the rest has no ground, held or read. On one going all
    // the way round, a box on its very edge is on it too.
    let mut on = turns.into_iter().filter(|t| if round { x0 + t <= w && x1 + t >= 0.0 } else { x0 + t < w - edge && x1 + t > edge });
    match (on.next(), on.next()) {
        (None, _) => Some(0.0),
        (Some(t), None) if !round => Some(t),
        _ => None,
    }
}

/// Most inputs a mosaic takes.
const MAX_MOSAIC_INPUTS: usize = 10_000;

/// A mosaic input's name, trimmed.
fn mosaic_name(v: &Value) -> Result<&str, &'static str> {
    v.as_str().map(str::trim).filter(|n| !n.is_empty()).ok_or("each input is a raster layer's name or a file path")
}

/// The raster layer a mosaic input names, with its cells in memory. An error means the input isn't
/// one.
fn mosaic_layer(input: &impl super::InputSource, v: &Value) -> Result<Arc<Raster>, String> {
    raster_named(input, mosaic_name(v)?, "the raster mosaic refuses preview inputs")
}

/// Whether [`raster_mosaic`] reads a mosaic input from a file: it isn't a [`mosaic_layer`] and it
/// is a raster file name. The command and [`mosaic_stays_in_project`] both ask this, so the
/// permission check can't fall out of step with what the command reads.
fn mosaic_reads_file(s: &Session, v: &Value) -> bool {
    mosaic_layer(s, v).is_err() && mosaic_name(v).is_ok_and(rustgis_data::raster::is_raster_name)
}

/// Whether a mosaic stays in the project: no input is read from a file ([`mosaic_reads_file`]),
/// and nothing else names a place (no `path`, nor a name that looks like one). Any other input
/// that isn't a layer (a typo, a vector layer, a tile still downloading) fails in the command with
/// "no raster layer", touching no file, as does a call over the input limit, which is refused
/// before any lookup. So do absent, empty or non-list `inputs`: the command rejects them before
/// reading anything, with its own error. A layer named like a path (`~dem`, `a/../b`) counts as a
/// place: that errs towards asking for `files`.
pub(crate) fn mosaic_stays_in_project(s: &Session, p: &Value) -> bool {
    let inputs =
        p.get("inputs").and_then(Value::as_array).is_none_or(|a| a.len() > MAX_MOSAIC_INPUTS || !a.iter().any(|v| mosaic_reads_file(s, v)));
    inputs && !super::items::names_place(p, super::plugins::PLACE_KEYS, 0)
}

/// Which value `raster.mosaic` gives a cell where its inputs overlap: none is the first input's
/// with data, as when no `operator` is given.
fn mosaic_operator(p: &Value) -> Result<Option<Overlap>, String> {
    match p.get("operator") {
        None | Some(Value::Null) => Ok(None),
        Some(v) => match v.as_str() {
            Some("first") => Ok(None),
            Some("last") => Ok(Some(Overlap::Last)),
            Some("mean") => Ok(Some(Overlap::Mean)),
            Some("min") => Ok(Some(Overlap::Min)),
            Some("max") => Ok(Some(Overlap::Max)),
            _ => Err(format!("operator is first, last, mean, min or max, not {v}")),
        },
    }
}

/// Merges rasters on one grid (tiles of an elevation model, say) into one, keeping their
/// coordinate system and cell size; where they overlap, the first input with data wins, or
/// another `operator` settles it ([`mosaic_operator`]).
///
/// Made on another thread from the app, with progress and Cancel
/// ([`mosaic_rasters_work`]).
fn raster_mosaic(s: &mut Session, p: &Value) -> CmdResult {
    super::workflows::made_or_ran(s, p, "raster.mosaic")
}

/// A mosaic's input as the command's start reads it of the session: a layer's raster, shared, or
/// the file the work reads.
enum MosaicInput {
    Layer(Arc<Raster>),
    File(String),
}

impl MosaicInput {
    fn of(s: &Session, v: &Value) -> Result<MosaicInput, String> {
        let n = mosaic_name(v)?;
        if mosaic_reads_file(s, v) { Ok(MosaicInput::File(n.to_string())) } else { mosaic_layer(s, v).map(MosaicInput::Layer) }
    }
}

/// The inputs a mosaic has taken, each checked against the first as it is taken ([`Self::take`]),
/// then joined ([`Self::join`]).
struct Tiles {
    /// The most values the mosaic may hold.
    max: i64,
    overlap: Option<Overlap>,
    rs: Vec<Arc<Raster>>,
    /// Each input's place on the first one's grid, and the bounds of them all so far.
    places: Vec<(i64, i64)>,
    from: (i64, i64),
    to: (i64, i64),
}

impl Tiles {
    /// Takes `r` as the next input, or says why it can't join the ones before.
    fn take(&mut self, r: Arc<Raster>) -> Result<(), String> {
        // An overview would quietly coarsen the whole mosaic.
        if let Some((fw, fh)) = r.overview {
            return Err(format!(
                "{} is open as a {} × {} overview of the {fw} × {fh} raster; give its file path, or mosaic smaller tiles",
                r.name, r.width, r.height
            ));
        }
        let first = self.rs.first().unwrap_or(&r);
        if r.white_is_zero != first.white_is_zero {
            return Err(other_way_round((first, 1), (&r, self.rs.len() + 1)));
        }
        mosaic_matches(first, &r)?;
        // Once one brings an alpha band the first lacks, every other has to be opaque beside it: a
        // later one is held to it, and so are those taken before it.
        let opaque = |r: &Raster| r.color == ColorHint::Rgb { alpha: false } && r.data_type == first.data_type;
        let mut all = self.rs.iter().chain(std::iter::once(&r));
        if let Some(clear) = all.clone().find(|r| r.band_count() > first.band_count())
            && let Some(odd) = all.find(|r| r.band_count() == first.band_count() && !opaque(r))
        {
            return Err(format!(
                "{} has a transparency band and {} can't be opaque beside it, as it isn't an RGB image of {}'s pixel type ({}): mosaic it apart",
                clear.name, odd.name, first.name, first.data_type
            ));
        }
        // Decimals, a value out of the first type's range or alpha on another scale have no place
        // in it.
        let whole = |r: &Raster| raster::whole_number_type(&r.data_type);
        if self.overlap.is_some() && r.data_type != first.data_type && (whole(&r) || whole(first)) {
            return Err(format!(
                "{} is {}, {} {}: an operator other than first takes inputs of one pixel type, so make them Float32 with \
                 Band Math first (the expression b1 keeps a band's values)",
                r.name, r.data_type, first.name, first.data_type
            ));
        }
        if self.overlap == Some(Overlap::Mean)
            && (matches!(r.color, ColorHint::Palette(_)) || r.bands.iter().any(|b| !b.classes.is_empty()))
        {
            return Err(format!("{}'s values are classes, which have no mean: use the operator first, last, min or max", r.name));
        }
        // Snapped to whole cells only when it is already within a hundredth of one.
        let (c, rr) = first.transform.to_pixel(r.transform.to_world(0.0, 0.0));
        let limit = f64::from(u32::MAX);
        if !(c.is_finite() && rr.is_finite() && c.abs() < limit && rr.abs() < limit) {
            return Err(format!("{} is too far from {} to mosaic", r.name, first.name));
        }
        if (c - c.round()).abs() > 0.01 || (rr - rr.round()).abs() > 0.01 {
            return Err(format!("{}'s cells don't line up with {}'s: resample them onto one grid first", r.name, first.name));
        }
        let (pc, pr) = (c.round() as i64, rr.round() as i64);
        self.from = if self.rs.is_empty() { (pc, pr) } else { (self.from.0.min(pc), self.from.1.min(pr)) };
        self.to = (self.to.0.max(pc + i64::from(r.width)), self.to.1.max(pr + i64::from(r.height)));
        let (w, h) = (self.to.0 - self.from.0, self.to.1 - self.from.1);
        let max = self.max;
        let bands = self.rs.iter().map(|r| r.band_count()).fold(r.band_count(), usize::max);
        let samples = w.saturating_mul(h).saturating_mul(bands.max(1) as i64);
        if samples > max || w > i64::from(u32::MAX) || h > i64::from(u32::MAX) {
            let detail = format!(
                "the mosaic would be {w} × {h} cells × {bands} bands, more than the {max} values that fit in memory: clip the tiles or mosaic fewer at a time"
            );
            return Err(if samples > max {
                rustgis_data::error::ErrorCode::MemoryBudgetExceeded.message(format!(
                    "The mosaic exceeds this operation's memory limit. Clip the tiles or mosaic fewer at a time.\n\n{detail}"
                ))
            } else {
                detail
            });
        }
        self.places.push((pc, pr));
        self.rs.push(r);
        Ok(())
    }

    /// The mosaic, named `given` or after its first input; what it has to say goes to `notes`. Its
    /// inputs' rows are counted, each band's, and Cancel is looked at about every [`MOSAIC_PIECE`]
    /// cells copied (with an operator, the mosaic's pieces are, as [`rasterops::mosaic_aligned`] makes
    /// them); measuring the result ([`Raster::new`]'s statistics) doesn't look.
    fn join(self, given: String, notes: &mut Notes, losses: &mut Vec<rustgis_data::loss::Note>) -> Result<(Raster, usize), String> {
        let Tiles { rs, places, from: (c0, r0), to: (c1, r1), overlap, .. } = self;
        let first = rs.first().ok_or("a mosaic needs two or more rasters")?;
        let (w, h) = (c1 - c0, r1 - r0);
        if w <= 0 || h <= 0 {
            return Err("the mosaic would be empty".into());
        }
        let (w, h) = (w as u32, h as u32);
        let name = if given.is_empty() { format!("{}_mosaic", first.name) } else { given };
        let at: Vec<(usize, usize)> = places.iter().map(|(pc, pr)| ((pc - c0) as usize, (pr - r0) as usize)).collect();
        let size = (w as usize, h as usize);
        // Three-band colour images and ones with alpha make a mosaic with alpha.
        let with_alpha = rs.iter().find(|r| r.band_count() > first.band_count());
        let band_count = with_alpha.map_or(first.band_count(), |r| r.band_count());
        let mut bands = match overlap {
            None => first_wins(&rs, &at, size, band_count)?,
            Some(overlap) => {
                let placed: Vec<(&Raster, (usize, usize))> = rs.iter().map(|r| &**r).zip(at).collect();
                let rasterops::Aligned { bands, rounded } = rasterops::mosaic_aligned(&placed, size, band_count, overlap)?;
                if rounded > 0 {
                    let text = format!("{name}: {rounded} value(s) rounded to whole numbers, which is what {} holds", first.data_type);
                    losses.push(rustgis_data::loss::Note::loss(rustgis_data::loss::LossCode::ChangedRounded, text));
                }
                bands
            }
        };
        let Gaps { nodata, lost, added_alpha, unmarked } =
            fill_gaps(&mut bands, first, with_alpha.map_or(&first.color, |r| &r.color), size, self.max)?;
        if lost > 0 {
            let fill = nodata.unwrap_or_default() as f32;
            let whose = if first.nodata.is_some() { format!(" ({}'s)", first.name) } else { String::new() };
            let text = format!("{name}: {lost} value(s) equal {fill}, the mosaic's no-data value{whose}, and read as no-data");
            losses.push(rustgis_data::loss::Note::loss(rustgis_data::loss::LossCode::DroppedValue, text));
        }
        if unmarked > 0 {
            let note = format!(
                "{name}: {unmarked} value(s) are missing, in cells no input covers or has data for, and the inputs leave no number from 0 to 255 to mark them, so a GeoTIFF of it is Float32"
            );
            notes.push((note.into(), false));
        }
        let mut bare: Vec<&str> = Vec::new();
        for r in rs.iter().filter(|r| matches!(first.color, ColorHint::Palette(_)) && !matches!(r.color, ColorHint::Palette(_))) {
            if holds_values(r)? {
                bare.push(&r.name);
            }
        }
        if !bare.is_empty() {
            // Their values are kept, so nothing is lost, but they may not be the table's classes.
            let note = format!(
                "{name}: some inputs have no colour table, so their values are drawn in the mosaic's colours: {}",
                first_few(&bare)
            );
            notes.push((note.into(), false));
        }
        let (color, clash) = mosaic_colours(&rs)?;
        if let Some(clash) = clash {
            let text = format!("{name}: {clash}");
            losses.push(rustgis_data::loss::Note::loss(rustgis_data::loss::LossCode::DroppedColorTable, text));
        }
        let color = if added_alpha || with_alpha.is_some() { ColorHint::Rgb { alpha: true } } else { color };
        let o = first.transform.to_world(c0 as f64, r0 as f64);
        let gt = GeoTransform { origin_x: o.x, origin_y: o.y, ..first.transform };
        let mut out = Raster::new(name, w, h, bands, gt, first.crs, nodata, color, first.data_type.clone()).map_err(|e| e.to_string())?;
        // Band metadata is the first input's, whichever operator settles the overlaps.
        // A later input's differing metadata is reported below.
        out.bands.iter_mut().zip(&first.bands).for_each(|(o, i)| {
            o.copy_identity_from(i);
            o.classes.clone_from(&i.classes);
        });
        if let Some(alpha) = out.bands.get_mut(first.band_count()) {
            match with_alpha.and_then(|r| r.bands.get(first.band_count())) {
                Some(band) => alpha.copy_identity_from(band),
                None => alpha.name = "Alpha".into(),
            }
        }
        out.copyright = first.copyright.clone();
        out.white_is_zero = first.white_is_zero;
        out.sample_bits = first.sample_bits.filter(|bits| rs.iter().all(|r| r.sample_bits == Some(*bits)));
        // The first input's metadata accompanies its pixels; report other credits rather than
        // silently dropping them or attributing every input to the first one's owner.
        let credits = rs
            .iter()
            .skip(1)
            .filter(|r| r.copyright.is_some() && r.copyright != first.copyright)
            .map(|r| {
                (
                    r.name.clone(),
                    rustgis_data::loss::Note::loss(
                        rustgis_data::loss::LossCode::DroppedCopyright,
                        "its copyright differs from the first input's and is not kept in the mosaic",
                    ),
                )
            })
            .collect();
        losses.extend(super::raster::loss_lines(credits));
        let (channels, dropped_colours) = mosaic_rgb_channels(&rs, out.band_count());
        for (band, channel) in out.bands.iter_mut().zip(channels) {
            band.rgb_channel = channel;
        }
        // Cells rounded when an input was read may be among those the mosaic keeps.
        out.keep_rounded_marks(rs.iter().map(|r| &**r));
        let other: Vec<&str> =
            rs.iter()
                .skip(1)
                .filter(|r| {
                    r.bands.iter().zip(&first.bands).any(|(b, f)| {
                        b.name != f.name || b.classes != f.classes || !raster::pam::same_wavelength(b.wavelength, f.wavelength)
                    })
                })
                .map(|r| r.name.as_str())
                .collect();
        if !other.is_empty() {
            let note =
                format!("{}: band names, classes or wavelengths other than {}'s, which the mosaic keeps", other.join(", "), first.name);
            notes.push((note.into(), false));
        }
        Ok((out, dropped_colours))
    }
}

/// `rs`, each `places` cells from the corner of a grid of `w` × `h`: a cell takes the first one's
/// value with data there, or NaN where none has one. A cell an input's alpha draws see-through has
/// none in its colour and alpha bands; a three-band colour input among ones with alpha is opaque
/// ([`rasterops::opaque_beside`]). Counts the inputs' rows, as [`Tiles::join`] says.
fn first_wins(rs: &[Arc<Raster>], places: &[(usize, usize)], (w, h): (usize, usize), count: usize) -> Result<Vec<Vec<f32>>, String> {
    let mut bands = (0..count).map(|_| raster::filled(w, h, f32::NAN)).collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())?;
    let rows = rs.iter().map(|r| (r.height as usize).saturating_mul(count)).fold(0, usize::saturating_add);
    rustgis_data::progress::begin(rows);
    for (r, (dc, dr)) in rs.iter().zip(places) {
        let (rows, width) = (r.height as usize, r.width as usize);
        let piece = (MOSAIC_PIECE / width.max(1)).max(1);
        for (index, out) in bands.iter_mut().enumerate() {
            let opaque = rasterops::opaque_beside(r, index, count);
            let hidden = r
                .color
                .alpha(r.band_count())
                .filter(|(alpha, colour)| index == *alpha || colour.contains(&index))
                .and_then(|(_, colour)| r.see_through_cells(colour.start));
            for start in (0..rows).step_by(piece) {
                let end = (start + piece).min(rows);
                for row in start..end {
                    let Some(dst) = out.get_mut((dr + row) * w + dc..(dr + row) * w + dc + width) else { continue };
                    if let Some(opaque) = opaque {
                        for (col, d) in dst.iter_mut().enumerate() {
                            if d.is_nan() && rasterops::has_value(r, row * width + col) {
                                *d = opaque;
                            }
                        }
                        continue;
                    }
                    let Some(src) = r.bands.get(index).and_then(|b| b.data.get(row * width..(row + 1) * width)) else { continue };
                    for (col, (d, v)) in dst.iter_mut().zip(src).enumerate() {
                        // Earlier inputs keep their cells; later ones only fill the gaps.
                        if d.is_nan() && r.is_valid(*v) && !hidden.as_ref().is_some_and(|hidden| hidden(row * width + col)) {
                            *d = *v;
                        }
                    }
                }
                rustgis_data::progress::step(end - start).map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(bands)
}

/// How a mosaic marks its cells without a value ([`fill_gaps`]).
#[derive(Default)]
struct Gaps {
    nodata: Option<f64>,
    /// How many values equal the no-data value, so read as none.
    lost: usize,
    /// An alpha band was added after the inputs' own.
    added_alpha: bool,
    /// How many values are missing from a mosaic of bytes that leaves no byte to mark them with.
    unmarked: usize,
}

/// Fills the cells of `bands` without a value (NaN) with what says so: the no-data value of `first`,
/// the mosaic's first input, or -3.4e38 when it has none. That would make an 8-bit mosaic Float32,
/// so one that holds bytes only has none when it has no gap, and else marks its gaps with:
/// - 0 in every band where the alpha says it, an RGB image without one gaining it, as a clip does
///   ([`clip_window`]), unless that is more than `max` values;
/// - else the greatest byte no cell holds, when there is one.
///
/// `color` is how the mosaic is coloured before that: as `first`, or with the alpha of a later input.
fn fill_gaps(bands: &mut Vec<Vec<f32>>, first: &Raster, color: &ColorHint, (w, h): (usize, usize), max: i64) -> Result<Gaps, String> {
    if let Some(nodata) = first.nodata {
        return Ok(Gaps { nodata: Some(nodata), lost: rasterops::fill_missing(bands, nodata as f32)?, ..Gaps::default() });
    }
    let mut used = [false; 256];
    // A later input of another type, or a resampled one, may bring decimals under an 8-bit type.
    let mut bytes = first.data_type == "UInt8";
    let mut gaps = 0;
    rustgis_data::progress::begin(bands.iter().map(|b| rasterops::pieces(b.len())).sum());
    for band in bands.iter() {
        if !bytes {
            break;
        }
        // Which bytes a piece holds and how many gaps, or none when it holds something else.
        let found = rasterops::map_pieces(band.len(), |piece| {
            let (mut used, mut gaps) = ([false; 256], 0usize);
            for v in band.get(piece).unwrap_or_default() {
                let byte = *v as u8;
                if v.is_nan() {
                    gaps += 1;
                } else if f32::from(byte) != *v {
                    return None;
                } else if let Some(used) = used.get_mut(usize::from(byte)) {
                    *used = true;
                }
            }
            Some((used, gaps))
        })?;
        for piece in found {
            let Some((held, missing)) = piece else {
                bytes = false;
                break;
            };
            used.iter_mut().zip(held).for_each(|(used, held)| *used |= held);
            gaps += missing;
        }
    }
    if bytes && gaps == 0 {
        return Ok(Gaps::default());
    }
    if bytes && let Some(added_alpha) = hide_gaps(bands, first, color, (w, h), max)? {
        rasterops::fill_missing(bands, 0.0)?;
        return Ok(Gaps { added_alpha, ..Gaps::default() });
    }
    let free = if bytes { (0..=255u8).rev().find(|v| used.get(usize::from(*v)) == Some(&false)) } else { None };
    let nodata = free.map_or(NODATA, f32::from);
    let lost = rasterops::fill_missing(bands, nodata)?;
    Ok(Gaps { nodata: Some(f64::from(nodata)), lost, unmarked: if bytes && free.is_none() { gaps } else { 0 }, ..Gaps::default() })
}

/// Lets alpha say where the 8-bit `bands` of a mosaic have no value (NaN), if it can, and says how:
/// - `None`: it can't. Some such cell has a value in the alpha band, or is in a band beside the
///   colours; or the image is grey, whose GeoTIFF is written without its alpha, so its gaps would be
///   zeros there.
/// - `Some(false)`: the mosaic's own alpha band does.
/// - `Some(true)`: an alpha band was added for it after an RGB image's three.
fn hide_gaps(
    bands: &mut Vec<Vec<f32>>,
    first: &Raster,
    color: &ColorHint,
    (w, h): (usize, usize),
    max: i64,
) -> Result<Option<bool>, String> {
    let check = || rustgis_data::progress::check().map_err(|e| e.to_string());
    if !matches!(color, ColorHint::Rgb { .. }) {
        return Ok(None);
    }
    let alpha = color.alpha(bands.len());
    let gains =
        alpha.is_none() && bands.len() == 3 && i64::try_from(w.saturating_mul(h).saturating_mul(4)).is_ok_and(|values| values <= max);
    if alpha.is_none() && !gains {
        return Ok(None);
    }
    // Without an alpha band, the first band stands for the one to add.
    let key_band = alpha.as_ref().map_or(0, |(band, _)| *band);
    let Some(key) = bands.get(key_band) else { return Ok(None) };
    rustgis_data::progress::begin(bands.iter().map(|b| rasterops::pieces(b.len())).sum());
    for (index, band) in bands.iter().enumerate() {
        let beside = alpha.as_ref().is_some_and(|(band, colour)| index != *band && !colour.contains(&index));
        let hidden = |(v, key): (&f32, &f32)| {
            // An added alpha has to leave a cell with a value in some band as it is, too.
            if gains { v.is_nan() == key.is_nan() } else { !v.is_nan() || (key.is_nan() && !beside) }
        };
        let agree = rasterops::map_pieces(band.len().min(key.len()), |piece| {
            band.get(piece.clone()).unwrap_or_default().iter().zip(key.get(piece).unwrap_or_default()).all(hidden)
        })?;
        if agree.contains(&false) {
            return Ok(None);
        }
    }
    if gains {
        let opaque = raster::alpha_max(&first.data_type);
        let mut band = raster::grid(w, h).map_err(|e| e.to_string())?;
        for piece in key.chunks(MOSAIC_PIECE) {
            check()?;
            band.extend(piece.iter().map(|v| if v.is_nan() { 0.0 } else { opaque }));
        }
        bands.push(band);
    }
    Ok(Some(gains))
}

/// `names` in a notice: the first few, as there may be thousands of inputs.
fn first_few(names: &[&str]) -> String {
    const SHOWN: usize = 5;
    let shown = names.iter().take(SHOWN).copied().collect::<Vec<_>>().join(", ");
    if names.len() > SHOWN { format!("{shown} and {} more", names.len() - SHOWN) } else { shown }
}

/// Whether the first band of `r`, whose values a colour table gives colours, has any: an input of
/// no-data only loses no colour, nor is one drawn wrong.
fn holds_values(r: &Raster) -> Result<bool, String> {
    for piece in r.bands.first().map_or(&[][..], |b| &b.data).chunks(MOSAIC_PIECE) {
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        if piece.iter().any(|v| r.is_valid(*v)) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// How a mosaic of `rs` is coloured: as its first input, whose colour table also takes the colours
/// of the values that only later inputs hold. Also what to say of the tables it can't keep: a value
/// two inputs hold in different colours has the earlier one's, and an input's table goes when the
/// first has none.
fn mosaic_colours(rs: &[Arc<Raster>]) -> Result<(ColorHint, Option<String>), String> {
    let Some(first) = rs.first() else { return Ok((ColorHint::default(), None)) };
    let table = |r: &Raster| if let ColorHint::Palette(table) = &r.color { Some(table.clone()) } else { None };
    let Some(mut colours) = table(first) else {
        let mut with: Vec<&str> = Vec::new();
        for r in rs.iter().filter(|r| matches!(r.color, ColorHint::Palette(_))) {
            if holds_values(r)? {
                with.push(&r.name);
            }
        }
        let lost =
            (!with.is_empty()).then(|| format!("the colour table(s) of {} are not kept, as {} has none", first_few(&with), first.name));
        return Ok((first.color.clone(), lost));
    };
    let differ = rs.iter().any(|r| matches!(&r.color, ColorHint::Palette(table) if *table != colours));
    if !differ {
        return Ok((first.color.clone(), None));
    }
    // The values an input has already given a colour.
    let mut given = vec![false; colours.len()];
    let (mut clashing, mut clashes) = (Vec::new(), vec![false; colours.len()]);
    for r in rs {
        let (ColorHint::Palette(own), Some(band)) = (&r.color, r.bands.first()) else { continue };
        let mut held = vec![false; own.len()];
        for piece in band.data.chunks(MOSAIC_PIECE) {
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
            // The entry the map draws a value in: a decimal's is its whole part's, a negative one has none.
            for v in piece.iter().filter(|v| r.is_valid(**v) && **v > -1.0) {
                if let Some(held) = held.get_mut(*v as usize) {
                    *held = true;
                }
            }
        }
        if let Some(more) = own.get(colours.len()..).filter(|more| !more.is_empty()) {
            colours.extend_from_slice(more);
            given.resize(own.len(), false);
            clashes.resize(own.len(), false);
        }
        let mut clash = false;
        for ((((own, held), colour), given), clashes) in own.iter().zip(held).zip(&mut colours).zip(&mut given).zip(&mut clashes) {
            if !held {
                continue;
            }
            if !*given {
                (*colour, *given) = (*own, true);
            } else if *colour != *own {
                (clash, *clashes) = (true, true);
            }
        }
        if clash {
            clashing.push(r.name.as_str());
        }
    }
    let count = clashes.iter().filter(|c| **c).count();
    let lost = (count > 0).then(|| {
        format!(
            "{count} class value(s) have different colours in different inputs, and the mosaic keeps the earlier input's; other colours are in: {}",
            first_few(&clashing)
        )
    });
    Ok((ColorHint::Palette(colours), lost))
}

/// About how many cells a mosaic copies between two looks at Cancel: whole rows, one at least.
const MOSAIC_PIECE: usize = 1 << 20;

/// What `raster.mosaic` reads of the session (each input's layer, or that it is a file, the name and
/// the path), and the work that reads the files, joins the inputs, writes the GeoTIFF to `path` when
/// given and makes the layer; its notices are said once the layer is added, or with its error when
/// it fails after the inputs are read.
///
/// Each input is checked as it is taken, in their order, so a mismatched or oversized set fails
/// before the rest are read: the layers ahead of the first file as the command starts, the rest on
/// the work's thread. Cancel is looked at between inputs and as they are copied ([`Tiles::join`]),
/// and where a file format's reader and the GeoTIFF writer look: some formats are read without a
/// look.
pub(crate) fn mosaic_rasters_work(s: &Session, p: &Value) -> Result<super::workflows::Work, String> {
    super::exports::no_layer_file(s, p)?;
    let inputs = p.get("inputs").and_then(Value::as_array).ok_or("inputs is a list of raster layers or file paths")?;
    if inputs.len() < 2 {
        return Err("a mosaic needs two or more rasters".into());
    }
    if inputs.len() > MAX_MOSAIC_INPUTS {
        return Err(format!("a mosaic takes at most {MAX_MOSAIC_INPUTS} inputs"));
    }
    // The name given, checked before any input is read; empty when none is (the first input's then).
    let given = name(p, String::new())?;
    let path = ps(p, "path").map(str::trim).filter(|p| !p.is_empty()).map(str::to_string);
    super::exports::not_own_source(s, path.as_deref())?;
    super::exports::no_old_sidecar(path.as_deref())?;
    let overlap = mosaic_operator(p)?;
    let mut tiles = Tiles { max: raster::max_samples() as i64, overlap, rs: Vec::new(), places: Vec::new(), from: (0, 0), to: (0, 0) };
    // What the work takes, from the first file on, up to an input that is neither a file nor a
    // layer: its error comes when the work gets there, as the inputs before it may have their own.
    let mut rest: Vec<Result<MosaicInput, String>> = Vec::new();
    for v in inputs {
        match MosaicInput::of(s, v) {
            Ok(MosaicInput::Layer(r)) if rest.is_empty() => tiles.take(r)?,
            Err(e) if rest.is_empty() => return Err(e),
            input => {
                let last = input.is_err();
                rest.push(input);
                if last {
                    break;
                }
            }
        }
    }
    Ok(Box::new(move || {
        // What reading a file left out is said once they are all read.
        let mut lost: Vec<(String, rustgis_data::loss::Note)> = Vec::new();
        for input in rest {
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
            let r = match input? {
                MosaicInput::Layer(r) => r,
                MosaicInput::File(n) => {
                    // A grid's folder named like a raster file isn't read: its companion files aren't among the inputs the
                    // policy checks (a mosaic binds only layers), so the reader is asked for no grid route.
                    let r = raster::read_file_path(std::path::Path::new(&n)).map_err(|e| e.with_context(&n))?;
                    lost.extend(r.lost.iter().map(|l| (n.clone(), l.clone())));
                    Arc::new(r)
                }
            };
            tiles.take(r)?;
        }
        // What reading the inputs lost keeps its code: said as a loss; the rest with the mosaic's
        // other notes.
        let (mut coded, plain): (Vec<_>, Vec<_>) = super::raster::loss_lines(lost).into_iter().partition(|n| n.loss.is_some());
        let mut notes: Notes = plain.into_iter().map(|n| (n, false)).collect();
        let mut coded_said: Vec<String> = coded.iter().map(|n| n.text.clone()).collect();
        let made = (|| -> Result<super::workflows::Made, String> {
            // The inputs are let go of once joined, before the file is written.
            let (out, dropped_colours) = tiles.join(given, &mut notes, &mut coded)?;
            let colour_loss = (dropped_colours > 0).then(|| named_mosaic_colour_loss(&out.name, mosaic_colour_loss(dropped_colours)));
            coded_said =
                coded.iter().map(|n| n.text.clone()).chain(colour_loss.iter().map(crate::notice_text::NoticeText::english)).collect();
            let name = out.name.clone();
            // Written beside it, the file is put in its place as the layer is added: a run cancelled
            // before then leaves the file there as it was.
            let stage = |r: &Raster, bytes: Option<&[u8]>| {
                path.as_deref().map(|p| super::raster::write_plain_staged(r, 0, false, p, super::raster::RESULT_BAND, bytes)).transpose()
            };
            // The file is the one the layer keeps when it holds every band: encoded once then.
            let (layer, wrote) = if path.is_some() && raster::geotiff::written_bands(&out, 0).len() == out.band_count() {
                let layer = layer_of(out)?;
                let mosaic =
                    layer.preview_ok("writing the mosaic, made from whole rasters").cloned().ok_or("the mosaic holds no pixels")?;
                let wrote = stage(&mosaic, layer.written_file().map(|b| b.as_slice()))?;
                (layer, wrote)
            } else {
                let wrote = stage(&out, None)?;
                (layer_of(out)?, wrote)
            };
            let (written, staged) = wrote.map(|(wrote, file)| (wrote.notes, file)).unzip();
            let written = written.unwrap_or_default();
            // Said with the error should its file not go in place; what the file holds then isn't.
            let said: Vec<String> = coded_said.iter().cloned().chain(notes.iter().map(|(n, _)| n.text.clone())).collect();
            let notes = std::mem::take(&mut notes);
            let then: super::workflows::Then = Box::new(move |s: &mut Session, _: &mut Value| {
                for note in coded {
                    s.say(note);
                }
                if let Some(message) = colour_loss {
                    s.notify_loss(rustgis_data::loss::LossCode::DroppedValue, message);
                }
                say(s, notes);
                for note in written {
                    s.say_written(note);
                }
            });
            let made = super::workflows::made_layer(name, layer, path.map(|path| json!({"path": path})), Some(then));
            Ok(match staged {
                Some(file) => made.committing(file, said),
                None => made,
            })
        })();
        made.map_err(|e| {
            let mut all: Notes = coded_said.iter().map(|n| (n.as_str().into(), false)).collect();
            all.extend(notes);
            with_notes(e, &all)
        })
    }))
}

/// Why inputs `a` and `b` (their places among the inputs, from 1) don't join a mosaic: one's values
/// say 0 is white, the other's that it is black.
fn other_way_round((a, at): (&Raster, usize), (b, bt): (&Raster, usize)) -> String {
    let ((white, w), (black, k)) = if a.white_is_zero { ((a, at), (b, bt)) } else { ((b, bt), (a, at)) };
    format!(
        "{}'s values (input {w}) take 0 as white and {}'s (input {k}) as black, so one mosaic can't hold both: invert input {w} \
         first, subtracting its values from the top of their scale in Raster Calculator (255 for 8-bit values)",
        white.name, black.name
    )
}

/// Whether one of `first` and `r` is a three-band colour image and the other one with alpha too, as
/// a mosaic with gaps and a clip are of three-band ones: the first is then opaque
/// ([`rasterops::opaque_beside`]).
fn opaque_joins_alpha(first: &Raster, r: &Raster) -> bool {
    let opaque = |r: &Raster| r.band_count() == 3 && r.color == ColorHint::Rgb { alpha: false };
    let clear = |r: &Raster| r.band_count() == 4 && r.color == ColorHint::Rgb { alpha: true };
    (opaque(first) && clear(r) || clear(first) && opaque(r)) && r.data_type == first.data_type
}

/// Whether `r` can join a mosaic on `first`'s grid: one coordinate system, cell size and band count
/// (but see [`opaque_joins_alpha`]).
fn mosaic_matches(first: &Raster, r: &Raster) -> Result<(), String> {
    first.require_coordinates_coded()?;
    r.require_coordinates_coded()?;
    let (pw, ph) = (first.transform.pixel_width, first.transform.pixel_height);
    let same = |a: f64, b: f64| (a - b).abs() <= 1e-6 * a.abs().max(b.abs());
    if r.crs != first.crs {
        return Err(format!(
            "{} is in {}, {} in {}: reproject them to one coordinate system first",
            r.name,
            r.crs.label(),
            first.name,
            first.crs.label()
        ));
    }
    if !same(r.transform.pixel_width, pw) || !same(r.transform.pixel_height, ph) {
        return Err(format!(
            "{} has {} × {} cells, {} {} × {}: resample them to one cell size first",
            r.name,
            r.transform.pixel_width,
            r.transform.pixel_height.abs(),
            first.name,
            pw,
            ph.abs()
        ));
    }
    if opaque_joins_alpha(first, r) {
        // The mosaic's no-data value would take every opaque cell as none.
        let opaque = raster::alpha_max(&first.data_type);
        if first.nodata.is_some_and(|nodata| nodata as f32 == opaque) {
            return Err(format!(
                "{}'s no-data value is {opaque}, which is also what opaque is, so it can't join a mosaic where only one of it and {} has a \
                 transparency band: give another input first, or mosaic it apart",
                first.name, r.name
            ));
        }
        return Ok(());
    }
    if r.band_count() != first.band_count() {
        return Err(format!("{} has {} bands, {} {}", r.name, r.band_count(), first.name, first.band_count()));
    }
    // The mosaic takes the first input's colour, so a band that is alpha in one input and data in
    // another (RGBA and RGB with near-infrared) would take one role for both.
    let alpha = |r: &Raster| matches!(r.color, ColorHint::Rgb { alpha: true } | ColorHint::GrayAlpha);
    if alpha(r) != alpha(first) {
        let (with, without) = if alpha(r) { (r, first) } else { (first, r) };
        return Err(format!("{} has a transparency band and {} doesn't: use rasters with matching band roles", with.name, without.name));
    }
    Ok(())
}

/// Opens a tiled clip source or uses the held overview for a TIFF without tiled reads.
#[cfg(not(target_arch = "wasm32"))]
fn clip_source(
    input: super::workflows::Input,
    tiled: Option<clip_blocks::Clip>,
) -> Result<(super::workflows::Input, Option<clip_blocks::Source>), String> {
    let Some(tiled) = tiled else {
        return Ok((if input.holds_local_tiff_overview() { input.use_held_overview()? } else { input }, None));
    };
    match tiled.open()? {
        Some(source) => Ok((input, Some(source))),
        None => Ok((input.use_held_overview()?, None)),
    }
}

fn no_clip_cells(raster: &Raster, polygon: &str, failed: usize) -> String {
    format!("no cell of {} falls inside {polygon} ({failed} polygon part(s) failed raster projection)", raster.name)
}

fn clip_notes(
    pl: &str,
    skipped: usize,
    failed_parts: usize,
    query_notice: Option<crate::notice_text::NoticeText>,
) -> (Option<Value>, Option<super::workflows::Then>) {
    let mut notes = Vec::new();
    if skipped > 0 {
        notes.push(rustgis_data::loss::Note::loss(
            rustgis_data::loss::LossCode::DroppedFeature,
            format!("{pl}: skipped {skipped} feature(s) with invalid polygon geometry"),
        ));
    }
    if failed_parts > 0 {
        notes.push(rustgis_data::loss::Note::loss(
            rustgis_data::loss::LossCode::DroppedGeometry,
            format!(
                "{pl}: skipped {} polygon part(s) that could not be projected onto the raster grid; valid parts were retained",
                failed_parts
            ),
        ));
    }
    let messages: Vec<String> =
        query_notice.iter().map(crate::notice_text::NoticeText::english).chain(notes.iter().map(|n| n.text.clone())).collect();
    let extra = (!messages.is_empty()).then(|| json!({"messages": messages}));
    let then: Option<super::workflows::Then> = extra.is_some().then(|| {
        Box::new(move |s: &mut Session, _: &mut Value| {
            if let Some(notice) = query_notice {
                s.notify_loss(rustgis_data::loss::LossCode::AssumedNoQuery, notice);
            }
            for note in notes {
                s.say(note);
            }
        }) as super::workflows::Then
    });
    (extra, then)
}

/// The cells of `r` in a column and row window, as a new raster on the same grid. With a mask
/// (row-major over the window), the cells it leaves out have no value, as Project Raster leaves
/// the cells outside its source (`rustgis_analysis::warp`): in a raster with alpha they are
/// see-through, 0 in every band, and a three-band colour raster with neither alpha nor no-data gains an alpha
/// band for them (opaque at `alpha_max` of its pixel type, as the renderer reads it), so an 8-bit image
/// stays 8-bit (#1731). Otherwise they are its no-data, or -3.4e38 when it has none. Its corner is
/// `corner` when given (found on the whole grid a part of a file was read from, as a clip of all of
/// it places it), else the window's on `r`.
fn clip_window(
    r: &Raster,
    cols: std::ops::Range<u32>,
    rows: std::ops::Range<u32>,
    mask: Option<&[bool]>,
    corner: Option<Coord>,
    name: String,
) -> Result<Raster, String> {
    let (bands, color, nodata) = clip_pixels(r, cols.clone(), rows.clone(), mask)?;
    let (w, h) = (cols.len() as u32, rows.len() as u32);
    let o = corner.unwrap_or_else(|| r.transform.to_world(f64::from(cols.start), f64::from(rows.start)));
    let gt = GeoTransform { origin_x: o.x, origin_y: o.y, ..r.transform };
    let mut out = Raster::new(name, w, h, bands, gt, r.crs, nodata, color, r.data_type.clone()).map_err(|e| e.to_string())?;
    for (i, band) in out.bands.iter_mut().enumerate() {
        if let Some(source) = r.bands.get(i) {
            band.copy_identity_from(source);
        } else {
            band.name = "Alpha".into();
        }
    }
    out.white_is_zero = r.white_is_zero;
    out.sample_bits = r.sample_bits;
    // Some of the values rounded when the file was read may be in the window: how many isn't known.
    out.keep_rounded_mark(r);
    // What reading the input left out was said, with its code, when the input was read: a clip,
    // like a resample or a pixel edit, doesn't say it again.
    Ok(out)
}

/// The pixel bands and their colour and NoData interpretation, shared by a whole clip and
/// by the transient blocks sent straight to the TIFF writer.
fn clip_pixels(
    r: &Raster,
    cols: std::ops::Range<u32>,
    rows: std::ops::Range<u32>,
    mask: Option<&[bool]>,
) -> Result<(Vec<Vec<f32>>, ColorHint, Option<f64>), String> {
    r.require_coordinates_coded()?;
    let (w, h) = (cols.end.saturating_sub(cols.start), rows.end.saturating_sub(rows.start));
    let n = r.bands.len();
    let has_alpha = matches!(r.color, ColorHint::Rgb { alpha: true } if n >= 4) || matches!(r.color, ColorHint::GrayAlpha if n >= 2);
    let add_alpha = mask.is_some() && !has_alpha && matches!(r.color, ColorHint::Rgb { .. }) && n == 3 && r.nodata.is_none();
    let clear = mask.is_some() && (has_alpha || add_alpha);
    let nodata = if mask.is_some() && !clear { r.nodata.or(Some(NODATA as f64)) } else { r.nodata };
    let fill = if clear { 0.0 } else { nodata.map(|v| v as f32).unwrap_or(NODATA) };
    // Each band's cells counted and cancellable, as in a run on another thread.
    let (wu, width) = (w as usize, r.width as usize);
    let kept = |i: usize| mask.is_none_or(|m| m.get(i).copied().unwrap_or(false));
    let at = |i: usize| (rows.start as usize + i / wu.max(1)) * width + cols.start as usize + i % wu.max(1);
    let mut bands = r
        .bands
        .iter()
        .map(|b| {
            rasterops::per_index(
                wu * h as usize,
                wu,
                1,
                || (),
                |_, i| if kept(i) { b.data.get(at(i)).copied().unwrap_or(fill) } else { fill },
            )
        })
        .collect::<Result<Vec<_>, _>>()?;
    if add_alpha {
        // Opaque where the cell is kept and has a value in some band, as Project Raster's alpha.
        let valued = |i: usize| r.bands.iter().any(|b| b.data.get(at(i)).is_some_and(|v| !v.is_nan()));
        let opaque = rustgis_data::raster::alpha_max(&r.data_type);
        bands.push(rasterops::per_index(wu * h as usize, wu, n, || (), |_, i| if kept(i) && valued(i) { opaque } else { 0.0 })?);
    }
    let color = if add_alpha { ColorHint::Rgb { alpha: true } } else { r.color.clone() };
    Ok((bands, color, nodata))
}

/// A point given as [lon, lat]; anything else is an error (a dropped point would give a wrong
/// answer that looks right).
fn point(v: &Value) -> Result<Coord, String> {
    match (v.get(0).and_then(Value::as_f64), v.get(1).and_then(Value::as_f64)) {
        (Some(x), Some(y)) if x.is_finite() && y.is_finite() => Ok(Coord::new(x, y)),
        _ => Err(format!("each point is [lon, lat], not {v}")),
    }
}

/// The pixel positions of places along a longitude/latitude box's edges (17 on each, corners
/// included: in a curved grid such as Robinson's the widest point of an edge can lie between its
/// corners), or `None` when the raster's system refuses one (a place it can't bring back, #1925).
/// A window made from the places left would leave out part of the box, so a box reaching that far
/// is first cut to the raster's own bounds, where its system takes places.
fn edge_pixels(r: &Raster, e: &Extent) -> Option<Vec<(f64, f64)>> {
    edge_pixels_on(r, &r.transform, r.extent(), e)
}

/// [`edge_pixels`] on a grid of `r`'s system: its transform `gt`, its ground `bounds`.
fn edge_pixels_on(r: &Raster, gt: &GeoTransform, bounds: Extent, e: &Extent) -> Option<Vec<(f64, f64)>> {
    const N: u32 = 16;
    let at = |e: &Extent| -> Option<Vec<(f64, f64)>> {
        (0..=N)
            .flat_map(|i| {
                let t = f64::from(i) / f64::from(N);
                let (x, y) = (e.min_x + t * (e.max_x - e.min_x), e.min_y + t * (e.max_y - e.min_y));
                [Coord::new(x, e.min_y), Coord::new(x, e.max_y), Coord::new(e.min_x, y), Coord::new(e.max_x, y)]
            })
            // Robinson's widest parallel is the equator, even when the uniform samples miss it.
            .chain([Coord::new(e.min_x, 0.0_f64.max(e.min_y).min(e.max_y)), Coord::new(e.max_x, 0.0_f64.max(e.min_y).min(e.max_y))])
            .map(|c| r.transformer().from_lonlat(c).map(|w| gt.to_pixel(w)))
            .collect()
    };
    at(e).or_else(|| {
        let b = bounds;
        let (w, s, east, n) = (e.min_x.max(b.min_x), e.min_y.max(b.min_y), e.max_x.min(b.max_x), e.max_y.min(b.max_y));
        (w <= east && s <= n).then(|| at(&Extent::new(w, s, east, n))).flatten()
    })
}

/// Where the strips of rows a training read takes begin, and how many rows each holds, for a
/// window whose first row is `start` in a file whose tiles have `tile` rows (`None`: a block's):
/// from the start of the row of tiles the window begins in, whole rows of tiles at a time (as many
/// as make a block's rows, for tiles or strips shorter than that), so each is decoded once, where
/// `fits` says the computer can give a strip that tall (the part read and its
/// tiles as decoded, about twice the strip); half as many, and again, where it can't. A strip of
/// fewer rows than a tile decodes its row of tiles once for each strip in it: a window as wide as
/// the mosaic of #2761 (83517 columns, 3 bands) needs 513 MB at once for strips of 512 rows. The
/// rows above the window are in no polygon's window.
#[cfg(not(target_arch = "wasm32"))]
fn training_strips(start: u32, tile: Option<u32>, fits: impl Fn(u32) -> bool) -> (u32, u32) {
    let tile = tile.filter(|t| *t > 0).unwrap_or(super::in_blocks::BLOCK.1);
    // Rows of tiles at least a block's rows, so a file in strips of a row or a few isn't read a
    // strip at a time.
    let mut strip = tile.saturating_mul((super::in_blocks::BLOCK.1 / tile).max(1));
    while strip > 1 && !fits(strip) {
        strip /= 2;
    }
    (start / tile * tile, strip)
}

/// The training polygons of `ds`, each with its class (field `fi`'s value), in the layer's
/// order: a polygon of several parts is a polygon each. Cancel is looked at as they are gathered.
fn training_polygons(ds: &rustgis_data::Dataset, fi: usize) -> Result<Vec<(String, Vec<Vec<Coord>>)>, String> {
    let mut polygons = Vec::new();
    for (row, ft) in ds.features.rows().enumerate() {
        if row % 4096 == 0 {
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
        }
        let Some(g) = ft.geometry() else { continue };
        let Geometry::Polygon(polys) = &*g else { continue };
        let key = ds.value(row, fi).to_string();
        polygons.extend(polys.iter().map(|rings| (key.clone(), rings.clone())));
    }
    Ok(polygons)
}

/// What [`pixel_window`] says of a polygon whose box misses the raster.
const OUTSIDE_THE_RASTER: &str = "the polygon is outside the raster";

/// The columns and rows of a raster under a longitude/latitude box; an error when it misses, or
/// when the raster's coordinate system can't place the box's edge on it ([`edge_pixels`]).
fn pixel_window(r: &Raster, e: &Extent) -> Result<(std::ops::Range<u32>, std::ops::Range<u32>), String> {
    let pixels = edge_pixels(r, e).ok_or_else(|| {
        let b = r.extent();
        let misses = e.max_x < b.min_x || e.min_x > b.max_x || e.max_y < b.min_y || e.min_y > b.max_y;
        if misses {
            OUTSIDE_THE_RASTER.to_string()
        } else {
            format!("{}'s coordinate system can't place the polygon's edge on the raster", r.name)
        }
    })?;
    let (mut c0, mut r0, mut c1, mut r1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for (c, rr) in pixels {
        (c0, r0, c1, r1) = (c0.min(c), r0.min(rr), c1.max(c), r1.max(rr));
    }
    if c0 > c1 || c1 < 0.0 || r1 < 0.0 || c0 > f64::from(r.width) || r0 > f64::from(r.height) {
        return Err(OUTSIDE_THE_RASTER.into());
    }
    // A far edge past u32's range saturates there; the step past it mustn't overflow.
    let cols = (c0.floor().max(0.0) as u32).min(r.width)..(c1.ceil().max(0.0) as u32).saturating_add(1).min(r.width);
    let rows = (r0.floor().max(0.0) as u32).min(r.height)..(r1.ceil().max(0.0) as u32).saturating_add(1).min(r.height);
    Ok((cols, rows))
}

fn edit_pixels(s: &mut Session, p: &Value) -> CmdResult {
    let layer = raster_name(s.map(), p)?.to_string();
    let r = raster(s, p, "pixel editing refuses an overview")?;
    r.require_coordinates_coded()?;
    // A layer read in place holds an overview of its file: an edit made on it would replace the
    // layer with that overview, smaller and no longer said to be one (#4928).
    if let Some((fw, fh)) = r.overview {
        return Err(format!(
            "{layer}: read in place, it holds a {} × {} overview of its {fw} × {fh} raster, and editing it would replace the layer with that overview: clip it to the area first (raster.process with operation clip) so it can be held whole",
            r.width, r.height
        ));
    }
    /// Most points the polygon has: each pixel under its box is tested against every one.
    const MOST: usize = 10_000;
    let polygon = p.get("polygon").and_then(Value::as_array).ok_or("polygon is required")?;
    if polygon.len() > MOST {
        return Err(format!(
            "the polygon has {} points and pixel editing takes at most {MOST}: simplify it, or edit it in parts",
            polygon.len()
        ));
    }
    let ring: Vec<Coord> = polygon.iter().map(point).collect::<Result<_, _>>()?;
    if ring.len() < 3 {
        return Err("the polygon needs at least three points".into());
    }
    let mut e = Extent::EMPTY;
    ring.iter().for_each(|c| e.expand(*c));
    let rings = vec![ring];
    let value = match f(p, "value") {
        Some(v) => v as f32,
        None => r.nodata.map(|v| v as f32).unwrap_or(NODATA),
    };
    let only = match p.get("band") {
        None => None,
        Some(_) => Some(
            uint(p, "band")
                .filter(|b| *b >= 1 && *b <= r.band_count() as u64)
                .ok_or_else(|| format!("{} has bands 1 to {}", r.name, r.band_count()))? as usize
                - 1,
        ),
    };
    let mut bands = copied(&r)?;
    let mut n = 0usize;
    // Only the pixels under the polygon's box are visited.
    let (cols, rows) = pixel_window(&r, &e)?;
    let tr = r.transformer();
    for row in rows {
        for col in cols.clone() {
            let w = r.transform.to_world(col as f64 + 0.5, row as f64 + 0.5);
            let Some(ll) = tr.to_lonlat(w) else { continue };
            if !e.contains(ll) || !rustgis_data::geometry::polygon_contains(&rings, ll) {
                continue;
            }
            for (bi, b) in bands.iter_mut().enumerate() {
                if only.is_none_or(|o| o == bi)
                    && let Some(v) = b.get_mut((row * r.width + col) as usize)
                {
                    *v = value;
                }
            }
            n += 1;
        }
    }
    if n == 0 {
        return Err("no pixel centres fall in the polygon".into());
    }
    let nodata = if f(p, "value").is_none() && r.nodata.is_none() { Some(NODATA as f64) } else { r.nodata };
    let mut out = Raster::new(r.name.clone(), r.width, r.height, bands, r.transform, r.crs, nodata, r.color.clone(), r.data_type.clone())
        .map_err(|e| e.to_string())?
        .with_file_grid_of(&r);
    out.bands.iter_mut().zip(&r.bands).for_each(|(o, i)| {
        o.copy_identity_from(i);
    });
    out.white_is_zero = r.white_is_zero;
    out.sample_bits = r.sample_bits;
    // The edit may have overwritten some of the values rounded when the file was read.
    out.keep_rounded_mark(&r);
    replace(s, &layer, out)?;
    Ok(json!({"pixels": n}))
}

/// The ground distance on the WGS 84 ellipsoid from the start of a path to the point `along`
/// metres along it as the sphere measures it (as `rasterops::profile` spaces its samples), given
/// each leg's length on the sphere and on the ellipsoid: the legs before it at their ellipsoid
/// length, and the same share of the leg it falls in.
fn ellipsoid_along(legs: &[(f64, f64)], along: f64) -> f64 {
    let (mut sphere, mut ground) = (0.0, 0.0);
    for &(on_sphere, on_ellipsoid) in legs {
        if along <= sphere + on_sphere {
            let share = if on_sphere > 0.0 { ((along - sphere) / on_sphere).clamp(0.0, 1.0) } else { 0.0 };
            return ground + on_ellipsoid * share;
        }
        sphere += on_sphere;
        ground += on_ellipsoid;
    }
    ground
}

/// The most points `raster.measure` takes.
const MAX_MEASURE_POINTS: usize = 10_000;

/// The points `raster.measure` measures.
fn measure_points(p: &Value) -> Result<Vec<Coord>, String> {
    let given = p.get("points").and_then(Value::as_array).ok_or("points is required")?;
    // Refused over the limit: a measurement of the first points would read as the whole
    // geometry's (#1896).
    if given.len() > MAX_MEASURE_POINTS {
        return Err(format!("points has {} entries: a measurement takes at most {MAX_MEASURE_POINTS}", given.len()));
    }
    given.iter().map(point).collect()
}

/// The volume `raster.measure` gives, and how many cells in its polygon have no elevation.
#[derive(Clone, Copy)]
struct Volume {
    above: f64,
    below: f64,
    base: f64,
    cells: usize,
    none: usize,
}

/// A volume worked out before its command, and what it was worked out from ([`measure_ahead`]).
struct VolumeAhead {
    asked: Value,
    held: Arc<Raster>,
    body: rustgis_geom::Body,
    /// The read of the layer's file, with what it says, for a layer read in place from one.
    ground: Option<super::workflows::Ground>,
    volume: Result<Volume, String>,
    /// The systems it converted through with a datum grid missing, for the command to say.
    converted: Vec<(String, String)>,
}

/// What a volume worked out ahead is kept by.
const VOLUME_AHEAD: &str = "raster.measure:volume";

/// What `raster.measure` has worked out before it runs on the app's window thread, which would
/// wait for it (#5183): a volume, read and scanned, and the part of a file a distance or a height
/// reads. `None` for the rest, and for a measurement the command refuses, which it says as it runs.
fn measure_ahead(s: &Session, p: &Value) -> Option<super::reads::ReadWork> {
    let pts = measure_points(p).ok()?;
    if s.map().projection == rustgis_map::Projection::Engineering {
        return None;
    }
    let kind = ps(p, "kind")?;
    let path = match kind {
        "distance" if pts.len() >= 2 => pts.as_slice(),
        "height" => pts.get(..2)?,
        "volume" if pts.len() >= 3 => pts.as_slice(),
        _ => return None,
    };
    let input = super::workspace::ground_input(s, p, &[path]).ok()?;
    if kind != "volume" {
        #[cfg(not(target_arch = "wasm32"))]
        return super::workflows::ground_ahead(input, super::workflows::Along::of(&[path]), "raster.measure")
            .map(|work| work.named("Mensuration Tools"));
        #[cfg(target_arch = "wasm32")]
        return None;
    }
    let held =
        raster_named(s, super::given_layer_name(s.map(), p, "layer").ok()??, "a volume scans the cells of the raster or of its file")
            .ok()?;
    held.require_coordinates_coded().ok()?;
    let (asked, body, base) = (p.clone(), *s.map().body(), f(p, "base"));
    Some(super::reads::ahead("Mensuration Tools", VOLUME_AHEAD.into(), move || {
        #[cfg(not(target_arch = "wasm32"))]
        let ground = super::workflows::Ground::read(&input, &super::workflows::Along::of(&[&pts]));
        #[cfg(target_arch = "wasm32")]
        let (ground, _) = (None, input);
        #[cfg(not(target_arch = "wasm32"))]
        let read = ground.as_ref().map_or(Ok(&*held), |g| g.raster(&held));
        #[cfg(target_arch = "wasm32")]
        let read: Result<&Raster, String> = Ok(&*held);
        // The conversions this thread makes are its own: taken here, said by the command as it lands.
        let _ = rustgis_data::raster::crs::take_approximated();
        let volume = rustgis_data::raster::crs::on_worker(|| read.and_then(|d| volume(d, &held, &pts, base, &body)));
        let converted = rustgis_data::raster::crs::take_approximated();
        VolumeAhead { asked, held, body, ground, volume, converted }
    }))
}

/// Whether `raster.measure` with `p` has something to work out before it runs on the desktop app's
/// window thread ([`measure_ahead`]).
#[cfg(not(target_arch = "wasm32"))]
pub fn measure_reads_ahead(s: &Session, p: &Value) -> bool {
    measure_ahead(s, p).is_some()
}

/// The volume of the ground of `d` above and below `base` (its lowest cell in the polygon, when not
/// given) in the polygon of `pts`: `d` is `whole`, the raster the layer holds, or a part of its file.
fn volume(d: &Raster, whole: &Raster, pts: &[Coord], base: Option<f64>, body: &rustgis_geom::Body) -> Result<Volume, String> {
    let rings = vec![pts.to_vec()];
    // A geographic raster's cells are degrees, measured on the Earth: on the map's body, at
    // the latitude of the raster the layer holds, not of the part of its file read, so a
    // part measures its cells as the whole does.
    let (cx, cy) = if d.crs.is_geographic() {
        let (cx, cy) = d.cell_size_m_on(&whole.extent());
        (body.length(cx), body.length(cy))
    } else {
        d.cell_size_ground_m()
    };
    let mut e = Extent::EMPTY;
    pts.iter().for_each(|c| e.expand(*c));
    let (cols, rows) = pixel_window(d, &e)?;
    fn scan_volume_cells(
        d: &Raster,
        cols: &std::ops::Range<u32>,
        rows: &std::ops::Range<u32>,
        e: &Extent,
        rings: &[Vec<Coord>],
        mut visit: impl FnMut(Option<f64>),
    ) -> Result<(), String> {
        let tr = d.transformer();
        let inside = |col: i64, row: i64| {
            let w = d.transform.to_world(col as f64 + 0.5, row as f64 + 0.5);
            tr.to_lonlat(w).is_some_and(|ll| e.contains(ll) && rustgis_data::geometry::polygon_contains(rings, ll))
        };
        for row in rows.clone().map(i64::from) {
            if cols.is_empty() {
                rustgis_data::progress::check().map_err(|err| err.to_string())?;
                continue;
            }
            for (step, col) in cols.clone().map(i64::from).enumerate() {
                if step % 4096 == 0 {
                    rustgis_data::progress::check().map_err(|err| err.to_string())?;
                }
                if !inside(col, row) {
                    continue;
                }
                let mut v = d.value(0, col, row);
                // A cell with no data in one of two columns that hold the same ground takes
                // the other's (#4853). Where the polygon has that one too, the pair is counted
                // once: with its own value, or as no data at the column met first.
                if v.is_none()
                    && let Some(other) = d.repeated_col(col)
                {
                    let partner_in = u32::try_from(other).is_ok_and(|c| cols.contains(&c)) && inside(other, row);
                    if partner_in && (d.value(0, other, row).is_some() || col > other) {
                        continue;
                    }
                    if !partner_in {
                        v = d.value(0, other, row);
                    }
                }
                visit(v.map(f64::from));
            }
        }
        Ok(())
    }
    let empty = |none: usize| match none {
        0 => "no cells fall in the polygon".to_string(),
        1 => "the one cell in the polygon has no elevation".to_string(),
        _ => format!("none of the {none} cells in the polygon has an elevation"),
    };
    let base = match base {
        Some(b) => b,
        None => {
            let mut lowest = f64::INFINITY;
            let (mut any, mut none) = (false, 0usize);
            scan_volume_cells(d, &cols, &rows, &e, &rings, |v| match v {
                Some(v) => {
                    lowest = lowest.min(v);
                    any = true;
                }
                None => none += 1,
            })?;
            if !any {
                return Err(empty(none));
            }
            lowest
        }
    };
    let (mut above, mut below, mut n, mut none) = (0.0, 0.0, 0usize, 0usize);
    scan_volume_cells(d, &cols, &rows, &e, &rings, |v| {
        let Some(v) = v else {
            none += 1;
            return;
        };
        let dz = v - base;
        if dz > 0.0 {
            above += dz * cx * cy;
        } else {
            below -= dz * cx * cy;
        }
        n += 1;
    })?;
    if n == 0 {
        return Err(empty(none));
    }
    Ok(Volume { above, below, base, cells: n, none })
}

/// `raster.measure`: one measurement of `points` on the map's body (a distance, with its length
/// over the surface when `layer` gives heights; an area and perimeter; a height between two points;
/// or a volume above a base), recorded in the session's results. The Earth measures on the WGS 84
/// ellipsoid and another body on its sphere, as the Measure tool does.
///
/// For a layer read in place from a file, distance, height and volume read the part of the file
/// under their points through [`super::workflows::ground_along`], or read the held overview with
/// an `approximated.overview` notice where a script runs it on the app's window thread, which
/// doesn't wait for a file: the app itself has that part, and all of a volume, worked out before
/// the command ([`measure_ahead`]). The volume scan holds no per-cell list beyond the read raster
/// and checks Cancel (`rustgis_data::progress::check`) across its rows and columns.
///
/// Where the ground has no elevation, a distance over the surface takes it as level and a volume
/// leaves it out, and either says how much (#4838): a distance how many of the points it reads, a
/// volume how many of the raster's cells in its polygon. What of the polygon lies off the raster
/// has no cells, so it isn't counted.
fn measure(s: &mut Session, p: &Value) -> CmdResult {
    let pts = measure_points(p)?;
    let kind = ps(p, "kind").ok_or("kind is required")?;
    // Its points are longitude/latitude, measured on the ellipsoid, which a local engineering
    // drawing's map has none of (#1971).
    if s.map().projection == rustgis_map::Projection::Engineering {
        return Err("Mensuration works on the globe, where a local engineering drawing has no place: the Measure tool measures a drawing in its metres".into());
    }
    let held = super::given_layer_name(s.map(), p, "layer")?
        .map(|n| raster_named(s, n, "measure reads source cells or reports the overview"))
        .transpose()?;
    // A scan's heights would be read at the made-up place it is laid.
    if let Some(d) = &held {
        d.require_coordinates_coded()?;
    }
    // A layer read in place from a file holds a small overview: the heights a distance, a height
    // and a volume read are the file's under the points, or the run says it read the overview
    // (#4740).
    // A call its points refuse reads nothing and says nothing: its own checks below give the error.
    let prepared = super::reads::take::<VolumeAhead>(s, VOLUME_AHEAD);
    let (ground, worked) = match prepared {
        Some(v) if v.asked == *p && v.body == *s.map().body() && held.as_ref().is_some_and(|h| Arc::ptr_eq(h, &v.held)) => {
            s.crs_converted_elsewhere.extend(v.converted);
            (v.ground, Some(v.volume))
        }
        // Working it out again here would hold the window.
        Some(_) => return Err("the volume was worked out for another raster, map body or request: measure it again".into()),
        None => (None, None),
    };
    let read = match (&held, kind) {
        (Some(_), "volume") if worked.is_some() => {
            let input = super::workspace::ground_input(s, p, &[&pts])?;
            Some(super::workflows::ground_prepared(s, &input, &super::workflows::Along::of(&[&pts]), "raster.measure", ground)?)
        }
        (Some(_), "distance") if pts.len() >= 2 => Some(super::workspace::ground(s, p, &[&pts], "raster.measure")?),
        (Some(_), "volume") if pts.len() >= 3 => Some(super::workspace::ground(s, p, &[&pts], "raster.measure")?),
        (Some(_), "height") => match pts.get(..2) {
            Some(pair) => Some(super::workspace::ground(s, p, &[pair], "raster.measure")?),
            None => None,
        },
        _ => None,
    };
    let dem: Option<&Raster> = match &read {
        Some(r) => Some(&**r),
        None => held.as_deref(),
    };
    let z = |c: Coord| dem.and_then(|d| rasterops::elevation_at(d, 0, c));
    // Ground lengths and areas on the map's body: the Earth measures on the WGS 84 ellipsoid, as the
    // Measure tool and the geoprocessing tools do (#939, #2568); another body measures on its
    // sphere and scales.
    let body = s.map().body();
    let earth = body.is_earth();
    // What has no elevation, said once the measurement is made.
    let mut missing: Option<String> = None;
    let out = match kind {
        "distance" => {
            if pts.len() < 2 {
                return Err("a distance needs two or more points".into());
            }
            // On the Earth, each leg's length on the sphere (as the profile below spaces its
            // samples) and on the ellipsoid; the flat length is the ellipsoid's.
            #[expect(
                clippy::disallowed_methods,
                reason = "the sphere spaces the profile's samples, as `rasterops::profile` does; the lengths are the ellipsoid's"
            )]
            let legs: Vec<(f64, f64)> = if earth {
                pts.windows(2)
                    .map(|w| match w {
                        [a, c] => (rustgis_geom::haversine_m(*a, *c), rustgis_geom::wgs84_distance_m(*a, *c)),
                        _ => (0.0, 0.0),
                    })
                    .collect()
            } else {
                Vec::new()
            };
            #[expect(clippy::disallowed_methods, reason = "another body measures on its sphere, scaled by `Body`")]
            let flat = if earth { legs.iter().map(|l| l.1).sum() } else { body.length(rustgis_geom::geodesic_length_m(&pts)) };
            // Along the surface when there's an elevation raster. The profile spaces its samples
            // along the path on the sphere; on the Earth each step's ground run is taken from the
            // legs it covers at their length on the ellipsoid, so level ground gives the flat
            // length exactly. A step to or from a point with no elevation is level; with none at
            // any point there is no surface, as without a layer.
            let surface = dem.as_ref().and_then(|d| {
                let ground = |along: f64| if earth { ellipsoid_along(&legs, along) } else { body.length(along) };
                let prof = rasterops::profile(d, 0, &pts, 500);
                let none = prof.iter().filter(|at| at.2.is_none()).count();
                let then = if none < prof.len() {
                    "the length over the surface takes the ground to and from them as level"
                } else {
                    "there is no length over the surface"
                };
                missing = super::workspace::no_elevation(s, p, "the line", (none, prof.len()), then);
                let over = prof
                    .windows(2)
                    .map(|w| match w {
                        [a, c] => {
                            let dh = match (a.2, c.2) {
                                (Some(x), Some(y)) => y - x,
                                _ => 0.0,
                            };
                            let run = ground(c.0) - ground(a.0);
                            (run * run + dh * dh).sqrt()
                        }
                        _ => 0.0,
                    })
                    .sum::<f64>();
                (none < prof.len()).then_some(over)
            });
            json!({"kind": "distance", "metres": flat, "surfaceMetres": surface})
        }
        "area" => {
            if pts.len() < 3 {
                return Err("an area needs three or more points".into());
            }
            let mut ring = pts.clone();
            if let Some(first) = pts.first() {
                ring.push(*first);
            }
            if rustgis_geom::ring_area_is_ambiguous(&ring) {
                return Err("the area is ambiguous: 1 ring winds beyond one whole surface".into());
            }
            if earth && rustgis_geom::ring_loop_is_refused(&ring) {
                return Err("the area is ambiguous: 1 ring goes around a pole with two sides each within 1% of half the Earth, or winds around it more than 16 times".into());
            }
            #[expect(clippy::disallowed_methods, reason = "another body measures on its sphere, scaled by `Body`")]
            let (perimeter, area) = if earth {
                rustgis_geom::wgs84_ring_perimeter_area_m2(&ring)
            } else {
                (body.length(rustgis_geom::geodesic_ring_perimeter_m(&ring)), body.area(rustgis_geom::geodesic_ring_area_m2(&ring)))
            };
            if !area.is_finite() {
                return Err("the area cannot be measured from these coordinates".into());
            }
            json!({"kind": "area", "squareMetres": area, "perimeterMetres": perimeter})
        }
        "height" => {
            let (Some(a), Some(c)) = (pts.first(), pts.get(1)) else { return Err("a height needs two points (base, top)".into()) };
            let (za, zc) = (z(*a).ok_or("the base is off the elevation raster")?, z(*c).ok_or("the top is off the elevation raster")?);
            json!({"kind": "height", "metres": zc - za, "base": za, "top": zc})
        }
        "volume" => {
            let d = dem.ok_or("a volume needs an elevation raster (layer)")?;
            if pts.len() < 3 {
                return Err("a volume needs a polygon of three or more points".into());
            }
            let worked = match worked {
                Some(worked) => worked?,
                None => volume(d, held.as_deref().unwrap_or(d), &pts, f(p, "base"), body)?,
            };
            let Volume { above, below, base, cells: n, none } = worked;
            if none > 0 {
                let layer =
                    super::given_layer(s.map(), p, "layer").and_then(Result::ok).map_or_else(String::new, |l| format!(" {}", l.name));
                let (have, them) = if none == 1 { ("has", "it") } else { ("have", "them") };
                missing = Some(format!(
                    "{none} of {} cells of the elevation raster{layer} in the polygon {have} no data, so the volume leaves {them} out",
                    n + none
                ));
            }
            json!({"kind": "volume", "cubicMetresAbove": above, "cubicMetresBelow": below, "base": base, "cells": n})
        }
        k => return Err(format!("unknown measurement '{k}'")),
    };
    super::workspace::say_missing(s, "raster.measure", missing.as_slice());
    s.measurements.push(out.clone());
    if s.measurements.len() > 500 {
        s.measurements.remove(0);
    }
    Ok(out)
}

/// Sets what `p` gives of a workspace's coordinate system (`crs`) and cell size, checked the same
/// way when a workspace is made and when its options change. Both are read before either is set,
/// so a bad one changes nothing. A cell size is in the units of the system the workspace then
/// has: a projected one's, else degrees. Another system starts without a projected cell size.
/// Returns the note on a coordinate system read with a compatibility caveat.
fn set_grid(p: &Value, w: &mut Workspace) -> Result<Option<rustgis_data::loss::Note>, String> {
    let mut note = None;
    let crs = match p.get("crs") {
        None => w.crs,
        Some(Value::Null) => None,
        Some(Value::String(t)) if t.trim().is_empty() => None,
        Some(v @ (Value::String(_) | Value::Number(_))) => {
            let text = match v {
                // A form's number comes as a float: 32616.0 is EPSG:32616.
                Value::Number(n) => match n.as_f64().filter(|c| c.fract() == 0.0) {
                    Some(c) => format!("EPSG:{c}"),
                    None => format!("EPSG:{n}"),
                },
                _ => v.as_str().unwrap_or_default().trim().to_string(),
            };
            if Crs::parse_typed(&text).is_ok_and(|c| c == Crs::LonLat) {
                // With what its definition says (a grid it names that isn't applied).
                note = rustgis_data::raster::wkt::typed_crs_note(&text, Crs::LonLat);
                Some(Crs::LonLat)
            } else {
                let (crs, compatibility) = rustgis_analysis::projected_crs(&text).map_err(|e| match Crs::parse_typed(&text) {
                    // Degrees are asked for with EPSG:4326; that can't help any other refusal.
                    Ok(c) if c.is_geographic() => format!("{e}; EPSG:4326 makes it in degrees"),
                    _ => e,
                })?;
                note = compatibility;
                Some(crs)
            }
        }
        Some(_) => {
            return Err(rustgis_data::error::ErrorCode::InvalidParameter
                .message("crs is a projected coordinate system (such as \"EPSG:32616\"), \"EPSG:4326\" for degrees, or null"));
        }
    };
    let projected = crs.filter(|c| *c != Crs::LonLat);
    let size = match p.get("cellSize") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(_) => Some(Some(match projected {
            Some(c) => {
                f(p, "cellSize").filter(|v| *v > 0.0).ok_or_else(|| format!("cellSize is a size above 0, in {}'s units", c.label()))?
            }
            None => f(p, "cellSize")
                .filter(|v| *v > 0.0 && *v < 10.0)
                .ok_or("cellSize is degrees, above 0 and below 10; give a projected crs to set it in metres or feet")?,
        })),
    };
    if crs != w.crs {
        w.projected_cell_size = None;
    }
    w.crs = crs;
    match size {
        Some(size) if projected.is_some() => w.projected_cell_size = size,
        Some(size) => w.cell_size = size,
        None => {}
    }
    Ok(note)
}

/// A workspace's mosaic method: first or mean.
fn method(p: &Value, default: &str) -> Result<String, String> {
    match ps(p, "method").unwrap_or(default) {
        m @ ("first" | "mean") => Ok(m.to_string()),
        m => Err(format!("method is first or mean, not '{m}'")),
    }
}

/// `imagery.workspace`: a new workspace of `images`, under a name no other workspace has (a
/// number added when it is taken), with its method, coordinate system and cell size.
fn new_workspace(s: &mut Session, p: &Value) -> CmdResult {
    let kind = ps(p, "kind").ok_or("kind is required")?;
    if !matches!(kind, "ortho" | "reality") {
        return Err("kind is ortho or reality".into());
    }
    let images = workspace_images(s, p)?;
    if images.is_empty() {
        return Err("give at least one image".into());
    }
    let base = ps(p, "name")
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .unwrap_or(if kind == "ortho" { "Ortho Mapping" } else { "Reality Mapping" })
        .to_string();
    let mut nm = base.clone();
    let mut i = 1;
    while s.project.workspaces.iter().any(|w| w.name.eq_ignore_ascii_case(&nm)) {
        i += 1;
        nm = format!("{base} {i}");
    }
    let method = method(p, if kind == "reality" { "mean" } else { "first" })?;
    let mut w = Workspace { name: nm.clone(), kind: kind.into(), images, cell_size: None, crs: None, projected_cell_size: None, method };
    if let Some(note) = set_grid(p, &mut w)? {
        s.say(note.prefixed(&format!("{nm}: its coordinate system")));
    }
    s.project.workspaces.push(w);
    Ok(json!({"workspace": nm}))
}

/// Mosaics a workspace's images onto one grid, in the coordinate system [`mosaic_crs`] gives.
fn mosaic(s: &mut Session, p: &Value) -> CmdResult {
    super::workflows::made_or_ran(s, p, "imagery.mosaic")
}

/// A mosaic keeps a band's RGB interpretation only when all its inputs agree, since any of
/// them can supply the pixels. Count bands whose interpretations had to be omitted.
fn mosaic_rgb_channels(inputs: &[Arc<Raster>], bands: usize) -> (Vec<Option<raster::RgbChannel>>, usize) {
    let mut dropped = 0;
    let channels = (0..bands)
        .map(|index| {
            let mut channels = inputs.iter().map(|r| r.bands.get(index).and_then(|b| b.rgb_channel));
            let first = channels.next().flatten();
            if channels.any(|channel| channel != first) {
                dropped += 1;
                None
            } else {
                first
            }
        })
        .collect();
    (channels, dropped)
}

fn mosaic_colour_loss(count: usize) -> crate::notice_text::NoticeText {
    crate::notice_text::NoticeText::format(
        "{count} band(s) have no RGB interpretation in the mosaic because the inputs differ",
        [("count", count.to_string().into())],
    )
}

fn named_mosaic_colour_loss(name: &str, message: crate::notice_text::NoticeText) -> crate::notice_text::NoticeText {
    crate::notice_text::NoticeText::format("{name}: {message}", [("name", name.to_string().into()), ("message", message)])
}

/// What a workspace's mosaic reads of the session (its images and options), and the work that
/// lays them on one grid.
pub(crate) fn mosaic_work(s: &Session, p: &Value) -> Result<super::workflows::Work, String> {
    let w = workspace_of(s, p)?.clone();
    let imgs: Vec<Arc<Raster>> =
        w.images.iter().map(|i| raster_named(s, i, "mosaicking the held workspace images")).collect::<Result<_, _>>()?;
    for r in &imgs {
        r.require_coordinates_coded()?;
    }
    let overview_loss =
        super::raster::overview_inputs(w.images.iter().zip(&imgs).map(|(name, raster)| (name, name.as_str(), raster.as_ref())));
    let (crs, crs_note) = mosaic_crs(&w, &imgs)?;
    // The images' footprints and the finest image's pixel, in the system.
    let (e, finest, cell) = if crs == Crs::LonLat {
        let e = imgs.iter().fold(Extent::EMPTY, |e, r| e.union(&r.extent()));
        let finest = imgs
            .iter()
            .map(|r| {
                let (cx, _) = r.cell_size_ground_m();
                cx / (111_320.0 * r.extent().center().y.to_radians().cos().abs().max(0.01))
            })
            .fold(f64::INFINITY, f64::min);
        (e, finest, w.cell_size)
    } else {
        let mut e = Extent::EMPTY;
        let mut finest = f64::INFINITY;
        for r in &imgs {
            let ([x0, y0, x1, y1], pixel) = warp::footprint_in(r, crs)?;
            e = e.union(&Extent::new(x0, y0, x1, y1));
            finest = finest.min(pixel);
        }
        (e, finest, w.projected_cell_size)
    };
    // A size from a project file is checked here: the options refuse others.
    let cell = match cell {
        Some(c) if c.is_finite() && c > 0.0 => c,
        Some(c) => return Err(format!("the workspace's cell size, {c}, isn't a size above 0: set it in the workspace options")),
        None => finest,
    }
    .max(1e-7);
    // A projected grid's cell corners fall on those of the finest image already in its system, so
    // that image's pixels line up with the cells it is copied to.
    let anchor = imgs
        .iter()
        .filter(|r| crs != Crs::LonLat && r.crs == crs)
        .min_by(|a, b| a.transform.pixel_width.abs().total_cmp(&b.transform.pixel_width.abs()));
    let e = match anchor {
        Some(r) => {
            let (ox, oy) = (r.transform.origin_x, r.transform.origin_y);
            let west = ox + ((e.min_x - ox) / cell).floor() * cell;
            let north = oy + ((e.max_y - oy) / cell).ceil() * cell;
            Extent::new(west, e.min_y, e.max_x, north)
        }
        None => e,
    };
    let (cols, rows) = ((e.width() / cell).ceil().max(1.0) as usize, (e.height() / cell).ceil().max(1.0) as usize);
    let allowed = rasterops::max_pixels() / 2;
    if cols.saturating_mul(rows) > allowed {
        let mut message = rasterops::grid_budget_error(cols, rows, allowed);
        message.push_str("\nSet a larger cell size in the workspace options.");
        if let Some(note) = crs_note {
            message.push_str("\n\n");
            message.push_str(&note);
        }
        return Err(message);
    }
    let nb = imgs.iter().map(|r| r.band_count()).min().unwrap_or(1).min(if w.kind == "reality" { 1 } else { 4 });
    // The images with bands left out, the first five named.
    let omitted_count = imgs.iter().filter(|r| r.band_count() > nb).count();
    let omitted: Vec<String> = w
        .images
        .iter()
        .zip(&imgs)
        .filter(|(_, r)| r.band_count() > nb)
        .take(5)
        .map(|(name, r)| {
            // A range, however many bands: a one-band reality mosaic can leave out thousands.
            let bands = if r.band_count() == nb + 1 { (nb + 1).to_string() } else { format!("{}–{}", nb + 1, r.band_count()) };
            format!("'{name}': band(s) {bands}")
        })
        .collect();
    let mut messages: Vec<String> = crs_note.into_iter().collect();
    if !omitted.is_empty() {
        // The count is of every image left out; only the first five are named.
        let more = if omitted_count > omitted.len() { "; …" } else { "" };
        messages.push(format!("{omitted_count} image(s) have bands omitted from the {nb}-band mosaic: {}{more}", omitted.join("; ")));
    }
    // A band's wavelength is the images' when they all give it the same one; else it has none,
    // and that is said.
    let mut differ = 0usize;
    let wavelengths: Vec<Option<f64>> = (0..nb)
        .map(|b| {
            let mut each = imgs.iter().map(|r| r.bands.get(b).and_then(|band| band.wavelength));
            let first = each.next().flatten();
            if each.all(|w| raster::pam::same_wavelength(w, first)) {
                first
            } else {
                differ += 1;
                None
            }
        })
        .collect();
    if differ > 0 {
        messages
            .push(format!("{differ} band(s) have no wavelength in the mosaic: the images don't all give the same one (or some give none)"));
    }
    let (rgb_channels, dropped_colours) = mosaic_rgb_channels(&imgs, nb);
    let colour_loss = (dropped_colours > 0).then(|| mosaic_colour_loss(dropped_colours));
    let mut extra = json!({ "crs": crs.label() });
    if !messages.is_empty() || colour_loss.is_some() {
        extra["messages"] =
            json!(messages.iter().cloned().chain(colour_loss.iter().map(crate::notice_text::NoticeText::english)).collect::<Vec<_>>());
    }
    Ok(Box::new(move || {
        if let Some(first) = imgs.first()
            && let Some((at, other)) = imgs.iter().enumerate().find(|(_, b)| b.white_is_zero != first.white_is_zero)
        {
            return Err(other_way_round((first, 1), (other, at + 1)));
        }
        let refs: Vec<&Raster> = imgs.iter().map(|r| &**r).collect();
        let mut bands = rasterops::mosaic(&refs, &e, cell, (cols, rows), nb, w.method == "mean", crs)?;
        // Colour only when every image is colour. A mosaic of 8-bit images stays 8-bit (means
        // rounded), so it displays as they do; anything else is Float32.
        let all_rgb = imgs.iter().all(|r| matches!(r.color, ColorHint::Rgb { .. }));
        let all_alpha = imgs.iter().all(|r| matches!(r.color, ColorHint::Rgb { alpha: true }));
        if nb == 4 && !all_alpha && imgs.iter().any(|r| matches!(r.color, ColorHint::Rgb { alpha: true })) {
            return Err("RGBA images cannot share a mosaic's fourth band with data bands: use images with matching band roles".into());
        }
        let color = if matches!(nb, 3 | 4) && all_rgb { ColorHint::Rgb { alpha: nb == 4 && all_alpha } } else { ColorHint::Gray };
        let all_u8 = imgs.iter().all(|r| r.data_type == "UInt8");
        let dt = if matches!(color, ColorHint::Rgb { .. }) && all_u8 { "UInt8" } else { "Float32" };
        if dt == "UInt8" {
            for v in bands.iter_mut().flatten().filter(|v| **v != NODATA) {
                *v = v.round().clamp(0.0, 255.0);
            }
        }
        let gt = GeoTransform { origin_x: e.min_x, origin_y: e.max_y, pixel_width: cell, pixel_height: -cell };
        let suffix = if w.kind == "reality" { "DSM" } else { "Orthomosaic" };
        let mut out = Raster::new(format!("{} {suffix}", w.name), cols as u32, rows as u32, bands, gt, crs, Some(NODATA as f64), color, dt)
            .map_err(|e| e.to_string())?;
        for ((band, wavelength), rgb_channel) in out.bands.iter_mut().zip(wavelengths).zip(rgb_channels) {
            band.wavelength = wavelength;
            band.rgb_channel = rgb_channel;
        }
        out.white_is_zero = imgs.iter().all(|r| r.white_is_zero);
        out.sample_bits = imgs.first().and_then(|first| first.sample_bits).filter(|bits| imgs.iter().all(|r| r.sample_bits == Some(*bits)));
        // What the result says is said in the app too.
        let name = w.name.clone();
        let then: Option<super::workflows::Then> = (!messages.is_empty() || colour_loss.is_some() || overview_loss.is_some()).then(|| {
            Box::new(move |s: &mut Session, _: &mut Value| {
                if let Some(message) = overview_loss {
                    s.notify_loss(LossCode::ApproximatedOverview, message);
                }
                if let Some(message) = colour_loss {
                    s.notify_loss(rustgis_data::loss::LossCode::DroppedValue, named_mosaic_colour_loss(&name, message));
                }
                for message in messages {
                    s.notify(format!("{name}: {message}"), false);
                }
            }) as super::workflows::Then
        });
        super::workflows::made_then(out, Some(extra), then)
    }))
}

/// The coordinate system a workspace's mosaic is made in, and a note when the workspace didn't
/// set it: the one set, else the projected system all its images are in, else degrees. A
/// workspace with a cell size in degrees and no system stays in degrees, as that size was asked
/// for in degrees.
fn mosaic_crs(w: &Workspace, imgs: &[Arc<Raster>]) -> Result<(Crs, Option<String>), String> {
    match w.crs {
        Some(Crs::LonLat) => return Ok((Crs::LonLat, None)),
        // Set through the options, which refuse others; a project file can hold anything.
        Some(c) => {
            return match rustgis_analysis::layer_raster_crs(Some(c)) {
                // A size kept from degrees isn't one in this system's units.
                Some(Ok(c)) => Ok((
                    c,
                    w.cell_size.filter(|_| w.projected_cell_size.is_none()).map(|d| {
                        format!(
                            "its cell size ({d}) is in degrees, so the finest image's pixel was taken for a mosaic in {0}; set cellSize in {0}'s units",
                            c.label()
                        )
                    }),
                )),
                Some(Err(why)) => Err(format!("the workspace's coordinate system is {why}: set another crs in the workspace options")),
                None => Err(format!(
                    "the workspace's coordinate system, {}, is in degrees: set crs to EPSG:4326 for degrees, or to a projected system",
                    c.label()
                )),
            };
        }
        None => {}
    }
    let shared = imgs.first().map(|r| r.crs).filter(|c| imgs.iter().all(|r| r.crs == *c));
    let note = match shared.map(|c| rustgis_analysis::layer_raster_crs(Some(c))) {
        Some(Some(Ok(c))) => match w.cell_size {
            None => {
                let made =
                    format!("made in {}, the coordinate system its images are in; set crs to EPSG:4326 to make it in degrees", c.label());
                return Ok((c, Some(made)));
            }
            Some(d) => format!(
                "made in degrees, as its cell size ({d}) is in degrees, though its images are in {0}; set crs to {0}, with a cell size in its units, to make it there",
                c.label()
            ),
        },
        Some(Some(Err(why))) => {
            format!("made in degrees, though its images are in {why}; set a projected crs to make it in metres or feet")
        }
        // Images in WGS 84 degrees: degrees, nothing assumed.
        Some(None) if shared == Some(Crs::LonLat) => return Ok((Crs::LonLat, None)),
        // In another geographic system (NAD83, say): WGS 84 degrees, said.
        Some(None) => format!(
            "made in WGS 84 degrees (EPSG:4326), though its images are in {}; set a projected crs to make it in metres or feet",
            shared.map(Crs::label).unwrap_or_default()
        ),
        None => {
            // Named: the projected systems, else the geographic ones other than WGS 84.
            let distinct = |keep: &dyn Fn(Crs) -> bool| {
                let mut systems: Vec<String> = Vec::new();
                for c in imgs.iter().map(|r| r.crs).filter(|c| keep(*c)) {
                    if !systems.contains(&c.label()) {
                        systems.push(c.label());
                    }
                }
                let more = if systems.len() > 5 { ", …" } else { "" };
                systems.truncate(5);
                (!systems.is_empty()).then(|| format!("{}{more}", systems.join(", ")))
            };
            match (distinct(&|c| !c.is_geographic()), distinct(&|c| c.is_geographic() && c != Crs::LonLat)) {
                (Some(projected), geographic) => {
                    let all = geographic.map_or(projected.clone(), |g| format!("{projected}, {g}"));
                    format!(
                        "made in WGS 84 degrees (EPSG:4326), as its images are in different coordinate systems (some in {all}); set crs to make it in a projected one"
                    )
                }
                (None, Some(geographic)) => format!(
                    "made in WGS 84 degrees (EPSG:4326), though its images are in different geographic systems (some in {geographic}); set a projected crs to make it in metres or feet"
                ),
                (None, None) => return Ok((Crs::LonLat, None)),
            }
        }
    };
    Ok((Crs::LonLat, Some(note)))
}

/// A surface model as a triangle mesh (Wavefront OBJ), in metres from its south-west corner.
fn mesh(s: &mut Session, p: &Value) -> CmdResult {
    if ps(p, "path").is_some() {
        return super::exports::write_here(s, p, "imagery.mesh");
    }
    let (r, step, overview_loss) = mesh_grid(s, p)?;
    let mut obj = Vec::new();
    let (v, faces) = write_surface(&mut obj, &r, step)?;
    let text = String::from_utf8(obj).map_err(|e| e.to_string())?;
    if let Some(message) = overview_loss {
        s.notify_loss(LossCode::ApproximatedOverview, message);
    }
    Ok(json!({"text": text, "vertices": v, "faces": faces}))
}

/// A mesh's grid, the cells between two of its vertices, and what is lost when the grid is an
/// overview.
type MeshGrid = (Arc<Raster>, i64, Option<crate::notice_text::NoticeText>);

/// What `imagery.mesh` builds its mesh from.
fn mesh_grid(s: &Session, p: &Value) -> Result<MeshGrid, String> {
    let r = raster(s, p, "building a mesh from the held elevation grid")?;
    // The mesh is laid out in metres on the ground, which a scan has none of.
    r.require_coordinates_coded()?;
    let step = uint(p, "step").unwrap_or(((r.width.max(r.height) / 300).max(1)) as u64).clamp(1, 1000) as i64;
    let (nc, nr) = ((r.width as i64 - 1) / step + 1, (r.height as i64 - 1) / step + 1);
    if nc * nr > 1_000_000 {
        return Err("the mesh would be too large; use a larger step".into());
    }
    let overview_loss = super::raster::overview_inputs([((), raster_name(s.map(), p)?, r.as_ref())]);
    Ok((r, step, overview_loss))
}

/// `imagery.mesh` with a `path`: the mesh written there.
fn mesh_work(s: &Session, p: &Value) -> Result<super::exports::Work, String> {
    if ps(p, "path").is_some_and(|path| !path.to_ascii_lowercase().ends_with(".obj")) {
        return Err("the mesh is written to an .obj file".into());
    }
    let (r, step, overview_loss) = mesh_grid(s, p)?;
    super::exports::copied_export(s, p, &[], move |s, _, out| {
        let mut counts = (0, 0);
        let obj = out.file(|w| {
            counts = write_surface(w, &r, step)?;
            Ok(())
        })?;
        if let Some(message) = overview_loss {
            s.notify_loss(LossCode::ApproximatedOverview, message);
        }
        Ok(super::exports::Made::new(obj, json!({"path": out.path, "vertices": counts.0, "faces": counts.1})))
    })
}

/// Writes surface model `r`, every `step`th cell, to `w` as an OBJ mesh, a line at a time: how
/// many vertices and faces it has. A raster with no surface to mesh is refused.
fn write_surface(w: &mut dyn std::io::Write, r: &Raster, step: i64) -> Result<(usize, usize), String> {
    let (cx, cy) = r.cell_size_m();
    let (nc, nr) = ((r.width as i64 - 1) / step + 1, (r.height as i64 - 1) / step + 1);
    let failed = |e: std::io::Error| e.to_string();
    writeln!(w, "# {} surface mesh exported by RustGIS\no {}", r.name, r.name.replace(char::is_whitespace, "_")).map_err(failed)?;
    let mut ids = vec![0usize; (nc * nr) as usize];
    let mut v = 0usize;
    for j in 0..nr {
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        for i in 0..nc {
            if let Some(z) = r.value(0, i * step, j * step) {
                v += 1;
                if let Some(slot) = ids.get_mut((j * nc + i) as usize) {
                    *slot = v;
                }
                writeln!(w, "v {:.2} {:.2} {:.2}", i as f64 * step as f64 * cx, z, j as f64 * step as f64 * cy).map_err(failed)?;
            }
        }
    }
    let id = |i: i64, j: i64| ids.get((j * nc + i) as usize).copied().unwrap_or(0);
    let mut faces = 0;
    for j in 0..nr - 1 {
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        for i in 0..nc - 1 {
            let (a, b2, c, d) = (id(i, j), id(i + 1, j), id(i + 1, j + 1), id(i, j + 1));
            if a > 0 && b2 > 0 && c > 0 {
                writeln!(w, "f {a} {c} {b2}").map_err(failed)?;
                faces += 1;
            }
            if a > 0 && c > 0 && d > 0 {
                writeln!(w, "f {a} {d} {c}").map_err(failed)?;
                faces += 1;
            }
        }
    }
    if faces == 0 {
        return Err("the raster has no surface to mesh".into());
    }
    Ok((v, faces))
}

/// The literal raster/secondary inputs used by this module, without reading any pixels/files.
fn raster_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    let s = input;
    super::Inputs::named(s.map(), [raster_name(s.map(), p)?])
}
/// Measures distance and area without a raster, or binds the explicitly selected elevation raster.
fn measure_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    super::Inputs::named(input.map(), super::given_layer_name(input.map(), p, "layer")?)
}
/// Binds both literal before/after rasters used by change detection.
fn change_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    let s = input;
    super::Inputs::named(s.map(), change_names(p)?)
}
/// Binds the primary raster and optional literal zone polygon.
fn spectral_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    let s = input;
    super::Inputs::named(s.map(), std::iter::once(raster_name(s.map(), p)?).chain(spectral_zone(s.map(), p)?))
}
/// Binds the primary raster and the actual training polygon selector.
fn supervised_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    let s = input;
    super::Inputs::named(s.map(), [raster_name(s.map(), p)?, training_name(p)?])
}
/// Binds a clip polygon only when the selected processing operation consumes one.
fn process_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    let s = input;
    let clip = clip_polygon(p);
    super::Inputs::named(s.map(), std::iter::once(raster_name(s.map(), p)?).chain(clip))
}
/// Binds the grid template when present, otherwise the optional extent layer.
fn project_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    let s = input;
    super::Inputs::named(s.map(), std::iter::once(raster_name(s.map(), p)?).chain(project_grid(p)?.or_else(|| project_extent_name(p))))
}
/// The rasterizer's literal vector selector, shared with pure dependency planning.
fn rasterize_name<'a>(map: &'a rustgis_map::Map, p: &'a Value) -> Result<&'a str, String> {
    super::given_layer_name(map, p, "layer")?.ok_or("layer is required: a polygon layer".into())
}
/// Binds the exact vector selector and only the grid or extent the rasterizer consumes.
fn rasterize_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    let mut inputs = super::Inputs::named(input.map(), [rasterize_name(input.map(), p)?])?;
    if let Some(name) = project_grid(p)?.or_else(|| project_extent_name(p)) {
        inputs.extend(super::Inputs::named(input.map(), [name])?);
    }
    Ok(inputs)
}
/// Retains in-project raster precedence over paths using the executor's pure lookup.
fn mosaic_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    let s = input;
    let inputs = p.get("inputs").and_then(Value::as_array).ok_or("inputs are raster names or files")?;
    let mut names = Vec::new();
    for v in inputs {
        let name = mosaic_name(v)?;
        if mosaic_layer(input, v).is_ok() {
            names.push(name);
        }
    }
    super::Inputs::named(s.map(), names)
}
/// Binds raster images validated for a newly created imagery workspace.
fn workspace_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    let s = input;
    let names = workspace_images(input, p)?;
    super::Inputs::named(s.map(), names.iter().map(String::as_str))
}
/// Resolves the stored workspace and its image names without mosaicking pixels.
fn workspace_mosaic_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    let s = input;
    let workspace = workspace_of(input, p)?;
    super::Inputs::named(s.map(), workspace.images.iter().map(String::as_str))
}

/// The literal primary raster selector shared by handlers and their pure input metadata.
pub(crate) fn raster_name<'a>(map: &'a rustgis_map::Map, p: &'a Value) -> Result<&'a str, String> {
    super::given_layer_name(map, p, "layer")?.ok_or("layer is required".into())
}
/// The literal training polygons used by imagery and deep learning.
pub(crate) fn training_name(p: &Value) -> Result<&str, String> {
    ps(p, "training").ok_or("training (a polygon layer) is required".into())
}
/// Parses the same required literal names used by change detection.
fn change_names(p: &Value) -> Result<[&str; 2], String> {
    Ok([ps(p, "before").ok_or("before is required")?, ps(p, "after").ok_or("after is required")?])
}
/// Resolves a zone by the same name/id selector used by its executor and input binding.
fn spectral_zone<'a>(map: &'a rustgis_map::Map, p: &'a Value) -> Result<Option<&'a str>, String> {
    super::given_layer_name(map, p, "zone")
}
/// Only the clip operation consumes the polygon selector.
fn clip_polygon(p: &Value) -> Option<&str> {
    (ps(p, "operation") == Some("clip")).then(|| ps(p, "polygon")).flatten()
}
/// A string extent other than view names a literal project vector layer.
fn project_extent_name(p: &Value) -> Option<&str> {
    ps(p, "extent").filter(|n| *n != "view")
}

/// Validates literal raster names in the workspace's declared image order.
fn workspace_images(input: &impl super::InputSource, p: &Value) -> Result<Vec<String>, String> {
    let context = input.input_context();
    let s = &context;
    p.get("images")
        .and_then(Value::as_array)
        .ok_or("images is required")?
        .iter()
        .map(|v| {
            let n = v.as_str().ok_or("images are raster layer names")?;
            s.map().layer_by_name(n).filter(|l| l.is_raster()).map(|l| l.name.clone()).ok_or_else(|| format!("no raster layer '{n}'"))
        })
        .collect::<Result<_, String>>()
}

/// Resolves the stored workspace by its case-insensitive name.
fn workspace_of<'a>(input: &'a impl super::InputSource, p: &Value) -> Result<&'a Workspace, String> {
    let context = input.input_context();
    let s = &context;
    let name = ps(p, "name").ok_or("name is required")?;
    s.project.workspaces.iter().find(|w| w.name.eq_ignore_ascii_case(name)).ok_or_else(|| format!("no workspace '{name}'"))
}

/// Distinguishes omitted/null grid from a required literal raster name.
fn project_grid(p: &Value) -> Result<Option<&str>, String> {
    match p.get("grid") {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_str().map(Some).ok_or_else(|| "grid is a raster layer's name".into()),
    }
}

/// A Robinson box crossing the equator keeps its widest parallel, even when neither its
/// corners nor the uniformly sampled latitudes lie on that parallel.
#[test]
fn robinson_pixel_window_keeps_the_equatorial_edges() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform};
    let crs = Crs::parse("+proj=robin +datum=WGS84 +units=m").unwrap();
    let transform = GeoTransform { origin_x: -20_000_000.0, origin_y: 10_000_000.0, pixel_width: 100_000.0, pixel_height: -100_000.0 };
    let r = Raster::new("world", 400, 200, vec![vec![1.0; 80_000]], transform, crs, None, ColorHint::Gray, "Float32").unwrap();
    let (columns, rows) = pixel_window(&r, &Extent::new(-120.0, -60.0, 120.0, 80.0)).unwrap();
    for lon in [-120.0, 120.0] {
        let native = r.transformer().from_lonlat(Coord::new(lon, 0.0)).unwrap();
        let (col, row) = transform.to_pixel(native);
        assert!(f64::from(columns.start) <= col && f64::from(columns.end) >= col);
        assert!(f64::from(rows.start) <= row && f64::from(rows.end) >= row);
    }
}

/// A polygon off the raster is said to be outside it; one its coordinate system can't place (on
/// the equator past 90° from a UTM zone's meridian) is said to be that, not outside the raster.
#[test]
fn pixel_window_tells_a_miss_from_a_place_it_cant_take() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform};
    let transform = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.01, pixel_height: -0.01 };
    let r = Raster::new("small", 100, 100, vec![vec![1.0; 10_000]], transform, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    assert_eq!(pixel_window(&r, &Extent::new(50.0, 50.0, 51.0, 51.0)).unwrap_err(), OUTSIDE_THE_RASTER);
    // A box reaching billions of pixels past the raster is the raster's part, without overflow.
    let tiny = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 1e-8, pixel_height: -1e-8 };
    let r2 = Raster::new("tiny", 100, 100, vec![vec![1.0; 10_000]], tiny, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    assert_eq!(pixel_window(&r2, &Extent::new(0.0, -80.0, 170.0, 1.0)).unwrap(), (0..100, 0..100));
    // UTM zone 17 refuses places on the equator more than 90° from its meridian (#1925).
    let crs = Crs::from_epsg(32617).unwrap();
    let transform = GeoTransform { origin_x: -9_000_000.0, origin_y: 9_000_000.0, pixel_width: 100_000.0, pixel_height: -100_000.0 };
    let r = Raster::new("zone", 180, 180, vec![vec![1.0; 32_400]], transform, crs, None, ColorHint::Gray, "Float32").unwrap();
    let e = pixel_window(&r, &Extent::new(-170.0, -10.0, 10.0, 10.0)).unwrap_err();
    assert!(e.contains("coordinate system can't place the polygon's edge"), "{e}");
}

#[test]
fn mosaic_sample_budget_is_coded_and_accepts_its_boundary() {
    use rustgis_data::error::ErrorCode;
    let image = Arc::new(
        Raster::new(
            "tile",
            2,
            1,
            vec![vec![1.0, 2.0]],
            GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 1.0, pixel_height: -1.0 },
            Crs::LonLat,
            None,
            ColorHint::Gray,
            "Float32",
        )
        .unwrap(),
    );
    for limit in [1, 2] {
        let mut tiles = Tiles { max: limit, overlap: None, rs: Vec::new(), places: Vec::new(), from: (0, 0), to: (0, 0) };
        let result = tiles.take(image.clone());
        if limit == 1 {
            assert_eq!(ErrorCode::from_message(&result.unwrap_err()), Some(ErrorCode::MemoryBudgetExceeded));
        } else {
            result.unwrap();
            assert_eq!(tiles.rs.len(), 1);
        }
    }
}

/// A resample's blocks are whole multiples of its factor, and of the file's tiles where a common
/// multiple stays within four blocks, so no tile is decoded for two blocks; strips as tall as the
/// image, or a factor with no small common multiple, keep blocks of the factor alone.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_resample_reads_blocks_of_whole_tiles() {
    let (bw, bh) = super::in_blocks::BLOCK;
    for (k, chunk) in [
        (2u32, Some((256u32, 256u32))),
        (3, Some((256, 256))),
        (5, Some((512, 512))),
        (3, Some((100_000, 16))),
        (3, None),
        (61, Some((256, 256))),
    ] {
        let (cols, rows) = resample_block(k, chunk, |_, _| true);
        assert!(cols % k == 0 && rows % k == 0, "{k} {chunk:?}: {cols} × {rows}");
        let lcm = |t: u32| (1..=t).map(|i| i * k).find(|m| m % t == 0).unwrap_or(0);
        match chunk {
            Some((tw, th)) => {
                assert_eq!(cols % tw == 0, lcm(tw) <= 4 * bw, "{k} {chunk:?}: {cols} columns");
                assert_eq!(rows % th == 0, lcm(th) <= 4 * bh, "{k} {chunk:?}: {rows} rows");
            }
            None => assert_eq!((cols, rows), ((bw / k) * k, (bh / k) * k)),
        }
    }
    // Blocks the part reader can't read at full size give way to blocks of the factor alone, one
    // way or both.
    let plain = ((bw / 3) * 3, (bh / 3) * 3);
    assert_eq!(resample_block(3, Some((256, 256)), |c, r| c <= plain.0 && r <= plain.1), plain);
    assert_eq!(resample_block(3, Some((256, 256)), |c, _| c <= plain.0), (plain.0, 768));
}

/// A training read's strips start on a row of the file's own tiles and hold one, so a file of
/// 1024-row tiles has each decoded once; where a strip that tall isn't given, they hold half as
/// many rows, and again.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn training_strips_follow_the_files_tiles() {
    assert_eq!(training_strips(1500, Some(1024), |_| true), (1024, 1024));
    assert_eq!(training_strips(1500, Some(256), |_| true), (1280, 512));
    // A file in strips of one row is read a block's rows at a time, not a row.
    assert_eq!(training_strips(1500, Some(1), |_| true), (1500, super::in_blocks::BLOCK.1));
    assert_eq!(training_strips(1500, Some(1024), |rows| rows <= 300), (1024, 256));
    let block = super::in_blocks::BLOCK.1;
    assert_eq!(training_strips(1500, None, |_| true), (1500 / block * block, block));
    assert_eq!(training_strips(7, Some(1024), |_| false), (0, 1));
}

/// A resample written to a file of an image with alpha and a no-data value says the value isn't
/// written, as alpha says which pixels have one; nothing for an image without alpha or no-data.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_written_resample_with_alpha_says_its_no_data_value_goes() {
    let gt = GeoTransform { origin_x: 10.0, origin_y: 46.0, pixel_width: 0.001, pixel_height: -0.001 };
    let image = |bands: usize, color: ColorHint, nodata: Option<f64>| {
        Raster::new("image", 2, 2, vec![vec![1.0; 4]; bands], gt, Crs::LonLat, nodata, color, "UInt8").unwrap()
    };
    let note = alpha_nodata_note(&image(4, ColorHint::Rgb { alpha: true }, Some(0.0)), "out");
    assert!(note.is_some_and(|n| n.contains("no-data value 0 isn't written")));
    assert!(alpha_nodata_note(&image(2, ColorHint::GrayAlpha, Some(5.0)), "out").is_some());
    assert!(alpha_nodata_note(&image(4, ColorHint::Rgb { alpha: true }, None), "out").is_none());
    assert!(alpha_nodata_note(&image(3, ColorHint::Rgb { alpha: false }, Some(0.0)), "out").is_none());
}

/// A resampled pixel of an image with alpha and a no-data value: alpha's mean counts a
/// see-through pixel as 0, so half see-through stays half; the colours are weighted by alpha, a
/// see-through one counting for nothing and a black one black; without alpha, the mean of the
/// pixels with a value, as before.
#[test]
fn a_resampled_pixel_with_alpha_is_weighted_by_it() {
    let gt = GeoTransform { origin_x: 10.0, origin_y: 46.0, pixel_width: 0.001, pixel_height: -0.001 };
    let red = vec![200.0, 200.0, 0.0, 0.0];
    let grey = vec![0.0, 100.0, 7.0, 7.0];
    let alpha = vec![255.0, 255.0, 0.0, 0.0];
    let r =
        Raster::new("rgba", 4, 1, vec![red.clone(), grey, red, alpha], gt, Crs::LonLat, Some(0.0), ColorHint::Rgb { alpha: true }, "UInt8")
            .unwrap();
    let a = alpha_band(&r);
    assert_eq!(a, Some(3));
    let all = || 0..4usize;
    assert_eq!(resample_mean(&r, 3, a, all(), -1.0), 127.5, "half see-through");
    assert_eq!(resample_mean(&r, 0, a, all(), -1.0), 200.0, "see-through black counts for nothing");
    assert_eq!(resample_mean(&r, 1, a, all(), -1.0), 50.0, "an opaque black is black");
    assert_eq!(resample_mean(&r, 1, a, 2..4, -1.0), 7.0, "all see-through: the plain mean");
    let grey = Raster::new("grey", 4, 1, vec![vec![0.0, 4.0, 8.0, 0.0]], gt, Crs::LonLat, Some(0.0), ColorHint::Gray, "UInt8").unwrap();
    assert_eq!(resample_mean(&grey, 0, alpha_band(&grey), all(), -1.0), 6.0, "no alpha: no-data left out");
}

/// The overview used to style a file-backed resample keeps the scan's bit depth; the float
/// file itself has no sub-byte samples when reopened independently.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_written_resample_overview_keeps_one_bit_style() {
    use rustgis_data::raster::cogwrite::{Samples, TileStream};
    use rustgis_map::raster::Colorizer;
    use rustgis_map::{RasterRenderer, RasterStyle, Stretch};
    let gt = GeoTransform { origin_x: 10.0, origin_y: 46.0, pixel_width: 0.001, pixel_height: -0.001 };
    let mut template = Raster::new("scan", 2, 1, vec![vec![0.0, 1.0]], gt, Crs::LonLat, None, ColorHint::Gray, "UInt8").unwrap();
    template.sample_bits = Some(1);
    let mut file = std::io::Cursor::new(Vec::new());
    let mut stream = TileStream::new(&template, 2, 1, Samples::Floats, &mut file).unwrap().keeping(2);
    stream.put(&[0.0, 1.0]).unwrap();
    let (_, overview) = stream.finish().unwrap();
    let overview = overview.unwrap();
    assert_eq!(overview.sample_bits, Some(1));
    let style = RasterStyle::default_for(&overview);
    assert!(matches!(style.renderer, RasterRenderer::Stretch { band: 0, .. }) && style.stretch == Stretch::MinMax, "{style:?}");
    let c = Colorizer::new(&style, &overview, None);
    assert_eq!([0.0, 1.0].map(|v| c.color(&[v], None).unwrap()), [[0, 0, 0, 255], [255, 255, 255, 255]]);
    let reopened = raster::geotiff::read(std::io::Cursor::new(file.into_inner()), "reopened").unwrap();
    assert_eq!((reopened.data_type.as_str(), reopened.sample_bits), ("Float32", None));
}

#[cfg(test)]
mod held_by_a_refit_tests {
    use super::*;

    fn raster(w: u32, h: u32) -> Raster {
        Raster::new(
            "r",
            w,
            h,
            vec![vec![0.0; (w * h) as usize]; 3],
            rustgis_data::raster::GeoTransform { origin_x: 0., origin_y: 0., pixel_width: 1., pixel_height: -1. },
            rustgis_data::raster::Crs::LonLat,
            None,
            rustgis_data::raster::ColorHint::Gray,
            "Float32",
        )
        .unwrap()
    }

    #[test]
    fn a_refusal_for_memory_names_the_work_and_the_way_out() {
        assert!(refuse_over(256 << 20, 256 << 20, "make a layer from its file").is_ok(), "what fits is not refused");
        let e = refuse_over(300 << 20, 256 << 20, "make a layer from its file").unwrap_err();
        assert!(e.contains("too large to make a layer from its file") && e.contains("300 MiB"), "{e}");
        assert!(e.contains("close other layers or crop the file first"), "{e}");
    }

    #[test]
    fn the_warps_own_note_follows_the_sources_losses() {
        use rustgis_data::loss::{LossCode, Note, Notes};
        let mut out = raster(2, 2);
        out.lost.push(Note::loss(LossCode::ApproximatedWarpGrid, "wider cells"));
        let mut read = Notes::new();
        read.push(Note::plain("the file's read"));
        after_source_losses(&mut out, read);
        let said: Vec<_> = out.lost.iter().map(|n| (n.loss, n.text.as_str())).collect();
        assert_eq!(said, [(None, "the file's read"), (Some(LossCode::ApproximatedWarpGrid), "wider cells")]);
    }

    #[test]
    fn a_refit_counts_the_layers_own_pixels_on_the_warps_grid() {
        // On the file's own grid: the file, the layer's pixels and the output, three of the same size.
        assert_eq!(held_by_a_refit(10, 10, &raster(10, 10), None), 3 * 10 * 10 * 3 * 4);
        // A rotated scan's warp is larger than its file: its pixels and the output are the larger size.
        assert_eq!(held_by_a_refit(10, 10, &raster(20, 10), None), (100 + 200 + 200) * 3 * 4);
        // Explicit finer cellSize: output is larger than both file and held grids.
        assert_eq!(held_by_a_refit(10, 10, &raster(20, 10), Some((40, 20))), (100 + 200 + 800) * 3 * 4);
        // Explicit coarser cellSize: output uses the smaller requested grid.
        assert_eq!(held_by_a_refit(10, 10, &raster(20, 10), Some((5, 5))), (100 + 200 + 25) * 3 * 4);
        // Huge requested grid saturates without overflowing.
        assert_eq!(held_by_a_refit(10, 10, &raster(10, 10), Some((u64::MAX, u64::MAX))), u64::MAX);
    }

    #[test]
    fn a_fit_counts_the_requested_output_grid_and_added_alpha() {
        let flt = raster(10, 10);
        assert_eq!(held_by_a_fit(&flt, None), 2 * 10 * 10 * 3 * 4);
        assert_eq!(held_by_a_fit(&flt, Some((40, 20))), (100 + 800) * 3 * 4);
        let rgb = Raster::new(
            "rgb",
            10,
            10,
            vec![vec![0.0; 100]; 3],
            rustgis_data::raster::GeoTransform { origin_x: 0., origin_y: 0., pixel_width: 1., pixel_height: -1. },
            rustgis_data::raster::Crs::LonLat,
            None,
            rustgis_data::raster::ColorHint::Rgb { alpha: false },
            "UInt8",
        )
        .unwrap();
        // Opaque RGB UInt8 gains an alpha band on warp (3 source bands, 4 output bands).
        assert_eq!(held_by_a_fit(&rgb, Some((40, 20))), (100 * 3 + 800 * 4) * 4);
    }
}

#[cfg(test)]
mod kept_fit_tests {
    use super::*;

    /// A fit of `n` points on a grid, as a layer saves it.
    fn saved(transform: &str, n: usize) -> Value {
        let points: Vec<Value> = (0..n)
            .map(|i| json!([(i % 20) as f64 * 2.0, (i / 20) as f64 * 3.0, 10.0 + (i % 20) as f64 * 0.1, 50.0 - (i / 20) as f64 * 0.1]))
            .collect();
        json!({"transform": transform, "points": points, "sourceSize": [40, 60], "sourceFileSize": [40, 60]})
    }

    #[test]
    fn a_spline_of_many_points_is_not_made_again_for_a_click() {
        assert!(KeptFit::of(&saved("spline", georef::MAX_SPLINE_LEAVE_ONE_OUT)).is_ok());
        let e = KeptFit::of(&saved("spline", georef::MAX_SPLINE_LEAVE_ONE_OUT + 1)).err().unwrap_or_default();
        assert!(e.contains("use another transformation"), "{e}");
        // Another transformation takes as many points.
        assert!(KeptFit::of(&saved("affine", georef::MAX_SPLINE_LEAVE_ONE_OUT + 1)).is_ok());
    }

    /// A scan across 180° is drawn past it (a partial grid is drawn only where it lies), so its image marks are too: the
    /// kept fit gives them unwrapped, and a click on either side of the line comes back to the pixel it came from (#5625).
    #[test]
    fn a_scan_across_the_antimeridian_keeps_its_marks_where_it_is_drawn() {
        // 100 × 50 pixels: column 0 at 170°, column 100 at 190°.
        let points = json!([[0, 0, 170.0, 10.0], [100, 0, 190.0, 10.0], [0, 50, 170.0, 0.0], [100, 50, 190.0, 0.0]]);
        let fit =
            KeptFit::of(&json!({"transform": "affine", "points": points, "sourceSize": [100, 50], "sourceFileSize": [100, 50]})).unwrap();
        for (col, row, lon) in [(10.0, 10.0, 172.0), (75.0, 25.0, 185.0)] {
            let at = fit.lonlat_of(col, row).unwrap();
            assert!((at.x - lon).abs() < 1e-6, "column {col} is drawn at {lon}°, not {}", at.x);
            // A globe reports the click within ±180°: the way back finds the pixel from either copy.
            for click in [at.x, if at.x > 180.0 { at.x - 360.0 } else { at.x }] {
                let (c, r) = fit.file_of(click, at.y).unwrap();
                assert!((c - col).abs() < 1e-6 && (r - row).abs() < 1e-6, "{click}: {c} {r}");
            }
        }
    }

    /// #6156: a fit made again as its project opens keeps what the warp says of its own output beside
    /// what the file's read lost.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_fit_made_again_on_open_says_its_grid_was_made_coarser() {
        use rustgis_data::loss::{LossCode, Note};
        // A phone's lower floor, so a small warp passes the limit: it is the whole process's.
        const CHILD: &str = "RUSTGIS_TEST_WARP_REOPEN";
        if std::env::var_os(CHILD).is_none() {
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "cmd::imagery::kept_fit_tests::a_fit_made_again_on_open_says_its_grid_was_made_coarser"])
                .env(CHILD, "1")
                .env_remove(rustgis_data::memory::OVERRIDE)
                .output()
                .unwrap();
            let out = String::from_utf8_lossy(&child.stdout);
            assert!(child.status.success() && out.contains("1 passed"), "{out}");
            return;
        }
        assert!(rustgis_data::memory::set_phone(64 << 20, || None));
        // 5 m × 0.00002 m pixels: cells of the pixel's size make one row of 5 million, past the limit.
        let points =
            json!([[0, 0, 500_000, 1000], [10_000, 0, 550_000, 1000], [0, 1, 500_000, 999.999_98], [10_000, 1, 550_000, 999.999_98]]);
        let fit =
            json!({"transform": "affine", "points": points, "pointsCrs": 32613, "sourceSize": [10_000, 1], "sourceFileSize": [10_000, 1]});
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 1.0, pixel_height: -1.0 };
        let data = vec![vec![1.0; 10_000]];
        let mut scan =
            Raster::new("scan", 10_000, 1, data, gt, Crs::LonLat, None, rustgis_data::raster::ColorHint::Gray, "Float32").unwrap();
        scan.lost.push(Note::plain("the file's read"));
        let out = warp_fitted_scan(scan, &fit).unwrap();
        let said: Vec<_> = out.lost.iter().map(|n| n.loss).collect();
        assert_eq!(said, [None, Some(LossCode::ApproximatedWarpGrid)], "{:?}", out.lost);
    }

    #[test]
    fn a_saved_fit_that_cant_be_made_says_why() {
        let mut no_size = saved("affine", 6);
        no_size["sourceSize"] = Value::Null;
        no_size["sourceFileSize"] = Value::Null;
        assert!(KeptFit::of(&no_size).err().unwrap_or_default().contains("size of its picture"));
        assert!(KeptFit::of(&json!({"sourceSize": [4, 4]})).err().unwrap_or_default().contains("no transform"));
    }

    /// A scan turned by its EXIF orientation is drawn with its sides swapped, but its points and a click taken back are in the
    /// file's pixels: the bounds are the file's, from `sourceFileSize`.
    #[test]
    fn a_turned_scans_click_is_bounded_by_the_files_sides() {
        // A 60 × 40 file shown as 40 × 60: pixel (c, r) is at (c / 10, -r / 10).
        let points = json!([[0, 0, 0.0, 0.0], [60, 0, 6.0, 0.0], [0, 40, 0.0, -4.0], [60, 40, 6.0, -4.0]]);
        let mut turned = json!({"transform": "affine", "points": points, "sourceSize": [40, 60], "sourceFileSize": [60, 40]});
        let fit = KeptFit::of(&turned).unwrap();
        // Pixel (50, 10) is in the file, and (10, 50) is not.
        let (c, r) = fit.file_of(5.0, -1.0).unwrap();
        assert!((c - 50.0).abs() < 1e-6 && (r - 10.0).abs() < 1e-6, "{c} {r}");
        assert!(fit.file_of(1.0, -5.0).err().unwrap_or_default().contains("outside the image"));
        // A fit saved before the file's order was kept holds only the displayed size: a square picture is the same turned or
        // not, any other can't say which way its sides go.
        turned.as_object_mut().unwrap().remove("sourceFileSize");
        assert!(KeptFit::of(&turned).err().unwrap_or_default().contains("size of its picture"));
        turned["sourceSize"] = json!([60, 60]);
        assert!(KeptFit::of(&turned).is_ok());
    }
}
