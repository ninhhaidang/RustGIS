//! L3: the GeoLibre tool suite (Whitebox's tools plus GeoLibre's own: 1,000+ raster, vector,
//! LiDAR, hydrology and terrain tools) as geoprocessing tools.
//!
//! RustGIS doesn't link the suite; a runner runs it. Natively that is the `geolibre` program, an
//! optional download run as a subprocess (see `runner`). In the browser it is geolibre-rust's
//! WASI runner, which the web app loads on demand and runs asynchronously
//! ([`set_manifests`], then `external_start` → `Services::geolibre_run` → `external_complete`
//! → `gp.finish` in the engine). [`register`] adds the tools to [`rustgis_analysis`], which
//! lists them next to the built-in tools under "GeoLibre ›" toolboxes; without a runner there
//! are none. Their forms come from the runner's manifests: each parameter says whether it is a
//! raster or vector input, an output, a choice, a number or a switch.
//!
//! The tools read and write files. Natively, raster layers and files already on disk are passed
//! by path; every other input is staged in a working folder (a temporary folder natively, an
//! in-memory `/work` folder in the browser): raster layers as their own file (or the embedded
//! copy), vector layers as GeoJSON. Vector data goes in a metric coordinate system (the first
//! raster input's, or the UTM zone of the data), so distances and areas are in metres. Vector
//! outputs come back as new layers: as GeoJSON where the data went in longitude/latitude, else as
//! GeoParquet, held in the input's own system, or in longitude/latitude where that is a WGS 84 UTM
//! zone (as the GeoJSON gave them before, #4195); Reproject Vector's is always GeoJSON
//! ([`output_ext`]).
//!
//! Like Add Data, a tool reads any file named in its parameters (a layer name that isn't a
//! layer is taken as a path, and LiDAR inputs are paths), with the user's permissions. The
//! outputs a tool declares are written to the run's own scratch folder; the runner is trusted
//! like any program the user installs, so a tool could write elsewhere if asked to.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

#[cfg(not(target_arch = "wasm32"))]
pub mod install;
pub mod langpack;
#[cfg(not(target_arch = "wasm32"))]
mod native;
#[cfg(not(target_arch = "wasm32"))]
pub mod runner;

use std::collections::HashMap;
use std::io::BufRead;
use std::path::Path;
use std::sync::Mutex;

use rustgis_analysis::{Inputs, Output, OutputLayer, ParamKind, ParamSpec, ToolResult, ToolSpec};
use rustgis_data::loss::{LossCode, LossMessage, Note};
use rustgis_data::raster::{Crs, Transformer};
use rustgis_data::{Coord, Dataset, Extent, Field, FieldType, Geometry, GeometryType, Value as AttributeValue};
use rustgis_geom::wgs84_distance_m;
use serde_json::{Value, json};

/// Tool ids get this prefix, so they never clash with the built-in tools.
pub const PREFIX: &str = "geolibre:";

/// The key the suite registers its tools under ([`rustgis_analysis::register_external`]).
pub const SOURCE: &str = "geolibre";

/// Adds the suite to the geoprocessing tools. The runner is found and its manifests read the
/// first time the tools are listed.
pub fn register() {
    rustgis_analysis::register_external(SOURCE, specs, run);
}

/// Uses `exe` as the runner (`None`: look in the usual places), and reloads the tool list.
/// Returns the runner in use and its version.
#[cfg(not(target_arch = "wasm32"))]
pub fn set_runner(exe: Option<std::path::PathBuf>) -> Result<Option<(std::path::PathBuf, String)>, String> {
    let found = runner::choose(exe)?;
    rustgis_analysis::reload_external_of(SOURCE);
    let _ = rustgis_analysis::external_tools_of(SOURCE);
    Ok(found)
}

/// Manifests given directly (the browser's runner lists them asynchronously), used instead of
/// asking the native runner.
static MANIFESTS: Mutex<Option<Vec<Value>>> = Mutex::new(None);

/// Uses `manifests` (the JSON array `geolibre manifests` prints) for the tool list, and reloads
/// it. This is how the browser build gets its tools.
pub fn set_manifests(json: &str) -> Result<usize, String> {
    let v: Vec<Value> = serde_json::from_str(json).map_err(|e| format!("unexpected manifests: {e}"))?;
    let n = v.len();
    if let Ok(mut m) = MANIFESTS.lock() {
        *m = Some(v);
    }
    rustgis_analysis::reload_external_of(SOURCE);
    let _ = rustgis_analysis::external_tools_of(SOURCE);
    Ok(n)
}

/// What a parameter is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    Input,
    Output,
    Option,
}

/// The kind of data an input or output holds (the manifest's `data_kind`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Data {
    Raster,
    Vector,
    Table,
    Lidar,
    Text,
    Json,
    /// Unspecified: a file of any kind.
    File,
    Bool,
    Number,
    Other,
}

impl Data {
    fn of(s: &str) -> Data {
        match s {
            "raster" => Data::Raster,
            "vector" => Data::Vector,
            "table" => Data::Table,
            "lidar" => Data::Lidar,
            "text" => Data::Text,
            "json" => Data::Json,
            "file" => Data::File,
            "bool" => Data::Bool,
            "number" => Data::Number,
            _ => Data::Other,
        }
    }
}

#[derive(Clone, Debug)]
struct MetaParam {
    name: String,
    role: Role,
    data: Data,
    /// The manifest's default for an optional parameter, when it gives one.
    default: Option<Value>,
    /// Whether this parameter is a [`ParamKind::FieldNames`] list (accepts a JSON array joined by `,`).
    field_names: bool,
    /// Whether this option is free text ([`ParamKind::Text`]), which can hold JSON such as a matrix.
    text: bool,
}

/// What a run needs to know about a tool beyond its [`ToolSpec`].
#[derive(Clone, Debug)]
struct Meta {
    schema: &'static [ParamSpec],
    category: String,
    params: Vec<MetaParam>,
    /// The form has the [`OUTPUT`] field naming the layers the outputs come back as.
    names_outputs: bool,
    /// The runner's output folder argument, if any (#6347).
    output_folder: Option<&'static str>,
}

/// The parameter that names a tool's new layers, under the key the built-in tools use (#2224).
pub const OUTPUT: &str = "output";
/// The [`OUTPUT`] field's label, as on the built-in tools.
const OUTPUT_LABEL: &str = "Output Name";
/// The [`OUTPUT`] field's help: the same text on every tool, so it can be translated.
const OUTPUT_HELP: &str = "Name of the new layer. Empty: the tool's name. With several outputs, each adds its own name to it. A name already in use gets a number.";
/// The longest layer name [`OUTPUT`] keeps (the engine's longest name).
const MAX_OUTPUT_NAME: usize = 200;

/// The entry of [`Job`]'s outputs that names the table Principal Component Analysis's report comes
/// back as: no runner writes a file of this name, the report is in what it prints.
const PCA_REPORT: &str = "pca_report.json";

/// The most bands a PCA report is made into a table for: the table has `4 + 2 × bands` columns.
const MAX_PCA_BANDS: usize = 512;

/// The longest `pca_report` argument passed to the native runner, kept safely below the OS
/// command-line limit (32 KiB on Windows, 128 KiB per argument on Linux). Browser runs pass
/// arguments in memory to the WASI runner and do not hit an OS command-line limit.
#[cfg(all(not(target_arch = "wasm32"), windows))]
const MAX_PCA_REPORT_ARG: usize = 24 * 1024;
#[cfg(all(not(target_arch = "wasm32"), not(windows)))]
const MAX_PCA_REPORT_ARG: usize = 100 * 1024;

/// The column of a PCA report table holding each component's weight of one band, before its number.
const EIGENVECTOR_COLUMN: &str = "eigenvector_band";

/// The Raster Calculator's tool id: its inputs are bound to the names its expression quotes
/// ([`calculator_order`]).
const CALCULATOR: &str = "raster_calculator";
/// GeoLibre's Define Projection for vector layers, which RustGIS refuses ([`prepare_with`]).
const ASSIGN_PROJECTION_VECTOR: &str = "assign_projection_vector";
/// The tools that read their vector input as longitude/latitude degrees, whatever system it
/// declares: staged in UTM they refuse it or measure metres as degrees (#4505). They get their
/// layers in WGS 84 longitude/latitude ([`takes_lonlat`]).
const LONLAT_TOOLS: [&str; 3] = ["calculate_utm_zone", "calculate_grid_convergence_angle", "geodetic_densify"];
/// Reproject Vector's id: never refused for data too wide for one UTM zone ([`staging_note`]).
const REPROJECT_VECTOR: &str = "reproject_vector";
/// How the Raster Calculator's inputs meet its expression, added to the `inputs` field's help.
const CALCULATOR_INPUTS_HELP: &str = "Each name quoted in the expression is the name of one of these layers (or a file's path, file name or name without extension), and is read from that input whatever the order here. With only files listed and no quoted name matching any of them, the k-th quoted name is the k-th file.";

/// `p` is the [`OUTPUT`] field RustGIS adds, not one of the manifest's parameters.
pub fn is_output_name(p: &ParamSpec) -> bool {
    p.name == OUTPUT && p.label == OUTPUT_LABEL && p.kind == ParamKind::Text
}

static META: Mutex<Option<HashMap<String, Meta>>> = Mutex::new(None);

/// A `'static` copy of `s`, shared: reloading the tools (Locate…) reuses the strings it
/// already made instead of leaking another copy of every name and description.
fn leak(s: impl Into<String>) -> &'static str {
    static STRINGS: Mutex<Option<std::collections::HashSet<&'static str>>> = Mutex::new(None);
    let s = s.into();
    let Ok(mut set) = STRINGS.lock() else { return Box::leak(s.into_boxed_str()) };
    let set = set.get_or_insert_with(Default::default);
    if let Some(&have) = set.get(s.as_str()) {
        return have;
    }
    let new: &'static str = Box::leak(s.into_boxed_str());
    set.insert(new);
    new
}

/// `z_factor` → `Z factor`.
fn label_of(name: &str) -> String {
    let words = name.replace('_', " ");
    let mut c = words.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

/// The manifests: given directly, else the native runner's (none without one).
fn manifests() -> Vec<Value> {
    if let Some(m) = MANIFESTS.lock().ok().and_then(|m| m.clone()) {
        return m;
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        runner::manifests().unwrap_or_else(|e| {
            log::info!("GeoLibre tools: {e}");
            Vec::new()
        })
    }
    #[cfg(target_arch = "wasm32")]
    Vec::new()
}

/// Builds every tool's spec from the manifests (none without them).
fn specs() -> Vec<ToolSpec> {
    let manifests = manifests();
    let mut meta = HashMap::new();
    let mut out: Vec<ToolSpec> = manifests
        .iter()
        .filter_map(|m| {
            let (spec, info) = spec_of(m)?;
            meta.insert(spec.id.trim_start_matches(PREFIX).to_string(), info);
            Some(spec)
        })
        .collect();
    if let Ok(mut m) = META.lock() {
        *m = Some(meta);
    }
    out.sort_by(|a, b| a.toolbox.cmp(b.toolbox).then(a.name.cmp(b.name)));
    out
}

/// Where a tool sits: `GeoLibre › Terrain › Derivatives`, from its manifest's `taxonomy`
/// (geolibre-rust's menu grouping). A runner too old to list one gives the coarse `category`:
/// `GeoLibre › Raster`.
fn toolbox_of(m: &Value, category: &str) -> String {
    let taxonomy = m.get("taxonomy");
    let part = |k: &str| taxonomy.and_then(|t| t.get(k)).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    match (part("category"), part("subcategory")) {
        (Some(top), Some(sub)) => format!("GeoLibre › {top} › {sub}"),
        (Some(top), None) => format!("GeoLibre › {top}"),
        _ => format!("GeoLibre › {category}"),
    }
}

/// The runner has no field metadata: infer suggestions from the last name component.
/// Keep these editable in the form, since names can also describe new output columns.
fn field_kind(name: &str) -> Option<ParamKind> {
    match name.rsplit('_').next()? {
        last if last.eq_ignore_ascii_case("fields") => Some(ParamKind::FieldNames),
        last if last.eq_ignore_ascii_case("field") => {
            let numeric = name.split('_').any(|part| part.eq_ignore_ascii_case("weight") || part.eq_ignore_ascii_case("numeric"));
            Some(if numeric { ParamKind::NumericField } else { ParamKind::Field })
        }
        _ => None,
    }
}

/// What the runner's guess makes of a parameter it has no type for, corrected (#4063, #4244, #4499).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Misread {
    /// A choice of these values, guessed an output file.
    Choice(&'static [&'static str]),
    /// A checkbox, guessed an input raster or an output file.
    Bool,
    /// A number, guessed an input raster or an output file.
    Number,
    /// One raster layer, guessed text or an output file.
    Raster,
    /// Text the tool parses itself, guessed an input file.
    Text,
}

/// The runner guesses the type of a parameter its tool doesn't declare from the name and
/// description (whitebox-wasm's `infer_param_schema`), and gets these wrong. In 1.8.1's manifests
/// (#4063), `output_mode` is an output file, `maintain_dimensions` an input raster (its description
/// says "raster") and `composite` text. In 1.8.3's (#4244, #4499), the parameters below are
/// guessed as output files (most named `destination`, `out_…` or `output_…`) or input rasters
/// (`cell_size`, `greytones`). Each is corrected only while the manifest still gives that guess
/// (`role` and `data` are its `io_role` and `data_kind`), so a runner that declares another type
/// wins.
fn misread(id: &str, name: &str, role: Option<&str>, data: Option<&str>) -> Option<Misread> {
    match (id, name, role, data) {
        ("panchromatic_sharpening", "output_mode", Some("output"), _) => Some(Misread::Choice(&["packed", "bands"])),
        ("panchromatic_sharpening", "composite", None, Some("string")) => Some(Misread::Raster),
        ("clip_raster_to_polygon", "maintain_dimensions", Some("input"), Some("raster")) => Some(Misread::Bool),
        // Parameters #4244 found among the output-role ones of 1.8.3's manifests.
        ("network_service_area", "output_mode", Some("output"), _) => Some(Misread::Choice(&["nodes", "edges", "polygons"])),
        ("cost_pathway", "destination", Some("output"), _) => Some(Misread::Raster),
        ("rescale_value_range", "out_min" | "out_max", Some("output"), _) => Some(Misread::Number),
        ("find_lowest_or_highest_points", "out_type", Some("output"), _) => Some(Misread::Choice(&["lowest", "highest", "both"])),
        ("land_surface_temperature_single_channel" | "land_surface_temperature_split_window", "output_units", Some("output"), _) => {
            Some(Misread::Choice(&["celsius", "kelvin"]))
        }
        ("orthorectification", "output_epsg" | "output_resolution", Some("output"), _) => Some(Misread::Number),
        ("new_raster_from_base_raster" | "new_raster_from_base_vector", "out_val", Some("output"), _) => Some(Misread::Number),
        ("lidar_elevation_slice", "out_class_value", Some("output"), _) => Some(Misread::Number),
        ("split_lidar", "min_pts", Some("output"), _) => Some(Misread::Number),
        // A legacy flag the tool no longer acts on, offered so no file path is passed for it.
        ("lidar_kappa", "output_class_accuracy", Some("output"), _) => Some(Misread::Bool),
        // Input-role raster guesses in 1.8.3's manifests that are numbers (#4499).
        (
            "ordinary_kriging"
            | "simple_kriging"
            | "universal_kriging"
            | "local_kriging"
            | "spacetime_kriging"
            | "getis_ord_gi_star_raster"
            | "local_morans_i_lisa_raster"
            | "geographically_weighted_regression_raster"
            | "inhomogeneous_intensity_raster"
            | "spatial_error_regression_raster"
            | "spatial_lag_regression_raster",
            "cell_size",
            Some("input"),
            Some("raster"),
        )
        | ("piecewise_contrast_stretch", "greytones", Some("input"), Some("raster")) => Some(Misread::Number),
        // Guessed a JSON file from "JSON report string from PCA.": the tool parses the text it is
        // given and reads no file, so staged as an input it took neither JSON nor a name (#5394).
        ("inverse_pca", "pca_report", Some("input"), Some("json")) => Some(Misread::Text),
        _ => None,
    }
}

/// RustGIS's own summary for a tool whose runner summary says it does what it doesn't: the tool's
/// id, the words the runner's says it with, and RustGIS's, taken only while the runner's still
/// says them. Runner 1.8.3's Mosaic says it applies "weighted blending" where its inputs overlap,
/// but it keeps one input's cells there (the first in the list, as measured with that runner),
/// with no value between them, so the seam is a hard edge (#4239).
const OWN_SUMMARIES: [(&str, &str, &str); 1] = [(
    "mosaic",
    "weighted blending",
    "Joins rasters into one without blending: where they overlap, each cell takes one input's value, so the seam is a hard edge. For a blended seam, use Mosaic With Feathering.",
)];

/// The summary to show for tool `id`, whose runner gives `summary` ([`OWN_SUMMARIES`]).
fn own_summary<'a>(id: &str, summary: &'a str) -> &'a str {
    OWN_SUMMARIES.iter().find(|(tool, says, _)| *tool == id && summary.contains(says)).map_or(summary, |(.., own)| own)
}

/// Whether `summary` is one of RustGIS's own ([`OWN_SUMMARIES`]): a language pack's text is for
/// the runner's, so it isn't given for it.
pub(crate) fn is_own_summary(summary: &str) -> bool {
    OWN_SUMMARIES.iter().any(|(.., own)| *own == summary)
}

