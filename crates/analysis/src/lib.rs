//! L2: geoprocessing tools.
//!
//! Each tool is a [`ToolSpec`]: an id, a toolbox, parameters for the Tools pane, and a
//! pure `run` function over datasets. Inputs refer to layers by name through [`Inputs`].
//! The geometry tools and topology checks work in the analysis plane
//! ([`rustgis_geom::lonlat_to_plane`]: Web Mercator meters within ±85.05°, continued beyond to
//! the poles), radius searches in Web Mercator meters (on the ground when the center or the
//! feature's box reaches beyond 85.05°, see [`network::within`]), and buffers are geodesic: drawn
//! in a projection centered on each feature (see [`geodesic`]) so a 100 km buffer is 100 km on the
//! ground.
//!
//! Tools from external suites (the GeoLibre/Whitebox tools in `rustgis-geolibre`, and plugins
//! in `rustgis-plugins`) join the built-in ones through [`register_external`]: they're listed by [`tools`], found by
//! [`tool`] and run by [`run`] like the rest.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub(crate) mod apart;
pub mod attribute_join;
pub mod control;
pub mod convert;
pub mod density;
pub mod dggs;
mod edge_index;
pub(crate) mod extent_index;
pub mod findings;
pub mod geodesic;
pub mod georef;
pub mod heights;
mod join;
mod knn;
pub mod kriging;
mod merge;
mod multipoint;
pub mod network;
pub mod neural;
mod parallel;
mod parameters;
mod pole_loops;
pub mod rasterops;
mod repair;
pub mod selection;
pub mod sketch_edit;
mod source_values;
mod stats;
pub mod tissot;
mod tools;
pub mod topology;
pub mod trend;
mod validity;
pub mod warp;

pub use attribute_join::{DuplicateStrategy, JoinFieldOptions, JoinFieldReport, join_field, join_field_within};
pub use density::{
    DENSITY_CELLS_FLOOR, KernelType, MAX_DENSITY_WORK, auto_cell_size, kernel_density, max_density_cells, points_extent,
    resolve_grid_extent, silverman_bandwidth,
};
pub use parallel::scratch_budget;
pub use parameters::StatisticList;
pub use tools::{
    DEGREES_HOLD, FieldsRead, PLAUSIBLE_ELEVATION, SimplifyNotes, TOOLS, area_reads, beyond_degrees, fields_read,
    find_field_case_insensitive, holds_coordinates, in_its_units, layer_raster_crs, max_buffer_bytes, mercator_cut, min_pad, padded_around,
    param_applies, past_pole, points_from, points_held_in_degrees, points_in, projected_crs, raster_crs, raster_crs_in, simplify_geometry,
    simplify_shape, whole_u64, zonal_bands,
};

use rustgis_data::Dataset;
use serde_json::Value;

/// Whether a tool that works in its first input's own system ([`ToolSpec::works_in_own_system`]),
/// and the Geostatistical Wizard, works in `crs`: a projected system, whose coordinates are a
/// plane's. Longitude/latitude, Web Mercator and the other world projections (whose plane has the
/// antimeridian as a seam and the poles as lines,
/// [`rustgis_data::raster::Crs::is_world_projection`]), and other geographic or geocentric
/// systems, keep the longitude/latitude path, whose plane and geodesics their coordinates need. So
/// does a system whose conversion can't be made or gives no parameters, whose unit and axes
/// ([`rustgis_data::raster::Crs::unit_and_axes`]) aren't known. A local engineering system
/// ([`rustgis_data::raster::Crs::Engineering`]) is a plane in metres, east and north.
pub fn works_in(crs: rustgis_data::raster::Crs) -> bool {
    if crs == rustgis_data::raster::Crs::Engineering {
        return true;
    }
    crs != rustgis_data::raster::Crs::LonLat
        && !crs.is_world_projection()
        && !crs.is_geographic()
        && !crs.is_geocentric()
        && crs.transformer().is_ok_and(|t| t.params().is_some())
}

/// Parameter kinds, which the Tools pane turns into widgets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParamKind {
    /// Any layer.
    Layer,
    /// A polygon layer.
    PolygonLayer,
    /// A point layer.
    PointLayer,
    /// A line layer (#2643).
    LineLayer,
    /// A field of the associated input (the longest `<input>_` name prefix, else the first layer).
    Field,
    /// Several field names entered as text, with suggestions from the associated input (tools
    /// whose runner takes the list as one string). The runner defines the list syntax;
    /// suggestions append comma-separated names.
    FieldNames,
    /// A numeric field of the associated input.
    NumericField,
    /// A field of the associated input that can hold coordinates: a numeric field, or a text field
    /// with numbers written in it (see [`holds_coordinates`]).
    CoordinateField,
    /// Ordered field names from the named input; accepts the existing string or array values.
    Fields {
        input: &'static str,
    },
    /// Ordered field/statistic objects from the named input, using the existing JSON keys.
    FieldStatistics {
        input: &'static str,
        statistics: StatisticList,
    },
    Number,
    Text,
    /// An expression in the language of queries (`pop_est > 1000000`), read against the
    /// associated input: text, marked apart from plain text for whoever completes it.
    Expression,
    /// One of a fixed list of choices.
    Choice(&'static [&'static str]),
    /// A raster layer.
    RasterLayer,
    /// Any vector layer (no standalone tables).
    VectorLayer,
    /// Several raster layers, in order: their names (or file paths) separated by `;`.
    RasterLayers,
    /// Several vector layers, in order: their names (or file paths) separated by `;`.
    VectorLayers,
    /// On or off.
    Bool,
    /// A file path, or the name of a file selected in the browser.
    Path,
    /// A file written by the tool, not an input to read. Native callers supply a destination;
    /// browser callers supply a download name (or use the tool's suggested name).
    SaveFile {
        ext: &'static str,
    },
}

#[derive(Clone, Copy, Debug)]
pub struct ParamSpec {
    pub name: &'static str,
    pub label: &'static str,
    pub kind: ParamKind,
    pub required: bool,
    /// Default value as JSON text (`"10"`, `"\"km\""`), or empty.
    pub default: &'static str,
    /// A longer description, shown on hover (may be empty).
    pub help: &'static str,
}

/// The rows a tool selects, a bit a row: about 15.5 MiB for 130 million rows, where their numbers
/// would take 1 GiB.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RowBitmap {
    words: Vec<u64>,
    selected: usize,
}

impl RowBitmap {
    /// No rows.
    pub fn new() -> Self {
        Self::default()
    }

    /// Room for rows `0..new_len`, its growth charged to `kept` when it is kept across a run's
    /// pieces, or an error when the memory isn't there.
    pub fn try_grow(&mut self, new_len: usize, kept: Option<&rustgis_data::memory::Kept>) -> Result<(), String> {
        const NO_ROOM: &str = "not enough memory to hold the selection bitmap; filter or clip the layer first";
        let need = new_len.div_ceil(64);
        if let Some(extra) = need.checked_sub(self.words.len()).filter(|&e| e > 0) {
            match kept {
                Some(kept) => kept.reserve(&mut self.words, extra, NO_ROOM)?,
                None => self.words.try_reserve(extra).map_err(|_| NO_ROOM.to_string())?,
            }
            self.words.resize(need, 0);
        }
        Ok(())
    }

    /// Selects `row`, which [`Self::try_grow`] made room for (a row past that is ignored).
    #[inline]
    pub fn set(&mut self, row: usize) {
        let word = row >> 6;
        let mask = 1u64 << (row & 63);
        if let Some(slot) = self.words.get_mut(word)
            && (*slot & mask) == 0
        {
            *slot |= mask;
            self.selected += 1;
        }
    }

    /// How many rows are selected.
    #[inline]
    pub fn count_ones(&self) -> usize {
        self.selected
    }

    /// The bytes it holds.
    #[inline]
    pub fn storage_bytes(&self) -> usize {
        self.words.len().saturating_mul(std::mem::size_of::<u64>())
    }

    /// The selected rows, ascending.
    pub fn iter_ones(&self) -> impl Iterator<Item = usize> + '_ {
        self.words.iter().enumerate().flat_map(|(wi, &word)| {
            let mut w = word;
            let base = wi << 6;
            std::iter::from_fn(move || {
                if w == 0 {
                    return None;
                }
                let tz = w.trailing_zeros() as usize;
                w &= w - 1;
                Some(base + tz)
            })
        })
    }

    /// The selected rows' numbers, ascending.
    pub fn to_vec(&self) -> Vec<usize> {
        let mut out = Vec::with_capacity(self.selected);
        out.extend(self.iter_ones());
        out
    }
}

/// What a tool produced.
#[derive(Clone, Debug)]
pub enum Output {
    /// A new layer to add to the map.
    Layer(Dataset),
    /// Rows to select in an existing layer.
    Selection { layer: String, rows: Vec<usize> },
    /// Rows to select in an existing layer read in pieces, a bit a row: such a layer can have
    /// more rows than their numbers would fit in memory.
    SelectionBitmap { layer: String, rows: RowBitmap },
    /// An existing layer's dataset replaced (e.g. new fields).
    Update { layer: String, dataset: Dataset },
    /// A standalone table.
    Table(Dataset),
    /// Several new layers and tables (external tools can write more than one output).
    Layers(Vec<OutputLayer>),
    /// A downloadable file, never added to the map as a layer.
    File { file_name: String, bytes: Vec<u8> },
}

/// One output of [`Output::Layers`].
#[derive(Clone, Debug)]
pub enum OutputLayer {
    Vector(Dataset),
    /// A raster file, kept as its bytes so the project can embed it.
    Raster {
        name: String,
        file_name: String,
        bytes: Vec<u8>,
    },
    Table(Dataset),
}

/// A raster layer handed to a tool: its file (on disk or embedded), or failing that the pixels.
pub struct RasterInput<'a> {
    pub raster: &'a rustgis_data::raster::Raster,
    /// The file it was read from, when it is on disk.
    pub path: Option<&'a str>,
    /// The file's name and bytes, when it is embedded in the project.
    pub embedded: Option<(&'a str, &'a [u8])>,
    /// When true, `raster` holds only header metadata for coordinate checks (a preview whose
    /// overview has not loaded): staging must pass `path` on disk and refuse if missing rather
    /// than serializing the placeholder grid.
    pub header_only: bool,
}