/// Builds the form and staging metadata together, including legacy Composite Bands inputs.
fn spec_of(m: &Value) -> Option<(ToolSpec, Meta)> {
    let id = m.get("id")?.as_str()?;
    let name = m.get("display_name").and_then(Value::as_str).filter(|n| !n.is_empty()).unwrap_or(id);
    let category = m.get("category").and_then(Value::as_str).unwrap_or("Other").to_string();
    let summary = own_summary(id, m.get("summary").and_then(Value::as_str).unwrap_or(""));
    let defaults = m.get("defaults");
    let mut params = Vec::new();
    let mut meta = Vec::new();
    let mut output_folder = None;
    for p in m.get("params").and_then(Value::as_array).into_iter().flatten() {
        let Some(pname) = p.get("name").and_then(Value::as_str) else { continue };
        let schema = p.get("schema");
        // GeoLibre 1.8.0/1.8.1 describe this raster list as a string option (#1684).
        // Correct both the form and staging; leave explicit metadata from newer runners alone.
        let composite_inputs = id == "composite_bands"
            && pname == "inputs"
            && p.get("io_role").is_none()
            && p.get("data_kind").and_then(Value::as_str) == Some("string")
            && schema.and_then(|s| s.get("kind")).and_then(Value::as_str) == Some("string");
        // Raster Calculator takes several rasters, though GeoLibre 1.8.1 calls the input single.
        let calculator_inputs = id == CALCULATOR && pname == "inputs";
        let misread = misread(id, pname, p.get("io_role").and_then(Value::as_str), p.get("data_kind").and_then(Value::as_str));
        let data = match misread {
            Some(Misread::Raster) => Data::Raster,
            Some(Misread::Bool) => Data::Bool,
            Some(Misread::Number) => Data::Number,
            Some(Misread::Choice(_) | Misread::Text) => Data::Other,
            None if composite_inputs => Data::Raster,
            None => Data::of(p.get("data_kind").and_then(Value::as_str).unwrap_or("")),
        };
        let role = match p.get("io_role").and_then(Value::as_str) {
            _ if misread == Some(Misread::Raster) => Role::Input,
            _ if misread.is_some() => Role::Option,
            None if composite_inputs => Role::Input,
            Some("input") => Role::Input,
            Some("output") => Role::Output,
            _ => Role::Option,
        };
        let many = composite_inputs
            || (calculator_inputs && role == Role::Input && data == Data::Raster)
            || schema.and_then(|s| s.get("cardinality")).and_then(Value::as_str).is_some_and(|c| c != "single");
        let optional = !p.get("required").and_then(Value::as_bool).unwrap_or(false);
        let default = defaults.and_then(|d| d.get(pname)).filter(|v| optional && !v.is_null()).cloned();
        // Outputs are written to a scratch folder and come back as layers: no field of their own
        // (the one [`OUTPUT`] field below names the layers).
        if role == Role::Output {
            // We supply every output, even optional ones. The manifest calls a folder a file,
            // a raster (Lidar Point Stats) or LiDAR (Select Tiles By Polygon).
            if let Some(flag) = ["output_dir", "output_directory"].into_iter().find(|&flag| flag == pname) {
                output_folder = Some(flag);
            }
            meta.push(MetaParam { name: pname.to_string(), role, data, default, field_names: false, text: false });
            continue;
        }
        let kind = match role {
            _ if let Some(Misread::Choice(options)) = misread => ParamKind::Choice(options),
            // Several layers, picked in order in the form (#270); files typed in go as text.
            Role::Input if many => match data {
                Data::Raster => ParamKind::RasterLayers,
                Data::Vector => ParamKind::VectorLayers,
                _ => ParamKind::Text,
            },
            Role::Input => match data {
                Data::Raster => ParamKind::RasterLayer,
                Data::Vector => ParamKind::VectorLayer,
                Data::Table => ParamKind::Layer,
                _ => ParamKind::Path,
            },
            _ => match schema.and_then(|s| s.get("kind")).and_then(Value::as_str) {
                Some("enum") => {
                    let options: Vec<&'static str> = schema
                        .and_then(|s| s.get("options"))
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(|o| o.get("value").and_then(Value::as_str).map(leak))
                        .collect();
                    if options.is_empty() { ParamKind::Text } else { ParamKind::Choice(Box::leak(options.into_boxed_slice())) }
                }
                _ if data == Data::Bool => ParamKind::Bool,
                _ if data == Data::Number => ParamKind::Number,
                _ => field_kind(pname).unwrap_or(ParamKind::Text),
            },
        };
        meta.push(MetaParam {
            name: pname.to_string(),
            role,
            data,
            default,
            field_names: kind == ParamKind::FieldNames,
            text: kind == ParamKind::Text,
        });
        // Example file names in the defaults ("dem.tif") are not defaults for a layer.
        // `ParamSpec::default` is JSON *text* (a string default is stored quoted, `"\"mean\""`,
        // as for the built-in tools): `analysis::run` and the form parse it back, so the tool and
        // the form both get `mean`. Hence `to_string`, not the bare string.
        let default = match role {
            Role::Input => String::new(),
            _ => defaults.and_then(|d| d.get(pname)).filter(|v| !v.is_null()).map(Value::to_string).unwrap_or_default(),
        };
        let mut help = p.get("description").and_then(Value::as_str).unwrap_or("").to_string();
        if many {
            help.push_str(" (layer names or file paths, separated by ;)");
        }
        if calculator_inputs && many {
            help.push(' ');
            help.push_str(CALCULATOR_INPUTS_HELP);
        }
        if id == "inverse_pca" && pname == "pca_report" {
            help.push_str(" Or the name of the report table Principal Component Analysis added.");
        }
        params.push(ParamSpec {
            name: leak(pname),
            label: leak(label_of(pname)),
            kind,
            required: p.get("required").and_then(Value::as_bool).unwrap_or(false),
            default: leak(default),
            help: leak(help),
        });
    }
    // One optional field names the new layers. A tool with an option or input of its own called
    // `output` keeps it, and its outputs keep the tool's name.
    let names_outputs = meta.iter().any(|p| p.role == Role::Output) && !params.iter().any(|p| p.name == OUTPUT);
    if names_outputs {
        params.push(ParamSpec {
            name: OUTPUT,
            label: OUTPUT_LABEL,
            kind: ParamKind::Text,
            required: false,
            default: "",
            help: OUTPUT_HELP,
        });
    }
    let spec = ToolSpec {
        id: leak(format!("{PREFIX}{id}")),
        name: leak(name),
        toolbox: leak(toolbox_of(m, &category)),
        summary: leak(summary),
        params: Box::leak(params.into_boxed_slice()),
        run: rustgis_analysis::external_placeholder,
    };
    let schema = spec.params;
    Some((spec, Meta { schema, category, params: meta, names_outputs, output_folder }))
}

/// `g` with every point converted by `f`, or `None` when a point can't be (rather than
/// geometry with null coordinates).
fn convert(g: &Geometry, f: impl Fn(Coord) -> Option<Coord>) -> Option<Geometry> {
    let ok = std::cell::Cell::new(true);
    let out = g.map_coords(&|c| {
        f(c).filter(|m| m.is_finite()).unwrap_or_else(|| {
            ok.set(false);
            c
        })
    });
    ok.get().then_some(out)
}

/// Converts every feature's geometry, clearing those that can't be converted; returns how many.
fn convert_features(ds: &mut Dataset, f: impl Fn(Coord) -> Option<Coord>) -> usize {
    let mut lost = 0;
    // Each vertex is converted where it is, so a row keeps its heights and measures and nothing
    // is counted here; a row that can't be converted loses them with its geometry, which `lost`
    // counts.
    let mut moved = rustgis_data::ZmDrops::default();
    for row in 0..ds.features.len() {
        // Converted before the row is written: the geometry read may borrow the layer.
        let converted = ds.features.geometry(row).map(|g| convert(&g, &f));
        if let Some(converted) = converted {
            match converted {
                Some(geometry) => {
                    ds.features.move_geometry(row, geometry, &mut moved);
                }
                None => {
                    lost += 1;
                    ds.features.set_geometry(row, None, &mut moved);
                }
            }
        }
    }
    lost
}

/// A file-name-safe version of a layer name.
fn safe(name: &str) -> String {
    let s: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).take(60).collect();
    if s.is_empty() { "layer".into() } else { s }
}

/// The coordinate system vector inputs are written in: the first raster input's; else the
/// projected system every vector input is held in ([`own_system`], #4645), `held` holding each
/// one's; else the UTM zone around the vector data (metres), else longitude/latitude for data
/// spanning the world. A tool that reads longitude/latitude is staged in it instead
/// ([`takes_lonlat`]).
fn working_crs(rasters: &[Crs], vectors: &[Extent], held: &[Crs]) -> Crs {
    if let Some(c) = rasters.first() {
        return *c;
    }
    if let Some(c) = own_system(held, vectors) {
        return c;
    }
    let e = vectors.iter().fold(Extent::EMPTY, |a, b| a.union(b));
    if e.is_empty() || e.width() > 40.0 {
        return Crs::LonLat;
    }
    let c = e.center();
    let zone = (((c.x + 180.0) / 6.0).floor() as i64 + 1).clamp(1, 60) as u32;
    Crs::from_epsg(if c.y >= 0.0 { 32600 + zone } else { 32700 + zone }).unwrap_or(Crs::LonLat)
}

/// The projected system every vector input of a run is held in ([`Dataset::coord_crs`]), when they
/// share one named by an EPSG code whose datum has no shift from WGS 84 at the data (`vectors`,
/// their extents in longitude/latitude), such as a NAD83 or ETRS89 system (#4645): staged in it, a
/// layer is written as it is held, as a file named by its path is passed in its own system.
/// Longitude/latitude, another geographic system, Web Mercator, a system without an EPSG code, and
/// one on a datum with a shift (ED50, NAD27: the runner leaves the shift out, as its GeoJSON
/// outputs show, [`exact_in_geojson`]) stage as before. The engine gives a GeoLibre tool its map
/// layers held as they are when this finds their system (`work_system`), in longitude/latitude
/// otherwise.
pub fn own_system(held: &[Crs], vectors: &[Extent]) -> Option<Crs> {
    let first = *held.first()?;
    // Not a map system either: a geocentric one (X, Y and Z from the Earth's centre) or another
    // body's, whose datum can't be measured against WGS 84.
    if !matches!(first, Crs::Epsg(_))
        || first == Crs::WebMercator
        || first.is_geographic()
        || first.is_geocentric()
        || first.is_planetary()
        || held.iter().any(|c| *c != first)
    {
        return None;
    }
    first.transformer().ok()?;
    let e = vectors.iter().fold(Extent::EMPTY, |a, b| a.union(b));
    if e.is_empty() {
        return None;
    }
    // Where the system's own datum puts the data's centre, against WGS 84: within a centimetre,
    // no shift. A shift that can't be measured (a grid not at hand) counts as one.
    let (def, _) = rustgis_data::raster::crs::definition_and_label(first)?;
    let at = Coord::new((e.min_x + e.max_x) / 2.0, (e.min_y + e.max_y) / 2.0);
    on_wgs84_datum(&def, at).then_some(first)
}

/// Whether PROJ definition `def` puts `at` (in longitude/latitude) within a centimetre of WGS 84
/// on its own datum. A blank definition or one with a grid shift (`+nadgrids=`, which
/// `lonlat_on_datum_of` leaves out) counts as shifted.
fn on_wgs84_datum(def: &str, at: Coord) -> bool {
    if def.trim().is_empty() || def.split_whitespace().any(|t| t.starts_with("+nadgrids=")) {
        return false;
    }
    rustgis_data::raster::crs::lonlat_on_datum_of(def, at).is_some_and(|on| wgs84_distance_m(at, on) < 0.01)
}

/// Whether a system with no EPSG code (a raster's, read from its WKT or `.prj`) is on a datum with
/// no shift from WGS 84 across `extent` (in longitude/latitude): within a centimetre at the centre
/// and corners, as [`own_system`] measures. Not for another body or a geocentric system, nor where
/// it lacks a datum shift (an ellipsoid alone, where `lonlat_on_datum_of` would return a ballpark
/// identity), has a grid shift or no PROJ definition, or has a WKT whose datum transformation the
/// PROJ definition doesn't hold ([`CustomCrs::wkt_needed`]): RustGIS then places it by its WKT,
/// with a shift the definition would leave out.
///
/// [`CustomCrs::wkt_needed`]: rustgis_data::raster::crs::CustomCrs::wkt_needed
fn unshifted_custom(crs: Crs, extent: &Extent) -> bool {
    let Some(custom) = crs.custom_def() else { return false };
    if crs.lacks_datum_shift() || crs.is_planetary() || crs.is_geocentric() || custom.wkt_needed() {
        return false;
    }
    let def = &custom.proj4;
    let samples = [
        extent.center(),
        Coord::new(extent.min_x, extent.min_y),
        Coord::new(extent.min_x, extent.max_y),
        Coord::new(extent.max_x, extent.min_y),
        Coord::new(extent.max_x, extent.max_y),
    ];
    samples.into_iter().all(|at| on_wgs84_datum(def, at))
}

/// Whether tool `id` reads its vector input as longitude/latitude: one of [`LONLAT_TOOLS`], or Add
/// Geometry Attributes measuring geodesically, which runs haversine on what it is given (#4505).
fn takes_lonlat(id: &str, params: &Value) -> bool {
    LONLAT_TOOLS.contains(&id)
        || (id == "add_geometry_attributes"
            && value_of(params, "measurement_mode").and_then(Value::as_str).is_some_and(|m| m.trim().eq_ignore_ascii_case("geodesic")))
}

/// Whether the runner's GeoJSON holds places of `crs` where they are: only longitude/latitude, which
/// it writes GeoJSON in. It leaves the datum shift out for many systems, so ED50, SAD69 or Córrego
/// Alegre data come back tens of metres away, and a few projections are off by hundreds of metres or
/// more (#4504); which ones depends on the runner's version. Even a WGS 84 UTM zone's places come
/// back up to about 0.1 mm away, towards the equator, enough for an exact Select By Location to miss
/// them (#4195).
fn exact_in_geojson(crs: Crs) -> bool {
    crs == Crs::LonLat
}

/// Whether `crs` is a WGS 84 UTM zone (northern or southern hemisphere).
fn is_wgs84_utm(crs: Crs) -> bool {
    matches!(crs.epsg(), 32601..=32660 | 32701..=32760)
}

/// The system the file at `path` holds its places in, as RustGIS reads it from the file's header
/// or `.prj`, without its features. `None` for a file that doesn't say one RustGIS reads, or of a
/// format RustGIS doesn't look into here. A GeoJSON is in longitude/latitude unless it has a `crs`.
fn path_crs(path: &str) -> Option<Crs> {
    use rustgis_data::raster;
    let path = Path::new(path);
    // Nor is a pipe opened, which would wait for its writer.
    if !path.is_file() {
        return None;
    }
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "shp" => raster::wkt::crs_from_wkt(&raster::read_prj(path).ok()??).ok(),
        "tif" | "tiff" => {
            let file = || rustgis_data::provenance::open(path).ok().map(std::io::BufReader::new);
            // The exact reading refuses keys it has no use for (a TOWGS84 of three values), which the
            // one that is given a system passes over: that one is only taken as "none of its own".
            let lenient = || raster::geotiff::read_image_grid_given(file()?, Some(Crs::LonLat)).ok().map(|g| g.crs());
            let exact = raster::geotiff::read_image_grid(file()?).ok().map(|g| g.crs());
            exact.or_else(|| lenient().filter(|c| *c != Crs::LonLat))
        }
        "gpkg" | "fgb" | "parquet" | "geoparquet" => {
            let source = rustgis_data::source::open_path(path, None).ok()?;
            let info = source.info();
            let assumed = info.notes.iter().any(|n| n.loss == Some(LossCode::AssumedCrs));
            if assumed { None } else { Crs::parse(&info.crs).ok() }
        }
        // Always in WGS 84 longitude/latitude.
        "kml" | "kmz" | "gpx" => Some(Crs::LonLat),
        "geojson" | "json" => (!names_a_crs(path)?).then_some(Crs::LonLat),
        _ => None,
    }
}

/// Whether the text `"crs"` is anywhere in the GeoJSON at `path`, which may have its `crs` after its
/// features: so it is also for an attribute of that name. `None` when it can't be read, or is
/// cancelled, which is checked between blocks.
fn names_a_crs(path: &Path) -> Option<bool> {
    const KEY: &[u8] = br#""crs""#;
    let mut file = std::io::BufReader::with_capacity(1 << 20, rustgis_data::provenance::open(path).ok()?);
    // How much of the key the bytes so far end with, also across two blocks.
    let mut matched = 0;
    loop {
        rustgis_data::progress::check().ok()?;
        let block = file.fill_buf().ok()?;
        if block.is_empty() {
            return Some(false);
        }
        for &byte in block {
            matched = if KEY.get(matched) == Some(&byte) { matched + 1 } else { usize::from(byte == b'"') };
            if matched == KEY.len() {
                return Some(true);
            }
        }
        let read = block.len();
        file.consume(read);
    }
}

/// Whether the file at `path` is, by its name, vector or raster data, or LiDAR.
fn holds_places(path: &str) -> bool {
    const PLACES: [&str; 15] =
        ["shp", "gpkg", "fgb", "parquet", "geojson", "gml", "mif", "kml", "kmz", "gpx", "tif", "tiff", "img", "las", "laz"];
    Path::new(path).extension().and_then(|e| e.to_str()).is_some_and(|e| PLACES.iter().any(|p| p.eq_ignore_ascii_case(e)))
}

/// The box, in longitude/latitude, of the first feature with a geometry in the file at `path`, which
/// RustGIS converts with the datum shift: `None` for a file without one, which has nothing to move. An
/// error is of a file it can't open or read in place, or that doesn't say its system, or whose
/// first place longitude/latitude can't give.
fn first_place(path: &str) -> rustgis_data::Result<Option<Extent>> {
    // Nor is a pipe opened, as in [`path_crs`].
    if !Path::new(path).is_file() {
        return Err(rustgis_data::DataError::Unsupported("a path that isn't a file".into()));
    }
    let source = rustgis_data::source::open_path(Path::new(path), None)?;
    let mut first = None;
    // Stopped by its own error at the first one.
    let read = source.visit_chunks(None, 1, &mut |rows| match rows.into_iter().find_map(|f| f.into_parts().1) {
        Some(g) => {
            first = Some(g);
            Err(rustgis_data::DataError::Cancelled)
        }
        None => Ok(()),
    });
    let assumed = source.info().notes.iter().any(|n| n.loss == Some(LossCode::AssumedCrs));
    let shapefile = Path::new(path).extension().is_some_and(|e| e.eq_ignore_ascii_case("shp"));
    match first {
        // A shapefile without a `.prj` is taken for longitude/latitude without a word.
        Some(_) if assumed || shapefile && path_crs(path).is_none() => {
            Err(rustgis_data::DataError::Unsupported("a file that doesn't say its coordinate system".into()))
        }
        Some(g) => match lonlat_box(&g, source.coord_crs()) {
            None => Err(rustgis_data::DataError::Unsupported("a first place outside longitude/latitude".into())),
            first => Ok(first),
        },
        None => read.map(|_| None),
    }
}

/// The box of `geometry`, held in `crs`, in longitude/latitude.
fn lonlat_box(geometry: &Geometry, crs: Crs) -> Option<Extent> {
    let to = crs.transformer().ok()?;
    let mut e = Extent::EMPTY;
    geometry.for_each_coord(|c| {
        if let Some(c) = to.to_lonlat(c) {
            e.expand(c);
        }
    });
    (!e.is_empty()).then_some(e)
}

/// The system tool `id` is told its output's coordinates are in, by its `epsg`: the one it gives the
/// points of a table or a grid of a box, or, for Assign Projection Vector, in place of the input's.
/// Text that can't be read is a system not known, for the runner to refuse; past the limit of typed
/// systems it is an error.
fn told_crs(id: &str, epsg: Option<&Value>) -> Result<Option<Option<Crs>>, String> {
    let takes = matches!(id, "assign_projection_vector" | "csv_points_to_vector" | "grid_index_features");
    match epsg.filter(|_| takes).map(|v| Crs::parse_typed(arg_text(v).trim())) {
        Some(Err(e)) if e.starts_with("too many") => Err(e),
        told => Ok(told.map(Result::ok)),
    }
}