#[derive(Clone, Debug)]
pub struct ToolResult {
    pub output: Output,
    /// Ordinary messages. Classified losses appear in `losses` only.
    pub messages: Vec<String>,
    /// Losses identified by the producer. Consumers that display plain text read both
    /// `messages` and the text of these losses.
    pub losses: Vec<rustgis_data::loss::LossMessage>,
    /// What a check found, feature by feature, for the session to keep beside the layer it
    /// checked (Check Geometry's). `None` for every other tool.
    pub findings: Option<Box<findings::GeometryFindings>>,
}

/// A seekable input, such as a browser File read in blocks inside a worker.
pub trait FileReader: std::io::Read + std::io::Seek {}
impl<T: std::io::Read + std::io::Seek> FileReader for T {}

/// Access to the map's layers by name.
pub trait Inputs {
    /// Full-resolution block reader for Zonal Statistics, if the raster is read in place.
    fn zone_raster(&self, _layer: &str) -> Option<&dyn rasterops::ZoneRaster> {
        None
    }

    /// The id changes on every new selection, even if the file name stays the same.
    fn file_reader(&self, _key: &str, _name: &str) -> Option<(u64, Box<dyn FileReader>)> {
        None
    }

    #[cfg(not(target_arch = "wasm32"))]
    /// Open a named local input after the host has authorized the tool.
    fn open_input(&self, _path: &str, what: &str) -> Result<Box<dyn FileReader>, String> {
        Err(format!("{what} requires local file access"))
    }

    /// A vector layer or table by name, in the system the tool works in: longitude/latitude, or
    /// for a tool that works in its first input's own system ([`ToolSpec::works_in_own_system`]),
    /// that system when it is a projected one. Its outputs are made in the same system.
    fn dataset(&self, layer: &str) -> Option<&Dataset>;
    /// The system the run works in: the one [`Inputs::dataset`] gives layers in, and its outputs
    /// are made in. Longitude/latitude unless the tool works in its first input's own projected
    /// system ([`ToolSpec::works_in_own_system`]); the run's plane follows it ([`convert::Plane`]).
    fn work_crs(&self) -> rustgis_data::raster::Crs {
        rustgis_data::raster::Crs::LonLat
    }
    /// The project's coordinate system (#2032 C3a), when it has one: the system a grid made from a
    /// layer in degrees, or with no system, is made in when the run names none
    /// ([`tools::raster_crs_in`]).
    fn project_crs(&self) -> Option<rustgis_data::raster::Crs> {
        None
    }
    /// The standalone tables' names. A table output of one of these names replaces that table, so a
    /// tool naming tables of its own keeps off them.
    fn table_names(&self) -> Vec<String> {
        Vec::new()
    }
    /// A standalone table by its id: an input given as a number, which no name is taken for.
    fn table(&self, _id: u32) -> Option<&Dataset> {
        None
    }
    /// The rows selected in a standalone table given by its id ([`Inputs::table`]). Empty means every row.
    fn table_selection(&self, _id: u32) -> &[usize] {
        &[]
    }
    /// The rows of a layer a tool reads: its selection, and the features its definition query
    /// keeps. Empty means every row.
    fn selection(&self, layer: &str) -> &[usize];
    /// Whether `layer` has a row restriction that admits no rows (such as one input of Merge
    /// lying wholly outside the environment's extent), so an empty [`Inputs::selection`] means
    /// no rows rather than every row.
    fn is_empty_selection(&self, _layer: &str) -> bool {
        false
    }
    /// The rows of `layer` inside the environment's extent, for an input they are kept apart from
    /// [`Inputs::selection`] for: one read whatever is selected or queried (`countPoints`'s
    /// `polygons`), or Tabulate Intersection's zones where the same layer is its classes, which stay
    /// whole. Empty means no environment extent restricts the layer.
    fn extent_rows(&self, _layer: &str) -> &[usize] {
        &[]
    }
    /// The rows of a layer a tool told to read every feature whatever is selected reads (Check
    /// Geometry's and Export Features' `selectedOnly: false`): those its definition query keeps.
    /// Empty means every row, as where there is no definition query.
    fn query_rows(&self, _layer: &str) -> &[usize] {
        &[]
    }
    /// A layer read a piece at a time rather than whole, for a tool that keeps none of its
    /// features once it is done with them (Clip's input): each piece in turn, every row of it, in
    /// the layer's order and the system the run works in, to `visit`; [`Inputs::dataset`] then
    /// gives the layer with no features, its fields and system as whole. `None` where the layer
    /// is read whole, as by default. An error of `visit`'s ends the read and is returned.
    fn pieces(&self, _layer: &str, _visit: &mut dyn FnMut(&Dataset) -> Result<(), String>) -> Option<Result<(), String>> {
        None
    }
    /// The one budget a run reading a layer in pieces ([`Inputs::pieces`]) charges what it keeps
    /// across them to, shared with what the inputs keep of the pieces themselves (the read rows'
    /// ids). `None` where nothing is read in pieces; a tool then plans its own.
    fn kept(&self) -> Option<&rustgis_data::memory::Kept> {
        None
    }
    /// The rings that loop around a pole in the pieces [`Inputs::pieces`] gave of `layer`, and the
    /// features that have any ([`rustgis_data::pole_loop_count`]): [`Inputs::dataset`] has none of
    /// those features left to count them in. `None` where the layer was read whole.
    fn pieces_pole_loops(&self, _layer: &str) -> Option<(usize, usize)> {
        None
    }
    /// A raster layer by name.
    fn raster(&self, _layer: &str) -> Option<RasterInput<'_>> {
        None
    }
    /// Whether `layer` names a raster layer, its pixels read or not: a tool that reads features
    /// or rows refuses it rather than read it as a table with no rows (#4242).
    fn is_raster(&self, _layer: &str) -> bool {
        false
    }
    /// A vector layer by name as it is held, in its own system ([`Dataset::coord_crs`]), all of
    /// its features, for what is measured of it whole: an interpolation's `extent` naming it
    /// (#4071). Not for reading its rows, which [`Inputs::dataset`] gives in the run's system.
    /// `Some(Err)` says why a layer can't be given whole. By default, [`Inputs::dataset`]'s.
    fn own_dataset(&self, layer: &str) -> Option<Result<&Dataset, String>> {
        self.dataset(layer).map(Ok)
    }
    /// The active map's coordinate system, for a plugin tool's layer parameter that asks for its
    /// features in it (`"crs": "map"`, #1934): Web Mercator for the globe, or the projection's
    /// EPSG system. An error says why there is none to give (no map, another body's, a projection
    /// with no EPSG code).
    fn map_crs(&self) -> Result<rustgis_data::raster::Crs, String> {
        Err("there is no map to take a coordinate system from".into())
    }
    /// The active map's flat projection, for tools that show what it does to the Earth (Tissot's
    /// indicatrix): its name. `None` when there's no map or it is a globe.
    fn projection_name(&self) -> Option<String> {
        None
    }
    /// A longitude/latitude point on the active map's projection plane, in metres. `None` where
    /// the projection doesn't reach, or with no flat map ([`Inputs::projection_name`]).
    fn project(&self, _c: rustgis_geom::Coord) -> Option<rustgis_geom::Coord> {
        None
    }
    /// A point of the active map's projection plane, in metres, back to longitude/latitude: the
    /// inverse of [`Inputs::project`], for a tool that lays something out on that plane (the
    /// anchored hexagon grid). `None` where the projection doesn't reach, or with no flat map.
    fn unproject(&self, _m: rustgis_geom::Coord) -> Option<rustgis_geom::Coord> {
        None
    }
    /// The meridian where the active map's flat projection wraps from one side to the other, not
    /// normalised (330 for one centred on 150°E): 180 for Web Mercator, `None` for a projection
    /// limited to an area of use, or with no flat map.
    fn map_edge(&self) -> Option<f64> {
        None
    }
    /// The longitude/latitude extent the map's view shows, when there is a view.
    fn view_extent(&self) -> Option<rustgis_geom::Extent> {
        None
    }

    /// Builds a vector-tile archive without coupling the analysis crate to the tile crate.
    /// `file_name` is the file it is for, which a refusal names.
    fn vector_to_pmtiles(
        &self,
        _dataset: &Dataset,
        _rows: &[usize],
        _min_zoom: u8,
        _max_zoom: u8,
        _source_layer: &str,
        _file_name: &str,
    ) -> Result<(Vec<u8>, Vec<String>), String> {
        Err("vector-to-PMTiles export is unavailable in this input provider".into())
    }

    /// Builds a raster tile archive with the layer's existing display style, for the file
    /// `file_name`, which a refusal names.
    fn raster_to_pmtiles(&self, _layer: &str, _min_zoom: u8, _max_zoom: u8, _webp: bool, _file_name: &str) -> Result<Vec<u8>, String> {
        Err("raster-to-PMTiles export is unavailable in this input provider".into())
    }
}

pub struct ToolSpec {
    pub id: &'static str,
    pub name: &'static str,
    pub toolbox: &'static str,
    pub summary: &'static str,
    pub params: &'static [ParamSpec],
    pub run: fn(&dyn Inputs, &Value) -> Result<ToolResult, String>,
}

/// The built-in tools that work in their first input's own coordinate system when it is a
/// projected one, rather than in longitude/latitude ([`ToolSpec::works_in_own_system`]): those
/// whose results don't depend on the system's units or shape beyond what the input's own
/// coordinates give (attributes, vertices, envelopes, validity), the overlays and spatial
/// relations, worked on in its plane rather than the analysis plane, and the tools that measure
/// distances in metres, measured flat there in its unit ([`convert::own_length`]). Areas they
/// report are still measured on the ground.
const OWN_SYSTEM_TOOLS: &[&str] = &[
    "summaryStatistics",
    "pivotTable",
    "joinField",
    "selectByAttributes",
    "exportFeatures",
    "setValuesToNull",
    "polygonToLine",
    "splitLineAtVertices",
    "featureEnvelopeToPolygon",
    "unsplitLine",
    "featureVerticesToPoints",
    "merge",
    "checkGeometry",
    "repairGeometry",
    "compareRepairs",
    // Overlays and spatial relations, worked on in the system's plane (#2032 C2e-2).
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
    "countPoints",
    "selectByLocation",
    "spatialJoin",
    // Distances in metres, measured flat in the system's unit (#2032 C2e-3).
    "buffer",
    "simplify",
    "pointsAlongLines",
    "near",
    // Arcs drawn in the system's own plane, their height flat there.
    "bendLines",
    // Grids and zones on rasters, from the system's own coordinates (#2032 C2e-4).
    "lidarGrid",
    "idwInterpolation",
    "kriging",
    "kernelDensity",
    "zonalStats",
    "tabulateArea",
    // Neighbors of points (nearest or in a distance band) measured in the system's own plane.
    "getisOrdGiStar",
    // A point's x and y in the system's own unit, areas and lengths still on the ground; networks
    // searched on the ground, kept under the layer as it is held (#2032 C2e-5).
    "calculateGeometry",
    "traceNetwork",
    "serviceArea",
    "odCostMatrix",
];

impl ToolSpec {
    /// Whether the tool works in its first input's own coordinate system when that is a projected
    /// one: its inputs are given to it in that system ([`Inputs::dataset`]), the others converted
    /// into it, and its outputs are held there. Every other tool, and every external one, works in
    /// longitude/latitude.
    ///
    /// Distances in metres are measured flat there, in the system's unit (#2032 C2e-3).
    pub fn works_in_own_system(&self) -> bool {
        OWN_SYSTEM_TOOLS.contains(&self.id) && TOOLS.iter().any(|t| std::ptr::eq(t, self))
    }

    /// What the tool does with the heights (Z) and measures (M) of the features it reads: `None`
    /// for one that writes no features made of them, and for an external tool, which says itself
    /// what it does.
    pub fn heights(&self) -> Option<heights::Heights> {
        heights::of_tool(self.id).filter(|_| TOOLS.iter().any(|t| std::ptr::eq(t, self)))
    }

    /// Whether the tool, though it works in its first input's own system, always measures lengths
    /// and areas on the WGS 84 ellipsoid (the last of [`OWN_SYSTEM_TOOLS`]): a local engineering
    /// drawing, with no place there, can't be measured by it. (`countPoints` measures on the
    /// ellipsoid only when summarizing lines or polygons, which callers check from its input.)
    pub fn measures_on_the_ground(&self) -> bool {
        matches!(self.id, "calculateGeometry" | "serviceArea" | "odCostMatrix" | "traceNetwork")
    }

    /// Whether the tool crosses its inputs' edges with each other's (overlays and spatial
    /// relations) or measures to them (Near), where how an edge runs between its vertices decides
    /// the result, not only where they are: a run in its first input's own system then says when
    /// another input's edges, converted into it, run far from where a run in longitude/latitude
    /// takes them.
    pub fn reads_edges(&self) -> bool {
        matches!(
            self.id,
            "clip"
                | "erase"
                | "intersect"
                | "identity"
                | "union"
                | "symmetricalDifference"
                | "update"
                | "split"
                | "countPoints"
                | "selectByLocation"
                | "spatialJoin"
                | "near"
        )
    }

    /// Whether the tool reads the geometry of the layer its parameter `param` names, rather than
    /// only its attributes (Join Field's join table, XY Table To Point's table): one whose geometry it
    /// doesn't read needn't be converted into the system it works in.
    pub fn reads_geometry_of(&self, param: &str) -> bool {
        !matches!((self.id, param), ("joinField", "joinTable") | ("xyTableToPoint", "input"))
    }
}

/// Runs an external tool (the spec says which).
pub type ExternalRunner = fn(&ToolSpec, &dyn Inputs, &Value) -> Result<ToolResult, String>;

/// Where external tools come from: called the first time the tools are listed, and again after
/// [`reload_external`].
pub type ExternalProvider = fn() -> Vec<ToolSpec>;

/// One external tool suite: its tools are loaded lazily and leaked (each load lives as long as
/// the app, and reloads are rare: the user installs a suite or a plugin), so specs can be handed
/// out as `&'static`.
struct Source {
    key: &'static str,
    provider: ExternalProvider,
    runner: ExternalRunner,
    tools: Option<&'static [ToolSpec]>,
    generation: u64,
}

static SOURCES: std::sync::RwLock<Vec<Source>> = std::sync::RwLock::new(Vec::new());

/// Adds an external tool suite under `key` (the GeoLibre tools, plugins). Only the first
/// registration of a key counts; the provider runs lazily, so registering costs nothing until a
/// tool list is needed.
pub fn register_external(key: &'static str, provider: ExternalProvider, runner: ExternalRunner) {
    if let Ok(mut v) = SOURCES.write()
        && !v.iter().any(|s| s.key == key)
    {
        v.push(Source { key, provider, runner, tools: None, generation: 0 });
    }
}

/// The tools of the suite registered as `key` (empty when there is none).
pub fn external_tools_of(key: &str) -> &'static [ToolSpec] {
    if let Ok(v) = SOURCES.read()
        && let Some(tools) = v.iter().find(|s| s.key == key).and_then(|s| s.tools)
    {
        return tools;
    }
    // Discovery is an explicit loading API. A reload while the provider runs must not
    // publish the superseded result as the current schema.
    static LOADING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let Ok(_loading) = LOADING.lock() else { return &[] };
    let (provider, generation) = match SOURCES.read() {
        Ok(v) => match v.iter().find(|s| s.key == key) {
            Some(Source { tools: Some(t), .. }) => return t,
            Some(s) => (s.provider, s.generation),
            None => return &[],
        },
        Err(_) => return &[],
    };
    let tools = std::panic::catch_unwind(provider).unwrap_or_else(|_| {
        log::error!("the external tools '{key}' failed to load");
        Vec::new()
    });
    match SOURCES.write() {
        Ok(mut v) => match v.iter_mut().find(|s| s.key == key && s.generation == generation) {
            Some(s) => s.tools.get_or_insert_with(|| Box::leak(tools.into_boxed_slice())),
            None => {
                log::info!("{} external tool schema(s) from '{key}' discarded after its registration changed during loading", tools.len());
                &[]
            }
        },
        Err(_) => &[],
    }
}

/// The external tools of every suite, in registration order (empty when none are registered).
pub fn external_tools() -> Vec<&'static ToolSpec> {
    let keys: Vec<&'static str> = SOURCES.read().map(|v| v.iter().map(|s| s.key).collect()).unwrap_or_default();
    keys.into_iter().flat_map(external_tools_of).collect()
}

/// Loads every suite's tools again the next time they're needed.
pub fn reload_external() {
    if let Ok(mut v) = SOURCES.write() {
        for s in v.iter_mut() {
            s.tools = None;
            s.generation = s.generation.saturating_add(1);
        }
    }
}

/// Loads the tools of the suite `key` again the next time they're needed (it was installed,
/// located or removed, or a plugin was).
pub fn reload_external_of(key: &str) {
    if let Ok(mut v) = SOURCES.write()
        && let Some(s) = v.iter_mut().find(|s| s.key == key)
    {
        s.tools = None;
        s.generation = s.generation.saturating_add(1);
    }
}

/// Every tool: the built-in ones, then the external ones.
pub fn tools() -> impl Iterator<Item = &'static ToolSpec> {
    TOOLS.iter().chain(external_tools())
}

/// The suite an external tool comes from, with its runner (`None` for a built-in tool).
fn source_of(spec: &ToolSpec) -> Option<(&'static str, ExternalRunner)> {
    // By id, not by address: a spec handed out before a reload (an open tool form) is still
    // the same tool.
    if TOOLS.iter().any(|t| std::ptr::eq(t, spec)) {
        return None;
    }
    let keys: Vec<(&'static str, ExternalRunner)> =
        SOURCES.read().map(|v| v.iter().map(|s| (s.key, s.runner)).collect()).unwrap_or_default();
    keys.into_iter().find(|(key, _)| external_tools_of(key).iter().any(|t| t.id == spec.id))
}

/// Whether a tool comes from an external suite.
pub fn is_external(spec: &ToolSpec) -> bool {
    source_of(spec).is_some()
}

/// The key of the suite a tool comes from (`None` for a built-in tool).
pub fn external_source(spec: &ToolSpec) -> Option<&'static str> {
    source_of(spec).map(|(k, _)| k)
}

pub fn tool(id: &str) -> Option<&'static ToolSpec> {
    let by_id = |t: &&ToolSpec| t.id.eq_ignore_ascii_case(id);
    let by_name = |t: &&ToolSpec| t.name.eq_ignore_ascii_case(id);
    // A built-in tool wins over an external one with the same name.
    tools().find(by_id).or_else(|| TOOLS.iter().find(by_name)).or_else(|| external_tools().into_iter().find(by_name))
}

/// A tool specification and its runner resolved together, before a later stage starts.
/// Reloading a suite does not replace either part of this value. Plugin callers must also
/// pin the plugin load: the plugins suite's runner alone does not identify that load.
#[derive(Clone, Copy)]
pub struct ResolvedTool {
    spec: &'static ToolSpec,
    source: Option<&'static str>,
    runner: Option<ExternalRunner>,
    generation: u64,
}

impl ResolvedTool {
    /// An external spec belongs to the exact currently published load, without name lookup.
    pub fn is_current(&self) -> bool {
        self.source.is_none_or(|source| {
            SOURCES.read().is_ok_and(|v| {
                v.iter().any(|s| {
                    s.key == source
                        && s.generation == self.generation
                        && s.tools.is_some_and(|tools| tools.iter().any(|spec| std::ptr::eq(spec, self.spec)))
                })
            })
        })
    }
    /// The immutable schema captured when this tool was resolved.
    pub fn spec(&self) -> &'static ToolSpec {
        self.spec
    }

    /// The captured external suite, or `None` for a built-in tool.
    pub fn source(&self) -> Option<&'static str> {
        self.source
    }

    /// Resolves defaults using this tool's original schema and suite classification.
    pub fn resolve_params(&self, params: &Value) -> Result<Value, String> {
        params_for(self.spec, params, self.runner.is_none())
    }
}

/// Resolves ids before names, with built-in names winning over external names, as [`tool`]
/// does. The owning suite and runner come from the same lookup as its specification.
pub fn resolve(name: &str) -> Option<ResolvedTool> {
    if TOOLS.iter().any(|t| t.id.eq_ignore_ascii_case(name)) {
        return resolve_published(name);
    }
    let _ = external_tools();
    resolve_published(name)
}

/// Published schemas only: this accessor never invokes a provider or performs discovery.
pub fn published_external_tools_of(key: &str) -> &'static [ToolSpec] {
    SOURCES.read().ok().and_then(|v| v.iter().find(|s| s.key == key).and_then(|s| s.tools)).unwrap_or(&[])
}