/// What a run says of the system the map's vector layers were staged in by [`working_crs`] with no
/// raster input, `crs` (converted to by `tf`), or why it is refused (#4195); `e` is the extent of
/// what is staged (longitude/latitude). A tool measuring on the plane measures in the zone, so a
/// feature far from its meridian is measured too large, by the zone's scale there; RustGIS can't
/// tell which tools do.
///
/// - The UTM zone; and when the data reach far enough from its central meridian that lengths there
///   come out more than [`STAGING_SCALE_LIMIT`] too large, the run is refused (`Err`), saying how
///   far they reach, by how much, and how to proceed. `refuse` false (a tool that converts
///   coordinates rather than measures, such as Reproject Vector) says the zone only.
/// - Longitude/latitude for data too wide for one zone; nothing for no data.
fn staging_note(crs: Crs, e: &Extent, tf: &Transformer, refuse: bool, own: bool) -> Result<Option<Note>, String> {
    if e.is_empty() {
        return Ok(None);
    }
    if own {
        return Ok(Some(own_system_note(crs, e, tf)));
    }
    let code = crs.epsg();
    let zone = match code {
        32601..=32660 => (code - 32600, 'N'),
        32701..=32760 => (code - 32700, 'S'),
        // The other system working_crs gives with no raster input.
        _ => {
            return Ok(Some(Note::plain(
                "the map's vector layers are kept in WGS 84 longitude/latitude, as their extent spans more than 40° of longitude (or crosses 180°), too wide for one UTM zone: a tool that measures on the plane measures them in degrees",
            )));
        }
    };
    let said =
        format!("the map's vector layers are staged in WGS 84 / UTM zone {}{} (EPSG:{code}), the zone around their centre", zone.0, zone.1);
    // The zone's scale is largest at the place of the data farthest from the meridian and nearest
    // the equator. It is measured there with the conversion the inputs are staged with: a step
    // along the parallel, as staged, over its length on the WGS 84 ellipsoid.
    let meridian = f64::from(zone.0) * 6.0 - 183.0;
    let lon = if (e.min_x - meridian).abs() >= (e.max_x - meridian).abs() { e.min_x } else { e.max_x };
    let lat = if e.min_y <= 0.0 && e.max_y >= 0.0 {
        0.0
    } else if e.min_y.abs() < e.max_y.abs() {
        e.min_y
    } else {
        e.max_y
    };
    let step = 1e-5;
    let (Some(a), Some(b)) = (tf.from_lonlat(Coord::new(lon - step, lat)), tf.from_lonlat(Coord::new(lon + step, lat))) else {
        // A place the conversion refuses, such as a latitude past 90° in a file that isn't
        // longitude/latitude: the scale there is unknown, and said to be.
        return Ok(Some(Note::plain(format!(
            "{said}; the zone's scale where the data reach farthest from its central meridian couldn't be measured, so a tool that measures on the plane may measure them too large"
        ))));
    };
    let (semi_major, ecc2) = (rustgis_geom::body::EARTH.a, rustgis_geom::body::EARTH.e2());
    let along = semi_major / (1.0 - ecc2 * lat.to_radians().sin().powi(2)).sqrt() * lat.to_radians().cos() * (2.0 * step).to_radians();
    let k = (b.x - a.x).hypot(b.y - a.y) / along;
    if k - 1.0 <= STAGING_SCALE_LIMIT || !refuse {
        return Ok(Some(Note::plain(said)));
    }
    // Rounded up, as the most they come out too large.
    let percent = |f: f64| (f * 1000.0).ceil() / 10.0;
    let east = if meridian < 0.0 { 'W' } else { 'E' };
    // The ways out that work: a layer of one zone's part is staged in that zone; a file named by its
    // path is passed as it is, in its own system (natively only: the browser has no paths).
    Err(format!(
        "refused: {said}, but the data reach {:.1}° from its central meridian ({}°{east}), where a tool that measures on the plane measures lengths up to {:.1}% and areas up to {:.1}% too large, more than the {}% in length allowed for a GeoLibre tool other than Reproject Vector (RustGIS can't tell which tools measure). Make a layer of the part in one UTM zone (within about 6° of its central meridian) with Make Layer From Selected Features (`select.layerFromSelection`; a selection alone is staged in the zone of its whole layer) and run the tool on it, one zone at a time; or, on the desktop or command line, export the layers in one projected system that suits the whole area (an equal-area one for areas) with `share.exportLayer` and \"crs\", and run the tool on the exported files by their paths, which are passed in their own system",
        (lon - meridian).abs(),
        meridian.abs(),
        percent(k - 1.0),
        percent(k * k - 1.0),
        STAGING_SCALE_LIMIT * 100.0
    ))
}

/// What a run says of layers staged in the projected system they are all held in ([`own_system`],
/// #4645), `e` the extent staged (longitude/latitude): the system; its unit when it isn't the metre,
/// as a tool reads the distances it is given in it; and, where its scale over the data strays
/// more than [`STAGING_SCALE_LIMIT`] from 1, how far ([`scale_range`]), or that it couldn't be
/// measured. Not refused: the system is the layers' own, as a file named by its path is passed in
/// its own.
fn own_system_note(crs: Crs, e: &Extent, tf: &Transformer) -> Note {
    let label = crs.label();
    let name = if label.starts_with("EPSG:") { label } else { format!("{label} (EPSG:{})", crs.epsg()) };
    let mut said = format!("the map's vector layers are staged in {name}, the system they are held in");
    let unit = crs.metres_per_unit();
    if (unit - 1.0).abs() > 1e-12 {
        let shown = format!("{unit:.10}");
        said.push_str(&format!(
            "; its unit is {} m, so a distance a tool is given is read in that unit",
            shown.trim_end_matches('0').trim_end_matches('.')
        ));
    }
    // Rounded up, as the most they come out too large or too small.
    let percent = |f: f64| (f * 1000.0).ceil() / 10.0;
    match scale_range(e, tf, unit) {
        None => said.push_str(
            "; its scale over the data couldn't be measured, so a tool that measures on the plane may measure them too large or too small",
        ),
        Some((low, high)) if high - 1.0 > STAGING_SCALE_LIMIT || 1.0 - low > STAGING_SCALE_LIMIT => {
            let far = match (low < 1.0, high > 1.0) {
                (true, true) => format!("from {:.1}% too small to {:.1}% too large", percent(1.0 - low), percent(high - 1.0)),
                (true, false) => format!("up to {:.1}% too small", percent(1.0 - low)),
                _ => format!("up to {:.1}% too large", percent(high - 1.0)),
            };
            said.push_str(&format!("; over the data a tool that measures on the plane measures lengths {far}, by the system's own scale"));
        }
        Some(_) => {}
    }
    Note::plain(said)
}

/// The least and the most a system's scale (`tf`, its unit `unit` metres) takes over extent `e`
/// (longitude/latitude): a length along the parallel and along the meridian, as staged, over its
/// length on the WGS 84 ellipsoid, at 5 × 5 places across the extent. `None` when a place couldn't
/// be converted, so a range from some of them isn't taken for the whole. Measuring converts no
/// data, so it isn't recorded as a conversion.
fn scale_range(e: &Extent, tf: &Transformer, unit: f64) -> Option<(f64, f64)> {
    let tf = tf.clone().unnoted();
    let (semi_major, ecc2) = (rustgis_geom::body::EARTH.a, rustgis_geom::body::EARTH.e2());
    let step = 1e-5_f64;
    let apart = |p: Coord, q: Coord| -> Option<f64> {
        let (p, q) = (tf.from_lonlat(p)?, tf.from_lonlat(q)?);
        Some((q.x - p.x).hypot(q.y - p.y) * unit)
    };
    let mut range: Option<(f64, f64)> = None;
    for i in 0..=4 {
        for j in 0..=4 {
            let lon = e.min_x + (e.max_x - e.min_x) * f64::from(i) / 4.0;
            // A place at a pole has no parallel to measure along: the places stop a hair short.
            let lat = (e.min_y + (e.max_y - e.min_y) * f64::from(j) / 4.0).clamp(-89.9, 89.9);
            let w = (1.0 - ecc2 * lat.to_radians().sin().powi(2)).sqrt();
            let parallel = semi_major / w * lat.to_radians().cos() * (2.0 * step).to_radians();
            let meridian = semi_major * (1.0 - ecc2) / w.powi(3) * (2.0 * step).to_radians();
            let scales = [
                apart(Coord::new(lon - step, lat), Coord::new(lon + step, lat)).map(|d| d / parallel),
                apart(Coord::new(lon, lat - step), Coord::new(lon, lat + step)).map(|d| d / meridian),
            ];
            for k in scales {
                let k = k.filter(|k| k.is_finite() && *k > 0.0)?;
                range = Some(range.map_or((k, k), |(low, high)| (low.min(k), high.max(k))));
            }
        }
    }
    range
}

/// How much too large, as a fraction, lengths measured in a UTM zone RustGIS picked may come out
/// before a run is refused ([`staging_note`]): areas about twice that. Reached about 6° from the
/// meridian at the equator, farther at higher latitudes (6.4° at 22°, 8.4° at 45°), so data in one
/// zone always pass. At 22°N areas grow 0.9% at 6° from the meridian, 3.8% at 12°, 11% at 20°.
const STAGING_SCALE_LIMIT: f64 = 0.005;

/// Different input names can resolve to one dataset. Count its fields once per run.
#[derive(Default)]
struct InputFields {
    counted: std::collections::HashSet<*const Dataset>,
    changes: rustgis_data::io::FieldRenames,
    /// The layers whose polygons lie on the left of their rings, how many of the rings staged would
    /// be read as another side, how many couldn't be checked, and the datasets looked at.
    left_rings: Vec<(String, usize)>,
    unchecked_rings: Vec<(String, usize)>,
    looked_at: std::collections::HashSet<*const Dataset>,
}

impl InputFields {
    /// Counts the rings among the `rows` of the layer `name` (all of them when empty) that would
    /// be read as another side once its source's statement that its polygons lie on the left of
    /// their rings is gone (#1354): the GeoJSON staged for a tool doesn't say it. A layer held in
    /// a projected system is looked at in longitude/latitude, as its rings are read.
    fn count_left_rings(&mut self, name: &str, ds: &Dataset, rows: &[usize]) -> Result<(), String> {
        // Vertices between looks at Cancel; a ring counts as 4096 more, so small rings add up too.
        const PACE: usize = 1 << 22;
        // A local engineering drawing has no poles.
        if !ds.ring_side_scan_applies() || !self.looked_at.insert(std::ptr::from_ref(ds)) {
            return Ok(());
        }
        let all = 0..if rows.is_empty() { ds.features.len() } else { 0 };
        // Starting full: Cancel is looked at before the first ring.
        let (mut work, mut buf) = (PACE, Vec::new());
        let mut pace = |added: usize| {
            work = work.saturating_add(added);
            if work >= PACE {
                work = 0;
                rustgis_data::progress::check().is_err()
            } else {
                false
            }
        };
        let scan = ds.ring_side_scan(rows.iter().copied().chain(all), rustgis_data::RingSideRule::PerRing, &mut buf, &mut pace);
        match scan.stop {
            None => {}
            Some(rustgis_data::RingSideStop::Cancelled) => return Err(format!("{name}: {}", rustgis_data::DataError::Cancelled)),
            Some(rustgis_data::RingSideStop::OutOfMemory(e)) => {
                return Err(rustgis_data::error::ErrorCode::OutOfMemory
                    .message(format!("{name}: not enough memory to check the rings of the layer: {e}")));
            }
            Some(rustgis_data::RingSideStop::Unconverted { held, why }) => {
                return Err(format!("{name}: its system ({}) can't be converted: {why}", held.label()));
            }
        }
        if scan.changing > 0 {
            self.left_rings.push((name.to_string(), scan.changing));
        }
        if scan.unchecked > 0 {
            self.unchecked_rings.push((name.to_string(), scan.unchecked));
        }
        Ok(())
    }

    /// The one notice for all the layers counted, or `None` when no ring is affected.
    fn ring_side_note(&self, tool: &str) -> Option<Note> {
        let rings: usize = self.left_rings.iter().map(|(_, n)| n).sum();
        let unchecked: usize = self.unchecked_rings.iter().map(|(_, n)| n).sum();
        if rings == 0 && unchecked == 0 {
            return None;
        }
        let listed = |list: &[(String, usize)]| list.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>().join(", ");
        if rings > 0 {
            let least = if unchecked > 0 { "at least " } else { "" };
            let apart = if unchecked > 0 {
                format!(
                    "; {unchecked} ring(s) of {} couldn't be checked: a place of theirs can't be converted to longitude/latitude",
                    listed(&self.unchecked_rings)
                )
            } else {
                String::new()
            };
            return Some(Note::loss(
                LossCode::DroppedRingSide,
                format!(
                    "{tool}: the source of {} says its polygons lie on the left of their rings, which GeoJSON doesn't carry: {least}{rings} ring(s) going around a pole will be read as their smaller side by the tool{apart}",
                    listed(&self.left_rings)
                ),
            ));
        }
        Some(Note::loss(
            LossCode::DroppedRingSide,
            format!(
                "{tool}: the rings of {} couldn't be checked: {unchecked} ring(s) have a place that can't be converted to longitude/latitude, so whether they read as their smaller side is unknown",
                listed(&self.unchecked_rings)
            ),
        ))
    }
}