/// Lists builtins and currently published external schemas without initializing any source.
pub fn published_tools() -> impl Iterator<Item = &'static ToolSpec> {
    let external: Vec<_> = SOURCES.read().map(|v| v.iter().flat_map(|s| s.tools.unwrap_or(&[]).iter()).collect()).unwrap_or_default();
    TOOLS.iter().chain(external)
}

/// The "; did you mean …?" ending for a tool name that no published tool has: up to three
/// published tools closest to it by id and name, or nothing when none is close. Text only:
/// nothing runs in place of the tool asked for.
pub fn tool_suggestions(name: &str) -> String {
    let tools: Vec<&ToolSpec> = published_tools().collect();
    let ids = rustgis_data::suggest::closest(name, tools.iter().map(|t| (t.id, t.name)), rustgis_data::suggest::MAX);
    rustgis_data::suggest::did_you_mean(&ids, "")
}

/// Resolves only published schemas and captures the same publication's runner and generation.
/// IDs precede names; builtin display names, then a built-in tool's former name
/// ([`FORMER_NAMES`]), precede external display names. Missing publication
/// remains missing until trusted native startup or an explicitly authorized loading action.
pub fn resolve_published(name: &str) -> Option<ResolvedTool> {
    let builtin = |spec| ResolvedTool { spec, source: None, runner: None, generation: 0 };
    if let Some(spec) = TOOLS.iter().find(|t| t.id.eq_ignore_ascii_case(name)) {
        return Some(builtin(spec));
    }
    let v = SOURCES.read().ok()?;
    let external: Vec<_> = v
        .iter()
        .flat_map(|s| {
            s.tools.unwrap_or(&[]).iter().map(move |spec| ResolvedTool {
                spec,
                source: Some(s.key),
                runner: Some(s.runner),
                generation: s.generation,
            })
        })
        .collect();
    external
        .iter()
        .find(|r| r.spec.id.eq_ignore_ascii_case(name))
        .copied()
        .or_else(|| TOOLS.iter().find(|t| t.name.eq_ignore_ascii_case(name)).map(builtin))
        .or_else(|| {
            let id = FORMER_NAMES.iter().find(|(old, _)| old.eq_ignore_ascii_case(name))?.1;
            TOOLS.iter().find(|t| t.id == id).map(builtin)
        })
        .or_else(|| external.into_iter().find(|r| r.spec.name.eq_ignore_ascii_case(name)))
}

/// Built-in tools' display names before a rename, and the ids they name: a script or notebook
/// saved with the old name still runs the tool, after the built-in names have had their turn and
/// before an external tool's name, as when the old name was the built-in's own.
const FORMER_NAMES: &[(&str, &str)] = &[("A5 Grid", "a5Grid"), ("Aggregate Points to A5", "a5Aggregate")];

/// The runner for external tools; never called (external specs carry the runner's id).
pub fn external_placeholder(_: &dyn Inputs, _: &Value) -> Result<ToolResult, String> {
    Err("this tool runs through the external suite".into())
}

/// A tool's parameters with defaults filled in, or an error naming a missing required one.
/// [`run`] does this first; a host that runs an external tool another way (the browser's
/// asynchronous runner) does it too, so both check parameters the same way.
pub fn resolve_params(spec: &ToolSpec, params: &Value) -> Result<Value, String> {
    params_for(spec, params, source_of(spec).is_none())
}

/// The keys of `params` that `spec` doesn't read, for an error that a required parameter is
/// missing (#2307): a misspelled key is the likely reason, and a failed run's warnings are taken
/// back, so the error says it: " (given 'clips', which Clip doesn't read)". Empty when there are
/// none. Bounded as [`quoted_keys`] bounds them. A caller adding it to an error the tool gave
/// checks for this exact text, so it isn't said twice.
pub fn unread(spec: &ToolSpec, params: &Value) -> String {
    let Some(given) = params.as_object() else { return String::new() };
    let unknown: Vec<&str> = given.keys().map(String::as_str).filter(|k| !is_expected_key(spec, params, k)).collect();
    if unknown.is_empty() {
        return String::new();
    }
    format!(" (given {}, which {} doesn't read)", quoted_keys(unknown), spec.name)
}

/// Parameter keys a command or tool was given but doesn't read, quoted for a notice or an error
/// (#194, #2307): `'a', 'b', 'c', 'd', 'e', 2 more`. Bounded, since the keys come from the caller:
/// the first five, sorted, each cut to 40 characters, then how many more.
pub fn quoted_keys(mut unknown: Vec<&str>) -> String {
    unknown.sort_unstable();
    // A control character (a newline, an escape) would reach a terminal as it is: shown as `?`.
    let clip = |k: &str| {
        let safe = k.chars().map(|c| if c.is_control() { '?' } else { c });
        if k.chars().count() > 40 { safe.take(40).chain(['…']).collect() } else { safe.collect::<String>() }
    };
    let mut said: Vec<String> = unknown.iter().take(5).map(|k| format!("'{}'", clip(k))).collect();
    if unknown.len() > 5 {
        said.push(format!("{} more", unknown.len() - 5));
    }
    said.join(", ")
}

/// Applies the captured schema without looking its suite up again after a reload.
fn params_for(spec: &ToolSpec, params: &Value, built_in: bool) -> Result<Value, String> {
    let mut p = params.as_object().cloned().unwrap_or_default();
    if built_in {
        tools::normalize_params(spec, &mut p);
    }
    for ps in spec.params {
        if !p.contains_key(ps.name)
            && !ps.default.is_empty()
            && let Ok(v) = serde_json::from_str::<Value>(ps.default)
        {
            p.insert(ps.name.to_string(), v);
        }
        if ps.required && p.get(ps.name).is_none_or(|v| v.is_null() || v.as_str() == Some("")) {
            return Err(rustgis_data::error::ErrorCode::MissingParameter.message(format!(
                "{}: '{}' is required{}",
                spec.name,
                ps.label,
                unread(spec, params)
            )));
        }
        // The built-in tools' choices are the whole list. An external tool's (GeoLibre's, a
        // plugin's) can be looser, such as GeoLibre's comma-separated lists of options: its own
        // runner checks them.
        // A refused value's error names the keys it doesn't read too, as a missing one's does.
        if let ParamKind::Choice(choices) = ps.kind
            && built_in
            && let Some(v) = p.get_mut(ps.name)
        {
            *v = choice(spec, ps, choices, v)
                .map_err(|e| rustgis_data::error::ErrorCode::InvalidParameter.message(format!("{e}{}", unread(spec, params))))?;
        }
        if ps.kind == ParamKind::Bool
            && built_in
            && let Some(v) = p.get_mut(ps.name)
        {
            *v = boolean(spec, ps, v)
                .map_err(|e| rustgis_data::error::ErrorCode::InvalidParameter.message(format!("{e}{}", unread(spec, params))))?;
        }
        if matches!(ps.kind, ParamKind::Field | ParamKind::NumericField | ParamKind::CoordinateField)
            && built_in
            && let Some(v) = p.get(ps.name)
            && !v.is_null()
            && !v.is_string()
        {
            return Err(rustgis_data::error::ErrorCode::InvalidParameter.message(format!(
                "{}: '{}' must be a field name (not {}){}",
                spec.name,
                ps.label,
                shown(v),
                unread(spec, params)
            )));
        }
    }
    Ok(Value::Object(p))
}

pub use tools::{JOIN_FIELD_ALIASES, point_inside};

/// Whether a parameter key is declared by `spec` or accepted as a valid parameter alias.
pub fn is_accepted_param(spec: &ToolSpec, key: &str) -> bool {
    spec.params.iter().any(|p| p.name == key) || (spec.id == "joinField" && JOIN_FIELD_ALIASES.contains(&key))
}

/// Whether a key given with a run isn't one to warn of (#2307): one [`is_accepted_param`] accepts,
/// or the name the app's tool dialog puts beside a table's id for the run's history: `<name>_name`
/// beside a layer parameter `<name>` that holds a table id (a number, or its digits as text for a
/// tool that isn't built in, read as a table id is read). No tool reads it, so it isn't a
/// parameter to run over either; given without the id, it's taken for a stray.
pub fn is_expected_key(spec: &ToolSpec, params: &Value, key: &str) -> bool {
    // A built-in tool reads digit text as a name, not a table id.
    let table_id = |id: &Value| {
        id.as_u64().is_some_and(|n| u32::try_from(n).is_ok())
            || (source_of(spec).is_some() && id.as_str().is_some_and(|t| t.trim().parse::<u32>().is_ok()))
    };
    is_accepted_param(spec, key)
        || key.strip_suffix("_name").is_some_and(|base| {
            spec.params.iter().any(|p| p.name == base && matches!(p.kind, ParamKind::Layer)) && params.get(base).is_some_and(table_id)
        })
}

/// The names a tool reads one of its parameters under, `key` among them, or none when it has no
/// other names (Join Field takes its target as `target`, `input` or `target_layer`).
pub fn param_aliases(spec: &ToolSpec, key: &str) -> &'static [&'static str] {
    const JOIN_FIELD: &[&[&str]] = &[
        &["target", "input", "target_layer"],
        &["joinTable", "join", "source", "join_table"],
        &["targetField", "target_field", "key", "target_key"],
        &["joinField", "join_field", "join_key"],
        &["duplicates", "duplicateStrategy", "duplicate_strategy"],
    ];
    if spec.id != "joinField" {
        return &[];
    }
    JOIN_FIELD.iter().find(|group| group.contains(&key)).copied().unwrap_or(&[])
}

/// A built-in tool's on-off parameter as `true` or `false` (text saying so counts). Anything else is
/// an error, never a guess at what `"yes"` or `1` meant (#406). A blank value, or null, is the
/// default.
fn boolean(spec: &ToolSpec, ps: &ParamSpec, v: &Value) -> Result<Value, String> {
    let default = || serde_json::from_str(ps.default).unwrap_or(Value::Null);
    match v {
        Value::Bool(_) => Ok(v.clone()),
        Value::Null => Ok(default()),
        Value::String(s) if s.trim().is_empty() => Ok(default()),
        Value::String(s) if s.trim().eq_ignore_ascii_case("true") => Ok(Value::Bool(true)),
        Value::String(s) if s.trim().eq_ignore_ascii_case("false") => Ok(Value::Bool(false)),
        _ => Err(format!("{}: '{}' must be true or false (not {})", spec.name, ps.label, shown(v))),
    }
}

/// A refused value as JSON for its message: up to 80 characters, then "…". A value can be huge,
/// and is written out only that far (serde_json stops when its writer does).
fn shown(v: &Value) -> String {
    struct Upto(String, usize);
    impl std::fmt::Write for Upto {
        fn write_str(&mut self, s: &str) -> std::fmt::Result {
            for c in s.chars() {
                if self.1 == 0 {
                    return Err(std::fmt::Error);
                }
                self.0.push(c);
                self.1 -= 1;
            }
            Ok(())
        }
    }
    let mut out = Upto(String::new(), 80);
    if std::fmt::write(&mut out, format_args!("{v}")).is_err() {
        out.0.push('…');
    }
    out.0
}

/// A built-in tool's choice parameter as one of its choices, spelled as declared (`"meters"` is
/// `"Meters"`). Any other value is an error naming the choices: a tool never guesses what an
/// unknown one meant (#406). A blank value is the declared default.
fn choice(spec: &ToolSpec, ps: &ParamSpec, choices: &[&str], v: &Value) -> Result<Value, String> {
    let given: std::borrow::Cow<'_, str> = match v {
        Value::Null => return Ok(Value::Null),
        // Blank: the declared default, as when it's left out.
        Value::String(s) if s.trim().is_empty() => return Ok(serde_json::from_str(ps.default).unwrap_or_else(|_| v.clone())),
        Value::String(s) => s.trim().into(),
        Value::Number(_) | Value::Bool(_) => v.to_string().into(),
        _ => "".into(),
    };
    match choices.iter().find(|c| c.eq_ignore_ascii_case(&given)) {
        Some(c) => Ok(Value::String((*c).to_string())),
        None => Err(format!("{}: '{}' must be one of {} (not {})", spec.name, ps.label, choices.join(", "), shown(v))),
    }
}

/// A multi-layer parameter: semicolon-separated names or an array of names.
pub fn layer_list(value: &Value) -> Result<Vec<&str>, String> {
    let names: Vec<&str> = match value {
        Value::String(text) => text.split(';').map(str::trim).filter(|n| !n.is_empty()).collect(),
        Value::Array(values) => values
            .iter()
            .map(|v| v.as_str().map(str::trim).filter(|n| !n.is_empty()).ok_or("input layers must be nonempty names"))
            .collect::<Result<_, _>>()?,
        _ => return Err("input layers must be names separated by ; or an array of names".into()),
    };
    if names.is_empty() {
        return Err("at least one input layer is required".into());
    }
    Ok(names)
}

/// Runs a tool with JSON parameters, filling defaults and checking required ones.
pub fn run(id: &str, inputs: &dyn Inputs, params: &Value) -> Result<ToolResult, String> {
    let spec = tool(id).ok_or_else(|| rustgis_data::error::ErrorCode::UnknownTool.message(format!("no tool '{id}'")))?;
    let p = resolve_params(spec, params)?;
    // A bug in a tool must not take the app down.
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        in_plane(inputs, || {
            // The latitudes checked as they were read, before a loop is read as its area.
            validate_pole_inputs(spec, inputs, &p)?;
            let read = LoopsRead::of(spec, inputs, &p)?;
            let inputs: &dyn Inputs = &read;
            let result = match source_of(spec) {
                Some((_, runner)) => runner(spec, inputs, &p),
                None => (spec.run)(inputs, &p),
            };
            with_vertical_system(with_zm_note(with_pole_loop_notes(result, spec, inputs, &p), spec, &read, &p), spec, &read, &p)
        })
    }))
    .unwrap_or_else(|payload| {
        // A bug in a tool, said as one, with a reference to its details.
        let incident = rustgis_data::incident::caught(payload.as_ref());
        Err(rustgis_data::incident::message(spec.name, false, &incident.id))
    })
}

/// `work` in the plane of the system `inputs` are given in ([`Inputs::work_crs`]): the analysis
/// plane for longitude/latitude, a projected system's own coordinates otherwise
/// ([`convert::Plane::Own`]).
fn in_plane<T>(inputs: &dyn Inputs, work: impl FnOnce() -> T) -> T {
    let _plane = convert::install(convert::run_plane_for(inputs.work_crs()));
    work()
}

/// A tool's result with [`pole_loop_note`] added: to its messages, or to a refusal of polygons
/// with no area (Clip's `none of the 1 feature(s) of 'loop' covers anything: a polygon with no
/// area`) that names a layer with such rings, which they may be the reason for; then only those
/// layers are read. Another error (`no layer named 'study_area'`, `no field named 'area'`) is left
/// as it is.
fn with_pole_loop_notes(result: Result<ToolResult, String>, spec: &ToolSpec, inputs: &dyn Inputs, p: &Value) -> Result<ToolResult, String> {
    match result {
        // No pole in a projected system's own plane for a ring to loop around.
        Ok(r) if convert::plane() == convert::Plane::Own => Ok(r),
        Err(e) if convert::plane() == convert::Plane::Own => Err(e),
        Ok(mut r) => {
            r.messages.extend(pole_loop_note(spec, inputs, p, |_| true));
            Ok(r)
        }
        // The tools' refusal of an input with no area says "with no area" (`tools::NO_AREA`).
        Err(e) if !e.contains("with no area") => Err(e),
        Err(e) => {
            // Tools name a layer as it is stored, which may differ in case from how it was given.
            let lower = e.to_lowercase();
            match pole_loop_note(spec, inputs, p, |stored| lower.contains(&format!("'{}'", stored.to_lowercase()))) {
                Some(note) => Err(format!("{}. {note}", e.trim_end_matches(['.', ' ']))),
                None => Err(e),
            }
        }
    }
}

/// A tool's result with a `dropped.zm` loss when the features it read had heights or measures
/// (Z or M) and the features it made have none, and it said nothing of them itself (#726): most
/// tools work in x and y and build their output from them, so whatever a tool does, heights given
/// to it are kept or said to be dropped. A tool that keeps them for some of its features, or
/// that says `dropped.zm` or `approximated.zm` itself, is left to its own account, but for the
/// polygons it was given without them, read as the area their rings around a pole enclose; so is
/// one declared to keep them ([`heights::of_tool`]), which made its result of features without any
/// when it says nothing. A result without features that have a geometry (a table, a selection, a raster, a file) drops nothing.
fn with_zm_note(result: Result<ToolResult, String>, spec: &ToolSpec, inputs: &LoopsRead<'_>, p: &Value) -> Result<ToolResult, String> {
    use rustgis_data::loss::{LossCode, LossMessage};
    let mut r = result?;
    let said = r.losses.iter().any(|l| matches!(l.code, LossCode::DroppedZm | LossCode::ApproximatedZm));
    let made: Vec<&Dataset> = match &r.output {
        Output::Layer(ds) | Output::Update { dataset: ds, .. } => vec![ds],
        Output::Layers(layers) => layers
            .iter()
            .filter_map(|l| match l {
                OutputLayer::Vector(ds) => Some(ds),
                OutputLayer::Raster { .. } | OutputLayer::Table(_) => None,
            })
            .collect(),
        Output::Selection { .. } | Output::SelectionBitmap { .. } | Output::Table(_) | Output::File { .. } => Vec::new(),
    };
    if made.is_empty() {
        return Ok(r);
    }
    let ZmRows { had: n, lost_as_areas } = inputs.zm_rows(spec, p)?;
    if n == 0 {
        return Ok(r);
    }
    let as_areas = (lost_as_areas > 0).then(|| LossMessage {
        code: LossCode::DroppedZm,
        text: format!(
            "{}: {lost_as_areas} feature(s) had Z or M values (heights or measures), which were dropped: their rings go around a pole and were read as the area they enclose",
            spec.name
        ),
    });
    if said {
        // In the notice the tool gave of its own: one for each code. None of these are counted
        // there, as the tool was given them without heights.
        match r.losses.iter_mut().find(|l| l.code == LossCode::DroppedZm) {
            Some(own) if lost_as_areas > 0 => own.text.push_str(&format!(
                "; {lost_as_areas} other feature(s) lost theirs because their rings go around a pole and were read as the area they enclose"
            )),
            Some(_) => {}
            None => r.losses.extend(as_areas),
        }
        return Ok(r);
    }
    let mut shaped = false;
    let mut seen_rows = 0usize;
    for ds in &made {
        for row in ds.features.rows() {
            if seen_rows > 0 && seen_rows.is_multiple_of(4096) {
                control::check()?;
            }
            seen_rows += 1;
            if row.zm().is_some() {
                // Kept by the tool: but not those of polygons it was given as other areas.
                r.losses.extend(as_areas);
                return Ok(r);
            }
            shaped |= row.has_geometry();
        }
    }
    if !shaped {
        return Ok(r);
    }
    // The outline of what is reached follows no source point or edge, even where a tool's lines do.
    let outline = matches!(spec.id, "buffer" | "serviceArea")
        && made.first().is_some_and(|ds| ds.geometry_type == rustgis_data::GeometryType::Polygon);
    if !outline && spec.heights().is_some_and(|h| h != heights::Heights::Drops) {
        r.losses.extend(as_areas);
        return Ok(r);
    }
    let reason = if outline { ". The polygon outline follows no source point or edge." } else { ": the tool works in x and y" };
    r.losses.push(LossMessage {
        code: LossCode::DroppedZm,
        text: format!(
            "{}: {n} feature(s) it read had Z or M values (heights or measures), which its result doesn't have{reason}",
            spec.name
        ),
    });
    Ok(r)
}