/// A vector layer (its selection, if any) as GeoJSON in `crs`, converted from the system it is held
/// in ([`Dataset::coord_crs`]; as it is when that is `crs`), and how many features' geometry
/// couldn't be converted (they're written without geometry).
fn vector_bytes(ds: &Dataset, rows: &[usize], crs: Crs, tf: &Transformer, fields: &mut InputFields) -> Result<(Vec<u8>, usize), String> {
    let mut out = ds.clone();
    if !rows.is_empty() {
        // The selected rows as columns, sharing the parts whose every row is selected, rather than
        // a copy of them as rows beside the GeoJSON made from them (#4678).
        out.features = ds.features.subset_keeping_ids(rows, |_| Ok::<(), std::convert::Infallible>(())).map_err(|e| match e {
            rustgis_data::CopyStop::Step(never) => match never {},
            rustgis_data::CopyStop::Memory(e) => rustgis_data::error::ErrorCode::OutOfMemory.message(format!(
                "{}: not enough memory to copy its {} selected features for the tool: {e}",
                ds.name,
                rows.len()
            )),
        })?;
    }
    // A layer in a local engineering system has no place on the Earth: written as before.
    let held = if ds.coord_crs() == Crs::Engineering { Crs::LonLat } else { ds.coord_crs() };
    let lost = if held == crs {
        0
    } else if held == Crs::LonLat {
        convert_features(&mut out, |c| tf.from_lonlat(c))
    } else {
        // Held in a projected system (#4645): through longitude/latitude, not taken for it.
        let from = held.transformer().map_err(|e| format!("{}: its system ({}) can't be converted: {e}", ds.name, held.label()))?;
        if crs == Crs::LonLat {
            convert_features(&mut out, |c| from.to_lonlat(c))
        } else {
            convert_features(&mut out, |c| from.to_lonlat(c).and_then(|l| tf.from_lonlat(l)))
        }
    };
    // Written as it is walked, its properties in the layer's order, which a `Json` made of it would
    // sort (#4196); a nested write, so the tool's own progress isn't counted on.
    let mut bytes = Vec::new();
    rustgis_data::progress::without_counting(|| rustgis_data::io::write_geojson(&out, &mut bytes)).map_err(|e| e.to_string())?;
    if !out.features.is_empty() && fields.counted.insert(std::ptr::from_ref(ds)) {
        fields.changes.add_geojson(&out);
    }
    if crs != Crs::LonLat {
        // The legacy GeoJSON 2008 `crs` member, which the suite's reader honours: first, after the
        // `{` the collection opens with.
        let member = format!(r#""crs":{{"type":"name","properties":{{"name":"urn:ogc:def:crs:EPSG::{}"}}}},"#, crs.epsg());
        bytes.splice(1..1, member.into_bytes());
    }
    Ok((bytes, lost))
}

/// A file a tool argument refers to.
#[derive(Clone, Debug)]
enum FileRef {
    /// A staged input or an output, by file name in the run's working folder.
    Work(String),
    /// A file the user named, used where it is (native only).
    Path(String),
}

/// A tool argument.
#[derive(Clone, Debug)]
enum Arg {
    Files(Vec<FileRef>),
    Value(Value),
}

/// A run, prepared: the input files to stage, the arguments, and what to do with the outputs.
/// [`prepare`] makes it from the map's layers; a runner (the native `geolibre` program, or the
/// browser's WASI runner) stages the files in a working folder, runs the tool there, and hands
/// the new files and its printed lines to [`finish`].
#[derive(Clone, Debug)]
pub struct Job {
    /// The runner's tool id (without [`PREFIX`]).
    pub tool: String,
    /// The tool's display name.
    pub name: String,
    /// Input files to place in the working folder, by file name.
    pub files: Vec<(String, Vec<u8>)>,
    args: Vec<(String, Arg)>,
    /// (file name, layer name) for each declared output.
    outputs: Vec<(String, String)>,
    /// The project's standalone tables' names, which a split report's later tables keep off
    /// ([`block_name`]).
    tables: Vec<String>,
    crs: Crs,
    /// The one system every input is in: the map's layers as staged, a file as its header says
    /// ([`path_crs`]). `None` when they differ or one isn't known.
    own: Option<Crs>,
    /// Where the first feature of the file Reproject Vector was given by its path is
    /// ([`first_place`]), to tell how far the runner moved it ([`unshifted_note`]).
    first: Option<Extent>,
    /// Problems found while staging that don't stop the run; a loss keeps its code to [`finish`].
    notes: Vec<Note>,
    /// The system the map's vector layers were staged in ([`staging_note`]), said first. It says
    /// how the run was set up, not what it gave, so a run that gives nothing else still says it
    /// finished without output.
    staging: Option<Note>,
}

impl Job {
    /// The arguments, with working-folder files under `dir` (a scratch folder natively, `/work`
    /// in the browser), as `(name, value)` pairs for `--name=value`.
    pub fn args(&self, dir: &str) -> Vec<(String, Value)> {
        let dir = dir.trim_end_matches(['/', '\\']);
        let sep = if dir.contains('\\') && !dir.contains('/') { '\\' } else { '/' };
        self.args
            .iter()
            .map(|(k, a)| {
                let v = match a {
                    Arg::Value(v) => v.clone(),
                    Arg::Files(files) => Value::String(
                        files
                            .iter()
                            .map(|f| match f {
                                FileRef::Work(n) => format!("{dir}{sep}{n}"),
                                FileRef::Path(p) => p.clone(),
                            })
                            .collect::<Vec<_>>()
                            .join(";"),
                    ),
                };
                (k.clone(), v)
            })
            .collect()
    }

    /// The arguments as `--name=value` strings (see [`Job::args`]).
    pub fn argv(&self, dir: &str) -> Vec<String> {
        self.args(dir).into_iter().map(|(k, v)| format!("--{k}={}", arg_text(&v))).collect()
    }

    fn stage(&mut self, name: &str, ext: &str, bytes: Vec<u8>) -> FileRef {
        // Numbered, because two layer names can map to the same safe name (`Roads 2020` and
        // `Roads_2020`, or any two non-ASCII names), and one file must never replace another.
        let file = format!("in{}-{}.{ext}", self.files.len(), safe(name));
        self.files.push((file.clone(), bytes));
        FileRef::Work(file)
    }
}

/// A parameter value as the runner's `--key=value` text.
pub fn arg_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Whether [`stage`] writes layer `ds`, given as `data`, as a table (CSV, in longitude/latitude)
/// rather than as features in the working system.
fn as_table(ds: &Dataset, data: Data) -> bool {
    data == Data::Table || (data != Data::Vector && ds.features.rows().all(|f| !f.has_geometry()))
}

/// Stages one input (a layer by name, or a file path) for `job`.
fn stage(
    inputs: &dyn Inputs,
    value: &str,
    data: Data,
    stage_crs: Crs,
    tf: &Transformer,
    job: &mut Job,
    fields: &mut InputFields,
) -> Result<FileRef, String> {
    // A raster layer holds no features, so an input that takes features, text or a value (vector
    // data, a table, a point cloud, a text file, JSON, a number or true/false) refuses it: it would
    // be staged as an image, or as an empty table when its pixels aren't read (#4242). Raster,
    // any-file and unnamed-kind inputs take it.
    let takes = match data {
        Data::Vector => Some("vector data"),
        Data::Table => Some("a table"),
        Data::Lidar => Some("a point cloud"),
        Data::Text => Some("a text file"),
        Data::Json => Some("JSON"),
        Data::Number => Some("a number"),
        Data::Bool => Some("true or false"),
        Data::Raster | Data::File | Data::Other => None,
    };
    if let Some(takes) = takes.filter(|_| inputs.is_raster(value)) {
        return Err(format!("'{value}' is a raster layer, and this input takes {takes}"));
    }
    if let Some(r) = inputs.raster(value) {
        // Every tool places what it makes on the ground; a scan's place is only where it was laid.
        r.raster.require_coordinates_coded().map_err(|e| rustgis_data::error::ErrorCode::with_context(&e, value))?;
        if let Some(p) = r.path {
            if rustgis_data::raster::is_mosaic_list(Path::new(p)) {
                return Err(format!("{value}: {}", rustgis_data::raster::MOSAIC_TOOL_INPUT_REFUSAL));
            }
            if on_disk(p) {
                return Ok(FileRef::Path(p.to_string()));
            }
        }
        // A preview grid holds only header metadata, never real pixels: refuse a vanished source
        // instead of writing out its 1×1 NaN placeholder as a TIFF.
        if r.header_only {
            return Err(match r.path {
                Some(p) => format!("{value}: its file {p} is no longer there: Reload Data or Repair Data Source first"),
                None => format!("{value}: its file is unavailable: Reload Data or Repair Data Source first"),
            });
        }
        // The parts of a large GeoTIFF the web app read are RustGIS's own: written out below instead.
        if let Some((file_name, bytes)) = r.embedded.filter(|(_, b)| !rustgis_data::raster::cog::Sparse::is_container(b)) {
            // The tools tell formats apart by extension.
            let ext = Path::new(file_name).extension().and_then(|e| e.to_str()).map(safe).unwrap_or_else(|| "tif".into());
            return Ok(job.stage(value, &ext, bytes.to_vec()));
        }
        let bytes = rustgis_data::raster::geotiff::write(r.raster, 0).map_err(|e| format!("{value}: {e}"))?;
        return Ok(job.stage(value, "tif", bytes));
    }
    // A raster given no pixels (still being read, or its read failed: `Inputs` can't tell which):
    // staged as its layer, it would reach the tool as an empty table.
    if inputs.is_raster(value) {
        return Err(format!(
            "{value}: its pixels aren't loaded (still being read, or the read failed): wait, or Reload Data or Repair Data Source first"
        ));
    }
    if let Some(ds) = inputs.dataset(value) {
        if as_table(ds, data) {
            // Written in longitude/latitude, as its columns say: a layer the engine gave held in the
            // run's projected system (#4645) is converted (a copy), one already in it is as it is.
            // A local engineering drawing has no longitude/latitude: written as it is, as before.
            let lonlat = if ds.coord_crs() == Crs::Engineering {
                std::borrow::Cow::Borrowed(ds)
            } else {
                ds.in_lonlat().map_err(|e| format!("{value}: {e}"))?
            };
            let text = rustgis_data::io::to_csv(&lonlat).map_err(|e| format!("{value}: {e}"))?;
            return Ok(job.stage(value, "csv", text.into_bytes()));
        }
        fields.count_left_rings(value, ds, inputs.selection(value))?;
        let (bytes, lost) = vector_bytes(ds, inputs.selection(value), stage_crs, tf, fields)?;
        if lost > 0 {
            job.notes.push(Note::loss(
                LossCode::DroppedGeometry,
                format!("{value}: {lost} features lie outside the working coordinate system and were passed without geometry"),
            ));
        }
        return Ok(job.stage(value, "geojson", bytes));
    }
    if on_disk(value) {
        return Ok(FileRef::Path(value.to_string()));
    }
    Err(format!("there is no layer or file named '{value}'"))
}

/// The names a Raster Calculator expression quotes, each once, in the order they first appear,
/// read as the runner reads them: between `"` when the expression has one, else between `'`.
fn quoted_names(expression: &str) -> Vec<&str> {
    let delimiter = if expression.contains('"') { '"' } else { '\'' };
    let mut names: Vec<&str> = Vec::new();
    for name in expression.split(delimiter).skip(1).step_by(2).map(str::trim) {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// The Raster Calculator's `list` of inputs in the order its `expression` first quotes them,
/// and a notice when they keep their order instead. The runner binds the k-th quoted name to the
/// k-th input whatever that input is called, and RustGIS stages a layer under a file name of its
/// own, so without this a layer's name in the expression reads another layer's cells, silently.
/// A quoted name matches an input by layer name, or, for a file, by its path, file name or name
/// without extension; ASCII case aside, as layers are found by name, with an exact match first.
/// A name that matches none, or an input the expression doesn't use, is refused, unless only
/// files are listed and no name matches any: the runner's own contract (the k-th quoted name is
/// the k-th file) then holds as before, and the notice says which name reads which file.
fn calculator_order<'a>(expression: &str, list: Vec<&'a str>, inputs: &dyn Inputs) -> Result<(Vec<&'a str>, Option<String>), String> {
    let quoted = quoted_names(expression);
    if quoted.is_empty() {
        // The runner says an expression needs a quoted name.
        return Ok((list, None));
    }
    let layer: Vec<bool> = list.iter().map(|n| inputs.raster(n).is_some() || inputs.dataset(n).is_some()).collect();
    let file_parts = |n: &'a str| {
        let p = Path::new(n);
        [p.file_name(), p.file_stem()].into_iter().flatten().filter_map(|part| part.to_str())
    };
    // `whole`: the input's whole name (a layer's, or a file's path); else a file's name or stem.
    let matches = |q: &str, i: usize, same: fn(&str, &str) -> bool, whole: bool| {
        if whole { same(q, list[i]) } else { !layer[i] && file_parts(list[i]).any(|part| same(q, part)) }
    };
    let exact: fn(&str, &str) -> bool = |a, b| a == b;
    let any_case: fn(&str, &str) -> bool = |a, b| a.eq_ignore_ascii_case(b);
    // Exact before any case, and a whole name before a file's name, each pass over every name
    // before the next: a layer `A` isn't taken by `/x/A.tif` listed before it, nor `nir.tif` by
    // `'NIR'` before `'nir'` matches it exactly.
    let passes = [(exact, true), (exact, false), (any_case, true), (any_case, false)];
    // Each quoted name takes the first input it matches that no other name took, so one layer
    // listed twice can be quoted under two names (a path and a file name, say).
    let mut taken = vec![false; list.len()];
    let mut bound: Vec<Option<usize>> = vec![None; quoted.len()];
    for (same, whole) in passes {
        for (k, q) in quoted.iter().enumerate() {
            if bound[k].is_none()
                && let Some(i) = (0..list.len()).find(|&i| !taken[i] && matches(q, i, same, whole))
            {
                taken[i] = true;
                bound[k] = Some(i);
            }
        }
    }
    let order: Vec<&'a str> = bound.iter().flatten().map(|&i| list[i]).collect();
    let missing: Vec<String> = quoted.iter().zip(&bound).filter(|(_, b)| b.is_none()).map(|(q, _)| format!("\"{q}\"")).collect();
    if order.is_empty() && !layer.contains(&true) {
        // By position, one file per name: a file left over, or a name without a file, is refused
        // here, so the notice below names every pair.
        if quoted.len() != list.len() {
            return Err(format!(
                "the expression quotes {} name(s) but {} file(s) are listed: list one file per quoted name, in the order they first appear",
                quoted.len(),
                list.len()
            ));
        }
        let pairs: Vec<String> = quoted.iter().zip(&list).map(|(q, n)| format!("\"{q}\" from {n}")).collect();
        let note =
            format!("no quoted name matches an input file's path or name, so they are read in the order listed: {}", pairs.join(", "));
        return Ok((list, Some(note)));
    }
    if !missing.is_empty() {
        return Err(format!(
            "the expression quotes {} but the inputs are {}: quote each input layer's name, or a file's path or name, as it is listed",
            missing.join(", "),
            list.join("; ")
        ));
    }
    let unused: Vec<&str> = list.iter().zip(&taken).filter(|(_, t)| !**t).map(|(n, _)| *n).collect();
    if !unused.is_empty() {
        return Err(format!("the expression doesn't quote the input(s) {}: list only the layers it uses", unused.join("; ")));
    }
    Ok((order, None))
}

/// Whether `p` names something on disk (never in the browser, which has no file system).
fn on_disk(p: &str) -> bool {
    !cfg!(target_arch = "wasm32") && Path::new(p).exists()
}

/// Table outputs that tool `id` writes as a vector file, refusing a `.csv` path ("Unknown or
/// unsupported vector format", runner 1.8.3, #4247). They are written as GeoJSON and read back as
/// any GeoJSON output is: a table when no row has a geometry. The tools are the ones #4247 ran on
/// runner 1.8.3; the parameter names are from their sources in opengeos/geolibre-rust
/// (`crates/geolibre-tools/src/<tool>.rs`, each written with `write_or_store_layer`). A new runner
/// version may rename or add one: no test here can check these against a real manifest.
fn table_as_geojson(id: &str, name: &str) -> bool {
    matches!(
        (id, name),
        ("observer_points" | "spatially_constrained_multivariate_clustering", "output_table")
            | ("simplify_by_circular_arcs", "output_arcs")
            | (
                "summary_statistics"
                    | "pivot_table"
                    | "summarize_categorical_raster"
                    | "dendrogram"
                    | "dissolve_route_events"
                    | "forest_based_forecast"
                    | "compute_accuracy_for_object_detection",
                "output"
            )
    )
}

/// CSV outputs the 1.8.3 manifest calls generic files (#4525), confirmed by that runner's
/// manifests. Keep this keyed by tool and parameter: neither the category nor description text
/// determines a file format. Only a `file` declaration uses it; explicit kinds still win.
fn file_as_csv(id: &str, name: &str) -> bool {
    matches!(
        (id, name),
        ("calculate_distance_band" | "band_collection_statistics" | "extract_spectra_from_image" | "storage_capacity", "output")
            | ("presence_only_prediction", "report")
    )
}

/// The extension an output of tool `id` is written with. The runner picks a vector output's format
/// by it. GeoJSON, unless `geojson` is false (an input is in a system whose places the runner's
/// GeoJSON moves, [`exact_in_geojson`], or in one not known): then GeoParquet, which holds the
/// numbers as they are, with their system (#4504). Not FlatGeobuf, which the runner writes with one
/// geometry type for features of two, nor GeoPackage, where a field called `fid` is lost.
/// Reproject Vector keeps GeoJSON: it converts to the system asked for without the datum shift and
/// back for the GeoJSON, which cancel out, where its GeoParquet would keep the first.
fn output_ext(id: &str, p: &MetaParam, meta: &Meta, geojson: bool) -> &'static str {
    let has_raster_input = meta.params.iter().any(|q| q.role == Role::Input && q.data == Data::Raster);
    match p.data {
        Data::Raster => "tif",
        Data::Vector if geojson || id == REPROJECT_VECTOR => "geojson",
        Data::Vector => "parquet",
        Data::Table if table_as_geojson(id, &p.name) => "geojson",
        Data::Table => "csv",
        Data::Lidar => "las",
        Data::Text => "txt",
        Data::Json => "json",
        Data::File if file_as_csv(id, &p.name) => "csv",
        _ if p.name.contains("html") => "html",
        _ if p.name.contains("csv") => "csv",
        _ if p.name.contains("json") => "json",
        _ if matches!(meta.category.as_str(), "Raster" | "Terrain" | "Hydrology") || has_raster_input => "tif",
        _ => "geojson",
    }
}

/// A number as JSON, whole numbers as integers: the runner reads `--n=3.0` as a float, which a
/// tool expecting an integer (a filter size, a count) rejects.
fn number(n: f64) -> Value {
    if n.fract() == 0.0 && n.abs() < 9.0e15 { json!(n as i64) } else { json!(n) }
}

/// A form value as the JSON the tool expects (the form sends text).
fn option_value(v: &Value, data: Data) -> Value {
    match (v.as_str().map(str::trim), data) {
        (Some("true"), Data::Bool) => Value::Bool(true),
        (Some("false"), Data::Bool) => Value::Bool(false),
        (Some(s), Data::Number) => s.parse::<f64>().ok().filter(|n| n.is_finite()).map(number).unwrap_or_else(|| v.clone()),
        (None, Data::Number) => v.as_f64().filter(|n| n.is_finite()).map(number).unwrap_or_else(|| v.clone()),
        _ => v.clone(),
    }
}

/// Whether option value `v` is the manifest's default `d`. The form sends text, so a default that
/// isn't text on a field shown as text comes back as its JSON (`[255,255,255,255]`, `false`).
fn is_default(v: &Value, d: &Value, data: Data) -> bool {
    option_value(d, data) == *v || (!d.is_string() && json_text(v).as_ref() == Some(d))
}

/// The JSON a text value spells (`"[255,255,255,255]"` gives the list), if it is text and reads.
fn json_text(v: &Value) -> Option<Value> {
    v.as_str().and_then(|t| serde_json::from_str(t).ok())
}

/// Immutable manifest metadata paired with one published analysis schema.
#[derive(Clone)]
pub struct ResolvedTool {
    spec: &'static ToolSpec,
    meta: Meta,
}
impl ResolvedTool {
    /// Pairs a published analysis schema with metadata from that exact manifest load.
    pub fn capture(spec: &'static ToolSpec) -> Result<Self, String> {
        let id = spec.id.strip_prefix(PREFIX).ok_or("not a GeoLibre tool")?;
        let meta =
            META.lock().ok().and_then(|m| m.as_ref().and_then(|m| m.get(id)).cloned()).ok_or("the GeoLibre metadata is unavailable")?;
        if !std::ptr::eq(meta.schema, spec.params) {
            return Err("the GeoLibre metadata and analysis schema belong to different loads".into());
        }
        let pinned = Self { spec, meta };
        pinned.check()?;
        Ok(pinned)
    }
    /// Rejects a withdrawn or replaced schema before inputs or runner arguments are prepared.
    pub fn check(&self) -> Result<(), String> {
        if !rustgis_analysis::published_external_tools_of(SOURCE).iter().any(|spec| std::ptr::eq(spec, self.spec)) {
            return Err("the GeoLibre tool schema was reloaded".into());
        }
        Ok(())
    }
    /// The argument for a folder of results RustGIS cannot keep, for the tool form to explain.
    pub fn output_folder(&self) -> Option<&'static str> {
        self.meta.output_folder
    }
    /// Preparation uses captured metadata, never another lookup by tool name.
    /// Uses captured manifest metadata to prepare arguments; does not resolve the tool by name.
    pub fn prepare(&self, inputs: &dyn Inputs, params: &Value) -> Result<Job, String> {
        self.check()?;
        prepare_with(self.spec, &self.meta, inputs, params)
    }
}

/// Prepares a run of `spec` (a GeoLibre tool) on the map's layers, with `params` already
/// resolved (defaults filled, required ones present: see `rustgis_analysis::resolve_params`).
pub fn prepare(spec: &ToolSpec, inputs: &dyn Inputs, params: &Value) -> Result<Job, String> {
    let id = spec.id.strip_prefix(PREFIX).ok_or("not a GeoLibre tool")?;
    let meta =
        META.lock().ok().and_then(|m| m.as_ref().and_then(|m| m.get(id)).cloned()).ok_or_else(|| format!("{}: unknown tool", spec.name))?;
    prepare_with(spec, &meta, inputs, params)
}

/// The value `params` gives the input `name`, unless it gives none.
fn value_of<'a>(params: &'a Value, name: &str) -> Option<&'a Value> {
    params.get(name).filter(|v| !v.is_null() && v.as_str() != Some(""))
}

/// The names `params` gives the inputs of a tool, in order: each a layer's, or a file's path,
/// which [`prepare`] stages.
fn input_names<'a>(meta: &Meta, params: &'a Value) -> Result<Vec<&'a str>, String> {
    let mut names = Vec::new();
    for p in meta.params.iter().filter(|p| p.role == Role::Input) {
        names.extend(value_of(params, &p.name).map(rustgis_analysis::layer_list).transpose()?.unwrap_or_default());
    }
    Ok(names)
}

/// The names [`prepare`] would stage for `spec` (a GeoLibre tool) from `params`, read as it reads
/// them: a layer's name stages that layer's file by its path. An error where it would refuse them,
/// and for a tool whose metadata isn't of the load `spec` came from (as [`ResolvedTool::capture`]),
/// which could list other inputs.
pub fn staged_names<'a>(spec: &ToolSpec, params: &'a Value) -> Result<Vec<&'a str>, String> {
    let id = spec.id.strip_prefix(PREFIX).ok_or("not a GeoLibre tool")?;
    let meta = META.lock().ok().and_then(|m| m.as_ref().and_then(|m| m.get(id)).cloned()).ok_or("the GeoLibre metadata is unavailable")?;
    if !std::ptr::eq(meta.schema, spec.params) {
        return Err("the GeoLibre metadata and analysis schema belong to different loads".into());
    }
    input_names(&meta, params)
}