/// A tool's result, the heights in it recorded in the vertical system those it read are in
/// ([`Dataset::crs_block`]). When the layers whose heights it read don't say one and the same, its
/// heights are recorded as in an unknown one, and a `dropped.vertical-crs` loss says so when any of
/// them was known: a height is never converted. A layer without heights in the rows read has no say.
fn with_vertical_system(
    result: Result<ToolResult, String>,
    spec: &ToolSpec,
    inputs: &LoopsRead<'_>,
    p: &Value,
) -> Result<ToolResult, String> {
    use rustgis_data::crs_block::CrsBlock;
    let mut r = result?;
    let contributing = inputs.contributing(spec, p);
    // Most layers record none: then there is nothing to look for in their rows.
    if contributing.iter().filter_map(|read| read.ds).all(|ds| ds.crs_block.is_none()) {
        return Ok(r);
    }
    let mut read: Vec<(Option<&CrsBlock>, rustgis_data::raster::Crs)> = Vec::new();
    for layer in &contributing {
        if let Some(ds) = layer.ds
            && inputs.read_heights(layer)?
        {
            let entry = (ds.crs_block.as_ref(), ds.held_in);
            let datumless_ellipsoidal = entry.0.is_some_and(CrsBlock::is_ellipsoidal) && entry.1.geographic_code().is_none();
            if datumless_ellipsoidal || !read.contains(&entry) {
                read.push(entry);
            }
        }
    }
    // Each with every other, so the layers' order doesn't matter: a definition without a code can be
    // the same as two others that aren't the same as each other.
    let Some((first, _)) = read.first().copied() else { return Ok(r) };
    let same = read.iter().enumerate().all(|(i, &(a, held_a))| {
        read.iter().skip(i + 1).all(|&(b, held_b)| match (a, b) {
            (Some(a), Some(b)) if a.is_ellipsoidal() && b.is_ellipsoidal() => same_ellipsoid(held_a, held_b),
            (Some(a), Some(b)) => a.same_system(b),
            (a, b) => a.is_none() && b.is_none(),
        })
    });
    // With its code where any gives it.
    let known = read.iter().filter_map(|(block, _)| *block).find(|block| block.has_code()).or(first);
    let block = if same { known.cloned() } else { Some(CrsBlock::unknown()) };
    let made: Vec<&mut Dataset> = match &mut r.output {
        Output::Layer(ds) | Output::Update { dataset: ds, .. } => vec![ds],
        Output::Layers(layers) => layers
            .iter_mut()
            .filter_map(|layer| match layer {
                OutputLayer::Vector(ds) => Some(ds),
                OutputLayer::Raster { .. } | OutputLayer::Table(_) => None,
            })
            .collect(),
        Output::Selection { .. } | Output::SelectionBitmap { .. } | Output::Table(_) | Output::File { .. } => Vec::new(),
    };
    let mut recorded = false;
    for ds in made {
        if any_height(ds, None)? {
            ds.crs_block.clone_from(&block);
            recorded = true;
        }
    }
    // (One this version can't use is lost too: the layer it came from keeps it.)
    if recorded && !same && read.iter().filter_map(|(block, _)| *block).any(|block| *block != CrsBlock::unknown()) {
        r.losses.push(rustgis_data::loss::LossMessage {
            code: rustgis_data::loss::LossCode::DroppedVerticalCrs,
            text: format!(
                "{}: the layers it read have heights in different vertical systems, or in one not known: the result's are as they were in each, and its vertical system is recorded as unknown",
                spec.name
            ),
        });
    }
    Ok(r)
}

/// Whether two coordinate systems share one ellipsoid: one geographic datum by EPSG code. A system
/// with none (an engineering drawing, a definition without a datum) has no known ellipsoid, so it
/// is the same as no other.
fn same_ellipsoid(a: rustgis_data::raster::Crs, b: rustgis_data::raster::Crs) -> bool {
    a.geographic_code().is_some_and(|code| b.geographic_code() == Some(code))
}

/// Whether any of `rows` of `ds` (`None` for all) has a height at a vertex, not only the lack of one
/// (NaN), up to the first that does. Checks Cancel every 4096 rows, and every 65,536 vertices of a row.
fn any_height(ds: &Dataset, rows: Option<&[usize]>) -> Result<bool, String> {
    let has = |row: usize| -> Result<bool, String> {
        let zm = ds.features.zm(row);
        for (i, z) in zm.as_deref().and_then(rustgis_data::Zm::z).unwrap_or_default().chunks(1 << 16).enumerate() {
            if i > 0 {
                control::check()?;
            }
            if z.iter().any(|z| !z.is_nan()) {
                return Ok(true);
            }
        }
        Ok(false)
    };
    let n = rows.map_or(ds.features.len(), <[usize]>::len);
    for i in 0..n {
        if i > 0 && i % 4096 == 0 {
            control::check()?;
        }
        if let Some(row) = rows.map_or(Some(i), |rows| rows.get(i).copied())
            && has(row)?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// A tool's inputs with the polygons that loop around a pole read as the areas they enclose
/// ([`pole_loops`], #1354), for the tools that read areas in the analysis plane
/// ([`READ_AREAS_IN_THE_PLANE`]): each layer the tool names that has such a polygon is given as a
/// copy that shares its rows but for those polygons ([`pole_loops::read_layer`]), and a layer read
/// a piece at a time has each piece read so. Everything else is the inputs' own: every method of
/// [`Inputs`] is passed on here, so one added to it must be too.
struct LoopsRead<'a> {
    inner: &'a dyn Inputs,
    /// Whether the tool reads areas in the analysis plane, so its loops are read.
    active: bool,
    /// The layers read anew, by the name the tool gave, in ASCII lowercase, as layer names are
    /// matched.
    read: Vec<(String, Dataset)>,
    /// The rings around a pole left in the pieces of each layer read a piece at a time, and their
    /// features ([`Inputs::pieces_pole_loops`]): those with no side to read. By layer name, in
    /// ASCII lowercase.
    pieced_loops: std::cell::RefCell<Vec<(String, (usize, usize))>>,
    /// The features with heights or measures in the pieces of each layer read a piece at a time
    /// ([`with_zm_note`]). By layer name, in ASCII lowercase.
    pieced_zm: std::cell::RefCell<Vec<(String, ZmRows)>>,
}

/// The features a run read that have heights or measures ([`LoopsRead::zm_rows`]).
#[derive(Clone, Copy, Default)]
struct ZmRows {
    had: u64,
    /// Those the tool was given without them, as the areas their rings around a pole enclose.
    lost_as_areas: u64,
}

/// What a [`Contributing`] layer or table is named by.
#[derive(PartialEq, Eq)]
enum SourceKey {
    /// By name, in ASCII lowercase.
    Layer(String),
    Table(u32),
}

/// A layer or table whose geometry reaches a tool's output ([`LoopsRead::contributing`]).
struct Contributing<'d> {
    key: SourceKey,
    /// As the inputs hold it.
    ds: Option<&'d Dataset>,
    /// The rows the tool reads, in any order and maybe twice; `None` for all.
    rows: Option<std::borrow::Cow<'d, [usize]>>,
}

impl<'a> LoopsRead<'a> {
    /// The inputs of `spec`'s run with `p`: as they are for a tool that doesn't read areas in the
    /// analysis plane, or in a run in a projected system's own plane, which has no pole.
    fn of(spec: &ToolSpec, inner: &'a dyn Inputs, p: &Value) -> Result<Self, String> {
        let mut read: Vec<(String, Dataset)> = Vec::new();
        let active = READ_AREAS_IN_THE_PLANE.contains(&spec.id) && convert::plane() == convert::Plane::Analysis;
        if active {
            let names = spec
                .params
                .iter()
                .filter(|param| matches!(param.kind, ParamKind::Layer | ParamKind::PolygonLayer | ParamKind::VectorLayer))
                .filter_map(|param| p.get(param.name).and_then(Value::as_str));
            for name in names {
                let key = name.to_ascii_lowercase();
                if read.iter().any(|(k, _)| *k == key) {
                    continue;
                }
                if let Some(ds) = inner.dataset(name)
                    && ds.geometry_type == rustgis_data::GeometryType::Polygon
                    && let Some(copy) = pole_loops::read_layer(ds)?
                {
                    read.push((key, copy));
                }
            }
        }
        Ok(LoopsRead {
            inner,
            active,
            read,
            pieced_loops: std::cell::RefCell::new(Vec::new()),
            pieced_zm: std::cell::RefCell::new(Vec::new()),
        })
    }

    /// Each layer or table whose geometry reaches the output of the run of `spec` with `p`
    /// ([`contributes_geometry`]), once, with the rows it reads ([`Inputs::selection`],
    /// [`Inputs::table_selection`], [`Inputs::query_rows`] when `selectedOnly` is false and it
    /// ignores the selection, or every row when that is empty or [`reads_all_rows`]): those of both
    /// when two parameters name it.
    fn contributing(&self, spec: &ToolSpec, p: &Value) -> Vec<Contributing<'a>> {
        let mut reads: Vec<Contributing<'a>> = Vec::new();
        let ignored_selection =
            matches!(spec.id, "checkGeometry" | "exportFeatures") && p.get("selectedOnly").and_then(Value::as_bool) == Some(false);
        let mut push =
            |key: SourceKey, ds: Option<&'a Dataset>, these: Option<&'a [usize]>| match reads.iter_mut().find(|read| read.key == key) {
                Some(read) => match (read.rows.as_mut(), these) {
                    (Some(rows), Some(these)) => rows.to_mut().extend_from_slice(these),
                    (Some(_), None) => read.rows = None,
                    (None, _) => {}
                },
                None => reads.push(Contributing { key, ds, rows: these.map(Into::into) }),
            };
        let some = |rows: &'a [usize]| (!rows.is_empty()).then_some(rows);
        let rows_of = |name: &str, all_rows: bool| {
            if all_rows {
                some(self.inner.extent_rows(name))
            } else if ignored_selection {
                some(self.inner.query_rows(name))
            } else if self.inner.is_empty_selection(name) {
                Some(&[][..])
            } else {
                some(self.inner.selection(name))
            }
        };
        for param in spec.params.iter().filter(|param| contributes_geometry(spec, param.name, p)) {
            let Some(val) = p.get(param.name) else { continue };
            let all_rows = reads_all_rows(spec.id, param.name);
            match param.kind {
                ParamKind::Layer | ParamKind::PolygonLayer | ParamKind::PointLayer | ParamKind::LineLayer | ParamKind::VectorLayer => {
                    if let Some(name) = val.as_str() {
                        push(SourceKey::Layer(name.to_ascii_lowercase()), self.inner.dataset(name), rows_of(name, all_rows));
                    } else if let Some(id) = val.as_u64().and_then(|id| u32::try_from(id).ok()) {
                        let these = if all_rows { None } else { some(self.inner.table_selection(id)) };
                        push(SourceKey::Table(id), self.inner.table(id), these);
                    }
                }
                ParamKind::VectorLayers => {
                    if let Ok(names) = layer_list(val) {
                        for name in names {
                            push(SourceKey::Layer(name.to_ascii_lowercase()), self.inner.dataset(name), rows_of(name, all_rows));
                        }
                    }
                }
                _ => {}
            }
        }
        reads
    }

    /// Whether the rows read of `layer` have heights. Of a layer read a piece at a time, whether its
    /// pieces had heights or measures, all that is known of them once read.
    fn read_heights(&self, layer: &Contributing<'_>) -> Result<bool, String> {
        if let SourceKey::Layer(name) = &layer.key
            && let Some((_, count)) = self.pieced_zm.borrow().iter().find(|(k, _)| k == name)
        {
            return Ok(count.had > 0);
        }
        layer.ds.map_or(Ok(false), |ds| any_height(ds, layer.rows.as_deref()))
    }

    /// How many of the features the run of `spec` with `p` read have heights or measures: of each
    /// layer or table whose geometry reaches the output ([`LoopsRead::contributing`]), as the
    /// inputs hold them, and those of the pieces of a layer read a piece at a time. Checks Cancel
    /// every 4096 rows so large inputs don't hold the window.
    fn zm_rows(&self, spec: &ToolSpec, p: &Value) -> Result<ZmRows, String> {
        let pieced = self.pieced_zm.borrow();
        let (mut n, mut lost_as_areas) = (0u64, 0u64);
        let mut seen_rows = 0usize;
        for Contributing { key, ds, rows } in self.contributing(spec, p) {
            // The copy the tool was given, where some polygons were read as other areas.
            let given = match &key {
                SourceKey::Layer(layer) => self.read.iter().find(|(k, _)| k == layer).map(|(_, copy)| copy),
                SourceKey::Table(_) => None,
            };
            let with = match &key {
                SourceKey::Layer(layer) => pieced.iter().find(|(k, _)| k == layer).map(|(_, count)| *count),
                SourceKey::Table(_) => None,
            };
            let with = if let Some(count) = with {
                lost_as_areas = lost_as_areas.saturating_add(count.lost_as_areas);
                count.had
            } else if let Some(ds) = ds {
                let mut count = 0u64;
                let mut has = |row: usize| {
                    if ds.features.zm(row).is_some() {
                        count = count.saturating_add(1);
                        lost_as_areas = lost_as_areas.saturating_add(u64::from(given.is_some_and(|copy| copy.features.zm(row).is_none())));
                    }
                };
                match rows {
                    None => {
                        for row in 0..ds.features.len() {
                            if seen_rows > 0 && seen_rows.is_multiple_of(4096) {
                                control::check()?;
                            }
                            seen_rows += 1;
                            has(row);
                        }
                    }
                    Some(rows) => {
                        let mut rows = rows.into_owned();
                        rows.sort_unstable();
                        rows.dedup();
                        for row in rows {
                            if seen_rows > 0 && seen_rows.is_multiple_of(4096) {
                                control::check()?;
                            }
                            seen_rows += 1;
                            has(row);
                        }
                    }
                }
                count
            } else {
                0
            };
            n = n.saturating_add(with);
        }
        Ok(ZmRows { had: n, lost_as_areas })
    }
}