/// Validates input name lists before choosing a CRS or staging files, preserving their order.
fn prepare_with(spec: &ToolSpec, meta: &Meta, inputs: &dyn Inputs, params: &Value) -> Result<Job, String> {
    let id = spec.id.strip_prefix(PREFIX).ok_or("not a GeoLibre tool")?;
    // Only files directly in the working folder come back. A tool that writes a subfolder would
    // report success and lose every file in it when the working folder is removed.
    if let Some(flag) = meta.output_folder {
        return Err(format!(
            "RustGIS can't keep output folders. To save the files from {}, run `geolibre {id}` with `--{flag}`.",
            spec.name
        ));
    }
    // It labels the numbers it is given with another system, and a map layer's are mostly not its
    // own: they are staged in a working system (a UTM zone), or in the layers' own where they are
    // all held in one ([`own_system`]). So it would move the layer, not label it (#4193), and
    // where it wouldn't, Define Projection is still the tool that labels a layer. Refused before
    // anything is staged; the built-in Define Projection labels the layer's own numbers. A file
    // named by its path is passed as it is, so its own numbers are labelled, as before.
    if id == ASSIGN_PROJECTION_VECTOR {
        let names = input_names(meta, params)?;
        // A raster layer is held with an empty feature dataset, so it was refused as a vector
        // layer is, and pointed to Define Projection, which refuses rasters (#4596). It is the
        // wrong kind of input, refused as staging refuses a raster for vector data (#4242), and
        // Assign Projection Raster is the tool that labels a raster.
        if let Some(raster) = names.iter().find(|n| inputs.is_raster(n)) {
            return Err(format!(
                "{}: '{raster}' is a raster layer, and this tool takes vector data; use Assign Projection Raster for a raster",
                spec.name
            ));
        }
        if names.into_iter().any(|n| inputs.dataset(n).is_some()) {
            return Err(format!(
                "{}: RustGIS stages the layer in a working system, not in its own coordinates, so this tool would label the wrong numbers and move the layer; use Define Projection (`layer.defineProjection` with \"layer\" and \"crs\"), which keeps the layer's own numbers and gives them the system",
                spec.name
            ));
        }
    }
    let value_of = |name: &str| value_of(params, name);
    let names = rustgis_analysis::layer_list;

    // Rasters set the coordinate system; otherwise the layers' own ([`own_system`]) or the UTM zone
    // of the layers staged as features
    // (longitude/latitude for a tool that reads it, [`takes_lonlat`]).
    // A layer written as a table keeps longitude/latitude, so it takes no part.
    let mut raster_crs = Vec::new();
    let mut vector_extents = Vec::new();
    // The system each vector input is held in ([`own_system`]).
    let mut held_systems = Vec::new();
    // What is staged of each: its selection, else the whole layer. The zone is chosen around whole
    // layers, as before; how far the data reach from its meridian is measured over what is staged.
    let mut staged_extents = Vec::new();
    // The system each input that holds places is in: a layer staged as features is in the working
    // one, chosen below.
    let mut systems = Vec::new();
    for p in meta.params.iter().filter(|p| p.role == Role::Input) {
        for n in value_of(&p.name).map(names).transpose()?.unwrap_or_default() {
            if let Some(r) = inputs.raster(n) {
                raster_crs.push(r.raster.crs);
                systems.push(Some(r.raster.crs));
            } else if let Some(ds) = inputs.dataset(n).filter(|ds| !as_table(ds, p.data)) {
                let whole = ds.lonlat_extent();
                let rows = inputs.selection(n);
                staged_extents.push(if rows.is_empty() {
                    whole
                } else {
                    // A selection's box, a Cancel looked for every 256 rows: it grows with the
                    // selection. Natively `prepare` runs in `gp.run`'s background job, under the
                    // control this reads; in the browser (one thread) it finds none and goes on.
                    let mut e = Extent::EMPTY;
                    for chunk in rows.chunks(256) {
                        rustgis_data::progress::check().map_err(|e| format!("{n}: {e}"))?;
                        e = e.union(&ds.lonlat_extent_of(chunk.iter().filter_map(|&r| ds.features.geometry(r))));
                    }
                    e
                });
                vector_extents.push(whole);
                // A layer with no geometry holds no places: it takes no part, as in the engine's
                // `geolibre_held_system`.
                if ds.features.rows().any(|f| f.has_geometry()) {
                    held_systems.push(ds.coord_crs());
                }
            } else if inputs.dataset(n).is_none() && !matches!(p.data, Data::Table | Data::Text | Data::Json) && on_disk(n) {
                systems.push(path_crs(n));
            }
        }
    }
    // A tool that reads longitude/latitude gets its layers so, whatever their extent (#4505). An
    // input in another system, a raster layer or a file named by its path (passed as it is), would
    // meet them in two systems, so it is refused.
    let lonlat = takes_lonlat(id, params) && !vector_extents.is_empty();
    if lonlat && let Some(other) = systems.iter().flatten().find(|c| **c != Crs::LonLat) {
        return Err(format!(
            "{}: this tool reads its vector input as longitude/latitude, so its layers are staged in WGS 84, and another input is in {}; run it without that input, or with it in WGS 84 longitude/latitude",
            spec.name,
            other.label()
        ));
    }
    let crs = if lonlat { Crs::LonLat } else { working_crs(&raster_crs, &vector_extents, &held_systems) };
    let held_own = !lonlat && raster_crs.is_empty() && own_system(&held_systems, &vector_extents) == Some(crs);
    if !vector_extents.is_empty() {
        systems.push(Some(crs));
    }
    // Files given by a parameter that isn't declared as an input: one (Route Recalibrate's routes), or
    // a list of them (Build Seamlines' rasters).
    for p in meta.params.iter().filter(|p| p.role == Role::Option) {
        let Some(Value::String(given)) = value_of(&p.name) else { continue };
        let paths = if on_disk(given) { vec![given.as_str()] } else { given.split([';', ',']).map(str::trim).collect() };
        systems.extend(paths.into_iter().filter(|n| holds_places(n) && on_disk(n)).map(path_crs));
    }
    if let Some(told) = told_crs(id, value_of("epsg")).map_err(|e| format!("{}: {e}", spec.name))? {
        if id == "assign_projection_vector" {
            systems.clear();
        }
        systems.push(told);
    }
    let own = systems.first().copied().flatten().filter(|c| systems.iter().all(|s| *s == Some(*c)));
    // A raster's system with no EPSG code can't be declared in the GeoJSON, which would say EPSG:0, a
    // system the runner refuses (#5030). The vector layers go in longitude/latitude instead, which
    // the runner reprojects to the raster's WKT itself, where that system's datum has no shift from
    // WGS 84 over the staged data; else the run is refused, not staged where the runner might
    // misplace it. `job.crs` keeps the raster's system so outputs without a `.prj` still read back
    // in it even when `job.own` is `None`.
    let stage_crs = match crs {
        Crs::Custom(_) if !vector_extents.is_empty() => {
            let e = staged_extents.iter().fold(Extent::EMPTY, |a, b| a.union(b));
            if !e.is_empty() && !unshifted_custom(crs, &e) {
                return Err(format!(
                    "{}: the raster's coordinate system ({}) has no EPSG code, and RustGIS can't confirm its datum is WGS 84's where the data are, so the map's vector layers can't be handed to the tool in it; project the raster to a system with an EPSG code first (Project Raster)",
                    spec.name,
                    crs.label()
                ));
            }
            Crs::LonLat
        }
        c => c,
    };
    let geojson = systems.iter().all(|s| s.is_some_and(exact_in_geojson));
    let tf = stage_crs.transformer()?;
    // Refused here, before anything is staged or run, on every path: `gp.run` natively and the
    // browser's `external_start` both prepare through this. Reproject Vector converts rather than
    // measures, so it isn't refused.
    // Longitude/latitude for a tool that reads it is the input it takes, not a fallback to say.
    let staging = if raster_crs.is_empty() && !lonlat {
        let e = staged_extents.iter().fold(Extent::EMPTY, |a, b| a.union(b));
        staging_note(crs, &e, &tf, id != REPROJECT_VECTOR, held_own)
            .map_err(|e| format!("{}: {e}", spec.name))?
            .map(|n| n.prefixed(spec.name))
    } else {
        None
    };
    let mut job = Job {
        tool: id.to_string(),
        name: spec.name.to_string(),
        files: Vec::new(),
        args: Vec::new(),
        outputs: Vec::new(),
        tables: inputs.table_names(),
        crs,
        own,
        first: None,
        notes: Vec::new(),
        staging,
    };
    // It keeps GeoJSON ([`output_ext`]), and its input is looked at when it is a file whose datum
    // shift the runner may leave out (not WGS 84 longitude/latitude or a WGS 84 UTM zone).
    let on_wgs84 = systems.iter().all(|s| s.is_some_and(|c| exact_in_geojson(c) || is_wgs84_utm(c)));
    if id == REPROJECT_VECTOR
        && !on_wgs84
        && let Some(path) = value_of("input").and_then(Value::as_str).filter(|n| inputs.dataset(n).is_none() && on_disk(n))
    {
        match first_place(path) {
            Ok(first) => job.first = first,
            Err(_) => job.notes.push(Note::loss(
                LossCode::ApproximatedDatum,
                format!(
                    "{}: RustGIS can't tell whether the runner converts this file with its datum shift, so places may be tens of metres off: {REPROJECT_A_LAYER}",
                    spec.name
                ),
            )),
        }
    }

    let n_outputs = meta.params.iter().filter(|p| p.role == Role::Output).count();
    let given = if meta.names_outputs { output_name(spec, params, &mut job.notes)? } else { None };
    let base = given.as_deref().unwrap_or(spec.name);
    let (mut renamed, mut shortened) = (Vec::new(), false);
    let mut fields = InputFields::default();
    for p in &meta.params {
        match p.role {
            Role::Input => {
                let Some(v) = value_of(&p.name) else { continue };
                let mut list = names(v)?;
                if id == CALCULATOR
                    && p.name == "inputs"
                    && let Some(expression) = params.get("expression").and_then(Value::as_str)
                {
                    let (order, note) = calculator_order(expression, list, inputs).map_err(|e| format!("{}: {e}", spec.name))?;
                    list = order;
                    job.notes.extend(note.map(|n| Note::plain(format!("{}: {n}", spec.name))));
                }
                let files = list
                    .into_iter()
                    .map(|n| stage(inputs, n, p.data, stage_crs, &tf, &mut job, &mut fields))
                    .collect::<Result<Vec<_>, _>>()?;
                if !files.is_empty() {
                    job.args.push((p.name.clone(), Arg::Files(files)));
                }
            }
            Role::Output => {
                let file = format!("{}.{}", safe(&p.name), output_ext(id, p, meta, geojson));
                job.args.push((p.name.clone(), Arg::Files(vec![FileRef::Work(file.clone())])));
                // Each output's own name after the one given, kept whole within the limit.
                let suffix = if n_outputs > 1 { format!(" {}", label_of(&p.name).to_lowercase()) } else { String::new() };
                let room = MAX_OUTPUT_NAME.saturating_sub(suffix.chars().count());
                shortened |= given.is_some() && base.chars().count() > room;
                let name: String = base.chars().take(room).chain(suffix.chars()).collect();
                // A name a layer, a table or an earlier output of this run has gets a number, so two
                // runs don't give two layers of one name. Said when it was the name given.
                let taken = |n: &str| {
                    inputs.dataset(n).is_some()
                        || inputs.raster(n).is_some()
                        || job.tables.iter().chain(job.outputs.iter().map(|(_, o)| o)).any(|o| o.eq_ignore_ascii_case(n))
                };
                let free = numbered(base, &suffix, taken);
                if given.is_some() && free != name {
                    renamed.push(format!("'{name}' is now '{free}'"));
                }
                job.outputs.push((file, free));
            }
            Role::Option => {
                let Some(raw) = value_of(&p.name) else { continue };
                // The report's JSON object goes as given; any other text names PCA's report
                // table. Approvals tell the two apart the same way.
                if id == "inverse_pca"
                    && p.name == "pca_report"
                    && let Some(text) = raw.as_str()
                {
                    let trimmed = text.trim();
                    let report = if serde_json::from_str::<serde_json::Map<String, Value>>(trimmed).is_ok() {
                        text.to_string()
                    } else {
                        pca_report_of(inputs, trimmed).map_err(|e| format!("{}: {e}", spec.name))?
                    };
                    #[cfg(not(target_arch = "wasm32"))]
                    if report.len() > MAX_PCA_REPORT_ARG {
                        return Err(pca_report_too_large(spec.name, report.len()));
                    }
                    job.args.push((p.name.clone(), Arg::Value(Value::String(report))));
                    continue;
                }
                let v = if let Value::Array(items) = raw {
                    if p.default.as_ref().is_some_and(|d| is_default(raw, d, p.data)) {
                        continue;
                    }
                    if p.field_names {
                        Value::String(field_names_arg(spec.name, &p.name, items)?)
                    } else if matches!(p.default, Some(Value::Array(_))) {
                        // A list the manifest itself gives as the default (a colour's RGBA) goes
                        // through as before.
                        option_value(raw, p.data)
                    } else if p.text && items.iter().any(|i| i.is_array() || i.is_object()) {
                        // Lists of lists or of objects (the matrix of `pairwise_comparison_weights`)
                        // have no comma-separated form: the runner reads them as JSON text.
                        option_value(raw, p.data)
                    } else {
                        return Err(format!(
                            "{}: '{}' takes its value as text, not a list: give one string, with several values separated by commas where the tool takes them",
                            spec.name, p.name
                        ));
                    }
                } else {
                    option_value(raw, p.data)
                };
                // A value left at the manifest's default isn't passed: the runner then uses its
                // own default, as when it runs alone. They can differ: `fill_depressions` lists
                // a `flat_increment` of 0.0001 but, without one, picks a far smaller step that
                // keeps flats draining (#237).
                if p.default.as_ref().is_some_and(|d| is_default(&v, d, p.data)) {
                    continue;
                }
                #[cfg(not(target_arch = "wasm32"))]
                if id == "inverse_pca" && p.name == "pca_report" {
                    let bytes = match &v {
                        Value::String(s) => s.len(),
                        other => other.to_string().len(),
                    };
                    if bytes > MAX_PCA_REPORT_ARG {
                        return Err(pca_report_too_large(spec.name, bytes));
                    }
                }
                job.args.push((p.name.clone(), Arg::Value(v)));
            }
        }
    }
    if id == "principal_component_analysis" {
        const SUFFIX: &str = " report";
        let room = MAX_OUTPUT_NAME.saturating_sub(SUFFIX.len());
        shortened |= given.is_some() && base.chars().count() > room;
        let name: String = base.chars().take(room).chain(SUFFIX.chars()).collect();
        let taken = |n: &str| {
            inputs.dataset(n).is_some()
                || inputs.raster(n).is_some()
                || job.tables.iter().chain(job.outputs.iter().map(|(_, o)| o)).any(|o| o.eq_ignore_ascii_case(n))
        };
        let free = numbered(base, SUFFIX, taken);
        if given.is_some() && free != name {
            renamed.push(format!("'{name}' is now '{free}'"));
        }
        job.outputs.push((PCA_REPORT.to_string(), free));
    }
    // One notice per kind, with a count.
    let ring_side = fields.ring_side_note(spec.name);
    job.notes.extend(fields.changes.geojson_note(spec.name));
    job.notes.extend(ring_side);
    if !renamed.is_empty() {
        job.notes.push(Note::plain(format!(
            "{}: {} output name(s) in use already, so numbered: {}",
            spec.name,
            renamed.len(),
            renamed.join(", ")
        )));
    }
    if shortened {
        job.notes.push(Note::plain(format!(
            "{}: the output name is cut to fit each output's own name within {MAX_OUTPUT_NAME} characters",
            spec.name
        )));
    }
    Ok(job)
}

/// Joins a JSON array of field names for a [`ParamKind::FieldNames`] option with the runner's
/// comma separator, refusing empty lists and non-string or blank entries (#4519).
fn field_names_arg(tool: &str, name: &str, items: &[Value]) -> Result<String, String> {
    let err = || format!("{tool}: '{name}' takes field names: a list of strings, or one string separated by commas");
    if items.is_empty() {
        return Err(err());
    }
    let mut names = Vec::with_capacity(items.len());
    for item in items {
        let Some(field) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            return Err(err());
        };
        // The runner splits the joined list at `,` (and inputs at `;`), so such a name would run
        // as two fields; the UI refuses these for field names too.
        if field.contains([',', ';']) {
            return Err(format!(
                "{tool}: '{name}' field '{field}' has a comma or semicolon, which the tool reads as a separator between field names"
            ));
        }
        names.push(field);
    }
    Ok(names.join(","))
}

/// The layer name given in [`OUTPUT`], trimmed, or `None` for the tool's own name. Cut to
/// [`MAX_OUTPUT_NAME`] characters, which is said.
fn output_name(spec: &ToolSpec, params: &Value, notes: &mut Vec<Note>) -> Result<Option<String>, String> {
    let name = match params.get(OUTPUT) {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::String(s)) => s.trim(),
        Some(_) => return Err(format!("{}: '{OUTPUT}' is the new layer's name and must be text", spec.name)),
    };
    if name.is_empty() {
        return Ok(None);
    }
    let n = name.chars().count();
    if n > MAX_OUTPUT_NAME {
        // Plain: the layer's name is the tool's own naming, not data a file or layer holds, and the
        // fix for a cut (a format that holds more text) isn't one for a name.
        notes.push(Note::plain(format!("{}: the output name is cut from {n} to {MAX_OUTPUT_NAME} characters", spec.name)));
    }
    Ok(Some(name.chars().take(MAX_OUTPUT_NAME).collect()))
}

/// `base` with `suffix` (one output's own name) after it, or, while `taken` claims that, the
/// first with ` 2`, ` 3`… after the suffix that it doesn't. Each fits [`MAX_OUTPUT_NAME`]
/// characters by cutting `base` first; when the suffix (with any counter) alone exceeds
/// [`MAX_OUTPUT_NAME`], its trailing [`MAX_OUTPUT_NAME`] characters are kept.
fn numbered(base: &str, suffix: &str, taken: impl Fn(&str) -> bool) -> String {
    let fit = |tail: &str| -> String {
        let tail_len = tail.chars().count();
        if tail_len > MAX_OUTPUT_NAME {
            return tail.chars().skip(tail_len - MAX_OUTPUT_NAME).collect();
        }
        let room = MAX_OUTPUT_NAME - tail_len;
        base.chars().take(room).chain(tail.chars()).collect()
    };
    let mut name = fit(suffix);
    let mut k = 1u64;
    while taken(&name) {
        k += 1;
        name = fit(&format!("{suffix} {k}"));
    }
    name
}

/// Coordinates that can't be longitude/latitude (a tool kept the working coordinate system).
fn looks_projected(ds: &Dataset) -> bool {
    ds.extent().beyond_lonlat()
}

/// `bytes` without a byte-order mark, when they start as a JSON object (after white space) rather
/// than with a TIFF's signature (which never starts with `{`).
fn json_not_tiff(bytes: &[u8]) -> Option<&[u8]> {
    let json = bytes.strip_prefix("\u{feff}".as_bytes()).unwrap_or(bytes);
    (json.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'{')).then_some(json)
}

/// Where a JSON document is, for [`non_finite_at`]: in a string (and just after its `\`), and the
/// byte before.
#[derive(Default)]
struct JsonScan {
    in_string: bool,
    escaped: bool,
    before: u8,
}

/// The length of the bare `NaN`, `-NaN`, `inf`, `-inf`, `Infinity` or `-Infinity` value that
/// `rest` starts with, stepping `scan` over it (or over its first byte when there is none). Only
/// whole words outside strings count: a name or text that says `NaN` stays.
fn non_finite_at(scan: &mut JsonScan, rest: &[u8]) -> Option<usize> {
    const WORDS: [&[u8]; 6] = [b"-Infinity", b"Infinity", b"-inf", b"inf", b"-NaN", b"NaN"];
    let part = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'.';
    let &b = rest.first()?;
    let mut word = None;
    if scan.in_string {
        if scan.escaped {
            scan.escaped = false;
        } else if b == b'\\' {
            scan.escaped = true;
        } else if b == b'"' {
            scan.in_string = false;
        }
    } else if b == b'"' {
        scan.in_string = true;
    } else if !part(scan.before) {
        word = WORDS.iter().find(|w| rest.starts_with(w) && !rest.get(w.len()).copied().is_some_and(part)).map(|w| w.len());
    }
    scan.before = rest.get(word.unwrap_or(1) - 1).copied().unwrap_or(b);
    word
}

/// Rewrites `json` in place with each bare non-finite value ([`non_finite_at`]) as `null`, and says
/// how many there were: 0, leaving it as it was, when there is none (or no room for the byte `null`
/// adds to each `NaN` and `inf`). No second copy of the file is kept: the buffer grows by those
/// bytes (which may move it once, as any growing buffer), the file is moved along by them, then
/// written back from the start. Each pass is a step of the progress, its bytes counted once a MiB
/// ([`CANCEL_EVERY`]), when Cancel is looked at too: stopped while counting, the file is left as it
/// was; while writing it back, it is left half-written, not to be read.
fn non_finite_as_null(json: &mut Vec<u8>) -> rustgis_data::Result<usize> {
    let (mut count, mut grow, mut i, mut counted) = (0, 0, 0, 0);
    let mut scan = JsonScan::default();
    rustgis_data::progress::begin(json.len());
    while let Some(rest) = json.get(i..).filter(|r| !r.is_empty()) {
        if i == 0 || i >= counted + CANCEL_EVERY {
            rustgis_data::progress::step(i - counted)?;
            counted = i;
        }
        let n = non_finite_at(&mut scan, rest);
        count += usize::from(n.is_some());
        grow += usize::from(n == Some(3));
        i += n.unwrap_or(1);
    }
    // Exactly: room to spare would be another copy's worth for a file that fills its buffer.
    if count == 0 || json.try_reserve_exact(grow).is_err() {
        return Ok(0);
    }
    let len = json.len();
    json.resize(len + grow, 0);
    json.copy_within(..len, grow);
    // What is written back never passes what is still to be read: each word adds at most one of
    // the `grow` bytes the file was moved along by. The text between words is written back a run
    // at a time, from `kept`.
    let (mut read, mut kept, mut written, mut counted) = (grow, grow, 0, grow);
    let mut scan = JsonScan::default();
    rustgis_data::progress::begin(len);
    while let Some(rest) = json.get(read..).filter(|r| !r.is_empty()) {
        if read == grow || read >= counted + CANCEL_EVERY {
            rustgis_data::progress::step(read - counted)?;
            counted = read;
        }
        let Some(n) = non_finite_at(&mut scan, rest) else {
            read += 1;
            continue;
        };
        json.copy_within(kept..read, written);
        written += read - kept;
        let Some(word) = json.get_mut(written..written + 4) else { return Ok(0) };
        word.copy_from_slice(b"null");
        (read, kept, written) = (read + n, read + n, written + 4);
    }
    json.copy_within(kept..read, written);
    json.truncate(written + read - kept);
    Ok(count)
}

/// How many bytes of a file [`non_finite_as_null`] goes over between its looks at Cancel.
const CANCEL_EVERY: usize = 1 << 20;

/// A JSON object (after white space; [`json_not_tiff`] has left out a byte-order mark) whose own
/// `type` ([`own_type`]) is one of GeoJSON's (a feature collection, a feature or a geometry),
/// TopoJSON's or CityJSON's, which RustGIS reads as layers. Whether the document parses doesn't
/// matter: GeoJSON cut short while it was written is read, so the reader's error is shown rather
/// than its text. Anything else is a report: a list, plain text, or an object with no `type`, with
/// a `type` that isn't text, or with another one.
fn is_geojson(json: &[u8]) -> bool {
    const TYPES: [&str; 11] = [
        "FeatureCollection",
        "Topology",
        "CityJSON",
        "Feature",
        "Point",
        "MultiPoint",
        "LineString",
        "MultiLineString",
        "Polygon",
        "MultiPolygon",
        "GeometryCollection",
    ];
    json.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'{') && own_type(json).is_some_and(|t| TYPES.contains(&t.as_str()))
}

/// The `type` member of the JSON object `json` starts with, when its value is a string: among the
/// object's own members, wherever it comes (after a `crs`, after the features), not one nested in
/// them; names and values with their escapes decoded (`"\u0074ype"` is `"type"`). The first `type`
/// counts, should there be two. One pass, stopping at the `type` or at the object's end, and the
/// same whether the document is whole or cut short.
fn own_type(json: &[u8]) -> Option<String> {
    /// What the last of the object's own tokens was, as far as finding `"type": "…"` goes.
    #[derive(PartialEq)]
    enum Last {
        Other,
        TypeName,
        TypeColon,
    }
    let (mut depth, mut i, mut last) = (0usize, 0usize, Last::Other);
    while let Some(&b) = json.get(i) {
        match b {
            b'"' => {
                let (text, next) = json_string(json, i + 1, depth == 1);
                i = next;
                if depth == 1 {
                    if last == Last::TypeColon {
                        return text;
                    }
                    last = if text.as_deref() == Some("type") { Last::TypeName } else { Last::Other };
                }
                continue;
            }
            b'{' | b'[' => {
                depth += 1;
                if depth == 2 {
                    last = Last::Other;
                }
            }
            b'}' | b']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return None;
                }
            }
            b':' if depth == 1 => last = if last == Last::TypeName { Last::TypeColon } else { Last::Other },
            _ if b.is_ascii_whitespace() => {}
            _ if depth == 1 => last = Last::Other,
            _ => {}
        }
        i += 1;
    }
    None
}

/// The JSON string whose text starts at `json[start]` (after its opening quote), its escapes
/// decoded when `decode` (else `None`, only skipped), and where after its closing quote the
/// document goes on (its end, when it is cut short inside the string).
fn json_string(json: &[u8], start: usize, decode: bool) -> (Option<String>, usize) {
    let mut out = Vec::new();
    let mut i = start;
    while let Some(&b) = json.get(i) {
        match b {
            b'"' => return (decode.then(|| String::from_utf8_lossy(&out).into_owned()), i + 1),
            b'\\' => {
                let Some(&e) = json.get(i + 1) else { break };
                i += 2;
                if !decode {
                    continue;
                }
                match e {
                    b'u' => {
                        let hex = |at: usize| {
                            json.get(at..at + 4)
                                .filter(|h| h.iter().all(u8::is_ascii_hexdigit))
                                .and_then(|h| std::str::from_utf8(h).ok())
                                .and_then(|h| u32::from_str_radix(h, 16).ok())
                        };
                        let Some(mut code) = hex(i) else { continue };
                        i += 4;
                        // A pair of surrogates is one character.
                        if (0xD800..0xDC00).contains(&code)
                            && json.get(i..i + 2) == Some(b"\\u".as_slice())
                            && let Some(low) = hex(i + 2).filter(|l| (0xDC00..0xE000).contains(l))
                        {
                            code = 0x10000 + ((code - 0xD800) << 10) + (low - 0xDC00);
                            i += 6;
                        }
                        let c = char::from_u32(code).unwrap_or(char::REPLACEMENT_CHARACTER);
                        out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
                    }
                    b'n' => out.push(b'\n'),
                    b't' => out.push(b'\t'),
                    b'r' => out.push(b'\r'),
                    b'b' => out.push(0x08),
                    b'f' => out.push(0x0C),
                    other => out.push(other),
                }
                continue;
            }
            _ => {
                if decode {
                    out.push(b);
                }
            }
        }
        i += 1;
    }
    (decode.then(|| String::from_utf8_lossy(&out).into_owned()), json.len())
}

/// The EPSG code a run asked its vector output to be in: Reproject Vector's `epsg` (#4164).
fn asked_epsg(job: &Job) -> Option<u64> {
    if job.tool != REPROJECT_VECTOR {
        return None;
    }
    job.args.iter().find_map(|(k, a)| match a {
        Arg::Value(v) if k == "epsg" => v.as_u64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())),
        _ => None,
    })
}

/// Holds a vector output read back in longitude/latitude in the system its run asked for
/// ([`asked_epsg`]), so its exports and `.prj` default to that system, as a layer read from a file
/// in it does (#4164). The runner does reproject to it, but writes the GeoJSON RustGIS asks for in
/// longitude/latitude, as RFC 7946 has it, so the file no longer says it. Positions are converted
/// back from longitude/latitude by RustGIS. Where RustGIS doesn't know the code, or a place can't
/// be held in it, the layer stays in longitude/latitude, and that is a loss.
fn hold_as_asked(ds: &mut Dataset, layer_name: &str, job: &Job, losses: &mut Vec<LossMessage>) {
    let Some(code) = asked_epsg(job) else { return };
    // An output that says its system is held in it as read; one with no geometry is a table.
    if ds.coord_crs() != Crs::LonLat || ds.features.rows().all(|f| !f.has_geometry()) {
        return;
    }
    // The number read as the coordinate system boxes read one: EPSG's, else ESRI's (102003).
    let (asked, why) = match Crs::parse(&code.to_string()) {
        Ok(Crs::LonLat) => return,
        Ok(crs) => match ds.hold_as(crs, Some(crs)) {
            Ok(()) => return,
            Err(e) => (crs.label(), format!("it can't be held there ({})", e.strip_prefix(&format!("{layer_name}: ")).unwrap_or(&e))),
        },
        Err(_) => (format!("EPSG:{code}"), "RustGIS doesn't know that system".to_string()),
    };
    losses.push(LossMessage {
        code: LossCode::DroppedCrsName,
        text: format!(
            "{layer_name}: kept in WGS 84 longitude/latitude, not {asked} as asked: the runner writes its output in longitude/latitude, and {why}; `share.exportLayer` with \"crs\" writes it in another system"
        ),
    });
}

/// The coordinate system a GeoParquet's metadata gives, as written. The runner writes one for a layer
/// that has it: a tool that drops its input's system (Non-Maximum Suppression) leaves none, which the
/// format reads as longitude/latitude.
fn parquet_said_crs(bytes: &[u8]) -> Option<Value> {
    const KEY: &[u8] = b"geo";
    // The file ends with its metadata, the metadata's length in 4 bytes, and `PAR1`.
    let end = bytes.len().checked_sub(8)?;
    let length = bytes.get(end..end + 4)?.iter().rev().fold(0usize, |n, &b| (n << 8) | usize::from(b));
    let metadata = bytes.get(end.saturating_sub(length)..end)?;
    // The `geo` entry: its key, then its value after the value's length, in a few bytes.
    let mut geo = metadata.windows(KEY.len()).enumerate().filter(|(_, w)| *w == KEY).filter_map(|(at, _)| {
        let value = metadata.get(at + KEY.len()..)?;
        let start = value.iter().take(8).position(|&b| b == b'{')?;
        serde_json::Deserializer::from_slice(value.get(start..)?).into_iter::<Value>().next()?.ok()
    });
    geo.find_map(|geo| geo.get("columns")?.get(geo.get("primary_column")?.as_str()?)?.get("crs").cloned())
}

/// The system a GeoParquet output's numbers are in, where it isn't the one `ds` was read in. The
/// runner writes a system by its EPSG code, and one without a code by its WKT, which the reader
/// doesn't take (`assumed`): then it is the inputs' own, or the WKT's where that isn't known; so it
/// is where the file gives none (`said`) and its numbers can be in it. It also takes some `.prj`
/// files for a system of the same projection on another datum (ED50 / UTM zone 32N for EPSG:2077):
/// so it is when the same numbers lie near in both, but not at the same place, unless the run was
/// given that code (Assign Projection Vector). With the loss to say, where the file doesn't confirm
/// the system.
fn parquet_crs(ds: &Dataset, assumed: bool, said: Option<&Value>, job: &Job) -> Option<(Crs, Option<(LossCode, String)>)> {
    /// Apart by less, the two are one system; by more, the tool did convert the numbers.
    const DATUMS_APART: std::ops::Range<f64> = 0.01..2000.0;
    /// The WKT the runner writes of the inputs' system, without its shift and perhaps with another
    /// ellipsoid for its sphere, places the same numbers within this.
    const SAME_PROJECTION: f64 = 25_000.0;
    let at = ds.extent().center();
    let place = |crs: Crs| crs.transformer().ok()?.to_lonlat(at);
    let written = || rustgis_data::raster::wkt::crs_from_wkt(said?.get("wkt")?.as_str()?).ok();
    if assumed && job.own.is_none() {
        return Some((
            written()?,
            Some((
                LossCode::ApproximatedDatum,
                "its coordinate system has no EPSG code and is read as the runner wrote it, which may leave out its datum, so places may be tens of metres off or more: run the tool on the file's map layer instead"
                    .to_string(),
            )),
        ));
    }
    let own = job.own.filter(|c| *c != ds.coord_crs())?;
    if assumed || said.is_none() {
        let near = |c: Crs| Some(wgs84_distance_m(place(own)?, place(c)?) < SAME_PROJECTION);
        let confirmed = ds.features.is_empty() || written().and_then(near) == Some(true);
        let loss = (
            LossCode::AssumedCrs,
            "the tool's output doesn't give a coordinate system RustGIS can read, so it is taken to be in its input's: check that it lies where it should"
                .to_string(),
        );
        return (assumed || own.is_geographic() || looks_projected(ds)).then_some((own, (!confirmed).then_some(loss)));
    }
    let code = ds.coord_crs().epsg();
    if ds.coord_crs() == Crs::LonLat || job_names_crs(job, ds.coord_crs()) {
        return None;
    }
    DATUMS_APART.contains(&wgs84_distance_m(place(own)?, place(ds.coord_crs())?)).then(|| {
        let text = format!(
            "the tool gave its output as EPSG:{code}, a system that differs from its input's only in its datum, so it is taken to be in its input's: check that it lies where it should"
        );
        (own, Some((LossCode::AssumedCrs, text)))
    })
}

/// Whether `job` has a coordinate-system parameter (`epsg` or `crs`) naming `crs`'s EPSG code.
fn job_names_crs(job: &Job, crs: Crs) -> bool {
    let code = crs.epsg();
    if code == 0 {
        return false;
    }
    let asked = |v: &Value| arg_text(v).split(|c: char| !c.is_ascii_digit()).any(|n| n.parse() == Ok(code));
    let names_a_system = |n: &str| ["epsg", "crs"].iter().any(|s| n.contains(s));
    job.args.iter().any(|(n, a)| names_a_system(n) && matches!(a, Arg::Value(v) if asked(v)))
}

/// The way out of a run of Reproject Vector on a file whose datum shift the runner may leave out.
const REPROJECT_A_LAYER: &str = "add the file to the map and run the tool on that layer instead, which RustGIS stages in WGS 84";

/// Says how far Reproject Vector moved the file it was given by its path: its output, in
/// longitude/latitude, has the features in the file's order, so the first one tells
/// ([`Job::first`]). The runner converts some datums and leaves the shift of others out, which is tens
/// of metres. Less than [`SURE`] is nothing to say: two published shifts of one datum differ by that.
fn unshifted_note(ds: &Dataset, layer_name: &str, job: &Job) -> Option<LossMessage> {
    /// Metres.
    const SURE: f64 = 10.0;
    let there = job.first.filter(|_| ds.coord_crs() == Crs::LonLat)?;
    let first = ds.features.rows().find_map(|f| f.geometry())?;
    let here = lonlat_box(&first, Crs::LonLat)?;
    let corner = |e: Extent| Coord::new(e.min_x, e.min_y);
    let off = wgs84_distance_m(corner(there), corner(here));
    (off >= SURE).then(|| LossMessage {
        code: LossCode::ApproximatedDatum,
        text: format!(
            "{layer_name}: the runner converted the file without its datum shift, or only roughly, and places are about {off:.0} m off: {REPROJECT_A_LAYER}"
        ),
    })
}

/// Reads one output file back as a layer, table or message. `dir` is the native working folder,
/// for formats read with their sidecar files (shapefiles). GeoJSON with values JSON can't hold is
/// rewritten in place ([`non_finite_as_null`]).
#[expect(clippy::too_many_arguments, reason = "output loading carries job, folder, notices and remaining split budget")]
fn load(
    file_name: &str,
    file: &mut Vec<u8>,
    layer_name: &str,
    job: &Job,
    dir: Option<&Path>,
    messages: &mut Vec<String>,
    losses: &mut Vec<LossMessage>,
    budget_remaining: Option<&mut u64>,
) -> Option<OutputLayer> {
    let mut ext = Path::new(file_name).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let bytes: &[u8] = file;
    // A tool whose manifest calls its vector output a raster writes GeoJSON into the `.tif` it is
    // given (Longest Flowpath, #2762): read by what it holds, GeoJSON as `.json` and another JSON
    // document (a report) as text. A JSON object is taken without its byte-order mark, which the
    // JSON reader refuses; whether it is a layer ([`is_geojson`]) is worked out once, in a pass
    // over its members up to its `type`, and only where it decides something (not for a `.geojson`).
    // So is a `.parquet` a tool wrote its GeoJSON text into (Delineate Depressions' polygons), in
    // the raster's own coordinates.
    let object = if matches!(ext.as_str(), "tif" | "tiff" | "json" | "geojson" | "parquet") { json_not_tiff(bytes) } else { None };
    let layer = matches!(ext.as_str(), "tif" | "tiff" | "json" | "parquet") && object.is_some_and(is_geojson);
    let renamed;
    // The name the tool wrote: the reader's errors and notes say it, not the renamed one the user
    // never sees (which only picks the reader's format).
    let original = file_name;
    let (file_name, bytes) = match object {
        Some(json) if matches!(ext.as_str(), "tif" | "tiff" | "parquet") => {
            ext = if layer { "json" } else { "txt" }.into();
            renamed = Path::new(file_name).with_extension(&ext).display().to_string();
            (renamed.as_str(), json)
        }
        // A `.json` object that isn't GeoJSON (the reader would take it for a feature without a
        // geometry) is shown as a report, as it is from a `.tif`.
        Some(json) if ext == "json" && !layer => {
            ext = "txt".into();
            (file_name, json)
        }
        Some(json) => (file_name, json),
        None if matches!(ext.as_str(), "json" | "geojson") => (file_name, bytes.strip_prefix("\u{feff}".as_bytes()).unwrap_or(bytes)),
        None => (file_name, bytes),
    };
    // Where the bytes read start in the file: after a byte-order mark, if it has one.
    let mark = file.len() - bytes.len();
    match ext.as_str() {
        "tif" | "tiff" | "asc" => match rustgis_data::raster::read_bytes(file_name, bytes) {
            Ok(grey) => {
                // `bytes` always covers the whole `file` for raster extensions (never BOM-stripped),
                // so moving `file` avoids duplicating unchanged encoded buffers.
                let raw = std::mem::take(file);
                let bytes = if ext == "asc" { raw } else { colours_split(&grey, raw, layer_name, messages, losses, budget_remaining) };
                Some(OutputLayer::Raster { name: layer_name.to_string(), file_name: file_name.to_string(), bytes })
            }
            Err(e) => {
                messages.push(format!("{layer_name}: {e}"));
                None
            }
        },
        "geojson" | "json" | "shp" | "csv" | "parquet" => {
            // Only the name a message starts with, as the readers name the file: the same text
            // elsewhere in it (a `crs` name, a value) is the file's own and kept.
            let as_written = |text: String| match text.strip_prefix(file_name) {
                Some(rest) if file_name != original => format!("{original}{rest}"),
                _ => text,
            };
            let mut read = match (ext.as_str(), dir) {
                ("shp", Some(d)) => rustgis_data::io::read_path(&d.join(file_name)),
                _ => rustgis_data::io::read_bytes(file_name, bytes),
            };
            // The runner writes a value that isn't a finite number (from a NaN or infinite cell) as
            // a bare `NaN`, `inf` or `-inf`, which isn't JSON, so the whole GeoJSON failed to read
            // (#4252). It is read again with them as `null`, rewritten in the buffer it was read
            // from, and that is said with the count. Not a file the reader refused as too large,
            // nor a read stopped by Cancel.
            let mut non_finite = 0;
            if (ext == "geojson" || layer)
                && matches!(&read, Err(rustgis_data::DataError::Format(e)) if rustgis_data::io::file_size_error_args(e).is_none())
            {
                match non_finite_as_null(file) {
                    Ok(n) => non_finite = n,
                    Err(e) => read = Err(e),
                }
                // Read again, it is what it now reads as, but for a reader's error that isn't the
                // file's size: the first one says where the file was broken as the tool wrote it. A
                // file refused as too large is said (each `null` is a byte longer than `NaN` or
                // `inf`, which can take a file past the limit), as is a Cancel. Read after a
                // byte-order mark, which the reader refuses, as the first time; the mark stays in the
                // file.
                if non_finite > 0 {
                    match rustgis_data::io::read_bytes(file_name, file.get(mark..).unwrap_or_default()) {
                        Err(rustgis_data::DataError::Format(e)) if rustgis_data::io::file_size_error_args(&e).is_none() => {}
                        again => read = again,
                    }
                }
            }
            match read {
                Ok((mut ds, report)) => {
                    ds.name = layer_name.to_string();
                    // What the reader left out or assumed (features without a geometry it reads, Z
                    // values, a `crs` it doesn't know) is said, as when the file is added.
                    let read_unplaced = ext == "parquet" && report.messages.iter().any(|n| n.loss == Some(LossCode::DroppedGeometry));
                    let assumed = ext == "parquet" && report.messages.iter().any(|n| n.loss == Some(LossCode::AssumedCrs));
                    let own = if ext == "parquet" { parquet_crs(&ds, assumed, parquet_said_crs(file).as_ref(), job) } else { None };
                    if let Some((code, text)) = own.as_ref().and_then(|(_, loss)| loss.as_ref()) {
                        losses.push(LossMessage { code: *code, text: format!("{layer_name}: {text}") });
                    }
                    let own = own.map(|(crs, _)| crs);
                    for note in report.messages {
                        // Not that its system is taken for longitude/latitude, nor to give it one:
                        // it is held in the inputs' own below.
                        let unplaced =
                            note.loss == Some(LossCode::AssumedCrs) || note.as_str().contains("give its system with Define Projection");
                        if own.is_some() && unplaced {
                            continue;
                        }
                        let note = note.map_text(as_written).prefixed(layer_name);
                        match note.loss {
                            Some(code) => losses.push(LossMessage { code, text: note.text }),
                            None => messages.push(note.text),
                        }
                    }
                    // A GeoParquet's reader counts them and says nothing: the GeoJSON one keeps a line of
                    // one vertex (a route to where it starts), which it doesn't.
                    if ext == "parquet" && report.skipped > 0 {
                        let (what, were) = if report.skipped == 1 { ("feature", "was") } else { ("features", "were") };
                        losses.push(LossMessage {
                            code: LossCode::DroppedFeature,
                            text: format!(
                                "{layer_name}: {} {what} had a geometry that can't be read (such as a line of one vertex) and {were} left out",
                                report.skipped
                            ),
                        });
                    }
                    if non_finite > 0 {
                        let what = if non_finite == 1 { "value" } else { "values" };
                        losses.push(LossMessage {
                            code: LossCode::DroppedValue,
                            text: format!(
                                "{layer_name}: {non_finite} {what} the tool wrote as NaN or infinite, which JSON can't hold, replaced by null so the file could be read"
                            ),
                        });
                    }
                    // A vector output with no features isn't a table, though none of its rows has a
                    // geometry (#4091). It isn't added as a layer either: no reader gives an empty
                    // file a geometry type, so the layer's would be a guess. Said, as having none
                    // that could be read when the reader left out the ones it had (said above).
                    if ds.features.is_empty() && ext != "csv" {
                        let none = if report.skipped > 0 { "no features that could be read" } else { "no features" };
                        messages.push(format!("{}: the output '{layer_name}' has {none}, so no layer is added", job.name));
                        return None;
                    }
                    // An output that says its system (a .prj, a GeoJSON `crs`) is held in it as
                    // read; one in the working system that doesn't is relabelled to it.
                    let working = job.own.unwrap_or(job.crs);
                    let unsaid = working != Crs::LonLat && ds.coord_crs() == Crs::LonLat && looks_projected(&ds);
                    let mut all_placed = None;
                    if let Some(crs) = own.or(unsaid.then_some(working)) {
                        match crs.to(Crs::LonLat) {
                            Ok(to) => {
                                ds.held_in = crs;
                                ds.crs = Some(crs);
                                // A feature with a place that can't be given in longitude/latitude
                                // is kept as read, and counted: it doesn't draw (#2032 C2f-4b). Each
                                // place is converted to be checked; the layer keeps its own.
                                let (mut lost, mut beyond, mut placed, mut counted) = (0usize, 0usize, 0usize, 0usize);
                                let total = ds.features.len();
                                rustgis_data::progress::begin(total);
                                for (row, r) in ds.features.rows().enumerate() {
                                    if row == 0 || row >= counted + 256 {
                                        if let Err(e) = rustgis_data::progress::step(row - counted) {
                                            messages.push(format!("{layer_name}: {e}"));
                                            return None;
                                        }
                                        counted = row;
                                    }
                                    let Some(g) = r.geometry() else { continue };
                                    let (mut ok, mut e) = (true, Extent::EMPTY);
                                    g.for_each_coord(|c| match to.point(c) {
                                        Some(l) => e.expand(l),
                                        None if !c.is_finite() => {}
                                        None => ok = false,
                                    });
                                    if ok {
                                        placed += 1;
                                        beyond += usize::from(e.beyond_lonlat());
                                    } else {
                                        lost += 1;
                                    }
                                }
                                if let Err(e) = rustgis_data::progress::step(total - counted) {
                                    messages.push(format!("{layer_name}: {e}"));
                                    return None;
                                }
                                all_placed = Some(lost == 0);
                                if beyond > 0 {
                                    let have = if beyond == 1 { "feature has" } else { "features have" };
                                    messages.push(format!(
                                        "{layer_name}: {beyond} {have} coordinates that come out beyond longitude/latitude once converted from {}: it may not be their coordinate system, and they may draw out of place",
                                        crs.label()
                                    ));
                                }
                                // In the words every reader uses, with Define Projection's
                                // advice when none of them has a place.
                                if let Some(note) = rustgis_data::io::kept_unplaced_note("features", lost, placed == 0, crs) {
                                    let note = note.prefixed(layer_name);
                                    match note.loss {
                                        Some(code) => losses.push(LossMessage { code, text: note.text }),
                                        None => messages.push(note.text),
                                    }
                                }
                            }
                            // Not held in a system it can't be converted from: kept as read, and said.
                            Err(e) => messages.push(format!(
                                "{layer_name}: its {} features are in {}, which can't be converted to longitude/latitude ({e}); they are kept as read and draw off the map",
                                ds.features.len(),
                                crs.label()
                            )),
                        }
                    }
                    if matches!(ext.as_str(), "geojson" | "json") {
                        losses.extend(unshifted_note(&ds, layer_name, job));
                    }
                    // A GeoParquet in a WGS 84 UTM zone (staged in it, from a file, or a layer's
                    // own UTM zone, unless the run asked for that zone by parameter) is held in
                    // longitude/latitude, as when it came back as GeoJSON, then as asked or in the
                    // project's system like any tool's (#4195). Every place was already checked on
                    // read (`kept_unplaced_notes`) or in the loop above, so each row's geometry is
                    // replaced in one pass without holding a second copy; if any place couldn't be
                    // converted, the layer stays in the zone, where it is right.
                    if ext == "parquet"
                        && is_wgs84_utm(ds.held_in)
                        && !job_names_crs(job, ds.held_in)
                        && all_placed.unwrap_or(!read_unplaced)
                        && let Err(e) = hold_in_lonlat_in_place(&mut ds)
                    {
                        messages.push(format!("{layer_name}: {e}"));
                        return None;
                    }
                    hold_as_asked(&mut ds, layer_name, job, losses);
                    Some(if ds.features.rows().all(|f| !f.has_geometry()) { OutputLayer::Table(ds) } else { OutputLayer::Vector(ds) })
                }
                // A JSON report rather than GeoJSON: show it. GeoJSON that can't be read says why.
                Err(_) if ext == "json" && !layer => {
                    text_message(file, layer_name, false, messages);
                    None
                }
                Err(e) => {
                    messages.push(format!("{layer_name}: {}", as_written(e.to_string())));
                    None
                }
            }
        }
        "txt" | "html" | "htm" => {
            text_message(bytes, layer_name, ext != "txt", messages);
            None
        }
        _ => {
            messages.push(format!("{layer_name}: wrote a .{ext} file, which RustGIS can't open as a layer"));
            None
        }
    }
}