impl Inputs for LoopsRead<'_> {
    fn file_reader(&self, key: &str, name: &str) -> Option<(u64, Box<dyn FileReader>)> {
        self.inner.file_reader(key, name)
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn open_input(&self, path: &str, what: &str) -> Result<Box<dyn FileReader>, String> {
        self.inner.open_input(path, what)
    }
    fn dataset(&self, layer: &str) -> Option<&Dataset> {
        let key = layer.to_ascii_lowercase();
        match self.read.iter().find(|(k, _)| *k == key) {
            Some((_, ds)) => Some(ds),
            None => self.inner.dataset(layer),
        }
    }
    fn work_crs(&self) -> rustgis_data::raster::Crs {
        self.inner.work_crs()
    }
    fn project_crs(&self) -> Option<rustgis_data::raster::Crs> {
        self.inner.project_crs()
    }
    fn table_names(&self) -> Vec<String> {
        self.inner.table_names()
    }
    fn table(&self, id: u32) -> Option<&Dataset> {
        self.inner.table(id)
    }
    fn table_selection(&self, id: u32) -> &[usize] {
        self.inner.table_selection(id)
    }
    fn selection(&self, layer: &str) -> &[usize] {
        self.inner.selection(layer)
    }
    fn is_empty_selection(&self, layer: &str) -> bool {
        self.inner.is_empty_selection(layer)
    }
    fn extent_rows(&self, layer: &str) -> &[usize] {
        self.inner.extent_rows(layer)
    }
    fn query_rows(&self, layer: &str) -> &[usize] {
        self.inner.query_rows(layer)
    }
    fn pieces(&self, layer: &str, visit: &mut dyn FnMut(&Dataset) -> Result<(), String>) -> Option<Result<(), String>> {
        let mut zm = ZmRows::default();
        let mut seen_rows = 0usize;
        // Of a piece as it is, and `given`, the copy the tool is given where some polygons were read
        // as other areas.
        let count_piece = |piece: &Dataset, given: Option<&Dataset>, zm: &mut ZmRows, seen_rows: &mut usize| -> Result<(), String> {
            for (i, row) in piece.features.rows().enumerate() {
                if *seen_rows > 0 && seen_rows.is_multiple_of(4096) {
                    control::check()?;
                }
                *seen_rows += 1;
                if row.zm().is_some() {
                    zm.had = zm.had.saturating_add(1);
                    zm.lost_as_areas = zm.lost_as_areas.saturating_add(u64::from(given.is_some_and(|copy| copy.features.zm(i).is_none())));
                }
            }
            Ok(())
        };
        let record_zm = |zm: ZmRows| {
            let key = layer.to_ascii_lowercase();
            let mut counts = self.pieced_zm.borrow_mut();
            counts.retain(|(k, _)| *k != key);
            counts.push((key, zm));
        };
        // A tool whose loops aren't read: the pieces as they are.
        if !self.active {
            let done = self.inner.pieces(layer, &mut |piece| {
                count_piece(piece, None, &mut zm, &mut seen_rows)?;
                visit(piece)
            });
            if done.is_some() {
                record_zm(zm);
            }
            return done;
        }
        let (mut rings, mut features) = (0, 0);
        let done = self.inner.pieces(layer, &mut |piece| {
            let read = if piece.geometry_type == rustgis_data::GeometryType::Polygon { pole_loops::read_layer(piece)? } else { None };
            count_piece(piece, read.as_ref(), &mut zm, &mut seen_rows)?;
            let piece = read.as_ref().unwrap_or(piece);
            let (r, f) = rustgis_data::pole_loop_count((0..piece.features.len()).filter_map(|i| piece.features.geometry(i)));
            (rings, features) = (rings + r, features + f);
            visit(piece)
        });
        if done.is_some() {
            record_zm(zm);
            let key = layer.to_ascii_lowercase();
            let mut counts = self.pieced_loops.borrow_mut();
            counts.retain(|(k, _)| *k != key);
            counts.push((key, (rings, features)));
        }
        done
    }
    fn kept(&self) -> Option<&rustgis_data::memory::Kept> {
        self.inner.kept()
    }
    fn pieces_pole_loops(&self, layer: &str) -> Option<(usize, usize)> {
        // What the pieces this read left around a pole; the inputs' own count, of the pieces as
        // they were, where none were read here.
        let key = layer.to_ascii_lowercase();
        let read = self.pieced_loops.borrow().iter().find(|(k, _)| *k == key).map(|(_, counts)| *counts);
        self.inner.pieces_pole_loops(layer).map(|own| read.unwrap_or(own))
    }
    fn zone_raster(&self, layer: &str) -> Option<&dyn rasterops::ZoneRaster> {
        self.inner.zone_raster(layer)
    }
    fn raster(&self, layer: &str) -> Option<RasterInput<'_>> {
        self.inner.raster(layer)
    }
    fn is_raster(&self, layer: &str) -> bool {
        self.inner.is_raster(layer)
    }
    fn own_dataset(&self, layer: &str) -> Option<Result<&Dataset, String>> {
        self.inner.own_dataset(layer)
    }
    fn map_crs(&self) -> Result<rustgis_data::raster::Crs, String> {
        self.inner.map_crs()
    }
    fn projection_name(&self) -> Option<String> {
        self.inner.projection_name()
    }
    fn project(&self, c: rustgis_geom::Coord) -> Option<rustgis_geom::Coord> {
        self.inner.project(c)
    }
    fn unproject(&self, m: rustgis_geom::Coord) -> Option<rustgis_geom::Coord> {
        self.inner.unproject(m)
    }
    fn map_edge(&self) -> Option<f64> {
        self.inner.map_edge()
    }
    fn view_extent(&self) -> Option<rustgis_geom::Extent> {
        self.inner.view_extent()
    }
    fn vector_to_pmtiles(
        &self,
        dataset: &Dataset,
        rows: &[usize],
        min_zoom: u8,
        max_zoom: u8,
        source_layer: &str,
        file_name: &str,
    ) -> Result<(Vec<u8>, Vec<String>), String> {
        self.inner.vector_to_pmtiles(dataset, rows, min_zoom, max_zoom, source_layer, file_name)
    }
    fn raster_to_pmtiles(&self, layer: &str, min_zoom: u8, max_zoom: u8, webp: bool, file_name: &str) -> Result<Vec<u8>, String> {
        self.inner.raster_to_pmtiles(layer, min_zoom, max_zoom, webp, file_name)
    }
}

/// Tools that read polygons as areas in the analysis plane, where longitude and latitude are x
/// and y: overlays, joins, containment, zones, buffers and distances from inside. Others copy a
/// geometry, read only its attributes, or measure it on the ground (Calculate Geometry), so a loop
/// around a pole is nothing to them.
const READ_AREAS_IN_THE_PLANE: &[&str] = &[
    "buffer",
    "near",
    "zonalStats",
    "tabulateArea",
    "clip",
    "erase",
    "intersect",
    "identity",
    "union",
    "symmetricalDifference",
    "update",
    "split",
    "countPoints",
    "spatialJoin",
    "selectByLocation",
    "featureToPoint",
    "dissolve",
    "tabulateIntersection",
];

/// Whether a tool reads every row of an input whatever is selected in it.
fn reads_all_rows(tool: &str, param: &str) -> bool {
    matches!((tool, param), ("selectByLocation", "input") | ("countPoints", "polygons"))
}

/// Whether the run of `tool` that `p` asks for reads the layers it names: Generate Tessellation
/// (`a5Grid`) reads its input over that layer's area only, not over the map's extent or the world.
pub fn reads_layers(tool: &str, p: &Value) -> bool {
    tool != "a5Grid" || p.get("area").and_then(Value::as_str) == Some("Input Layer")
}