/// Converts a freshly read dataset's geometry into WGS 84 longitude/latitude one feature at a time
/// so no second copy of the geometry column is held. Called only after every place has been checked
/// to convert; looks at Cancel and counts progress every 256 rows so the caller discards a
/// partially converted layer on cancellation.
fn hold_in_lonlat_in_place(ds: &mut Dataset) -> rustgis_data::Result<()> {
    let Ok(to) = ds.held_in.to(Crs::LonLat) else { return Ok(()) };
    if !to.is_identity() {
        let total = ds.features.len();
        let mut counted = 0usize;
        rustgis_data::progress::begin(total);
        for row in 0..total {
            if row == 0 || row >= counted + 256 {
                rustgis_data::progress::step(row - counted)?;
                counted = row;
            }
            let Some(converted) =
                ds.features.geometry(row).and_then(|g| Dataset::converted_to_lonlat(&to, &g).map(std::borrow::Cow::into_owned))
            else {
                continue;
            };
            // Converted vertex for vertex: the row keeps its heights and measures, and nothing is
            // counted.
            ds.features.move_geometry(row, converted, &mut rustgis_data::ZmDrops::default());
        }
        rustgis_data::progress::step(total - counted)?;
    }
    (ds.held_in, ds.crs) = (Crs::LonLat, Some(Crs::LonLat));
    Ok(())
}

/// A GeoTIFF output's bytes for its layer: one of packed colour (a single `UInt32` band of
/// `0xAABBGGRR`, as Panchromatic Sharpening writes by default) rewritten as red, green, blue and
/// alpha byte bands before anything holds it as `f32`, which drops the red byte (#2594), and said;
/// any other as the tool wrote it. `grey` is the file as read. When `budget_remaining` is given,
/// the split's extra transient peak must fit within it and the net retained increase is deducted.
fn colours_split(
    grey: &rustgis_data::raster::Raster,
    bytes: Vec<u8>,
    layer_name: &str,
    messages: &mut Vec<String>,
    losses: &mut Vec<LossMessage>,
    budget_remaining: Option<&mut u64>,
) -> Vec<u8> {
    use rustgis_data::capped::Limit;
    use rustgis_data::raster::geotiff;
    // Extra peak during `write_all_within` beyond `grey` and `bytes`: four f32 bands (16), four
    // byte channels (4), interleaved RGBA buffer (4), plus strip compression scratch (4) = 28
    // bytes/pixel, plus the encoded TIFF capped by `Limit`.
    const REWRITE_SCRATCH_PER_PIXEL: u64 = 28;
    let old_len = bytes.len() as u64;
    let pixels = u64::from(grey.width).saturating_mul(u64::from(grey.height));
    let rewrite = match budget_remaining.as_deref() {
        Some(&remaining) => geotiff::unpack_rgba_budgeted(grey, &bytes, remaining, REWRITE_SCRATCH_PER_PIXEL).and_then(|r| {
            r.map(|r| {
                let scratch = pixels.saturating_mul(REWRITE_SCRATCH_PER_PIXEL);
                let out_cap = usize::try_from(remaining.saturating_sub(scratch)).unwrap_or(usize::MAX);
                geotiff::write_all_within(&r, &Limit::new(out_cap))
            })
            .transpose()
        }),
        None => geotiff::unpack_rgba(grey, &bytes).and_then(|r| r.map(|r| geotiff::write_all(&r)).transpose()),
    };
    match rewrite {
        Ok(Some(rgba)) => {
            if let Some(remaining) = budget_remaining {
                // One decoded f32 band and the original encoded bytes were already counted;
                // splitting replaces them with four decoded f32 bands and the new encoded TIFF.
                let retained_extra = (rgba.len() as u64).saturating_add(pixels.saturating_mul(12)).saturating_sub(old_len);
                *remaining = remaining.saturating_sub(retained_extra);
            }
            messages.push(format!(
                "{layer_name}: its one band of packed colours (alpha, blue, green and red bytes) was split into red, green and blue bands, see-through where alpha is 0 or the pixel is no-data"
            ));
            // What reading the tool's file left out, which the rewritten file no longer shows.
            for note in grey.lost.iter().cloned() {
                let note = note.prefixed(layer_name);
                match note.loss {
                    Some(code) => losses.push(LossMessage { code, text: note.text }),
                    None => messages.push(note.text),
                }
            }
            rgba
        }
        Ok(None) => bytes,
        // Undecided: the band may not be colour at all, so no loss is claimed.
        Err(rustgis_data::DataError::Unsupported(why)) => {
            messages.push(format!(
                "{layer_name}: its one band couldn't be checked for packed colours ({why}): it is kept as written; if it holds packed colours, their red byte is lost"
            ));
            bytes
        }
        Err(e) => {
            messages.push(format!(
                "{layer_name}: its one band of packed colours couldn't be split into red, green and blue bands ({e}): it is kept as one band of 32-bit floats, which lose the red byte"
            ));
            bytes
        }
    }
}

/// `html` without its tags.
fn strip_tags(html: &str) -> String {
    let mut plain = String::new();
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => plain.push(c),
            _ => {}
        }
    }
    plain
}

/// The most lines of a report shown.
const REPORT_LINES: usize = 30;
/// The most characters of a report's line shown (a JSON report may be one long line).
const REPORT_LINE_CHARS: usize = 500;

/// The start of a text, JSON or (`html`) HTML report as a message, its tags left out, saying how many
/// more lines it has.
fn text_message(bytes: &[u8], layer_name: &str, html: bool, messages: &mut Vec<String>) {
    let text = String::from_utf8_lossy(bytes);
    let text = text.trim_start_matches('\u{feff}');
    let plain: std::borrow::Cow<str> = if html { strip_tags(text).into() } else { text.into() };
    // The first lines kept, the rest only counted, so a large report costs no more than its text.
    let mut rest = plain.lines().map(str::trim).filter(|l| !l.is_empty());
    let shown: Vec<&str> = rest.by_ref().take(REPORT_LINES).collect();
    let more = rest.count();
    let mut cut = 0;
    let lines: Vec<String> = shown
        .iter()
        .map(|l| match l.char_indices().nth(REPORT_LINE_CHARS) {
            Some((at, _)) => {
                cut += 1;
                format!("{}…", l.get(..at).unwrap_or(l))
            }
            None => l.to_string(),
        })
        .collect();
    if !lines.is_empty() {
        messages.push(format!("{layer_name}:\n{}", lines.join("\n")));
    }
    if more > 0 {
        messages.push(format!("{layer_name}: the report's other {more} non-empty lines aren't shown"));
    }
    if cut > 0 {
        messages.push(format!("{layer_name}: lines of the report cut at {REPORT_LINE_CHARS} characters: {cut}"));
    }
}

/// Where a staged `.csv` output changes width: the byte ranges of its blocks, each starting at
/// its own header line, by the number of comma-separated cells of each line (quotes kept, a quoted
/// cell may hold commas and line breaks). Blank lines belong to the block before them. A file of
/// one width is one block, read as any CSV (#4501), as is one that comes back to a width it had
/// (a ragged row in a table, which the reader pads or reports): only blocks of distinct widths are
/// separate tables, and only when each has a row under its header and a later one's header is
/// names (no cell empty or a number). A step of the progress, counted once a MiB, when Cancel is looked at too.
fn csv_blocks(bytes: &[u8]) -> rustgis_data::Result<Vec<std::ops::Range<usize>>> {
    let mut blocks = Vec::new();
    let mut widths = Vec::new();
    // The non-blank lines of each block, the last one's still counting.
    let mut lines = vec![0usize];
    let (mut start, mut line_start, mut width) = (0usize, 0usize, None::<usize>);
    let (mut cells, mut quoted, mut blank) = (1usize, false, true);
    let (mut at, mut counted) = (0usize, 0usize);
    rustgis_data::progress::begin(bytes.len());
    while at <= bytes.len() {
        if at == 0 || at >= counted + CANCEL_EVERY {
            rustgis_data::progress::step(at - counted)?;
            counted = at;
        }
        let b = bytes.get(at).copied();
        match b {
            Some(b'"') => {
                quoted = !quoted;
                blank = false;
            }
            Some(b',') if !quoted => {
                cells += 1;
                blank = false;
            }
            Some(b'\n') | None if !quoted || b.is_none() => {
                if !blank {
                    match width {
                        Some(w) if w != cells => {
                            if widths.contains(&cells) {
                                return Ok(std::iter::once(0..bytes.len()).collect());
                            }
                            widths.push(cells);
                            blocks.push(start..line_start);
                            lines.push(0);
                            start = line_start;
                            width = Some(cells);
                        }
                        Some(_) => {}
                        None => {
                            widths.push(cells);
                            width = Some(cells);
                        }
                    }
                    if let Some(n) = lines.last_mut() {
                        *n += 1;
                    }
                }
                line_start = at + 1;
                (cells, blank) = (1, true);
            }
            Some(b'\r' | b' ' | b'\t') if !quoted => {}
            Some(_) | None => blank = false,
        }
        at += 1;
    }
    blocks.push(start..bytes.len());
    // Each table has a header and a row under it, and a later one's header is names, not a row of
    // numbers: rows of a table that change width partway stay one table, read as any CSV is.
    let tables = blocks
        .iter()
        .zip(&lines)
        .enumerate()
        .all(|(i, (block, &n))| n >= 2 && (i == 0 || header_like(bytes.get(block.clone()).unwrap_or_default())));
    if blocks.len() > 1 && !tables {
        return Ok(std::iter::once(0..bytes.len()).collect());
    }
    Ok(blocks)
}

/// Whether the first line of `block` reads as a header: every cell a name, none empty or a number.
fn header_like(block: &[u8]) -> bool {
    let (mut quoted, mut start) = (false, 0usize);
    for at in 0..=block.len() {
        let b = block.get(at).copied();
        match b {
            Some(b'"') => quoted = !quoted,
            Some(b',' | b'\n') | None if !quoted || b.is_none() => {
                let text = cell_text(block.get(start..at).unwrap_or_default());
                if text.is_empty() || text.parse::<f64>().is_ok() {
                    return false;
                }
                if b != Some(b',') {
                    return true;
                }
                start = at + 1;
            }
            Some(_) | None => {}
        }
    }
    true
}

/// Calls `f(line, column, range)` for each cell of a CSV, by comma, quotes kept (a quoted cell
/// may hold commas and line breaks); `line` counts records, blank ones included. A step of the
/// progress, counted once a MiB ([`CANCEL_EVERY`]), when Cancel is looked at too.
fn for_each_csv_cell(bytes: &[u8], mut f: impl FnMut(usize, usize, std::ops::Range<usize>)) -> rustgis_data::Result<()> {
    let (mut line, mut col, mut start, mut quoted, mut counted) = (0usize, 0usize, 0usize, false, 0usize);
    rustgis_data::progress::begin(bytes.len());
    for (at, &b) in bytes.iter().enumerate() {
        if at == 0 || at >= counted + CANCEL_EVERY {
            rustgis_data::progress::step(at - counted)?;
            counted = at;
        }
        match b {
            b'"' => quoted = !quoted,
            b',' if !quoted => {
                f(line, col, start..at);
                col += 1;
                start = at + 1;
            }
            b'\n' if !quoted => {
                f(line, col, start..at);
                (line, col, start) = (line + 1, 0, at + 1);
            }
            _ => {}
        }
    }
    if start < bytes.len() {
        f(line, col, start..bytes.len());
    }
    Ok(())
}

/// A CSV cell's text without the spaces and `\r` around it, nor the quotes of a quoted cell. A
/// cell that isn't UTF-8 (Latin-1 text) is `\u{fffd}`: text, neither empty nor a number.
fn cell_text(cell: &[u8]) -> &str {
    let Ok(text) = std::str::from_utf8(cell) else { return "\u{fffd}" };
    let text = text.trim_matches(|c: char| c == '\r' || c == ' ' || c == '\t');
    text.strip_prefix('"').and_then(|t| t.strip_suffix('"')).unwrap_or(text)
}

/// Whether a cell is a number that isn't finite, as the runner writes one (`NaN`, `inf`, `-inf`).
fn non_finite_cell(text: &str) -> bool {
    let word = text.strip_prefix(['+', '-']).unwrap_or(text);
    ["nan", "inf", "infinity"].iter().any(|w| word.eq_ignore_ascii_case(w))
}

/// Empties, in place, the cells of a staged CSV (or one table of it) that aren't a finite number
/// (`NaN`, `inf`) in columns whose other cells are all numbers, and says how many: the runner
/// writes a value it has none for that way (Generalized Linear Regression's VIF for the
/// Intercept, #4501), and the CSV reader would read the whole column as text. 0, leaving it as it
/// was, when there is none. The header line is left as it is. No second copy of the file is kept:
/// each cell is moved back over the ones emptied before it. The only cell of a line is written as
/// `""`, so the row stays. Each pass is a step of the progress,
/// counted once a MiB, when Cancel is looked at too: stopped while counting, the file is left as it
/// was; while emptying, it is left half-written, not to be read.
fn non_finite_cells_emptied(bytes: &mut Vec<u8>) -> rustgis_data::Result<usize> {
    // Per column: whether every other non-empty cell is a finite number, and whether one isn't.
    let mut numeric: Vec<(bool, bool)> = Vec::new();
    for_each_csv_cell(bytes, |line, col, range| {
        if line == 0 {
            return;
        }
        if numeric.len() <= col {
            numeric.resize(col + 1, (true, false));
        }
        let text = cell_text(bytes.get(range).unwrap_or_default());
        if let Some(c) = numeric.get_mut(col) {
            if non_finite_cell(text) {
                c.1 = true;
            } else if !text.is_empty() && !text.parse::<f64>().is_ok_and(f64::is_finite) {
                c.0 = false;
            }
        }
    })?;
    let emptied = |col: usize| numeric.get(col).is_some_and(|&(all, some)| all && some);
    if !(0..numeric.len()).any(emptied) {
        return Ok(0);
    }
    // Read at `read`, written back at `written` (never past it): a cell is copied as it is read,
    // and taken back at its end when it is one to empty, but for a `\r` ending its line.
    let (mut line, mut col, mut quoted, mut cell_at, mut written, mut counted, mut count) =
        (0usize, 0usize, false, 0usize, 0usize, 0usize, 0usize);
    rustgis_data::progress::begin(bytes.len());
    let len = bytes.len();
    for read in 0..=len {
        if read == 0 || read >= counted + CANCEL_EVERY {
            rustgis_data::progress::step(read - counted)?;
            counted = read;
        }
        let b = bytes.get(read).copied();
        let end = match b {
            Some(b'"') => {
                quoted = !quoted;
                false
            }
            Some(b',' | b'\n') => !quoted,
            Some(_) => false,
            None => true,
        };
        if end {
            if line > 0 && emptied(col) && non_finite_cell(cell_text(bytes.get(cell_at..written).unwrap_or_default())) {
                let cr = bytes.get(cell_at..written).is_some_and(|c| c.ends_with(b"\r"));
                written = cell_at;
                // A line of one cell is kept as `""`, as a blank line is no row at all; the word
                // emptied (at least three bytes) leaves room for it and a `\r`.
                let whole_line = col == 0 && b != Some(b',');
                for &k in [whole_line.then_some(b'"'), whole_line.then_some(b'"'), cr.then_some(b'\r')].iter().flatten() {
                    if let Some(w) = bytes.get_mut(written) {
                        *w = k;
                        written += 1;
                    }
                }
                count += 1;
            }
            if b == Some(b'\n') {
                (line, col) = (line + 1, 0);
            } else {
                col += 1;
            }
        }
        let Some(b) = b else { break };
        if let Some(w) = bytes.get_mut(written) {
            *w = b;
        }
        written += 1;
        if end {
            cell_at = written;
        }
    }
    bytes.truncate(written);
    Ok(count)
}