/// Whether the vector layers `spec` makes keep the credits of the layers it reads (#5081): a built-in
/// tool whose layers are all vector ones. A plugin or a suite doesn't say which of the layers named it read.
pub fn passes_credits(spec: &ToolSpec) -> bool {
    let raster = |p: &ParamSpec| matches!(p.kind, ParamKind::RasterLayer | ParamKind::RasterLayers);
    TOOLS.iter().any(|t| std::ptr::eq(t, spec)) && !spec.params.iter().any(raster)
}

/// Whether the features of `param` give their geometry to `spec`'s output, rather than serving
/// only as a mask, query, join or lookup layer whose heights aren't expected in the result, or an
/// optional layer that the chosen mode doesn't read.
fn contributes_geometry(spec: &ToolSpec, param: &str, p: &Value) -> bool {
    if !spec.reads_geometry_of(param) {
        return false;
    }
    if !reads_layers(spec.id, p) {
        return false;
    }
    !matches!(
        (spec.id, param),
        ("clip", "clip")
            | ("erase", "erase")
            | ("split", "split")
            | ("intersect", "overlay")
            | ("identity", "overlay")
            | ("spatialJoin", "join")
            | ("near", "near")
            | ("countPoints", "points")
            | ("contour", "mask")
            | ("flowpathCharacteristics", "basins")
            | ("traceNetwork", "starts" | "barriers")
            | ("serviceArea", "facilities")
    )
}

/// What a tool's vector inputs hold that it can't read as areas: rings that loop around a pole
/// without being cut at ±180° (#1354) and that [`LoopsRead`] left as they were, having no side to
/// read ([`rustgis_geom::PoleLoop::Refused`]), in one notice with a count naming each layer that
/// has them, for the tools that read areas in the analysis plane ([`READ_AREAS_IN_THE_PLANE`]),
/// which takes longitude and latitude as x and y and so doesn't see the area such a ring goes
/// around. The rings read as areas are no loops in the inputs the tool was given.
/// Only the layers whose stored name `read` accepts are read. The rows counted are those the tool
/// reads, each once: the layer's selection, or every row without one or where the tool reads them
/// all ([`reads_all_rows`]). The walk over their vertices looks at Cancel between features, and
/// stops there; a run canceled meanwhile is refused by [`run_under`] all the same.
fn pole_loop_note(spec: &ToolSpec, inputs: &dyn Inputs, p: &Value, read: impl Fn(&str) -> bool) -> Option<String> {
    if !READ_AREAS_IN_THE_PLANE.contains(&spec.id) {
        return None;
    }
    // Each layer once, with every row the tool reads of it through any of the names it was given
    // by (Spatial Join may read one layer as target and join, through different selections):
    // `None` for all of them.
    let mut reads: Vec<(&rustgis_data::Dataset, Option<Vec<usize>>, Option<(usize, usize)>)> = Vec::new();
    let (mut layers, mut rings, mut features) = (Vec::new(), 0usize, 0usize);
    let params = spec
        .params
        .iter()
        .filter(|param| matches!(param.kind, ParamKind::Layer | ParamKind::PolygonLayer | ParamKind::LineLayer | ParamKind::VectorLayer));
    for param in params {
        let Some(name) = p.get(param.name).and_then(Value::as_str) else { continue };
        let Some(ds) = inputs.dataset(name) else { continue };
        if !read(&ds.name) {
            continue;
        }
        let all_rows = reads_all_rows(spec.id, param.name);
        if !all_rows && inputs.is_empty_selection(name) {
            continue;
        }
        let selected = if all_rows { inputs.extent_rows(name) } else { inputs.selection(name) };
        let these = if selected.is_empty() { None } else { Some(selected.to_vec()) };
        match reads.iter_mut().find(|(s, ..)| std::ptr::eq(*s, ds)) {
            Some((_, rows, _)) => match (rows.as_mut(), these) {
                (Some(rows), Some(these)) => rows.extend(these),
                (Some(_), None) => *rows = None,
                (None, _) => {}
            },
            None => reads.push((ds, these, inputs.pieces_pole_loops(name))),
        }
    }
    for (ds, rows, pieced) in reads {
        let rows: Box<dyn Iterator<Item = usize>> = match rows {
            None => Box::new(0..ds.features.len()),
            Some(mut rows) => {
                rows.sort_unstable();
                rows.dedup();
                Box::new(rows.into_iter())
            }
        };
        let geometries = rows.take_while(|_| control::check().is_ok()).filter_map(|r| ds.features.geometry(r));
        let (r, f) = rustgis_data::pole_loop_count(geometries);
        let (r, f) = pieced.map_or((r, f), |(pr, pf)| (r + pr, f + pf));
        if r > 0 {
            layers.push(ds.name.as_str());
            rings += r;
            features += f;
        }
    }
    rustgis_data::pole_loop_message(&layers, rings, features)
}

/// Validates the rows a pole-aware tool reads, on either execution path.
fn validate_pole_inputs(spec: &ToolSpec, inputs: &dyn Inputs, p: &Value) -> Result<(), String> {
    // A projected system's y is no latitude, and its plane has no poles.
    if convert::plane() == convert::Plane::Own {
        return Ok(());
    }
    if matches!(
        spec.id,
        "clip"
            | "erase"
            | "intersect"
            | "identity"
            | "union"
            | "symmetricalDifference"
            | "update"
            | "split"
            | "countPoints"
            | "spatialJoin"
            | "selectByLocation"
    ) {
        for param in spec.params.iter().filter(|p| {
            matches!(
                p.kind,
                ParamKind::Layer | ParamKind::PolygonLayer | ParamKind::PointLayer | ParamKind::LineLayer | ParamKind::VectorLayer
            )
        }) {
            if let Some(name) = p.get(param.name).and_then(Value::as_str)
                && let Some(ds) = inputs.dataset(name)
            {
                let all_rows = reads_all_rows(spec.id, param.name);
                if !all_rows && inputs.is_empty_selection(name) {
                    continue;
                }
                let selected = if all_rows { inputs.extent_rows(name) } else { inputs.selection(name) };
                if selected.is_empty() {
                    validate_latitudes(ds, 0..ds.features.len())?;
                } else {
                    validate_latitudes(ds, selected.iter().copied())?;
                }
            }
        }
    }
    Ok(())
}

/// Refuses latitudes outside the Earth, including infinities, instead of clamping them to a pole.
pub fn validate_latitudes(ds: &rustgis_data::Dataset, rows: impl IntoIterator<Item = usize>) -> Result<(), String> {
    refuse_latitudes(&ds.name, latitudes_past(ds, rows))
}

/// The features of `rows` with a latitude [`validate_latitudes`] refuses.
fn latitudes_past(ds: &rustgis_data::Dataset, rows: impl IntoIterator<Item = usize>) -> usize {
    rows.into_iter()
        .filter(|&row| {
            let mut invalid = false;
            if let Some(f) = ds.features.row(row) {
                f.for_each_coord(|c| invalid |= c.y.abs() > 90.0);
            }
            invalid
        })
        .count()
}

/// The refusal of the layer `name` where `invalid` of its features have a latitude past ±90°.
fn refuse_latitudes(name: &str, invalid: usize) -> Result<(), String> {
    if invalid > 0 {
        Err(format!("'{name}' has {invalid} feature(s) with a latitude past ±90°; repair their coordinates before analysis"))
    } else {
        Ok(())
    }
}

/// [`run`] under `control`: setting its flag stops the tool at its next check, and its count
/// follows the tool's progress (see [`control`]). A run cancelled before it returns is an error
/// saying how far it came, whatever the tool gave back: a tool may stop early however suits it,
/// and what it made by then is never taken for its result. One cancelled before it starts doesn't
/// start.
pub fn run_with(id: &str, inputs: &dyn Inputs, params: &Value, control: &std::sync::Arc<control::Control>) -> Result<ToolResult, String> {
    run_under(tool(id).map_or(id, |t| t.name), control, || run(id, inputs, params))
}

/// Runs the captured specification and suite runner under `control`, without resolving its
/// name again. Plugin execution instead needs the plugin load's own pinned preparation.
pub fn run_resolved(
    tool: &ResolvedTool,
    inputs: &dyn Inputs,
    params: &Value,
    control: &std::sync::Arc<control::Control>,
) -> Result<ToolResult, String> {
    run_under(tool.spec.name, control, || {
        let params = tool.resolve_params(params)?;
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            in_plane(inputs, || {
                validate_pole_inputs(tool.spec, inputs, &params)?;
                let read = LoopsRead::of(tool.spec, inputs, &params)?;
                let inputs: &dyn Inputs = &read;
                let result = match tool.runner {
                    Some(runner) => runner(tool.spec, inputs, &params),
                    None => (tool.spec.run)(inputs, &params),
                };
                with_vertical_system(
                    with_zm_note(with_pole_loop_notes(result, tool.spec, inputs, &params), tool.spec, &read, &params),
                    tool.spec,
                    &read,
                    &params,
                )
            })
        }))
        .unwrap_or_else(|payload| {
            // A bug in a tool, said as one, with a reference to its details.
            let incident = rustgis_data::incident::caught(payload.as_ref());
            Err(rustgis_data::incident::message(tool.spec.name, false, &incident.id))
        })
    })
}

/// `work` on this thread under `control`, as [`run_with`] runs a tool, for work that isn't one (an
/// engine command's raster): setting `control`'s flag from another thread stops it at its next
/// check, its count follows the work's progress, and a cancelled run's error says how far `name`
/// came.
pub fn run_under<T>(name: &str, control: &std::sync::Arc<control::Control>, work: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let still = rustgis_data::source::remote::current_still();
    rustgis_data::source::remote::check_still(&still)?;
    if control.is_cancelled() {
        return Err(rustgis_data::error::ErrorCode::OperationCancelled.message(format!("{name} was cancelled before it started")));
    }
    let _current = control::install(Some(control.clone()));
    // A file the work writes or reads counts and stops with it too.
    let _data = control::install_progress(Some(control.clone()));
    // No count until the work starts one: a control used before doesn't show that run's.
    control::begin(0);
    control.cancel_if_started();
    let res = work();
    rustgis_data::source::remote::check_still(&still)?;
    if !control.is_cancelled() {
        // Finished: its last step is all done, however it counted. A failed one stays where it
        // stopped.
        if res.is_ok() {
            control::finish();
        }
        return res;
    }
    Err(rustgis_data::error::ErrorCode::OperationCancelled.message(match control.progress() {
        Some((done, total)) => {
            format!("{name} was cancelled {}% of the way through its current step", done.saturating_mul(100) / total.max(1))
        }
        None => format!("{name} was cancelled"),
    }))
}