/// The name of a later block of a multi-table report: the output's, then the block's first header
/// cell ("glr report term"), or its number where that cell is empty or the name is taken: by an
/// earlier block (`given`) or by a table of the project (`tables`), which it would replace.
fn block_name(output: &str, bytes: &[u8], block: &std::ops::Range<usize>, given: &[String], tables: &[String]) -> String {
    let line = bytes.get(block.clone()).unwrap_or_default();
    let line = line.split(|&b| b == b'\n').next().unwrap_or_default();
    let first = first_cell(&String::from_utf8_lossy(line));
    let first = first.trim();
    let taken = |name: &String| given.iter().chain(tables).any(|t| t.eq_ignore_ascii_case(name));
    let name = format!("{output} {first}");
    if !first.is_empty() && !taken(&name) {
        return name;
    }
    (given.len() + 1..).map(|n| format!("{output} {n}")).find(|n| !taken(n)).unwrap_or(name)
}

/// The first cell of a CSV line: up to its first comma, or, quoted, to the closing quote, a doubled
/// quote inside it read as one.
fn first_cell(line: &str) -> String {
    let Some(quoted) = line.trim_start().strip_prefix('"') else {
        return line.split(',').next().unwrap_or_default().to_string();
    };
    let mut cell = String::new();
    let mut chars = quoted.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '"' && chars.next_if_eq(&'"').is_none() {
            break;
        }
        cell.push(c);
    }
    cell
}

/// What a split report says: how many tables it holds, and the ones read (one that couldn't be
/// read says why).
fn blocks_note(output: &str, tables: usize, read: &[String]) -> String {
    let names: Vec<String> = read.iter().map(|n| format!("'{n}'")).collect();
    format!(
        "{output}: the report holds {tables} tables of different widths, {} read under {}: {}",
        read.len(),
        if read.len() == 1 { "its own header" } else { "their own headers" },
        names.join(", ")
    )
}

/// [`load`], for a staged `.csv` output (or one table of it) first with its cells that aren't a
/// finite number emptied in numeric columns ([`non_finite_cells_emptied`]), counted in `emptied`
/// only when [`load`] reads the table, for the output's one notice ([`emptied_note`]). Any other
/// output is read as it is.
#[expect(clippy::too_many_arguments, reason = "load's arguments, and the count for the output's one notice")]
fn load_csv_part(
    file_name: &str,
    bytes: &mut Vec<u8>,
    layer_name: &str,
    job: &Job,
    dir: Option<&Path>,
    messages: &mut Vec<String>,
    losses: &mut Vec<LossMessage>,
    emptied: &mut usize,
    budget_remaining: Option<&mut u64>,
) -> Option<OutputLayer> {
    let csv = Path::new(file_name).extension().is_some_and(|e| e.eq_ignore_ascii_case("csv"));
    let part_emptied = if csv {
        match non_finite_cells_emptied(bytes) {
            Ok(n) => n,
            Err(e) => {
                messages.push(format!("{layer_name}: {e}"));
                return None;
            }
        }
    } else {
        0
    };
    let layer = load(file_name, bytes, layer_name, job, dir, messages, losses, budget_remaining)?;
    *emptied += part_emptied;
    Some(layer)
}

/// The one notice for an output's cells read as empty ([`load_csv_part`]), all its tables
/// together, with the count: none when there are none.
fn emptied_note(output: &str, emptied: usize, losses: &mut Vec<LossMessage>) {
    if emptied == 0 {
        return;
    }
    let what = if emptied == 1 { "value" } else { "values" };
    losses.push(LossMessage {
        code: LossCode::DroppedValue,
        text: format!("{output}: {emptied} {what} the tool wrote as NaN or infinite in a column of numbers, read as empty"),
    });
}

/// The numbered raster files a tool writes beside the output path it was given. PCA writes one
/// file per component instead of the declared path; its inverse writes one per reconstructed
/// image. The number stays as text so an unexpectedly large one is still loaded, not dropped by
/// an integer conversion.
fn numbered_output<'a>(tool: &str, requested: &str, written: &'a str) -> Option<(&'static str, &'a str)> {
    let kind = match tool {
        "principal_component_analysis" => "comp",
        "inverse_pca" => "img",
        _ => return None,
    };
    let requested = Path::new(requested).file_stem()?.to_str()?;
    let written = Path::new(written).file_stem()?.to_str()?;
    let number = written.strip_prefix(requested)?.strip_prefix('_')?.strip_prefix(kind)?;
    (!number.is_empty() && number.bytes().all(|b| b.is_ascii_digit())).then_some((kind, number))
}

#[cfg(not(target_arch = "wasm32"))]
fn pca_report_too_large(tool: &str, bytes: usize) -> String {
    format!(
        "{tool}: 'pca_report' is {bytes} bytes, past the {MAX_PCA_REPORT_ARG}-byte argument limit: run PCA on a smaller subset of bands"
    )
}

/// Principal Component Analysis's report (the JSON text or object it prints) as a table named
/// `name`, one row for each component: its eigenvalue, the variance it explains, its eigenvector
/// and its factor loadings. Also how many values were null (NaN to the tool), which are left
/// empty, and any reason Inverse PCA cannot read it back (`None` when usable).
fn pca_report_table(name: &str, report: &Value) -> Result<(Dataset, usize, Option<String>), String> {
    let report: Value = match report {
        Value::String(text) => serde_json::from_str(text).ok(),
        other => Some(other.clone()),
    }
    .filter(Value::is_object)
    .ok_or("the report isn't a JSON object")?;
    let list = |key: &str| report.get(key).and_then(Value::as_array);
    let n = list("eigenvalues").ok_or("the report has no 'eigenvalues' list")?.len();
    if !(1..=MAX_PCA_BANDS).contains(&n) {
        return Err(format!("the report has {n} bands, and a table is made for 1 to {MAX_PCA_BANDS}"));
    }
    let unfit = |key: &str| format!("the report's '{key}' doesn't match its {n} bands");
    let fits = |values: Option<&Vec<Value>>| values.is_some_and(|v| v.len() == n && v.iter().all(|x| x.is_number() || x.is_null()));
    for key in ["eigenvalues", "explained_variances", "cumulative_variances"] {
        if !fits(list(key)) {
            return Err(unfit(key));
        }
    }
    for key in ["eigenvectors", "factor_loadings"] {
        if !list(key).is_some_and(|rows| rows.len() == n && rows.iter().all(|row| fits(row.as_array()))) {
            return Err(unfit(key));
        }
    }
    let mut fields = vec![Field::new("component", FieldType::Integer)];
    fields.extend(["eigenvalue", "explained_variance_percent", "cumulative_variance_percent"].map(|f| Field::new(f, FieldType::Double)));
    for column in [EIGENVECTOR_COLUMN, "loading_band"] {
        fields.extend((1..=n).map(|band| Field::new(format!("{column}{band}"), FieldType::Double)));
    }
    let mut table = Dataset::new(name, GeometryType::None, fields);
    let at = |key: &str, i: usize| list(key).and_then(|v| v.get(i));
    let mut empty = 0;
    for k in 0..n {
        let mut values: Vec<Option<&Value>> =
            ["eigenvalues", "explained_variances", "cumulative_variances"].iter().map(|key| at(key, k)).collect();
        values.extend((0..n).map(|band| at("eigenvectors", k).and_then(|row| row.get(band))));
        // The report's loadings are by band, then component: the other way round from its
        // eigenvectors.
        values.extend((0..n).map(|band| at("factor_loadings", band).and_then(|row| row.get(k))));
        let mut row = vec![AttributeValue::Int(k as i64 + 1)];
        row.extend(values.into_iter().map(|v| match v.and_then(Value::as_f64) {
            Some(x) => AttributeValue::Float(x),
            None => {
                empty += 1;
                AttributeValue::Null
            }
        }));
        table.push(None, row);
    }
    let unusable = if !list("eigenvectors").is_some_and(|rows| rows.iter().filter_map(Value::as_array).flatten().all(Value::is_number)) {
        Some("some of its eigenvector values are empty".to_string())
    } else {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let bytes = report.get("eigenvectors").map(|e| json!({ "eigenvectors": e }).to_string().len()).unwrap_or(0);
            (bytes > MAX_PCA_REPORT_ARG)
                .then(|| format!("its eigenvectors are {bytes} bytes, past the {MAX_PCA_REPORT_ARG}-byte argument limit"))
        }
        #[cfg(target_arch = "wasm32")]
        {
            None
        }
    };
    Ok((table, empty, unusable))
}

/// The report Inverse PCA reads, made from the PCA report table named `name`: its eigenvectors,
/// every row of them whatever is selected. A table with rows removed or reordered is refused.
fn pca_report_of(inputs: &dyn Inputs, name: &str) -> Result<String, String> {
    let table = inputs.dataset(name).ok_or_else(|| {
        format!("there is no table named '{name}': give the report table Principal Component Analysis added, or its JSON report")
    })?;
    let columns: Vec<usize> = (1..=MAX_PCA_BANDS).map_while(|band| table.field_index(&format!("{EIGENVECTOR_COLUMN}{band}"))).collect();
    if columns.is_empty() {
        return Err(format!("'{name}' isn't a PCA report table: it has no '{EIGENVECTOR_COLUMN}1' column"));
    }
    let n = columns.len();
    let whole = format!("'{name}' isn't a whole PCA report table");
    // A removed column would otherwise cut the matrix off where it was.
    let is_eigenvector = |field: &str| {
        let number = field.get(EIGENVECTOR_COLUMN.len()..).filter(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()));
        number.is_some() && field.get(..EIGENVECTOR_COLUMN.len()).is_some_and(|p| p.eq_ignore_ascii_case(EIGENVECTOR_COLUMN))
    };
    if table.fields.iter().filter(|f| is_eigenvector(&f.name)).count() != n {
        return Err(format!("{whole}: its eigenvector columns skip a band"));
    }
    if table.features.len() != n {
        return Err(format!("{whole}: it needs one row for each of its {n} eigenvector columns"));
    }
    let component = table.field_index("component");
    let mut eigenvectors = Vec::with_capacity(n);
    for row in 0..n {
        let numbered = component.is_some_and(|c| table.value(row, c).as_f64() == Some(row as f64 + 1.0));
        let values: Option<Vec<f64>> = columns.iter().map(|&c| table.value(row, c).as_f64()).collect();
        let Some(values) = values.filter(|_| numbered) else {
            let i = row + 1;
            return Err(format!("{whole}: row {i} needs component {i} and a number in every eigenvector column"));
        };
        eigenvectors.push(values);
    }
    Ok(json!({ "eigenvectors": eigenvectors }).to_string())
}

/// Compares non-negative whole numbers held as decimal text, without a size limit.
fn numeric_text_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    fn significant(n: &str) -> &str {
        let n = n.trim_start_matches('0');
        if n.is_empty() { "0" } else { n }
    }
    let (a_number, b_number) = (significant(a), significant(b));
    a_number.len().cmp(&b_number.len()).then_with(|| a_number.cmp(b_number)).then_with(|| a.len().cmp(&b.len())).then_with(|| a.cmp(b))
}

/// Turns a finished run into layers and messages. `files` are the new files in the working
/// folder (by file name), `lines` what the runner printed (its last line, if JSON, holds the
/// tool's structured results), `dir` the native working folder if there is one. A file's bytes
/// may be rewritten or moved out of their buffer as they are read ([`load`]).
pub fn finish(job: &Job, files: &mut [(String, Vec<u8>)], lines: &[String], dir: Option<&Path>) -> ToolResult {
    finish_within(job, files, lines, dir, None)
}

/// [`finish`], additionally bounding packed-colour raster splits against `budget_remaining` when
/// supplied by the native output collector.
pub(crate) fn finish_within(
    job: &Job,
    files: &mut [(String, Vec<u8>)],
    lines: &[String],
    dir: Option<&Path>,
    mut budget_remaining: Option<u64>,
) -> ToolResult {
    let mut lines: Vec<&str> = lines.iter().map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
    let mut outputs = match lines.last().map(|l| serde_json::from_str::<Value>(l)) {
        Some(Ok(Value::Object(m))) => {
            lines.pop();
            m
        }
        _ => serde_json::Map::new(),
    };
    let mut messages = Vec::new();
    let mut losses = Vec::new();
    for note in job.staging.iter().chain(&job.notes).cloned() {
        match note.loss {
            Some(code) => losses.push(LossMessage { code, text: note.text }),
            None => messages.push(note.text),
        }
    }
    messages.extend(lines.into_iter().take(40).map(str::to_string));

    let mut layers = Vec::new();
    let mut used_names: Vec<String> = Vec::new();
    let mut used_slots = vec![false; files.len()];
    let mut shortened_names = 0usize;
    for (file, name) in &job.outputs {
        // A tool may pick its own extension (a shapefile for a vector output). Each slot in
        // `files` is matched at most once so moving its buffer out in `load` never leaves a later
        // output reading an emptied slot.
        let stem = Path::new(file).file_stem();
        let unused = |i: usize| !used_slots.get(i).copied().unwrap_or(false);
        let found = files.iter().enumerate().position(|(i, (f, _))| unused(i) && f == file).or_else(|| {
            files.iter().enumerate().position(|(i, (f, _))| {
                let p = Path::new(f);
                unused(i) && p.file_stem() == stem && p.extension().is_some_and(|e| e != "dbf" && e != "shx" && e != "prj")
            })
        });
        let mut found: Vec<(usize, Option<String>)> = found.into_iter().map(|i| (i, None)).collect();
        let mut numbered_files: Vec<(usize, &str, String)> = files
            .iter()
            .enumerate()
            .filter(|(i, (f, _))| unused(*i) && Path::new(f).extension().is_some_and(|e| e != "dbf" && e != "shx" && e != "prj"))
            .filter_map(|(i, (f, _))| numbered_output(&job.tool, file, f).map(|(kind, number)| (i, kind, number.to_string())))
            .collect();
        numbered_files.sort_by(|(_, _, a), (_, _, b)| numeric_text_cmp(a, b));
        found.extend(numbered_files.into_iter().map(|(i, kind, number)| (i, Some(format!("{kind}{number}")))));
        for (i, suffix) in found {
            if let Some(slot) = used_slots.get_mut(i) {
                if *slot {
                    continue;
                }
                *slot = true;
            }
            let Some((f, bytes)) = files.get_mut(i) else { continue };
            let (layer_name, was_shortened) = match suffix.as_deref() {
                None => (name.clone(), false),
                Some(suffix) => {
                    let suffix_text = format!(" {suffix}");
                    let chosen = numbered(name, &suffix_text, |candidate| used_names.iter().any(|u| u.eq_ignore_ascii_case(candidate)));
                    let unclipped = chosen.strip_prefix(name.as_str()).is_some_and(|rest| rest.starts_with(&suffix_text));
                    (chosen, !unclipped)
                }
            };
            let blocks = if Path::new(f.as_str()).extension().is_some_and(|e| e.eq_ignore_ascii_case("csv")) {
                match csv_blocks(bytes) {
                    Ok(b) => b,
                    Err(e) => {
                        messages.push(format!("{layer_name}: {e}"));
                        continue;
                    }
                }
            } else {
                Vec::new()
            };
            let mut emptied = 0;
            if blocks.len() < 2 {
                if let Some(l) =
                    load_csv_part(f, bytes, &layer_name, job, dir, &mut messages, &mut losses, &mut emptied, budget_remaining.as_mut())
                {
                    layers.push(l);
                    used_names.push(layer_name.clone());
                    if was_shortened {
                        shortened_names += 1;
                    }
                }
                emptied_note(&layer_name, emptied, &mut losses);
                continue;
            }
            // A report made of tables of different widths (Generalized Linear Regression's model
            // block, then its terms, #4501): each is read as its own table under its own header, so
            // none loses the columns past the first's. The first keeps the output's name; the others
            // are named after their header's first cell.
            // The names given (each block's, read or not) and the tables read, which the note lists:
            // one that wasn't read has said why.
            let (mut given, mut read) = (Vec::new(), Vec::new());
            for (i, block) in blocks.iter().enumerate() {
                let block_name = if i == 0 { layer_name.clone() } else { block_name(&layer_name, bytes, block, &given, &job.tables) };
                let mut part = bytes.get(block.clone()).unwrap_or_default().to_vec();
                if let Some(l) =
                    load_csv_part(f, &mut part, &block_name, job, dir, &mut messages, &mut losses, &mut emptied, budget_remaining.as_mut())
                {
                    layers.push(l);
                    read.push(block_name.clone());
                }
                given.push(block_name);
            }
            emptied_note(&layer_name, emptied, &mut losses);
            if !read.is_empty() {
                used_names.extend(read.iter().cloned());
                if was_shortened {
                    shortened_names += 1;
                }
                messages.push(blocks_note(&layer_name, blocks.len(), &read));
            }
        }
    }
    if shortened_names > 0 {
        let what = if shortened_names == 1 { "output name was" } else { "output names were" };
        messages.push(format!("{}: {shortened_names} numbered {what} cut to fit within {MAX_OUTPUT_NAME} characters", job.name));
    }
    // PCA's report comes back as a table: as a message, diagnostics redaction would leave nothing
    // of it to read or to give Inverse PCA.
    if job.tool == "principal_component_analysis"
        && let Some((_, name)) = job.outputs.iter().find(|(f, _)| f == PCA_REPORT)
        && let Some(report) = outputs.get("report")
    {
        match pca_report_table(name, report) {
            Ok((table, empty, unusable)) => {
                emptied_note(name, empty, &mut losses);
                let next = match unusable {
                    None => "To reverse the components, give Inverse PCA that name in 'pca_report'".to_string(),
                    Some(why) => format!("Inverse PCA can't use it: {why}"),
                };
                messages.push(format!("{}: the report is in the table '{name}'. {next}", job.name));
                layers.push(OutputLayer::Table(table));
                outputs.remove("report");
            }
            Err(why) => losses.push(LossMessage {
                code: LossCode::DroppedValue,
                text: format!("{}: no report table was made for Inverse PCA: {why}", job.name),
            }),
        }
    }
    // Statistics and other results the tool returns rather than writes (paths of the outputs,
    // which came back as layers, are left out).
    for (k, v) in &outputs {
        let text = match v {
            Value::String(s)
                if job.outputs.iter().any(|(f, _)| s == f || s.ends_with(&format!("/{f}")) || s.ends_with(&format!("\\{f}"))) =>
            {
                continue;
            }
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        let text: String = text.chars().take(2000).collect();
        messages.push(format!("{}: {text}", label_of(k)));
    }
    // The staging note alone says how the run was set up, not what it gave.
    if layers.is_empty() && messages.len() + losses.len() == usize::from(job.staging.is_some()) {
        messages.push(format!("{} finished without output", job.name));
    }
    ToolResult { findings: None, losses, output: Output::Layers(layers), messages }
}

/// Runs a tool to completion: natively through the `geolibre` program; in the browser the
/// runner is asynchronous, so the app uses [`prepare`] and [`finish`] around it instead.
fn run(spec: &ToolSpec, inputs: &dyn Inputs, params: &Value) -> Result<ToolResult, String> {
    let job = prepare(spec, inputs, params)?;
    #[cfg(not(target_arch = "wasm32"))]
    {
        native::run(&job).map_err(|e| rustgis_data::error::ErrorCode::with_context(&e, spec.name))
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = job;
        Err(format!("{}: in the browser, run GeoLibre tools from the Tools pane", spec.name))
    }
}

/// Runs the immutable native choice supplied by the engine. Development-process bytes remain
/// unsandboxed and unattested, exactly as for the ordinary runner.
#[cfg(not(target_arch = "wasm32"))]
pub fn run_pinned(
    tool: &ResolvedTool,
    inputs: &dyn Inputs,
    params: &Value,
    pin: &runner::ResolvedRunner,
    live: &dyn Fn() -> Result<(), String>,
) -> Result<ToolResult, String> {
    pin.check()?;
    live()?;
    let job = tool.prepare(inputs, params)?;
    native::run_pinned(&job, pin, live)
}

#[cfg(test)]
mod tests;
