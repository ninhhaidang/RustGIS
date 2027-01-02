//! L2: the map model — layers with symbology and labels, the camera, colour ramps and basemaps.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod adapt;
pub mod antimeridian;
pub mod arcgis_style;
pub mod camera;
pub mod cim;
mod class_firsts;
pub mod color;
pub mod content;
pub mod curve;
pub mod design;
pub mod diagram;
pub mod effects;
pub mod exclusions;
mod field_reads;
pub use field_reads::FieldRead;
pub mod fills;
pub mod generalize;
pub mod geolibre;
mod geometry_kinds;
pub mod globe;
pub mod graphics;
pub mod graticule;
pub mod ground;
pub mod hit_index;
pub mod join;
pub mod label_by;
pub mod layout;
mod legend_classes;
pub mod line_place;
pub mod lod;
pub mod look;
pub mod merge;
pub mod palette;
pub mod paths;
pub mod planets;
pub mod presentation;
pub mod projection;
pub mod qgis;
mod query_mask;
pub mod raster;
pub mod report;
mod row_boxes;
pub mod rows;
pub mod shadow;
pub mod shapes;
mod shared_projection;
pub mod slots;
pub mod source;
pub mod texture_light;
pub mod themes;
pub use class_firsts::{ClassFirst, ClassFirsts};
pub use slots::{LayerRole, Slot, SlotPos, TileRole};
pub use themes::MapTheme;
pub mod symbol_by;
pub mod symbology;
pub mod tiles;
pub mod time;
pub mod view;
mod view_memory;

pub use camera::Camera;
pub use color::{Ramp, RampGroup, Rgba};
pub use diagram::{DiagramCategory, DiagramKind, DiagramLabel, DiagramSettings, DiagramSize};
pub use globe::{Globe, Projection};
pub use raster::{RasterClassRow, RasterDefaults, RasterLayer, RasterRenderer, RasterStyle, Resampling, RowsOf, Stretch};
pub use shapes::Shapes;
pub use symbology::{
    ArrowHalf, ArrowHeads, ClassMethod, Classer, FontName, Glyph, LabelBackground, LabelClass, LabelGuide, LabelKey, LabelMatcher,
    LabelPlacement, LabelRepel, Labeling, LineArrow, LineCap, LineGradient, LineJoin, LineMark, LineMarkers, LineStroke, Marker,
    MarkerRotation, Picture, Placements, Renderer, RepelDirection, SquareSide, SquareTo, Symbol,
};
pub use tiles::{TileKind, TileLayer};

/// Where a locked label stays.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LockedPlace {
    /// The place it took: 0 its own, else one of its alternatives (#1011), numbered from 1.
    pub place: u8,
    /// How far a callout or a repel moved it from there (points, right and down), if one did.
    pub callout: Option<[f32; 2]>,
    /// How many lines a repel broke its text into (#4528); 0 where it didn't.
    pub lines: u8,
}

use rustgis_data::crs_block::CrsBlock;
use rustgis_data::raster::Crs;
use rustgis_data::{Dataset, Geometry, GeometryType};
use rustgis_geom::{Coord, Extent};
use serde::{Deserialize, Serialize};

/// What a layer read in place says when its labels, symbols or display filters read `@row_number`
/// and the `features` drawn can't be placed in the whole layer.
fn unnumbered(features: usize) -> String {
    format!(
        "{features} feature(s) in this view have no @row_number, as their positions in the whole layer aren't known: labels and symbols using it leave it empty, and a display filter or label class using it may leave them out. Use Load All Features"
    )
}

const RENUMBERED_SELECTION_CLEARED: &str = "the selection was cleared: the layer's source has no key, so its features are numbered as read, and the new definition query numbers them anew";

/// The backdrop drawn under every layer. Each is drawn from the built-in world outline.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Basemap {
    #[default]
    Paper,
    Midnight,
    Ocean,
    Atlas,
    Blank,
}

impl Basemap {
    pub const ALL: [Basemap; 5] = [Basemap::Paper, Basemap::Midnight, Basemap::Ocean, Basemap::Atlas, Basemap::Blank];
    pub fn label(self) -> &'static str {
        match self {
            Basemap::Paper => "Paper",
            Basemap::Midnight => "Midnight",
            Basemap::Ocean => "Ocean",
            Basemap::Atlas => "Atlas",
            Basemap::Blank => "Blank",
        }
    }
    pub fn code(self) -> &'static str {
        match self {
            Basemap::Paper => "paper",
            Basemap::Midnight => "midnight",
            Basemap::Ocean => "ocean",
            Basemap::Atlas => "atlas",
            Basemap::Blank => "blank",
        }
    }
    pub fn from_code(s: &str) -> Option<Basemap> {
        Basemap::ALL.into_iter().find(|b| b.code().eq_ignore_ascii_case(s.trim()) || b.label().eq_ignore_ascii_case(s.trim()))
    }
    /// (water, land, land outline, graticule) colours.
    pub fn palette(self) -> (Rgba, Rgba, Rgba, Rgba) {
        match self {
            Basemap::Paper => {
                (Rgba::rgb(0xDD, 0xE4, 0xEA), Rgba::rgb(0xF6, 0xF5, 0xF1), Rgba::rgb(0xC9, 0xC9, 0xC4), Rgba::new(0x9A, 0xA8, 0xB4, 60))
            }
            Basemap::Midnight => {
                (Rgba::rgb(0x1A, 0x1F, 0x26), Rgba::rgb(0x2E, 0x33, 0x3A), Rgba::rgb(0x47, 0x4D, 0x55), Rgba::new(0x80, 0x90, 0xA0, 40))
            }
            Basemap::Ocean => {
                (Rgba::rgb(0x9C, 0xC6, 0xE0), Rgba::rgb(0xE9, 0xE4, 0xD4), Rgba::rgb(0xB8, 0xB0, 0x98), Rgba::new(0xFF, 0xFF, 0xFF, 90))
            }
            Basemap::Atlas => {
                (Rgba::rgb(0xB5, 0xD5, 0xE6), Rgba::rgb(0xDC, 0xE8, 0xC8), Rgba::rgb(0xA8, 0xB4, 0x90), Rgba::new(0x60, 0x80, 0x90, 50))
            }
            Basemap::Blank => (Rgba::rgb(0xFF, 0xFF, 0xFF), Rgba::rgb(0xFF, 0xFF, 0xFF), Rgba::new(0, 0, 0, 0), Rgba::new(0, 0, 0, 0)),
        }
    }
}

/// How No Fill hid a layer's polygon fills ([`Layer::no_fill`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum NoFill {
    /// One transparent fill over every symbol: on streamed layers and layers with points or lines,
    /// whose symbols those share.
    Override,
    /// Every symbol's fill made transparent.
    Symbols,
}

/// What No Fill hid ([`Layer::hidden_fills`]), for Restore Fill to put back.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct HiddenFills {
    /// Each symbol's fill opacity before No Fill, in [`Renderer::map_symbols`] order (made 0).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub alphas: Vec<u8>,
    /// The layer's own fills before No Fill (replaced by its transparent one).
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "fills::de_fills")]
    pub fills: Vec<fills::FillLayer>,
    /// The classes' own fills before No Fill (taken off).
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "de_class_fills")]
    pub class_fills: Vec<(symbology::ClassRef, Vec<fills::FillLayer>)>,
    /// Started by No Fill on again over a layer that kept nothing (saved with No Fill on by an
    /// earlier RustGIS): it holds only what was hidden since, not what the first No Fill hid.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
}

/// A streamed layer's area to read a piece at a time ([`Layer::extent_pieces`]): its source,
/// opened, and the request for the area.
#[derive(Clone)]
pub struct ExtentPieces {
    copy: source::SourceLayer,
    src: std::sync::Arc<dyn rustgis_data::source::FeatureSource>,
    req: rustgis_data::source::Request,
}

/// A streamed layer to read whole a piece at a time ([`Layer::whole_pieces`]): its opened source.
#[derive(Clone)]
pub struct WholePieces {
    copy: source::SourceLayer,
    src: std::sync::Arc<dyn rustgis_data::source::FeatureSource>,
}

/// What a whole read of a layer's source ([`Layer::load_all_counted`]) couldn't read.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Unreadable {
    /// Rows left out.
    pub rows: usize,
    /// What it says of values in date fields that weren't dates, read as null
    /// ([`rustgis_data::source::unread_dates_note`]).
    pub dates: Option<rustgis_data::loss::Note>,
    /// What it says of date-times rounded to the microsecond
    /// ([`rustgis_data::source::rounded_dates_note`]).
    pub rounded: Option<rustgis_data::loss::Note>,
    /// Other reader diagnostics, already qualified by their source. Date diagnostics stay in
    /// their typed fields above so consumers can describe what an export did to them once.
    pub messages: rustgis_data::loss::Notes,
    /// `messages` contains the source's Z/M loss diagnostic (a note with `dropped.zm`). An export can keep that more
    /// specific report instead of also emitting its generic already-dropped-Z/M warning.
    pub zm_noted: bool,
}

/// How many rows [`Layer::drawn_rows_on`] looks at between its looks at Cancel.
pub const GROUND_CHECK_ROWS: usize = 4096;

/// How many rows [`Layer::drawn_rows_checked`] looks at between its looks at Cancel.
pub const DRAWN_CHECK_ROWS: usize = rustgis_data::query::CHECK_ROWS;

/// What a legend counts of a layer's features (#3237), added to as they are read
/// ([`Layer::count_for_legend`]).
#[derive(Debug, Default)]
pub struct LegendCount {
    /// Every feature read, drawn or not.
    features: usize,
    /// Those drawn.
    total: u64,
    /// Those drawn in each class, as [`Renderer`] counts them.
    classes: Vec<u64>,
    /// Those drawn with no value for Graduated Colors.
    missing: u64,
}

impl LegendCount {
    /// The number of features drawn.
    pub fn total(&self) -> u64 {
        self.total
    }
}

/// A layer: a dataset drawn with a renderer and labels.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct Layer {
    pub id: u32,
    pub name: String,
    pub visible: bool,
    pub dataset: Dataset,
    #[serde(deserialize_with = "de_renderer_counted")]
    pub renderer: Renderer,
    pub labels: Labeling,
    /// 0 = opaque, 100 = invisible.
    pub transparency: f32,
    /// Drawn only when zoomed in beyond 1:`min_scale` (out-beyond limit), if set.
    #[serde(default)]
    pub min_scale: Option<f64>,
    /// Drawn only when zoomed out beyond 1:`max_scale` (in-beyond limit), if set.
    #[serde(default)]
    pub max_scale: Option<f64>,
    /// Definition query: only matching features draw.
    #[serde(default)]
    pub definition_query: Option<String>,
    /// Bound to the map's time slider: only features whose date is in its window draw.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time: Option<time::TimeBinding>,
    /// Selected rows (indices into `dataset.features`).
    #[serde(default)]
    pub selection: Vec<usize>,
    /// Whether the Layers pane shows the legend classes.
    #[serde(default = "yes")]
    pub expanded: bool,
    #[serde(default = "yes")]
    pub selectable: bool,
    /// A graphics layer: each feature carries its own style (see [`graphics`]).
    #[serde(default)]
    pub graphics: bool,
    /// How the layer blends with what's beneath.
    #[serde(default)]
    pub blend: effects::Blend,
    /// How each feature of a feature layer is drawn over those before it, onto the layer's own
    /// picture, which [`Layer::blend`] then blends with what's beneath (#2521).
    #[serde(default, skip_serializing_if = "effects::Blend::is_normal")]
    pub feature_blend: effects::Blend,
    /// A polygon layer (by name) outside whose shapes this layer is hidden.
    #[serde(default)]
    pub mask: Option<String>,
    /// A raster whose values say where this layer shows (#3147); `layer.mask` sets this or
    /// `mask`, never both.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raster_mask: Option<effects::ValueMask>,
    /// A soft shadow drawn under the layer (#3734); vector layers only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadow: Option<effects::DropShadow>,
    /// A soft glow drawn round the layer (#3734); vector layers only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub glow: Option<effects::OuterGlow>,
    /// Its colours greyed, lightened or changed in contrast (#5200); raster layers only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<effects::Tone>,
    /// Scale-dependent feature filters.
    #[serde(default)]
    pub display_filters: Vec<effects::DisplayFilter>,
    /// Points drawn as counted bins.
    #[serde(default)]
    pub aggregation: Option<effects::Aggregation>,
    /// Polygons drawn extruded.
    #[serde(default)]
    pub extrusion: Option<effects::Extrusion>,
    /// Its features of one class merged before they're drawn ([`merge`], #882 piece 8d):
    /// polygons as one shape without the outlines between neighbours, lines joined end to end.
    /// Selection, labels and editing keep the features themselves. Drawn only by polygon and line
    /// layers without per-feature styles ([`Layer::merges`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub merged: bool,
    /// A polygon layer filled outside its polygons (#882 piece 8d): each class's polygons are cut
    /// out of the view and the rest filled with the class's symbol, for a mask around a study
    /// area. Their outlines are drawn along each feature, or along the merged edges where the
    /// layer is also [`Layer::merged`]. Selection, labels and editing keep the features
    /// themselves. Drawn only without per-feature styles ([`Layer::inverts`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub inverted: bool,
    /// A line layer's stacked strokes, drawn bottom first in place of its single stroke (none:
    /// the renderer's stroke alone). A point layer's are its marks: each stroke of markers draws
    /// its marker at the point, bottom first, in place of the symbol's (see
    /// [`LineStroke`]); a stroke without markers draws nothing there.
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "symbology::de_strokes")]
    pub line_strokes: Vec<symbology::LineStroke>,
    /// A polygon layer's stacked fills, drawn bottom first inside each polygon in place of its
    /// symbol's fill (none: that fill alone); the outline is drawn over them (see
    /// [`fills::FillLayer`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "fills::de_fills")]
    pub fill_layers: Vec<fills::FillLayer>,
    /// How No Fill hides the polygon fills, while it is on: a new symbology, a fill colour or a
    /// fill in the symbol's colour shows them again. A fill colour chosen transparent isn't this.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_no_fill")]
    pub no_fill: Option<NoFill>,
    /// What No Fill hid, while it is on: Restore Fill puts back what wasn't changed since.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_hidden_fills")]
    pub hidden_fills: Option<HiddenFills>,
    /// Draws the layer in levels (symbol levels): every feature's strokes, or every point's marks,
    /// of one [`LineStroke::level`] before any of the next, so road casings join under the cores
    /// instead of cutting across them where lines meet.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stroke_levels: bool,
    /// When a polygon layer draws in levels, the level its outlines draw at: every feature's
    /// outline goes down with that level's fills, over them (QGIS's outline layer at a pass of its
    /// own, so outlines lie over every neighbour's fill). `None` draws each outline with its
    /// feature's top fill, over it, as with levels off.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "fills::de_level")]
    pub fill_outline_level: Option<u8>,
    /// Turns each point's marker (and its marks, their offsets with them) by the angle in a
    /// field, as QGIS's data-defined symbol angle does.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "symbology::de_marker_rotation")]
    pub marker_rotation: Option<symbology::MarkerRotation>,
    /// A small chart drawn on each feature from several numeric fields (pie or bars), as ArcGIS
    /// Pro's Chart symbology and QGIS's Diagrams draw, over the renderer's own symbol.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "diagram::de_diagram")]
    pub diagram: Option<diagram::DiagramSettings>,
    /// Its symbol's size, colours, outline width and marker angle per feature, each by an
    /// expression (none set: the renderer's symbol alone); drawn through [`Layer::styler`].
    #[serde(default, skip_serializing_if = "symbol_by::SymbolBy::is_empty", deserialize_with = "symbol_by::de_symbol_by")]
    pub symbol_by: symbol_by::SymbolBy,
    /// A point layer's marker size from a numeric field, beside the colours of its Unique Values
    /// or Graduated Colors classes; drawn through [`Layer::styler`], before [`Layer::symbol_by`]'s
    /// size expression (which wins where it gives a size). Kept, unused, under another renderer.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "symbol_by::de_size_by")]
    pub size_by: Option<symbol_by::SizeBy>,
    /// The scale (1:N) its symbol and label sizes are set for: drawn at another scale they grow
    /// and shrink with the map, as on paper (QGIS's reference scale). `None`: they keep their
    /// size on screen.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_reference_scale")]
    pub reference_scale: Option<f64>,
    /// Layers with a higher priority draw above lower ones, whatever their order (the scene's
    /// depth priority).
    #[serde(default)]
    pub priority: i32,
    /// Domains, subtypes, attribute rules, contingent values, archive and templates.
    #[serde(default, skip_serializing_if = "design::Design::is_empty")]
    pub design: design::Design,
    /// Tables and layers joined by a key (#4161), their fields after the layer's own in `dataset`
    /// while they are found; saved without those columns.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub joins: Vec<join::Join>,
    /// Set for raster layers (whose `dataset` is empty).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raster: Option<RasterLayer>,
    /// Set for streamed layers, whose `dataset` holds the features of the last view read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<source::SourceLayer>,
    /// Set for a layer loaded whole from a PostGIS table to be edited: the table its edits are
    /// saved to, and the rows' versions as loaded (desktop only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub postgis: Option<source::PostgisEdit>,
    /// Server-side PostgreSQL cluster + database identity (`<system_identifier>:<datname>`) observed
    /// when this layer's rows were read from PostGIS: `Some(None)` for rows of a server that didn't
    /// say, `None` for rows not read in this session (reopened from a project). Never saved in
    /// project files.
    #[serde(skip)]
    pub postgis_server_id: Option<Option<String>>,
    /// The GeoPackage table this layer's edits save to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpkg: Option<source::GpkgEdit>,
    /// Set for a layer read whole from a Shapefile, GeoJSON file or GeoParquet (its `dataset.source`): the
    /// file and the layer as they were when last in step, to tell edits the file lacks and
    /// changes made to the file since.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub synced: Option<rustgis_data::sync::Synced>,
    /// The saved connection it was added from (its id, in the app's preferences): a layer whose
    /// source is read again logs in with that connection's login, and a project opened where
    /// the connection or its login is missing asks for one. Empty for a layer that came from no
    /// connection. Never a secret.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub connection: String,
    /// Added by an anonymous plugin command: never adopt a saved web-service login, including
    /// after saving and reopening the project.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub anonymous: bool,
    /// Who the data is from, for the map's credit line and a publication's sources: `None` takes
    /// what the file says (a GeoTIFF's Copyright tag), `Some("")` shows none, and other text
    /// replaces it. At most [`MAX_CREDIT`] characters when typed (`layer.credit`); a layer made from
    /// others has all of theirs ([`Self::set_credits`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credit: Option<String>,
    /// The credits of the layers this one was made from, each as it was given, when the credit it
    /// shows joins several. A credit's own text is never taken apart to find them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub credit_sources: Vec<String>,
    /// What the user said is fine in it for Needs attention, with why ([`exclusions`]): shared by
    /// the layer's copies, as the features are, until a command changes it.
    #[serde(default, skip_serializing_if = "exclusions::Exclusions::is_empty")]
    pub exclusions: exclusions::Exclusions,
    /// Process-local identity, preserved by snapshots but never stored in a project.
    #[serde(skip, default = "next_layer_instance")]
    instance_id: u64,
    /// Process-local replacement identity; ordinary geometry edits leave chosen vertices valid.
    #[serde(skip)]
    replacement_rev: u64,
    /// Shared, like the features: an undo snapshot or other copy of the layer doesn't copy it.
    #[serde(skip)]
    projected: std::sync::Arc<Vec<Option<Geometry>>>,
    /// Whether the projected geometry is the layer's own rows, read in place (`projected` then
    /// empty): on a map in the system it holds them in, which draws every place as it is, so no
    /// copy is made ([`Layer::projected_in`]).
    #[serde(skip)]
    projected_own: bool,
    /// The active Mercator display level; full projection stays lazy for interaction.
    #[serde(skip)]
    display: Option<std::sync::Arc<lod::Display>>,
    /// Recent unsuccessful display attempts, keyed by their geometry, level and budget inputs,
    /// with why each made no level.
    #[serde(skip)]
    display_rejected: Vec<(lod::Rejected, lod::Refused)>,
    #[serde(skip)]
    display_shapes: Option<(std::sync::Weak<()>, Crs, lod::Rows)>,
    /// Recent display levels, shared by snapshots and bounded together with `thinned`.
    #[serde(skip)]
    display_levels: Vec<std::sync::Arc<lod::Display>>,
    /// Each projected geometry's extent, for culling without walking its vertices.
    #[serde(skip)]
    projected_extents: std::sync::Arc<Vec<Extent>>,
    /// The projected geometry's line and ring vertices (those thinning can drop).
    #[serde(skip)]
    projected_vertices: usize,
    /// Thinned copies of the projected geometry by level, the latest used first (see [`lod`]);
    /// `None` for a level that draws from the full geometry, thinning saving too little there.
    #[serde(skip)]
    thinned: std::sync::Arc<Vec<(i32, Option<std::sync::Arc<Vec<Option<Geometry>>>>)>>,
    #[serde(skip)]
    projected_rev: u64,
    /// Which rows the projected geometry came from, independent of their attribute values.
    #[serde(skip)]
    projected_shapes: std::sync::Weak<()>,
    /// The projection the cache is in.
    #[serde(skip)]
    projected_for: String,
    /// The coordinate system the cache was projected from ([`Dataset::coord_crs`]).
    #[serde(skip)]
    projected_crs: Option<Crs>,
    /// Its features merged as last drawn ([`Layer::merged`]), shared with its copies drawn off the
    /// window's thread.
    #[serde(skip)]
    merged_shapes: std::sync::Arc<std::sync::Mutex<merge::Kept>>,
    /// Its geometry in longitude/latitude for the globe, when held in another system
    /// ([`Layer::lonlat_in`]): a slot of its own, so the globe and a flat projection (hit-testing,
    /// snapping) don't evict each other.
    #[serde(skip)]
    lonlat: LonLatCopy,
    /// How many of a held layer's features have a place that can't be given in
    /// longitude/latitude, found as it was last converted there (the globe's copy, frames that
    /// read it there: [`Layer::unplaced`]).
    #[serde(skip)]
    unplaced: Unplaced,
    /// How many its flat projection's drawing left out ([`Layer::projected_in`]): none on a map
    /// in its own system, which draws every place as it is. Kept apart from `unplaced`, so the
    /// globe and the flat map each say what they leave out, whichever drew last.
    #[serde(skip)]
    flat_unplaced: Unplaced,
    /// Its extent in longitude/latitude as last worked out ([`Layer::extent`]): converting every
    /// place of a layer held in another system takes long enough not to do it each frame.
    #[serde(skip)]
    extent_cache: ExtentCache,
    /// Its rings whose area is ambiguous, as last counted ([`Layer::ambiguous_areas`]), so a
    /// symbology reading `$area` applied again doesn't read every feature again.
    #[serde(skip)]
    areas_cache: AreasCache,
    /// A grid of its rows' boxes in its own coordinates, as last made ([`Layer::rows_touching`]).
    #[serde(skip)]
    row_boxes: row_boxes::Cache,
    /// An index of its kept projected boxes, for clicks, box selection and snapping
    /// ([`Layer::projected_rows_where`]).
    #[serde(skip)]
    hit_index: hit_index::Cache,
    /// Whether its projected or longitude/latitude copy was used since the map was detached for a
    /// drawing ([`Map::detach_reads`]): what an export drew, and so can say of itself.
    /// Hit-testing and snapping use them too, but on the live map, which no export reads this
    /// from.
    #[serde(skip)]
    drawn: DrawnBy,
    /// Allocation identities and byte totals, shared with render snapshots without retaining rows.
    #[serde(skip)]
    view_memory: view_memory::Cache,
    /// Geometry families in the current rows, invalidated by copy-on-write edits and window reads.
    #[serde(skip)]
    geometry_kinds: geometry_kinds::Cache,
    /// The rows its definition query last kept, until anything they were found from changes
    /// ([`Layer::query_rows_with`]).
    #[serde(skip)]
    query_mask: query_mask::Cache,
    /// The Unique Values classes its legend last found among its kept rows, kept until anything
    /// they were found from changes, so a legend shown on every frame doesn't walk every row.
    #[serde(skip)]
    legend_classes: legend_classes::Cache,
    /// Bumped whenever geometry changes so caches rebuild.
    #[serde(default)]
    pub geometry_rev: u64,
    /// Per-layer counter bumped by [`Layer::clear_cache`] so downstream render caches invalidate
    /// entries for this layer without affecting other layers or temporary copies.
    #[serde(skip)]
    cache_gen: u64,
    /// Its fill and outline levels read with other than saved, to be said where it was read
    /// ([`fills::de_level`]); none for a layer not read from a file.
    #[serde(skip)]
    pub levels_unread: LevelsUnread,
    /// Repairs of this layer's saved strokes, kept until its reader reports them.
    #[serde(skip)]
    pub stroke_reads: StrokeReads,
}

/// What of a layer was read other than saved ([`fills::Unread`]): all of it, and what is in its
/// renderer, which a style taken from it keeps.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LevelsUnread {
    pub all: fills::Unread,
    pub in_renderer: fills::Unread,
}

/// Saved stroke repairs, with the renderer's share kept for styles imported from this layer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StrokeReads {
    pub all: symbology::StrokeRepairs,
    pub renderer: symbology::StrokeRepairs,
}

thread_local! {
    /// Stroke repairs of the renderer currently read for a layer.
    static RENDERER_STROKES: std::cell::Cell<symbology::StrokeRepairs> = const { std::cell::Cell::new(symbology::StrokeRepairs { dropped: 0, adjusted: 0 }) };
    /// [`LevelsUnread::in_renderer`] of the layer being read, from [`de_renderer_counted`].
    static RENDERER_LEVELS: std::cell::Cell<fills::Unread> = const { std::cell::Cell::new(fills::Unread { levels: 0, settings: 0 }) };
}

/// A layer's renderer, its levels read as other than saved counted apart too.
fn de_renderer_counted<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Renderer, D::Error> {
    let ((read, strokes), n) = fills::counted_within(|| symbology::counted_stroke_repairs_within(|| Renderer::deserialize(d)));
    RENDERER_STROKES.set(strokes);
    RENDERER_LEVELS.set(n);
    read
}

impl Serialize for Layer {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        // Saved without the joined columns (#4161): the joins are worked out again on reading.
        match self.own_dataset() {
            std::borrow::Cow::Borrowed(_) => Layer::serialize(self, s),
            std::borrow::Cow::Owned(dataset) => {
                let mut own = self.clone();
                own.dataset = dataset;
                Layer::serialize(&own, s)
            }
        }
    }
}

impl<'de> Deserialize<'de> for Layer {
    /// Read as saved, keeping the count of its own levels read as other than saved.
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        RENDERER_STROKES.take();
        let ((read, strokes), all) = fills::counted(|| symbology::counted_stroke_repairs(|| Layer::deserialize(d)));
        let renderer_strokes = RENDERER_STROKES.take();
        let in_renderer = RENDERER_LEVELS.take();
        let mut layer = read?;
        layer.levels_unread = LevelsUnread { all, in_renderer };
        layer.stroke_reads = StrokeReads { all: strokes, renderer: renderer_strokes };
        Ok(layer)
    }
}

fn yes() -> bool {
    true
}

fn next_layer_instance() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

impl Layer {
    /// Whether the fields it will read haven't come yet: a streamed or raster layer holds none
    /// until its reader gives them. A layer with no fields and no reader (one with only geometry,
    /// whatever file it was recorded as coming from) has what it will ever have.
    pub fn fields_come_later(&self) -> bool {
        self.dataset.fields.is_empty() && (self.source.is_some() || self.raster.is_some())
    }

    /// Clears transient read repairs after their retained layer has reported them.
    pub fn clear_read_counts(&mut self) {
        self.levels_unread = LevelsUnread::default();
        self.stroke_reads = StrokeReads::default();
        if let Some(block) = self.dataset.crs_block.as_mut() {
            block.clear_unread();
        }
        self.exclusions.clear_unread();
    }

    /// Whether saving this layer serializes a [`rustgis_data::raster::Crs`] for which `pred` holds
    /// (such as [`rustgis_data::raster::Crs::needs_wkt`], one requiring `crs-wkt`).
    /// Exhaustively destructured so any new `Crs`-bearing field forces an explicit decision.
    pub fn any_saved_crs(&self, pred: impl Fn(rustgis_data::raster::Crs) -> bool + Copy) -> bool {
        let Self {
            id: _,
            name: _,
            visible: _,
            dataset,
            renderer: _,
            labels: _,
            transparency: _,
            min_scale: _,
            max_scale: _,
            definition_query: _,
            time: _,
            selection: _,
            expanded: _,
            selectable: _,
            graphics: _,
            blend: _,
            feature_blend: _,
            mask: _,
            raster_mask: _,
            joins: _,
            shadow: _,
            glow: _,
            tone: _,
            display_filters: _,
            aggregation: _,
            extrusion: _,
            merged: _,
            inverted: _,
            line_strokes: _,
            fill_layers: _,
            no_fill: _,
            hidden_fills: _,
            stroke_levels: _,
            fill_outline_level: _,
            marker_rotation: _,
            diagram: _,
            symbol_by: _,
            size_by: _,
            reference_scale: _,
            priority: _,
            design: _,
            raster: _,
            source,
            postgis: _,
            gpkg: _,
            synced: _,
            connection: _,
            anonymous: _,
            credit: _,
            credit_sources: _,
            exclusions: _,
            instance_id: _,
            replacement_rev: _,
            projected: _,
            projected_own: _,
            display: _,
            display_rejected: _,
            display_shapes: _,
            display_levels: _,
            projected_extents: _,
            projected_vertices: _,
            thinned: _,
            projected_rev: _,
            projected_shapes: _,
            projected_for: _,
            projected_crs: _,
            merged_shapes: _,
            lonlat: _,
            unplaced: _,
            flat_unplaced: _,
            extent_cache: _,
            areas_cache: _,
            row_boxes: _,
            hit_index: _,
            drawn: _,
            view_memory: _,
            geometry_kinds: _,
            query_mask: _,
            legend_classes: _,
            geometry_rev: _,
            cache_gen: _,
            levels_unread: _,
            stroke_reads: _,
            postgis_server_id: _,
        } = self;
        dataset.any_saved_crs(pred) || source.as_ref().is_some_and(|s| s.any_saved_crs(pred))
    }

    /// Identifies this live layer, independently of its reusable map-local ID.
    pub fn instance_id(&self) -> u64 {
        self.instance_id
    }

    /// Identifies the current source contents independently of ordinary vertex edits.
    pub fn replacement_revision(&self) -> u64 {
        self.replacement_rev
    }

    /// Marks a wholesale data replacement, not an edit to the existing features.
    pub fn touch_replacement(&mut self) {
        self.replacement_rev = next_layer_instance();
    }

    /// Starts a distinct live instance after copying a layer or its owning map, with a merge of
    /// its own ([`Layer::merged_shapes`]). Undo and render snapshots must retain both instead.
    pub fn renew_instance_id(&mut self) {
        self.instance_id = next_layer_instance();
        self.merged_shapes = Default::default();
    }

    /// Baseline rows for a layer loaded for source editing.
    pub fn edit_versions(&self) -> Option<&source::Versions> {
        self.postgis.as_ref().map(|e| &e.versions).or_else(|| self.gpkg.as_ref().map(|e| &e.versions))
    }

    /// Local linked paths, followed by the dataset's record-only provenance.
    pub fn file_paths_mut(&mut self) -> Vec<(&mut String, bool)> {
        let Layer { dataset, source, raster, gpkg, .. } = self;
        let mut paths = Vec::new();
        if let Some(src) = source {
            if let Some(g) = &mut src.gdal {
                paths.push((&mut g.path, false));
            } else if let Some(d) = &mut src.duckdb {
                if let Some(p) = &mut d.database {
                    paths.push((p, false));
                }
            } else if src.embedded.is_none()
                && src.postgis.is_none()
                && src.mysql.is_none()
                && src.sqlserver.is_none()
                && let Some(p) = &mut src.path
            {
                paths.push((p, false));
            }
        }
        if let Some(r) = raster {
            if r.embedded.is_none()
                && let Some(p) = &mut r.path
            {
                paths.push((p, false));
            }
            if let Some(z) = &mut r.time_zarr {
                paths.push((&mut z.store, false));
            }
        }
        if let Some(g) = gpkg {
            paths.push((&mut g.path, false));
        }
        if let Some(p) = &mut dataset.source {
            paths.push((p, true));
        }
        paths.retain(|(p, _)| paths::is_local(p));
        paths
    }

    /// The original local file replaced by Repair Data Source.
    pub fn linked_file(&self) -> Option<&str> {
        let p = if let Some(r) = &self.raster {
            if r.embedded.is_some() {
                return None;
            }
            r.time_zarr.as_ref().map(|z| z.store.as_str()).or(r.path.as_deref())
        } else {
            self.source.as_ref().and_then(source::SourceLayer::linked_file)
        };
        p.filter(|p| paths::is_local(p))
    }

    /// Whether the layer holds its features but saves its edits to a local file: one opened for
    /// editing from a GeoPackage on this computer, with no linked file of its own
    /// ([`Layer::linked_file`]). A package or layer file that holds the layer says so: it opens
    /// with the features, but Save Edits needs that file.
    pub fn edits_saved_outside(&self) -> bool {
        self.linked_file().is_none() && self.gpkg.as_ref().is_some_and(|g| paths::is_local(&g.path))
    }

    /// The dataset within the linked container.
    pub fn linked_table(&self) -> Option<&str> {
        self.raster.as_ref().and_then(|r| r.subdataset.as_deref()).or_else(|| {
            self.source.as_ref().and_then(|s| {
                s.table
                    .as_deref()
                    .or_else(|| s.gdal.as_ref().map(|g| g.layer.as_str()))
                    .or_else(|| s.duckdb.as_ref().and_then(|d| d.table.as_deref()))
            })
        })
    }

    /// Installs a fresh source, retaining styling except an untouched no-geometry default.
    /// Clears feature-specific state whose ids may identify different features, returning the
    /// number of saved label moves reset for a notice. For every vector format, a field of the
    /// fresh source keeps the alias of the saved field of the same name
    /// (`replacement_fields`).
    pub fn replace_source(&mut self, mut src: source::SourceLayer) -> usize {
        self.selection.clear();
        let moved = self.labels.in_order().map(|class| class.moved.len()).sum();
        self.labels.default.moved.clear();
        self.labels.classes.iter_mut().for_each(|class| class.moved.clear());
        src.reads = self.source.as_ref().map_or(0, |old| old.reads);
        if let Some(info) = src.info() {
            if self.dataset.geometry_type == rustgis_data::GeometryType::None
                && info.geometry_type != rustgis_data::GeometryType::None
                && let Renderer::Single(sym) = &self.renderer
                && let Some(seed) = sym.default_seed(rustgis_data::GeometryType::None)
            {
                self.renderer = Renderer::Single(Symbol::default_for(info.geometry_type, seed));
            }
            self.dataset.geometry_type = info.geometry_type;
            self.dataset.fields = Self::replacement_fields(&self.dataset.fields, &info.fields);
            self.dataset.crs = info.coordinate_system();
            // The new source's Z and M, which reading it drops (see `Dataset::zm_dropped`).
            self.dataset.zm_dropped = info.zm_dropped;
            self.dataset.crs_block = CrsBlock::read_again(self.dataset.crs_block.as_ref(), info.crs_block.clone());
        }
        self.dataset.source = src.linked_file().map(String::from);
        self.source = Some(src);
        self.touch_replacement();
        self.install(Vec::new());
        moved
    }

    /// Names the first few saved fields a replaced source's `fresh` ones don't have, which go, with the
    /// names a person gave them.
    pub fn removed_source_fields_note(&self, fresh: &[rustgis_data::Field]) -> Option<String> {
        Self::removed_fields_note(&self.own_dataset().fields, fresh)
    }

    /// Gives `fresh` fields, read anew, what the project holds of the layer's own fields of those
    /// names: their aliases and, for a date-time field, their time zones.
    pub fn keep_field_settings(&self, fresh: &mut [rustgis_data::Field]) {
        for field in fresh {
            let Some(saved) = self.dataset.fields.iter().find(|saved| saved.name == field.name) else { continue };
            if let Some(alias) = &saved.alias {
                field.alias = Some(alias.clone());
            }
            if field.ty == saved.ty {
                field.zone = saved.zone;
            }
        }
    }

    fn removed_fields_note(saved: &[rustgis_data::Field], fresh: &[rustgis_data::Field]) -> Option<String> {
        let removed: Vec<_> = saved.iter().filter(|saved| !fresh.iter().any(|field| field.name == saved.name)).collect();
        if removed.is_empty() {
            return None;
        }
        let count = removed.len();
        let columns = if count == 1 { "column" } else { "columns" };
        let names = removed.iter().take(5).map(|field| format!("'{}'", field.name.escape_debug())).collect::<Vec<_>>().join(", ");
        let more = if count > 5 { format!(" and {} more", count - 5) } else { String::new() };
        Some(format!("the replaced source no longer has {count} saved {columns}: {names}{more}"))
    }

    /// The replacement reader's fields, in the order it decodes them: the saved one where the name and
    /// type are the same, and the saved alias, the name a person gave it, where only the type changed.
    fn replacement_fields(saved: &[rustgis_data::Field], fresh: &[rustgis_data::Field]) -> Vec<rustgis_data::Field> {
        let kept = |field: &rustgis_data::Field| match saved.iter().find(|old| old.name == field.name) {
            Some(old) if old.ty == field.ty => old.clone(),
            Some(old) => rustgis_data::Field { alias: old.alias.clone().or_else(|| field.alias.clone()), ..field.clone() },
            None => field.clone(),
        };
        fresh.iter().map(kept).collect()
    }

    /// Reopens a source whose contents a command deliberately replaced. Its new header is
    /// authoritative; retain aliases for unchanged columns, but discard the old window before
    /// any new rows can be paired with it. Obsolete label moves are reset with a counted note,
    /// including on failed reopening. External source changes still use strict validation.
    pub fn refresh_replaced_source(&mut self) -> Result<(), String> {
        let Some(source) = &mut self.source else { return Ok(()) };
        let moved: usize = std::iter::once(&self.labels.default).chain(&self.labels.classes).map(|class| class.moved.len()).sum();
        self.labels.default.moved.clear();
        self.labels.classes.iter_mut().for_each(|class| class.moved.clear());
        source.saved_count_checked = true;
        let reopened = source.reopen(&self.dataset.fields);
        if moved > 0 {
            source.saw_read_notes(&[format!("{moved} saved label move(s) reset: replacement data may reuse feature ids").into()]);
        }
        if let Err(error) = reopened {
            self.touch_replacement();
            self.install(Vec::new());
            return Err(error);
        }
        let fresh_count = source.info().and_then(|i| i.count);
        if let Some(info) = source.info() {
            let removed = Self::removed_fields_note(&self.dataset.fields, &info.fields);
            let fields = Self::replacement_fields(&self.dataset.fields, &info.fields);
            let was = std::mem::replace(&mut self.dataset.fields, fields);
            self.dataset.geometry_type = info.geometry_type;
            self.dataset.crs = info.coordinate_system();
            self.dataset.zm_dropped = info.zm_dropped;
            self.dataset.crs_block = CrsBlock::read_again(self.dataset.crs_block.as_ref(), info.crs_block.clone());
            if let Some(removed) = removed {
                source.saw_read_notes(&[removed.into()]);
            }
            // The saved lines' or priorities' fields may be among those gone (#4558, #4826).
            // (Labels that are off draw nothing, so there is nothing to lose.)
            if self.labels.enabled {
                let turned = self.labels.priorities_now_text_note(&was, &self.dataset);
                self.labels.unread_notes(&self.dataset).chain(turned).for_each(|note| source.saw_read_notes(&[note]));
            }
        }
        if let Some(count) = fresh_count {
            source.saved_count = Some(count);
        }
        self.touch_replacement();
        self.install(Vec::new());
        Ok(())
    }

    /// The dataset, streamed, raster, time-following Zarr and GRIB rows addresses used to read
    /// this layer again, in that order. Local paths are included; database origins stay
    /// password-free.
    pub fn addresses_mut(&mut self) -> impl Iterator<Item = &mut String> {
        self.dataset.source.iter_mut().chain(self.source.iter_mut().filter_map(|source| source.path.as_mut())).chain(
            self.raster.iter_mut().flat_map(|raster| {
                raster
                    .path
                    .iter_mut()
                    .chain(raster.time_zarr.iter_mut().map(|zarr| &mut zarr.store))
                    .chain(raster.rows.iter_mut().map(|rows| &mut rows.url))
            }),
        )
    }

    pub fn new(id: u32, dataset: Dataset) -> Self {
        let renderer = Renderer::Single(Symbol::default_for(dataset.geometry_type, id));
        Layer {
            id,
            instance_id: next_layer_instance(),
            replacement_rev: 0,
            name: dataset.name.clone(),
            visible: true,
            labels: Labeling::default_for(&dataset),
            dataset,
            renderer,
            transparency: 0.0,
            min_scale: None,
            max_scale: None,
            definition_query: None,
            time: None,
            selection: Vec::new(),
            expanded: true,
            selectable: true,
            graphics: false,
            blend: effects::Blend::Normal,
            feature_blend: effects::Blend::Normal,
            mask: None,
            raster_mask: None,
            joins: Vec::new(),
            shadow: None,
            glow: None,
            tone: None,
            display_filters: Vec::new(),
            aggregation: None,
            extrusion: None,
            merged: false,
            inverted: false,
            line_strokes: Vec::new(),
            fill_layers: Vec::new(),
            no_fill: None,
            hidden_fills: None,
            stroke_levels: false,
            fill_outline_level: None,
            marker_rotation: None,
            diagram: None,
            symbol_by: Default::default(),
            size_by: None,
            reference_scale: None,
            priority: 0,
            design: design::Design::default(),
            raster: None,
            source: None,
            postgis: None,
            postgis_server_id: None,
            gpkg: None,
            synced: None,
            connection: String::new(),
            anonymous: false,
            credit: None,
            credit_sources: Vec::new(),
            exclusions: Default::default(),
            projected: Default::default(),
            projected_own: false,
            display: None,
            display_rejected: Vec::new(),
            display_shapes: None,
            display_levels: Vec::new(),
            projected_extents: Default::default(),
            projected_vertices: 0,
            thinned: Default::default(),
            projected_rev: u64::MAX,
            projected_shapes: Default::default(),
            projected_for: String::new(),
            projected_crs: None,
            merged_shapes: Default::default(),
            lonlat: LonLatCopy::default(),
            unplaced: Unplaced::default(),
            flat_unplaced: Unplaced::default(),
            extent_cache: ExtentCache::default(),
            areas_cache: AreasCache::default(),
            row_boxes: Default::default(),
            hit_index: Default::default(),
            drawn: DrawnBy::default(),
            geometry_rev: 0,
            cache_gen: 0,
            levels_unread: LevelsUnread::default(),
            stroke_reads: StrokeReads::default(),
            view_memory: Default::default(),
            geometry_kinds: Default::default(),
            query_mask: Default::default(),
            legend_classes: Default::default(),
        }
    }

    /// A raster layer.
    pub fn new_raster(id: u32, name: impl Into<String>, raster: RasterLayer) -> Self {
        let name = name.into();
        let mut l = Layer::new(id, Dataset::new(name.clone(), GeometryType::None, Vec::new()));
        l.selectable = false;
        l.labels.enabled = false;
        l.raster = Some(raster);
        l
    }

    /// The credit the map shows for this layer: its own (`credit`), or else [`Self::file_credit`];
    /// `None` when there is none or it is set to show none.
    pub fn credit_shown(&self) -> Option<&str> {
        match &self.credit {
            Some(c) => Some(c.trim()).filter(|c| !c.is_empty()),
            None => self.file_credit(),
        }
    }

    /// The credit the layer's file gives: a raster's Copyright tag.
    pub fn file_credit(&self) -> Option<&str> {
        let data = self.raster.as_ref().and_then(|r| r.preview_ok("reading the file's copyright metadata"))?;
        data.copyright.as_deref().map(str::trim).filter(|c| !c.is_empty())
    }

    /// The credits the map shows for this layer, each as it was given: those of the layers it was
    /// made from while its credit still is what they join, or else [`Self::credit_shown`] whole.
    pub fn credits_shown(&self) -> Vec<&str> {
        let Some(shown) = self.credit_shown() else { return Vec::new() };
        let sources = &self.credit_sources;
        if sources.iter().all(|c| !c.trim().is_empty()) && join_credits(sources).as_deref() == Some(shown) {
            return sources.iter().map(String::as_str).collect();
        }
        vec![shown]
    }

    /// Drops the credits it was made from where its credit isn't known to be what they join, such as
    /// back to its file's. A raster whose pixels aren't in memory gives no file credit to compare, so
    /// they go there too: the file's, once read, shows the same text as one credit.
    pub fn drop_stale_credit_sources(&mut self) {
        if self.credits_shown().len() < 2 {
            self.credit_sources.clear();
        }
    }

    /// Gives this layer, made from others, their `credits` ([`distinct_credits`]); none leaves its own.
    pub fn set_credits(&mut self, credits: Vec<String>) {
        let Some(joined) = join_credits(&credits) else { return };
        self.credit = Some(joined);
        self.credit_sources = if credits.len() > 1 { credits } else { Vec::new() };
    }

    /// A graphics layer.
    pub fn new_graphics(id: u32, name: &str) -> Self {
        let mut l = Layer::new(id, graphics::dataset(name));
        l.graphics = true;
        l.labels.enabled = false;
        l
    }

    /// A streamed layer: a large file read in place, a view at a time.
    pub fn new_streamed(id: u32, source: source::SourceLayer) -> Self {
        let (name, ty, fields, crs) = match source.info() {
            Some(i) => (i.name.clone(), i.geometry_type, i.fields.clone(), i.coordinate_system()),
            None => ("layer".to_string(), GeometryType::None, Vec::new(), None),
        };
        let mut ds = Dataset::new(name, ty, fields);
        ds.crs = crs;
        ds.windowed = true;
        ds.polygon_on_left = source.polygon_on_left().unwrap_or(false);
        ds.source = source
            .path
            .clone()
            .or_else(|| source.file_name.clone())
            .or_else(|| source.postgis.as_ref().map(|p| p.database.clone()))
            .or_else(|| source.mysql.as_ref().map(|m| m.database.clone()))
            .or_else(|| source.sqlserver.as_ref().map(|m| m.database.clone()));
        let mut l = Layer::new(id, ds);
        l.source = Some(source);
        l
    }

    pub fn is_streamed(&self) -> bool {
        self.source.is_some()
    }

    /// How many features the layer has: a layer read in place has its source's total (`None` when
    /// the source doesn't say, or isn't open yet), any other the features it holds. A definition
    /// query doesn't change it.
    pub fn feature_count(&self) -> Option<u64> {
        match &self.source {
            Some(src) => src.info().and_then(|i| i.count),
            None => Some(self.dataset.features.len() as u64),
        }
    }

    /// Opens a saved project's source. When `defer_point_clouds` is `true`, native local point
    /// clouds (LAS, LAZ and `.vpc`) reopen off the UI frame even without a saved CRS override;
    /// headless sessions pass `false` so no-CRS clouds open directly. A linked GeoJSON has already
    /// scanned its properties by the time it opens, so adopt compatible additions before any window
    /// or export reads. A refusal also closes the direct chunk paths until the schema is reconciled.
    pub fn open_saved_source(&mut self, defer_point_clouds: bool) -> Result<Option<rustgis_data::loss::Note>, String> {
        let Some(source) = &mut self.source else { return Ok(None) };
        source.open_saved_for_layer(&self.dataset.fields, defer_point_clouds)?;
        let Some(info) = self.source.as_ref().and_then(source::SourceLayer::info).filter(|info| info.format == "GeoJSON") else {
            return Ok(None);
        };
        match self.fields_from_source(&info.fields, info.format) {
            Ok(fields) => {
                if let Some(source) = &mut self.source {
                    source.record_saved_count_drop();
                }
                // Project repair checks any saved rows against the schema they were saved with.
                // A normal linked project has no rows to check and can adopt the fields now.
                if !self.dataset.features.is_empty() {
                    return Ok(None);
                }
                let note = self.added_source_fields_note(&fields);
                self.dataset.fields = fields;
                Ok(note)
            }
            Err(error) => {
                if let Some(source) = &mut self.source {
                    source.schema_refused = true;
                    source.error = Some(error.clone());
                }
                Err(error)
            }
        }
    }

    /// Keeps a streamed layer's features up with the view (longitude/latitude): takes a finished
    /// read, and starts one when the view has moved beyond what was read. With `block`, reads in
    /// place and waits (for exports). Returns whether a read is still running.
    pub fn sync_source(&mut self, view: &Extent, block: bool) -> bool {
        self.sync_source_with(view, None, None, None, true, block, &rustgis_data::query::Env::default())
    }

    /// Updates the source window, using the page when its definition query depends on it. `own`
    /// is the view in map units with the map's system: taken when the source, once open, is in
    /// that system and tests its features against a box there
    /// (`FeatureSource::reads_own_box`). `scale` is the one it is drawn at, when known, `distance`
    /// the viewing distance in metres its label classes' `closest`/`farthest` are read against,
    /// and `labels` whether labels are drawn (not paused).
    fn sync_source_with(
        &mut self,
        view: &Extent,
        own: Option<&MapView<'_>>,
        scale: Option<f64>,
        distance: Option<f64>,
        labels: bool,
        block: bool,
        env: &rustgis_data::query::Env,
    ) -> bool {
        let Some(src) = &mut self.source else { return false };
        if !src.is_open() {
            // Opened once after a project loads; a failure is kept, not retried every frame.
            if src.error.is_some() || src.open_for_fields(&self.dataset.fields).is_err() {
                return false;
            }
            // A source by its web address opens off the frame: an export waits for it.
            if block && src.wait_open(std::time::Duration::from_secs(60)).is_err() {
                return false;
            }
            if !src.is_open() {
                return src.is_pending();
            }
        }
        if let Some(info) = self.source.as_ref().and_then(|s| s.info()) {
            match self.fields_from_source(&info.fields, info.format) {
                Ok(fields) => {
                    let note = self.added_source_fields_note(&fields);
                    let had_none = self.dataset.fields.is_empty();
                    // A text field that takes the source's dates ranks no label any more (#4826).
                    let retyped = self.dataset.fields.iter().zip(&fields).any(|(was, now)| was.ty != now.ty);
                    let unread_before: Option<Vec<bool>> =
                        (retyped && self.labels.enabled).then(|| self.labels.priority_unread(&self.dataset).collect());
                    self.dataset.fields = fields;
                    let dated = unread_before.and_then(|before| {
                        let now = self.labels.priority_unread(&self.dataset);
                        Labeling::priorities_note(before.into_iter().zip(now).filter(|&(before, now)| now && !before).count())
                    });
                    // A layer that had no fields takes them now, so a line setting or a priority they
                    // can't give is said here, once (#4558, #4826); with saved fields a mismatch is
                    // refused above.
                    let unread = (had_none && self.labels.enabled).then(|| self.labels.unread_notes(&self.dataset));
                    if let Some(source) = &mut self.source {
                        if source.schema_refused {
                            source.clear_error();
                            source.reread();
                        }
                        if let Some(note) = note {
                            source.saw_read_notes(&[note]);
                        }
                        unread.into_iter().flatten().chain(dated).for_each(|note| source.saw_read_notes(&[note]));
                    }
                }
                Err(error) => {
                    // Hide a refused window without losing its feature-id selection. Taking
                    // the parked vector avoids copying it again on each refused frame.
                    let mut selected = Vec::new();
                    if let Some(source) = &mut self.source {
                        selected = std::mem::take(&mut source.saved_selection);
                        source.schema_refused = true;
                        source.error = Some(error);
                    }
                    selected.extend(self.selection.iter().filter_map(|row| self.dataset.features.row(*row)).map(|feature| feature.id()));
                    self.selection.clear();
                    self.install(Vec::new());
                    if let Some(source) = &mut self.source {
                        source.saved_selection = selected;
                    }
                    return false;
                }
            }
        }
        // An opened source's dropped Z or M values, for a project saved without the mark. Added to,
        // not replaced: a source that couldn't tell (a check that timed out) mustn't clear a mark the
        // project kept, and a stale one gives one notice too many rather than one too few.
        if let Some(info) = self.source.as_ref().and_then(|s| s.info()) {
            self.dataset.zm_dropped |= info.zm_dropped;
        }
        let Some(src) = &mut self.source else { return false };
        src.window_fields = Some(self.dataset.fields.len());
        // The view keeps up to its limit of the features the query keeps (#1456). A table without
        // a key whose rows the new query numbers anew gives its features other ids: selections
        // already present are let go here, and selections made or parked while the read is pending
        // are let go when its non-empty rows install. `SourceLayer` marks `renumber_pending` so
        // that install also bumps `replacement_revision` atomically with the new rows (#5064).
        let selected = !self.selection.is_empty() || !src.saved_selection.is_empty();
        if src.set_query(self.definition_query.as_deref(), &self.dataset.fields, env) && selected {
            self.selection.clear();
            // Said on each clearing, not once for the opening: each is a new action of the user's.
            src.say(rustgis_data::loss::Note::plain(RENUMBERED_SELECTION_CLEARED));
        }
        // A failed read leaves nothing drawn for it (its error shows in Layers), not the
        // previous view's features.
        match src.poll(block) {
            source::Polled::Done(window, batch) => {
                src.saw_unread_dates(&window, &batch.unread_dates, &batch.rounded_dates);
                src.saw_null_text(&window, &batch.null_text);
                src.saw_not_utf8(&window, &batch.not_utf8);
                src.saw_read_notes(&batch.notes);
                self.install(batch.features)
            }
            source::Polled::Failed(_) => self.install(Vec::new()),
            source::Polled::Idle | source::Polled::Waiting => {}
        }
        let Some(src) = &mut self.source else { return false };
        // Decided now that the source is open: one opened in this very call (an export waiting for
        // it) reads in map units from its first window.
        let own = own.filter(|m| src.reads_own_box() && src.coord_crs() == m.system).map(|m| (m.flat, m.view));
        if let Some(wanted) = src.wanted_in(view, own) {
            src.start_wanted(wanted, block);
            match src.poll(block) {
                source::Polled::Done(window, batch) => {
                    src.saw_unread_dates(&window, &batch.unread_dates, &batch.rounded_dates);
                    src.saw_null_text(&window, &batch.null_text);
                    src.saw_not_utf8(&window, &batch.not_utf8);
                    src.saw_read_notes(&batch.notes);
                    self.install(batch.features)
                }
                source::Polled::Failed(_) => self.install(Vec::new()),
                // A thread that couldn't start leaves an error and no read.
                source::Polled::Idle if src.error.is_some() => self.install(Vec::new()),
                source::Polled::Idle | source::Polled::Waiting => {}
            }
        }
        self.say_unnumbered(scale, distance, labels);
        self.source.as_ref().is_some_and(|s| s.is_pending())
    }

    /// The ids of the selected features: those of the selected rows, and for a layer read in place
    /// those parked for its next read (a project just opened, its view not yet read).
    pub fn selected_ids(&self) -> std::collections::HashSet<u64> {
        self.iter_selected_ids().collect()
    }

    /// [`Self::selected_ids`] one at a time, for a caller that checks Cancel as it gathers them.
    pub fn iter_selected_ids(&self) -> impl Iterator<Item = u64> + '_ {
        let rows = self.selection.iter().filter_map(|r| self.dataset.features.row(*r)).map(|f| f.id());
        rows.chain(self.source.iter().flat_map(|src| src.saved_selection.iter().copied()))
    }

    /// How many features are selected, those parked for the next read included, without gathering
    /// their ids: cheap enough for every frame. Counts stored selection entries as they are without
    /// resolving stale rows, which [`Self::iter_selected_ids`] filters out during export.
    pub fn selected_count(&self) -> usize {
        self.selection.len() + self.source.as_ref().map_or(0, |src| src.saved_selection.len())
    }

    /// Clears visible row selections and any parked streamed-layer feature ids.
    pub fn clear_selection(&mut self) {
        self.selection.clear();
        if let Some(source) = &mut self.source {
            source.saved_selection.clear();
        }
    }

    /// True when a streamed layer's source has no stable key (`numbers_rows`), so view feature ids
    /// (which depend on spatial or query filtering) do not match an unnarrowed export traversal.
    pub fn unstable_selection_ids(&self) -> Result<bool, String> {
        let Some(src) = &self.source else { return Ok(false) };
        if src.has_unstable_row_ids() {
            return Ok(true);
        }
        if !src.is_open()
            && let Some(copy) = self.open_source()?
        {
            return Ok(copy.has_unstable_row_ids());
        }
        Ok(false)
    }

    /// Replaces a streamed layer's features, keeping the selection by feature id, except that a
    /// non-empty renumbered install drops selections whose ids belong to the old numbering.
    fn install(&mut self, features: Vec<rustgis_data::Feature>) {
        let areas = self.source.as_ref().and_then(|source| source.ready_cache.as_ref()).map(|cache| cache.areas).unwrap_or_default();
        let renumbered = !features.is_empty() && self.source.as_mut().is_some_and(|src| std::mem::take(&mut src.renumber_pending));
        let mut ids = std::collections::HashSet::new();
        if renumbered {
            let selected = self.selection.iter().any(|row| self.dataset.features.row(*row).is_some());
            if let Some(src) = &mut self.source {
                let parked = !src.saved_selection.is_empty();
                src.saved_selection.clear();
                if selected || parked {
                    src.say(rustgis_data::loss::Note::plain(RENUMBERED_SELECTION_CLEARED));
                }
            }
        } else {
            ids.extend(self.selection.iter().filter_map(|r| self.dataset.features.row(*r)).map(|f| f.id()));
            if let Some(src) = &mut self.source {
                ids.extend(std::mem::take(&mut src.saved_selection));
            }
        }
        let fields = self.dataset.fields.len();
        self.clear_cache();
        self.dataset.features = features.into();
        self.dataset.features.fit_values(fields);
        self.dataset.windowed = true;
        if let Some(cache) = self.source.as_ref().and_then(|s| s.ready_cache.as_ref()) {
            self.dataset.features.number_rows(cache.numbers);
        }
        // Held as the source gives them, in its own system.
        if let Some(src) = &self.source {
            self.dataset.held_in = src.coord_crs();
            if let Some(left) = src.polygon_on_left() {
                self.dataset.polygon_on_left = left;
            }
        }
        if let Some(src) = &mut self.source {
            src.reads = src.reads.wrapping_add(1);
        }
        self.selection = if ids.is_empty() {
            Vec::new()
        } else {
            self.dataset.features.rows().enumerate().filter(|(_, f)| ids.contains(&f.id())).map(|(i, _)| i).collect()
        };
        self.touch_geometry();
        if renumbered {
            self.touch_replacement();
        }
        if let Some(cache) = self.source.as_mut().and_then(|s| s.ready_cache.take()) {
            self.projected = cache.projected;
            self.projected_own = cache.own;
            self.projected_extents = cache.extents;
            self.projected_vertices = cache.vertices;
            self.projected_for = cache.key;
            // Projected from the system the source gives its window in.
            self.projected_crs = Some(cache.crs);
            self.projected_rev = self.geometry_rev;
            self.projected_shapes = self.dataset.features.geometry_key();
            // Measured as held: the columns the rows became, not the rows the source gave.
            let feature_bytes = self.dataset.features.held_bytes();
            self.view_memory.seed(&self.dataset.features, &self.projected, feature_bytes, cache.projected_bytes);
        }
        if let Some(source) = &mut self.source {
            source.area_counts = areas;
            source.area_features = Some(self.dataset.features.allocation_key());
        }
    }

    /// Allocated row, projected-geometry, extent and optional display storage for this layer.
    /// Snapshots report the same shared allocations; totals are memoized until mutable access
    /// changes an allocation identity, including edits through the public dataset API. Stale
    /// allocations still count until the next preparation or explicit cache clear releases them.
    pub fn view_cache_bytes(&self) -> usize {
        self.view_memory
            .total(&self.dataset.features, &self.projected, &self.projected_extents, &self.thinned)
            .saturating_add(self.display_levels.iter().map(|d| d.bytes).sum::<usize>())
            // The globe's copy of a held layer, kept beside the flat projection.
            .saturating_add(if self.lonlat.fits(self) { self.lonlat.bytes } else { 0 })
    }

    /// Every feature of a streamed layer's source (up to the read limit), for tools and for
    /// loading the layer into memory.
    pub fn load_all(&self) -> Result<Dataset, String> {
        self.load_all_counted().map(|(ds, _)| ds)
    }

    /// Keeps saved aliases and compatible date handling, adopts appended fields, and refuses
    /// positional reads after columns move, disappear or change type. No source rows are copied.
    fn fields_from_source(&self, source: &[rustgis_data::Field], format: &str) -> Result<Vec<rustgis_data::Field>, String> {
        if self.dataset.fields.is_empty() {
            return Ok(source.to_vec());
        }
        let mut fields = self.dataset.fields.clone();
        self.date_fields_from_source(&mut fields, source, format)?;
        let mismatch = fields.iter().zip(source).find(|(saved, fresh)| {
            saved.name != fresh.name || (saved.ty != fresh.ty && !(saved.ty == rustgis_data::FieldType::Text && fresh.ty.is_temporal()))
        });
        if fields.len() > source.len() || mismatch.is_some() {
            let name = mismatch
                .map(|(saved, _)| saved.name.as_str())
                .or_else(|| fields.get(source.len()).map(|f| f.name.as_str()))
                .unwrap_or_default();
            let advice = if cfg!(not(target_arch = "wasm32")) && self.linked_file().is_some() {
                "Use Reload Data to reconcile its current columns"
            } else {
                "Remove this layer and add its source again to use the current columns"
            };
            return Err(format!(
                "The source's columns no longer match the saved layer at '{name}'; saved fields and settings were kept unchanged. {advice}"
            ));
        }
        fields.extend(source.iter().skip(fields.len()).cloned());
        Ok(fields)
    }

    /// Names the first few appended columns once; a project with no saved schema has no change
    /// to compare, and a repeated view has already adopted the columns.
    pub fn added_source_fields_note(&self, fields: &[rustgis_data::Field]) -> Option<rustgis_data::loss::Note> {
        let saved = self.dataset.fields.len();
        if saved == 0 || fields.len() <= saved {
            return None;
        }
        let count = fields.len() - saved;
        let names = fields.iter().skip(saved).take(5).map(|f| format!("'{}'", f.name.escape_debug())).collect::<Vec<_>>().join(", ");
        let more = if count > 5 { format!(" and {} more", count - 5) } else { String::new() };
        Some(format!("the source has {count} field(s) not listed in the saved layer, read with: {names}{more}").into())
    }

    /// Reconciles source dates with a saved schema before installing any source values.
    /// Old GeoParquet epoch-integer schemas require re-adding the source: changing the type
    /// alone cannot preserve saved queries, class keys and calculation rules. Newly exposed
    /// Parquet columns also require matching positions. Other providers retain name matching.
    /// Text date fields upgrade only when their saved filters and expressions still read.
    fn date_fields_from_source(
        &self,
        fields: &mut [rustgis_data::Field],
        source: &[rustgis_data::Field],
        format: &str,
    ) -> Result<(), String> {
        // Old Parquet readers exposed epoch integers. Their stored queries, class keys and
        // calculation rules cannot be migrated by changing a field type alone.
        if format == "GeoParquet"
            && fields.iter().zip(source).any(|(saved, fresh)| {
                saved.ty == rustgis_data::FieldType::Integer && (fresh.ty.is_temporal() || fresh.ty == rustgis_data::FieldType::Text)
            })
        {
            return Err("This saved GeoParquet layer lists dates or times as epoch integers. Add the data source again to use its native date schema; saved fields and settings were kept unchanged.".into());
        }
        if format == "GeoParquet"
            && source.iter().any(|f| f.ty.is_temporal())
            && (fields.len() > source.len() || fields.iter().zip(source).any(|(saved, fresh)| saved.name != fresh.name))
        {
            return Err(
                "The source's columns don't match this saved layer's fields. Add the data source again to use its current schema.".into()
            );
        }
        let filters: Vec<&str> = self
            .definition_query
            .iter()
            .map(String::as_str)
            .chain(self.display_filters.iter().map(|f| f.where_.as_str()))
            .chain(self.design.rules.iter().map(|r| r.expression.as_str()))
            .chain(
                std::iter::once(&self.labels.default)
                    .chain(&self.labels.classes)
                    .flat_map(|c| c.where_.as_deref().into_iter().chain(c.by.text.as_deref())),
            )
            .collect();
        for k in 0..fields.len() {
            let Some(f) = fields.get(k) else { continue };
            let source_field = if format == "GeoParquet" {
                source.get(k)
            } else {
                // Other formats keep their existing name-based date upgrade behavior.
                source.iter().find(|s| s.name == f.name)
            };
            let Some(ty) = source_field.filter(|s| s.ty.is_temporal()).map(|s| s.ty) else { continue };
            if f.ty != rustgis_data::FieldType::Text {
                continue;
            }
            let before = rustgis_data::Dataset::new("", self.dataset.geometry_type, fields.to_vec());
            // A calculation rule the expression language doesn't read is the earlier calculator's
            // (`issued + 1`), which only the engine parses: one that names the field keeps it text.
            let name = f.name.to_lowercase();
            let calculates = self.design.rules.iter().any(|r| {
                r.kind == design::RuleKind::Calculation
                    && rustgis_data::query::parse_fields(&r.expression, &before).is_err()
                    // Anywhere in the text: the earlier calculator reads names with spaces
                    // (`Date issued + 1`), and matching too much only keeps the field text.
                    && r.expression.to_lowercase().contains(&name)
            });
            let mut after = before.clone();
            if let Some(f) = after.fields.get_mut(k) {
                f.ty = ty;
            }
            let reads =
                |q: &str| rustgis_data::query::parse_fields(q, &before).is_err() || rustgis_data::query::parse_fields(q, &after).is_ok();
            if !calculates && filters.iter().all(|q| reads(q)) {
                fields.clone_from_slice(&after.fields);
            }
        }
        Ok(())
    }

    /// [`Layer::load_all`], with what of the source couldn't be read.
    pub fn load_all_counted(&self) -> Result<(Dataset, Unreadable), String> {
        self.counted(None)
    }

    /// The fields a whole read ([`Layer::load_all_counted`]) names and types now, from the
    /// source's header alone, without reading its rows: a caller that keeps an earlier read
    /// compares them, as the saved fields, and the filters that decide whether a text field is
    /// read as dates, can change them. `None` for a layer not read in place, or a source that
    /// gives no header.
    pub fn whole_read_fields(&self) -> Result<Option<Vec<rustgis_data::Field>>, String> {
        let Some(copy) = self.open_source()? else { return Ok(None) };
        copy.info().map(|info| self.fields_from_source(&info.fields, info.format)).transpose()
    }

    /// [`Layer::load_all_counted`] for a caller that can hold only `budget` bytes of features: a
    /// larger source is refused with `refusal` ([`rustgis_data::source::materialize_up_to`]).
    pub fn load_all_counted_up_to(&self, budget: u64, refusal: &str) -> Result<(Dataset, Unreadable), String> {
        self.counted(Some((budget, refusal)))
    }

    /// The whole read behind [`Layer::load_all_counted`], within `limit` when given.
    fn counted(&self, limit: Option<(u64, &str)>) -> Result<(Dataset, Unreadable), String> {
        self.load_all_with_notices(limit).map(Self::counted_report)
    }

    /// [`Layer::load_all_counted`] of only the fields at `keep` (places in the layer's fields, in
    /// ascending order) and no geometry, for a tool that reads nothing else of the layer: the
    /// fields keep the layer's names and types. `None` when the source can't leave the rest
    /// unread ([`rustgis_data::source::materialize_fields`]), and the caller reads it whole.
    pub fn load_fields_counted(&self, keep: &[usize]) -> Result<Option<(Dataset, Unreadable)>, String> {
        // An open source that can't is read whole without opening a copy only to be turned down.
        if self.source.as_ref().is_none_or(|s| s.is_open() && !s.reads_fields(keep)) {
            return Ok(None);
        }
        let Some(copy) = self.open_source()?.filter(|copy| copy.reads_fields(keep)) else { return Ok(None) };
        let read = || copy.read_fields(keep).unwrap_or_else(|| Err("the layer's source can't read some fields alone".into()));
        self.read_source_kept(&copy, Some(keep), read).map(|r| Some(Self::counted_report(r)))
    }

    /// [`Layer::load_fields_counted`] of every field the source currently has, and no geometry.
    /// Sized from the source header rather than the saved layer so columns appended since the
    /// layer was saved are read along with the rest.
    pub fn load_all_fields_counted(&self) -> Result<Option<(Dataset, Unreadable)>, String> {
        if self.source.as_ref().is_none_or(|s| s.is_open() && !s.reads_fields(&[])) {
            return Ok(None);
        }
        let Some(copy) = self.open_source()?.filter(|copy| copy.reads_fields(&[])) else { return Ok(None) };
        let Some(count) = copy.info().map(|info| info.fields.len()) else { return Ok(None) };
        let keep: Vec<usize> = (0..count).collect();
        if !copy.reads_fields(&keep) {
            return Ok(None);
        }
        let read = || copy.read_fields(&keep).unwrap_or_else(|| Err("the layer's source can't read some fields alone".into()));
        self.read_source_kept(&copy, None, read).map(|r| Some(Self::counted_report(r)))
    }

    /// Reads a complete subset when the source can provide it and the caller can bound the
    /// request in the source's coordinates. Returns `None` when a whole read is needed.
    pub fn load_extent_counted(
        &self,
        request: impl FnOnce(rustgis_data::raster::Crs, Extent) -> Result<Option<rustgis_data::source::Request>, String>,
    ) -> Result<Option<(Dataset, Unreadable)>, String> {
        let Some(copy) = self.open_source()? else { return Ok(None) };
        let Some((src, bounds)) = copy.extent_source() else { return Ok(None) };
        let Some(req) = request(src.coord_crs(), bounds)? else { return Ok(None) };
        self.read_source_reported(&copy, || {
            rustgis_data::source::materialize_extent(src, &req).map_err(|e| e.with_context(&src.info().name))
        })
        .map(|(ds, report)| Some(Self::counted_report((ds, report))))
    }

    /// [`Layer::load_extent_counted`]'s area, its source opened and the area asked for but not
    /// read: for a caller that reads it a piece at a time ([`Layer::visit_extent_pieces`]), with
    /// the dataset of no features the read would give, named and typed as the layer is. `None`
    /// where `load_extent_counted` would be, for a remote source (which keeps its existing whole
    /// area read path), and for a source that declares no geometry type, whose read takes its
    /// first feature's, which a piece can't know.
    pub fn extent_pieces(
        &self,
        request: impl FnOnce(rustgis_data::raster::Crs, Extent) -> Result<Option<rustgis_data::source::Request>, String>,
    ) -> Result<Option<(ExtentPieces, Dataset)>, String> {
        let Some(copy) = self.open_source()? else { return Ok(None) };
        let Some((src, bounds)) = copy.extent_source() else { return Ok(None) };
        if src.info().geometry_type == GeometryType::None || src.remote().is_some() {
            return Ok(None);
        }
        let src = src.clone();
        let Some(req) = request(src.coord_crs(), bounds)? else { return Ok(None) };
        let empty = rustgis_data::source::extent_dataset(src.as_ref(), Vec::new()).map_err(|e| e.with_context(&src.info().name))?;
        let (schema, _) = self.read_source_kept(&copy, None, || Ok((empty, rustgis_data::ReadReport::default())))?;
        Ok(Some((ExtentPieces { copy, src, req }, schema)))
    }

    /// Reads `pieces` ([`Layer::extent_pieces`]) a piece at a time, each given to `visit` as
    /// [`Layer::load_extent_counted`] would have held its rows ([`rustgis_data::source::visit_extent`]),
    /// none kept, pieces of about `bytes`. Returns what the read couldn't read, as
    /// `load_extent_counted` says it. An error of `visit`'s is returned as it is.
    pub fn visit_extent_pieces(
        &self,
        pieces: &ExtentPieces,
        bytes: usize,
        visit: &mut dyn FnMut(Dataset) -> Result<(), String>,
    ) -> Result<Unreadable, String> {
        let ExtentPieces { copy, src, req } = pieces;
        let mut failed = None;
        let read = rustgis_data::source::visit_extent(src, req, bytes, &mut |piece| {
            let (piece, _) = self
                .read_source_kept(copy, None, || Ok((piece, rustgis_data::ReadReport::default())))
                .map_err(rustgis_data::DataError::Format)?;
            visit(piece).map_err(|e| {
                // Kept as it is, not taken for the reader's.
                failed = Some(e);
                rustgis_data::DataError::Cancelled
            })
        });
        let report = match (read, failed) {
            (Err(_), Some(e)) => return Err(e),
            (read, _) => read.map_err(|e| e.with_context(&src.info().name))?,
        };
        let empty = rustgis_data::source::extent_dataset(src.as_ref(), Vec::new()).map_err(|e| e.with_context(&src.info().name))?;
        let read = self.read_source_kept(copy, None, || Ok((empty, report)))?;
        Ok(Self::counted_report(read).1)
    }

    /// Opens a streamed layer to read its whole source a piece at a time
    /// ([`Layer::visit_whole_pieces`]), returning the handle and an empty schema dataset named
    /// and typed as the layer is. Returns `None` when the layer is not streamed, is remote,
    /// declares no geometry type, or cannot stream chunks.
    pub fn whole_pieces(&self) -> Result<Option<(WholePieces, Dataset)>, String> {
        let Some(copy) = self.open_source()? else { return Ok(None) };
        let Some(src) = copy.source_handle() else { return Ok(None) };
        if src.info().geometry_type == GeometryType::None || src.remote().is_some() || (!src.visits_chunks() && !src.visits_extent_chunks())
        {
            return Ok(None);
        }
        let empty = rustgis_data::source::extent_dataset(src.as_ref(), Vec::new()).map_err(|e| e.with_context(&src.info().name))?;
        let (schema, _) = self.read_source_kept(&copy, None, || Ok((empty, rustgis_data::ReadReport::default())))?;
        Ok(Some((WholePieces { copy, src }, schema)))
    }

    /// Reads `pieces` ([`Layer::whole_pieces`]) a piece at a time, each given to `visit` as
    /// [`Layer::load_all_counted`] would have held its rows ([`rustgis_data::source::visit_whole`]),
    /// none kept, pieces of about `bytes`. Returns what the read couldn't read, as
    /// `load_all_counted` says it. An error of `visit`'s is returned as it is.
    pub fn visit_whole_pieces(
        &self,
        pieces: &WholePieces,
        bytes: usize,
        visit: &mut dyn FnMut(Dataset) -> Result<(), String>,
    ) -> Result<Unreadable, String> {
        let WholePieces { copy, src } = pieces;
        let mut failed = None;
        let read = rustgis_data::source::visit_whole(src, bytes, &mut |piece| {
            let (piece, _) = self
                .read_source_kept(copy, None, || Ok((piece, rustgis_data::ReadReport::default())))
                .map_err(rustgis_data::DataError::Format)?;
            visit(piece).map_err(|e| {
                failed = Some(e);
                rustgis_data::DataError::Cancelled
            })
        });
        let report = match (read, failed) {
            (Err(_), Some(e)) => return Err(e),
            (read, _) => read.map_err(|e| e.with_context(&src.info().name))?,
        };
        let empty = rustgis_data::source::extent_dataset(src.as_ref(), Vec::new()).map_err(|e| e.with_context(&src.info().name))?;
        let read = self.read_source_kept(copy, None, || Ok((empty, report)))?;
        Ok(Self::counted_report(read).1)
    }

    fn counted_report((ds, report): (Dataset, rustgis_data::ReadReport)) -> (Dataset, Unreadable) {
        // materialize also puts the typed date diagnostics in messages. Existing consumers
        // give them their own export wording, so preserve only the other messages here.
        let date_notes: Vec<_> = report.unread_dates.iter().chain(&report.rounded_dates).map(|n| format!(": {}", n.as_str())).collect();
        // The features left out for their geometry are counted in `rows`, so they aren't said again.
        let left_out = format!(": {}", rustgis_data::io::unreadable_geometry(report.skipped).as_str());
        let mut seen = std::collections::HashSet::new();
        let messages: rustgis_data::loss::Notes = report
            .messages
            .into_iter()
            .filter(|m| !date_notes.iter().any(|date| m.ends_with(date)) && !m.ends_with(&left_out))
            .filter(|m| seen.insert(m.clone()))
            .collect();
        // A Z/M note found by this read too, not only one the source said when it opened.
        let zm_noted = messages.iter().any(|m| m.loss == Some(rustgis_data::loss::LossCode::DroppedZm));
        (ds, Unreadable { rows: report.skipped, dates: report.unread_dates, rounded: report.rounded_dates, messages, zm_noted })
    }

    /// A whole read with its complete reader report, including messages beyond rows and dates.
    /// Callers decide which opening notices were already shown and which the new read discovered.
    pub fn load_all_reported(&self) -> Result<(Dataset, rustgis_data::ReadReport), String> {
        self.load_all_with_notices(None)
    }

    /// Reads the source whole, within `limit` (bytes of features, and the error past them) when
    /// given, and names and types what is read as the layer does.
    fn load_all_with_notices(&self, limit: Option<(u64, &str)>) -> Result<(Dataset, rustgis_data::ReadReport), String> {
        let Some(copy) = self.open_source()? else { return Ok((self.dataset.clone(), rustgis_data::ReadReport::default())) };
        self.read_source_reported(&copy, || copy.read_all_within(limit))
    }

    fn read_source_reported(
        &self,
        copy: &source::SourceLayer,
        read: impl FnOnce() -> Result<(Dataset, rustgis_data::ReadReport), String>,
    ) -> Result<(Dataset, rustgis_data::ReadReport), String> {
        self.read_source_kept(copy, None, read)
    }

    /// [`Layer::read_source_reported`] of a read that holds only the fields at `keep`, when given.
    fn read_source_kept(
        &self,
        copy: &source::SourceLayer,
        keep: Option<&[usize]>,
        read: impl FnOnce() -> Result<(Dataset, rustgis_data::ReadReport), String>,
    ) -> Result<(Dataset, rustgis_data::ReadReport), String> {
        // Refuse an incompatible header before reading an arbitrarily large source's rows.
        let fields = copy.info().map(|info| self.fields_from_source(&info.fields, info.format)).transpose()?;
        let (mut ds, mut report) = read()?;
        if let Some(info) = copy.info() {
            ds.zm_dropped |= info.zm_dropped;
            for note in &info.notes {
                let message = note.clone().prefixed(&info.name);
                if !report.messages.contains(&message) {
                    report.messages.push(message);
                }
            }
        }
        ds.name = self.dataset.name.clone();
        ds.zm_dropped |= self.dataset.zm_dropped;
        if ds.features.is_empty() && ds.geometry_type == rustgis_data::GeometryType::None {
            ds.geometry_type = if self.dataset.geometry_type != rustgis_data::GeometryType::None {
                self.dataset.geometry_type
            } else {
                copy.info().map_or(rustgis_data::GeometryType::None, |info| info.geometry_type)
            };
        }
        if let Some(fields) = fields {
            report.messages.extend(self.added_source_fields_note(&fields).map(|n| n.prefixed(&self.name)));
            ds.fields = match keep {
                Some(keep) => keep.iter().filter_map(|&k| fields.get(k).cloned()).collect(),
                None => fields,
            };
        }
        ds.source = self.dataset.source.clone();
        ds.crs_block = CrsBlock::read_again(self.dataset.crs_block.as_ref(), ds.crs_block.take());
        Ok((ds, report))
    }

    /// A streamed layer's source, to export whole a chunk at a time, with a dataset of no
    /// features naming them as [`Layer::load_all`] would. `None` for a layer not
    /// read in place, or whose source can't be read so (one by its web address).
    pub fn chunk_export(&self) -> Result<Option<(std::sync::Arc<dyn rustgis_data::source::FeatureSource>, Dataset)>, String> {
        self.chunk_copy(source::SourceLayer::visit_source)
    }

    /// A streamed layer's complete reader for a geographic extent, and a dataset describing
    /// its rows. A reader that can visit an extent may still only sample its interactive views.
    pub fn chunk_in_extent(&self) -> Result<Option<(std::sync::Arc<dyn rustgis_data::source::FeatureSource>, Dataset)>, String> {
        self.chunk_copy(source::SourceLayer::visit_extent_source)
    }

    /// Opens the source and prepares an empty dataset with the layer's fields. The caller
    /// selects the traversal contract it needs and decides which rows to retain.
    fn chunk_copy(
        &self,
        visit: impl FnOnce(&source::SourceLayer) -> Option<std::sync::Arc<dyn rustgis_data::source::FeatureSource>>,
    ) -> Result<Option<(std::sync::Arc<dyn rustgis_data::source::FeatureSource>, Dataset)>, String> {
        let Some(copy) = self.open_source()? else { return Ok(None) };
        let Some(src) = visit(&copy) else { return Ok(None) };
        let info = src.info();
        // (A reload that read no rows leaves the reader without a type: the layer's declared one
        // stands, as in `load_all_counted`.)
        let geometry_type =
            if info.geometry_type == rustgis_data::GeometryType::None && self.dataset.geometry_type != rustgis_data::GeometryType::None {
                self.dataset.geometry_type
            } else {
                info.geometry_type
            };
        let mut ds = Dataset::new(self.dataset.name.clone(), geometry_type, info.fields.clone());
        ds.crs = info.coordinate_system();
        // Rows copied into it come in the source's own system.
        ds.held_in = src.coord_crs();
        // Its polygons lie on the left of their rings where the source or the layer says so (#1354).
        ds.polygon_on_left = src.polygon_on_left() || self.dataset.polygon_on_left;
        // What reading the source drops, the export lacks (see `Dataset::zm_dropped`).
        ds.zm_dropped = info.zm_dropped || self.dataset.zm_dropped;
        ds.fields = self.fields_from_source(&info.fields, info.format)?;
        // (A source declaring no geometry type takes its first geometry's when exported, as a
        // whole read does.)
        ds.source = self.dataset.source.clone();
        ds.crs_block = CrsBlock::read_again(self.dataset.crs_block.as_ref(), info.crs_block.clone());
        Ok(Some((src, ds)))
    }

    /// A copy of a streamed layer's source, opened (waiting for one still opening, as an export
    /// does); `None` for a layer not read in place.
    fn open_source(&self) -> Result<Option<source::SourceLayer>, String> {
        let Some(src) = &self.source else { return Ok(None) };
        let mut copy = src.clone();
        if !copy.is_open() {
            copy.open_for_fields(&self.dataset.fields)?;
            // A source by its web address may still be opening in the background (the view or the
            // project started it): wait for it, as an export does, rather than read nothing.
            copy.wait_open(std::time::Duration::from_secs(30))?;
            if !copy.is_open() {
                return Err("the layer's source is still opening: try again once it has opened".into());
            }
        }
        Ok(Some(copy))
    }

    /// The symbol a row draws with.
    pub fn symbol(&self, row: usize) -> Symbol {
        if self.graphics { graphics::symbol(&self.dataset, row) } else { self.renderer.symbol_for(&self.dataset, row) }
    }

    /// How far a point row's marker is turned, in degrees clockwise ([`Layer::marker_rotation`]): 0
    /// without, or where the row's value isn't a number.
    pub fn marker_turn(&self, row: usize) -> f32 {
        let Some(r) = self.marker_rotation.as_ref().filter(|_| !self.graphics) else { return 0.0 };
        r.turn(&self.dataset, row)
    }

    /// Its per-row style for one drawing at the map scale 1:`map_scale` (none: no map, as in an
    /// export of the features): [`Layer::symbol`] and the rest with [`Layer::symbol_by`]'s
    /// expressions applied, compiled once here.
    pub fn styler(&self, map_scale: Option<f64>) -> symbol_by::Styler<'_> {
        self.styler_with(rustgis_data::query::Env::default().at_scale(map_scale))
    }

    /// Whether its features are drawn merged ([`Layer::merged`]): set, on a polygon or line layer
    /// whose features of one class all look alike (no per-feature expressions or size mapping, no
    /// Proportional Symbols), and not a graphics layer.
    pub fn merges(&self) -> bool {
        self.merged
            && self.styled_by_class()
            && matches!(self.geometry_type(), rustgis_data::GeometryType::Polygon | rustgis_data::GeometryType::Polyline)
    }

    /// Whether its features of one class all look alike, as a merge or an inverted fill draws a
    /// class as one shape: no per-feature expressions or size mapping, no Proportional Symbols, not
    /// extruded, and not a graphics layer.
    fn styled_by_class(&self) -> bool {
        !self.graphics
            && self.symbol_by.is_empty()
            && self.size_by.is_none()
            && self.extrusion.is_none()
            && !matches!(self.renderer, Renderer::Proportional { .. })
    }

    /// Whether it is filled outside its polygons ([`Layer::inverted`]): set, on a polygon layer
    /// whose features of one class all look alike, as [`Layer::merges`] asks.
    pub fn inverts(&self) -> bool {
        self.inverted && self.styled_by_class() && self.geometry_type() == rustgis_data::GeometryType::Polygon
    }

    /// Why a polygon layer set to be filled outside its polygons ([`Layer::inverted`]) draws them
    /// as they are on a map, on the globe when `globe`: styled feature by feature, extruded, read
    /// in place from its file (`read_in_place`: a streamed batch is drawn from a copy without its
    /// source), or the globe. `None` when it is filled outside them, isn't set to be, or isn't
    /// such a layer. What `layer.invertPolygons` answers and the Symbology pane shows.
    pub fn inverted_apart_on(&self, globe: bool, read_in_place: bool) -> Option<&'static str> {
        if !self.inverted || self.graphics || self.geometry_type() != rustgis_data::GeometryType::Polygon {
            None
        } else if !self.inverts() {
            Some(if matches!(self.renderer, Renderer::Proportional { .. }) {
                "Proportional Symbols size each feature"
            } else if self.extrusion.is_some() {
                "an extruded layer stands each feature up on its own"
            } else {
                "symbols by expression or sizes by field style each feature"
            })
        } else if self.source.is_some() || read_in_place {
            Some("it is read in place from its file, a batch and a view at a time: load all its features to fill outside them")
        } else if globe {
            Some("the globe draws each feature on its own: the flat map fills outside them")
        } else {
            None
        }
    }

    /// Why a polygon or line layer set to merge its features draws them apart on a map, on the
    /// globe when `globe`: [`Layer::merged_apart`], or read in place from its file, or the globe.
    /// What `layer.mergeFeatures` answers and the Symbology pane shows.
    pub fn merged_apart_on(&self, globe: bool) -> Option<&'static str> {
        self.merged_apart().or_else(|| {
            let set = self.merged && self.merges();
            if set && self.source.is_some() {
                Some("it is read in place from its file, a batch and a view at a time: load all its features to merge them")
            } else if set && globe {
                Some("the globe draws each feature on its own: the flat map merges them")
            } else {
                None
            }
        })
    }

    /// Why a polygon or line layer set to merge its features ([`Layer::merged`]) draws them apart
    /// ([`Layer::merges`] false): the setting is kept, not drawn. `None` when it merges them, isn't
    /// set to, or isn't such a layer.
    pub fn merged_apart(&self) -> Option<&'static str> {
        let kind = matches!(self.geometry_type(), rustgis_data::GeometryType::Polygon | rustgis_data::GeometryType::Polyline);
        if !self.merged || self.graphics || !kind || self.merges() {
            None
        } else if matches!(self.renderer, Renderer::Proportional { .. }) {
            Some("Proportional Symbols size each feature")
        } else if self.extrusion.is_some() {
            Some("an extruded layer stands each feature up on its own")
        } else {
            Some("symbols by expression or sizes by field style each feature")
        }
    }

    /// Whether its lines draw arrows, markers, an offset or a gradient of two colours along them,
    /// which follow each line's direction: merged, its lines are joined only head to tail ([`merge::lines`]).
    pub fn draws_along_lines(&self) -> bool {
        // An offset stroke too: turned round, a line's offset would move to its other side.
        let along = |strokes: &[LineStroke]| {
            strokes.iter().any(|s| s.arrow.is_some() || s.markers.is_some() || s.offset != 0.0 || s.fade().is_some_and(|g| g.from != g.to))
        };
        along(&self.line_strokes) || self.renderer.any_class_strokes(along)
    }

    /// Whether memory holds the projected copy of its features at full detail a merge is made
    /// from ([`Layer::merged_shapes`]): kept already, or planned room for it (as many vertices as
    /// [`merge::MIN_VERTICES`] where memory isn't known, as a merge has). A layer without room
    /// draws its features apart, saying so, rather than holding the copy; one that fades along its
    /// lines ([`Layer::fades_along_lines`]) draws from its thinned copy, saying so too. Its vertices
    /// are counted once a geometry revision.
    pub fn merge_fits_projected(&self) -> bool {
        // A projected copy of these rows (not one of rows read before, a window's, say).
        if self.projected_vertices > 0 && self.projected_rev == self.geometry_rev {
            return true;
        }
        let mut kept = self.merged_shapes.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let vertices = kept.vertices_at(self.geometry_rev, self.dataset.features.geometry_key(), || {
            self.dataset
                .features
                .rows()
                .filter(|f| matches!(f.kind(), Some(rustgis_data::GeometryType::Polygon | rustgis_data::GeometryType::Polyline)))
                .map(rustgis_data::RowRef::coord_count)
                .fold(0usize, usize::saturating_add)
        });
        vertices <= merge::room(merge::BYTES_PER_THIN_VERTEX)
    }

    /// Its features of `rows` merged class by class ([`merge::merge`]; `styler` gives each row's
    /// class, `geometry` its projected shape at full detail), kept for the next drawing of the same
    /// rows from the same shapes (`shapes`: their allocation and count) on the same map (`view`),
    /// with the same values, renderer and, for a class expression, drawing scale and page (`env`):
    /// a drawing that keeps the merge classes no row. Drawn thinned (`level`), the merge is thinned
    /// once for that level ([`merge::Kept::thinned`]), not merged again. `None` when it is larger
    /// than memory allows merging (refused, kept refused while the same).
    ///
    /// The merge is made holding the layer's kept merge, shared with its copies: a copy drawn on
    /// another thread at the same time waits for it rather than merging the same rows twice, and
    /// letting the merge go ([`Layer::release_merged`]) waits for one being made.
    #[expect(clippy::too_many_arguments, reason = "the merge's key is made of these; a struct would only rename them")]
    pub fn merged_shapes<'g>(
        &self,
        rows: &[usize],
        geometry: Shapes<'g>,
        shapes: (usize, usize),
        view: String,
        level: Option<i32>,
        env: &rustgis_data::query::Env,
        styler: &symbol_by::Styler<'_>,
    ) -> Option<std::sync::Arc<Vec<merge::Shape>>> {
        let class_env = self
            .renderer
            .expression()
            .is_some()
            .then(|| (env.map_scale.map(f64::to_bits), env.page.as_ref().map(|p| (p.feature_id, p.number, p.name.clone()))));
        let key = merge::Key {
            shapes: shapes.0,
            count: shapes.1,
            view,
            rows: merge::digest(rows),
            revs: (self.geometry_rev, self.projected_rev),
            geometry: self.dataset.features.geometry_key(),
            values: self.dataset.features.allocation_key(),
            class_env,
            directed: self.draws_along_lines(),
        };
        let directed = key.directed;
        let mut kept = self.merged_shapes.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let classes = || merge::class_digest(rows, |r| styler.class_key(r));
        let full = kept.get_or_make(key, &self.renderer, classes, || merge::merge(rows, geometry, |r| styler.class_key(r), directed))?;
        match level {
            Some(level) => kept.thinned(level),
            // The thinned copies stay: a tilted view's bands draw some levels thinned and some not.
            None => Some(full),
        }
    }

    /// The expressions the layer is drawn by, but for its definition query: its symbols', classes'
    /// and heat map's, its display filters, and its labels' when they are on and `labels` are drawn. Those of filters and
    /// label classes that don't apply at `scale` (and `distance`, the viewing distance in metres,
    /// for a class's `closest`/`farthest`) are left out, when one is given.
    pub fn drawing_expressions(&self, scale: Option<f64>, distance: Option<f64>, labels: bool) -> Vec<&str> {
        let mut texts = vec![self.renderer.expression()];
        texts.push(self.aggregation.as_ref().and_then(|a| a.heat.as_ref()).and_then(|h| h.weight.as_deref()));
        texts.extend(self.display_filters.iter().filter(|f| scale.is_none_or(|s| f.applies(s))).map(|f| Some(f.where_.as_str())));
        texts.extend(self.symbol_by.texts().map(Some));
        let drawn = |class: &LabelClass| {
            let at = |s: f64| class.min_scale.is_none_or(|m| s <= m) && class.max_scale.is_none_or(|m| s >= m);
            let away = |d: f64| class.closest.is_none_or(|c| d >= c) && class.farthest.is_none_or(|f| d <= f);
            labels && self.labels.enabled && class.visible && scale.is_none_or(at) && distance.is_none_or(away)
        };
        for class in self.labels.in_order().filter(|class| drawn(class)) {
            texts.extend(class.expressions().map(Some));
        }
        texts.into_iter().flatten().collect()
    }

    /// Says, once for the source's opening, that the window's rows can't be numbered for the
    /// expressions the layer is drawn by, whose `@row_number` is then null. Not for a source the
    /// map draws a chunk at a time from its first row ([`source::SourceLayer::chunk_source`]),
    /// which numbers them. A label class that draws nothing at `scale` and `distance` (the
    /// viewing distance in metres its `closest`/`farthest` are read against) says nothing, as a
    /// hidden or paused one doesn't (#5507).
    fn say_unnumbered(&mut self, scale: Option<f64>, distance: Option<f64>, labels: bool) {
        let count = self.dataset.features.len();
        if self.dataset.features.row_numbers() == rustgis_data::RowNumbers::Unknown
            && count > 0
            && self.drawing_expressions(scale, distance, labels).into_iter().any(rustgis_data::query::reads_row_number)
            && let Some(source) = self.source.as_mut().filter(|source| source.chunk_source().is_none())
        {
            source.saw_read_notes(&[rustgis_data::loss::Note::loss(
                rustgis_data::loss::LossCode::DroppedCalculationResult,
                unnumbered(count),
            )]);
        }
    }

    /// Per-row styling with the drawing scale and series page available to expressions.
    pub fn styler_with(&self, env: rustgis_data::query::Env) -> symbol_by::Styler<'_> {
        symbol_by::Styler::new(self, env)
    }

    /// The stacked strokes a line feature row is drawn with: its class's own
    /// ([`Renderer::strokes_for`]), else the layer's `line_strokes`; none (the single stroke) for
    /// a graphics layer.
    pub fn strokes(&self, row: usize) -> &[LineStroke] {
        if self.graphics {
            return &[];
        }
        // Most layers have no class with strokes of its own: no need to class the feature.
        if !self.renderer.has_class_strokes() {
            return &self.line_strokes;
        }
        self.renderer.strokes_for(&self.dataset, row).unwrap_or(&self.line_strokes)
    }

    /// A row's symbol and stacked strokes ([`Layer::symbol`], [`Layer::strokes`]), the feature
    /// classed once for both.
    pub fn style(&self, row: usize) -> (Symbol, &[LineStroke]) {
        if self.graphics || !self.renderer.has_class_strokes() {
            return (self.symbol(row), self.strokes(row));
        }
        let (symbol, strokes) = self.renderer.style_for(&self.dataset, row);
        (symbol, strokes.unwrap_or(&self.line_strokes))
    }

    /// How much its symbol and label sizes are multiplied by at the map scale 1:`scale`: its
    /// reference scale over that ([`Layer::reference_scale`]), kept within [`SIZE_FACTORS`]; 1
    /// without one.
    pub fn size_factor(&self, scale: f64) -> f32 {
        match self.reference_scale {
            Some(r) if scale.is_finite() && scale > 0.0 => (r / scale).clamp(SIZE_FACTORS.0, SIZE_FACTORS.1) as f32,
            _ => 1.0,
        }
    }

    /// Whether some feature may be drawn with stacked strokes ([`Layer::strokes`]).
    pub fn has_strokes(&self) -> bool {
        !self.graphics && (!self.line_strokes.is_empty() || self.renderer.has_class_strokes())
    }

    /// A polygon row's stacked fills: its class's own, else the layer's `fill_layers` (none: its
    /// symbol's single fill).
    pub fn fills(&self, row: usize) -> &[fills::FillLayer] {
        if self.graphics {
            return &[];
        }
        // A class without fills of its own takes the layer's: a layer with no class fills isn't
        // classed for them.
        if !self.renderer.has_class_fills() {
            return &self.fill_layers;
        }
        self.renderer.fills_for(&self.dataset, row).unwrap_or(&self.fill_layers)
    }

    /// A polygon row's symbol, stacked strokes and stacked fills ([`Layer::style`],
    /// [`Layer::fills`]), the feature classed once for all three.
    pub fn style_and_fills(&self, row: usize) -> (Symbol, &[LineStroke], &[fills::FillLayer]) {
        if self.graphics || !self.renderer.has_class_fills() {
            let (symbol, strokes) = self.style(row);
            return (symbol, strokes, self.fills(row));
        }
        let (symbol, strokes, fills) = self.renderer.style_fills_for(&self.dataset, row);
        (symbol, strokes.unwrap_or(&self.line_strokes), fills.unwrap_or(&self.fill_layers))
    }

    /// [`Layer::style_and_fills`] with its renderer's class expression compiled (`c`, from
    /// [`Renderer::classer`]), as a drawing of many features takes it.
    pub fn style_and_fills_with(&self, row: usize, c: &Classer) -> (Symbol, &[LineStroke], &[fills::FillLayer]) {
        if self.graphics || self.renderer.expression().is_none() {
            return self.style_and_fills(row);
        }
        let (symbol, strokes, fills) = self.renderer.style_fills_with(&self.dataset, row, c);
        (symbol, strokes.unwrap_or(&self.line_strokes), fills.unwrap_or(&self.fill_layers))
    }

    /// Whether its polygons draw in levels: symbol levels on, with stacked fills (each at its level)
    /// or an outline level; a polygon of one fill and its outline is otherwise drawn whole at level 0.
    pub fn draws_fill_levels(&self) -> bool {
        self.stroke_levels && (self.has_fills() || self.fill_outline_level.is_some())
    }

    /// A polygon's stacked `fills` ([`Layer::style_and_fills`]) in the order they lie over one
    /// another on the map, bottom first: by level while it draws in levels, as stacked otherwise.
    pub fn fills_as_drawn<'a>(&self, fills: &'a [fills::FillLayer]) -> std::borrow::Cow<'a, [fills::FillLayer]> {
        if !self.draws_fill_levels() {
            return fills.into();
        }
        fills::in_levels(fills).into_iter().map(|(_, f)| f).collect()
    }

    /// Whether it keeps a level for its fills of its own: a fill's ([`fills::FillLayer::level`],
    /// the layer's or a class's, or one No Fill hid) or its outlines' ([`Layer::fill_outline_level`]).
    pub fn keeps_fill_levels(&self) -> bool {
        let set = |fl: &[fills::FillLayer]| fl.iter().any(|f| f.level.is_some());
        self.fill_outline_level.is_some()
            || set(&self.fill_layers)
            || self.renderer.any_class_fills(set)
            // What No Fill hid is saved too.
            || self.hidden_fills.as_ref().is_some_and(|h| set(&h.fills) || h.class_fills.iter().any(|(_, fl)| set(fl)))
    }

    /// Whether some feature may be drawn with stacked fills ([`Layer::fills`]).
    pub fn has_fills(&self) -> bool {
        !self.graphics && (!self.fill_layers.is_empty() || self.renderer.has_class_fills())
    }

    /// Whether a stroke of the layer's, or of one of its classes', draws an arrow
    /// ([`symbology::LineStroke::arrow`]).
    pub fn draws_arrows(&self) -> bool {
        symbology::strokes_have_arrows(&self.line_strokes) || self.renderer.any_class_strokes(symbology::strokes_have_arrows)
    }

    /// Whether a stroke's colour changes along its line: one it doesn't, or that markers or an arrow
    /// draw instead, is drawn as any other.
    pub fn fades_along_lines(&self) -> bool {
        // Two ends of one colour may be given others by an expression.
        if self.symbol_by.sets_gradient() {
            return self.draws_stroke_gradients();
        }
        let fades = |strokes: &[LineStroke]| strokes.iter().any(|s| s.fade().is_some_and(|g| g.from != g.to));
        fades(&self.line_strokes) || self.renderer.any_class_strokes(fades)
    }

    /// Whether a stroke of the layer's, or of one of its classes', is drawn with a gradient
    /// ([`symbology::LineStroke::fade`]), its two colours alike or not.
    pub fn draws_stroke_gradients(&self) -> bool {
        let fades = |strokes: &[LineStroke]| strokes.iter().any(|s| s.fade().is_some());
        fades(&self.line_strokes) || self.renderer.any_class_strokes(fades)
    }

    /// Whether a stroke of the layer's, or of one of its classes', keeps a gradient along its line
    /// ([`symbology::LineStroke::gradient`]).
    pub fn has_stroke_gradients(&self) -> bool {
        symbology::strokes_have_gradients(&self.line_strokes) || self.renderer.any_class_strokes(symbology::strokes_have_gradients)
    }

    /// Whether any marker the layer keeps is an image ([`Marker::Picture`]): its renderer's, its
    /// stacked strokes' or its dot fills'.
    pub fn has_picture_markers(&self) -> bool {
        self.any_picture(|_| true)
    }

    /// Whether any image the layer keeps as a marker (as [`Layer::has_picture_markers`] finds
    /// them) is one `f` holds true for.
    pub fn any_picture(&self, f: impl Fn(symbology::Picture) -> bool + Copy) -> bool {
        self.renderer.any_picture(f)
            || symbology::strokes_have_pictures(&self.line_strokes, f)
            || fills::fills_have_pictures(&self.fill_layers, f)
            // What No Fill hid is saved too.
            || self.hidden_fills.as_ref().is_some_and(|h| {
                fills::fills_have_pictures(&h.fills, f) || h.class_fills.iter().any(|(_, fl)| fills::fills_have_pictures(fl, f))
            })
    }

    pub fn is_raster(&self) -> bool {
        self.raster.is_some()
    }

    /// The polygon layers, by name, whose shapes say where it is drawn, or where its tone (#5200)
    /// applies.
    pub fn mask_names(&self) -> impl Iterator<Item = &str> {
        let tone = self.tone.as_ref().filter(|_| self.is_raster());
        self.mask.as_deref().into_iter().chain(tone.and_then(effects::Tone::mask_layer))
    }

    pub fn geometry_type(&self) -> GeometryType {
        self.dataset.geometry_type
    }

    /// The declared family or one present in the loaded features. A mixed layer's dominant
    /// family does not describe every feature; streamed layers also expose their current window.
    /// Derived from row allocation identity, so repeated UI checks do not rescan the layer.
    pub fn has_geometry(&self, kind: GeometryType) -> bool {
        kind != GeometryType::None && (self.geometry_type() == kind || self.geometry_kinds.contains(&self.dataset.features, kind))
    }

    /// Whether the layer is drawn as bins or a heat map in place of its points: only a point
    /// layer is, whatever else carries the setting. Clusters ([`Self::clusters`]) aren't: they
    /// draw a point with no other near it.
    pub fn bins_points(&self) -> bool {
        self.aggregation.as_ref().is_some_and(effects::Aggregation::hides_points) && self.geometry_type() == GeometryType::Point
    }

    /// The layer's heat map, if its points are drawn as one: only a point layer's.
    pub fn heat_map(&self) -> Option<&effects::HeatMap> {
        let heat = self.aggregation.as_ref().and_then(|a| a.heat.as_ref());
        heat.filter(|_| self.geometry_type() == GeometryType::Point)
    }

    /// The layer's clusters, if its points are drawn as clusters (#882 piece 8c): only a point
    /// layer's, and not under a heat map.
    pub fn clusters(&self) -> Option<&effects::Cluster> {
        let a = self.aggregation.as_ref().filter(|a| a.heat.is_none())?;
        a.cluster.as_ref().filter(|_| self.geometry_type() == GeometryType::Point)
    }

    /// The layer's displacement, if its points near one another are drawn apart around their
    /// middle (#882 piece 8c): only a point layer's, and not under a heat map or clusters.
    pub fn displacement(&self) -> Option<&effects::Displacement> {
        let a = self.aggregation.as_ref().filter(|a| a.heat.is_none() && a.cluster.is_none())?;
        a.displacement.as_ref().filter(|_| self.geometry_type() == GeometryType::Point)
    }

    /// Whether the layer's points, lines or polygons can be obstacles for labels (#3526, #3613,
    /// #3675): it has some and draws them (not a graphics layer, nor a point layer drawn as
    /// bins or a heat map, [`Self::bins_points`]), so an obstacle weight above 0 means something.
    /// The one rule for `labels.placement`'s `obstacleWeight` and the Labeling pane's row.
    pub fn takes_obstacle_weight(&self) -> bool {
        !self.graphics
            && !self.bins_points()
            && [GeometryType::Point, GeometryType::Polyline, GeometryType::Polygon].into_iter().any(|k| self.has_geometry(k))
    }

    /// Copies of every geometry in a map projection's coordinates (`key` names the projection),
    /// rebuilt lazily when the geometry or the projection changes. Points a projection can't show
    /// become NaN, which the renderer skips; features across a world projection's edge are cut
    /// there ([`projection::Flat::project`]). There is one entry per feature, row for row, but its
    /// parts and vertices needn't match the source's (a cut feature has more parts, and a point
    /// the projection can't use breaks a line): hit-testing and snapping use the shape, never a
    /// vertex index, which only the source geometry has.
    pub fn projected_in(&mut self, flat: &projection::Flat, key: &str) -> Shapes<'_> {
        if !self.is_cached(key) {
            // Display copies made for another map are of no use on this one.
            if self.display_rows(flat).is_none() {
                self.display_levels.clear();
            }
            self.fill_projected(key, flat);
        }
        self.drawn.flat = true;
        self.projected_cache()
    }

    /// Its geometry in longitude/latitude, for the globe, which draws there: kept in a cache of
    /// its own beside the projected one ([`Layer::projected_cache`]), so it is converted once, not
    /// every frame, and a flat projection made meanwhile (hit-testing, snapping) doesn't evict it.
    /// Empty while its coordinates are longitude/latitude, as every layer's are unless held in
    /// another system: the geometry is then drawn as it is.
    pub fn lonlat_in(&mut self) -> &[Option<Geometry>] {
        let crs = self.dataset.coord_crs();
        if crs == Crs::LonLat {
            return &[];
        }
        if !self.lonlat.fits(self) {
            let geoms = self.convert_counting_unplaced(|g| g);
            let bytes = lod::cache_bytes(&geoms);
            self.lonlat = LonLatCopy {
                geoms: std::sync::Arc::new(geoms),
                bytes,
                rev: self.geometry_rev,
                crs: Some(crs),
                shapes: self.dataset.features.geometry_key(),
            };
        }
        self.drawn.lonlat = true;
        &self.lonlat.geoms
    }

    /// Its copy in longitude/latitude as [`Layer::lonlat_in`] last made it: empty when none is.
    pub fn lonlat_cache(&self) -> &[Option<Geometry>] {
        if self.lonlat.fits(self) { &self.lonlat.geoms } else { &[] }
    }

    /// Every geometry of a layer held in another system, in longitude/latitude as the map and
    /// the globe draw it, passed through `then` one at a time: a place that can't be given there
    /// is left out (NaN, which drawing skips), and how many features have one is kept
    /// ([`Layer::unplaced`]), counted in the same pass: no second conversion, only a look over
    /// each converted geometry and its source for places that are numbers in one and not the
    /// other. None of it when its system can't be converted. It doesn't look at Cancel: it
    /// converts the whole layer, as drawing always has (about a quarter of a second a million
    /// vertices), once per version of its geometry.
    fn convert_counting_unplaced<T>(&mut self, then: impl Fn(Geometry) -> T) -> Vec<Option<T>> {
        let crs = self.dataset.coord_crs();
        let (geoms, count) = match crs.to(Crs::LonLat) {
            Ok(to) => {
                let mut lost = 0usize;
                let geoms = self
                    .dataset
                    .features
                    .rows()
                    .map(|r| {
                        let g = r.geometry()?;
                        let lonlat = to.geometry(&g);
                        // A place that is a number but isn't once converted couldn't be.
                        let missing = |g: &Geometry| {
                            let mut n = 0usize;
                            g.for_each_coord(|c| n += usize::from(!c.is_finite()));
                            n
                        };
                        lost += usize::from(missing(&lonlat) > missing(&g));
                        Some(then(lonlat))
                    })
                    .collect();
                (geoms, Ok(lost))
            }
            Err(e) => ((0..self.dataset.features.len()).map(|_| None).collect(), Err(e)),
        };
        self.unplaced = Unplaced::new(self, count);
        geoms
    }

    /// How many of its features have a place that can't be given in longitude/latitude, which the
    /// map and the globe draw without it, as found the last time it was drawn from its current
    /// geometry ([`Layer::projected_in`], [`Layer::lonlat_in`]): `None` until then, and for a
    /// layer in longitude/latitude, which has none. An error when its system can't be converted,
    /// when none of it is drawn.
    pub fn unplaced(&self) -> Option<&Result<usize, String>> {
        self.unplaced_of(DrawnBy { flat: true, lonlat: true })
    }

    /// [`Layer::unplaced`] of the drawings `of` names: the larger of their counts made from its
    /// geometry as it is, so what one drawing left out is said, though another drew it.
    fn unplaced_of(&self, of: DrawnBy) -> Option<&Result<usize, String>> {
        let fit = |u: &Unplaced, used: bool| used && u.fits(self);
        match (
            fit(&self.unplaced, of.lonlat).then_some(&self.unplaced.count),
            fit(&self.flat_unplaced, of.flat).then_some(&self.flat_unplaced.count),
        ) {
            (Some(a @ Err(_)), _) | (_, Some(a @ Err(_))) => Some(a),
            (Some(a @ Ok(x)), Some(b @ Ok(y))) => Some(if x >= y { a } else { b }),
            (a, b) => a.or(b),
        }
    }

    /// Counts its places that can't be given in longitude/latitude ([`Layer::unplaced`]) without
    /// keeping a converted copy, unless counted for its geometry as it is, and marks it used by
    /// this drawing ([`Layer::unplaced_drawn`]): for a held layer a frame reads beside drawing it
    /// (terrain water, block walls, the lines labels square to), so an export that read it says
    /// what it left out. Nothing is counted for a layer in longitude/latitude. The count converts
    /// the whole layer on the drawing thread without looking at Cancel, once per version of its
    /// geometry, as drawing does ([`Layer::projected_in`]).
    pub fn count_unplaced(&mut self) {
        if self.dataset.coord_crs() != Crs::LonLat && !self.unplaced.fits(self) {
            self.convert_counting_unplaced(|_| ());
        }
        self.drawn.lonlat = true;
    }

    /// [`Layer::unplaced`] of a layer a drawing used since its map was detached for it
    /// ([`Map::detach_reads`]): what an export drawn on a copy can say of itself. `None` for a
    /// layer it didn't draw (hidden, out of its scale range, on a map the layout doesn't show).
    /// Only the drawings it made count: one in the layer's own system, which leaves none out,
    /// doesn't say what a globe drawn on the live map left out.
    pub fn unplaced_drawn(&self) -> Option<&Result<usize, String>> {
        self.unplaced_of(self.drawn)
    }

    /// Fills the projected geometry cache for `key` with each geometry on `flat`: a layer's own
    /// in longitude/latitude projected ([`projection::Flat::project`]); a held layer's as the map
    /// draws its system ([`projection::Flat::held`]: as it is on a map in that system, by the
    /// direct operation on one in another, else through longitude/latitude), counting the
    /// features with a place that can't be given in longitude/latitude ([`Layer::unplaced`]). A
    /// system that can't be converted draws nothing.
    fn fill_projected(&mut self, key: &str, flat: &projection::Flat) {
        self.display = None;
        let crs = self.dataset.coord_crs();
        self.projected_own = false;
        // Another layer with this geometry drawn in this projection (a tool's output that added
        // fields to it): its copy, not a second one. Rows drawn as they are keep none to share.
        let shapes = self.dataset.features.geometry_key();
        // Taken before the copy is made: a grid that arrives meanwhile makes the next one anew.
        let mut grids = rustgis_data::raster::crs::grid_generation();
        if let Some(copy) = shared_projection::find(&shapes, crs, key, grids) {
            // The conversion is still asked for, not run: that is what records a direct pair or an
            // approximation for this session's notices and grid downloads, as a fill of its own would.
            if crs != Crs::LonLat {
                let _ = flat.held(crs);
            }
            // A grid that arrived since the copy was looked up could change the conversion just
            // asked for: then the copy is made anew with it rather than taken.
            let now = rustgis_data::raster::crs::grid_generation();
            if now == grids {
                if let Some(count) = copy.unplaced {
                    self.flat_unplaced = Unplaced::new(self, count);
                }
                self.projected = copy.geoms;
                (self.projected_extents, self.projected_vertices) = (copy.extents, copy.vertices);
                self.after_fill(key, crs);
                return;
            }
            grids = now;
        }
        let mut unplaced = None;
        let projected: Vec<Option<Geometry>> = if crs == Crs::LonLat {
            self.dataset.features.rows().map(|r| flat.project_row(r)).collect()
        } else {
            match flat.held(crs) {
                // Every place is drawn as it is, those longitude/latitude can't give too: the
                // conversion leaves none out (a place a reader kept missing is said by the reader).
                // Its own rows, read in place: no copy (#2032 C2f).
                Ok(held) if held.is_identity() => {
                    self.flat_unplaced = Unplaced::new(self, Ok(0));
                    self.projected_own = true;
                    Vec::new()
                }
                Ok(held) => {
                    let mut lost = 0usize;
                    let geoms = self
                        .dataset
                        .features
                        .rows()
                        .map(|r| {
                            let row = r.geometry()?;
                            let (g, lost_here) = held.geometry(&row);
                            lost += usize::from(lost_here);
                            Some(g)
                        })
                        .collect();
                    self.flat_unplaced = Unplaced::new(self, Ok(lost));
                    unplaced = Some(Ok(lost));
                    geoms
                }
                Err(e) => {
                    self.flat_unplaced = Unplaced::new(self, Err(e.clone()));
                    unplaced = Some(Err(e));
                    (0..self.dataset.features.len()).map(|_| None).collect()
                }
            }
        };
        self.projected = std::sync::Arc::new(projected);
        let drawn = self.projected_cache();
        let extents = std::sync::Arc::new((0..drawn.len()).map(|row| drawn.extent(row)).collect());
        let vertices = drawn.thinnable();
        (self.projected_extents, self.projected_vertices) = (extents, vertices);
        if !self.projected_own {
            let copy =
                shared_projection::Shared { geoms: self.projected.clone(), extents: self.projected_extents.clone(), vertices, unplaced };
            shared_projection::keep(shapes, crs, key, grids, &copy);
        }
        self.after_fill(key, crs);
    }

    /// What filling the projected geometry cache for `key` resets, from geometry held in `crs`.
    fn after_fill(&mut self, key: &str, crs: Crs) {
        self.thinned = Default::default();
        self.projected_rev = self.geometry_rev;
        self.projected_shapes = self.dataset.features.geometry_key();
        self.projected_for = key.to_string();
        self.projected_crs = Some(crs);
        self.trim_display_levels(self.lod_budget());
    }

    /// Takes what [`Layer::projected_in`] worked out for `key` on `copy`, a copy of this layer
    /// drawn from its own rows: there is no projected copy to share then, only their extents.
    /// Whether it did.
    pub fn take_own_extents(&mut self, copy: &Layer, key: &str) -> bool {
        let crs = self.dataset.coord_crs();
        if self.is_cached(key)
            || !copy.projected_own
            || !copy.is_cached(key)
            || crs != copy.dataset.coord_crs()
            || !self.dataset.features.shares_geometry(&copy.dataset.features)
        {
            return false;
        }
        self.display = None;
        self.projected_own = true;
        self.projected = copy.projected.clone();
        (self.projected_extents, self.projected_vertices) = (copy.projected_extents.clone(), copy.projected_vertices);
        self.flat_unplaced = Unplaced::new(self, Ok(0));
        self.after_fill(key, crs);
        true
    }

    /// Web Mercator copies of every geometry (see [`Layer::projected_in`]).
    pub fn projected(&mut self) -> Shapes<'_> {
        self.projected_in(&projection::Flat::Mercator, "mercator")
    }

    /// Prepares a bounded Mercator display copy without filling the exact projection cache.
    /// Callers needing selection or other exact positions must use `thinned_in` instead; labels may
    /// use this copy when they project each feature's exact geometry as they place it.
    /// `whole_layer_eligible` applies the complete source's LOD decision to each streamed chunk.
    /// Returns false for unsupported projections, small layers, weak savings or a full budget.
    /// Every failure clears the active display; recent reusable levels may remain cached.
    pub fn prepare_display(&mut self, flat: &projection::Flat, tol: f64, whole_layer_eligible: bool) -> bool {
        self.display = None;
        // The display copies are made from longitude/latitude rows on Web Mercator, and from rows
        // held in the map's own system on that map, as they are ([`lod::display`]): no other is
        // made, as converting a whole layer each level would cost what the copy saves.
        let Some(rows) = self.display_rows(flat) else { return false };
        let crs = self.dataset.coord_crs();
        if !self.display_geometry_fits() || self.display_shapes.as_ref().is_some_and(|(_, _, old)| *old != rows) {
            self.display_levels.clear();
            self.display_rejected.clear();
            self.display_shapes = Some((self.dataset.features.geometry_key(), crs, rows));
        }
        let Some(level) = lod::level(tol) else { return false };
        self.trim_thinned_levels(self.lod_budget());
        let used: usize = self.thinned.iter().filter_map(|(_, c)| c.as_ref()).map(|c| lod::cache_bytes(c)).sum();
        let budget = self.lod_budget().saturating_sub(used);
        self.trim_display_levels(budget);
        // Room for the label points only where a frame may keep them: the labels of a polygon layer
        // held in memory in longitude/latitude, each projected as it is placed (#4387).
        let reads_label_points = self.keeps_label_points() && !whole_layer_eligible;
        if let Some(i) = self.display_levels.iter().position(|d| d.level == level && d.whole_layer_eligible == whole_layer_eligible) {
            let hit = self.display_levels.remove(i);
            // A level made before its labels were on has no room counted for their points: made anew.
            if !reads_label_points || hit.label_room {
                self.display = Some(hit.clone());
                self.display_levels.insert(0, hit);
                return true;
            }
        }
        let attempt = lod::Rejected {
            revision: self.geometry_rev,
            level,
            rows: self.dataset.features.len(),
            budget,
            whole_layer_eligible,
            label_room: reads_label_points,
        };
        if let Some(i) = self.display_rejected.iter().position(|(a, _)| *a == attempt) {
            let hit = self.display_rejected.remove(i);
            self.display_rejected.insert(0, hit);
            return false;
        }
        let display =
            match lod::display(&self.dataset.features, rows, self.geometry_rev, level, budget, whole_layer_eligible, reads_label_points) {
                Ok(display) => display,
                Err(why) => {
                    self.display_rejected.insert(0, (attempt, why));
                    self.display_rejected.truncate(lod::LEVELS_KEPT);
                    return false;
                }
            };
        let display = std::sync::Arc::new(display);
        self.display_levels.insert(0, display.clone());
        self.display_levels.truncate(lod::LEVELS_KEPT);
        self.trim_display_levels(budget);
        self.display = Some(display);
        true
    }

    /// Where its rows are on a map in `flat`, when display copies are made from them there
    /// ([`Layer::prepare_display`]): longitude/latitude rows on Web Mercator, rows held in the map's
    /// own system on that map; `None` on any other.
    fn display_rows(&self, flat: &projection::Flat) -> Option<lod::Rows> {
        let crs = self.dataset.coord_crs();
        match flat {
            projection::Flat::Mercator if crs == Crs::LonLat => Some(lod::Rows::LonLat),
            projection::Flat::Mercator if crs == Crs::WebMercator => Some(lod::Rows::MapUnits),
            _ if flat.direct_system() == Some(crs) => Some(lod::Rows::MapUnits),
            _ => None,
        }
    }

    /// Shared optional LOD storage remaining after original rows and exact projection caches.
    fn lod_budget(&self) -> usize {
        self.source.as_ref().map_or(lod::CACHE_BYTES, |s| {
            s.budget()
                .saturating_sub(self.view_memory.base(&self.dataset.features, &self.projected, &self.projected_extents))
                .min(lod::CACHE_BYTES)
        })
    }

    /// Drops stale levels and evicts the least recently used copies to fit the supplied budget.
    fn trim_display_levels(&mut self, budget: usize) {
        let mut bytes = 0usize;
        self.display_levels.retain(|d| {
            if d.revision != self.geometry_rev
                || d.geometries.len() != self.dataset.features.len()
                || bytes.saturating_add(d.bytes) > budget
            {
                return false;
            }
            bytes += d.bytes;
            true
        });
    }

    /// Reclaims optional exact-consumer LOD copies when the shared remaining budget shrinks.
    fn trim_thinned_levels(&mut self, budget: usize) {
        let used = self.thinned.iter().filter_map(|(_, c)| c.as_ref()).fold(0usize, |n, c| n.saturating_add(lod::cache_bytes(c)));
        if used <= budget {
            return;
        }
        let mut bytes = 0usize;
        std::sync::Arc::make_mut(&mut self.thinned).retain(|(_, copy)| {
            let extra = copy.as_ref().map_or(0, |c| lod::cache_bytes(c));
            if bytes.saturating_add(extra) > budget {
                return false;
            }
            bytes += extra;
            true
        });
    }

    fn display_geometry_fits(&self) -> bool {
        self.display_shapes
            .as_ref()
            .is_some_and(|(shapes, crs, _)| shapes.ptr_eq(&self.dataset.features.geometry_key()) && *crs == self.dataset.coord_crs())
    }

    /// The copy and original extents from a successful `prepare_display`, row for row.
    pub fn display_cache(&self) -> Option<(&[Option<Geometry>], &[Extent])> {
        self.live_display().map(|d| (d.geometries.as_slice(), d.extents.as_slice()))
    }

    fn live_display(&self) -> Option<&lod::Display> {
        self.display.as_deref().filter(|d| {
            self.display_geometry_fits() && d.revision == self.geometry_rev && d.geometries.len() == self.dataset.features.len()
        })
    }

    /// Whether the labels of this layer may be placed projecting each polygon as it is placed, and keep
    /// its label point with the display copy (#4387): a polygon layer held in memory in
    /// longitude/latitude, labelled, with no obstacle weight. The frame's own conditions (a globe,
    /// a paused frame, a streamed chunk) come with it where it is used.
    pub fn keeps_label_points(&self) -> bool {
        self.geometry_type() == GeometryType::Polygon
            && self.labels.enabled
            && self.labels.obstacle_weight == 0
            && self.dataset.coord_crs() == Crs::LonLat
            && self.source.is_none()
    }

    /// Where `row`'s label point, from its exact geometry on the map, is kept with the display copy
    /// ([`Layer::display_cache`]): empty until a frame fills it (#4387). Shared by every copy of
    /// the layer that shares the display copy, and gone with it when the geometry changes. `None`
    /// without a display copy, or one made without room counted for them.
    pub fn display_label_point(&self, row: usize) -> Option<&lod::LabelPoint> {
        let d = self.live_display().filter(|d| d.label_room)?;
        d.label_points.get_or_init(|| (0..d.geometries.len()).map(|_| lod::LabelPoint::new()).collect()).get(row)
    }

    /// The projected geometry (see [`Layer::projected_in`]) as drawn at a tolerance in projection
    /// units: a thinned copy at the level just under it (see [`lod`]), made on first use, or the
    /// geometry itself for a small layer. Read it back with [`Layer::thinned_cache`].
    pub fn thinned_in(&mut self, flat: &projection::Flat, key: &str, tol: f64) -> Shapes<'_> {
        self.display = None;
        self.projected_in(flat, key);
        self.trim_display_levels(self.lod_budget());
        let display_bytes: usize = self.display_levels.iter().map(|d| d.bytes).sum();
        let budget = self.lod_budget().saturating_sub(display_bytes);
        self.trim_thinned_levels(budget);
        let Some(level) = lod::level(tol).filter(|_| self.projected_vertices > lod::THIN_ABOVE) else { return self.projected_cache() };
        let shapes = shapes_of(self.projected_own, &self.dataset.features, &self.projected);
        let display_geometry_fits = self.display_geometry_fits();
        let levels = std::sync::Arc::make_mut(&mut self.thinned);
        match levels.iter().position(|(l, _)| *l == level) {
            Some(i) => {
                let hit = levels.remove(i);
                levels.insert(0, hit);
            }
            None => {
                let t = lod::tolerance(level);
                let lonlat_rows = matches!(flat, projection::Flat::Mercator) && self.dataset.coord_crs() == Crs::LonLat;
                // A display attempt that built this level from the same rows found it drops too
                // few vertices ([`lod::Refused::SavesTooLittle`]): the copy below is built the same
                // way, its saving counted against the same vertices (Web Mercator moves none), so
                // it would be dropped too.
                let saves_too_little = lonlat_rows
                    && display_geometry_fits
                    && self.display_rejected.iter().any(|(a, why)| {
                        *why == lod::Refused::SavesTooLittle(lod::Rows::LonLat)
                            && a.revision == self.geometry_rev
                            && a.level == level
                            && a.rows == self.dataset.features.len()
                    });
                // Projected and thinned at once from longitude/latitude rows; from any other
                // system, the projected geometry is thinned.
                let copy = if saves_too_little {
                    None
                } else if lonlat_rows {
                    lod::project_budgeted(&self.dataset.features, lod::Rows::LonLat, level, budget)
                } else {
                    lod::thin_budgeted(shapes, t, budget)
                };
                // The saving counts against every vertex the copy holds, points included.
                let all: usize = shapes.vertices();
                let copy = copy.filter(|c| {
                    let kept: usize = c.iter().flatten().map(lod::vertices).sum();
                    (kept as f64) <= all as f64 * (1.0 - lod::MIN_SAVING)
                });
                levels.insert(0, (level, copy.map(std::sync::Arc::new)));
                levels.truncate(lod::LEVELS_KEPT);
            }
        }
        self.trim_thinned_levels(budget);
        self.thinned_cache(tol)
    }

    /// The geometry from the last [`Layer::thinned_in`] call at this tolerance, without making
    /// it: the full projected geometry when there is no thinned copy for it.
    pub fn thinned_cache(&self, tol: f64) -> Shapes<'_> {
        let level = lod::level(tol).filter(|_| self.projected_vertices > lod::THIN_ABOVE);
        let shapes = self.projected_cache();
        match level.and_then(|level| self.thinned.iter().find(|(l, _)| *l == level)) {
            Some((_, Some(g))) if g.len() == shapes.len() => Shapes::Copies(g),
            _ => shapes,
        }
    }

    /// Each projected geometry's extent, row for row with [`Layer::projected_cache`].
    pub fn projected_extents(&self) -> &[Extent] {
        &self.projected_extents
    }

    /// The rows of [`Layer::projected_cache`] whose kept box ([`Layer::projected_extents`])
    /// `wanted` may accept, ascending, for a search that tests each row's box first (#2330): a
    /// superset of those it accepts, rows without a kept box included. Found through an index of
    /// the boxes ([`hit_index`]) made the second time it is asked for after they are made, and kept
    /// until they are made again; every row on a layer of fewer than [`hit_index::MIN_ROWS`] or
    /// while the index is packed on a worker. `wanted` must accept every box around a box it
    /// accepts (a box met, a place within a distance of it), as it is asked of boxes rounded
    /// outward and of boxes around several. Call [`Layer::projected_in`] first.
    pub fn projected_rows_where(&self, wanted: impl Fn(&Extent) -> bool) -> hit_index::Rows {
        self.hit_index.rows(&self.projected_extents, self.projected_cache().len(), wanted)
    }

    /// Whether the index of [`Layer::projected_rows_where`] is being packed on a worker.
    pub fn hit_index_building(&self) -> bool {
        self.hit_index.building()
    }

    /// The memory the index of [`Layer::projected_rows_where`] holds.
    pub fn hit_index_bytes(&self) -> usize {
        self.hit_index.bytes()
    }

    /// The geometry as the last [`Layer::projected_in`] call drew it, without refreshing it: call
    /// that first (it needs `&mut self`) whenever the geometry or the map may have changed. On a
    /// map in the layer's own system it is the layer's rows, read in place, row for row with
    /// [`Layer::projected_extents`]; an edit marked ([`Layer::touch_geometry`]) leaves none until
    /// it is drawn again, so the rows aren't paired with extents made before it.
    pub fn projected_cache(&self) -> Shapes<'_> {
        shapes_of(self.projected_own, &self.dataset.features, &self.projected)
    }

    /// Drops the projected geometry cache (the feature cache).
    pub fn clear_cache(&mut self) {
        // Monotonic token per clear: keeps invalidation per-layer while ensuring independently
        // cleared clones of the same layer never share a cache generation.
        static NEXT_CACHE_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        self.cache_gen = NEXT_CACHE_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.display = None;
        self.display_levels.clear();
        self.display_rejected.clear();
        self.display_shapes = None;
        self.projected = Default::default();
        self.projected_own = false;
        self.projected_extents = Default::default();
        // Its index goes with the boxes, and a packing under way keeps nothing.
        self.hit_index = Default::default();
        self.projected_vertices = 0;
        self.thinned = Default::default();
        self.projected_rev = u64::MAX;
        self.projected_shapes = Default::default();
        self.projected_for.clear();
        self.projected_crs = None;
        self.lonlat = LonLatCopy::default();
        // This copy's own from now on: copies of a layer (a frame's chunks) clear theirs without
        // taking the merge from the layer they were copied from.
        self.merged_shapes = Default::default();
    }

    /// Lets its merged features go ([`Layer::merged`]) for it and every copy sharing them (a
    /// frame's snapshot too), for a system short of memory: the next drawing merges again.
    pub fn release_merged(&mut self) {
        self.merged_shapes.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clear();
    }

    /// Whether a merge of its features is kept ([`Layer::release_merged`] lets it go).
    pub fn holds_merged(&self) -> bool {
        self.merged_shapes.lock().unwrap_or_else(std::sync::PoisonError::into_inner).holds()
    }

    /// Whether `other` (an undo step's copy of a layer) shares this layer's merged features.
    pub fn shares_merged_with(&self, other: &Layer) -> bool {
        std::sync::Arc::ptr_eq(&self.merged_shapes, &other.merged_shapes)
    }

    /// Takes the projected geometry cache `other` (a copy of this layer, such as one drawn off
    /// the UI thread) filled, when it was filled for the same rows and geometry: sharing it costs
    /// a pointer. Display-only results preserve this layer's exact cache; optional copies are
    /// trimmed to its remaining budget. False when the rows or source settings don't match.
    pub fn adopt_cache(&mut self, other: &Layer) -> bool {
        // The globe's copy goes with the rows and geometry alone: a frame drawn only on the globe
        // has no flat projection to share.
        let same_geometry = other.dataset.features.shares_geometry(&self.dataset.features)
            && other.geometry_rev == self.geometry_rev
            && other.dataset.coord_crs() == self.dataset.coord_crs();
        if same_geometry {
            if other.lonlat.fits(other) {
                self.lonlat = other.lonlat.clone();
            }
            // What a frame drawn on the copy found it can't draw, and that it drew it.
            if other.unplaced.fits(other) {
                self.unplaced = other.unplaced.clone();
            }
            if other.flat_unplaced.fits(other) {
                self.flat_unplaced = other.flat_unplaced.clone();
            }
            self.drawn.flat |= other.drawn.flat;
            self.drawn.lonlat |= other.drawn.lonlat;
        }
        let fits = same_geometry
            && (other.is_cached(&other.projected_for) || other.display_cache().is_some())
            && self.source.as_ref().is_none_or(|source| {
                !source.is_pending()
                    && other.source.as_ref().is_some_and(|old| {
                        old.budget() <= source.budget() && old.projection == source.projection && old.full_read == source.full_read
                    })
            });
        if fits {
            self.display = other.display.clone();
            self.display_rejected = other.display_rejected.clone();
            self.display_shapes = other.display_shapes.clone();
            self.display_levels = other.display_levels.clone();
            if other.is_cached(&other.projected_for) {
                self.projected = other.projected.clone();
                self.projected_own = other.projected_own;
                if !std::sync::Arc::ptr_eq(&self.projected_extents, &other.projected_extents) {
                    // An index of other boxes goes with them.
                    self.hit_index = Default::default();
                }
                self.projected_extents = other.projected_extents.clone();
                self.projected_vertices = other.projected_vertices;
                self.thinned = other.thinned.clone();
                self.projected_rev = other.projected_rev;
                self.projected_shapes = other.projected_shapes.clone();
                self.projected_for.clone_from(&other.projected_for);
                self.projected_crs = other.projected_crs;
            }
            let budget = self.lod_budget();
            self.trim_thinned_levels(budget);
            let used: usize = self.thinned.iter().filter_map(|(_, c)| c.as_ref()).map(|c| lod::cache_bytes(c)).sum();
            self.trim_display_levels(budget.saturating_sub(used));
            self.display = self.display.take().filter(|d| self.display_levels.iter().any(|kept| std::sync::Arc::ptr_eq(d, kept)));
        }
        fits
    }

    /// Lets go of a projected copy made for another map than `key`'s, and its thinned levels: a
    /// frame drawn there from display copies alone ([`Layer::prepare_display`]) has no use for it,
    /// and it would stay, a copy of the layer's geometry, until that map came back.
    pub fn release_projected_other_than(&mut self, key: &str) {
        if (!self.projected.is_empty() || self.projected_own) && self.projected_for != key {
            self.projected = Default::default();
            self.projected_own = false;
            self.projected_extents = Default::default();
            // Its index goes with the boxes, and a packing under way keeps nothing.
            self.hit_index = Default::default();
            self.projected_vertices = 0;
            self.thinned = Default::default();
            self.projected_rev = u64::MAX;
            self.projected_shapes = Default::default();
            self.projected_for.clear();
            self.projected_crs = None;
        }
    }

    /// Takes the rows of `kept`, a chunk of a streamed layer drawn before (a copy of this layer
    /// with other rows), and the geometry drawing made of them: projected, and thinned for
    /// display. Sharing them costs a pointer; this layer keeps its own look. What drawing makes
    /// that `kept` lacks is made from the rows as usual.
    pub fn draw_rows_of(&mut self, kept: &Layer) {
        self.clear_cache();
        self.dataset.features = kept.dataset.features.clone();
        self.dataset.held_in = kept.dataset.held_in;
        self.geometry_rev = kept.geometry_rev;
        self.adopt_cache(kept);
    }

    /// Whether the projected geometry cache is filled for a projection, from the layer's current
    /// rows and its coordinate system ([`Dataset::coord_crs`]).
    pub fn is_cached(&self, key: &str) -> bool {
        self.projected_for == key
            && self.projected_rev == self.geometry_rev
            && self.projected_shapes.ptr_eq(&self.dataset.features.geometry_key())
            // Its own rows read in place: their extents still made for as many rows.
            && (if self.projected_own { self.projected_extents.len() } else { self.projected.len() }) == self.dataset.features.len()
            && self.projected_crs == Some(self.dataset.coord_crs())
    }

    /// Its geometry's revision, bumped by [`Layer::touch_geometry`]: what a check made once per
    /// version of the geometry is keyed by.
    pub fn geometry_rev(&self) -> u64 {
        self.geometry_rev
    }

    /// Per-layer generation bumped by [`Layer::clear_cache`] so downstream render caches
    /// invalidate pre-clear entries for this layer without disturbing other layers or temporary
    /// copies.
    pub fn cache_gen(&self) -> u64 {
        self.cache_gen
    }

    /// Whether features are selected that no row read holds, parked by their ids for the next read
    /// of a layer read in place.
    fn parks_selection(&self) -> bool {
        self.source.as_ref().is_some_and(|src| !src.saved_selection.is_empty())
    }

    /// Empties the rows a layer read in place read for the view, as an Undo step holds it: its
    /// source keeps its settings and opening but no window, and nothing is selected. Does nothing
    /// to a layer not read in place.
    pub fn empty_read_rows(&mut self) {
        let Some(src) = &mut self.source else { return };
        src.reset();
        src.hold_read_notes();
        self.dataset.features = Vec::new().into();
        self.selection = Vec::new();
        self.query_mask = Default::default();
        self.legend_classes = Default::default();
        self.touch_geometry();
        if self.source.as_mut().is_some_and(|s| std::mem::take(&mut s.renumber_pending)) {
            self.touch_replacement();
        }
    }

    /// After Undo or Redo puts this layer, read in place, back in place of `live` (the same layer
    /// as it was until then): takes the rows `live` read for the view, its source's view and what
    /// drawing made of the rows, when its source reads what `live`'s does
    /// ([`source::SourceLayer::reads_as`]), with no replacement of its data between the two
    /// ([`Layer::touch_replacement`]), the same fields and coordinate system, no features
    /// selected and no failed read on either side. A layer with a selection is read again, as before Undo kept rows:
    /// what it selects after Undo is left to the read. `live` is left emptied
    /// ([`Layer::empty_read_rows`]), as an Undo step holds it. Returns whether the rows were taken;
    /// otherwise the view is read again, and a source of the same opening takes `live`'s count, which
    /// Save Edits may have changed since. A different definition query, projection or datum grid
    /// is taken from here as when it is changed, by reading again where that needs it.
    pub fn take_read_rows(&mut self, live: &mut Layer) -> bool {
        let reads_as = match (&self.source, &live.source) {
            (Some(restored), Some(read)) => restored.reads_as(read),
            _ => false,
        };
        // The fields' names and types: what the rows' values are read as (an alias isn't).
        let (fields, live_fields) = (&self.dataset.fields, &live.dataset.fields);
        let same_schema =
            fields.len() == live_fields.len() && fields.iter().zip(live_fields).all(|(a, b)| a.name == b.name && a.ty == b.ty);
        let selects = |l: &Layer| !l.selection.is_empty() || l.parks_selection();
        // A failed read keeps a window over its view with no rows, not read again until the view
        // moves: the restored layer reads again instead.
        let failed = |l: &Layer| l.source.as_ref().is_some_and(|src| src.error.is_some());
        // A replacement of its data between the two (`replace_source`) makes the rows another's.
        if !reads_as
            || self.replacement_rev != live.replacement_rev
            || !same_schema
            || self.dataset.crs != live.dataset.crs
            || self.dataset.geometry_type != live.dataset.geometry_type
            || selects(self)
            || selects(live)
            || failed(self)
            || failed(live)
        {
            // The rows aren't taken, but the file has the rows it had just before.
            if self.replacement_rev == live.replacement_rev
                && let (Some(restored), Some(read)) = (&mut self.source, &live.source)
                && restored.same_opening(read)
            {
                restored.take_counts(read);
            }
            return false;
        }
        std::mem::swap(&mut self.source, &mut live.source);
        std::mem::swap(&mut self.dataset.features, &mut live.dataset.features);
        std::mem::swap(&mut self.dataset.held_in, &mut live.dataset.held_in);
        std::mem::swap(&mut self.dataset.windowed, &mut live.dataset.windowed);
        // What drawing made of the rows, keyed by them and by their revision, which go together.
        self.geometry_rev = live.geometry_rev;
        std::mem::swap(&mut self.projected, &mut live.projected);
        std::mem::swap(&mut self.projected_own, &mut live.projected_own);
        std::mem::swap(&mut self.display, &mut live.display);
        std::mem::swap(&mut self.display_rejected, &mut live.display_rejected);
        std::mem::swap(&mut self.display_shapes, &mut live.display_shapes);
        std::mem::swap(&mut self.display_levels, &mut live.display_levels);
        std::mem::swap(&mut self.projected_extents, &mut live.projected_extents);
        std::mem::swap(&mut self.projected_vertices, &mut live.projected_vertices);
        std::mem::swap(&mut self.thinned, &mut live.thinned);
        std::mem::swap(&mut self.projected_rev, &mut live.projected_rev);
        std::mem::swap(&mut self.projected_shapes, &mut live.projected_shapes);
        std::mem::swap(&mut self.projected_for, &mut live.projected_for);
        std::mem::swap(&mut self.projected_crs, &mut live.projected_crs);
        std::mem::swap(&mut self.lonlat, &mut live.lonlat);
        std::mem::swap(&mut self.unplaced, &mut live.unplaced);
        std::mem::swap(&mut self.flat_unplaced, &mut live.flat_unplaced);
        std::mem::swap(&mut self.extent_cache, &mut live.extent_cache);
        std::mem::swap(&mut self.areas_cache, &mut live.areas_cache);
        std::mem::swap(&mut self.row_boxes, &mut live.row_boxes);
        std::mem::swap(&mut self.hit_index, &mut live.hit_index);
        std::mem::swap(&mut self.drawn, &mut live.drawn);
        std::mem::swap(&mut self.view_memory, &mut live.view_memory);
        std::mem::swap(&mut self.geometry_kinds, &mut live.geometry_kinds);
        std::mem::swap(&mut self.query_mask, &mut live.query_mask);
        std::mem::swap(&mut self.legend_classes, &mut live.legend_classes);
        // `live` holds this layer's source and rows now, emptied as an Undo step's layer: rows and
        // a window the restored layer held (an earlier step's, which couldn't take the rows then)
        // go too.
        live.empty_read_rows();
        live.clear_cache();
        true
    }

    /// Marks geometry as changed.
    pub fn touch_geometry(&mut self) {
        self.geometry_rev = self.geometry_rev.wrapping_add(1);
        // Its own rows, read in place as the projected geometry, are no longer what its extents
        // and thinned copies were made from: until drawn again, there is none, as for a copy
        // made from geometry since changed ([`Layer::projected_cache`]).
        self.projected_own = false;
    }

    /// Puts the selection in range, in order and with each row once: the state selecting leaves
    /// it in. A selection read from a file goes through this too, or a repeated row would be
    /// counted, and run, twice.
    pub fn normalize_selection(&mut self) {
        let n = self.dataset.features.len();
        self.selection.retain(|r| *r < n);
        self.selection.sort_unstable();
        self.selection.dedup();
    }

    /// Whether each row is selected, one entry per row, for a loop over the rows to look up in
    /// constant time: searching the selection for each row costs rows × selected, seconds on a
    /// large layer with much of it selected. Empty when nothing is selected, so
    /// `mask.get(row) == Some(&true)` holds for the selected rows alone either way.
    pub fn selection_mask(&self) -> Vec<bool> {
        if self.selection.is_empty() {
            return Vec::new();
        }
        let mut mask = vec![false; self.dataset.features.len()];
        for r in &self.selection {
            if let Some(m) = mask.get_mut(*r) {
                *m = true;
            }
        }
        mask
    }

    /// Whether the layer draws at a scale denominator.
    pub fn in_scale_range(&self, scale: f64) -> bool {
        self.min_scale.is_none_or(|m| scale <= m) && self.max_scale.is_none_or(|m| scale >= m)
    }

    /// Whether this layer has any row-level filter at 1:`scale`: a non-blank definition query, an
    /// active time window, or a display filter that applies at `scale`.
    pub fn has_drawn_filter(&self, scale: f64) -> bool {
        self.definition_query.as_deref().is_some_and(|q| !q.trim().is_empty())
            || self.time.as_ref().is_some_and(|t| t.window.is_some())
            || self.display_filters.iter().any(|f| f.applies(scale))
    }

    /// Whether `self` and `other` have the same streamed-source state that [`Self::drawn_rows`]
    /// consults: chunk-source presence, exact query pushdown, active window and row order.
    pub fn same_drawn_source(&self, other: &Self) -> bool {
        let state = |l: &Layer| {
            let query = l.definition_query.as_deref().filter(|q| !q.trim().is_empty());
            l.source.as_ref().map(|s| {
                (
                    s.chunk_source().is_some(),
                    query.is_some_and(|text| s.read_exactly(&l.dataset.features, text, &l.dataset.fields)),
                    s.window().is_some(),
                    s.row_order.is_some(),
                )
            })
        };
        state(self) == state(other)
    }

    /// Rows drawn at a scale denominator: those passing the definition query, the time slider's
    /// window and every display filter that applies at that scale (a filter that no longer reads
    /// is skipped).
    pub fn drawn_rows(&self, scale: f64) -> Vec<bool> {
        self.drawn_rows_with(scale, &rustgis_data::query::Env::default())
    }

    /// Like [`Self::drawn_rows`], stopping on Cancel ([`rustgis_data::progress::check`]) before
    /// each pass and every [`DRAWN_CHECK_ROWS`] rows.
    pub fn drawn_rows_checked(&self, scale: f64) -> rustgis_data::Result<Vec<bool>> {
        self.drawn_rows_with_checked(scale, &rustgis_data::query::Env::default())
    }

    /// Filters drawn rows with the layout page available to both kinds of query.
    pub fn drawn_rows_with(&self, scale: f64, env: &rustgis_data::query::Env) -> Vec<bool> {
        let mut rows =
            self.query_rows_with(&self.dataset, env).map(|k| k.to_vec()).unwrap_or_else(|| vec![true; self.dataset.features.len()]);
        if let Some(keep) = self.time.as_ref().and_then(|t| t.keeps(&self.dataset)) {
            for (r, k) in rows.iter_mut().zip(keep.iter()) {
                *r = *r && *k;
            }
        }
        // The rows of a layer drawn a chunk at a time are numbered as it is drawn, not in this window:
        // only a filter's conditions without the number apply, or a click would miss features that
        // are drawn.
        let unnumbered = self.dataset.features.row_numbers() == rustgis_data::RowNumbers::Unknown
            && self.source.as_ref().is_some_and(|source| source.chunk_source().is_some());
        for f in self.display_filters.iter().filter(|f| f.applies(scale)) {
            let parsed = rustgis_data::query::parse_fields(&f.where_, &self.dataset).ok();
            if let Some(e) = parsed.and_then(|e| if unnumbered { rustgis_data::query::without_row_number(&e) } else { Some(e) }) {
                for (r, keep) in rows.iter_mut().enumerate() {
                    *keep = *keep && rustgis_data::query::matches(&e, &self.dataset, r, env);
                }
            }
        }
        rows
    }

    /// Like [`Self::drawn_rows_with`], stopping on Cancel ([`rustgis_data::progress::check`])
    /// before each pass and every [`DRAWN_CHECK_ROWS`] rows.
    pub fn drawn_rows_with_checked(&self, scale: f64, env: &rustgis_data::query::Env) -> rustgis_data::Result<Vec<bool>> {
        rustgis_data::progress::check()?;
        let mut rows = self
            .query_rows_with_checked(&self.dataset, env)?
            .map(|k| k.to_vec())
            .unwrap_or_else(|| vec![true; self.dataset.features.len()]);
        if let Some(keep) = self.time.as_ref().map(|t| t.keeps_checked(&self.dataset)).transpose()?.flatten() {
            for (r, (row, k)) in rows.iter_mut().zip(keep.iter()).enumerate() {
                if r > 0 && r.is_multiple_of(DRAWN_CHECK_ROWS) {
                    rustgis_data::progress::check()?;
                }
                *row = *row && *k;
            }
        }
        let unnumbered = self.dataset.features.row_numbers() == rustgis_data::RowNumbers::Unknown
            && self.source.as_ref().is_some_and(|source| source.chunk_source().is_some());
        for f in self.display_filters.iter().filter(|f| f.applies(scale)) {
            rustgis_data::progress::check()?;
            let parsed = rustgis_data::query::parse_fields(&f.where_, &self.dataset).ok();
            if let Some(e) = parsed.and_then(|e| if unnumbered { rustgis_data::query::without_row_number(&e) } else { Some(e) }) {
                for (r, keep) in rows.iter_mut().enumerate() {
                    if r > 0 && r.is_multiple_of(DRAWN_CHECK_ROWS) {
                        rustgis_data::progress::check()?;
                    }
                    *keep = *keep && rustgis_data::query::matches(&e, &self.dataset, r, env);
                }
            }
        }
        Ok(rows)
    }

    /// The legend rows for what this layer draws at a scale denominator (#207): the classes of the
    /// features its definition query and display filters keep. `None` when it draws nothing there
    /// (out of its scale range, or no feature kept, as in an empty layer), so a legend can leave it out.
    pub fn shown_legend(&self, scale: f64) -> Option<Vec<symbology::LegendEntry>> {
        self.shown_legend_with(scale, &rustgis_data::query::Env::default())
    }

    /// [`Layer::drawn_rows_with`] on the `ground` a layout's map frame shows (#4495), when given:
    /// a row drawn at 1:`scale` whose shape lies off it is left out, as is one without a shape.
    /// Every drawn row is kept when the ground has no place in the layer's own coordinates
    /// ([`ground::Ground::in_own`]), or when it holds the whole layer ([`Layer::on_ground_whole`]),
    /// which needs no walk over its shapes, unless a row has none to walk (a row without a shape,
    /// or an empty one, is left out of a frame holding the layer as of any other, #4663). Otherwise,
    /// one walk over the drawn rows' shapes, with nothing kept beyond the row mask, one byte a row
    /// as [`Layer::drawn_rows_with`] makes it and the renderer's classing reads it. It
    /// looks at Cancel every [`GROUND_CHECK_ROWS`] rows, as the page drawing that asks for it
    /// does (`rustgis_data::progress::check`, which a stopped drawing sets): cancelled, it stops
    /// and keeps the rows it hasn't looked at, for a drawing that is thrown away.
    pub fn drawn_rows_on(&self, scale: f64, env: &rustgis_data::query::Env, ground: Option<&ground::Ground>) -> Vec<bool> {
        let mut rows = self.drawn_rows_with(scale, env);
        // A ground that holds the whole layer keeps every row, without a walk over its shapes.
        if let Some(own) = ground.filter(|g| !self.on_ground_whole(g)).and_then(|g| g.in_own(&self.dataset)) {
            for (r, keep) in rows.iter_mut().enumerate() {
                if r % GROUND_CHECK_ROWS == 0 && rustgis_data::progress::check().is_err() {
                    break;
                }
                *keep = *keep && self.dataset.features.geometry(r).is_some_and(|g| own.meets(&g));
            }
        }
        rows
    }

    /// Whether every feature of this layer lies on `ground`: its extent ([`Layer::extent`], kept for
    /// a layer in another system than longitude/latitude, a box of its rows otherwise, its source's
    /// for one read in place) lies wholly on it ([`ground::Ground::holds_lonlat`]) and every row has
    /// a shape, as the extent leaves a row without one out (#4663). A legend of it then needs no
    /// walk over its shapes, as one beside a frame that shows it all.
    pub fn on_ground_whole(&self, ground: &ground::Ground) -> bool {
        // The extent leaves out a row with no shape, which no ground holds (#4663): such a layer is
        // walked. Looked at only for a frame that holds the extent, so a frame over part of the
        // layer, the usual one of a map series, never asks for it.
        ground.holds_lonlat(&self.extent()) && self.extent_cache.placeless(&self.dataset, self.geometry_rev) == 0
    }

    /// The legend rows of the classes `rows` (one entry per row, [`Layer::drawn_rows_on`]) hold at
    /// 1:`scale`, classed on the page `env`; `None` when they hold none.
    pub fn legend_of_rows(&self, scale: f64, env: &rustgis_data::query::Env, rows: &[bool]) -> Option<Vec<symbology::LegendEntry>> {
        rows.contains(&true).then(|| self.with_size_legend(self.classes_legend(rows, &env.at_scale(Some(scale)))))
    }

    /// Legend classes present in the drawn rows, using the page for filtering and classing.
    pub fn shown_legend_with(&self, scale: f64, env: &rustgis_data::query::Env) -> Option<Vec<symbology::LegendEntry>> {
        self.shown_legend_on(scale, env, None)
    }

    /// [`Layer::shown_legend_with`] of the rows on the `ground` a layout's map frame shows, when
    /// given ([`Layer::drawn_rows_on`], #4495).
    pub fn shown_legend_on(
        &self,
        scale: f64,
        env: &rustgis_data::query::Env,
        ground: Option<&ground::Ground>,
    ) -> Option<Vec<symbology::LegendEntry>> {
        if !self.in_scale_range(scale) {
            return None;
        }
        // Without a time window, display filter or frame ground, reuse the shared definition-query
        // mask directly (or skip building a row mask when every row is drawn).
        let timed = self.time.as_ref().is_some_and(|t| t.window.is_some());
        let has_display_filters = self.display_filters.iter().any(|f| f.applies(scale));
        if !timed && !has_display_filters && ground.is_none_or(|g| self.on_ground_whole(g)) {
            if let Some(kept) = self.query_rows_with(&self.dataset, env) {
                return self.legend_of_rows(scale, env, &kept);
            }
            return (!self.dataset.features.is_empty())
                .then(|| self.with_size_legend(self.classes_legend(&[], &env.at_scale(Some(scale)))));
        }
        self.legend_of_rows(scale, env, &self.drawn_rows_on(scale, env, ground))
    }

    /// The legend rows of the features its definition query keeps, whatever the scale: what the
    /// Layers pane lists for a layer out of its scale range, so it still shows its symbology.
    pub fn query_legend(&self) -> Vec<symbology::LegendEntry> {
        let rows = self.query_rows(&self.dataset);
        self.with_size_legend(self.classes_legend(rows.as_deref().unwrap_or(&[]), &rustgis_data::query::Env::default()))
    }

    /// [`Renderer::legend_with`] of the rows `kept` keeps (one entry a row; none: every row), with
    /// the classes they hold kept until anything they were found from changes (the rows, their
    /// fields, the renderer's classes, `kept` or `env`), so a legend drawn on every frame walks
    /// the rows once a change.
    fn classes_legend(&self, kept: &[bool], env: &rustgis_data::query::Env) -> Vec<symbology::LegendEntry> {
        if !matches!(self.renderer, Renderer::Unique { .. }) || self.renderer.too_many_to_class(self.dataset.features.len()) {
            self.legend_classes.clear();
        }
        self.renderer.legend_of_used(&self.dataset, || self.legend_classes.used(&self.renderer, &self.dataset, kept, env))
    }

    /// [`Layer::shown_legend_with`] for a legend that counts features (#3237): its rows at 1:`scale`
    /// with their numbers (with `all`, every class), and the number of rows the layer draws, which
    /// a layer of one symbol shows beside its name. With `no_data`, Graduated Colors' missing-value
    /// row after the classes, counted. For a layer that holds all its features.
    pub fn counted_legend(
        &self,
        scale: f64,
        env: &rustgis_data::query::Env,
        all: bool,
        no_data: bool,
    ) -> (Vec<symbology::LegendEntry>, u64) {
        let mut count = LegendCount::default();
        self.count_for_legend(scale, env, &mut count);
        self.legend_of_count(&count, all, no_data)
    }

    /// Adds the features this layer holds and draws at 1:`scale` to a legend's `count`: a layer's
    /// own, or each chunk of a source read whole (#3238).
    pub fn count_for_legend(&self, scale: f64, env: &rustgis_data::query::Env, count: &mut LegendCount) {
        self.count_for_legend_on(scale, env, None, count);
    }

    /// [`Layer::count_for_legend`] of the rows on the `ground` a layout's map frame shows, when
    /// given ([`Layer::drawn_rows_on`], #4495).
    pub fn count_for_legend_on(
        &self,
        scale: f64,
        env: &rustgis_data::query::Env,
        ground: Option<&ground::Ground>,
        count: &mut LegendCount,
    ) {
        let rows = self.drawn_rows_on(scale, env, ground);
        count.total += rows.iter().filter(|r| **r).count() as u64;
        // Bounded over every feature counted, however many chunks they come in.
        count.features = count.features.saturating_add(self.dataset.features.len());
        if !self.renderer.too_many_to_class(count.features) {
            self.renderer.count_classes(&self.dataset, &rows, env.at_scale(Some(scale)), &mut count.classes);
        }
        if let Renderer::Graduated { .. } = &self.renderer {
            let fields = self.renderer.graduated_fields(&self.dataset);
            let missing = (0..rows.len())
                .filter(|r| rows.get(*r) == Some(&true) && fields.and_then(|f| f.value(&self.dataset, *r)).is_none())
                .count();
            count.missing += missing as u64;
        }
    }

    /// The features drawn in each class of `count`, Unique Values' in the order of its classes and
    /// the fallback's last; `None` when they were too many to class.
    pub fn class_counts<'a>(&self, count: &'a LegendCount) -> Option<&'a [u64]> {
        (!self.renderer.too_many_to_class(count.features)).then_some(count.classes.as_slice())
    }

    /// The legend rows and number of drawn features ([`Layer::counted_legend`]) of `count`.
    pub fn legend_of_count(&self, count: &LegendCount, all: bool, no_data: bool) -> (Vec<symbology::LegendEntry>, u64) {
        let classes = self.class_counts(count);
        let mut entries = self.with_size_legend(self.renderer.counted_entries(&self.dataset, classes, all));
        if no_data
            && (all || count.missing > 0)
            && let Some(mut entry) = self.renderer.no_data_legend(&self.dataset, None)
        {
            entry.count = Some(count.missing);
            entries.push(entry);
        }
        (entries, count.total)
    }

    /// The values chosen for the layer's legend of sizes (#3388), of its Proportional Symbols or else
    /// of [`Layer::size_by`] where it applies; empty when the legend draws its own.
    pub fn legend_values(&self) -> &[f64] {
        match (&self.renderer, &self.size_by) {
            (Renderer::Proportional { legend_values, .. }, _) => legend_values,
            (_, Some(by)) if symbol_by::SizeBy::applies_to(self) => &by.legend_values,
            _ => &[],
        }
    }

    /// A legend's colour classes with the sizes of [`Layer::size_by`] after them, where it applies:
    /// the values chosen for it, else the smallest, middle and largest, drawn as the first class is. No size rows for a field
    /// the layer doesn't have, which the map can't size by either, under a Size expression, or while
    /// its points are aggregated (bins or a heat map), drawn instead of them. Proportional Symbols'
    /// own rows carry the layer's marks at each size. A line layer's rows show its widths (none
    /// under a Width expression): after its classes, or in place of its single symbol's row.
    pub fn with_size_legend(&self, entries: Vec<symbology::LegendEntry>) -> Vec<symbology::LegendEntry> {
        if self.bins_points() { self.with_row_marks(entries) } else { self.with_points_size_legend(entries) }
    }

    /// [`Layer::with_size_legend`] as it is while the layer's points aren't aggregated.
    pub fn with_points_size_legend(&self, mut entries: Vec<symbology::LegendEntry>) -> Vec<symbology::LegendEntry> {
        let widths = symbol_by::SizeBy::sets_widths(self);
        // Not under a Size expression either: where it gives a value it wins, so the rows would
        // show sizes the map doesn't draw.
        let sized = self.size_by.as_ref().filter(|s| {
            symbol_by::SizeBy::applies_to(self)
                && self.dataset.field_index(&s.field).is_some()
                // Only one that draws: an expression that doesn't parse is ignored on the map.
                && if widths { !self.symbol_by.draws_stroke_width(&self.dataset) } else { !self.symbol_by.draws_size(&self.dataset) }
        });
        if let Some(s) = sized
            && widths
        {
            let like = entries.first().map_or_else(|| self.renderer.base_symbol(), |e| e.symbol);
            let strokes = entries.first().map(|e| e.strokes.clone()).filter(|s| !s.is_empty()).unwrap_or_else(|| self.line_strokes.clone());
            let single = matches!(self.renderer, Renderer::Single(_));
            if single {
                entries.clear();
            }
            entries.extend(s.width_legend(like, &strokes, !single));
        } else if let Some(s) = sized {
            let like = entries.first().map_or_else(|| self.renderer.base_symbol(), |e| e.symbol);
            let strokes = entries.first().map(|e| e.strokes.as_slice()).filter(|s| !s.is_empty()).unwrap_or(&self.line_strokes);
            entries.extend(s.legend(like, strokes));
        }
        self.with_row_marks(entries)
    }

    /// Proportional Symbols' own rows with the layer's marks at each row's size, as the map draws
    /// them; other `entries` as they are.
    pub fn with_row_marks(&self, mut entries: Vec<symbology::LegendEntry>) -> Vec<symbology::LegendEntry> {
        if let Renderer::Proportional { base, .. } = &self.renderer
            && !self.graphics
            && !self.line_strokes.is_empty()
            && base.size.is_finite()
            && base.size > 0.0
        {
            for en in entries.iter_mut().filter(|e| e.sized && e.strokes.is_empty()) {
                en.strokes = symbol_by::scaled_marks(&self.line_strokes, en.symbol.size / base.size);
            }
        }
        entries
    }

    /// Rows passing the definition query (all rows when none or invalid).
    pub fn visible_rows(&self) -> Vec<bool> {
        self.query_rows(&self.dataset).map(|k| k.to_vec()).unwrap_or_else(|| vec![true; self.dataset.features.len()])
    }

    /// Which rows of `dataset` (this layer's features, or the whole source it streams) its
    /// definition query keeps. `None` when it has no query, one that doesn't read, or a view whose
    /// source applied all of it exactly ([`source::SourceLayer::read_exactly`]): every feature is
    /// drawn then.
    pub fn query_rows(&self, dataset: &Dataset) -> Option<std::sync::Arc<[bool]>> {
        self.query_rows_with(dataset, &rustgis_data::query::Env::default())
    }

    /// Applies the definition query in the supplied drawing context.
    pub fn query_rows_with(&self, dataset: &Dataset, env: &rustgis_data::query::Env) -> Option<std::sync::Arc<[bool]>> {
        match self.query_rows_looking(dataset, env, || Ok::<_, std::convert::Infallible>(())) {
            Ok(kept) => kept,
            Err(never) => match never {},
        }
    }

    /// Like [`Self::query_rows_with`], stopping on Cancel ([`rustgis_data::progress::check`])
    /// before scanning and every [`DRAWN_CHECK_ROWS`] rows.
    pub fn query_rows_with_checked(
        &self,
        dataset: &Dataset,
        env: &rustgis_data::query::Env,
    ) -> rustgis_data::Result<Option<std::sync::Arc<[bool]>>> {
        self.query_rows_looking(dataset, env, rustgis_data::progress::check)
    }

    fn query_rows_looking<E>(
        &self,
        dataset: &Dataset,
        env: &rustgis_data::query::Env,
        look: impl Fn() -> Result<(), E>,
    ) -> Result<Option<std::sync::Arc<[bool]>>, E> {
        look()?;
        let own = std::ptr::eq(dataset, &self.dataset);
        let Some(text) = self.definition_query.as_deref().filter(|q| !q.trim().is_empty()) else {
            if own {
                self.query_mask.clear();
            }
            return Ok(None);
        };
        // The view of a source that applied the whole query exactly holds only its matches: not
        // evaluated again on each row, nor compiled again on each frame (a series page's query is,
        // as the page drawn may not be the one read).
        if own
            && let Some(source) = self.source.as_ref()
            && !rustgis_data::query::reads_series_page(text)
            && source.read_exactly(&dataset.features, text, &dataset.fields)
        {
            self.query_mask.clear();
            return Ok(None);
        }
        // Hide the window's rows while a query by row number is pending or refused: they are
        // numbered for the layer ([`rustgis_data::RowNumbers`]) once it is read. A different
        // dataset passed in by a whole-layer consumer has its own dense order.
        if own
            && dataset.windowed
            && let Some(source) = self.source.as_ref()
            && rustgis_data::query::reads_row_number(text)
            && source.window().and(source.row_order).is_none()
        {
            // A query that doesn't compile hides nothing, as below.
            if rustgis_data::rows::Query::compile(Some(text), dataset).is_err() {
                return Ok(None);
            }
            return Ok(Some(std::sync::Arc::from(vec![false; dataset.features.len()])));
        }
        let run = || -> Result<Option<std::sync::Arc<[bool]>>, E> {
            let Ok(query) = rustgis_data::rows::Query::compile(Some(text), dataset) else { return Ok(None) };
            if !query.is_filtered() {
                return Ok(None);
            }
            let n = dataset.features.len();
            let mut out = Vec::with_capacity(n);
            for row in 0..n {
                if row > 0 && row.is_multiple_of(DRAWN_CHECK_ROWS) {
                    look()?;
                }
                out.push(query.matches(dataset, row, env));
            }
            Ok(Some(out.into()))
        };
        // Its own rows: compile and run once after each change to what the query reads, not each
        // time asked (each frame of the Layers pane, each hit test, each drawing). Another dataset
        // passed in (a whole source) is run as given, so it neither stays nor replaces what the
        // layer kept.
        if own { self.query_mask.try_keeps(text, dataset, env, run) } else { run() }
    }

    /// The rows whose shape's box, in the layer's own coordinates ([`Dataset::coord_crs`]), may
    /// meet `within`: every row whose box does, perhaps some whose box doesn't (rows without a
    /// shape only in a layer of more than 4 billion rows, which gives every row); each once, in
    /// order. Looked up in a grid kept until the rows change (#2032 C2f-6), so a search near an
    /// edit doesn't read every feature.
    pub fn rows_touching(&self, within: &Extent) -> Vec<usize> {
        self.row_boxes.touching(&self.dataset.features, within)
    }

    /// Extent in longitude/latitude.
    pub fn extent(&self) -> Extent {
        match (&self.raster, &self.source) {
            (Some(r), _) => r.drawing_grid().map(|d| d.extent()).unwrap_or(Extent::EMPTY),
            // A streamed layer's whole extent, not just the part read.
            (None, Some(s)) => s.info().map(|i| i.extent).filter(|e| !e.is_empty()).unwrap_or_else(|| self.dataset.lonlat_extent()),
            (None, None) => self.extent_cache.get(&self.dataset, self.geometry_rev),
        }
    }

    /// Its polygon rings whose area is ambiguous ([`source::AmbiguousAreas::from_features_in`]),
    /// kept until its rows, revision or system change. A ring is ambiguous only through both
    /// poles, or as a loop around a pole with no side to read, which spans more than 180° of
    /// longitude, so a layer whose box in longitude/latitude ([`Layer::extent`], kept for a layer
    /// in another system) does neither has none, found without reading its rings
    /// ([`rustgis_geom::extent_may_hold_ambiguous_area`]). Asked here, on whatever thread asks,
    /// only a layer whose box reaches both poles is read: one only wider than 180°, as most world
    /// layers are, is read by the background measure ([`Layer::ambiguous_areas_measure`]), and
    /// until that lands it counts none here, and nothing is kept (#5280). Its own rows:
    /// a streamed layer's counts come from its source. Any layer's: one of mixed shapes can hold
    /// polygons whatever kind it is declared.
    pub fn ambiguous_areas(&self) -> source::AmbiguousAreas {
        let (rev, shapes, len, crs) =
            (self.geometry_rev, self.dataset.features.geometry_key(), self.dataset.features.len(), self.dataset.coord_crs());
        let mut kept = self.areas_cache.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(k) = kept.as_ref()
            && k.shapes.ptr_eq(&shapes)
            && (k.rev, k.len, k.crs) == (rev, len, crs)
        {
            return k.areas;
        }
        let extent = match self.source {
            // Not the source's whole extent: the rows held here are what is counted.
            Some(_) => self.dataset.lonlat_extent(),
            None => self.extent_cache.get(&self.dataset, rev),
        };
        let areas = if rustgis_geom::extent_reaches_both_poles(&extent) {
            source::AmbiguousAreas::from_features_in(&self.dataset.features, crs)
        } else if rustgis_geom::extent_may_hold_ambiguous_area(&extent) {
            // Not kept, so the background measure is offered.
            return source::AmbiguousAreas::default();
        } else {
            source::AmbiguousAreas::default()
        };
        *kept = Some(AreasKept { rev, shapes, len, crs, areas });
        areas
    }

    /// Pending ambiguous-area scan for this layer if its cache is cold, its source does not
    /// already report counts for these features, and no cached extent rules out an ambiguous ring:
    /// one that neither reaches both poles nor spans more than 180° of longitude
    /// ([`rustgis_geom::extent_may_hold_ambiguous_area`], #4381, #5280). Runs in O(1) without scanning rows on the window thread: a layer whose
    /// extent cache is cold is measured on the background worker rather than boxing its rows here.
    /// Returns `None` when [`Layer::ambiguous_areas`] can answer immediately without scanning.
    pub fn ambiguous_areas_measure(&self) -> Option<AreasMeasure> {
        if self.source.as_ref().and_then(|source| source.unavailable_areas(&self.dataset.features)).is_some() {
            return None;
        }
        let (rev, shapes, len, crs) =
            (self.geometry_rev, self.dataset.features.geometry_key(), self.dataset.features.len(), self.dataset.coord_crs());
        if len == 0 {
            return None;
        }
        if let Some(k) = self.areas_cache.0.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
            && k.shapes.ptr_eq(&shapes)
            && (k.rev, k.len, k.crs) == (rev, len, crs)
        {
            return None;
        }
        let cached_extent = match self.source {
            Some(_) => self.dataset.kept_lonlat_extent(),
            None => self.extent_cache.peek(&self.dataset, rev).or_else(|| self.dataset.kept_lonlat_extent()),
        };
        if let Some(extent) = cached_extent
            && !rustgis_geom::extent_may_hold_ambiguous_area(&extent)
        {
            return None;
        }
        // `Features::clone` shares its chunked columns by Arc (0x extra layer copy while unchanged;
        // a concurrent edit copies only the modified 4096-row part of the touched column).
        Some(AreasMeasure { rev, shapes, len, crs, features: self.dataset.features.clone() })
    }

    /// Installs counts produced by [`AreasMeasure::run`] if the layer's geometry has not changed
    /// since the measure was prepared (#4381).
    pub fn keep_ambiguous_areas(&self, measure: &AreasMeasure, areas: source::AmbiguousAreas) -> bool {
        let (rev, shapes, len, crs) =
            (self.geometry_rev, self.dataset.features.geometry_key(), self.dataset.features.len(), self.dataset.coord_crs());
        if !measure.shapes.ptr_eq(&shapes) || (measure.rev, measure.len, measure.crs) != (rev, len, crs) {
            return false;
        }
        let mut kept = self.areas_cache.0.lock().unwrap_or_else(|e| e.into_inner());
        *kept = Some(AreasKept { rev, shapes, len, crs, areas });
        true
    }

    /// Extent in longitude/latitude of the features the definition query lets through (the whole
    /// extent without a query and for rasters). For a layer read in place, whose rows are only
    /// those read, the extent measured for its query ([`Layer::shown_measure`]), else its whole
    /// extent ([`Layer::shown_unmeasured`] says why).
    pub fn shown_extent(&self) -> Extent {
        let Some(query) = self.shown_query() else { return self.extent() };
        if let Some(source) = &self.source {
            return match source.measured_shown(query, &self.dataset.fields) {
                Some(source::Measured::Extent(e)) => e,
                _ => self.extent(),
            };
        }
        let shown = self.visible_rows();
        self.rows_extent(shown.iter().enumerate().filter_map(|(r, v)| v.then_some(r)))
    }

    /// Its definition query, where it narrows what the layer shows: not blank, on a vector layer.
    fn shown_query(&self) -> Option<&str> {
        self.definition_query.as_deref().filter(|q| !q.trim().is_empty() && self.raster.is_none())
    }

    /// For a layer read in place with a definition query, the measure of its features' extent
    /// that [`Layer::shown_extent`] needs, to run on another thread and keep with
    /// [`Layer::keep_shown`]: `None` when it needs none (measured already, nothing read in place,
    /// no query) or its source isn't open.
    pub fn shown_measure(&self) -> Option<source::ShownMeasure> {
        self.source.as_ref()?.shown_measure(self.shown_query()?, &self.dataset.fields)
    }

    /// Keeps what `m`, from [`Layer::shown_measure`], measured, when it measures the layer's
    /// current query and source: whether it did.
    pub fn keep_shown(&mut self, m: &source::ShownMeasure, measured: source::Measured) -> bool {
        let Some(query) = self.shown_query().map(str::to_string) else { return false };
        let fields = &self.dataset.fields;
        self.source.as_mut().is_some_and(|source| source.keep_shown(m, measured, &query, fields))
    }

    /// Forgets what was measured, when `m`, which failed, measures the layer's current query and
    /// source: whether it did.
    pub fn forget_shown(&mut self, m: &source::ShownMeasure) -> bool {
        let Some(query) = self.shown_query().map(str::to_string) else { return false };
        let fields = &self.dataset.fields;
        self.source.as_mut().is_some_and(|source| source.forget_shown(m, &query, fields))
    }

    /// Why [`Layer::shown_extent`] gives the whole extent of a layer read in place, not that of
    /// the features its definition query shows: not measured (its source not open), or
    /// measured and refused. `None` when it gives theirs, or has no query.
    pub fn shown_unmeasured(&self) -> Option<String> {
        let query = self.shown_query()?;
        match self.source.as_ref()?.measured_shown(query, &self.dataset.fields) {
            Some(source::Measured::Extent(_) | source::Measured::Whole) => None,
            Some(source::Measured::Refused(why)) => Some(why),
            None => {
                let source = self.source.as_ref()?;
                Some(match source.shown_refusal(query, &self.dataset.fields) {
                    Some(why) => why.into(),
                    None if source.is_open() => "it wasn't measured".into(),
                    None => "its source isn't open".into(),
                })
            }
        }
    }

    /// Extent in longitude/latitude of its selected features.
    pub fn selection_extent(&self) -> Extent {
        self.rows_extent(self.selection.iter().copied())
    }

    /// Extent in longitude/latitude of the features in `rows` (rows past the last and features
    /// without geometry left out): the box around them in the dataset's own coordinates, converted
    /// ([`Dataset::extent_to_lonlat`]).
    pub fn rows_extent(&self, rows: impl IntoIterator<Item = usize>) -> Extent {
        self.dataset.lonlat_extent_of(rows.into_iter().filter_map(|r| self.dataset.features.geometry(r)))
    }

    /// Whether a map in `flat` holds its features' coordinates as its own map coordinates: a
    /// layer of features held in the system the map is drawn in ([`projection::Flat::direct_system`]),
    /// its rows all at hand (not read in place, nor a raster).
    pub fn in_map_units(&self, flat: &projection::Flat) -> bool {
        self.raster.is_none() && self.source.is_none() && flat.direct_system().is_some_and(|map| map == self.dataset.coord_crs())
    }

    /// Its [`ExtentOf`] extent in the map coordinates of `flat`: on a map in the layer's own
    /// system ([`Layer::in_map_units`]), the box around those features exactly as they are held,
    /// with nothing converted; else its longitude/latitude extent drawn on the map
    /// ([`projection::Flat::extent`]).
    pub fn extent_on(&self, flat: &projection::Flat, of: ExtentOf) -> Extent {
        if self.in_map_units(flat) {
            let boxed = |rows: &mut dyn Iterator<Item = usize>| {
                rows.filter_map(|r| self.dataset.features.row(r)).fold(Extent::EMPTY, |e, f| e.union(&f.extent()))
            };
            return match of {
                ExtentOf::All => self.dataset.extent(),
                ExtentOf::Shown => match self.query_rows(&self.dataset) {
                    Some(shown) => boxed(&mut shown.iter().enumerate().filter_map(|(r, v)| v.then_some(r))),
                    None => self.dataset.extent(),
                },
                ExtentOf::Selected => boxed(&mut self.selection.iter().copied()),
            };
        }
        let lonlat = self.extent_of(of);
        if lonlat.is_empty() { Extent::EMPTY } else { flat.extent(&lonlat) }
    }

    /// Its [`ExtentOf`] extent in longitude/latitude.
    pub fn extent_of(&self, of: ExtentOf) -> Extent {
        match of {
            ExtentOf::All => self.extent(),
            ExtentOf::Shown => self.shown_extent(),
            ExtentOf::Selected => self.selection_extent(),
        }
    }

    pub fn opacity(&self) -> f32 {
        (1.0 - self.transparency / 100.0).clamp(0.0, 1.0)
    }
}

/// Which of a layer's features an extent is around ([`Layer::extent_of`], [`Layer::extent_on`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtentOf {
    /// All of them ([`Layer::extent`]).
    All,
    /// Those its definition query lets through ([`Layer::shown_extent`]).
    Shown,
    /// Its selected ones ([`Layer::selection_extent`]).
    Selected,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Bookmark {
    pub name: String,
    pub camera: Camera,
    /// What the place is, in the user's words (#351).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
}

impl Bookmark {
    pub fn new(name: impl Into<String>, camera: Camera) -> Self {
        Bookmark { name: name.into(), camera, description: String::new() }
    }
}

/// What [`Map::layer_mark`] records.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayerMark {
    ids: Vec<u32>,
    next: u32,
}

/// Feature collections imported together from one OGC service. Children remain ordinary
/// layers, sharing rendering, legends, tables and editing with file imports.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ServiceGroup {
    pub id: u32,
    pub name: String,
    pub url: String,
    pub kind: String,
    /// Plugin-selected service: never adopt a saved login, even without children or after reopen.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub anonymous: bool,
    #[serde(default = "yes")]
    pub expanded: bool,
    pub children: Vec<ServiceChild>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ServiceChild {
    pub layer: u32,
    /// The collection identifier, independent of its display name.
    pub collection: String,
    pub source_url: String,
}

/// The most characters a layer's credit holds, as a tile layer's (`TileLayer::repair`).
pub const MAX_CREDIT: usize = 500;

/// Each of `credits` once, in order, as it was given. Two are one when the credit line, which is a
/// single line, shows them alike.
pub fn distinct_credits<'a>(credits: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let (mut given, mut shown) = (std::collections::HashSet::new(), std::collections::HashSet::new());
    // Many dates of a cube share one text, which is looked at once.
    let distinct = credits.into_iter().filter(|c| given.insert(*c));
    distinct.filter(|c| shown.insert(c.split_whitespace().collect::<Vec<_>>().join(" "))).map(str::to_string).collect()
}

/// The text of `credits` together; `None` for none. It can pass [`MAX_CREDIT`], which bounds a credit
/// typed: cut, it would leave a source out.
pub fn join_credits(credits: &[String]) -> Option<String> {
    (!credits.is_empty()).then(|| credits.join(" | "))
}

/// Most layer groups a map keeps (files are hostile).
pub const MAX_GROUPS: usize = 2000;

/// Most levels layer groups nest (#836): a top-level group is level 1.
pub const MAX_GROUP_DEPTH: usize = 8;

/// Related layers under one name (#413): a collapsible folder in the Layers pane whose
/// visibility, transparency and scale range apply on top of each child's own. Children stay
/// ordinary layers, kept together in the drawing order; a layer belongs to one group at most.
/// A group may sit in another (#836, `parent`): its layers, and its subgroups' at any depth,
/// stay together in the drawing order, and every group above it applies too.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LayerGroup {
    pub id: u32,
    pub name: String,
    #[serde(default = "yes")]
    pub visible: bool,
    #[serde(default = "yes")]
    pub expanded: bool,
    /// 0 = opaque, 100 = invisible: multiplies each child's own opacity.
    #[serde(default)]
    pub transparency: f32,
    /// The children draw only when zoomed in beyond 1:`min_scale`, if set.
    #[serde(default)]
    pub min_scale: Option<f64>,
    /// The children draw only when zoomed out beyond 1:`max_scale`, if set.
    #[serde(default)]
    pub max_scale: Option<f64>,
    /// The children's layer ids (the layers directly in it, not its subgroups').
    #[serde(default)]
    pub children: Vec<u32>,
    /// The group this one is in (#836); `None` at the top level.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<u32>,
    /// For an empty group, the id of the sibling (layer or group) at its level it sits directly
    /// above (#4065); `None` places it at the end of its level. Always `None` while the group
    /// holds layers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<u32>,
}

impl LayerGroup {
    pub fn new(name: impl Into<String>) -> Self {
        LayerGroup {
            id: 0,
            name: name.into(),
            visible: true,
            expanded: true,
            transparency: 0.0,
            min_scale: None,
            max_scale: None,
            children: Vec::new(),
            parent: None,
            before: None,
        }
    }

    /// Whether the group's children may draw at a scale denominator.
    pub fn in_scale_range(&self, scale: f64) -> bool {
        self.min_scale.is_none_or(|m| scale <= m) && self.max_scale.is_none_or(|m| scale >= m)
    }

    pub fn opacity(&self) -> f32 {
        (1.0 - self.transparency / 100.0).clamp(0.0, 1.0)
    }
}

/// An item at one level of the Layers pane's outline (#836, [`Map::outline`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Outline {
    /// A map layer, by id.
    Layer(u32),
    /// A layer group, by id.
    Group(u32),
}

impl Outline {
    /// The layer or group id of this outline item.
    pub fn id(self) -> u32 {
        match self {
            Outline::Layer(id) | Outline::Group(id) => id,
        }
    }
}

/// Counts of invalid group references repaired by [`Map::tidy_groups`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GroupTidy {
    /// Invalid parent links removed (moved to the top level).
    pub parents: usize,
    /// Invalid `before` anchors removed on empty groups (moved to the end of their level).
    pub anchors: usize,
}

/// Outline state captured before a mutation so [`Map::reconcile_group_anchors`] can keep emptied
/// groups in place and advance anchors whose target left the level (#4065).
struct GroupOutlineSnapshot {
    /// For each group id: whether it held at least one layer before the mutation.
    non_empty: std::collections::HashSet<u32>,
    /// The outline of each level that had at least one group before the mutation.
    outlines: std::collections::HashMap<Option<u32>, Vec<Outline>>,
}

/// Where a layer (or non-empty group) joining an anchored empty group lands in `Map::layers`.
enum AnchorPos {
    /// The moving item itself was the anchor: keep its current layer index.
    KeepFrom,
    /// Insert immediately before this existing layer id.
    BeforeLayer(u32),
    /// The anchor chain ended at a trailing unanchored empty group at this parent level (`None`:
    /// top level), so place at the end of that level rather than keeping the source index.
    EndOfLevel(Option<u32>),
}

/// Inserts empty groups anchored via `before` ahead of their target siblings in O(n) time,
/// preserving storage order among groups sharing a target and falling back to the end for
/// missing targets or cycles (#4065).
fn place_anchored_groups(base: Vec<Outline>, anchored: Vec<(u32, u32)>) -> Vec<Outline> {
    use std::collections::{HashMap, HashSet};
    if anchored.is_empty() {
        return base;
    }
    let mut by_target: HashMap<u32, Vec<u32>> = HashMap::new();
    for &(gid, target) in &anchored {
        by_target.entry(target).or_default().push(gid);
    }
    let mut out = Vec::with_capacity(base.len() + anchored.len());
    let mut emitted: HashSet<u32> = HashSet::with_capacity(anchored.len());
    let mut stack: Vec<(Outline, bool)> = Vec::new();
    for item in base {
        stack.push((item, false));
        while let Some((cur, ready)) = stack.pop() {
            if ready {
                out.push(cur);
                continue;
            }
            stack.push((cur, true));
            if let Some(deps) = by_target.get(&cur.id()) {
                for &gid in deps.iter().rev() {
                    if emitted.insert(gid) {
                        stack.push((Outline::Group(gid), false));
                    }
                }
            }
        }
    }
    for (gid, _) in anchored {
        if !emitted.contains(&gid) {
            out.push(Outline::Group(gid));
        }
    }
    out
}

/// Reorders the slots in `groups` occupied by empty groups matching `rank` so ties in `before`
/// preserve their prior outline order instead of falling back to arbitrary storage order (#4065).
fn reorder_groups_by_rank<K: Ord>(groups: &mut [LayerGroup], rank: &std::collections::HashMap<u32, K>) {
    let slots: Vec<usize> = groups.iter().enumerate().filter(|(_, g)| rank.contains_key(&g.id)).map(|(i, _)| i).collect();
    if slots.len() <= 1 {
        return;
    }
    let mut order: Vec<usize> = slots.clone();
    order.sort_by(|&a, &b| {
        let ka = groups.get(a).and_then(|g| rank.get(&g.id));
        let kb = groups.get(b).and_then(|g| rank.get(&g.id));
        ka.cmp(&kb)
    });
    if order == slots {
        return;
    }
    let cloned: Vec<LayerGroup> = order.iter().filter_map(|&i| groups.get(i).cloned()).collect();
    for (slot, group) in slots.into_iter().zip(cloned) {
        if let Some(dest) = groups.get_mut(slot) {
            *dest = group;
        }
    }
}

/// Clears the cycle-closing `before` anchor on each cycle among `groups`'s empty-group anchors,
/// leaving groups that only lead into a cycle intact (#4065). Follows only same-parent
/// group-to-group edges so a layer anchor whose id matches a group in another parent cannot form a
/// false loop. Runs in O(groups) time and returns how many anchors were cleared.
pub fn break_group_anchor_cycles(groups: &mut [LayerGroup]) -> usize {
    use std::collections::{HashMap, HashSet};
    let parent_of: HashMap<u32, Option<u32>> = groups.iter().map(|g| (g.id, g.parent)).collect();
    let before_map: HashMap<u32, Option<u32>> =
        groups.iter().map(|g| (g.id, g.before.filter(|t| parent_of.get(t).copied() == Some(g.parent)))).collect();
    let mut done: HashSet<u32> = HashSet::with_capacity(groups.len());
    let mut cut: HashSet<u32> = HashSet::new();
    for g in groups.iter() {
        let Some(first) = before_map.get(&g.id).copied().flatten() else { continue };
        if done.contains(&g.id) {
            continue;
        }
        let mut in_path: HashSet<u32> = HashSet::from([g.id]);
        let mut prev = g.id;
        let mut next = Some(first);
        while let Some(target) = next {
            if done.contains(&target) {
                break;
            }
            if !in_path.insert(target) {
                // `prev` closes the cycle: clear its anchor so groups leading into the loop keep theirs.
                cut.insert(prev);
                break;
            }
            prev = target;
            next = before_map.get(&target).copied().flatten();
        }
        done.extend(in_path);
    }
    if cut.is_empty() {
        return 0;
    }
    let mut cleared = 0;
    for g in groups.iter_mut() {
        if cut.contains(&g.id) && g.before.is_some() {
            g.before = None;
            cleared += 1;
        }
    }
    cleared
}

/// An entry in the drawing order of all a map's layers ([`Map::stack`]), by index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Drawn {
    /// A map layer: `Map::layers[i]`.
    Layer(usize),
    /// A web tile layer: `Map::tiles[i]`.
    Tile(usize),
}

/// A map: an ordered list of layers (index 0 draws on top), a basemap and a camera.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Map {
    pub name: String,
    /// The home project's offline area this map edits, independent of the tab title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offline_area_id: Option<String>,
    #[serde(with = "raster::shared_files")]
    pub layers: Vec<Layer>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub service_groups: Vec<ServiceGroup>,
    /// Layer groups (#413).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<LayerGroup>,
    pub basemap: Basemap,
    /// The blank basemap's paper (#2532): its colour where a blank map would draw white, so a
    /// map frame can sit on a coloured page. Drawn opaque ([`Map::blank_paper`]); only kept with
    /// [`Basemap::Blank`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paper: Option<Rgba>,
    /// Web tile basemaps and overlays (index 0 on top), each drawn over the map layer it names
    /// (`TileLayer::over`), or under all of them; see [`Map::stack`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tiles: Vec<TileLayer>,
    pub camera: Camera,
    #[serde(default)]
    pub bookmarks: Vec<Bookmark>,
    /// Saved sets of visible layers and groups (#4887).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub themes: Vec<MapTheme>,
    #[serde(default = "yes")]
    pub graticule: bool,
    /// What the graticule draws: latitudes and longitudes, a measured grid, the UTM zones or MGRS.
    #[serde(default, skip_serializing_if = "graticule::GraticuleType::is_degrees")]
    pub graticule_type: graticule::GraticuleType,
    /// A measured graticule's coordinate system (`EPSG:2056`, WKT or a PROJ string): none is the
    /// map's own when it is projected, else the UTM zone (WGS 84) at the view's centre.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graticule_crs: Option<String>,
    /// The graticule's lines drawn over the map's layers and web tile layers (just under the
    /// labels), rather than with the basemap under them, where filled layers hide them.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub graticule_on_top: bool,
    /// The graticule's color (with its opacity): none is the basemap palette's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graticule_color: Option<Rgba>,
    /// Flat map or 3D globe.
    #[serde(default)]
    pub projection: Projection,
    /// Which layers a click identifies.
    #[serde(default)]
    pub popup_mode: PopupMode,
    /// Map-wide label display switches.
    #[serde(default)]
    pub label_display: LabelDisplay,
    /// The labels placed when labels were locked, each with the place it took: only they are
    /// drawn while the lock holds, there, wherever the map moves. Filled by the renderer.
    #[serde(skip)]
    pub label_lock: Option<Vec<(LabelKey, LockedPlace)>>,
    /// Geographic anchors of locked non-repeated line labels, and of polygon labels trying other
    /// places, inside or round their polygon. Render cache only, never saved.
    #[serde(skip)]
    pub label_lock_line_anchors: std::collections::HashMap<LabelKey, Coord>,
    /// Relationships, snapping, topology rules and edit settings.
    #[serde(default)]
    pub editing: design::MapEditing,
    /// A layer shown only left of a divider (0–1 across the view): the swipe comparison.
    #[serde(default)]
    pub swipe: Option<(u32, f64)>,
    /// Effects, colour vision, drawing mode, clipping and navigation aids.
    #[serde(default)]
    pub view: view::ViewSettings,
    /// The map's thumbnail (base64 PNG).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail: Option<String>,
    /// Animation keyframes: views the animation moves through.
    #[serde(default)]
    pub animation: Vec<view::Keyframe>,
    /// The time slider, when it is on: bound layers show only what falls in its window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time: Option<time::TimeSlider>,
    /// The celestial body the map is on (a [`rustgis_geom::Body`] id): its size sets the ground
    /// distances, areas and scale (#223).
    #[serde(default = "earth", skip_serializing_if = "is_earth")]
    pub body: String,
    #[serde(default)]
    next_layer_id: u32,
    /// Process-local identity, kept by undo snapshots but never stored in a project.
    #[serde(skip, default = "next_layer_instance")]
    instance_id: u64,
    /// The live identity of each group and service group added, by id: Undo gives a removed one's
    /// id to the next one made. Kept and stored as `instance_id` is.
    #[serde(skip)]
    group_instances: std::collections::BTreeMap<u32, u64>,
    /// This copy draws what its layers hold: the map it was copied from reads for it
    /// ([`Map::leave_reads`]).
    #[serde(skip)]
    reads_left: bool,
    /// What the frames of a page being drawn call it, when it is a copy showing a map theme
    /// ([`Map::is_called`]). None for the project's own maps.
    #[serde(skip)]
    drawn_as: Option<String>,
}

fn earth() -> String {
    rustgis_geom::body::EARTH.id.to_string()
}

/// Only the Earth's own id is left out of a saved map: an id this build doesn't know (a newer
/// version's body) is kept, though the map is drawn on the Earth meanwhile.
fn is_earth(id: &str) -> bool {
    id == rustgis_geom::body::EARTH.id
}

/// Which layers a click in the map identifies.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PopupMode {
    /// The topmost feature under the pointer.
    #[default]
    Topmost,
    /// Every visible layer's feature under the pointer.
    Visible,
    /// Every selectable layer's features under the pointer.
    Selectable,
    /// Only the layer selected in the Layers pane.
    SelectedInContents,
    /// No pop-ups.
    None,
}

impl PopupMode {
    pub const ALL: [PopupMode; 5] =
        [PopupMode::Topmost, PopupMode::Visible, PopupMode::Selectable, PopupMode::SelectedInContents, PopupMode::None];
    pub fn code(self) -> &'static str {
        match self {
            PopupMode::Topmost => "topmost",
            PopupMode::Visible => "visible",
            PopupMode::Selectable => "selectable",
            PopupMode::SelectedInContents => "selectedInContents",
            PopupMode::None => "none",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            PopupMode::Topmost => "Topmost Layer",
            PopupMode::Visible => "Visible Layers",
            PopupMode::Selectable => "Selectable Layers",
            PopupMode::SelectedInContents => "Selected in Layers",
            PopupMode::None => "No Pop-ups",
        }
    }
    pub fn from_code(s: &str) -> Option<PopupMode> {
        PopupMode::ALL.into_iter().find(|m| m.code().eq_ignore_ascii_case(s.trim()))
    }
}

/// Map-wide label switches.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabelDisplay {
    /// No labels are drawn (faster navigation).
    #[serde(default)]
    pub paused: bool,
    /// The labelled features stay fixed as the map moves.
    #[serde(default)]
    pub locked: bool,
    /// Labels that didn't fit are drawn too, in red.
    #[serde(default)]
    pub show_unplaced: bool,
}

impl Map {
    /// Whether saving this map serializes a [`rustgis_data::raster::Crs`] for which `pred` holds
    /// (such as [`rustgis_data::raster::Crs::needs_wkt`], one requiring `crs-wkt`).
    /// Exhaustively destructured so any new `Crs`-bearing field forces an explicit decision.
    pub fn any_saved_crs(&self, pred: impl Fn(rustgis_data::raster::Crs) -> bool + Copy) -> bool {
        let Self {
            name: _,
            offline_area_id: _,
            layers,
            service_groups: _,
            groups: _,
            basemap: _,
            paper: _,
            tiles: _,
            camera: _,
            bookmarks: _,
            themes: _,
            graticule: _,
            graticule_type: _,
            graticule_crs: _,
            graticule_on_top: _,
            graticule_color: _,
            projection: _,
            popup_mode: _,
            label_display: _,
            label_lock: _,
            label_lock_line_anchors: _,
            editing: _,
            swipe: _,
            view: _,
            thumbnail: _,
            animation: _,
            time: _,
            body: _,
            next_layer_id: _,
            instance_id: _,
            group_instances: _,
            reads_left: _,
            drawn_as: _,
        } = self;
        layers.iter().any(|l| l.any_saved_crs(pred))
    }

    /// All local linked files and record-only provenance in serialization order.
    pub fn file_paths_mut(&mut self) -> Vec<(&mut String, bool)> {
        let mut paths = Vec::new();
        for tile in &mut self.tiles {
            if tile.local_file().is_some() {
                paths.push((&mut tile.url, false));
            }
        }
        for layer in &mut self.layers {
            paths.extend(layer.file_paths_mut());
        }
        paths
    }

    pub fn new(name: impl Into<String>) -> Self {
        Map {
            name: name.into(),
            offline_area_id: None,
            layers: Vec::new(),
            service_groups: Vec::new(),
            groups: Vec::new(),
            basemap: Basemap::Paper,
            paper: None,
            tiles: Vec::new(),
            camera: Camera::world(),
            bookmarks: Vec::new(),
            themes: Vec::new(),
            graticule: true,
            graticule_type: graticule::GraticuleType::Degrees,
            graticule_crs: None,
            graticule_on_top: false,
            graticule_color: None,
            projection: Projection::WebMercator,
            popup_mode: PopupMode::Topmost,
            label_display: LabelDisplay::default(),
            label_lock: None,
            label_lock_line_anchors: Default::default(),
            editing: design::MapEditing::default(),
            swipe: None,
            view: view::ViewSettings::default(),
            thumbnail: None,
            animation: Vec::new(),
            time: None,
            body: earth(),
            next_layer_id: 1,
            instance_id: next_layer_instance(),
            group_instances: Default::default(),
            reads_left: false,
            drawn_as: None,
        }
    }

    /// A copy to draw elsewhere (exports, label placement, reports and other outputs on their own
    /// copy): its layers keep this map's identities, and [`Map::detach_output`] leaves reads under
    /// way to this map, forgets read notes already said, and
    /// reads its sources anew when it is first synced for an output (`block`).
    pub fn detached(&self) -> Map {
        let mut copy = self.clone();
        copy.detach_output();
        copy
    }

    /// [`Map::detach_reads`] for a copy an output is drawn on: its layers say again what their reads
    /// lose, whatever the map's own have said, as each output reports its own losses. A window an
    /// earlier output left on the map isn't drawn from: its losses were that output's.
    pub fn detach_output(&mut self) {
        self.detach_reads();
        for source in self.layers.iter_mut().filter_map(|l| l.source.as_mut()) {
            source.forget_read_notes();
            source.full_read = false;
        }
    }

    /// [`Map::detached`] for a map that is already a copy: its streamed layers leave a read under
    /// way to the map it was copied from.
    pub fn detach_reads(&mut self) {
        for source in self.layers.iter_mut().filter_map(|l| l.source.as_mut()) {
            source.detach_read();
        }
        // What the copy draws is marked anew ([`Layer::unplaced_drawn`]).
        for l in &mut self.layers {
            l.drawn = DrawnBy::default();
        }
    }

    /// Makes this copy leave its streamed layers' and rasters' reads to the map it was copied from,
    /// which took in and started what the view needs before copying: syncing the copy does nothing.
    /// The two share each read under way, so a copy that took one would lose it to the map, and one
    /// it started nobody else would see. Unlike [`Map::detach_reads`], the render caches stay shared.
    pub fn leave_reads(&mut self) {
        self.reads_left = true;
    }

    /// Identifies this live map, whatever its name or place among the project's maps.
    pub fn instance_id(&self) -> u64 {
        self.instance_id
    }

    /// Starts a distinct live map after copying one. Undo snapshots keep the original identity.
    pub fn renew_instance_id(&mut self) {
        self.instance_id = next_layer_instance();
    }

    /// The live identity of each group and service group added to this map, by id.
    pub fn group_instances(&self) -> &std::collections::BTreeMap<u32, u64> {
        &self.group_instances
    }

    /// Every address the map keeps to read its data again (service groups and their layers'
    /// sources, tile layers and their dated, feature-info and legend addresses, terrain tiles,
    /// layers' dataset, streamed and raster sources, time-following Zarr stores). Local paths come too.
    pub fn addresses_mut(&mut self) -> Vec<&mut String> {
        let mut addresses = Vec::new();
        for group in &mut self.service_groups {
            addresses.push(&mut group.url);
            for child in &mut group.children {
                addresses.push(&mut child.source_url);
            }
        }
        for tile in &mut self.tiles {
            addresses.push(&mut tile.url);
            if let Some(url) = &mut tile.time_url {
                addresses.push(url);
            }
            for (_, url) in &mut tile.time_urls {
                addresses.push(url);
            }
            if let Some(info) = &mut tile.feature_info {
                addresses.push(&mut info.url);
            }
            // (A legend's address is built from the service's, its key or password included.)
            for legend in &mut tile.legends {
                addresses.push(&mut legend.url);
            }
        }
        if let Some(view::Terrain { source: view::TerrainSource::Tiles { url, .. }, .. }) = &mut self.view.terrain {
            addresses.push(url);
        }
        for layer in &mut self.layers {
            addresses.extend(layer.addresses_mut());
        }
        addresses
    }

    /// A nonzero id no layer, service group or layer group has: past the highest in use, or (when ids reach
    /// `u32::MAX`, as a project file may have them) the lowest free one.
    fn next_id(&mut self) -> u32 {
        // A theme's ids too, so a new layer never takes a removed one's place in it (#4887).
        let themed = || self.themes.iter().flat_map(|t| t.layers.iter().chain(&t.groups)).map(|e| e.id);
        let used = || {
            let layers = self.layers.iter().map(|l| l.id).chain(self.service_groups.iter().map(|g| g.id));
            layers.chain(self.groups.iter().map(|g| g.id)).chain(themed())
        };
        let preferred = self.next_layer_id.max(used().max().unwrap_or(0).saturating_add(1));
        let id = if preferred != 0 && !used().any(|id| id == preferred) {
            preferred
        } else {
            let taken: std::collections::HashSet<u32> = used().collect();
            // Among the first `taken.len() + 1` nonzero ids one is free.
            (1..=u32::MAX).take(taken.len().saturating_add(1)).find(|id| !taken.contains(id)).unwrap_or(1)
        };
        self.next_layer_id = id.saturating_add(1);
        id
    }

    /// Applies the time slider: bound layers keep the features in its window (all of them when it
    /// is off), and tile layers with a dated URL show the current step's tiles.
    pub fn apply_time(&mut self) {
        if let Some(t) = self.time.as_mut() {
            t.normalize();
        }
        let window = self.time.as_ref().map(time::TimeSlider::window);
        for l in &mut self.layers {
            let Layer { time, dataset, .. } = l;
            if let Some(b) = time.as_mut() {
                b.apply(dataset, window);
            }
        }
        for t in &mut self.tiles {
            t.apply_time(self.time.as_ref());
        }
    }

    pub fn add_service_group(&mut self, mut group: ServiceGroup) -> u32 {
        group.id = self.next_id();
        let id = group.id;
        self.group_instances.insert(id, next_layer_instance());
        self.service_groups.push(group);
        id
    }

    /// Adds a layer group (its children are taken from any other group and gathered together,
    /// in its parent when it has one); returns its id. A parent that's missing, or with no room
    /// for another level, is dropped.
    pub fn add_group(&mut self, mut group: LayerGroup) -> u32 {
        let has_children = !group.children.is_empty();
        let snap = has_children.then(|| self.snapshot_group_outlines());
        group.id = self.next_id();
        let id = group.id;
        self.group_instances.insert(id, next_layer_instance());
        if group.parent.is_some_and(|p| self.group(p).is_none() || self.group_depth(p) >= MAX_GROUP_DEPTH) {
            group.parent = None;
        }
        let parent = group.parent;
        if has_children {
            group.before = None;
            self.settle_tiles();
            for g in &mut self.groups {
                g.children.retain(|c| !group.children.contains(c));
            }
            let mut inside = vec![id];
            inside.extend(self.chain_ids(group.parent));
            for c in &group.children {
                self.lift_out(&[*c], &inside);
            }
        } else if let Some(target) = group.before {
            let valid = target != id
                && (self.layer_index(target).is_some_and(|_| self.group_of(target).map(|g| g.id) == parent)
                    || self.group(target).is_some_and(|tg| tg.parent == parent));
            if !valid {
                group.before = None;
            }
        }
        self.groups.push(group);
        if let Some(snap) = snap {
            self.gather_chain(id);
            self.reconcile_group_anchors(&snap, Some((parent, id)));
            self.settle_tiles();
        }
        id
    }

    /// Moves layers that sit together inside a group they aren't in (`inside`: the groups they
    /// are in, innermost first) to just above that group, so its layers stay together.
    fn lift_out(&mut self, ids: &[u32], inside: &[u32]) {
        let Some(first) = self.layers.iter().position(|l| ids.contains(&l.id)) else { return };
        let order: Vec<u32> = self.layers.iter().map(|l| l.id).filter(|id| !ids.contains(id)).collect();
        let mut at = first.min(order.len());
        while at > 0 && self.splits_between(order.get(at - 1).copied(), order.get(at).copied(), inside) {
            at -= 1;
        }
        if at != first {
            // Moving: the tile layers drawn over them keep their place.
            self.release_tiles(ids);
            let (members, rest): (Vec<Layer>, Vec<Layer>) = std::mem::take(&mut self.layers).into_iter().partition(|l| ids.contains(&l.id));
            self.layers = rest;
            let tail = self.layers.split_off(at.min(self.layers.len()));
            self.layers.extend(members);
            self.layers.extend(tail);
        }
    }

    pub fn group(&self, id: u32) -> Option<&LayerGroup> {
        self.groups.iter().find(|g| g.id == id)
    }

    /// The layer group a layer is directly in, if any.
    pub fn group_of(&self, layer: u32) -> Option<&LayerGroup> {
        self.groups.iter().find(|g| g.children.contains(&layer))
    }

    /// A group and the groups holding it, innermost first: at most [`MAX_GROUP_DEPTH`], ending at
    /// a parent that's missing or already listed (a loop, as a project file may have).
    pub fn group_chain(&self, group: u32) -> Vec<&LayerGroup> {
        let mut out: Vec<&LayerGroup> = Vec::new();
        let mut next = Some(group);
        while let Some(id) = next {
            if out.len() >= MAX_GROUP_DEPTH || out.iter().any(|g| g.id == id) {
                break;
            }
            let Some(g) = self.group(id) else { break };
            out.push(g);
            next = g.parent;
        }
        out
    }

    /// The groups a layer is in, its own first (none outside a group).
    pub fn groups_of(&self, layer: u32) -> Vec<&LayerGroup> {
        self.group_of(layer).map_or_else(Vec::new, |g| self.group_chain(g.id))
    }

    /// The ids of a group's chain ([`Map::group_chain`]); none for `None`.
    fn chain_ids(&self, group: Option<u32>) -> Vec<u32> {
        group.map_or_else(Vec::new, |g| self.group_chain(g).iter().map(|g| g.id).collect())
    }

    /// How many levels deep a group is: 1 at the top level.
    pub fn group_depth(&self, group: u32) -> usize {
        self.group_chain(group).len()
    }

    /// Whether a layer is in a group, directly or in one of its subgroups.
    pub fn layer_in(&self, layer: u32, group: u32) -> bool {
        self.groups_of(layer).iter().any(|g| g.id == group)
    }

    /// Each group's chain of ids, itself first: for loops over many layers or groups.
    fn chains(&self) -> std::collections::HashMap<u32, Vec<u32>> {
        let parent: std::collections::HashMap<u32, Option<u32>> = self.groups.iter().map(|g| (g.id, g.parent)).collect();
        self.groups
            .iter()
            .map(|g| {
                let mut chain = vec![g.id];
                let mut next = g.parent;
                while let Some(p) = next {
                    if chain.len() >= MAX_GROUP_DEPTH || chain.contains(&p) {
                        break;
                    }
                    let Some(up) = parent.get(&p) else { break };
                    chain.push(p);
                    next = *up;
                }
                (g.id, chain)
            })
            .collect()
    }

    /// Each grouped layer's chain of groups, its own first (the first group listing it, as
    /// [`Map::group_of`] finds it).
    fn layer_chains(&self) -> std::collections::HashMap<u32, Vec<u32>> {
        let chains = self.chains();
        let mut out = std::collections::HashMap::new();
        for g in &self.groups {
            let Some(c) = chains.get(&g.id) else { continue };
            for l in &g.children {
                out.entry(*l).or_insert_with(|| c.clone());
            }
        }
        out
    }

    /// The layers in a group and its subgroups at any depth, in drawing order.
    pub fn group_layers(&self, group: u32) -> Vec<u32> {
        let chains = self.layer_chains();
        self.layers.iter().map(|l| l.id).filter(|id| chains.get(id).is_some_and(|c| c.contains(&group))).collect()
    }

    /// A group's subgroups at any depth (not itself).
    pub fn subgroups(&self, group: u32) -> Vec<u32> {
        let chains = self.chains();
        self.groups.iter().map(|g| g.id).filter(|id| *id != group && chains.get(id).is_some_and(|c| c.contains(&group))).collect()
    }

    /// How many levels a group and its subgroups take: 1 without subgroups.
    fn group_height(&self, group: u32) -> usize {
        self.chains().values().filter_map(|c| c.iter().position(|g| *g == group)).max().map_or(1, |p| p + 1)
    }

    /// The layers and groups directly in `parent` (`None`: the top level), as the Layers pane
    /// lists them: in drawing order, top first, with empty groups at their `before` anchor (or at
    /// the end of their level when unanchored or anchored to a missing sibling).
    pub fn outline(&self, parent: Option<u32>) -> Vec<Outline> {
        let chains = self.layer_chains();
        let mut base: Vec<Outline> = Vec::new();
        let mut seen: std::collections::HashSet<Outline> = std::collections::HashSet::new();
        for l in &self.layers {
            let chain = chains.get(&l.id).map_or(&[][..], Vec::as_slice);
            let item = match parent {
                None => chain.last().map_or(Outline::Layer(l.id), |g| Outline::Group(*g)),
                Some(p) => match chain.iter().position(|g| *g == p) {
                    Some(0) => Outline::Layer(l.id),
                    Some(k) => match chain.get(k - 1) {
                        Some(g) => Outline::Group(*g),
                        None => continue,
                    },
                    None => continue,
                },
            };
            if seen.insert(item) {
                base.push(item);
            }
        }
        let tops = self.chains();
        let mut anchored: Vec<(u32, u32)> = Vec::new();
        for g in &self.groups {
            // At the top level, a group whose chain ends at it (a missing parent leaves it there).
            let here = match parent {
                None => tops.get(&g.id).and_then(|c| c.last()) == Some(&g.id),
                Some(p) => g.parent == Some(p) && g.id != p,
            };
            if here && seen.insert(Outline::Group(g.id)) {
                match g.before {
                    Some(target) => anchored.push((g.id, target)),
                    None => base.push(Outline::Group(g.id)),
                }
            }
        }
        place_anchored_groups(base, anchored)
    }

    /// The direct outline item id at `parent` that holds `layer` (the layer itself or its
    /// ancestor group directly in `parent`).
    fn outline_item_of(&self, layer: u32, parent: Option<u32>) -> Option<u32> {
        let chain = self.groups_of(layer);
        match parent {
            None => Some(chain.last().map_or(layer, |g| g.id)),
            Some(p) => match chain.iter().position(|g| g.id == p) {
                Some(0) => Some(layer),
                Some(k) => chain.get(k - 1).map(|g| g.id),
                None => None,
            },
        }
    }

    /// Captures group emptiness and per-level outlines in one pass over layers and groups for
    /// [`Map::reconcile_group_anchors`].
    fn snapshot_group_outlines(&self) -> GroupOutlineSnapshot {
        use std::collections::{HashMap, HashSet};
        if self.groups.is_empty() {
            return GroupOutlineSnapshot { non_empty: HashSet::new(), outlines: HashMap::new() };
        }
        let chains = self.layer_chains();
        let tops = self.chains();
        let mut non_empty: HashSet<u32> = HashSet::new();
        for chain in chains.values() {
            non_empty.extend(chain.iter().copied());
        }
        let ids: HashSet<u32> = self.groups.iter().map(|g| g.id).collect();
        let mut levels: HashSet<Option<u32>> = HashSet::new();
        for g in &self.groups {
            levels.insert(g.parent.filter(|p| *p != g.id && ids.contains(p)));
        }
        let mut bases: HashMap<Option<u32>, Vec<Outline>> = HashMap::with_capacity(levels.len());
        let mut seen_by_level: HashMap<Option<u32>, HashSet<Outline>> = HashMap::with_capacity(levels.len());
        for l in &self.layers {
            let chain = chains.get(&l.id).map_or(&[][..], Vec::as_slice);
            if levels.contains(&None) {
                let item = chain.last().map_or(Outline::Layer(l.id), |g| Outline::Group(*g));
                if seen_by_level.entry(None).or_default().insert(item) {
                    bases.entry(None).or_default().push(item);
                }
            }
            for (k, &p) in chain.iter().enumerate() {
                if levels.contains(&Some(p)) {
                    let item = if k == 0 {
                        Outline::Layer(l.id)
                    } else if let Some(&child) = chain.get(k - 1) {
                        Outline::Group(child)
                    } else {
                        continue;
                    };
                    if seen_by_level.entry(Some(p)).or_default().insert(item) {
                        bases.entry(Some(p)).or_default().push(item);
                    }
                }
            }
        }
        let mut anchored_by_level: HashMap<Option<u32>, Vec<(u32, u32)>> = HashMap::new();
        for g in &self.groups {
            let level = if tops.get(&g.id).and_then(|c| c.last()) == Some(&g.id) {
                None
            } else {
                g.parent.filter(|p| *p != g.id && ids.contains(p))
            };
            if !levels.contains(&level) {
                continue;
            }
            if seen_by_level.entry(level).or_default().insert(Outline::Group(g.id)) {
                match g.before {
                    Some(target) => anchored_by_level.entry(level).or_default().push((g.id, target)),
                    None => bases.entry(level).or_default().push(Outline::Group(g.id)),
                }
            }
        }
        let mut outlines: HashMap<Option<u32>, Vec<Outline>> = HashMap::with_capacity(levels.len());
        for level in levels {
            let base = bases.remove(&level).unwrap_or_default();
            let anchored = anchored_by_level.remove(&level).unwrap_or_default();
            outlines.insert(level, place_anchored_groups(base, anchored));
        }
        GroupOutlineSnapshot { non_empty, outlines }
    }

    /// Where layers `moving` joining an empty group `group` should land in `self.layers` to
    /// preserve `group`'s (or its outermost empty ancestor's) `before` anchor.
    fn anchor_target_layer(&self, group: u32, moving: &[u32]) -> Option<AnchorPos> {
        let mut top = group;
        for id in self.chain_ids(Some(group)) {
            if self.group_layers(id).is_empty() {
                top = id;
            } else {
                break;
            }
        }
        let top_group = self.group(top)?;
        let top_parent = top_group.parent;
        let mut next = top_group.before;
        let mut seen = std::collections::HashSet::from([top]);
        while let Some(target) = next {
            if !seen.insert(target) {
                return None;
            }
            if moving.contains(&target) {
                return Some(AnchorPos::KeepFrom);
            }
            if self.layer_index(target).is_some() {
                return Some(AnchorPos::BeforeLayer(target));
            }
            let tg = self.group(target)?;
            let members = self.group_layers(target);
            if !members.is_empty() {
                if members.iter().all(|id| moving.contains(id)) {
                    return Some(AnchorPos::KeepFrom);
                }
                return members.into_iter().find(|id| !moving.contains(id)).map(AnchorPos::BeforeLayer);
            }
            match tg.before {
                Some(b) => next = Some(b),
                None => return Some(AnchorPos::EndOfLevel(top_parent)),
            }
        }
        None
    }

    /// Updates every group's `before` anchor after a mutation that may have emptied groups,
    /// populated groups, or moved/removed items at a level (#4065).
    ///
    /// `moved`: `Some((level, item_id))` when `item_id` (a layer or group) was moved or added
    /// directly at `level`, so a group at `level` that just became empty right above `item_id`
    /// anchors to `item_id`. For example, outdenting `Lakes` from `G1 > [Cities, G2 > [Lakes]]`
    /// moves `Lakes` directly into `G1` right where `G2` sat (just before whatever followed `G2`),
    /// so `G2` anchors to `Lakes` and the outline stays `[Cities, G2, Lakes]`.
    fn reconcile_group_anchors(&mut self, snap: &GroupOutlineSnapshot, moved: Option<(Option<u32>, u32)>) {
        use std::collections::{HashMap, HashSet};
        if self.groups.is_empty() {
            return;
        }
        let chains = self.layer_chains();
        let mut non_empty: HashSet<u32> = HashSet::new();
        for chain in chains.values() {
            non_empty.extend(chain.iter().copied());
        }
        let ids: HashSet<u32> = self.groups.iter().map(|g| g.id).collect();
        let level_of_group = |g: &LayerGroup| g.parent.filter(|p| *p != g.id && ids.contains(p));
        let mut direct_at: HashMap<Option<u32>, HashSet<u32>> = HashMap::new();
        for l in &self.layers {
            let level = chains.get(&l.id).and_then(|c| c.first().copied());
            direct_at.entry(level).or_default().insert(l.id);
        }
        for g in &self.groups {
            let level = level_of_group(g);
            direct_at.entry(level).or_default().insert(g.id);
        }
        let non_empty_outline = |level: Option<u32>| -> Vec<u32> {
            let mut out = Vec::new();
            let mut seen = HashSet::new();
            for l in &self.layers {
                let chain = chains.get(&l.id).map_or(&[][..], Vec::as_slice);
                let id = match level {
                    None => chain.last().copied().unwrap_or(l.id),
                    Some(p) => match chain.iter().position(|g| *g == p) {
                        Some(0) => l.id,
                        Some(k) => match chain.get(k - 1) {
                            Some(g) => *g,
                            None => continue,
                        },
                        None => continue,
                    },
                };
                if seen.insert(id) {
                    out.push(id);
                }
            }
            out
        };
        let mut ne_cache: HashMap<Option<u32>, Vec<u32>> = HashMap::new();
        let orig_before: Vec<Option<u32>> = self.groups.iter().map(|g| g.before).collect();
        let mut updates: Vec<(usize, Option<u32>)> = Vec::new();
        let mut populated_anchors: Vec<(Option<u32>, u32, u32)> = Vec::new();
        let mut changed_levels: HashSet<Option<u32>> = HashSet::new();
        for (idx, g) in self.groups.iter().enumerate() {
            let level = level_of_group(g);
            if non_empty.contains(&g.id) {
                if let Some(old_target) = g.before {
                    if !snap.non_empty.contains(&g.id) {
                        populated_anchors.push((level, g.id, old_target));
                    }
                    updates.push((idx, None));
                }
                continue;
            }
            let at_level = direct_at.get(&level);
            let is_here = |id: u32| id != g.id && at_level.is_some_and(|s| s.contains(&id));
            if snap.non_empty.contains(&g.id) {
                let old_list = snap.outlines.get(&level).map_or(&[][..], Vec::as_slice);
                let pos = old_list.iter().position(|item| *item == Outline::Group(g.id));
                let next_sibling =
                    pos.and_then(|p| old_list.get(p + 1..)).and_then(|rest| rest.iter().map(|item| item.id()).find(|id| is_here(*id)));
                let anchored_to_moved = if let Some((moved_level, moved_id)) = moved
                    && moved_level == level
                    && is_here(moved_id)
                {
                    let ne_list = ne_cache.entry(level).or_insert_with(|| non_empty_outline(level));
                    let next_ne = pos
                        .and_then(|p| old_list.get(p + 1..))
                        .and_then(|rest| rest.iter().map(|item| item.id()).find(|id| *id != moved_id && ne_list.contains(id)));
                    ne_list.iter().position(|id| *id == moved_id).is_some_and(|mp| ne_list.get(mp + 1).copied() == next_ne)
                } else {
                    false
                };
                let new_before = if anchored_to_moved { moved.map(|(_, id)| id) } else { next_sibling };
                if g.before != new_before {
                    changed_levels.insert(level);
                }
                updates.push((idx, new_before));
            } else if let Some(target) = g.before
                && !is_here(target)
            {
                let old_list = snap.outlines.get(&level).map_or(&[][..], Vec::as_slice);
                let next_sibling = old_list
                    .iter()
                    .position(|item| item.id() == target)
                    .and_then(|p| old_list.get(p + 1..))
                    .and_then(|rest| rest.iter().map(|item| item.id()).find(|id| is_here(*id)));
                if g.before != next_sibling {
                    changed_levels.insert(level);
                }
                updates.push((idx, next_sibling));
            }
        }
        // When an anchored empty group receives its first layer at its anchor's position, keep
        // still-empty siblings that shared that anchor and preceded it above it rather than below.
        for (level, gid, old_target) in populated_anchors {
            let old_list = snap.outlines.get(&level).map_or(&[][..], Vec::as_slice);
            let Some(g_pos) = old_list.iter().position(|item| *item == Outline::Group(gid)) else { continue };
            let ne_list = ne_cache.entry(level).or_insert_with(|| non_empty_outline(level));
            let next_ne =
                old_list.get(g_pos + 1..).and_then(|rest| rest.iter().map(|item| item.id()).find(|id| *id != gid && ne_list.contains(id)));
            let landed_at_anchor = ne_list.iter().position(|id| *id == gid).is_some_and(|gp| ne_list.get(gp + 1).copied() == next_ne);
            if !landed_at_anchor {
                continue;
            }
            for (idx, g) in self.groups.iter().enumerate() {
                if non_empty.contains(&g.id) || g.id == gid || level_of_group(g) != level {
                    continue;
                }
                if orig_before.get(idx).copied().flatten() == Some(old_target)
                    && old_list.iter().position(|item| *item == Outline::Group(g.id)).is_some_and(|pos| pos < g_pos)
                {
                    updates.push((idx, Some(gid)));
                    changed_levels.insert(level);
                }
            }
        }
        for (idx, before) in updates {
            if let Some(g) = self.groups.get_mut(idx) {
                g.before = before;
            }
        }
        // Preserve prior outline order among surviving empty groups at any level whose anchors
        // changed, so two groups that end up sharing a target do not swap into storage order.
        for level in changed_levels {
            let Some(old_list) = snap.outlines.get(&level) else { continue };
            let rank: HashMap<u32, usize> = old_list
                .iter()
                .enumerate()
                .filter_map(|(pos, item)| match *item {
                    Outline::Group(id)
                        if !non_empty.contains(&id) && self.groups.iter().any(|g| g.id == id && level_of_group(g) == level) =>
                    {
                        Some((id, pos))
                    }
                    _ => None,
                })
                .collect();
            reorder_groups_by_rank(&mut self.groups, &rank);
        }
    }

    /// Removes the layers `ids` from the map and from any group holding them, keeping web tile
    /// layers and empty-group outline anchors in place (#4065).
    pub fn remove_layers(&mut self, ids: &[u32]) {
        if ids.is_empty() {
            return;
        }
        let snap = self.snapshot_group_outlines();
        self.release_tiles(ids);
        self.layers.retain(|l| !ids.contains(&l.id));
        for g in &mut self.groups {
            g.children.retain(|c| !ids.contains(c));
        }
        self.reconcile_group_anchors(&snap, None);
        self.settle_tiles();
    }

    /// Removes the layer groups `ids` from the map, advancing any empty-group anchor that named
    /// one of them (#4065).
    pub fn remove_groups(&mut self, ids: &[u32]) {
        if ids.is_empty() {
            return;
        }
        let snap = self.snapshot_group_outlines();
        self.groups.retain(|g| !ids.contains(&g.id));
        self.reconcile_group_anchors(&snap, None);
    }

    /// Whether a layer is shown: its own box ticked, and every group's it is in.
    pub fn shows(&self, l: &Layer) -> bool {
        l.visible && self.groups_of(l.id).iter().all(|g| g.visible)
    }

    /// Whether a layer draws at a scale denominator: shown, and within its own scale range and
    /// its groups'.
    pub fn draws_at(&self, l: &Layer, scale: f64) -> bool {
        l.visible && l.in_scale_range(scale) && self.groups_of(l.id).iter().all(|g| g.visible && g.in_scale_range(scale))
    }

    /// Whether a layer is within its own scale range and its groups'.
    pub fn in_scale_range(&self, l: &Layer, scale: f64) -> bool {
        l.in_scale_range(scale) && self.groups_of(l.id).iter().all(|g| g.in_scale_range(scale))
    }

    /// A layer's opacity with its groups' applied.
    pub fn layer_opacity(&self, l: &Layer) -> f32 {
        l.opacity() * self.groups_of(l.id).iter().map(|g| g.opacity()).product::<f32>()
    }

    /// The opacity the groups give each layer in a see-through one (all its groups' multiplied),
    /// by layer id; a layer left out is opaque as far as its groups go.
    pub fn group_opacities(&self) -> std::collections::HashMap<u32, f32> {
        if !self.groups.iter().any(|g| g.transparency > 0.0) {
            return std::collections::HashMap::new();
        }
        let opacity: std::collections::HashMap<u32, f32> = self.groups.iter().map(|g| (g.id, g.opacity())).collect();
        self.layer_chains()
            .into_iter()
            .map(|(l, c)| (l, c.iter().map(|g| opacity.get(g).copied().unwrap_or(1.0)).product::<f32>()))
            .filter(|(_, o)| *o < 1.0)
            .collect()
    }

    /// Ids of the layers whose groups keep them from drawing at a scale denominator (one hidden,
    /// or out of its scale range): for loops that change the layers as they go.
    pub fn held_by_group(&self, scale: f64) -> std::collections::HashSet<u32> {
        let held: std::collections::HashSet<u32> =
            self.groups.iter().filter(|g| !g.visible || !g.in_scale_range(scale)).map(|g| g.id).collect();
        if held.is_empty() {
            return std::collections::HashSet::new();
        }
        // Every group listing a layer counts (a hand-edited file may list it twice).
        let chains = self.chains();
        self.groups
            .iter()
            .filter(|g| chains.get(&g.id).is_some_and(|c| c.iter().any(|x| held.contains(x))))
            .flat_map(|g| g.children.iter().copied())
            .collect()
    }

    /// Folds each group's visibility, transparency and scale range into its layers (its
    /// subgroups' too) and drops the groups: for exports that know only layers.
    pub fn bake_groups(&mut self) {
        self.settle_tiles();
        let chains = self.layer_chains();
        let groups = std::mem::take(&mut self.groups);
        for l in &mut self.layers {
            let Some(chain) = chains.get(&l.id) else { continue };
            for g in chain.iter().filter_map(|id| groups.iter().find(|g| g.id == *id)) {
                l.visible &= g.visible;
                l.transparency = 100.0 * (1.0 - l.opacity() * g.opacity());
                l.min_scale = match (l.min_scale, g.min_scale) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (a, b) => a.or(b),
                };
                l.max_scale = match (l.max_scale, g.max_scale) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (a, b) => a.or(b),
                };
            }
        }
    }

    /// Puts a layer in a group (out of any other), next to the group's other layers in the
    /// drawing order (at its end nearer to the layer); `None` takes it out of its group (above
    /// the outermost group when it was between two of its layers).
    pub fn set_group(&mut self, layer: u32, group: Option<u32>) {
        if group.is_some() && self.group_of(layer).map(|g| g.id) == group {
            return;
        }
        if let Some(gid) = group {
            if let Some(before) = self.nearest_end(gid, &[layer]) {
                // (Checked: the layer and the group exist, and `before` is one of its layers.)
                let _ = self.place_layer(layer, group, before);
                return;
            }
            if self.layer_index(layer).is_some()
                && self.group(gid).is_some()
                && self.group_layers(gid).is_empty()
                && self.anchor_target_layer(gid, &[layer]).is_some()
            {
                let _ = self.place_layer(layer, group, None);
                return;
            }
        }
        let old_group = self.group_of(layer).map(|g| g.id);
        let snap = (!self.groups.is_empty()
            && (old_group.is_some_and(|og| Some(og) != group) || self.groups.iter().any(|g| g.before.is_some())))
        .then(|| self.snapshot_group_outlines());
        self.settle_tiles();
        for g in &mut self.groups {
            g.children.retain(|c| *c != layer);
        }
        let inside = self.chain_ids(group);
        self.lift_out(&[layer], &inside);
        if let Some(gid) = group
            && let Some(g) = self.groups.iter_mut().find(|g| g.id == gid)
        {
            g.children.push(layer);
            self.gather_chain(gid);
        }
        if let Some(snap) = snap {
            self.reconcile_group_anchors(&snap, Some((group, layer)));
        }
        self.settle_tiles();
    }

    /// Where layers `moving` (together in the drawing order) join a group at its end nearer to
    /// them: above its topmost other layer (`Some(Some(id))`) when they are above it, else at its
    /// end (`Some(None)`). `None` when the group has no other layers, or they sit among them
    /// already (in a subgroup): they stay there.
    fn nearest_end(&self, group: u32, moving: &[u32]) -> Option<Option<u32>> {
        let others: Vec<u32> = self.group_layers(group).into_iter().filter(|id| !moving.contains(id)).collect();
        let (first, last) = (self.layer_index(*others.first()?)?, self.layer_index(*others.last()?)?);
        let at = self.layers.iter().position(|l| moving.contains(&l.id))?;
        match at {
            a if a < first => Some(others.first().copied()),
            a if a > last => Some(None),
            _ => None,
        }
    }

    /// Below the lowest layer of the first group of `chain` (innermost first) that has any: the
    /// end of a group, or of the nearest group holding it when it has no layers.
    fn end_of(&self, chain: &[u32]) -> Option<usize> {
        chain.iter().find_map(|g| {
            let members = self.group_layers(*g);
            self.layers.iter().rposition(|l| members.contains(&l.id)).map(|i| i + 1)
        })
    }

    /// Puts a layer in a group, or out of any (`None`), and in the drawing order just above the
    /// layer `before` (`None`: below the group's other layers, its subgroups' too, or at the
    /// bottom out of a group). In a group, `before` must be one of its layers or its subgroups';
    /// a place inside a group the layer isn't going in moves up past that group.
    pub fn place_layer(&mut self, layer: u32, group: Option<u32>, before: Option<u32>) -> Result<(), String> {
        if self.layer_index(layer).is_none() {
            return Err("no such layer".into());
        }
        if before == Some(layer) {
            return Err("the layer can't go before itself".into());
        }
        let others: Vec<u32> = match group {
            Some(g) => {
                self.group(g).ok_or("no such group")?;
                self.group_layers(g).into_iter().filter(|c| *c != layer).collect()
            }
            None => Vec::new(),
        };
        if let Some(b) = before {
            if self.layer_index(b).is_none() {
                return Err("no layer to go before".into());
            }
            if group.is_some() && !others.contains(&b) {
                return Err("the layer to go before isn't in the group".into());
            }
        }
        let old_group = self.group_of(layer).map(|g| g.id);
        let snap = (!self.groups.is_empty()
            && (old_group.is_some_and(|og| Some(og) != group) || self.groups.iter().any(|g| g.before.is_some())))
        .then(|| self.snapshot_group_outlines());
        let empty_anchor = before
            .is_none()
            .then_some(group)
            .flatten()
            .filter(|g| self.group_layers(*g).is_empty())
            .and_then(|g| self.anchor_target_layer(g, &[layer]));
        let inside = self.chain_ids(group);
        let places = self.pin_tile_places();
        self.release_tiles(&[layer]);
        for g in &mut self.groups {
            g.children.retain(|c| *c != layer);
        }
        let Some(from) = self.layer_index(layer) else { return Err("no such layer".into()) };
        let l = self.layers.remove(from);
        let mut at = match (before, group) {
            (Some(b), _) => self.layer_index(b).unwrap_or(self.layers.len()),
            // Below the group's lowest layer; in a group with none, at its anchor if set, else at
            // the end of the nearest one holding it that has some, or where it was.
            (None, Some(_)) => match empty_anchor {
                Some(AnchorPos::KeepFrom) => from.min(self.layers.len()),
                Some(AnchorPos::BeforeLayer(tid)) => self.layer_index(tid).unwrap_or(self.layers.len()),
                Some(AnchorPos::EndOfLevel(None)) => self.layers.len(),
                Some(AnchorPos::EndOfLevel(Some(_))) | None => self.end_of(&inside).unwrap_or(from.min(self.layers.len())),
            },
            (None, None) => self.layers.len(),
        };
        while at > 0 && self.splits(at, &inside) {
            at -= 1;
        }
        let at = at.min(self.layers.len());
        self.layers.insert(at, l);
        if let Some(g) = group.and_then(|g| self.groups.iter_mut().find(|x| x.id == g)) {
            g.children.push(layer);
        }
        if let Some(snap) = snap {
            self.reconcile_group_anchors(&snap, Some((group, layer)));
        }
        // (Back where it was taken from: nothing moved.)
        self.keep_tiles_if_unmoved(at == from, places);
        self.settle_tiles();
        Ok(())
    }

    /// Moves a group's layers (its subgroups' too), together, to position `to` among the other
    /// layers (past the end, the bottom); a position inside another group's run moves up above
    /// that group. A subgroup stays in its group: at most to its top or its bottom.
    pub fn move_group(&mut self, group: u32, to: usize) -> Result<(), String> {
        let parent = self.group(group).ok_or("no such group")?.parent;
        let children = self.group_layers(group);
        let inside = self.chain_ids(parent);
        let places = self.pin_tile_places();
        // Where the group's layers are now: put back at the start of their run, unbroken, they
        // haven't moved.
        let run: Vec<usize> = self.layers.iter().enumerate().filter(|(_, l)| children.contains(&l.id)).map(|(i, _)| i).collect();
        let start = run.first().copied().filter(|s| run.iter().enumerate().all(|(k, i)| *i == s + k));
        self.release_tiles(&children);
        let (members, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.layers).into_iter().partition(|l| children.contains(&l.id));
        self.layers = rest;
        if members.is_empty() {
            return Err("the group has no layers to move".into());
        }
        let mut at = to.min(self.layers.len());
        if let Some(p) = parent {
            let siblings = self.group_layers(p);
            let lo = self.layers.iter().position(|l| siblings.contains(&l.id));
            let hi = self.layers.iter().rposition(|l| siblings.contains(&l.id));
            at = match (lo, hi) {
                (Some(lo), Some(hi)) => at.clamp(lo, hi + 1),
                // Alone in its group: it moves with the group, not in it.
                _ => run.first().copied().unwrap_or(at).min(self.layers.len()),
            };
        }
        while at > 0 && self.splits(at, &inside) {
            at -= 1;
        }
        let tail = self.layers.split_off(at);
        self.layers.extend(members);
        self.layers.extend(tail);
        self.keep_tiles_if_unmoved(start == Some(at), places);
        self.settle_tiles();
        Ok(())
    }

    /// Whether `group` can go in `parent` (`None`: the top level): not in itself or one of its
    /// subgroups, and no deeper than [`MAX_GROUP_DEPTH`] levels.
    pub fn can_nest(&self, group: u32, parent: Option<u32>) -> Result<(), String> {
        self.group(group).ok_or("no such group")?;
        let Some(p) = parent else { return Ok(()) };
        self.group(p).ok_or("no such group to go in")?;
        if self.group_chain(p).iter().any(|g| g.id == group) {
            return Err("a group can't go in itself or one of its subgroups".into());
        }
        if self.group_depth(p).saturating_add(self.group_height(group)) > MAX_GROUP_DEPTH {
            return Err(format!("groups nest at most {MAX_GROUP_DEPTH} levels deep"));
        }
        Ok(())
    }

    fn set_parent_of(&mut self, group: u32, parent: Option<u32>) {
        if let Some(g) = self.groups.iter_mut().find(|g| g.id == group) {
            g.parent = parent;
        }
    }

    /// Puts a group, with its layers and subgroups, in another group or at the top level
    /// (`None`), in the drawing order just above the layer `before` (`None`: below the other
    /// group's layers, or at the bottom at the top level). In a group, `before` must be one of
    /// its layers or its subgroups'; a place inside a group it isn't going in moves up past that
    /// group.
    pub fn place_group(&mut self, group: u32, parent: Option<u32>, before: Option<u32>) -> Result<(), String> {
        self.can_nest(group, parent)?;
        let members = self.group_layers(group);
        if let Some(b) = before {
            if self.layer_index(b).is_none() {
                return Err("no layer to go before".into());
            }
            if members.contains(&b) {
                return Err("the group can't go before one of its own layers".into());
            }
            if parent.is_some_and(|p| !self.layer_in(b, p)) {
                return Err("the layer to go before isn't in the group".into());
            }
        }
        let snap = self.snapshot_group_outlines();
        if members.is_empty() {
            // An empty group keeps `before` as its outline anchor (the direct sibling at `parent`
            // holding `before`), or clears it at the end of `parent` after the other empty groups.
            let anchor = before.and_then(|b| self.outline_item_of(b, parent));
            self.set_parent_of(group, parent);
            if let Some(g) = self.groups.iter_mut().find(|g| g.id == group) {
                g.before = anchor;
            }
            if before.is_none()
                && let Some(i) = self.groups.iter().position(|g| g.id == group)
            {
                let g = self.groups.remove(i);
                self.groups.push(g);
            }
            self.reconcile_group_anchors(&snap, None);
            return Ok(());
        }
        let empty_anchor = before
            .is_none()
            .then_some(parent)
            .flatten()
            .filter(|p| self.group_layers(*p).is_empty())
            .and_then(|p| self.anchor_target_layer(p, &members));
        let places = self.pin_tile_places();
        let run: Vec<usize> = self.layers.iter().enumerate().filter(|(_, l)| members.contains(&l.id)).map(|(i, _)| i).collect();
        let start = run.first().copied().filter(|s| run.iter().enumerate().all(|(k, i)| *i == s + k));
        self.release_tiles(&members);
        self.set_parent_of(group, parent);
        let inside = self.chain_ids(parent);
        let (moving, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.layers).into_iter().partition(|l| members.contains(&l.id));
        self.layers = rest;
        let mut at = match (before, parent) {
            (Some(b), _) => self.layer_index(b).unwrap_or(self.layers.len()),
            (None, Some(_)) => match empty_anchor {
                Some(AnchorPos::KeepFrom) => run.first().copied().unwrap_or(self.layers.len()),
                Some(AnchorPos::BeforeLayer(tid)) => self.layer_index(tid).unwrap_or(self.layers.len()),
                Some(AnchorPos::EndOfLevel(None)) => self.layers.len(),
                Some(AnchorPos::EndOfLevel(Some(_))) | None => {
                    self.end_of(&inside).unwrap_or_else(|| run.first().copied().unwrap_or(self.layers.len()))
                }
            },
            (None, None) => self.layers.len(),
        };
        at = at.min(self.layers.len());
        while at > 0 && self.splits(at, &inside) {
            at -= 1;
        }
        let tail = self.layers.split_off(at);
        self.layers.extend(moving);
        self.layers.extend(tail);
        self.reconcile_group_anchors(&snap, Some((parent, group)));
        self.keep_tiles_if_unmoved(start == Some(at), places);
        self.settle_tiles();
        Ok(())
    }

    /// Puts a group, with its layers and subgroups, in another group or at the top level
    /// (`None`), next to that group's other layers (at the end nearer to where it is), or where
    /// it is at the top level (above the group it was inside).
    pub fn set_group_parent(&mut self, group: u32, parent: Option<u32>) -> Result<(), String> {
        self.can_nest(group, parent)?;
        if self.group(group).is_some_and(|g| g.parent == parent) {
            return Ok(());
        }
        let members = self.group_layers(group);
        if let Some(p) = parent {
            if let Some(before) = self.nearest_end(p, &members) {
                return self.place_group(group, parent, before);
            }
            if !members.is_empty() && self.group_layers(p).is_empty() && self.anchor_target_layer(p, &members).is_some() {
                return self.place_group(group, parent, None);
            }
        }
        let snap = self.snapshot_group_outlines();
        self.settle_tiles();
        self.set_parent_of(group, parent);
        if members.is_empty()
            && let Some(g) = self.groups.iter_mut().find(|g| g.id == group)
        {
            g.before = None;
        }
        let inside = self.chain_ids(parent);
        self.lift_out(&members, &inside);
        if let Some(p) = parent {
            self.gather_chain(p);
        }
        self.reconcile_group_anchors(&snap, (!members.is_empty()).then_some((parent, group)));
        self.settle_tiles();
        Ok(())
    }

    /// Dissolves a group: its layers and subgroups go up one level, where they are.
    pub fn ungroup(&mut self, group: u32) -> Result<(), String> {
        let g = self.group(group).ok_or("no such group")?;
        let (parent, children) = (g.parent.filter(|p| *p != group), g.children.clone());
        let old_parent_outline = self.outline(parent);
        let old_inner_outline = self.outline(Some(group));
        let g_pos = old_parent_outline.iter().position(|item| *item == Outline::Group(group));
        let after_g = g_pos.and_then(|pos| old_parent_outline.get(pos + 1)).map(|item| item.id());
        let replacement = old_inner_outline.first().map(|item| item.id()).or(after_g);
        let empty_subs: std::collections::HashSet<u32> =
            self.groups.iter().filter(|x| x.parent == Some(group) && self.group_layers(x.id).is_empty()).map(|x| x.id).collect();
        // The tile layers over the group stay over its layers, where they were.
        self.settle_tiles();
        for x in &mut self.groups {
            if Some(x.id) == parent {
                x.children.extend(children.iter().copied());
            }
            if x.parent == Some(group) {
                x.parent = parent;
                if empty_subs.contains(&x.id) && x.before.is_none() {
                    x.before = after_g;
                }
            } else if x.before == Some(group) {
                x.before = replacement;
            }
        }
        self.groups.retain(|x| x.id != group);
        let mut rank: std::collections::HashMap<u32, (usize, usize)> = std::collections::HashMap::new();
        for (pos, item) in old_parent_outline.iter().enumerate() {
            if let Outline::Group(id) = *item
                && id != group
                && self.groups.iter().any(|x| x.id == id && x.parent == parent)
                && self.group_layers(id).is_empty()
            {
                rank.insert(id, (pos, 0));
            }
        }
        let base_pos = g_pos.unwrap_or(usize::MAX);
        for (pos, item) in old_inner_outline.iter().enumerate() {
            if let Outline::Group(id) = *item
                && empty_subs.contains(&id)
            {
                rank.insert(id, (base_pos, pos + 1));
            }
        }
        reorder_groups_by_rank(&mut self.groups, &rank);
        Ok(())
    }

    /// Gathers a group's layers, and those of every group holding it, the outermost first.
    fn gather_chain(&mut self, group: u32) {
        for id in self.chain_ids(Some(group)).into_iter().rev() {
            self.gather_group(id);
        }
    }

    /// Moves a group's layers, its subgroups' too, together in the drawing order at the topmost,
    /// keeping their order; children with no layer are dropped.
    pub fn gather_group(&mut self, group: u32) {
        let ids: std::collections::HashSet<u32> = self.layers.iter().map(|l| l.id).collect();
        let Some(g) = self.groups.iter_mut().find(|g| g.id == group) else { return };
        g.children.retain(|c| ids.contains(c));
        let members: std::collections::HashSet<u32> = self.group_layers(group).into_iter().collect();
        let Some(top) = self.layers.iter().position(|l| members.contains(&l.id)) else { return };
        let mut inner = Vec::new();
        let mut rest = Vec::new();
        for l in std::mem::take(&mut self.layers) {
            if members.contains(&l.id) { inner.push(l) } else { rest.push(l) }
        }
        // Layers above the topmost child stay above.
        let tail = rest.split_off(top.min(rest.len()));
        rest.extend(inner);
        rest.extend(tail);
        self.layers = rest;
        self.settle_tiles();
    }

    /// Puts the layers `ids` back in this order, in the places they now take in the drawing
    /// order, the other layers staying where they are (#3353). An id this map lacks is ignored, a
    /// repeated one counts at its first place, and a layer not in `ids` is never moved.
    pub fn restore_order(&mut self, ids: &[u32]) {
        let mut rank: std::collections::HashMap<u32, usize> = std::collections::HashMap::new();
        for (i, id) in ids.iter().enumerate() {
            rank.entry(*id).or_insert(i);
        }
        let slots: Vec<usize> = self.layers.iter().enumerate().filter(|(_, l)| rank.contains_key(&l.id)).map(|(i, _)| i).collect();
        let rank_at = |layers: &[Layer], i: usize| layers.get(i).and_then(|l| rank.get(&l.id)).copied().unwrap_or(usize::MAX);
        if slots.windows(2).all(|w| match w {
            [a, b] => rank_at(&self.layers, *a) <= rank_at(&self.layers, *b),
            _ => true,
        }) {
            return;
        }
        // Moving: the tile layers drawn over them keep their place.
        self.release_tiles(ids);
        // `slots` are ascending indices of layers that exist: taken out from the highest down they
        // are all in range, and put back from the lowest up each is at most the length so far.
        let mut run: Vec<Layer> = slots.iter().rev().map(|i| self.layers.remove(*i)).collect();
        run.sort_by_key(|l| rank.get(&l.id).copied().unwrap_or(usize::MAX));
        for (slot, layer) in slots.into_iter().zip(run) {
            self.layers.insert(slot, layer);
        }
        self.settle_tiles();
    }

    /// Makes a project file's groups whole (#836): a parent that is the group itself, missing,
    /// in a loop or past [`MAX_GROUP_DEPTH`] levels is dropped (the group goes to the top
    /// level), each group's layers are gathered together (the outermost groups first), `before` is
    /// cleared on groups holding layers, and invalid or cyclic `before` anchors on empty groups
    /// are dropped (#4065). Returns the counts of invalid parents and anchors removed.
    pub fn tidy_groups(&mut self) -> GroupTidy {
        let mut parents = 0;
        let ids: std::collections::HashSet<u32> = self.groups.iter().map(|g| g.id).collect();
        for g in &mut self.groups {
            if g.parent.is_some_and(|p| p == g.id || !ids.contains(&p)) {
                g.parent = None;
                parents += 1;
            }
        }
        let mut parent: std::collections::HashMap<u32, Option<u32>> = self.groups.iter().map(|g| (g.id, g.parent)).collect();
        for g in &mut self.groups {
            let mut seen = vec![g.id];
            let mut next = g.parent;
            while let Some(p) = next {
                if seen.contains(&p) || seen.len() >= MAX_GROUP_DEPTH {
                    g.parent = None;
                    parents += 1;
                    parent.insert(g.id, None);
                    break;
                }
                seen.push(p);
                next = parent.get(&p).copied().flatten();
            }
        }
        let mut order: Vec<(usize, u32)> = self.groups.iter().map(|g| (self.group_depth(g.id), g.id)).collect();
        order.sort_by_key(|(depth, _)| *depth);
        for (_, id) in order {
            self.gather_group(id);
        }
        let chains = self.layer_chains();
        let mut non_empty: std::collections::HashSet<u32> = std::collections::HashSet::new();
        for chain in chains.values() {
            non_empty.extend(chain.iter().copied());
        }
        let mut layers_at: std::collections::HashMap<Option<u32>, std::collections::HashSet<u32>> = std::collections::HashMap::new();
        for l in &self.layers {
            let level = chains.get(&l.id).and_then(|c| c.first().copied());
            layers_at.entry(level).or_default().insert(l.id);
        }
        let mut groups_at: std::collections::HashMap<Option<u32>, std::collections::HashSet<u32>> = std::collections::HashMap::new();
        for g in &self.groups {
            groups_at.entry(g.parent).or_default().insert(g.id);
        }
        let mut anchors = 0;
        for g in &mut self.groups {
            if non_empty.contains(&g.id) {
                g.before = None;
            } else if let Some(target) = g.before {
                let is_layer = layers_at.get(&g.parent).is_some_and(|s| s.contains(&target));
                let is_group = target != g.id && groups_at.get(&g.parent).is_some_and(|s| s.contains(&target));
                // Must name exactly one sibling at this level (neither missing nor ambiguous).
                if is_layer == is_group {
                    g.before = None;
                    anchors += 1;
                }
            }
        }
        anchors += break_group_anchor_cycles(&mut self.groups);
        GroupTidy { parents, anchors }
    }

    /// Takes `other`'s next layer id where it is higher: `other` is this map in another state
    /// (undo, redo), so no id it handed out is handed out again.
    pub fn keep_layer_ids(&mut self, other: &Map) {
        self.next_layer_id = self.next_layer_id.max(other.next_layer_id);
    }

    /// Never hands out layer id `id`, or one below it, again.
    pub fn keep_layer_id(&mut self, id: u32) {
        self.next_layer_id = self.next_layer_id.max(id.saturating_add(1));
    }

    /// The map's layers as they stand (their ids in order, and the next id), cheap to take before
    /// adding several layers that must all go in or none: see [`Map::restore_layers`].
    pub fn layer_mark(&self) -> LayerMark {
        LayerMark { ids: self.layers.iter().map(|l| l.id).collect(), next: self.next_layer_id }
    }

    /// Takes out the layers added since `mark` and puts the others back in its order, with the
    /// layer ids it had (the layers' data is never copied).
    pub fn restore_layers(&mut self, mark: &LayerMark) {
        self.layers.retain(|l| mark.ids.contains(&l.id));
        self.layers.sort_by_key(|l| mark.ids.iter().position(|id| *id == l.id).unwrap_or(usize::MAX));
        self.next_layer_id = mark.next;
    }

    /// Inserts a layer on top of the drawing order, whatever its kind, as GeoLibre adds them
    /// (#808): above every layer, and above the tile layers drawn over them.
    fn insert_on_top(&mut self, layer: Layer) {
        self.layers.insert(0, layer);
    }

    /// The map's layers as the Layers pane lists them at the top level, top first: each layer
    /// outside a group alone, each top-level group's layers together (its subgroups' too, in
    /// order), service groups aside.
    fn units(&self) -> Vec<Vec<u32>> {
        let group: std::collections::HashMap<u32, u32> =
            self.layer_chains().into_iter().filter_map(|(l, c)| c.last().map(|top| (l, *top))).collect();
        let mut units: Vec<Vec<u32>> = Vec::new();
        // A group's unit, by group.
        let mut at: std::collections::HashMap<u32, usize> = std::collections::HashMap::new();
        for l in &self.layers {
            match group.get(&l.id) {
                Some(g) => match at.get(g).and_then(|k| units.get_mut(*k)) {
                    Some(u) => u.push(l.id),
                    None => {
                        at.insert(*g, units.len());
                        units.push(vec![l.id]);
                    }
                },
                None => units.push(vec![l.id]),
            }
        }
        units
    }

    /// Where each tile layer is drawn, by index: just over this map layer (the topmost of its
    /// group, as a tile layer never goes inside one), or under all of them (None, as for a layer
    /// it names that the map no longer has).
    pub fn tile_slots(&self) -> Vec<Option<u32>> {
        if self.tiles.iter().all(|t| t.over.is_none()) {
            return vec![None; self.tiles.len()];
        }
        let top: std::collections::HashMap<u32, u32> = self
            .units()
            .into_iter()
            .filter_map(|u| u.first().copied().map(|t| (u, t)))
            .flat_map(|(u, t)| u.into_iter().map(move |l| (l, t)))
            .collect();
        self.tiles.iter().map(|t| t.over.and_then(|o| top.get(&o).copied())).collect()
    }

    /// Where `tile` is drawn (see [`Map::tile_slots`]).
    pub fn tile_slot(&self, tile: &TileLayer) -> Option<u32> {
        let over = tile.over?;
        self.units().into_iter().find(|u| u.contains(&over)).and_then(|u| u.first().copied())
    }

    /// The drawing order of all the map's layers, top first: the map layers, each with the
    /// tile layers drawn over it above it, and the tile layers under them all last (#808).
    pub fn stack(&self) -> Vec<Drawn> {
        let slots = self.tile_slots();
        let over = |id: Option<u32>| slots.iter().enumerate().filter(move |(_, s)| **s == id).map(|(i, _)| Drawn::Tile(i));
        let mut out = Vec::with_capacity(self.layers.len() + self.tiles.len());
        for (i, l) in self.layers.iter().enumerate() {
            out.extend(over(Some(l.id)));
            out.push(Drawn::Layer(i));
        }
        out.extend(over(None));
        out
    }

    /// The order the map's layers are drawn in, top first: the [`Map::stack`] with a higher depth
    /// priority above whatever the order, as the renderer draws them and [`Map::hits_at`] ranks
    /// them. A tile layer goes with the layer it's drawn over; those under all of them stay last.
    pub fn draw_order(&self) -> Vec<Drawn> {
        let slots = self.tile_slots();
        let priority = |d: &Drawn| match *d {
            Drawn::Layer(i) => self.layers.get(i).map_or(0, |l| l.priority),
            Drawn::Tile(i) => slots.get(i).copied().flatten().and_then(|id| self.layer(id)).map_or(i32::MIN, |l| l.priority),
        };
        let mut out = self.stack();
        // A stable sort: the stack's order among equal priorities.
        out.sort_by_key(|d| std::cmp::Reverse(priority(d)));
        out
    }

    /// The tile layers' indices in [`Map::draw_order`], top first: the order identify asks and
    /// reads them in. It differs from their order in `tiles` once depth priorities are set.
    pub fn tiles_in_draw_order(&self) -> Vec<usize> {
        self.draw_order().into_iter().filter_map(|d| if let Drawn::Tile(i) = d { Some(i) } else { None }).collect()
    }

    /// The tile layers drawn just over the map layer `over` (None: under all of them), top
    /// first, by index.
    pub fn tiles_over(&self, over: Option<u32>) -> Vec<usize> {
        self.tile_slots().into_iter().enumerate().filter(|(_, s)| *s == over).map(|(i, _)| i).collect()
    }

    /// Stores each tile layer's place as the layer it's drawn over now (a group's topmost), so a
    /// change to the groups later leaves it where it is.
    fn pin_tiles(&mut self) {
        let slots = self.tile_slots();
        for (t, s) in self.tiles.iter_mut().zip(slots) {
            t.over = s;
        }
    }

    /// Puts the tile layers in their drawing order (index 0 on top, as the pop-ups, the AI
    /// Assistant and `map.tiles` read them). Returns where `index` went.
    fn sort_tiles(&mut self, index: usize) -> usize {
        let order: Vec<usize> = self.stack().into_iter().filter_map(|d| if let Drawn::Tile(i) = d { Some(i) } else { None }).collect();
        let mut old: Vec<Option<TileLayer>> = std::mem::take(&mut self.tiles).into_iter().map(Some).collect();
        self.tiles = order.iter().filter_map(|i| old.get_mut(*i).and_then(Option::take)).collect();
        // (none is left out: the stack lists every tile layer once)
        self.tiles.extend(old.into_iter().flatten());
        order.iter().position(|i| *i == index).unwrap_or(index)
    }

    /// Moves the tile layer at `index` in the drawing order of all the map's layers: past the
    /// next tile layer, or past the next map layer (a group's layers at once); `"top"` and
    /// `"bottom"` take it to the ends. Returns its new index among the tile layers.
    pub fn move_tile(&mut self, index: usize, to: &str) -> Result<usize, String> {
        if index >= self.tiles.len() {
            return Err("no such tile layer".into());
        }
        self.pin_tiles();
        let index = self.sort_tiles(index);
        // The places a tile layer can be, top first: over each group or layer, then under all.
        let mut places: Vec<Option<u32>> = self.units().iter().filter_map(|u| u.first().copied()).map(Some).collect();
        places.push(None);
        // Sorted, the tile layers of a place are next to each other, in their order.
        let here = self.tiles.get(index).and_then(|t| t.over);
        let k = places.iter().position(|p| *p == here).unwrap_or(places.len() - 1);
        let mates = self.tiles_over(here);
        let at = mates.iter().position(|i| *i == index).unwrap_or(0);
        // (the place, and whether it goes on top of the tile layers already there)
        let (place, on_top, swap) = match to {
            "up" if at > 0 => (here, false, mates.get(at - 1).copied()),
            "up" if k > 0 => (places.get(k - 1).copied().flatten(), false, None),
            "down" if at + 1 < mates.len() => (here, false, mates.get(at + 1).copied()),
            "down" if k + 1 < places.len() => (places.get(k + 1).copied().flatten(), true, None),
            "top" => (places.first().copied().flatten(), true, None),
            "bottom" => (None, false, None),
            "up" | "down" => return Err("the tile layer can't move further".into()),
            _ => return Err(format!("unknown move {to:?}: up, down, top or bottom")),
        };
        if let Some(other) = swap {
            self.tiles.swap(index, other);
            return Ok(other);
        }
        let mut t = self.tiles.remove(index);
        t.over = place;
        let mates = self.tiles_over(place);
        let at = if on_top { mates.first().copied().unwrap_or(0) } else { mates.last().map_or(self.tiles.len(), |i| i + 1) };
        let at = at.min(self.tiles.len());
        self.tiles.insert(at, t);
        Ok(self.sort_tiles(at))
    }

    /// Puts the tile layer at `index` at place `to` in the drawing order of all the map's
    /// layers without it ([`Map::stack`], 0 = top; past the end, the bottom): over the map layer
    /// below that place (above its group, as a tile layer never goes inside one). Returns its
    /// new index among the tile layers.
    pub fn place_tile(&mut self, index: usize, to: usize) -> Result<usize, String> {
        if index >= self.tiles.len() {
            return Err("no such tile layer".into());
        }
        self.pin_tiles();
        let mut t = self.tiles.remove(index);
        let stack = self.stack();
        let to = to.min(stack.len());
        let (above, below) = stack.split_at(to);
        t.over = below.iter().find_map(|d| match d {
            Drawn::Layer(i) => self.layers.get(*i).map(|l| l.id),
            Drawn::Tile(_) => None,
        });
        t.over = self.tile_slot(&t);
        let mates = self.tiles_over(t.over);
        // After the tile layers of its place drawn above it; else before the others there.
        let higher = above.iter().filter_map(|d| if let Drawn::Tile(i) = d { Some(*i) } else { None }).filter(|i| mates.contains(i)).max();
        let at = higher.map_or_else(|| mates.first().copied().unwrap_or(0), |i| i + 1).min(self.tiles.len());
        self.tiles.insert(at, t);
        Ok(self.sort_tiles(at))
    }

    /// Hands the tile layers drawn over any of the layers `moving` (about to move or go) to the
    /// layer they then sit over: the next one down that stays, so they keep their place.
    pub fn release_tiles(&mut self, moving: &[u32]) {
        if self.tiles.iter().all(|t| t.over.is_none()) {
            return;
        }
        self.pin_tiles();
        let layers = &self.layers;
        for t in &mut self.tiles {
            let Some(over) = t.over.filter(|o| moving.contains(o)) else { continue };
            let from = layers.iter().position(|l| l.id == over).unwrap_or(layers.len());
            t.over = layers.iter().skip(from).map(|l| l.id).find(|id| !moving.contains(id));
        }
        self.sort_tiles(0);
    }

    /// The tile layers in their drawing order and places, each pinned to the layer it is drawn over now
    /// under the groups as they are (a move inside a group leaves `over` on a layer that is no
    /// longer the group's top), as [`Map::release_tiles`] pins them, and sorted into the drawing
    /// order (`self.tiles` itself, so tile layer indices may change, as `release_tiles` changes
    /// them too). `None` when no tile layer has a place. Kept whole: a tile layer's `id` may be empty or shared, so it can't tell them
    /// apart.
    fn pin_tile_places(&mut self) -> Option<Vec<TileLayer>> {
        if self.tiles.iter().all(|t| t.over.is_none()) {
            return None;
        }
        self.pin_tiles();
        // In the drawing order as it is, which a later merge of their places (a layer put in a
        // group) keeps: the list may be out of it (a change to the groups re-seats tile layers
        // without sorting them).
        self.sort_tiles(0);
        Some(self.tiles.clone())
    }

    /// Puts the tile layers back as `places` had them, in their drawing order, when the layers
    /// were `unmoved`: put back where they were taken from (a layer placed on its own spot, a
    /// group moved to where it is), told by their places, not their ids (which a project may
    /// repeat). Such a move doesn't hand the tile layers over them to the layer below, as
    /// [`Map::release_tiles`] did. A layer that only changed group (put in the group just above
    /// it, say) keeps its tile layers too, and the caller's [`Map::settle_tiles`] then seats them
    /// over that group's topmost layer, as [`Map::set_group`] does.
    fn keep_tiles_if_unmoved(&mut self, unmoved: bool, places: Option<Vec<TileLayer>>) {
        let Some(places) = places else { return };
        if unmoved {
            self.tiles = places;
            self.sort_tiles(0);
        }
    }

    /// After a change to the groups: each tile layer's place is a group's topmost layer, or
    /// one outside a group (see [`Map::pin_tiles`]).
    pub fn settle_tiles(&mut self) {
        if self.tiles.iter().any(|t| t.over.is_some()) {
            self.pin_tiles();
        }
    }

    /// Whether a layer (or a group's layers) put at `pos` in the drawing order would sit inside a
    /// group other than those of `inside` (the groups it is going in, innermost first): between
    /// two of that group's layers.
    fn splits(&self, pos: usize, inside: &[u32]) -> bool {
        let above = pos.checked_sub(1).and_then(|i| self.layers.get(i)).map(|l| l.id);
        self.splits_between(above, self.layers.get(pos).map(|l| l.id), inside)
    }

    /// Whether layers `above` and `below` share a group that isn't one of `inside`.
    fn splits_between(&self, above: Option<u32>, below: Option<u32>, inside: &[u32]) -> bool {
        let (Some(above), Some(below)) = (above, below) else { return false };
        let below = self.groups_of(below);
        self.groups_of(above).iter().any(|g| !inside.contains(&g.id) && below.iter().any(|b| b.id == g.id))
    }

    /// The first and last index the layer at `at` can move to: its innermost group's run, or the
    /// whole list outside a group.
    fn layer_run(&self, at: usize) -> (usize, usize) {
        let all = (0, self.layers.len().saturating_sub(1));
        let Some(group) = self.layers.get(at).and_then(|l| self.group_of(l.id)) else { return all };
        let members = self.group_layers(group.id);
        let lo = self.layers.iter().position(|l| members.contains(&l.id)).unwrap_or(at);
        let hi = self.layers.iter().rposition(|l| members.contains(&l.id)).unwrap_or(at);
        (lo, hi)
    }

    /// Whether [`Map::move_layer`] can move a layer one place up, and one place down.
    pub fn layer_moves(&self, id: u32) -> [bool; 2] {
        let Some(at) = self.layer_index(id) else { return [false; 2] };
        let (lo, hi) = self.layer_run(at);
        [at > lo, at < hi]
    }

    /// Moves the layer at index `from` to index `to` in the drawing order, keeping groups
    /// together: a group's layer moves only among its group's (its subgroups' included), and a
    /// layer moving into the run of a group it isn't in goes past it (above moving up, below
    /// moving down).
    pub fn move_layer(&mut self, from: usize, to: usize) -> Result<(), String> {
        let id = self.layers.get(from).map(|l| l.id).ok_or("no such layer")?;
        let to = to.min(self.layers.len().saturating_sub(1));
        let inside: Vec<u32> = self.groups_of(id).iter().map(|g| g.id).collect();
        let (lo, hi) = self.layer_run(from);
        if to < lo || to > hi {
            return Err("the layer can't move out of its group (take it out of the group first)".into());
        }
        if to == from {
            return Err("the layer can't move further".into());
        }
        self.release_tiles(&[id]);
        let l = self.layers.remove(from);
        let mut to = to;
        // `to` is now the index the layer goes in at, among the others.
        while to > 0 && to < self.layers.len() && self.splits(to, &inside) {
            if to < from { to -= 1 } else { to += 1 }
        }
        self.layers.insert(to.min(self.layers.len()), l);
        Ok(())
    }

    /// Adds a dataset as a new layer; returns its id.
    pub fn add_dataset(&mut self, ds: Dataset) -> u32 {
        let id = self.next_id();
        self.insert_on_top(Layer::new(id, ds));
        id
    }

    /// Adds a layer (from a layer file) with a fresh id on top of the drawing order; returns the id.
    pub fn add_layer(&mut self, mut layer: Layer) -> u32 {
        let id = self.next_id();
        layer.id = id;
        layer.renew_instance_id();
        layer.selection.clear();
        layer.touch_geometry();
        self.insert_on_top(layer);
        id
    }

    /// Adds an empty graphics layer on top; returns its id.
    pub fn add_graphics(&mut self, name: &str) -> u32 {
        let id = self.next_id();
        self.layers.insert(0, Layer::new_graphics(id, name));
        id
    }

    /// Adds a streamed layer (a large file read in place); returns its id.
    pub fn add_streamed(&mut self, name: impl Into<String>, source: source::SourceLayer) -> u32 {
        let id = self.next_id();
        let mut l = Layer::new_streamed(id, source);
        l.name = name.into();
        l.dataset.name = l.name.clone();
        self.insert_on_top(l);
        id
    }

    /// Keeps streamed layers up with a view (longitude/latitude; see [`Layer::sync_source`]) at a
    /// scale denominator. Only layers drawn there read, visible and in their zoom range, and those
    /// that mask them. Returns whether a read is still running.
    pub fn sync_sources(&mut self, view: &Extent, scale: f64, block: bool) -> bool {
        self.sync_sources_with(view, scale, block, &rustgis_data::query::Env::default())
    }

    /// Syncs drawing windows with the current page for source-side definition queries.
    pub fn sync_sources_with(&mut self, view: &Extent, scale: f64, block: bool, env: &rustgis_data::query::Env) -> bool {
        self.sync_sources_in(view, None, scale, None, block, env)
    }

    /// [`Map::sync_sources_with`], given the view in map units too (`own`, for an upright flat
    /// view): a layer whose source is in the map's own system ([`Map::own_system`]) reads its
    /// window in map units, which the source tests its features' own boxes against
    /// ([`rustgis_data::source::Request::own`]), converting none. `distance` is the viewing
    /// distance in metres the draw reads label classes' `closest`/`farthest` against, when known.
    pub fn sync_sources_in(
        &mut self,
        view: &Extent,
        own: Option<&Extent>,
        scale: f64,
        distance: Option<f64>,
        block: bool,
        env: &rustgis_data::query::Env,
    ) -> bool {
        self.sync_sources_reaching(view, own, scale, distance, block, env, |_| None)
    }

    /// [`Map::sync_sources_in`] for a view whose layers draw past it (drop shadows and outer
    /// glows, #4613): `reach_view` may return a grown `(lonlat, own)` extent for a layer whose
    /// effect reaches past the view, or `None` to keep `(view, own)` as given.
    pub fn sync_sources_reaching(
        &mut self,
        view: &Extent,
        own: Option<&Extent>,
        scale: f64,
        distance: Option<f64>,
        block: bool,
        env: &rustgis_data::query::Env,
        mut reach_view: impl FnMut(&Layer) -> Option<(Extent, Option<Extent>)>,
    ) -> bool {
        if self.reads_left {
            return false;
        }
        let mut pending = false;
        let held = self.held_by_group(scale);
        // Hidden resident layers share the budget too; toggling visibility cannot multiply it.
        let sources = self.layers.iter().filter(|l| l.source.is_some()).count().max(1);
        let bytes = source::VIEW_BYTES / sources;
        for layer in &mut self.layers {
            if let Some(raster) = &mut layer.raster {
                pending |= raster.poll_reload();
            }
            if let Some(src) = &mut layer.source {
                // A datum grid that arrived since its features were read places them otherwise in
                // longitude/latitude, where a read finds them and the map draws them from.
                let grids = rustgis_data::raster::crs::grid_generation();
                let new_grids = src.grids.is_some_and(|g| g != grids);
                src.grids = Some(grids);
                let changed = src.projection.as_ref().is_some_and(|p| p != &self.projection) || new_grids;
                let mode_changed = src.full_read != block;
                // A share changed by another streamed layer added or removed reads the view again,
                // except for a window that landed, isn't being read again and didn't fail: that one
                // is read again only where a larger share reads more (the old share cut it short,
                // to fewer features than the view's limit), and let go below if a smaller one can't
                // hold it. Rather than each layer reading again for each one added, the rest stay.
                let held = !src.is_pending() && src.error.is_none() && src.window().is_some();
                let cut_short = src.window().is_some_and(|w| !w.complete && w.kept < src.view_limit());
                let budget_changed = bytes != src.budget() && (!held || bytes > src.budget() && cut_short);
                src.projection = Some(self.projection.clone());
                src.byte_budget = bytes;
                src.full_read = block;
                if changed || mode_changed || budget_changed {
                    src.reread();
                }
                if changed || (!block && layer.view_cache_bytes() > bytes) {
                    // Preserve ids while discarding a window that no longer fits. The next
                    // installed window resolves the selection against its authoritative ids.
                    let mut selected: Vec<_> =
                        layer.selection.iter().filter_map(|r| layer.dataset.features.row(*r)).map(|f| f.id()).collect();
                    if let Some(src) = &mut layer.source {
                        selected.append(&mut src.saved_selection);
                        src.reset_window();
                    }
                    layer.install(Vec::new());
                    if let Some(src) = &mut layer.source {
                        src.saved_selection = selected;
                    }
                }
            }
        }
        let flat = self.flat();
        // The view in map units with the map's system, for each layer to take once its source is
        // open and says its own system ([`Layer::sync_source_with`]).
        let own_sys = Self::own_system_of(&flat, &self.projection);
        let labels = !self.label_display.paused;
        // A layer that masks one drawn, or its tone, is read as if drawn: hidden, it still masks.
        let drawn = |l: &Layer| l.visible && l.in_scale_range(scale) && !held.contains(&l.id);
        let tiles = self.tiles.iter().filter(|t| t.draws() && t.opacity > 0.0);
        let masks = self.masks_named(
            self.layers.iter().filter(|l| drawn(l)).flat_map(Layer::mask_names).chain(tiles.flat_map(tiles::TileLayer::mask_names)),
        );
        for l in self.layers.iter_mut().filter(|l| l.is_streamed() && (drawn(l) || masks.contains(&l.id))) {
            let grown = reach_view(l);
            let l_view = grown.as_ref().map_or(view, |(v, _)| v);
            let l_own_ext = grown.as_ref().map_or(own.copied(), |(_, o)| *o);
            let l_own = l_own_ext.and_then(|o| own_sys.map(|system| MapView { flat: &flat, system, view: o }));
            pending |= l.sync_source_with(l_view, l_own.as_ref(), Some(scale), distance, labels, block, env);
        }
        // A view kept for its frames fits in what its share leaves beside the rows it holds now,
        // hidden or not: a share shrunk by another streamed layer, or a larger view installed,
        // lets it go.
        for l in &self.layers {
            if let Some(src) = &l.source {
                src.trim_kept_view(bytes.saturating_sub(l.view_cache_bytes()));
            }
        }
        pending
    }

    /// The system the map's coordinates are in, when geometry there is drawn as it is
    /// ([`projection::Flat::held`]): Web Mercator's on its map, and the one a map in a projected
    /// system names ([`projection::Flat::direct_system`]), and a local engineering drawing's on
    /// its map. `None` for the globe and every other map.
    pub fn own_system(&self) -> Option<rustgis_data::raster::Crs> {
        Self::own_system_of(&self.flat(), &self.projection)
    }

    fn own_system_of(flat: &projection::Flat, projection: &Projection) -> Option<rustgis_data::raster::Crs> {
        if projection.is_globe() {
            return None;
        }
        if *projection == Projection::Engineering {
            return Some(rustgis_data::raster::Crs::Engineering);
        }
        match flat {
            projection::Flat::Mercator => Some(rustgis_data::raster::Crs::WebMercator),
            _ => flat.direct_system(),
        }
    }

    /// Adds a raster layer; returns its id.
    pub fn add_raster(&mut self, name: impl Into<String>, raster: RasterLayer) -> u32 {
        let id = self.next_id();
        self.insert_on_top(Layer::new_raster(id, name, raster));
        id
    }

    pub fn layer(&self, id: u32) -> Option<&Layer> {
        self.layers.iter().find(|l| l.id == id)
    }
    pub fn layer_mut(&mut self, id: u32) -> Option<&mut Layer> {
        self.layers.iter_mut().find(|l| l.id == id)
    }
    pub fn layer_index(&self, id: u32) -> Option<usize> {
        self.layers.iter().position(|l| l.id == id)
    }

    /// Installs the raster reads that have landed. A copy of this map shares each read under way,
    /// so one it installed while drawing is there to take.
    pub fn take_landed_rasters(&mut self) {
        for raster in self.layers.iter_mut().filter_map(|l| l.raster.as_mut()) {
            raster.poll_reload();
        }
    }

    /// Takes the projected geometry caches a copy of this map filled (see
    /// [`Layer::adopt_cache`]), layer by layer.
    pub fn adopt_caches(&mut self, other: &Map) {
        for l in &mut self.layers {
            if let Some(o) = other.layer(l.id) {
                // Complete rendering uses temporary chunk layers, so a failed worker need not
                // have a projected cache to adopt. Transfer its diagnostic only for the same
                // source and unchanged owning rows; stale workers must not overwrite edits.
                if l.dataset.features.shares(&o.dataset.features)
                    && l.geometry_rev == o.geometry_rev
                    && let (Some(own), Some(drawn)) = (&mut l.source, &o.source)
                    && let (Some(a), Some(b)) = (own.chunk_source(), drawn.chunk_source())
                    && std::sync::Arc::ptr_eq(&a, &b)
                {
                    if drawn.error.is_none() {
                        own.clear_error();
                    } else {
                        own.error.clone_from(&drawn.error);
                    }
                }
                l.adopt_cache(o);
            }
        }
    }

    /// Takes the label lock a copy of this map took as it was drawn (#4607): where labels are
    /// locked and no lock is held yet, the first frame drawn takes one, and a frame drawn on a
    /// copy (off the UI thread) takes it into the copy. The caller makes sure nothing drawn has
    /// changed since the copy was made, so its lock covers what this map holds. Kept when this
    /// map holds one already; not taken while labels are unlocked or paused, or when the copy's
    /// label switches differ. Returns whether it was taken.
    pub fn adopt_label_lock(&mut self, drawn: &Map) -> bool {
        if !self.takes_label_lock_from(drawn) {
            return false;
        }
        // Cloned: the copy may be drawn again (a scene the GPU declined is drawn on the CPU).
        self.label_lock.clone_from(&drawn.label_lock);
        self.label_lock_line_anchors.clone_from(&drawn.label_lock_line_anchors);
        true
    }

    /// Whether [`Map::adopt_label_lock`] would take `drawn`'s lock: labels locked and not paused,
    /// the same label switches, no lock held here and one in the copy. Cheap, so a caller can ask
    /// before its own, costlier checks.
    pub fn takes_label_lock_from(&self, drawn: &Map) -> bool {
        self.label_display.locked
            && !self.label_display.paused
            && drawn.label_display == self.label_display
            && self.label_lock.is_none()
            && drawn.label_lock.is_some()
    }

    pub fn layer_by_name(&self, name: &str) -> Option<&Layer> {
        self.layers.iter().find(|l| l.name.eq_ignore_ascii_case(name))
    }

    /// The flat projection of the camera's coordinates (Web Mercator for the globe).
    pub fn flat(&self) -> projection::Flat {
        projection::Flat::of(&self.projection)
    }

    /// Tells each of its layers the system it draws them straight into
    /// ([`projection::Flat::direct_system`], `None` for most maps), so a layer held in another
    /// gives its places for edits and drawing as this map shows them
    /// ([`rustgis_data::Dataset::shown_in`]): a vertex handle or a new vertex lands on the line the
    /// map draws, not half a metre off it where the two systems' datums differ.
    pub fn note_shown_system(&mut self) {
        let system = self.flat().direct_system();
        for l in &mut self.layers {
            if l.dataset.shown_in != system {
                l.dataset.shown_in = system;
            }
        }
    }

    /// Longitude/latitude to the camera's coordinates; `None` outside the projection's area of
    /// use or where it folds.
    pub fn to_map(&self, c: Coord) -> Option<Coord> {
        self.flat().forward_checked(c)
    }

    /// [`Map::to_map`] for a measure that places no data (where a frame's centre falls): not
    /// noted as a conversion ([`projection::Flat::forward_checked_unnoted`]).
    pub fn to_map_unnoted(&self, c: Coord) -> Option<Coord> {
        self.flat().forward_checked_unnoted(c)
    }

    /// The camera's coordinates to longitude/latitude.
    pub fn to_lonlat(&self, m: Coord) -> Option<Coord> {
        self.flat().inverse(m)
    }

    /// [`Map::to_lonlat`] for a measure that places no data (the view's extent, a frame's
    /// centre): not noted as a conversion ([`projection::Flat::inverse_unnoted`]).
    pub fn to_lonlat_unnoted(&self, m: Coord) -> Option<Coord> {
        self.flat().inverse_unnoted(m)
    }

    /// The longitude/latitude at the centre of view: a measure, not noted as a conversion
    /// ([`projection::Flat::inverse_unnoted`]).
    pub fn center_lonlat(&self) -> Coord {
        self.flat().inverse_unnoted(self.camera.center).unwrap_or(Coord::new(0.0, 0.0))
    }

    /// Ground metres per logical pixel at the centre of view.
    pub fn ground_res(&self) -> f64 {
        self.ground_res_at(&self.camera)
    }

    /// Ground metres per logical pixel for another camera on this map (an export's view).
    pub fn ground_res_at(&self, camera: &Camera) -> f64 {
        camera.res * self.ground_per_unit(camera.center)
    }

    /// The celestial body the map is on (the Earth for an unknown id, or on a local engineering
    /// drawing's map, whose metres are never scaled by another body's radius).
    pub fn body(&self) -> &'static rustgis_geom::Body {
        if self.projection == Projection::Engineering {
            return rustgis_geom::Body::get("earth");
        }
        rustgis_geom::Body::get(&self.body)
    }

    /// The built-in basemap's (background, land, land outline, graticule) colours. The world
    /// outline is the Earth's, so on another body the background is plain: the land's grey, with
    /// no land drawn on it (#223). A blank basemap's paper colour (#2532) is its background and its
    /// land, on any body. A local engineering drawing's map is always on the blank paper: it has
    /// no place on the globe for land and water.
    pub fn palette(&self) -> (Rgba, Rgba, Rgba, Rgba) {
        if self.projection == Projection::Engineering {
            let (_, land, outline, grat) = Basemap::Blank.palette();
            let paper = self.paper.map(|c| Rgba::rgb(c.r(), c.g(), c.b())).unwrap_or(land);
            return (paper, paper, outline, grat);
        }
        let (water, land, outline, grat) = self.basemap.palette();
        if let Some(paper) = self.blank_paper() {
            return (paper, paper, outline, grat);
        }
        if self.body().is_earth() {
            return (water, land, outline, grat);
        }
        let l = ((u16::from(land.r()) * 3 + u16::from(land.g()) * 6 + u16::from(land.b())) / 10) as u8;
        let grey = Rgba::rgb(l, l, l);
        (grey, grey, Rgba::new(0, 0, 0, 0), grat)
    }

    /// The graticule's color: the one set for it, else the basemap palette's.
    pub fn graticule_rgba(&self) -> Rgba {
        self.graticule_color.unwrap_or(self.palette().3)
    }

    /// The blank basemap's paper colour, when the map is on the blank basemap and has one: always
    /// opaque, a file's translucent one included (the paper is the backdrop: nothing shows through).
    pub fn blank_paper(&self) -> Option<Rgba> {
        self.paper.filter(|_| self.basemap == Basemap::Blank).map(|c| Rgba::rgb(c.r(), c.g(), c.b()))
    }

    /// Whether the built-in world outline is drawn: where the palette's land and water differ, so
    /// not on the blank basemap or another body.
    pub fn draws_world_outline(&self) -> bool {
        let (water, land, ..) = self.palette();
        land != water
    }

    /// Ground metres on the map's body per map unit at a point in map coordinates: 1 on a local
    /// engineering drawing's map, whose units are its metres.
    pub fn ground_per_unit(&self, at: Coord) -> f64 {
        self.plane_ground_per_unit(at) * self.body().ratio()
    }

    /// The flat projection's ground metres per map unit at `at` ([`projection::Flat::ground_per_unit`]),
    /// before the body's size: 1 on a local engineering drawing's map, whose plane is laid on Web
    /// Mercator's but whose units are its own metres (#1971).
    pub fn plane_ground_per_unit(&self, at: Coord) -> f64 {
        if self.projection == Projection::Engineering { 1.0 } else { self.flat().ground_per_unit(at) }
    }

    /// Map scale denominator at the centre of view.
    pub fn scale(&self) -> f64 {
        self.ground_res() / rustgis_geom::PIXEL_M
    }

    /// Sets the resolution from a scale denominator.
    pub fn set_scale(&mut self, scale: f64) {
        if !scale.is_finite() || scale <= 0.0 {
            return;
        }
        let per = self.ground_per_unit(self.camera.center).max(1e-9);
        self.camera.res = scale * rustgis_geom::PIXEL_M / per;
        self.camera.clamp();
    }

    /// Points the flat map at a longitude/latitude extent with a margin. Whether it did: not for
    /// an empty extent or view, nor one the map's projection doesn't reach (the view unmoved).
    pub fn fit_lonlat(&mut self, e: &Extent, w: f64, h: f64) -> bool {
        if e.is_empty() || w <= 1.0 || h <= 1.0 {
            return false;
        }
        let flat = self.flat();
        if let projection::Flat::Mercator = flat {
            // Web Mercator fits any extent clamped to its 85°: one wholly past them would be a
            // strip along the edge, so isn't fitted.
            if e.min_y >= rustgis_geom::MAX_LAT || e.max_y <= -rustgis_geom::MAX_LAT {
                return false;
            }
            self.camera.fit_lonlat(e, w, h);
            return true;
        }
        let min_pad = if e.width() > 0.0 || e.height() > 0.0 { 1e-6 } else { 0.02 };
        let m = flat.unnoted().extent(&e.padded(0.06, min_pad));
        if m.is_empty() {
            return false;
        }
        self.camera.fit_extent(&m, w, h);
        true
    }

    /// Points the flat map at an extent in its own map coordinates with a margin, as
    /// [`Map::fit_lonlat`] does one in longitude/latitude. Whether it did: not for an empty extent
    /// or view.
    pub fn fit_map_extent(&mut self, m: &Extent, w: f64, h: f64) -> bool {
        if m.is_empty() || w <= 1.0 || h <= 1.0 {
            return false;
        }
        self.camera.fit_extent(&m.padded(0.06, 0.0), w, h);
        true
    }

    /// Switches projection, keeping the centre and the ground scale (as the scale bar reads it: a
    /// local engineering drawing's map in its own metres, #1971).
    /// Bookmarks move with it, so they still show the same place.
    pub fn set_projection(&mut self, p: Projection) {
        let old = self.flat().unnoted();
        let per_unit = |engineering: bool, flat: &projection::Flat, at: Coord| if engineering { 1.0 } else { flat.ground_per_unit(at) };
        let was = self.projection == Projection::Engineering;
        let ground_of = |c: &Camera| (old.inverse(c.center).unwrap_or(Coord::new(0.0, 0.0)), c.res * per_unit(was, &old, c.center));
        let camera = ground_of(&self.camera);
        let marks: Vec<_> = self.bookmarks.iter().map(|b| ground_of(&b.camera)).collect();
        // A label lock taken in another projection is let go (#4607): the next frame takes one
        // afresh, and says what it hides (only a flat Web Mercator map draws tile layers' labels).
        if self.projection != p {
            self.label_lock = None;
            self.label_lock_line_anchors.clear();
        }
        self.projection = p;
        let flat = self.flat().unnoted();
        let is = self.projection == Projection::Engineering;
        let place = |cam: &mut Camera, (center, ground): (Coord, f64)| {
            // A centre the new projection can't show moves to its origin.
            cam.center = flat.forward_checked(center).or_else(|| flat.forward(Coord::new(0.0, 0.0))).unwrap_or(Coord::new(0.0, 0.0));
            cam.res = ground / per_unit(is, &flat, cam.center).max(1e-9);
            cam.clamp();
        };
        place(&mut self.camera, camera);
        for (b, m) in self.bookmarks.iter_mut().zip(marks) {
            place(&mut b.camera, m);
        }
    }

    /// Union of all layers' extents (lon/lat).
    pub fn full_extent(&self) -> Extent {
        self.layers.iter().filter(|l| self.shows(l)).fold(Extent::EMPTY, |e, l| e.union(&l.extent()))
    }

    /// Union of the visible layers' shown extents (lon/lat): what Full Extent zooms to, narrowed by
    /// each layer's definition query.
    pub fn shown_extent(&self) -> Extent {
        self.layers.iter().filter(|l| self.shows(l)).fold(Extent::EMPTY, |e, l| e.union(&l.shown_extent()))
    }

    pub fn selection_count(&self) -> usize {
        self.layers.iter().map(|l| l.selection.len()).sum()
    }

    pub fn selection_extent(&self) -> Extent {
        self.layers.iter().fold(Extent::EMPTY, |e, l| e.union(&l.selection_extent()))
    }

    /// Clears visible row selections and ids parked for a streamed layer's next compatible read.
    pub fn clear_selection(&mut self) {
        for l in &mut self.layers {
            l.clear_selection();
        }
    }

    /// The place of the polygon layer a mask names (a layer's or a tile layer's, #2530): the first
    /// polygon layer of that name, whatever its case, as `layer.mask` finds it. `None` when there
    /// is none, so the mask leaves nothing out.
    pub fn mask_polygon_layer(&self, name: &str) -> Option<usize> {
        self.layers.iter().position(|l| l.name.eq_ignore_ascii_case(name) && l.geometry_type() == GeometryType::Polygon)
    }

    /// The ids of the layers the masks `names` ([`Layer::mask_names`]) name, hidden or not.
    pub fn masks_named<'a>(&self, names: impl Iterator<Item = &'a str>) -> std::collections::HashSet<u32> {
        names.filter_map(|n| self.layers.get(self.mask_polygon_layer(n)?)).map(|l| l.id).collect()
    }

    /// Whether the mask `by` names ([`Map::mask_polygon_layer`]) leaves out a point in the camera's
    /// coordinates, as a frame fills it at 1:`scale`: outside every one of its polygons, each with
    /// its own holes (even-odd), so where two of them overlap is inside. A feature its definition
    /// query, time window or display filters hide doesn't count, as for the frame. Only the shapes
    /// whose kept box ([`Layer::projected_extents`]) holds the point are read. `None` when it
    /// leaves nothing out there that this can tell: no polygon layer has that name (the layer is
    /// drawn whole), or its shapes are streamed from their source, which only a frame reads.
    pub fn mask_leaves_out(&mut self, by: &str, p: Coord, scale: f64) -> Option<bool> {
        let (flat, key) = (self.flat(), self.projection.code());
        let mi = self.mask_polygon_layer(by)?;
        let l = self.layers.get_mut(mi)?;
        if l.source.is_some() || l.dataset.windowed {
            return None;
        }
        // A stopped pass answers nothing.
        let drawn = match l.has_drawn_filter(scale) {
            true => Some(l.drawn_rows_checked(scale).ok()?),
            false => None,
        };
        l.projected_in(&flat, &key);
        let (boxes, shapes) = (l.projected_extents(), l.projected_cache());
        let covered = l.projected_rows_where(|e| e.contains(p)).into_iter().any(|row| {
            let mut inside = false;
            if drawn.as_ref().is_none_or(|d| d.get(row) != Some(&false))
                && let Some(Geometry::Polygon(polys)) = shapes.get(row).as_deref()
                && boxes.get(row).is_none_or(|e| e.contains(p))
            {
                for ring in polys.iter().flatten() {
                    // Split at non-finite vertices and close each finite run, matching the
                    // renderer's `Ctx::ring_path`.
                    for run in ring.split(|c| !c.is_finite()) {
                        inside ^= rustgis_data::geometry::ring_contains(run, p);
                    }
                }
            }
            inside
        });
        Some(!covered)
    }

    /// The feature drawn on top under a point in the camera's coordinates, among the visible layers
    /// `keep` accepts: (layer id, row). Draw order and the rows drawn are those of [`Map::hits_at`].
    pub fn hit(&mut self, p: Coord, tol: f64, scale: f64, keep: impl Fn(&Layer) -> bool) -> Option<(u32, usize)> {
        self.hits_at(p, tol, scale, keep, true, 1).into_iter().next()
    }

    /// As [`Map::hit`], with the rows a click selects: those of the cluster hit, all of them, when
    /// it is a cluster's circle (#882 piece 8c), else the row hit; from the one grouping the hit
    /// test makes.
    pub fn hit_rows(&mut self, p: Coord, tol: f64, scale: f64, keep: impl Fn(&Layer) -> bool) -> Option<(u32, usize, Vec<usize>)> {
        let mut cluster = None;
        let (id, row) = self.hits_at_noting(p, tol, scale, keep, true, 1, &mut cluster).into_iter().next()?;
        Some((id, row, cluster.unwrap_or_else(|| vec![row])))
    }

    /// Every feature under a point in the visible layers `keep` accepts: top layer first and, in
    /// a layer, the one drawn on top first. At most `limit` of them; with `first_layer`, only
    /// those of the top layer with any. A shape whose kept box ([`Layer::projected_extents`]) is
    /// farther than `tol` (and a rounding margin, see `box_may_hit`) isn't read: so one with a
    /// place the projection can't show (its ring has a gap, through which its inside would run on
    /// past it) is hit only in or near its box, as it is drawn.
    pub fn hits_at(
        &mut self,
        p: Coord,
        tol: f64,
        scale: f64,
        keep: impl Fn(&Layer) -> bool,
        first_layer: bool,
        limit: usize,
    ) -> Vec<(u32, usize)> {
        self.hits_at_noting(p, tol, scale, keep, first_layer, limit, &mut None)
    }

    /// [`Map::hits_at`], noting in `first_cluster` the rows of the cluster the first hit is drawn
    /// in, when it is a cluster's.
    #[expect(clippy::too_many_arguments, reason = "hits_at's, and where to note the first hit's cluster")]
    fn hits_at_noting(
        &mut self,
        p: Coord,
        tol: f64,
        scale: f64,
        keep: impl Fn(&Layer) -> bool,
        first_layer: bool,
        limit: usize,
        first_cluster: &mut Option<Vec<usize>>,
    ) -> Vec<(u32, usize)> {
        let (flat, key, camera, clip) = (self.flat(), self.projection.code(), self.camera, self.view_clip());
        let on_globe = self.projection.is_globe();
        let mut out = Vec::new();
        // Top first, as drawn: a higher depth priority is above whatever the order.
        let mut order: Vec<usize> = (0..self.layers.len()).collect();
        order.sort_by_key(|i| std::cmp::Reverse(self.layers.get(*i).map_or(0, |l| l.priority)));
        let held = self.held_by_group(scale);
        for i in order {
            let Some(l) = self.layers.get_mut(i) else { continue };
            if out.len() >= limit || (first_layer && !out.is_empty()) {
                break;
            }
            if !l.visible || !l.in_scale_range(scale) || held.contains(&l.id) || !keep(l) {
                continue;
            }
            // Only features drawn: the definition query and the display filters let them through.
            let rows = l.drawn_rows(scale);
            let id = l.id;
            l.projected_in(&flat, &key);
            // Clusters are drawn over the layer's points alone: a click on one reaches all its
            // points, which aren't drawn themselves. A displaced point is reached where its
            // symbol is drawn, not at its own place.
            let groups = drawn_groups(l, &rows, &camera, scale, clip, on_globe.then_some(&flat), Near::Point(p, tol));
            for (row, place, radius) in groups.displaced.iter().rev() {
                if out.len() >= limit {
                    break;
                }
                if seam_dx(place.x - p.x, on_globe).hypot(place.y - p.y) <= radius + tol {
                    out.push((id, *row));
                }
            }
            for (middle, radius, members) in groups.clusters.iter().rev() {
                if out.len() >= limit {
                    break;
                }
                if (middle.0 - p.x).hypot(middle.1 - p.y) <= radius + tol {
                    if out.is_empty() {
                        *first_cluster = Some(members.clone());
                    }
                    out.extend(members.iter().map(|&row| (id, row)).take(limit - out.len()));
                }
            }
            let (boxes, shapes) = (l.projected_extents(), l.projected_cache());
            // The rows whose kept box may be hit, through the layer's index: a point's box is
            // within the tolerance whenever the point is, so none hit is left out.
            let hits = l
                .projected_rows_where(|e| box_may_hit(e, p, tol))
                .rev()
                .filter(|row| {
                    // A point is measured sooner than its box.
                    let near = |g: &Geometry| matches!(g, Geometry::Point(_)) || boxes.get(*row).is_none_or(|e| box_may_hit(e, p, tol));
                    rows.get(*row) == Some(&true)
                        && groups.moved.binary_search(row).is_err()
                        && shapes.get(*row).is_some_and(|g| near(&g) && g.hit(p, tol))
                })
                .map(|row| (id, row));
            out.extend(hits.take(limit.saturating_sub(out.len())));
        }
        out
    }

    /// The rows of layer `id` not drawn at their own place at this view and `scale` (#882 piece
    /// 8c): those in its clusters of more than one point, or displaced around their group's
    /// middle, which [`Map::hits_at`] and [`Map::hits_in`] reach where they are drawn; none for a
    /// layer drawn with neither.
    pub fn clustered_rows(&mut self, id: u32, scale: f64) -> Vec<usize> {
        let (flat, key, camera, clip) = (self.flat(), self.projection.code(), self.camera, self.view_clip());
        let on_globe = self.projection.is_globe();
        let Some(l) = self.layer_mut(id).filter(|l| l.clusters().is_some() || l.displacement().is_some()) else {
            return Default::default();
        };
        let rows = l.drawn_rows(scale);
        l.projected_in(&flat, &key);
        drawn_groups(l, &rows, &camera, scale, clip, on_globe.then_some(&flat), Near::None).moved
    }

    /// View Clipping's centre (longitude/latitude) and distance in metres, when it is on: the
    /// renderer draws nothing entirely beyond it ([`within_view_distance`]).
    fn view_clip(&self) -> Option<(Coord, f64)> {
        self.view.clip_distance.and_then(|d| Some((self.to_lonlat(self.camera.center)?, d)))
    }

    /// Layers eligible for map selection, including the visibility and scale of their groups.
    pub fn selectable_layers(&mut self, scale: f64) -> impl Iterator<Item = &mut Layer> + '_ {
        let held = self.held_by_group(scale);
        self.layers.iter_mut().filter(move |l| l.visible && l.selectable && l.in_scale_range(scale) && !held.contains(&l.id))
    }

    /// Rows of each selectable, visible layer inside a rectangle in the camera's coordinates. A
    /// shape whose kept box ([`Layer::projected_extents`]) misses it isn't read.
    pub fn hits_in(&mut self, e: &Extent, scale: f64) -> Vec<(u32, Vec<usize>)> {
        let (flat, key, camera, clip) = (self.flat(), self.projection.code(), self.camera, self.view_clip());
        let on_globe = self.projection.is_globe();
        let mut out = Vec::new();
        for l in self.selectable_layers(scale) {
            // Only features drawn: the definition query and the display filters let them through.
            let rows = l.drawn_rows(scale);
            let id = l.id;
            l.projected_in(&flat, &key);
            // A cluster the rectangle reaches brings all its points, a displaced point's symbol
            // its point (#882 piece 8c).
            let groups = drawn_groups(l, &rows, &camera, scale, clip, on_globe.then_some(&flat), Near::Rect(*e));
            // The rectangle's place nearest a circle's middle lies within its radius. (An empty
            // rectangle, one the projection can't show, reaches none.)
            let reaches =
                |m: (f64, f64), r: f64| !e.is_empty() && (m.0.clamp(e.min_x, e.max_x) - m.0).hypot(m.1.clamp(e.min_y, e.max_y) - m.1) <= r;
            let mut hits: Vec<usize> =
                groups.clusters.iter().filter(|(m, r, _)| reaches(*m, *r)).flat_map(|(_, _, members)| members.iter().copied()).collect();
            // On the globe a symbol by the antimeridian is measured from the rectangle's side of it.
            let middle = (e.min_x + e.max_x) / 2.0;
            let near = |x: f64| middle + seam_dx(x - middle, on_globe);
            hits.extend(groups.displaced.iter().filter(|(_, at, r)| reaches((near(at.x), at.y), *r)).map(|(row, ..)| *row));
            let (boxes, shapes) = (l.projected_extents(), l.projected_cache());
            hits.extend(l.projected_rows_where(|b| b.intersects(e)).filter(|r| {
                rows.get(*r) == Some(&true)
                    && groups.moved.binary_search(r).is_err()
                    && shapes.get(*r).is_some_and(|g| boxes.get(*r).is_none_or(|b| b.intersects(e)) && g.intersects_extent(e))
            }));
            hits.sort_unstable();
            if !hits.is_empty() {
                out.push((id, hits));
            }
        }
        out
    }
}

/// Leaves out of `rows` the features of `dataset` entirely beyond `d` metres of `centre` (the
/// map's view distance, lon/lat): one reaching into it (its box's nearest point within the
/// distance) is kept, one with no geometry isn't.
#[expect(
    clippy::disallowed_methods,
    reason = "View Clipping's draw distance, tested for each feature every frame: a cut-off, not a measurement, within 0.6% of the ellipsoid's at its edge; the renderer, the map's hit tests and the map view test it alike"
)]
pub fn within_view_distance(rows: &mut [bool], dataset: &rustgis_data::Dataset, centre: Coord, d: f64) {
    // A local engineering drawing is clipped by planar metres on its own plane, never through a
    // Mercator latitude cosine (#1971).
    if dataset.coord_crs() == rustgis_data::raster::Crs::Engineering {
        let local = rustgis_geom::lonlat_to_merc_unclamped(centre);
        for (r, keep) in rows.iter_mut().enumerate() {
            if *keep {
                let e = dataset.features.row(r).map(rustgis_data::RowRef::extent).filter(|e| !e.is_empty());
                *keep = local.is_finite()
                    && e.is_some_and(|e| {
                        let near = Coord::new(local.x.clamp(e.min_x, e.max_x), local.y.clamp(e.min_y, e.max_y));
                        (local.x - near.x).hypot(local.y - near.y) <= d
                    });
            }
        }
        return;
    }
    // Each box in longitude/latitude, from the dataset's own coordinates: none is drawn when they
    // can't be converted, as `Layer::projected_in` draws none.
    let to = dataset.drawn_conversion().ok();
    for (r, keep) in rows.iter_mut().enumerate() {
        if *keep {
            let e = dataset
                .features
                .row(r)
                .filter(|f| f.has_geometry())
                .and_then(|f| to.as_ref().map(|t| t.feature_extent(&f.extent())))
                .filter(|e| !e.is_empty());
            *keep = e.is_some_and(|e| {
                let near = Coord::new(centre.x.clamp(e.min_x, e.max_x), centre.y.clamp(e.min_y, e.max_y));
                rustgis_geom::haversine_m(centre, near) <= d
            });
        }
    }
}

/// What a layer's clusters or displacement draw at a view (#882 piece 8c), grouped as the
/// renderer groups them: in the map's coordinates at `camera`'s map units a pixel, after View
/// Clipping.
#[derive(Default)]
struct DrawnGroups {
    /// Clusters of more than one point: the circle's middle, its radius and its points.
    clusters: Vec<((f64, f64), f64, Vec<usize>)>,
    /// The points of displaced groups of more than one: each row, where its symbol is drawn and
    /// the symbol's radius.
    displaced: Vec<(usize, Coord, f64)>,
    /// The rows not drawn at their own place: those of either, ascending.
    moved: Vec<usize>,
}

/// What a hit test asks [`drawn_groups`] about, in the map's coordinates: only the displaced
/// groups whose symbols may reach it are laid out, so a click on a layer of many groups lays out
/// one or two.
#[derive(Clone, Copy)]
enum Near {
    /// A click, and how far from it a symbol is still hit.
    Point(Coord, f64),
    /// A selection rectangle.
    Rect(Extent),
    /// No displaced group: only which rows are moved.
    None,
}

/// `globe`: the flat projection of a map shown on the globe, whose renderer places a displaced
/// point's symbol on the screen around where the globe shows its group's middle. `near`: where the
/// displaced points' symbols are looked for.
fn drawn_groups(
    l: &Layer,
    rows: &[bool],
    camera: &camera::Camera,
    scale: f64,
    clip: Option<(Coord, f64)>,
    globe: Option<&projection::Flat>,
    near: Near,
) -> DrawnGroups {
    let (distance, cluster_size) = match (l.clusters(), l.displacement()) {
        (Some(c), _) => {
            let (distance, size) = c.drawn();
            (distance, Some(size))
        }
        (None, Some(d)) => (d.drawn().0, None),
        (None, None) => return DrawnGroups::default(),
    };
    let res = camera.res;
    // View Clipping leaves out what the renderer leaves out before grouping.
    let clipped;
    let rows = match clip {
        Some((centre, d)) => {
            let mut r = rows.to_vec();
            within_view_distance(&mut r, &l.dataset, centre, d);
            clipped = r;
            &clipped[..]
        }
        None => rows,
    };
    let mut grouping = effects::ClusterGrouping::new(distance * res);
    let mut went: Vec<(usize, usize)> = Vec::new();
    // A point whose class is switched off isn't grouped, as the renderer leaves it.
    let styler = l.styler(Some(scale));
    for (row, g) in l.projected_cache().iter().enumerate() {
        if rows.get(row) != Some(&true) {
            continue;
        }
        let Some(c) = g.as_ref().and_then(|g| effects::cluster_point(g)) else { continue };
        if styler.switched_off(row) {
            continue;
        }
        if let Some(k) = grouping.add(c.x, c.y) {
            went.push((row, k));
        }
    }
    let groups = grouping.groups();
    let mut out = DrawnGroups::default();
    // The rows of groups of more than one, by group and in row order (a stable sort): none kept
    // for a point alone.
    went.retain(|(_, k)| groups.get(*k).is_some_and(|g| g.count > 1));
    // (In row order: ascending.)
    out.moved = went.iter().map(|(row, _)| *row).collect();
    went.sort_by_key(|(_, k)| *k);
    let grouped = went.chunk_by(|a, b| a.1 == b.1).filter_map(|run| {
        let g = groups.get(run.first()?.1)?;
        Some((g, run.iter().map(|(row, _)| *row).collect::<Vec<usize>>()))
    });
    let factor = f64::from(l.size_factor(scale));
    match (cluster_size, l.displacement()) {
        (Some(size), _) => {
            let radius = size / 2.0 * res * factor;
            out.clusters = grouped.map(|(g, m)| (g.middle(), radius, m)).collect();
        }
        (None, Some(d)) => {
            // Each point's symbol placed around the middle on the page, as the renderer places it.
            let (_, _, gap, _) = d.drawn();
            // The globe's sizes are relative to its centre of view: any view size does.
            let sphere = globe.map(|f| (f, globe::Globe::new(camera, 1000.0, 1000.0)));
            // Where the query is, in page pixels: on the globe on its screen, else on the camera's
            // ground. None: anywhere (a place the globe doesn't show).
            let page = |c: Coord| match &sphere {
                Some((f, gl)) => f.inverse(c).and_then(|c| gl.forward(c)),
                None => Some(camera.ground_px(c)),
            };
            let asked: Option<Option<Extent>> = match near {
                Near::None => None,
                Near::Point(p, tol) => Some(page(p).map(|(u, v)| Extent::new(u, v, u, v).padded(0.0, tol / res))),
                Near::Rect(e) if e.is_empty() => None,
                // On the globe a rectangle's sides curve past the box of its corners: bounded by
                // places along them, with room for the curve between two; every group where the
                // globe doesn't show one of them.
                Near::Rect(e) if sphere.is_some() => Some(globe_rect_bound(&e, page)),
                Near::Rect(e) => Some(
                    [(e.min_x, e.min_y), (e.max_x, e.min_y), (e.min_x, e.max_y), (e.max_x, e.max_y)]
                        .into_iter()
                        .map(|(x, y)| page(Coord::new(x, y)))
                        .collect::<Option<Vec<_>>>()
                        .map(|c| c.into_iter().fold(Extent::EMPTY, |b, (u, v)| b.union(&Extent::new(u, v, u, v)))),
                ),
            };
            let Some(asked) = asked else { return out };
            for (g, m) in grouped {
                let sizes: Vec<f64> = m.iter().map(|&r| f64::from(styler.symbol(r).size).max(0.0)).collect();
                let side = sizes.iter().copied().fold(0.0, f64::max);
                let (mx, my) = g.middle();
                let middle = Coord::new(mx, my);
                // A group whose symbols can't reach the query isn't laid out.
                let reach = effects::displaced_reach(m.len(), side, d.drawn_centre(), gap, d.placement) * factor;
                if let (Some(q), Some((u, v))) = (asked, page(middle))
                    && (u.clamp(q.min_x, q.max_x) - u).hypot(v.clamp(q.min_y, q.max_y) - v) > reach + 1.0
                {
                    continue;
                }
                let layout = effects::displaced_layout(m.len(), side, d.drawn_centre(), gap, d.placement);
                // Where a place `(dx, dy)` page pixels from the middle is on the map: on the globe
                // through its screen, as drawn there, else through the camera's ground.
                let shown = sphere.as_ref().and_then(|(f, gl)| Some((*f, gl, gl.forward(f.inverse(middle)?)?)));
                let (u, v) = camera.ground_px(middle);
                let place = |dx: f64, dy: f64| match &shown {
                    Some((f, gl, (sx, sy))) => gl.inverse(sx + dx * factor, sy + dy * factor).and_then(|c| f.forward_checked(c)),
                    None if sphere.is_some() => None,
                    None => Some(camera.ground_to_map(u + dx * factor, v + dy * factor)),
                };
                for ((row, size), (dx, dy)) in m.iter().zip(sizes).zip(layout.offsets) {
                    let Some(at) = place(dx, dy) else { continue };
                    let flat_radius = size / 2.0 * res * factor;
                    let radius = match &shown {
                        Some(_) => {
                            let h = size / 2.0;
                            let sides = [(h, 0.0), (-h, 0.0), (0.0, h), (0.0, -h)].map(|(sx, sy)| place(dx + sx, dy + sy));
                            globe_symbol_radius(at, sides, flat_radius)
                        }
                        None => flat_radius,
                    };
                    out.displaced.push((*row, at, radius));
                }
            }
        }
        (None, None) => {}
    }
    out
}

/// The box on the page of a rectangle `e` of the map shown on the globe, `page` placing a map
/// coordinate on the globe's screen: of [`GLOBE_RECT_SAMPLES`] places along each side, grown by a
/// 50th of its size for the curve between two (far more than a side 1/64 of a turn bows away from
/// its chord). None where the globe doesn't show one of them: the part of the rectangle shown
/// then ends at the globe's edge, which no place along its sides bounds, so every group is laid
/// out, on purpose (a place a grouped point, about 32 bytes, beside the grouping's 108 the hit
/// test holds anyway, as the PR's memory section says).
fn globe_rect_bound(e: &Extent, page: impl Fn(Coord) -> Option<(f64, f64)>) -> Option<Extent> {
    let n = GLOBE_RECT_SAMPLES;
    let along = |t: f64| {
        let (x, y) = (e.min_x + e.width() * t, e.min_y + e.height() * t);
        [Coord::new(x, e.min_y), Coord::new(x, e.max_y), Coord::new(e.min_x, y), Coord::new(e.max_x, y)]
    };
    let mut b = Extent::EMPTY;
    for i in 0..=n {
        for c in along(i as f64 / n as f64) {
            let (u, v) = page(c)?;
            b = b.union(&Extent::new(u, v, u, v));
        }
    }
    Some(b.padded(0.02, 1.0))
}

/// How many places along each side of a rectangle bound it on the globe ([`globe_rect_bound`]).
const GLOBE_RECT_SAMPLES: usize = 64;

/// How far a displaced point's symbol drawn on the globe reaches on the map from `at`, its place:
/// as far as the farthest of its four `sides` the globe shows (across the antimeridian the short
/// way round); `flat`, as on a flat map, where it shows none of them.
fn globe_symbol_radius(at: Coord, sides: [Option<Coord>; 4], flat: f64) -> f64 {
    sides.into_iter().flatten().map(|r| seam_dx(r.x - at.x, true).hypot(r.y - at.y)).reduce(f64::max).unwrap_or(flat)
}

/// An east-west distance on the map, on the globe the short way round the antimeridian (where its
/// Web Mercator world wraps), else as it is.
fn seam_dx(dx: f64, on_globe: bool) -> f64 {
    if !on_globe {
        return dx;
    }
    let world = 2.0 * std::f64::consts::PI * rustgis_geom::MERCATOR_R;
    (dx + world / 2.0).rem_euclid(world) - world / 2.0
}

/// Whether a shape with the box `e` can be within `tol` of `p` ([`Geometry::hit`]): false only
/// when it can't. The box is widened by a little more than `tol`, as the place of a segment nearest
/// to `p` is rounded, so `hit` may find one at the very limit a hair outside its own box.
fn box_may_hit(e: &Extent, p: Coord, tol: f64) -> bool {
    let tol = tol.abs();
    // Some thousands of times the rounding of the largest coordinate that goes into a distance:
    // 0.02 mm on Web Mercator.
    let size = e.min_x.abs().max(e.max_x.abs()).max(e.min_y.abs()).max(e.max_y.abs()).max(tol);
    e.padded(0.0, tol + size * 1e-12).contains(p)
}

/// The reference scales a layer takes (1:N), as [`Layer::reference_scale`].
pub const REFERENCE_SCALES: (f64, f64) = (1.0, 1e9);

/// The most a reference scale shrinks or grows a layer's sizes ([`Layer::size_factor`]): zoomed
/// far in, its lines would otherwise be drawn thousands of pixels wide.
pub const SIZE_FACTORS: (f64, f64) = (0.01, 32.0);

/// A [`Layer::no_fill`] this version doesn't know (a later variant, another type, or edited by
/// hand) reads as off, rather than failing the whole project.
fn de_no_fill<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<NoFill>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Read {
        Known(NoFill),
        Other(serde::de::IgnoredAny),
    }
    Ok(match Option::<Read>::deserialize(d)? {
        Some(Read::Known(how)) => Some(how),
        Some(Read::Other(_)) => fills::kept_or_unread(true, None),
        None => None,
    })
}

/// [`Layer::hidden_fills`] that don't read as this version keeps them read as none kept, rather
/// than failing the whole project; Restore Fill then says what it couldn't put back. Fills left
/// out so count none of their levels.
fn de_hidden_fills<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<HiddenFills>, D::Error> {
    let v = Option::<serde_json::Value>::deserialize(d)?;
    Ok(v.and_then(|v| fills::kept_or_unread(true, fills::counted_if_read(|| serde_json::from_value(v)).ok())))
}

/// [`HiddenFills::class_fills`] read as a layer's own fill stacks are: each stack at most
/// [`fills::MAX_FILLS`], so a saved stack Restore Fill would refuse still opens.
fn de_class_fills<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<(symbology::ClassRef, Vec<fills::FillLayer>)>, D::Error> {
    #[derive(Deserialize)]
    struct Saved(symbology::ClassRef, #[serde(deserialize_with = "fills::de_fills")] Vec<fills::FillLayer>);
    Ok(Vec::<Saved>::deserialize(d)?.into_iter().map(|Saved(class, f)| (class, f)).collect())
}

/// Reads a layer's reference scale as `layer.referenceScale` would leave it: one out of
/// [`REFERENCE_SCALES`] (or not a number) is none. A project file is hostile input.
fn de_reference_scale<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    // (The engine says it, with the layers it is of: `refused_reference_scales`.)
    let v: Option<f64> = Option::deserialize(d)?;
    Ok(v.filter(|r| (REFERENCE_SCALES.0..=REFERENCE_SCALES.1).contains(r)))
}

impl Map {
    /// Offers each persisted address and local path once, before any output mutation.
    pub fn slots(&self) -> Vec<Slot<'_>> {
        let Map {
            name: _,
            offline_area_id: _,
            layers,
            service_groups,
            groups: _,
            basemap: _,
            paper: _,
            tiles,
            camera: _,
            bookmarks: _,
            themes: _,
            graticule: _,
            graticule_type: _,
            graticule_crs: _,
            graticule_on_top: _,
            graticule_color: _,
            projection: _,
            popup_mode: _,
            label_display: _,
            label_lock: _,
            label_lock_line_anchors: _,
            editing: _,
            swipe: _,
            view,
            thumbnail: _,
            animation: _,
            time: _,
            body: _,
            next_layer_id: _,
            instance_id: _,
            group_instances: _,
            reads_left: _,
            drawn_as: _,
        } = self;
        let mut out = Vec::new();
        for (group, g) in service_groups.iter().enumerate() {
            let ServiceGroup { id: _, name: _, url, kind: _, anonymous: _, expanded: _, children } = g;
            out.push(Slot { at: SlotPos::Group { group, child: None }, value: url, address: true, local_path: false });
            for (child, c) in children.iter().enumerate() {
                let ServiceChild { layer: _, collection: _, source_url } = c;
                out.push(Slot { at: SlotPos::Group { group, child: Some(child) }, value: source_url, address: true, local_path: false });
            }
        }
        for (tile, t) in tiles.iter().enumerate() {
            out.extend(t.output_slots().into_iter().map(|(role, value, local_path)| Slot {
                at: SlotPos::Tile { tile, role },
                value,
                address: true,
                local_path,
            }));
        }
        let view::ViewSettings {
            effects: _,
            color_vision: _,
            wireframe: _,
            clip_distance: _,
            terrain,
            fast: _,
            navigator: _,
            first_person: _,
        } = view;
        if let Some(view::Terrain { source, exaggeration: _, block: _, water: _ }) = terrain {
            match source {
                view::TerrainSource::Tiles { url, encoding: _ } => {
                    out.push(Slot { at: SlotPos::Terrain, value: url, address: true, local_path: false })
                }
                view::TerrainSource::Layer(_) => {}
            }
        }
        for (layer, l) in layers.iter().enumerate() {
            out.extend(l.output_slots().into_iter().map(|(role, value, address, local_path)| Slot {
                at: SlotPos::Layer { layer, role },
                value,
                address,
                local_path,
            }));
        }
        out
    }

    /// Resolves only the recorded location; never rediscovers or reclassifies a written value.
    pub fn slot_mut(&mut self, at: &SlotPos) -> Option<&mut String> {
        match at {
            SlotPos::Group { group, child } => {
                let g = self.service_groups.get_mut(*group)?;
                match child {
                    Some(c) => Some(&mut g.children.get_mut(*c)?.source_url),
                    None => Some(&mut g.url),
                }
            }
            SlotPos::Tile { tile, role } => self.tiles.get_mut(*tile)?.output_slot_mut(*role),
            SlotPos::Terrain => match &mut self.view.terrain.as_mut()?.source {
                view::TerrainSource::Tiles { url, encoding: _ } => Some(url),
                view::TerrainSource::Layer(_) => None,
            },
            SlotPos::Layer { layer, role } => self.layers.get_mut(*layer)?.output_slot_mut(*role),
        }
    }
}

impl Layer {
    /// Classifies each whole owning field once; equal addresses in different fields stay distinct.
    pub fn output_slots(&self) -> Vec<(LayerRole, &str, bool, bool)> {
        let Layer {
            id: _,
            name: _,
            visible: _,
            dataset,
            renderer: _,
            labels: _,
            transparency: _,
            min_scale: _,
            max_scale: _,
            definition_query: _,
            time: _,
            selection: _,
            expanded: _,
            selectable: _,
            graphics: _,
            blend: _,
            feature_blend: _,
            mask: _,
            raster_mask: _,
            joins: _,
            shadow: _,
            glow: _,
            tone: _,
            display_filters: _,
            aggregation: _,
            extrusion: _,
            merged: _,
            inverted: _,
            line_strokes: _,
            fill_layers: _,
            no_fill: _,
            hidden_fills: _,
            stroke_levels: _,
            fill_outline_level: _,
            marker_rotation: _,
            symbol_by: _,
            size_by: _,
            reference_scale: _,
            priority: _,
            design: _,
            raster,
            source,
            postgis,
            gpkg,
            synced: _,
            connection: _,
            anonymous: _,
            credit: _,
            credit_sources: _,
            exclusions: _,
            instance_id: _,
            projected: _,
            projected_own: _,
            display: _,
            display_rejected: _,
            display_shapes: _,
            display_levels: _,
            projected_extents: _,
            projected_vertices: _,
            thinned: _,
            projected_rev: _,
            projected_shapes: _,
            projected_for: _,
            projected_crs: _,
            merged_shapes: _,
            lonlat: _,
            unplaced: _,
            flat_unplaced: _,
            extent_cache: _,
            areas_cache: _,
            row_boxes: _,
            hit_index: _,
            drawn: _,
            view_memory: _,
            geometry_kinds: _,
            query_mask: _,
            legend_classes: _,
            geometry_rev: _,
            cache_gen: _,
            levels_unread: _,
            stroke_reads: _,
            replacement_rev: _,
            diagram: _,
            postgis_server_id: _,
        } = self;
        let mut out = Vec::new();
        let rustgis_data::Dataset {
            name: _,
            geometry_type: _,
            fields: _,
            features: _,
            source: provenance,
            dbf_encoding: _,
            crs: _,
            crs_incomplete: _,
            zm_dropped: _,
            windowed: _,
            held_in: _,
            crs_block: _,
            shown_in: _,
            polygon_on_left: _,
        } = dataset;
        if let Some(v) = provenance {
            out.push((LayerRole::Dataset, v.as_str(), true, paths::is_local(v)));
        }
        if let Some(s) = source {
            out.extend(s.output_slots());
        }
        if let Some(r) = raster {
            out.extend(r.output_slots());
        }
        if let Some(g) = gpkg {
            out.push((LayerRole::GpkgPath, g.path.as_str(), false, paths::is_local(&g.path)));
        }
        if let Some(pg) = postgis {
            out.push((LayerRole::PostgisEditDatabase, pg.origin.database.as_str(), true, false));
        }
        out
    }

    /// Allocation-free resolution, valid while the layer's structure is held unchanged.
    pub fn output_slot_mut(&mut self, role: LayerRole) -> Option<&mut String> {
        match role {
            LayerRole::Dataset => self.dataset.source.as_mut(),
            LayerRole::Streamed
            | LayerRole::GdalPath
            | LayerRole::DuckDbDatabase
            | LayerRole::DuckDbSql
            | LayerRole::PostgisDatabase
            | LayerRole::MysqlDatabase
            | LayerRole::SqlServerDatabase => self.source.as_mut()?.output_slot_mut(role),
            LayerRole::Raster | LayerRole::ZarrStore | LayerRole::RowsAddress => self.raster.as_mut()?.output_slot_mut(role),
            LayerRole::GpkgPath => Some(&mut self.gpkg.as_mut()?.path),
            LayerRole::PostgisEditDatabase => Some(&mut self.postgis.as_mut()?.origin.database),
        }
    }
}

/// A layer's extent in longitude/latitude for its rows at a geometry revision in a coordinate
/// system ([`Layer::extent`]), behind a lock, as it is worked out through `&self`.
#[derive(Debug, Default)]
struct ExtentCache(std::sync::Mutex<Option<ExtentKept>>);

#[derive(Clone, Debug)]
struct ExtentKept {
    rev: u64,
    /// Which geometry the extent describes, without keeping the rows alive.
    shapes: std::sync::Weak<()>,
    len: usize,
    crs: Crs,
    /// Found on first ask, as the count is, so neither costs a layer that needs only the other.
    extent: Option<Extent>,
    /// The rows with no place to draw: no shape, or one with no coordinates
    /// ([`ExtentCache::placeless`]).
    placeless: Option<usize>,
}

impl Clone for ExtentCache {
    fn clone(&self) -> Self {
        ExtentCache(std::sync::Mutex::new(self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()))
    }
}

impl ExtentCache {
    /// What is kept for `ds` at revision `rev`, replaced by an empty record when its rows,
    /// revision or system have changed since.
    fn fitted<'a>(kept: &'a mut Option<ExtentKept>, ds: &Dataset, rev: u64) -> &'a mut ExtentKept {
        let crs = ds.coord_crs();
        let (shapes, len) = (ds.features.geometry_key(), ds.features.len());
        let fits = kept.as_ref().is_some_and(|k| k.shapes.ptr_eq(&shapes) && (k.rev, k.len, k.crs) == (rev, len, crs));
        if !fits {
            *kept = None;
        }
        kept.get_or_insert_with(|| ExtentKept { rev, shapes, len, crs, extent: None, placeless: None })
    }

    /// Already kept [`Dataset::lonlat_extent`] of `ds` at revision `rev`, without scanning on a
    /// cache miss.
    fn peek(&self, ds: &Dataset, rev: u64) -> Option<Extent> {
        let crs = ds.coord_crs();
        let (shapes, len) = (ds.features.geometry_key(), ds.features.len());
        let kept = self.0.lock().unwrap_or_else(|e| e.into_inner());
        kept.as_ref().filter(|k| k.shapes.ptr_eq(&shapes) && (k.rev, k.len, k.crs) == (rev, len, crs)).and_then(|k| k.extent)
    }

    /// [`Dataset::lonlat_extent`] of `ds` at revision `rev`, kept until its rows, revision or
    /// system change.
    fn get(&self, ds: &Dataset, rev: u64) -> Extent {
        // Longitude/latitude rows are kept too: boxing them walks every place, which a legend
        // beside a frame asks for each time it is drawn (#4495).
        let mut kept = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let record = Self::fitted(&mut kept, ds, rev);
        *record.extent.get_or_insert_with(|| ds.lonlat_extent())
    }

    /// How many of `ds`'s rows have no place to draw (#4663): no shape, or one with no
    /// coordinate that is a number, which no frame's ground meets. Kept as the extent is, which
    /// skips them too, so a legend beside a frame can tell that the extent holds every row. One
    /// walk over the rows per geometry, each looking only as far as its first place.
    fn placeless(&self, ds: &Dataset, rev: u64) -> usize {
        let mut kept = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let record = Self::fitted(&mut kept, ds, rev);
        *record.placeless.get_or_insert_with(|| ds.features.rows().filter(|r| r.geometry().is_none_or(|g| !has_place(&g))).count())
    }
}

/// Whether `g` has a place a frame's ground can meet: a coordinate that is a number, as
/// [`Extent::expand`] takes it, found without boxing the shape (the first one ends the look).
fn has_place(g: &Geometry) -> bool {
    match g {
        Geometry::Point(c) => c.is_finite(),
        Geometry::MultiPoint(v) => v.iter().any(|c| c.is_finite()),
        Geometry::Line(parts) => parts.iter().flatten().any(|c| c.is_finite()),
        Geometry::Polygon(polys) => polys.iter().flatten().flatten().any(|c| c.is_finite()),
    }
}

/// A pending ambiguous-area count for a pole-reaching layer whose cache is cold (#4381),
/// prepared with O(1) `Arc`-shared features and run off the window thread with progress and Cancel.
pub struct AreasMeasure {
    rev: u64,
    shapes: std::sync::Weak<()>,
    len: usize,
    crs: Crs,
    features: rustgis_data::Features,
}

impl AreasMeasure {
    /// How many features this measure scans.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether there are no features to scan.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Counts ambiguous polygon rings across the layer's features, reporting progress and
    /// stopping on Cancel.
    pub fn run(&self) -> rustgis_data::Result<source::AmbiguousAreas> {
        source::AmbiguousAreas::try_from_features_in(&self.features, self.crs)
    }
}

/// A layer's ambiguous polygon areas for its rows at a geometry revision in a coordinate system
/// ([`Layer::ambiguous_areas`]), behind a lock, as they are counted through `&self`.
#[derive(Debug, Default)]
struct AreasCache(std::sync::Mutex<Option<AreasKept>>);

#[derive(Clone, Debug)]
struct AreasKept {
    rev: u64,
    /// Which geometry was counted, without keeping the rows alive.
    shapes: std::sync::Weak<()>,
    len: usize,
    crs: Crs,
    areas: source::AmbiguousAreas,
}

impl Clone for AreasCache {
    fn clone(&self) -> Self {
        AreasCache(std::sync::Mutex::new(self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()))
    }
}

/// A held layer's count of features with a place that can't be given in longitude/latitude, at
/// a geometry revision in a coordinate system ([`Layer::unplaced`]).
#[derive(Clone, Debug)]
struct Unplaced {
    rev: u64,
    crs: Option<Crs>,
    count: Result<usize, String>,
    shapes: std::sync::Weak<()>,
}

impl Default for Unplaced {
    fn default() -> Self {
        Unplaced { rev: u64::MAX, crs: None, count: Ok(0), shapes: Default::default() }
    }
}

impl Unplaced {
    fn new(layer: &Layer, count: Result<usize, String>) -> Self {
        Self { rev: layer.geometry_rev, crs: Some(layer.dataset.coord_crs()), count, shapes: layer.dataset.features.geometry_key() }
    }

    /// Whether it is of `layer`'s geometry as it is now.
    fn fits(&self, layer: &Layer) -> bool {
        self.crs == Some(layer.dataset.coord_crs())
            && self.rev == layer.geometry_rev
            && self.shapes.ptr_eq(&layer.dataset.features.geometry_key())
    }
}

/// Which of a layer's drawings a frame made: its flat projection ([`Layer::projected_in`]) or its
/// longitude/latitude copy ([`Layer::lonlat_in`], [`Layer::count_unplaced`]).
#[derive(Clone, Copy, Debug, Default)]
struct DrawnBy {
    flat: bool,
    lonlat: bool,
}

/// A layer's geometry in longitude/latitude, made from its rows at a geometry revision in a
/// coordinate system ([`Layer::lonlat_in`]).
#[derive(Clone, Debug, Default)]
struct LonLatCopy {
    geoms: std::sync::Arc<Vec<Option<Geometry>>>,
    /// Its size, counted once when it is made ([`Layer::view_cache_bytes`]).
    bytes: usize,
    rev: u64,
    crs: Option<Crs>,
    shapes: std::sync::Weak<()>,
}

impl LonLatCopy {
    /// Whether it is of `layer`'s rows as they are now.
    fn fits(&self, layer: &Layer) -> bool {
        self.crs == Some(layer.dataset.coord_crs())
            && self.rev == layer.geometry_rev
            && self.shapes.ptr_eq(&layer.dataset.features.geometry_key())
            && self.geoms.len() == layer.dataset.features.len()
    }
}

/// A view in map units, with the projection and the system the map's coordinates are in
/// ([`Map::own_system`]), for a streamed layer in that system to read by
/// ([`Map::sync_sources_in`]).
struct MapView<'a> {
    flat: &'a projection::Flat,
    system: Crs,
    view: Extent,
}
/// A layer's projected geometry ([`Layer::projected_cache`]) from its fields: its own rows when
/// `own`, else the copies.
fn shapes_of<'a>(own: bool, rows: &'a rustgis_data::Features, copies: &'a [Option<Geometry>]) -> Shapes<'a> {
    if own { Shapes::Rows(rows) } else { Shapes::Copies(copies) }
}

#[cfg(test)]
mod tests {
    /// A local engineering drawing's map (#1971) is measured in its own metres, on the blank
    /// paper, and is the system its layers are drawn in as they are.
    #[test]
    fn an_engineering_map_is_in_local_metres_on_blank_paper() {
        use super::*;
        assert_eq!(Projection::from_code("Engineering"), Ok(Projection::Engineering));
        let mut map = Map::new("m");
        map.set_projection(Projection::Engineering);
        for at in [Coord::new(0.0, 0.0), Coord::new(0.0, 5_000_000.0)] {
            assert_eq!(map.ground_per_unit(at), 1.0);
        }
        // Another body's radius never scales an engineering drawing's metres.
        map.body = "mars".into();
        assert_eq!(map.ground_per_unit(Coord::new(0.0, 5_000_000.0)), 1.0);
        // View clipping on an engineering drawing measures planar metres, not Mercator-shrunk degrees.
        let mut eng = rustgis_data::Dataset::new("P", rustgis_data::GeometryType::Point, vec![]);
        eng.hold_in(rustgis_data::raster::Crs::Engineering).unwrap();
        eng.push(Some(rustgis_data::Geometry::Point(Coord::new(100.0, 10_000_000.0))), vec![]);
        let mut keep = vec![true];
        let centre = rustgis_geom::merc_to_lonlat(Coord::new(0.0, 10_000_000.0));
        within_view_distance(&mut keep, &eng, centre, 75.0);
        assert_eq!(keep, vec![false], "100 m separation exceeds 75 m clip distance");
        keep[0] = true;
        within_view_distance(&mut keep, &eng, centre, 125.0);
        assert_eq!(keep, vec![true], "100 m separation fits within 125 m clip distance");
        assert!(!map.draws_world_outline());
        assert_eq!(map.own_system(), Some(rustgis_data::raster::Crs::Engineering));
        let flat = map.flat();
        assert!(flat.held(rustgis_data::raster::Crs::Engineering).is_ok_and(|h| h.is_identity()));
        // Switching to it and back keeps the scale the scale bar reads, away from the equator too.
        let mut m = Map::new("s");
        m.camera.center = m.flat().forward(Coord::new(10.0, 40.0)).unwrap();
        let ground = |m: &Map| m.camera.res * m.ground_per_unit(m.camera.center);
        let before = ground(&m);
        for p in [Projection::Engineering, Projection::WebMercator] {
            m.set_projection(p);
            assert!((ground(&m) - before).abs() <= 1e-9 * before, "{} {before}", ground(&m));
        }
    }

    /// A frame's ground that holds the whole layer keeps every drawn row, as no ground does, and
    /// skips the walk over the shapes; one over part of the layer keeps that part (#4495).
    #[test]
    fn a_ground_holding_the_layer_keeps_every_row() {
        use super::*;
        let mut ds = Dataset::new("pts", GeometryType::Point, Vec::new());
        for i in 0..10 {
            ds.push(Some(Geometry::Point(Coord::new(f64::from(i), 0.0))), Vec::new());
        }
        let mut map = Map::new("m");
        let id = map.add_dataset(ds);
        let l = map.layers.iter().find(|l| l.id == id).unwrap();
        let rect = |x0: f64, x1: f64| {
            ground::Ground::from_lonlat(&[(x0, -1.0), (x1, -1.0), (x1, 1.0), (x0, 1.0), (x0, -1.0)].map(|(x, y)| Some(Coord::new(x, y))))
                .unwrap()
        };
        let env = rustgis_data::query::Env::default();
        let (whole, part) = (rect(-1.0, 10.0), rect(2.5, 5.5));
        assert!(l.on_ground_whole(&whole) && !l.on_ground_whole(&part));
        assert_eq!(l.drawn_rows_on(1e6, &env, Some(&whole)), l.drawn_rows_on(1e6, &env, None));
        assert_eq!(l.shown_legend_on(1e6, &env, Some(&whole)), l.shown_legend_on(1e6, &env, None));
        let kept: Vec<usize> = l.drawn_rows_on(1e6, &env, Some(&part)).iter().enumerate().filter(|(_, k)| **k).map(|(i, _)| i).collect();
        assert_eq!(kept, [3, 4, 5]);
    }

    /// A row with no shape, or an empty one, isn't on a frame's ground whether the frame holds the
    /// whole layer or part of it (#4663), an empty shape or one with no coordinate a number too: a class
    /// only such rows have isn't listed, and they aren't counted. Where there is no ground, they count as before.
    #[test]
    fn a_ground_holding_the_layer_leaves_out_rows_without_a_shape() {
        use super::*;
        let mut ds = Dataset::new("pts", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
        for i in 0..10 {
            ds.push(Some(Geometry::Point(Coord::new(f64::from(i), 0.0))), vec![Value::Int(1)]);
        }
        // Rows 10 to 13 have no place; their class, 2, is held by no shaped row.
        ds.push(None, vec![Value::Int(2)]);
        ds.push(Some(Geometry::MultiPoint(Vec::new())), vec![Value::Int(2)]);
        ds.push(Some(Geometry::Line(vec![Vec::new()])), vec![Value::Int(2)]);
        ds.push(Some(Geometry::Point(Coord::new(f64::NAN, 0.0))), vec![Value::Int(2)]);
        let mut map = Map::new("m");
        let id = map.add_dataset(ds);
        let Some(l) = map.layers.iter_mut().find(|l| l.id == id) else { panic!("layer") };
        let s = |c| Symbol::default_for(GeometryType::Point, c);
        l.renderer = Renderer::Unique {
            field: "n".into(),
            classes: vec![("1".into(), s(0)), ("2".into(), s(1))],
            other: s(3),
            ramp: Ramp::Ember,
            class_labels: Default::default(),
            other_label: None,
            class_strokes: Default::default(),
            other_strokes: Vec::new(),
            class_fills: Default::default(),
            other_fills: Vec::new(),
            expression: None,
            keep_order: false,
            off: Default::default(),
            other_off: false,
            heading: None,
        };
        let rect = |x0: f64, x1: f64| {
            ground::Ground::from_lonlat(&[(x0, -1.0), (x1, -1.0), (x1, 1.0), (x0, 1.0), (x0, -1.0)].map(|(x, y)| Some(Coord::new(x, y))))
                .unwrap()
        };
        let env = rustgis_data::query::Env::default();
        // A frame holding every shape, and one holding the first five points only.
        let (whole, part) = (rect(-1.0, 10.0), rect(-1.0, 4.5));
        let rows_to = |n: usize| (0..14).map(|r| r < n).collect::<Vec<bool>>();
        let labels = |l: &Layer, g: Option<&ground::Ground>| {
            l.shown_legend_on(1e6, &env, g).map(|v| v.into_iter().map(|e| e.label).collect::<Vec<_>>())
        };
        assert!(!l.on_ground_whole(&whole), "rows without a place hold it back from the fast path");
        assert!(!l.on_ground_whole(&part));
        // On a frame holding every shape, as on one holding part of them, a row without a place isn't kept.
        assert_eq!(l.drawn_rows_on(1e6, &env, Some(&whole)), rows_to(10));
        assert_eq!(l.drawn_rows_on(1e6, &env, Some(&part)), rows_to(5));
        assert_eq!(labels(l, Some(&whole)), Some(vec!["1".to_string()]));
        assert_eq!(labels(l, Some(&part)), Some(vec!["1".to_string()]));
        let mut count = LegendCount::default();
        l.count_for_legend_on(1e6, &env, Some(&whole), &mut count);
        assert_eq!(count.total(), 10);
        // No ground: every row, as before.
        assert_eq!(labels(l, None), Some(vec!["1".to_string(), "2".to_string()]));
        assert!(l.drawn_rows_on(1e6, &env, None).iter().all(|k| *k));
        // The count follows the rows: without the rows that have no place, the whole layer is held
        // again, and drawn as it is; with one added, warm as the count is, it isn't.
        l.dataset.features.truncate_rows(10);
        l.touch_geometry();
        assert!(l.on_ground_whole(&whole) && !l.on_ground_whole(&part));
        assert_eq!(l.drawn_rows_on(1e6, &env, Some(&whole)), vec![true; 10]);
        l.dataset.push(None, vec![Value::Int(2)]);
        assert!(!l.on_ground_whole(&whole));
        assert_eq!(labels(l, Some(&whole)), Some(vec!["1".to_string()]));
        // Rows with no shape only: nothing to list.
        let mut none = Dataset::new("none", GeometryType::Point, Vec::new());
        none.push(None, Vec::new());
        let mut map = Map::new("m");
        let id = map.add_dataset(none);
        let Some(l) = map.layers.iter().find(|l| l.id == id) else { panic!("layer") };
        assert_eq!(l.shown_legend_on(1e6, &env, Some(&whole)), None);
    }

    #[test]
    fn a_globe_symbols_radius_is_its_farthest_side_shown() {
        let at = Coord::new(1000.0, 0.0);
        let world = 2.0 * std::f64::consts::PI * rustgis_geom::MERCATOR_R;
        // Two sides past the limb: the farthest of the others.
        let sides = [Some(Coord::new(1030.0, 0.0)), None, Some(Coord::new(1000.0, 40.0)), None];
        assert_eq!(super::globe_symbol_radius(at, sides, 5.0), 40.0);
        // None shown: as on a flat map, not nothing.
        assert_eq!(super::globe_symbol_radius(at, [None; 4], 5.0), 5.0);
        // One across the antimeridian: the short way round.
        let edge = Coord::new(world / 2.0 - 10.0, 0.0);
        let r = super::globe_symbol_radius(edge, [Some(Coord::new(-world / 2.0 + 20.0, 0.0)), None, None, None], 5.0);
        assert!((r - 30.0).abs() < 1e-6, "{r}");
    }

    use super::*;
    use rustgis_data::source::Applied;
    use rustgis_data::{Field, FieldType, Value};
    use rustgis_geom::lonlat_to_merc;

    #[test]
    fn a_click_lays_out_only_the_displaced_groups_near_it() {
        // 100 pairs a degree apart: a click lays out the pair it is on, and none of the others,
        // though all their points are moved.
        let mut m = Map::new("Map");
        let mut ds = rustgis_data::Dataset::new("towns", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
        for i in 0..200 {
            ds.push(Some(Geometry::Point(Coord::new(f64::from(i / 2) - 50.0, 0.0))), vec![Value::Int(i64::from(i))]);
        }
        let id = m.add_dataset(ds);
        if let Some(l) = m.layer_mut(id) {
            let d = effects::Displacement { distance: 20.0, ..effects::Displacement::default() };
            l.aggregation = Some(effects::Aggregation { displacement: Some(d), ..effects::Aggregation::bins(true, 24.0) });
        }
        m.camera = camera::Camera::new(Coord::new(0.0, 0.0), 1000.0);
        let (flat, key, camera) = (m.flat(), m.projection.code(), m.camera);
        let l = m.layer_mut(id).unwrap();
        l.projected_in(&flat, &key);
        let rows = l.drawn_rows(1e6);
        let groups = drawn_groups(l, &rows, &camera, 1e6, None, None, Near::Point(lonlat_to_merc(Coord::new(0.0, 0.0)), 1.0));
        assert_eq!(groups.moved.len(), 200);
        assert_eq!(groups.displaced.iter().map(|(row, ..)| *row).collect::<Vec<_>>(), vec![100, 101]);
        let all = Extent::new(-6e6, -1e6, 6e6, 1e6);
        assert_eq!(drawn_groups(l, &rows, &camera, 1e6, None, None, Near::Rect(all)).displaced.len(), 200);
        assert!(drawn_groups(l, &rows, &camera, 1e6, None, None, Near::None).displaced.is_empty());
    }

    #[test]
    fn a_globe_rectangle_lays_out_only_the_groups_its_curved_sides_reach() {
        // A pair at 39°N inside a rectangle from 60°W to 60°E and 20°N to 40°N, its north side
        // bowing past the box of its corners on the globe, and a pair at 30°S outside it.
        let mut m = Map::new("Map");
        m.projection = Projection::Globe;
        let mut ds = rustgis_data::Dataset::new("towns", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
        for (i, lat) in [39.0, 39.0, -30.0, -30.0].into_iter().enumerate() {
            ds.push(Some(Geometry::Point(Coord::new(0.0, lat))), vec![Value::Int(i as i64)]);
        }
        let id = m.add_dataset(ds);
        if let Some(l) = m.layer_mut(id) {
            let d = effects::Displacement { distance: 20.0, gap: 0.0, ..effects::Displacement::default() };
            l.aggregation = Some(effects::Aggregation { displacement: Some(d), ..effects::Aggregation::bins(true, 24.0) });
        }
        m.camera = camera::Camera::new(Coord::new(0.0, 0.0), rustgis_geom::MERCATOR_R / 400.0);
        let (flat, key, camera) = (m.flat(), m.projection.code(), m.camera);
        let l = m.layer_mut(id).unwrap();
        l.projected_in(&flat, &key);
        let rows = l.drawn_rows(1e5);
        let e = Extent::from_points(lonlat_to_merc(Coord::new(-60.0, 20.0)), lonlat_to_merc(Coord::new(60.0, 40.0)));
        let groups = drawn_groups(l, &rows, &camera, 1e5, None, Some(&flat), Near::Rect(e));
        assert_eq!(groups.moved, vec![0, 1, 2, 3]);
        assert_eq!(groups.displaced.iter().map(|(row, ..)| *row).collect::<Vec<_>>(), vec![0, 1]);
    }

    /// A streamed layer with no saved fields takes them from its reader on the first sync, and a
    /// line setting they can't give is said then, once (#4558). Only a layer with a reader has
    /// fields still to come.
    #[test]
    fn a_streamed_layer_taking_its_fields_says_a_line_setting_they_cannot_give() {
        let path = std::env::temp_dir().join(format!("rustgis-late-fields-{}.shp", std::process::id()));
        assert!(!path.exists());
        let seed = linked_schema_layer(&["rank"], &["rank"]).load_all().unwrap();
        rustgis_data::io::write_path(&seed, &path).unwrap();
        let view = Extent::new(-180.0, -80.0, 180.0, 80.0);
        let streamed = |labels_on: bool| {
            let handle = rustgis_data::source::open_path(&path, None).unwrap();
            let source = source::SourceLayer::from_path(path.to_str().unwrap(), None, handle);
            let mut layer = Layer::new_streamed(1, source);
            // As a saved layer without its fields (a project written by hand) opens.
            layer.dataset.fields.clear();
            layer.labels.enabled = labels_on;
            layer.labels.default.callout = Some(60.0);
            layer.labels.default.callout_from = Some(["FROM_X".into(), "FROM_Y".into()]);
            layer
        };
        let mut layer = streamed(true);
        assert!(layer.fields_come_later(), "no fields yet, and a reader to give them");
        layer.sync_source(&view, true);
        assert!(!layer.fields_come_later());
        let notes = layer.source.as_mut().unwrap().take_read_notes();
        assert_eq!(
            notes.iter().filter(|n| n.contains("callout lines that start at fields the layer doesn't give")).count(),
            1,
            "{notes:?}"
        );
        assert!(layer.labels.default.callout_from.is_some(), "kept: the fields may come back");
        // Said once: a later sync, with the fields already here, says nothing more.
        layer.sync_source(&view, true);
        assert!(layer.source.as_mut().unwrap().take_read_notes().iter().all(|n| !n.contains("callout lines")));
        // Labels that are off draw nothing, so nothing is said.
        let mut quiet = streamed(false);
        quiet.sync_source(&view, true);
        assert!(quiet.source.as_mut().unwrap().take_read_notes().iter().all(|n| !n.contains("callout lines")));
        // A layer with only geometry, even one recorded as coming from a file, has no reader.
        let mut resident = Layer::new(1, rustgis_data::Dataset::new("g", rustgis_data::GeometryType::Point, vec![]));
        resident.dataset.source = Some("recorded.geojson".into());
        assert!(!resident.fields_come_later());
        std::fs::remove_file(&path).unwrap();
    }

    /// An actual in-memory file reader with a saved schema that differs from its fresh header.
    fn linked_schema_layer(saved: &[&str], fresh: &[&str]) -> Layer {
        let mut ds = Dataset::new("Sites", GeometryType::Point, fresh.iter().map(|name| Field::new(*name, FieldType::Integer)).collect());
        ds.push(Some(Geometry::Point(Coord::new(1.0, 1.0))), fresh.iter().enumerate().map(|(i, _)| Value::Int(10 + i as i64)).collect());
        let bytes = std::sync::Arc::new(rustgis_data::source::fgb::write(&ds).unwrap());
        let handle = rustgis_data::source::open_shared("sites.fgb", bytes, None).unwrap();
        let mut layer = Layer::new_streamed(1, source::SourceLayer::from_path("sites.fgb", None, handle));
        layer.dataset.fields = saved.iter().map(|name| Field::new(*name, FieldType::Integer)).collect();
        layer
    }

    #[test]
    fn restore_order_reorders_only_the_listed_layers_in_their_places() {
        let mut m = Map::new("m");
        let ids: Vec<u32> =
            ["a", "b", "c", "d", "e"].iter().map(|n| m.add_layer(Layer::new(0, Dataset::new(*n, GeometryType::Point, vec![])))).collect();
        let names = |m: &Map| m.layers.iter().map(|l| l.name.as_str()).collect::<String>();
        let at = |n: &str| m.layers.iter().find(|l| l.name == n).map(|l| l.id).unwrap_or(0);
        assert_eq!(names(&m), "edcba", "added on top");
        let (a, b, c, d, e) = (at("a"), at("b"), at("c"), at("d"), at("e"));
        // The layers listed, in the places they take now (the first, third and last); d and b stay.
        m.restore_order(&[a, c, e]);
        assert_eq!(names(&m), "adcbe");
        // Already in order, nothing listed, ids the map lacks, a repeated id: nothing breaks.
        for list in [vec![a, c, e], vec![], vec![999, 1000], vec![c, c, 999]] {
            m.restore_order(&list);
            assert_eq!(names(&m), "adcbe", "{list:?}");
        }
        assert_eq!(m.layers.len(), ids.len());
        // A tile layer drawn over a layer that stays keeps it; one over a layer that moves is
        // handed to the next one down that stays (as `release_tiles` does), so none is lost.
        let url = "https://a.tile.example.com/{z}/{x}/{y}.png";
        let mut over_b = tiles::TileLayer::new("OverB", tiles::TileKind::Raster, url);
        over_b.over = Some(b);
        let mut over_a = tiles::TileLayer::new("OverA", tiles::TileKind::Raster, url);
        over_a.over = Some(a);
        m.tiles.extend([over_b, over_a]);
        m.restore_order(&[e, c, a]);
        assert_eq!(names(&m), "edcba");
        let over = |m: &Map, n: &str| m.tiles.iter().find(|t| t.name == n).map(|t| t.over);
        assert_eq!(
            (over(&m, "OverB"), over(&m, "OverA")),
            (Some(Some(b)), Some(Some(d))),
            "{:?}",
            m.tiles.iter().map(|t| (&t.name, t.over)).collect::<Vec<_>>()
        );
        assert_eq!(m.tiles.len(), 2);
    }

    #[test]
    fn linked_source_schema_additions_reach_views_whole_reads_and_exports() {
        let mut layer = linked_schema_layer(&["rank"], &["rank", "download"]);
        let (all, report) = layer.load_all_reported().unwrap();
        assert_eq!(all.fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["rank", "download"]);
        assert_eq!(all.features.value(0, 1), &Value::Int(11));
        assert_eq!(report.messages.iter().filter(|n| n.contains("1 field") && n.contains("download")).count(), 1);
        let (_, exported) = layer.chunk_export().unwrap().unwrap();
        assert_eq!(exported.fields, all.fields);
        layer.sync_source(&Extent::new(-180.0, -80.0, 180.0, 80.0), true);
        assert_eq!(layer.dataset.fields, all.fields);
        assert_eq!(layer.dataset.features.value(0, 1), &Value::Int(11));
        let notices = layer.source.as_mut().unwrap().take_read_notes();
        assert_eq!(notices.iter().filter(|n| n.contains("1 field") && n.contains("download")).count(), 1);
        layer.sync_source(&Extent::new(-180.0, -80.0, 180.0, 80.0), true);
        assert!(layer.source.as_mut().unwrap().take_read_notes().is_empty());
    }

    #[test]
    fn linked_source_schema_changes_refuse_positional_values_and_keep_saved_fields() {
        for (saved, fresh) in [
            (&["rank", "other"][..], &["other"][..]),
            (&["rank", "other"][..], &["other", "rank"][..]),
            (&["rank"][..], &["new", "rank"][..]),
        ] {
            let mut layer = linked_schema_layer(saved, fresh);
            let kept = layer.dataset.fields.clone();
            let error = layer.load_all().unwrap_err();
            assert!(error.contains("Reload Data"), "{error}");
            assert!(layer.load_all_counted_up_to(1 << 20, "fixture budget").unwrap_err().contains("Reload Data"));
            assert!(layer.chunk_export().is_err());
            layer.sync_source(&Extent::new(-180.0, -80.0, 180.0, 80.0), true);
            assert!(layer.dataset.features.is_empty());
            assert_eq!(layer.dataset.fields, kept);
            assert!(layer.source.as_ref().unwrap().error.as_deref().unwrap().contains("Reload Data"));
        }
        let mut layer = linked_schema_layer(&["rank"], &["rank"]);
        layer.dataset.fields[0].ty = FieldType::Double;
        assert!(layer.load_all().is_err(), "a changed declared type also needs explicit reload");
    }

    /// The renderer's direct Shapefile chunks must not bypass a schema refusal, and an
    /// in-session refusal clears already loaded rows instead of keeping an old window visible.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn linked_source_schema_refusal_hides_old_rows_and_render_chunks() {
        let path = std::env::temp_dir().join(format!("rustgis-linked-schema-{}.shp", std::process::id()));
        assert!(!path.exists());
        let seed = linked_schema_layer(&["rank"], &["rank"]).load_all().unwrap();
        rustgis_data::io::write_path(&seed, &path).unwrap();
        let handle = rustgis_data::source::open_path(&path, None).unwrap();
        let source = source::SourceLayer::from_path(path.to_str().unwrap(), None, handle);
        let mut layer = Layer::new_streamed(1, source);
        assert!(layer.source.as_ref().unwrap().chunk_source().is_some());
        let view = Extent::new(-180.0, -80.0, 180.0, 80.0);
        layer.sync_source(&view, true);
        assert_eq!(layer.dataset.features.len(), 1);
        layer.dataset.fields[0].name = "saved_old_name".into();
        layer.sync_source(&view, true);
        assert!(layer.dataset.features.is_empty());
        let source = layer.source.as_ref().unwrap();
        assert!(source.error.as_deref().unwrap().contains("saved_old_name"));
        assert!(source.chunk_source().is_none(), "render traversal must honor the refusal");
        // Reconciled saved fields recover at the same view, without a pan or reopen.
        layer.dataset.fields[0].name = "rank".into();
        layer.sync_source(&view, true);
        assert_eq!(layer.dataset.features.len(), 1);
        assert!(layer.source.as_ref().unwrap().error.is_none());
        assert!(layer.source.as_ref().unwrap().chunk_source().is_some());
        // An explicitly replaced source adopts its header, preserves matching aliases and
        // names saved columns that disappeared; old window rows cannot survive the change.
        layer.dataset.fields[0].alias = Some("Rank".into());
        layer.dataset.fields.push(Field::new("gone", FieldType::Integer));
        let moved = symbology::MovedLabel { id: layer.dataset.features.row(0).unwrap().id(), at: [4.0, 5.0], line: None };
        layer.labels.default.moved.push(moved);
        let mut class = layer.labels.default.clone();
        class.name = "Subset".into();
        layer.labels.classes.push(class);
        layer.labels.default.callout_from = Some(["FROM_X".into(), "FROM_Y".into()]);
        layer.labels.enabled = true;
        layer.labels.default.callout = Some(60.0);
        layer.labels.default.priority = Some("gone".into());
        let previous = layer.replacement_revision();
        layer.refresh_replaced_source().unwrap();
        assert!(layer.labels.default.callout_from.is_some(), "kept: the columns may come back");
        assert!(layer.labels.in_order().all(|class| class.moved.is_empty()));
        assert_ne!(layer.replacement_revision(), previous, "the prior contents no longer own selected vertices");
        assert!(layer.dataset.features.is_empty());
        assert_eq!(layer.dataset.fields.len(), 1);
        assert_eq!(layer.dataset.fields[0].alias.as_deref(), Some("Rank"));
        let notes = layer.source.as_mut().unwrap().take_read_notes();
        assert!(notes.iter().any(|n| n.contains("1 saved column") && n.contains("'gone'")), "{notes:?}");
        assert!(notes.iter().any(|n| n.contains("callout lines that start at fields the layer doesn't give")), "{notes:?}");
        assert_eq!(notes.iter().filter(|n| n.contains("a priority that doesn't read")).count(), 1, "{notes:?}");
        assert_eq!(notes.iter().filter(|n| n.contains("2 saved label move(s) reset")).count(), 1);
        // With the labels off there is no line to lose, so nothing is said of it.
        layer.labels.enabled = false;
        layer.refresh_replaced_source().unwrap();
        let notes = layer.source.as_mut().unwrap().take_read_notes();
        assert!(notes.iter().all(|n| !n.contains("callout lines") && !n.contains("priority")), "{notes:?}");
        layer.labels.enabled = true;
        layer.sync_source(&view, true);
        assert_eq!(layer.dataset.features.len(), 1);
        layer.labels.default.moved.push(moved);
        layer.labels.classes[0].moved.push(moved);
        std::fs::remove_file(&path).unwrap();
        let previous = layer.replacement_revision();
        assert!(layer.refresh_replaced_source().is_err());
        assert!(layer.labels.in_order().all(|class| class.moved.is_empty()));
        let notes = layer.source.as_mut().unwrap().take_read_notes();
        assert_eq!(notes.iter().filter(|n| n.contains("2 saved label move(s) reset")).count(), 1);
        assert_ne!(layer.replacement_revision(), previous, "a failed replacement also invalidates ownership of the old contents");
        assert!(layer.dataset.features.is_empty(), "a failed replacement cannot leave rows from the previous file drawn");
        assert_eq!(layer.dataset.fields[0].alias.as_deref(), Some("Rank"));
        drop(layer);
        for extension in ["shp", "shx", "dbf", "prj", "cpg"] {
            let _ = std::fs::remove_file(path.with_extension(extension));
        }
    }

    /// A schema refusal hides rows temporarily rather than discarding selected feature ids.
    /// Repeated refusals retain parked ids, and the same view restores their selection on read.
    #[test]
    fn linked_source_schema_refusal_preserves_selection_until_recovery() {
        let mut map = Map::new("Sources");
        let id = map.add_layer(linked_schema_layer(&["rank"], &["rank"]));
        let layer = map.layer_mut(id).unwrap();
        let view = Extent::new(-180.0, -80.0, 180.0, 80.0);
        layer.sync_source(&view, true);
        layer.selection = vec![0];
        let selected = layer.selected_ids();
        assert_eq!(selected.len(), 1);
        layer.dataset.fields[0].name = "saved_old_name".into();
        for _ in 0..2 {
            layer.sync_source(&view, true);
            assert!(layer.dataset.features.is_empty());
            assert!(layer.selection.is_empty());
            assert_eq!(layer.selected_ids(), selected, "a refused window must retain its selected ids");
            assert_eq!(layer.selected_count(), 1, "the parked ids are counted");
        }
        layer.dataset.fields[0].name = "rank".into();
        layer.sync_source(&view, true);
        assert_eq!(layer.selection, [0]);
        assert_eq!(layer.selected_ids(), selected);
        assert!(layer.source.as_ref().unwrap().saved_selection.is_empty());
        // An explicit Clear Selection during a later refusal cancels that restoration.
        layer.dataset.fields[0].name = "saved_old_name".into();
        layer.sync_source(&view, true);
        assert_eq!(layer.selected_ids(), selected);
        map.clear_selection();
        let layer = map.layer_mut(id).unwrap();
        assert!(layer.selected_ids().is_empty(), "Clear Selection also clears the parked ids");
        layer.dataset.fields[0].name = "rank".into();
        layer.sync_source(&view, true);
        assert!(layer.selection.is_empty(), "cleared selection cannot reappear on recovery");
    }

    /// A saved native-date prefix can gain a trailing field before any view sync. Whole reads,
    /// chunk exports and views all adopt that same source header without epoch reinterpretation.
    #[test]
    fn linked_source_schema_native_parquet_dates_allow_trailing_fields() {
        let fields = vec![Field::new("issued", FieldType::Date), Field::new("download", FieldType::Integer)];
        let mut ds = Dataset::new("Permits", GeometryType::Point, fields.clone());
        let date = Value::parse("2026-11-27", FieldType::Date);
        ds.push(Some(Geometry::Point(Coord::new(1.0, 1.0))), vec![date.clone(), Value::Int(11)]);
        let bytes = std::sync::Arc::new(rustgis_data::io::write_bytes(&ds, "parquet").unwrap().0);
        let handle = rustgis_data::source::open_shared("permits.parquet", bytes, None).unwrap();
        let mut layer = Layer::new_streamed(1, source::SourceLayer::from_path("permits.parquet", None, handle));
        layer.dataset.fields.truncate(1);
        let (all, report) = layer.load_all_reported().unwrap();
        assert_eq!(all.fields, fields);
        assert_eq!(all.features.value(0, 0), &date);
        assert_eq!(all.features.value(0, 1), &Value::Int(11));
        assert_eq!(report.messages.iter().filter(|n| n.contains("1 field") && n.contains("download")).count(), 1);
        assert_eq!(layer.chunk_export().unwrap().unwrap().1.fields, fields);
        layer.sync_source(&Extent::new(-180.0, -80.0, 180.0, 80.0), true);
        assert_eq!(layer.dataset.fields, fields);
        assert_eq!(layer.dataset.features.value(0, 0), &date);
        assert_eq!(layer.dataset.features.value(0, 1), &Value::Int(11));
    }

    #[test]
    fn linked_source_schema_clean_reads_have_no_change_notice() {
        let mut layer = linked_schema_layer(&["rank"], &["rank"]);
        assert!(layer.load_all_reported().unwrap().1.messages.is_empty());
        layer.sync_source(&Extent::new(-180.0, -80.0, 180.0, 80.0), true);
        assert!(layer.source.as_mut().unwrap().take_read_notes().is_empty());
    }

    /// A layer saved without its fields takes them when its source opens: a label priority they
    /// can't give is said then, once (#4826).
    #[test]
    fn a_priority_the_sources_fields_cannot_give_is_said_when_they_come() {
        for (by, said) in [("gone", 1), ("rank", 0)] {
            let mut layer = linked_schema_layer(&[], &["rank"]);
            (layer.labels.enabled, layer.labels.default.priority) = (true, Some(by.into()));
            layer.sync_source(&Extent::new(-180.0, -80.0, 180.0, 80.0), true);
            let notes = layer.source.as_mut().unwrap().take_read_notes();
            assert_eq!(notes.iter().filter(|n| n.contains("a priority that doesn't read")).count(), said, "{by}: {notes:?}");
        }
    }

    /// A replaced source whose column is text now: a priority that reads it ranks only the text that
    /// holds numbers. Said, without a loss code, as the values aren't read to tell; a number that
    /// stays a number isn't said (#4826).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_priority_whose_column_becomes_text_in_a_replaced_source_is_said() {
        let cases = [
            (FieldType::Text, true, "rank", 1),
            (FieldType::Text, true, "\"rank\" / 2", 1),
            (FieldType::Text, false, "rank", 0),
            (FieldType::Double, true, "rank", 0),
        ];
        for (case, (ty, on, by, said)) in cases.into_iter().enumerate() {
            let mut ds = Dataset::new("Sites", GeometryType::Point, vec![Field::new("rank", ty)]);
            ds.push(Some(Geometry::Point(Coord::new(1.0, 1.0))), vec![Value::parse("7", ty)]);
            let path = std::env::temp_dir().join(format!("rustgis-priority-text-{}-{case}.fgb", std::process::id()));
            std::fs::write(&path, rustgis_data::source::fgb::write(&ds).unwrap()).unwrap();
            let name = path.to_str().unwrap();
            let handle = rustgis_data::source::open_path(&path, None).unwrap();
            let mut layer = Layer::new_streamed(1, source::SourceLayer::from_path(name, None, handle));
            layer.dataset.fields = vec![Field::new("rank", FieldType::Integer)];
            (layer.labels.enabled, layer.labels.default.priority) = (on, Some(by.into()));
            let refreshed = layer.refresh_replaced_source();
            std::fs::remove_file(&path).unwrap();
            refreshed.unwrap();
            let notes = layer.source.as_mut().unwrap().take_read_notes();
            let priorities: Vec<_> = notes.iter().filter(|n| n.contains("priority")).collect();
            assert_eq!(priorities.len(), said, "{ty:?}, labels {on}, by {by}: {notes:?}");
            assert!(priorities.iter().all(|n| n.loss.is_none()), "the text may hold numbers: {priorities:?}");
        }
    }

    /// A text field whose source gives dates now takes their type: a priority by it ranks nothing
    /// any more, though it reads (text as `20260305` gave numbers). Said once, for it alone: a class
    /// whose priority read nothing before was said when the project opened (#4826), and one that
    /// reads the source's new field from now on hides nothing.
    #[test]
    fn a_priority_by_a_text_field_that_becomes_dates_is_said() {
        for (ty, by, said) in [
            (FieldType::Date, "code", 1),
            (FieldType::Date, "coalesce(\"code\", \"code\")", 1),
            (FieldType::Date, "coalesce(\"code\", 1)", 1),
            (FieldType::Date, "coalesce(1, \"code\")", 0),
            (FieldType::Date, "if(\"code\" is null, \"code\", 1)", 0),
            (FieldType::Date, "if(\"code\" is null, 1, 2)", 0),
            (FieldType::Date, "if(\"floors\" > 5, \"code\", 1)", 1),
            (FieldType::Date, "if(\"floors\" > 5, 1, \"code\")", 1),
            (FieldType::Text, "code", 0),
        ] {
            let (floors, added) = (Field::new("floors", FieldType::Integer), Field::new("added", FieldType::Integer));
            let mut ds = Dataset::new("Sites", GeometryType::Point, vec![Field::new("code", ty), floors.clone(), added]);
            ds.push(Some(Geometry::Point(Coord::new(1.0, 1.0))), vec![Value::parse("2026-03-05", ty), Value::Int(9), Value::Int(1)]);
            let bytes = std::sync::Arc::new(rustgis_data::source::fgb::write(&ds).unwrap());
            let handle = rustgis_data::source::open_shared("sites.fgb", bytes, None).unwrap();
            let mut layer = Layer::new_streamed(1, source::SourceLayer::from_path("sites.fgb", None, handle));
            layer.dataset.fields = vec![Field::new("code", FieldType::Text), floors];
            (layer.labels.enabled, layer.labels.default.priority) = (true, Some(by.into()));
            for other in ["gone", "added"] {
                let class = LabelClass { priority: Some(other.into()), ..layer.labels.default.clone() };
                layer.labels.classes.push(class);
            }
            let world = Extent::new(-180.0, -80.0, 180.0, 80.0);
            let notes: Vec<_> = (0..2)
                .flat_map(|_| {
                    layer.sync_source(&world, true);
                    layer.source.as_mut().unwrap().take_read_notes().iter().map(|n| n.text.to_string()).collect::<Vec<_>>()
                })
                .collect();
            assert_eq!(layer.dataset.fields[0].ty.is_temporal(), ty.is_temporal());
            let priorities: Vec<_> = notes.iter().filter(|n| n.contains("priority")).collect();
            assert_eq!(priorities.len(), said, "{ty:?}, by {by}: {notes:?}");
            assert!(priorities.iter().all(|n| n.starts_with("1 label class")), "{priorities:?}");
        }
    }

    /// A text field an old project lists for a source's date column becomes a date field, unless
    /// a filter reads it as text and wouldn't as dates: then it stays text and the filter works.
    #[test]
    fn source_dates_upgrade_text_fields_a_filter_still_reads() {
        let fields = vec![Field::new("issued", FieldType::Text)];
        let source = [Field::new("issued", FieldType::Date)];
        let mut layer = Layer::new(1, Dataset::new("permits", rustgis_data::GeometryType::Point, fields.clone()));
        for (query, ty) in
            [(None, FieldType::Date), (Some("issued >= '2026-01-01'"), FieldType::Date), (Some("issued >= 2026"), FieldType::Text)]
        {
            layer.definition_query = query.map(String::from);
            let mut got = fields.clone();
            layer.date_fields_from_source(&mut got, &source, "GeoParquet").unwrap();
            assert_eq!(got[0].ty, ty, "{query:?}");
        }
        // Kept as text, the field holds the dates the source reads, and the filter keeps the rows
        // it kept when they were text.
        let rows = |values: [Value; 2]| {
            let mut ds = Dataset::new("permits", GeometryType::None, fields.clone());
            for v in values {
                ds.push(None, vec![v]);
            }
            let q = rustgis_data::query::parse("issued >= 2026", &ds).unwrap();
            (0..2).map(|r| rustgis_data::query::eval(&q, &ds, r)).collect::<Vec<bool>>()
        };
        let day = |d: &str| Value::parse(d, FieldType::Date);
        let text = |d: &str| Value::Text(d.into());
        assert_eq!(rows([day("2026-03-05"), day("2025-12-31")]), rows([text("2026-03-05"), text("2025-12-31")]));
        // An attribute rule is kept reading too.
        layer.definition_query = None;
        for (kind, expression) in [(design::RuleKind::Constraint, "issued >= 2026"), (design::RuleKind::Calculation, "Issued + 1 days")] {
            layer.design.rules =
                vec![design::AttributeRule { name: "Recent".into(), kind, field: String::new(), expression: expression.into() }];
            let mut got = fields.clone();
            layer.date_fields_from_source(&mut got, &source, "GeoParquet").unwrap();
            assert_eq!(got[0].ty, FieldType::Text, "{expression}");
        }
        // And a label class's clause.
        layer.design.rules.clear();
        let mut class = layer.labels.default.clone();
        class.where_ = Some("issued >= 2026".into());
        layer.labels.classes.push(class);
        let mut got = fields.clone();
        layer.date_fields_from_source(&mut got, &source, "GeoParquet").unwrap();
        assert_eq!(got[0].ty, FieldType::Text);
        // Old epoch schemas need explicit reconciliation: even a filter valid for two
        // proposed dates cannot account for saved class keys or legacy calculation rules.
        let old = vec![Field::new("starts_on", FieldType::Integer), Field::new("ends_on", FieldType::Integer)];
        let source = [Field::new("starts_on", FieldType::Date), Field::new("ends_on", FieldType::Date)];
        let mut legacy = Layer::new(2, Dataset::new("old epochs", GeometryType::Point, old.clone()));
        legacy.definition_query = Some("starts_on <= ends_on".into());
        legacy.dataset.push(None, vec![Value::Int(20000), Value::Int(20001)]);
        legacy.renderer =
            Renderer::unique(&legacy.dataset, &[], "starts_on", Ramp::Ember, Symbol::default_for(GeometryType::Point, 0)).unwrap();
        for query in [None, Some("starts_on <= ends_on")] {
            legacy.definition_query = query.map(String::from);
            let mut kept = old.clone();
            let error = legacy.date_fields_from_source(&mut kept, &source, "GeoParquet").unwrap_err();
            assert!(error.contains("Add the data source again"));
            assert_eq!(kept, old);
            assert_eq!(legacy.renderer.field(), Some("starts_on"));
        }
        // Current native-date schemas need no migration, including date-to-date comparisons.
        let mut current = source.to_vec();
        legacy.date_fields_from_source(&mut current, &source, "GeoParquet").unwrap();
        assert!(rustgis_data::query::parse_fields("starts_on <= ends_on", &Dataset::new("", GeometryType::Point, current)).is_ok());
    }

    /// Previously omitted INT96 fields inserted between saved columns would shift their values.
    /// Refusal keeps that saved schema intact; a matching prefix can safely gain trailing fields.
    #[test]
    fn newly_read_date_columns_refuse_stale_saved_field_positions() {
        let fields = vec![Field::new("name", FieldType::Text), Field::new("population", FieldType::Integer)];
        let layer = Layer::new(1, Dataset::new("old", GeometryType::Point, fields.clone()));
        for source in [
            vec![fields[0].clone(), Field::new("legacy_time", FieldType::DateTime), fields[1].clone()],
            vec![Field::new("name", FieldType::DateTime), fields[0].clone(), fields[1].clone()],
        ] {
            let mut saved = fields.clone();
            let error = layer.date_fields_from_source(&mut saved, &source, "GeoParquet").unwrap_err();
            assert!(error.contains("Add the data source again"));
            assert_eq!(saved, fields);
            let mut fresh = source.clone();
            layer.date_fields_from_source(&mut fresh, &source, "GeoParquet").unwrap();
            assert_eq!(fresh, source);
        }
        let appended = vec![fields[0].clone(), fields[1].clone(), Field::new("legacy_time", FieldType::DateTime)];
        assert_eq!(layer.fields_from_source(&appended, "GeoParquet").unwrap(), appended);
    }

    #[test]
    fn time_only_text_refuses_a_saved_epoch_integer_schema() {
        let old = vec![Field::new("clock", FieldType::Integer)];
        let source = vec![Field::new("clock", FieldType::Text)];
        let layer = Layer::new(1, Dataset::new("old times", GeometryType::Point, old.clone()));
        let mut fields = old.clone();
        assert!(layer.date_fields_from_source(&mut fields, &source, "GeoParquet").unwrap_err().contains("Add the data source again"));
        assert_eq!(fields, old);
        // Inferred text in other formats can come from empty or mixed columns; this change
        // does not reinterpret those saved schemas as a Parquet clock migration.
        for format in ["CSV", "GeoJSON"] {
            let mut inferred = old.clone();
            layer.date_fields_from_source(&mut inferred, &source, format).unwrap();
            assert_eq!(inferred, old);
        }
        let mut fresh = source.clone();
        layer.date_fields_from_source(&mut fresh, &source, "GeoParquet").unwrap();
        assert_eq!(fresh, source);
    }

    /// Parquet's newly exposed columns need positional validation; other providers retain
    /// their name-based date upgrades when an unrelated source column is added or removed.
    #[test]
    fn non_parquet_date_upgrades_keep_name_matching_for_changed_schemas() {
        let old = vec![Field::new("issued", FieldType::Text), Field::new("name", FieldType::Text)];
        let layer = Layer::new(1, Dataset::new("permits", GeometryType::Point, old.clone()));
        for source in [
            vec![Field::new("extra", FieldType::Integer), Field::new("issued", FieldType::Date), old[1].clone()],
            vec![Field::new("issued", FieldType::Date)],
        ] {
            for format in ["GeoPackage", "Shapefile", "CSV"] {
                let mut fields = old.clone();
                layer.date_fields_from_source(&mut fields, &source, format).unwrap();
                assert_eq!(fields[0].ty, FieldType::Date);
                assert_eq!(fields[1], old[1]);
            }
        }
    }

    fn points() -> Dataset {
        let mut d = Dataset::new("pts", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
        d.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::Int(1)]);
        d.push(Some(Geometry::Point(Coord::new(10.0, 10.0))), vec![Value::Int(2)]);
        d
    }

    #[test]
    fn a_marker_rotation_is_kept_and_a_crafted_one_reads_as_none() {
        let mut l =
            Layer::new(1, Dataset::new("p", GeometryType::Point, vec![rustgis_data::Field::new("a", rustgis_data::FieldType::Double)]));
        l.dataset.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![rustgis_data::Value::Float(450.0)]);
        // None isn't written: an older RustGIS reads the layer as before.
        assert!(serde_json::to_value(&l).unwrap().get("marker_rotation").is_none());
        l.marker_rotation = Some(symbology::MarkerRotation { field: "a".into(), counterclockwise: true });
        let v = serde_json::to_value(&l).unwrap();
        let back: Layer = serde_json::from_value(v.clone()).unwrap();
        assert_eq!(back.marker_rotation, l.marker_rotation);
        assert_eq!(back.marker_turn(0), -90.0, "450° counterclockwise");
        for junk in [
            serde_json::json!(5),
            serde_json::json!({"field": 3}),
            serde_json::json!({"field": ""}),
            serde_json::json!({"field": "x".repeat(10_000)}),
        ] {
            let mut v = v.clone();
            v["marker_rotation"] = junk.clone();
            let read: Layer = serde_json::from_value(v).unwrap();
            assert!(read.marker_rotation.is_none(), "{junk}");
        }
        // A field the data lacks turns nothing.
        l.marker_rotation = Some(symbology::MarkerRotation { field: "gone".into(), counterclockwise: false });
        assert_eq!(l.marker_turn(0), 0.0);
    }

    #[test]
    fn a_diagram_is_kept_and_a_crafted_one_reads_as_none() {
        let mut l = Layer::new(
            1,
            Dataset::new(
                "p",
                GeometryType::Polygon,
                vec![Field::new("male", FieldType::Integer), Field::new("female", FieldType::Integer)],
            ),
        );
        l.dataset.push(
            Some(Geometry::Polygon(vec![vec![vec![
                Coord::new(0.0, 0.0),
                Coord::new(1.0, 0.0),
                Coord::new(1.0, 1.0),
                Coord::new(0.0, 1.0),
                Coord::new(0.0, 0.0),
            ]]])),
            vec![Value::Int(52_000), Value::Int(48_000)],
        );
        // None isn't written: an older RustGIS reads the layer as before.
        assert!(serde_json::to_value(&l).unwrap().get("diagram").is_none());
        l.diagram = Some(diagram::DiagramSettings {
            kind: diagram::DiagramKind::Pie,
            categories: vec![
                diagram::DiagramCategory { field: "male".into(), colour: diagram::CATEGORY_COLORS[0] },
                diagram::DiagramCategory { field: "female".into(), colour: diagram::CATEGORY_COLORS[1] },
            ],
            size: diagram::DiagramSize::Scaled { min_size: 6.0, max_size: 40.0, min: 45_000.0, max: 100_000.0 },
            start_angle: 0.0,
            background: None,
            stroke: diagram::DiagramSettings::default_stroke(),
            stroke_width: 0.75,
            labels: diagram::DiagramLabel::Percent,
        });
        let v = serde_json::to_value(&l).unwrap();
        let back: Layer = serde_json::from_value(v.clone()).unwrap();
        assert_eq!(back.diagram, l.diagram);
        // Its values read from the row it draws on.
        let d = l.diagram.as_ref().unwrap();
        let (values, total) = d.values(&l.dataset, 0).unwrap();
        assert_eq!(total, 100_000.0);
        assert_eq!(values.len(), 2);
        for junk in [
            serde_json::json!("nonsense"),
            serde_json::json!({"kind": "hexagon"}),
            serde_json::json!({"categories": []}),
            serde_json::json!(17),
        ] {
            let mut v = v.clone();
            v["diagram"] = junk.clone();
            let read: Layer = serde_json::from_value(v).unwrap();
            assert!(read.diagram.is_none(), "{junk}");
        }
    }

    #[test]
    fn hostile_line_strokes_in_a_project_are_brought_into_range() {
        // A crafted project file: too many strokes, and widths and offsets far out of range.
        let mut l = Layer::new(1, Dataset::new("lines", GeometryType::Polyline, vec![]));
        l.line_strokes = vec![symbology::LineStroke { width: Some(1e30), offset: -1e30, ..Default::default() }; 5000];
        let text = serde_json::to_string(&l).unwrap();
        let back: Layer = serde_json::from_str(&text).unwrap();
        assert_eq!(back.line_strokes.len(), symbology::MAX_STROKES);
        assert_eq!(back.stroke_reads.all, symbology::StrokeRepairs { dropped: 4984, adjusted: 32 });
        assert!(
            back.line_strokes.iter().all(|st| st.width == Some(symbology::MAX_STROKE_WIDTH) && st.offset == -symbology::MAX_STROKE_OFFSET)
        );
    }

    #[test]
    fn dash_patterns_are_kept_and_hostile_ones_brought_into_range() {
        use symbology::{Dash, MAX_DASH_STEP, MAX_DASH_STEPS};
        // Built: in range, not all 0, at most MAX_DASH_STEPS.
        assert_eq!(Dash::new(&[4.0, 2.0]).map(|d| d.steps().to_vec()), Some(vec![4.0, 2.0]));
        assert_eq!(Dash::new(&[3.0]).map(|d| (d.even_steps(), d.period())), Some((vec![3.0, 3.0], 6.0)), "odd: twice over");
        for bad in [&[][..], &[0.0, 0.0], &[-1.0, 2.0], &[f32::NAN, 1.0], &[MAX_DASH_STEP + 1.0], &[1.0; MAX_DASH_STEPS + 1]] {
            assert!(Dash::new(bad).is_none(), "{bad:?}");
        }
        // Saved as a plain list and read back.
        let mut l = Layer::new(1, Dataset::new("lines", GeometryType::Polyline, vec![]));
        l.line_strokes = vec![symbology::LineStroke { dash: Dash::new(&[4.0, 2.0, 1.0, 2.0]), ..Default::default() }];
        let text = serde_json::to_string(&l).unwrap();
        assert!(text.contains(r#""dash":[4.0,2.0,1.0,2.0]"#), "{text}");
        assert_eq!(serde_json::from_str::<Layer>(&text).unwrap().line_strokes, l.line_strokes);
        // A crafted project's: steps clamped, too many cut, and one without length solid.
        let mut v: serde_json::Value = serde_json::from_str(&text).unwrap();
        let read = |v: &serde_json::Value| serde_json::from_value::<Layer>(v.clone()).unwrap().line_strokes[0].dash;
        v["line_strokes"][0]["dash"] = serde_json::json!([1e30, -5, 2]);
        assert_eq!(read(&v).map(|d| d.steps().to_vec()), Some(vec![MAX_DASH_STEP, 0.0, 2.0]));
        // Too large for an f32 (infinite once read): the longest step, as a large one is.
        v["line_strokes"][0]["dash"] = serde_json::json!([1e40, 2]);
        assert_eq!(read(&v).map(|d| d.steps().to_vec()), Some(vec![MAX_DASH_STEP, 2.0]));
        v["line_strokes"][0]["dash"] = serde_json::json!(vec![1.0; 5000]);
        assert_eq!(read(&v).map(|d| d.steps().len()), Some(MAX_DASH_STEPS));
        for solid in [serde_json::json!([0, 0]), serde_json::json!([]), serde_json::json!([-3])] {
            v["line_strokes"][0]["dash"] = solid.clone();
            assert_eq!(read(&v), None, "{solid}");
            // Read as a stroke alone too, so no empty pattern is ever made.
            let st = serde_json::from_value::<symbology::LineStroke>(v["line_strokes"][0].clone()).unwrap();
            assert_eq!(st.dash, None, "{solid}");
        }
    }

    #[test]
    fn markers_along_lines_are_kept_and_hostile_ones_brought_into_range() {
        use symbology::{LineMark, LineMarkers, MAX_LINE_MARKER_SIZE, MAX_MARKER_INTERVAL, MIN_MARKER_INTERVAL, Placements};
        let mut l = Layer::new(1, Dataset::new("lines", GeometryType::Polyline, vec![]));
        let m = LineMarkers {
            mark: LineMark::Marker(Marker::Triangle),
            size: 6.0,
            at: Placements::FIRST.with(Placements::LAST),
            interval: 20.0,
            offset_along: -2.0,
            rotate: false,
            average_angle: 15.0,
            angle: 45.0,
            outline: Some(Rgba::rgb(0, 0, 0)),
        };
        l.line_strokes = vec![
            symbology::LineStroke { markers: Some(m), ..Default::default() },
            symbology::LineStroke { markers: Some(LineMarkers { mark: LineMark::Hash, ..LineMarkers::default() }), ..Default::default() },
        ];
        // Saved with the places as codes, and read back as they were.
        let text = serde_json::to_string(&l).unwrap();
        assert!(text.contains(r#""at":["first","last"]"#) && text.contains(r#""mark":"hash""#), "{text}");
        assert_eq!(serde_json::from_str::<Layer>(&text).unwrap().line_strokes, l.line_strokes);
        // A stroke without markers is written as before.
        let plain = serde_json::to_string(&symbology::LineStroke::default()).unwrap();
        assert!(!plain.contains("markers"), "{plain}");

        // A crafted project's: sizes and intervals clamped, angles within a turn, places it doesn't
        // know left out (none at all: every interval).
        let mut v: serde_json::Value = serde_json::from_str(&text).unwrap();
        let read = |v: &serde_json::Value| serde_json::from_value::<Layer>(v.clone()).unwrap().line_strokes[0].markers.unwrap();
        let mk = &mut v["line_strokes"][0]["markers"];
        mk["size"] = serde_json::json!(1e30);
        mk["interval"] = serde_json::json!(0);
        mk["offset_along"] = serde_json::json!(-1e40);
        mk["average_angle"] = serde_json::json!(-3);
        mk["angle"] = serde_json::json!(-90);
        mk["at"] = serde_json::json!(["last", "sideways"]);
        let got = read(&v);
        assert_eq!((got.size, got.interval, got.offset_along), (MAX_LINE_MARKER_SIZE, MIN_MARKER_INTERVAL, -MAX_MARKER_INTERVAL));
        assert_eq!((got.average_angle, got.angle, got.at), (0.0, 270.0, Placements::LAST));
        v["line_strokes"][0]["markers"]["at"] = serde_json::json!(["sideways"]);
        assert_eq!(read(&v).at, Placements::INTERVAL);
        v["line_strokes"][0]["markers"]["at"] = serde_json::json!(vec!["first"; 5000]);
        assert_eq!(read(&v).at, Placements::FIRST);
        // Only what's given: the rest is the default.
        v["line_strokes"][0]["markers"] = serde_json::json!({});
        assert_eq!(read(&v), LineMarkers::default());
    }

    #[test]
    fn a_reference_scale_scales_sizes_with_the_map_and_hostile_ones_are_dropped() {
        let mut l = Layer::new(1, Dataset::new("lines", GeometryType::Polyline, vec![]));
        assert_eq!(l.size_factor(10_000.0), 1.0, "none: sizes stay as set");
        l.reference_scale = Some(25_000.0);
        assert_eq!(l.size_factor(25_000.0), 1.0);
        assert_eq!(l.size_factor(12_500.0), 2.0, "zoomed in twice: twice the size");
        assert_eq!(l.size_factor(100_000.0), 0.25);
        assert_eq!(l.size_factor(1.0), SIZE_FACTORS.1 as f32, "zoomed far in: kept in bounds");
        assert_eq!(l.size_factor(1e12), SIZE_FACTORS.0 as f32);
        for bad in [0.0, -5.0, f64::NAN, f64::INFINITY] {
            assert_eq!(l.size_factor(bad), 1.0, "scale {bad}");
        }
        // Saved and read back; a crafted project's out of range ones are none.
        let text = serde_json::to_string(&l).unwrap();
        assert_eq!(serde_json::from_str::<Layer>(&text).unwrap().reference_scale, Some(25_000.0));
        let mut v: serde_json::Value = serde_json::from_str(&text).unwrap();
        for bad in [serde_json::json!(0.0), serde_json::json!(-1.0), serde_json::json!(1e300), serde_json::Value::Null] {
            v["reference_scale"] = bad.clone();
            assert_eq!(serde_json::from_value::<Layer>(v.clone()).unwrap().reference_scale, None, "{bad}");
        }
        // Without a reference scale nothing is written.
        l.reference_scale = None;
        assert!(!serde_json::to_string(&l).unwrap().contains("reference_scale"));
    }

    #[test]
    fn no_fill_is_saved_only_when_on_and_an_unknown_one_reads_as_off() {
        let mut l = Layer::new(1, Dataset::new("parcels", GeometryType::Polygon, vec![]));
        assert!(!serde_json::to_string(&l).unwrap().contains("no_fill"));
        for how in [NoFill::Override, NoFill::Symbols] {
            l.no_fill = Some(how);
            let text = serde_json::to_string(&l).unwrap();
            assert_eq!(serde_json::from_str::<Layer>(&text).unwrap().no_fill, Some(how));
        }
        let mut v = serde_json::to_value(&l).unwrap();
        for unknown in [
            serde_json::json!("Later"),
            serde_json::json!(1),
            serde_json::json!(true),
            serde_json::json!({"Override": 1}),
            serde_json::Value::Null,
        ] {
            v["no_fill"] = unknown.clone();
            assert_eq!(serde_json::from_value::<Layer>(v.clone()).unwrap().no_fill, None, "{unknown}");
        }
        // What No Fill hid is saved with it; one that doesn't read is none kept.
        let kept = HiddenFills {
            alphas: vec![170, 0],
            fills: vec![fills::FillLayer::hatch(45.0, 4.0, 0.5)],
            class_fills: vec![(symbology::ClassRef::Index(1), vec![fills::FillLayer::default()])],
            partial: true,
        };
        l.hidden_fills = Some(kept.clone());
        let text = serde_json::to_string(&l).unwrap();
        assert_eq!(serde_json::from_str::<Layer>(&text).unwrap().hidden_fills, Some(kept));
        let mut v = serde_json::to_value(&l).unwrap();
        for unknown in
            [serde_json::json!("Later"), serde_json::json!({"alphas": [300]}), serde_json::json!({"class_fills": [["Later", []]]})]
        {
            v["hidden_fills"] = unknown.clone();
            assert_eq!(serde_json::from_value::<Layer>(v.clone()).unwrap().hidden_fills, None, "{unknown}");
        }
    }

    /// An image No Fill hid is saved with the layer, so it counts as one the layer keeps.
    #[test]
    fn an_image_no_fill_hid_is_one_the_layer_keeps() {
        let mut l = Layer::new(1, Dataset::new("parcels", GeometryType::Polygon, vec![]));
        let dots = fills::FillLayer {
            level: None,
            color: None,
            pattern: fills::FillPattern::Dots {
                marker: symbology::Marker::Picture(symbology::Picture::new("aGlkZGVu")),
                size: 2.0,
                outline: None,
                outline_width: 0.0,
                spacing: [6.0, 6.0],
                displacement: [0.0, 0.0],
                offset: [0.0, 0.0],
            },
        };
        assert!(!l.has_picture_markers());
        l.hidden_fills = Some(HiddenFills { fills: vec![dots], ..HiddenFills::default() });
        assert!(l.has_picture_markers());
        l.hidden_fills = Some(HiddenFills { class_fills: vec![(symbology::ClassRef::Index(0), vec![dots])], ..HiddenFills::default() });
        assert!(l.has_picture_markers());
    }

    #[test]
    fn a_saved_class_stack_reads_bounded_like_a_layer_stack() {
        // Restore Fill would refuse a class stack past MAX_FILLS, so a saved one reads at most that.
        let stack: Vec<_> = (0..fills::MAX_FILLS + 4).map(|_| serde_json::json!({})).collect();
        let saved = serde_json::json!({"class_fills": [[{"Index": 1}, stack]]});
        let read: HiddenFills = serde_json::from_value(saved).unwrap();
        assert_eq!(read.class_fills.len(), 1);
        assert_eq!(read.class_fills[0].0, symbology::ClassRef::Index(1));
        assert_eq!(read.class_fills[0].1.len(), fills::MAX_FILLS);
    }

    #[test]
    fn hostile_class_strokes_in_a_project_are_brought_into_range() {
        // The same for a class's own strokes, Unique Values' (and <all other values>') and
        // Graduated Colors'; a class listed with none is dropped.
        let wild = vec![symbology::LineStroke { width: Some(f32::MAX), offset: 1e30, ..Default::default() }; 5000];
        let tame = |v: &[symbology::LineStroke]| {
            v.len() == symbology::MAX_STROKES
                && v.iter().all(|st| st.width == Some(symbology::MAX_STROKE_WIDTH) && st.offset == symbology::MAX_STROKE_OFFSET)
        };
        let s = Symbol::default_for(GeometryType::Polyline, 0);
        let mut l = Layer::new(1, Dataset::new("lines", GeometryType::Polyline, vec![]));
        l.renderer = Renderer::Unique {
            field: "k".into(),
            classes: vec![("a".into(), s), ("b".into(), s)],
            other: s,
            ramp: Ramp::Ember,
            class_labels: Default::default(),
            other_label: None,
            class_strokes: [("a".to_string(), wild.clone()), ("b".to_string(), Vec::new())].into_iter().collect(),
            other_strokes: wild.clone(),
            class_fills: Default::default(),
            other_fills: Vec::new(),
            expression: None,
            keep_order: false,
            off: Default::default(),
            other_off: false,
            heading: None,
        };
        let back: Layer = serde_json::from_str(&serde_json::to_string(&l).unwrap()).unwrap();
        let Renderer::Unique { class_strokes, other_strokes, .. } = &back.renderer else { panic!("unique renderer expected") };
        assert!(tame(&class_strokes["a"]) && !class_strokes.contains_key("b") && tame(other_strokes));
        l.renderer = Renderer::Graduated {
            normalization: None,
            field: "k".into(),
            breaks: vec![1.0],
            symbols: vec![s],
            ramp: Ramp::Ember,
            method: ClassMethod::NaturalBreaks,
            min: 0.0,
            classes: 1,
            class_labels: Default::default(),
            class_strokes: [(0, wild)].into_iter().collect(),
            class_fills: Default::default(),
            off: Default::default(),
        };
        let back: Layer = serde_json::from_str(&serde_json::to_string(&l).unwrap()).unwrap();
        let Renderer::Graduated { class_strokes, .. } = &back.renderer else { panic!("graduated renderer expected") };
        assert!(tame(&class_strokes[&0]));
        // A project from before per-class strokes reads with none.
        let old = r#"{"Unique":{"field":"k","classes":[],"other":{"fill":[0,0,0,255],"stroke":[0,0,0,255],"stroke_width":1,"size":0,"marker":"Circle"},"ramp":"Ember"}}"#;
        let r: Renderer = serde_json::from_str(old).unwrap();
        assert!(!r.has_class_strokes());
    }

    /// A layer of one line around the equator of `n` vertices, zigzagging about 11 m either side of it, so
    /// display thinning keeps every vertex zoomed in and only the ends zoomed out.
    fn long_line(n: usize) -> Layer {
        let mut d = Dataset::new("line", GeometryType::Polyline, vec![]);
        let run = (0..n).map(|i| Coord::new(-170.0 + 340.0 * i as f64 / n as f64, if i % 2 == 0 { 1e-4 } else { -1e-4 })).collect();
        d.push(Some(Geometry::Line(vec![run])), vec![]);
        Layer::new(1, d)
    }

    #[test]
    fn ids_stay_unique_when_a_project_reaches_the_largest_id() {
        let mut m = Map::new("m");
        m.layers.push(Layer::new(u32::MAX, points()));
        let group = ServiceGroup {
            id: 0,
            name: "g".into(),
            url: String::new(),
            kind: String::new(),
            anonymous: false,
            expanded: true,
            children: vec![],
        };
        let a = m.add_dataset(points());
        let b = m.add_service_group(group);
        let c = m.add_dataset(points());
        let ids = [u32::MAX, a, b, c];
        assert!(ids.iter().all(|&id| id != 0));
        assert_eq!(ids.iter().collect::<std::collections::HashSet<_>>().len(), ids.len(), "{ids:?}");
    }

    #[test]
    fn a_map_takes_the_caches_a_copy_of_it_filled() {
        let mut m = Map::new("m");
        let id = m.add_dataset(points());
        let mut copy = m.clone();
        copy.layer_mut(id).unwrap().projected();
        m.adopt_caches(&copy);
        assert!(m.layer(id).unwrap().is_cached("mercator"));
        // Not once the geometry changed since.
        let mut m = Map::new("m");
        let id = m.add_dataset(points());
        let mut copy = m.clone();
        copy.layer_mut(id).unwrap().projected();
        m.layer_mut(id).unwrap().touch_geometry();
        m.adopt_caches(&copy);
        assert!(!m.layer(id).unwrap().is_cached("mercator"));
    }

    /// #4607: the lock a copy took as it was drawn, with its line anchors, where labels are
    /// locked and none is held yet; never over a lock held, nor while unlocked, paused, or with
    /// the copy's switches different.
    #[test]
    fn a_map_takes_the_lock_its_copy_took() {
        let key: LabelKey = (1, 2, 3, 4);
        let mut live = Map::new("m");
        live.label_display.locked = true;
        let mut copy = live.clone();
        copy.label_lock = Some(vec![(key, LockedPlace::default())]);
        copy.label_lock_line_anchors.insert(key, Coord::new(1.0, 2.0));
        let mut m = live.clone();
        assert!(m.adopt_label_lock(&copy));
        assert_eq!(m.label_lock, copy.label_lock);
        assert_eq!(m.label_lock_line_anchors, copy.label_lock_line_anchors);
        // A lock held already is kept.
        let mut m = live.clone();
        m.label_lock = Some(Vec::new());
        assert!(!m.adopt_label_lock(&copy));
        assert_eq!(m.label_lock, Some(Vec::new()));
        assert!(m.label_lock_line_anchors.is_empty());
        // Unlocked, paused, or switches that differ: none taken.
        for change in [
            |m: &mut Map| m.label_display.locked = false,
            |m: &mut Map| m.label_display.paused = true,
            |m: &mut Map| m.label_display.show_unplaced = true,
        ] {
            let mut m = live.clone();
            change(&mut m);
            assert!(!m.adopt_label_lock(&copy));
            assert!(m.label_lock.is_none() && m.label_lock_line_anchors.is_empty());
        }
        // Nor from a copy that took none.
        let mut m = live.clone();
        assert!(!m.adopt_label_lock(&live));
        assert!(m.label_lock.is_none());
    }

    /// On a map in the system a layer is held in, the geometry frames read for exact positions
    /// (labels, selection: [`Layer::projected_in`]) is its own rows, read in place: no copy is
    /// made or counted, an edit shows at once, and its thinned copy is made from those rows. A map
    /// in another system draws a copy, as before (#2032 C2f).
    #[test]
    fn a_held_layer_on_a_map_in_its_own_system_shares_its_rows() {
        let n = lod::THIN_ABOVE + 1000;
        let mut d = Dataset::new("zigzag", GeometryType::Polyline, vec![]);
        let run: Vec<Coord> = (0..n)
            .map(|i| Coord::new(500_000.0 + 100_000.0 * i as f64 / n as f64, 5_316_000.0 + if i % 2 == 0 { 1.0 } else { -1.0 }))
            .collect();
        d.push(Some(Geometry::Line(vec![run.clone()])), vec![]);
        d.held_in = Crs::Epsg(32632);
        let mut l = Layer::new(1, d);
        let own = projection::Flat::of(&Projection::Custom("EPSG:32632".into()));
        let before = l.view_cache_bytes();
        let stored = l.dataset.features.geometry(0).map(std::borrow::Cow::into_owned);
        let drawn = l.projected_in(&own, "utm");
        assert!(matches!(drawn, Shapes::Rows(_)), "its own rows");
        assert_eq!(drawn.get(0).as_deref(), stored.as_ref());
        assert_eq!(l.projected_extents(), &[l.dataset.features.geometry(0).unwrap().extent()]);
        assert!(l.projected.is_empty());
        assert!(l.view_cache_bytes() < before + 64 * 1024, "no copy counted: {} then {}", before, l.view_cache_bytes());
        assert!(l.is_cached("utm"));
        // Thinned from its rows, its ends as held.
        let thinned = l.thinned_in(&own, "utm", 1_000.0).get(0).map(std::borrow::Cow::into_owned).unwrap();
        assert!(lod::vertices(&thinned) < n / 40);
        let Geometry::Line(parts) = &thinned else { panic!("a line") };
        assert_eq!((parts[0][0], *parts[0].last().unwrap()), (run[0], *run.last().unwrap()));
        // A copy's extents, worked out elsewhere, are taken rather than made again (#2008), but not
        // for another system of the same rows.
        let mut fresh = Layer::new(2, l.dataset.clone());
        fresh.take_own_extents(&l, "other");
        assert!(!fresh.is_cached("utm") && !fresh.is_cached("other"));
        fresh.take_own_extents(&l, "utm");
        assert!(fresh.is_cached("utm") && std::sync::Arc::ptr_eq(&fresh.projected_extents, &l.projected_extents));
        assert!(matches!(fresh.projected_cache(), Shapes::Rows(_)));
        let mut relabelled = Layer::new(3, l.dataset.clone());
        relabelled.dataset.held_in = Crs::Epsg(25832);
        relabelled.take_own_extents(&l, "utm");
        assert!(!relabelled.is_cached("utm"));
        // An edit: the cache is made again, still its rows.
        l.dataset.features.set_geometry(0, Some(Geometry::Line(vec![run[..2].to_vec()])), &mut rustgis_data::ZmDrops::default());
        l.touch_geometry();
        assert!(!l.is_cached("utm"));
        assert!(l.projected_cache().is_empty(), "the rows aren't paired with extents made before the edit");
        assert_eq!(l.projected_in(&own, "utm").get(0).as_deref(), Some(&Geometry::Line(vec![run[..2].to_vec()])));
        // A copy of the layer (an undo snapshot, a drawing off the UI thread) shares it.
        let copy = l.clone();
        assert!(copy.projected_cache().same(l.projected_cache()));
        // On a map in another system, a copy, converted.
        let other = projection::Flat::of(&Projection::Custom("EPSG:25832".into()));
        let drawn = l.projected_in(&other, "etrs");
        assert!(matches!(drawn, Shapes::Copies(_)));
        assert_ne!(drawn.get(0).as_deref(), stored.as_ref());
        assert!(!l.projected.is_empty());
    }

    /// A display copy takes the room for a label point a row only where a frame may keep them: the
    /// labels of a polygon layer held in longitude/latitude, so any other layer near its budget keeps
    /// its copy (#4387).
    #[test]
    fn a_display_copy_reserves_label_point_room_only_where_labels_may_keep_them() {
        let n = lod::THIN_ABOVE + 1000;
        let ring: Vec<Coord> = (0..=n)
            .map(|k| {
                let a = (k % n) as f64 / n as f64 * std::f64::consts::TAU;
                Coord::new(2.0 + 0.1 * a.cos(), 3.0 + 0.1 * a.sin())
            })
            .collect();
        let bytes = |labels: bool, weight: u8| {
            let mut d = Dataset::new("g", GeometryType::Polygon, vec![]);
            d.push(Some(Geometry::Polygon(vec![vec![ring.clone()]])), vec![]);
            let mut l = Layer::new(1, d);
            l.labels.enabled = labels;
            l.labels.obstacle_weight = weight;
            assert!(l.prepare_display(&projection::Flat::Mercator, 1_000.0, false));
            l.display.as_ref().unwrap().bytes
        };
        let with = bytes(true, 0);
        let room = std::mem::size_of::<lod::LabelPoint>();
        assert_eq!(with - bytes(false, 0), room, "labels off");
        assert_eq!(with - bytes(true, 1), room, "labels keeping off the obstacles");
        // Labels switched on after the copy was made: made anew, with the room counted.
        let mut d = Dataset::new("g", GeometryType::Polygon, vec![]);
        d.push(Some(Geometry::Polygon(vec![vec![ring.clone()]])), vec![]);
        let mut l = Layer::new(1, d);
        assert!(l.prepare_display(&projection::Flat::Mercator, 1_000.0, false));
        assert!(l.display_label_point(0).is_none(), "no room counted, none made");
        l.labels.enabled = true;
        assert!(l.prepare_display(&projection::Flat::Mercator, 1_000.0, false));
        assert!(l.display_label_point(0).is_some());
        assert_eq!(l.display.as_ref().unwrap().bytes, with);
        assert_eq!(l.display_levels.len(), 1);
    }

    /// A layer held in the system its map is drawn in gets display copies made from its own rows,
    /// simplified as they are, with nothing converted and no full copy of it on the map; a map in
    /// another system makes none (it draws the projected copy, as before), and a projection made
    /// there drops those copies.
    #[test]
    fn a_held_layer_gets_display_copies_on_a_map_in_its_own_system() {
        let utm = Crs::Epsg(32632);
        let n = lod::THIN_ABOVE + 1000;
        let mut d = Dataset::new("zigzag", GeometryType::Polyline, vec![]);
        // Some 100 km east from 9°E at 48°N, zigzagging a metre either side.
        let run: Vec<Coord> = (0..n)
            .map(|i| Coord::new(500_000.0 + 100_000.0 * i as f64 / n as f64, 5_316_000.0 + if i % 2 == 0 { 1.0 } else { -1.0 }))
            .collect();
        d.push(Some(Geometry::Line(vec![run.clone()])), vec![]);
        d.held_in = utm;
        let mut l = Layer::new(1, d);
        let own = projection::Flat::of(&Projection::Custom("EPSG:32632".into()));
        assert!(l.prepare_display(&own, 1_000.0, false));
        assert!(l.projected_cache().is_empty(), "no copy of the whole layer on the map");
        let (g, extents) = l.display_cache().unwrap();
        let Some(Geometry::Line(parts)) = &g[0] else { panic!("a line") };
        assert!(lod::vertices(g[0].as_ref().unwrap()) < n / 40, "{}", lod::vertices(g[0].as_ref().unwrap()));
        // Its ends exactly as held.
        assert_eq!((parts[0][0], *parts[0].last().unwrap()), (run[0], *run.last().unwrap()));
        assert_eq!(extents, &[l.dataset.features[0].geometry.as_ref().unwrap().extent()]);
        // On a map in another system, and on Web Mercator, none is made.
        let other = projection::Flat::of(&Projection::Custom("EPSG:25832".into()));
        assert!(!l.prepare_display(&other, 1_000.0, false));
        assert!(!l.prepare_display(&projection::Flat::Mercator, 1_000.0, false));
        // Drawn there, the copies made for its own system go.
        assert!(l.prepare_display(&own, 1_000.0, false));
        l.projected_in(&other, "etrs");
        assert!(l.display_levels.is_empty());
    }

    #[test]
    fn display_projection_is_lazy_shared_bounded_and_invalidated() {
        let flat = projection::Flat::Mercator;
        let mut l = long_line(lod::THIN_ABOVE + 1000);
        let original = l.dataset.features.clone();
        assert!(l.prepare_display(&flat, 12_000.0, false));
        assert!(l.projected_cache().is_empty(), "display must not project discarded vertices");
        let (g, extents) = l.display_cache().unwrap();
        assert!(lod::vertices(g[0].as_ref().unwrap()) < (lod::THIN_ABOVE + 1000) / 40);
        let expected_extent = flat.project(original[0].geometry.as_ref().unwrap()).extent();
        assert_eq!(extents, &[expected_extent]);
        let before = l.view_cache_bytes();
        assert!(before > original.held_bytes());
        let mut copy = l.clone();
        assert!(copy.prepare_display(&flat, 12_000.0, false));
        assert_eq!(copy.display_cache().unwrap().0.as_ptr(), l.display_cache().unwrap().0.as_ptr());
        let mut receiver = long_line(1);
        receiver.dataset = l.dataset.clone();
        receiver.geometry_rev = l.geometry_rev;
        assert!(receiver.adopt_cache(&copy));
        assert_eq!(receiver.display_cache().unwrap().0.as_ptr(), l.display_cache().unwrap().0.as_ptr());
        // Requesting exact positions remains exact and drops the optional display copy.
        assert_eq!(copy.projected().len(), 1);
        assert!(copy.display_cache().is_none());
        assert_eq!(lod::vertices(&copy.projected_cache().get(0).unwrap()), lod::THIN_ABOVE + 1000);
        l.dataset.features.set_geometry(0, Some(Geometry::Point(Coord::new(11.5, 48.7))), &mut rustgis_data::ZmDrops::default());
        assert!(l.display_cache().is_none());
        assert!(!l.prepare_display(&flat, 24_000.0, false));
        l.dataset.features = original.clone();
        l.touch_geometry();
        assert!(l.display_cache().is_none());
        assert!(l.prepare_display(&flat, 24_000.0, false));
        l.clear_cache();
        assert!(l.display_cache().is_none());
        assert_eq!(l.view_cache_bytes(), original.held_bytes());
        assert!(lod::display(&original, lod::Rows::LonLat, 0, 12, 1, false, false).is_err());
        assert!(!long_line(100).prepare_display(&flat, 12_000.0, false));
        assert_eq!(l.dataset.features, original);
    }

    #[test]
    fn a_worker_projection_survives_an_attribute_edit() {
        let mut dataset =
            Dataset::new("points", GeometryType::Point, vec![rustgis_data::Field::new("n", rustgis_data::FieldType::Integer)]);
        dataset.push(Some(Geometry::Point(Coord::new(11.5, 48.7))), vec![rustgis_data::Value::Int(1)]);
        let mut live = Layer::new(1, dataset);
        let mut worker = live.clone();
        worker.projected();
        live.dataset.features.set_value(0, 0, rustgis_data::Value::Int(2));

        assert!(live.adopt_cache(&worker));
        assert!(std::sync::Arc::ptr_eq(&live.projected, &worker.projected));
        assert_eq!(live.dataset.features.value(0, 0), &rustgis_data::Value::Int(2));

        live.dataset.features.set_geometry(0, Some(Geometry::Point(Coord::new(12.0, 48.7))), &mut rustgis_data::ZmDrops::default());
        assert!(!live.is_cached("mercator"));
        assert!(!live.adopt_cache(&worker));
    }

    /// A layer whose rows share their geometry with another's (a join's output and the layer it
    /// joined to) draws from the other's projected copy rather than making a second one, and says
    /// the same places left out; a layer with equal but separate geometry, or one whose geometry
    /// changed, makes its own.
    #[test]
    fn layers_with_the_same_geometry_share_one_projected_copy() {
        let read = || {
            let mut d = Dataset::new("held", GeometryType::Point, vec![rustgis_data::Field::new("n", rustgis_data::FieldType::Integer)]);
            d.push(Some(Geometry::Point(Coord::new(3_513_304.5, 5_404_737.6))), vec![rustgis_data::Value::Int(1)]);
            // A place longitude/latitude can't give, counted where Web Mercator draws through it.
            d.push(Some(Geometry::Point(Coord::new(1e15, 5_400_000.0))), vec![rustgis_data::Value::Int(2)]);
            d.held_in = Crs::Epsg(31467);
            d
        };
        let d = read();
        let mut target = Layer::new(1, d.clone());
        let mut joined_rows = d;
        joined_rows.features.set_value(0, 0, rustgis_data::Value::Int(3));
        let mut joined = Layer::new(2, joined_rows);
        assert!(joined.dataset.features.shares_geometry(&target.dataset.features));

        target.projected();
        joined.projected();
        assert!(std::sync::Arc::ptr_eq(&target.projected, &joined.projected));
        assert!(std::sync::Arc::ptr_eq(&target.projected_extents, &joined.projected_extents));
        assert_eq!(joined.unplaced(), Some(&Ok(1)));
        // Equal geometry read again isn't the same geometry: its own copy, with the same places.
        let mut other = Layer::new(3, read());
        assert!(!other.dataset.features.shares_geometry(&target.dataset.features));
        other.projected();
        assert!(!std::sync::Arc::ptr_eq(&target.projected, &other.projected));
        assert_eq!(other.projected_cache().get(0), target.projected_cache().get(0));
        // A changed geometry is drawn as it is now, from a copy of its own.
        joined.dataset.features.set_geometry(
            0,
            Some(Geometry::Point(Coord::new(3_514_768.5, 5_406_965.4))),
            &mut rustgis_data::ZmDrops::default(),
        );
        joined.projected();
        assert!(!std::sync::Arc::ptr_eq(&target.projected, &joined.projected));
        assert_ne!(joined.projected_cache().get(0), target.projected_cache().get(0));
        assert_eq!(joined.unplaced(), Some(&Ok(1)));
    }

    /// A worker's display-only snapshot must preserve exact positions filled later by the UI.
    #[test]
    fn adopting_display_preserves_newer_exact_cache_and_its_budget() {
        let flat = projection::Flat::Mercator;
        for tight in [false, true] {
            let mut receiver = long_line(lod::THIN_ABOVE + 1000);
            let mut worker = receiver.clone();
            assert!(worker.prepare_display(&flat, 12_000.0, false));
            receiver.thinned_in(&flat, "mercator", 24_000.0);
            let exact = receiver.projected.clone();
            let extents = receiver.projected_extents.clone();
            let thinned = receiver.thinned.clone();
            let base = receiver.view_memory.base(&receiver.dataset.features, &receiver.projected, &receiver.projected_extents);
            if tight {
                let mut source = source::SourceLayer::default();
                source.byte_budget = base;
                worker.source = Some(source.clone());
                receiver.source = Some(source);
            }
            assert!(receiver.adopt_cache(&worker));
            assert!(receiver.is_cached("mercator"), "display-only adoption must keep exact positions");
            assert!(std::sync::Arc::ptr_eq(&exact, &receiver.projected));
            assert!(std::sync::Arc::ptr_eq(&extents, &receiver.projected_extents));
            if tight {
                assert!(receiver.display_cache().is_none());
                assert!(receiver.display_levels.is_empty());
                assert!(receiver.thinned.iter().all(|(_, c)| c.is_none()));
                assert!(receiver.view_cache_bytes() <= base);
            } else {
                assert!(std::sync::Arc::ptr_eq(&thinned, &receiver.thinned));
                assert_eq!(receiver.display_cache().unwrap().0.as_ptr(), worker.display_cache().unwrap().0.as_ptr());
            }
            receiver.projected();
            assert!(std::sync::Arc::ptr_eq(&exact, &receiver.projected), "the next exact request must reuse the allocation");
        }
    }

    #[test]
    fn streamed_display_uses_whole_layer_eligibility_and_respects_remaining_budget() {
        let flat = projection::Flat::Mercator;
        let mut chunk = long_line(100);
        assert!(!chunk.prepare_display(&flat, 1e6, false));
        // The complete source is detailed even though this chunk alone is small.
        assert!(chunk.prepare_display(&flat, 1e6, true));
        assert!(chunk.projected_cache().is_empty());
        let (g, extents) = chunk.display_cache().unwrap();
        assert!(lod::vertices(g[0].as_ref().unwrap()) < 100);
        assert_eq!(extents[0], flat.project(chunk.dataset.features[0].geometry.as_ref().unwrap()).extent());
        assert!(!chunk.prepare_display(&flat, 1e6, false), "chunk eligibility must not leak into ordinary drawing");
        assert!(chunk.prepare_display(&flat, 1e6, true));
        chunk.clear_cache();
        let mut source = source::SourceLayer::default();
        source.byte_budget = 1;
        chunk.source = Some(source);
        assert!(!chunk.prepare_display(&flat, 1e6, true));
        assert!(chunk.display_cache().is_none());
        // Budget exhaustion falls back to the original, fully projected geometry.
        let full = flat.project(chunk.dataset.features[0].geometry.as_ref().unwrap());
        assert_eq!(chunk.thinned_in(&flat, "mercator", 1e6), [Some(full)]);
    }

    /// #2678: a layer read in place counts its source's features, not the view's: whatever the
    /// source says (even `u64::MAX`), `None` when it doesn't; any other layer counts what it holds.
    #[test]
    fn a_layer_read_in_place_counts_its_source() {
        struct Says(rustgis_data::source::SourceInfo);
        impl rustgis_data::source::FeatureSource for Says {
            fn info(&self) -> &rustgis_data::source::SourceInfo {
                &self.0
            }
            fn read(&self, _: &rustgis_data::source::Request) -> rustgis_data::Result<rustgis_data::source::Batch> {
                Ok(rustgis_data::source::Batch::default())
            }
        }
        let mut ds = Dataset::new("sites", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
        ds.push(Some(Geometry::Point(Coord::new(1.0, 1.0))), vec![Value::Int(1)]);
        let bytes = std::sync::Arc::new(rustgis_data::source::fgb::write(&ds).unwrap());
        let info = rustgis_data::source::open_shared("sites.fgb", bytes, None).unwrap().info().clone();
        for count in [Some(101_082), Some(u64::MAX), Some(0), None] {
            let src = source::SourceLayer::from_path(
                "sites.fgb",
                None,
                Box::new(Says(rustgis_data::source::SourceInfo { count, ..info.clone() })),
            );
            let l = Layer::new_streamed(1, src);
            assert!(l.dataset.features.is_empty());
            assert_eq!(l.feature_count(), count);
        }
        // Not open yet: nothing to say.
        assert_eq!(Layer::new_streamed(1, source::SourceLayer::default()).feature_count(), None);
        let mut held = Layer::new(2, ds);
        assert_eq!(held.feature_count(), Some(1));
        held.definition_query = Some("n > 5".into());
        assert_eq!(held.feature_count(), Some(1), "a definition query doesn't change the size");
    }

    /// A source that applies the definition query as it reads (a database), and can't be walked:
    /// its narrowed copy holds the rows of `whole` the query keeps. The flag says how much of the
    /// query it applies (`None`: none).
    struct Applies(Box<dyn rustgis_data::source::FeatureSource>, Option<Applied>);
    impl rustgis_data::source::FeatureSource for Applies {
        fn info(&self) -> &rustgis_data::source::SourceInfo {
            self.0.info()
        }
        fn read(&self, req: &rustgis_data::source::Request) -> rustgis_data::Result<rustgis_data::source::Batch> {
            self.0.read(req)
        }
        fn measured_extent(&self) -> Option<rustgis_data::Result<Extent>> {
            Some(Ok(self.0.info().extent))
        }
        fn narrowed(&self, query: &rustgis_data::query::Expr, fields: &[Field]) -> Option<rustgis_data::source::Narrowed> {
            let applied = self.1?;
            let mut ds = Dataset::new("weeks", GeometryType::Point, fields.to_vec());
            ds.features = self.0.read(&rustgis_data::source::Request::all()).ok()?.features.into();
            let mut kept = Dataset::new("weeks", GeometryType::Point, fields.to_vec());
            for r in (0..ds.features.len()).filter(|&r| rustgis_data::query::eval(query, &ds, r)) {
                let f = ds.features.row(r)?;
                kept.push(f.geometry().map(std::borrow::Cow::into_owned), vec![f.value(0).to_value()]);
            }
            let bytes = rustgis_data::source::fgb::write(&kept).ok()?;
            let source = Applies(rustgis_data::source::open_bytes("kept.fgb", bytes, None).ok()?, self.1);
            Some(rustgis_data::source::Narrowed { source: Box::new(source), applied })
        }
    }

    /// A view of a layer whose source applies its definition query is a sample of the matches,
    /// counted as such, and another query reads the view again.
    #[test]
    fn a_source_that_applies_the_query_reads_its_matches_again_for_another_query() {
        let mut ds = Dataset::new("weeks", GeometryType::Point, vec![Field::new("week", FieldType::Integer)]);
        for i in 0..400 {
            ds.push(Some(Geometry::Point(Coord::new(f64::from(i) * 0.01, 0.0))), vec![Value::Int(i64::from(i % 4))]);
        }
        let bytes = std::sync::Arc::new(rustgis_data::source::fgb::write(&ds).unwrap());
        let handle = rustgis_data::source::open_shared("weeks.fgb", bytes.clone(), None).unwrap();
        let mut src = source::SourceLayer::from_bytes("weeks.fgb", bytes, None, Box::new(Applies(handle, Some(Applied::Exactly))));
        src.limit = 50;
        let mut l = Layer::new_streamed(1, src);
        let view = Extent::new(-1.0, -1.0, 5.0, 1.0);
        let weeks = |l: &Layer| -> Vec<Value> {
            l.visible_rows()
                .iter()
                .zip(l.dataset.features.iter())
                .filter(|(v, _)| **v)
                .filter_map(|(_, f)| f.attrs.first().cloned())
                .collect()
        };
        for week in [1, 2] {
            l.definition_query = Some(format!("week = {week}"));
            l.sync_source(&view, true);
            let shown = weeks(&l);
            assert_eq!(shown.len(), 50, "week {week}");
            assert!(shown.iter().all(|w| *w == Value::Int(week)), "week {week}: {shown:?}");
            let src = l.source.as_ref().unwrap();
            assert_eq!((src.sampled(), src.sampled_matches()), (Some((50, 100)), true));
        }
    }

    /// The view of a source that applied the whole query exactly isn't filtered again on the frame
    /// (each of its rows matches), one that applied it in part or rechecks it is, and so is one
    /// read with another query. The source here keeps every row, whatever it says it applied, so
    /// which rows show tells whether the layer applied the query again.
    #[test]
    fn only_a_view_its_source_applied_the_query_to_exactly_is_not_filtered_again() {
        struct Keeps(Box<dyn rustgis_data::source::FeatureSource>, Applied);
        impl rustgis_data::source::FeatureSource for Keeps {
            fn info(&self) -> &rustgis_data::source::SourceInfo {
                self.0.info()
            }
            fn read(&self, req: &rustgis_data::source::Request) -> rustgis_data::Result<rustgis_data::source::Batch> {
                self.0.read(req)
            }
            fn narrowed(&self, _: &rustgis_data::query::Expr, _: &[Field]) -> Option<rustgis_data::source::Narrowed> {
                let bytes = self.0.read(&rustgis_data::source::Request::all()).ok()?;
                let mut ds = Dataset::new("weeks", GeometryType::Point, vec![Field::new("week", FieldType::Integer)]);
                ds.features = bytes.features.into();
                let source = rustgis_data::source::open_bytes("kept.fgb", rustgis_data::source::fgb::write(&ds).ok()?, None).ok()?;
                Some(rustgis_data::source::Narrowed { source, applied: self.1 })
            }
        }
        let mut ds = Dataset::new("weeks", GeometryType::Point, vec![Field::new("week", FieldType::Integer)]);
        for i in 0..8 {
            ds.push(Some(Geometry::Point(Coord::new(f64::from(i) * 0.01, 0.0))), vec![Value::Int(i64::from(i % 4))]);
        }
        let bytes = std::sync::Arc::new(rustgis_data::source::fgb::write(&ds).unwrap());
        let view = Extent::new(-1.0, -1.0, 5.0, 1.0);
        for (applied, shown) in [(Applied::Exactly, 8), (Applied::Rechecked, 2), (Applied::Part, 2)] {
            let handle = rustgis_data::source::open_shared("weeks.fgb", bytes.clone(), None).unwrap();
            let src = source::SourceLayer::from_bytes("weeks.fgb", bytes.clone(), None, Box::new(Keeps(handle, applied)));
            let mut l = Layer::new_streamed(1, src);
            l.definition_query = Some("week = 1".into());
            l.sync_source(&view, true);
            let visible = l.visible_rows();
            assert_eq!((l.dataset.features.len(), visible.iter().filter(|v| **v).count()), (8, shown), "{applied:?}");
            assert_eq!(l.drawn_rows(1.0).iter().filter(|v| **v).count(), shown, "{applied:?}");
            // Other rows in their place (a whole-source read, as a web share makes): filtered.
            let mut copy = l.clone();
            copy.dataset.features = ds.features.clone();
            assert_eq!(copy.visible_rows().iter().filter(|v| **v).count(), 2, "{applied:?}: replaced rows");
            // Another query, not yet read: the rows read for the last one are filtered by it.
            l.definition_query = Some("week = 2".into());
            assert_eq!(l.visible_rows().iter().filter(|v| **v).count(), 2, "{applied:?}");
        }
    }

    /// What `layer.definitionQuery` says of a crowded view follows how much of the query its source
    /// applies: all of it (a view a sample of the matches), every term but rechecked, part, or none
    /// (the query filters a sample of every row). Each can leave matches out of a view.
    #[test]
    fn a_crowded_views_query_notice_follows_what_its_source_applies() {
        let mut ds = Dataset::new("weeks", GeometryType::Point, vec![Field::new("week", FieldType::Integer)]);
        for i in 0..400 {
            ds.push(Some(Geometry::Point(Coord::new(f64::from(i) * 0.01, 0.0))), vec![Value::Int(i64::from(i % 4))]);
        }
        let bytes = std::sync::Arc::new(rustgis_data::source::fgb::write(&ds).unwrap());
        for applies in [Some(Applied::Exactly), Some(Applied::Rechecked), Some(Applied::Part), None] {
            let handle = rustgis_data::source::open_shared("weeks.fgb", bytes.clone(), None).unwrap();
            let mut src = source::SourceLayer::from_bytes("weeks.fgb", bytes.clone(), None, Box::new(Applies(handle, applies)));
            src.limit = 50;
            assert_eq!(src.query_sample("week = 1", &ds.fields), Some((Some(400), 50, applies)), "{applies:?}");
            // Rows RustGIS wrote are counted here too, not only by the layer (#5796).
            src.count_written(0, 1);
            assert_eq!(src.query_sample("week = 1", &ds.fields), Some((Some(399), 50, applies)), "{applies:?}");
        }
    }

    /// #4301: a layer read in place gives the extent of the features its definition query shows
    /// once a database that applies the query measured it, for that query and that opening of its
    /// source only. A file isn't measured: it gives its whole extent, and says why.
    #[test]
    fn a_layer_read_in_place_keeps_its_querys_measured_extent() {
        let mut ds = Dataset::new("weeks", GeometryType::Point, vec![Field::new("week", FieldType::Integer)]);
        for i in 0..400 {
            ds.push(Some(Geometry::Point(Coord::new(f64::from(i) * 0.01, 0.0))), vec![Value::Int(i64::from(i % 4))]);
        }
        let bytes = std::sync::Arc::new(rustgis_data::source::fgb::write(&ds).unwrap());
        let open = |applied| {
            let handle = rustgis_data::source::open_shared("weeks.fgb", bytes.clone(), None).unwrap();
            Layer::new_streamed(1, source::SourceLayer::from_bytes("weeks.fgb", bytes.clone(), None, Box::new(Applies(handle, applied))))
        };
        let mut l = open(Some(Applied::Exactly));
        let whole = l.extent();
        assert!(l.shown_measure().is_none(), "no query, nothing to measure");
        l.definition_query = Some("week = 1".into());
        assert_eq!((l.shown_extent(), l.shown_unmeasured().as_deref()), (whole, Some("it wasn't measured")));
        let m = l.shown_measure().unwrap();
        assert!(l.keep_shown(&m, m.run().unwrap()));
        assert_eq!(l.shown_extent(), Extent::new(1.0 * 0.01, 0.0, 397.0 * 0.01, 0.0));
        // A database, whose rows can change, is asked each time.
        assert!(l.shown_measure().is_some() && l.shown_unmeasured().is_none());
        // Another query: the whole extent until measured.
        l.definition_query = Some("week = 2".into());
        assert_eq!(l.shown_extent(), whole);
        let week2 = l.shown_measure().unwrap();
        // A measure of a query the layer no longer has isn't kept.
        l.definition_query = Some("week = 3".into());
        assert!(!l.keep_shown(&week2, week2.run().unwrap()));
        // What another opening of the source measured isn't kept.
        let mut other = open(Some(Applied::Exactly));
        other.definition_query = l.definition_query.clone();
        let m = other.shown_measure().unwrap();
        assert!(!l.keep_shown(&m, m.run().unwrap()));
        assert_eq!(l.shown_extent(), whole);
        // A failed measure of another query leaves the current one; one of it forgets the last.
        let m = l.shown_measure().unwrap();
        assert!(l.keep_shown(&m, m.run().unwrap()));
        assert!(!l.forget_shown(&week2));
        assert!(l.shown_unmeasured().is_none());
        assert!(l.forget_shown(&m));
        assert_eq!(l.shown_unmeasured().as_deref(), Some("it wasn't measured"));
        // Saved edits reset the source: measured again.
        assert!(l.keep_shown(&m, m.run().unwrap()));
        l.source.as_mut().unwrap().reset();
        assert_eq!((l.shown_extent(), l.shown_unmeasured().as_deref()), (whole, Some("it wasn't measured")));
        // A database applying part of the query, and a file, aren't measured, and say why.
        for (applied, why) in [
            (Some(Applied::Part), "the database applies only part of the query"),
            (None, "only a database that applies the whole query measures the features it shows"),
        ] {
            let mut l = open(applied);
            l.definition_query = Some("week = 1".into());
            assert!(l.shown_measure().is_none(), "{applied:?}");
            assert_eq!((l.shown_extent(), l.shown_unmeasured().as_deref()), (whole, Some(why)));
        }
    }

    /// #1456: a view holding more features than it reads keeps its limit of the definition
    /// query's matches, so a match the unfiltered sample leaves out still draws.
    #[test]
    fn a_streamed_view_reads_its_definition_querys_matches() {
        let mut ds = Dataset::new("sites", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
        for i in 0..5 {
            ds.push(Some(Geometry::Point(Coord::new(f64::from(i), 0.0))), vec![Value::Int(i64::from(i))]);
        }
        let bytes = std::sync::Arc::new(rustgis_data::source::fgb::write(&ds).unwrap());
        let handle = rustgis_data::source::open_shared("sites.fgb", bytes.clone(), None).unwrap();
        let mut src = source::SourceLayer::from_bytes("sites.fgb", bytes, None, handle);
        src.limit = 2;
        let mut l = Layer::new_streamed(1, src);
        let view = Extent::new(-1.0, -1.0, 5.0, 1.0);
        let shown = |l: &Layer| -> Vec<Value> {
            l.visible_rows()
                .iter()
                .zip(l.dataset.features.iter())
                .filter(|(v, _)| **v)
                .filter_map(|(_, f)| f.attrs.first().cloned())
                .collect()
        };
        l.sync_source(&view, true);
        let sampled = shown(&l);
        assert_eq!(sampled.len(), 2, "the view reads a sample of two");
        let left_out = (0..5).find(|n| !sampled.contains(&Value::Int(*n))).unwrap();
        l.definition_query = Some(format!("n = {left_out}"));
        assert!(shown(&l).is_empty(), "filtering the sample loses the match");
        l.sync_source(&view, true);
        assert_eq!(shown(&l), [Value::Int(left_out)]);
        // More matches than the view reads: a sample of them, up to its limit, counted as matches.
        l.definition_query = Some(format!("n <> {left_out}"));
        l.sync_source(&view, true);
        assert_eq!((shown(&l).len(), l.dataset.features.len()), (2, 2));
        let src = l.source.as_ref().unwrap();
        assert_eq!((src.sampled(), src.sampled_matches()), (Some((2, 4)), true));
        // The sample cannot prove the position of rows whose predecessors it omitted.
        l.definition_query = Some("@row_number = 1".into());
        l.sync_source(&view, true);
        assert!(l.source.as_ref().unwrap().read_error().unwrap().contains("Use Load All Features"));
        // The words in a string literal are only text.
        l.definition_query = Some(format!("n = {left_out} or 'x' = '@row_number'"));
        l.sync_source(&view, true);
        assert_eq!(shown(&l), [Value::Int(left_out)]);
        // However it's quoted or nested, a row number is found in the parsed query.
        l.definition_query = Some(format!("!n! = {left_out} and (@row_number >= 1 or 'it''s' = '')"));
        l.sync_source(&view, true);
        assert!(l.source.as_ref().unwrap().read_error().unwrap().contains("Use Load All Features"));
        // One view on two series pages: a sampled-out match must arrive on each page,
        // and the map view afterwards must evaluate the same query with null page variables.
        l.definition_query = Some("n = @page_number - 1".into());
        for number in [left_out as usize + 1, (left_out as usize + 1) % 5 + 1] {
            let env = rustgis_data::query::Env {
                page: Some(std::sync::Arc::new(rustgis_data::query::SeriesPage { feature_id: 1, name: number.to_string(), number })),
                ..Default::default()
            };
            l.sync_source_with(&view, None, None, None, true, true, &env);
            assert_eq!(l.dataset.features.len(), 1);
            assert_eq!(l.dataset.value(0, 0), &Value::Int(number as i64 - 1));
            assert_eq!(l.drawn_rows_with(1e6, &env), [true]);
        }
        l.sync_source(&view, true);
        assert!(l.dataset.features.is_empty());
        // A query that doesn't parse leaves the view as read without one, as for loaded layers.
        l.definition_query = Some("n = = 1".into());
        l.sync_source(&view, true);
        assert_eq!(shown(&l), sampled);
    }

    /// A spatial window must not call its first row the first row of the whole layer.
    #[test]
    fn a_spatial_window_does_not_renumber_a_definition_query() {
        let mut ds = Dataset::new("sites", GeometryType::Point, vec![]);
        for x in [-20.0, 20.0] {
            ds.push(Some(Geometry::Point(Coord::new(x, 0.0))), vec![]);
        }
        let bytes = std::sync::Arc::new(rustgis_data::source::fgb::write(&ds).unwrap());
        let source = rustgis_data::source::open_shared("sites.fgb", bytes.clone(), None).unwrap();
        let reader = source::SourceLayer::from_bytes("sites.fgb", bytes, None, source);
        let mut layer = Layer::new_streamed(1, reader);
        let whole = layer.load_all().unwrap();
        let first = whole.features.first().unwrap();
        let other = whole.features.last().unwrap();
        let view = other.geometry.as_ref().unwrap().extent().padded(0.0, 0.1);
        layer.sync_source(&view, true);
        assert_eq!(layer.dataset.features.len(), 1);
        assert_eq!(layer.dataset.features[0].id, other.id);
        layer.selection.push(0);
        layer.definition_query = Some("@row_number = 1".into());
        assert_eq!(layer.visible_rows(), [false], "old window rows must not be renumbered before the read");
        let table = |layer: &Layer| layout::table_listing(layer, Default::default(), &Default::default()).first(5);
        assert!(table(&layer).is_empty(), "a layout table lists what the map draws (#3478)");
        layer.sync_source(&view, true);
        assert_eq!(layer.query_rows(&whole).as_deref(), Some(&[true, false][..]));
        assert_eq!(layer.dataset.features[0].id, other.id);
        assert_eq!(layer.selection, [0]);
        assert!(layer.visible_rows().iter().all(|visible| !visible));
        let why = layer.source.as_ref().unwrap().read_error().unwrap();
        assert!(why.contains("@row_number") && why.contains("Use Load All Features"), "{why}");

        let prefix = first.geometry.as_ref().unwrap().extent().padded(0.0, 0.1);
        layer.sync_source(&prefix, true);
        assert_eq!(layer.visible_rows(), [true]);
        assert_eq!(layer.dataset.features[0].id, first.id);
        assert!(layer.source.as_ref().unwrap().read_error().is_none());

        // Even a correctly numbered prefix can omit the feature the query asks for.
        layer.definition_query = Some("@row_number = 2".into());
        let source = layer.source.as_mut().unwrap();
        source.limit = 1;
        source.reset();
        layer.sync_source(&Extent::WORLD_LONLAT, true);
        let source = layer.source.as_ref().unwrap();
        assert_eq!(source.sampled(), Some((1, 2)));
        assert_eq!(layer.dataset.features[0].id, first.id);
        assert_eq!(layer.query_rows(&whole).as_deref(), Some(&[false, true][..]));
        assert_eq!(layer.visible_rows(), [false]);
        assert!(source.read_error().is_some_and(|why| why.contains("@row_number") && why.contains("Use Load All Features")));

        let source = layer.source.as_mut().unwrap();
        source.limit = 2;
        source.reset();
        layer.sync_source(&Extent::WORLD_LONLAT, true);
        assert_eq!(layer.visible_rows(), [false, true]);
        assert!(layer.source.as_ref().unwrap().read_error().is_none());
    }

    /// The GeoJSON index knows that the geometry-less row belongs before a spatial match.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_geojson_window_uses_the_whole_layer_position() {
        // Remove the fixture on a failing assertion too, without adding a test dependency.
        struct Remove(std::path::PathBuf);
        impl Drop for Remove {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }
        let mut ds = Dataset::new("sites", GeometryType::Point, vec![]);
        ds.push(None, vec![]);
        ds.push(Some(Geometry::Point(Coord::new(20.0, 0.0))), vec![]);
        let path = std::env::temp_dir().join(format!("rustgis-map-row-number-{}.geojson", std::process::id()));
        let _remove = Remove(path.clone());
        std::fs::write(&path, rustgis_data::io::to_geojson(&ds).to_string()).unwrap();
        let source = rustgis_data::source::geojson::GeoJsonSource::open_path(&path, "sites").unwrap();
        let reader = source::SourceLayer::from_path(path.to_string_lossy(), None, Box::new(source));
        let mut layer = Layer::new_streamed(1, reader);
        let view = Extent::new(19.0, -1.0, 21.0, 1.0);
        layer.sync_source(&view, true);
        assert_eq!(layer.dataset.features.len(), 1);
        let number = rustgis_data::query::parse_fields("@row_number", &layer.dataset).unwrap();
        assert_eq!(rustgis_data::query::value(&number, &layer.dataset, 0, &Default::default()), Value::Int(2));

        layer.definition_query = Some("@ROW_NUMBER = 2".into());
        layer.sync_source(&view, true);
        assert_eq!(layer.visible_rows(), [true]);
        assert_eq!(layer.query_rows(&layer.load_all().unwrap()).as_deref(), Some(&[false, true][..]));
        assert!(layer.source.as_ref().unwrap().read_error().is_none());
        std::fs::remove_file(path).unwrap();
    }

    /// A label's and a symbol's `@row_number` is the feature's place in the whole layer, not in the
    /// window; where the window can't tell, it is empty and the layer says so once (#1998).
    #[test]
    fn a_windows_row_number_expressions_count_the_whole_layer() {
        let mut ds = Dataset::new("sites", GeometryType::Point, Vec::new());
        for x in [-20.0, 0.0, 20.0] {
            ds.push(Some(Geometry::Point(Coord::new(x, 0.0))), Vec::new());
        }
        let bytes = std::sync::Arc::new(rustgis_data::source::fgb::write(&ds).unwrap());
        let handle = rustgis_data::source::open_shared("sites.fgb", bytes.clone(), None).unwrap();
        let mut layer = Layer::new_streamed(1, source::SourceLayer::from_bytes("sites.fgb", bytes, None, handle));
        let whole = layer.load_all().unwrap();
        let around = |row: usize| whole.features[row].geometry.as_ref().unwrap().extent().padded(0.0, 0.1);
        let numbers = |layer: &Layer| {
            let e = rustgis_data::query::parse_fields("@row_number", &layer.dataset).unwrap();
            let value = |row| rustgis_data::query::value(&e, &layer.dataset, row, &Default::default());
            (0..layer.dataset.features.len()).map(value).collect::<Vec<_>>()
        };
        let said = |layer: &mut Layer| layer.source.as_mut().unwrap().take_read_notes();

        // Nothing drawn by a row number: nothing said, whatever the window.
        layer.sync_source(&around(2), true);
        assert_eq!(numbers(&layer), [Value::Null]);
        assert!(said(&mut layer).is_empty());
        // Nor by a label class that is hidden.
        layer.labels.enabled = true;
        layer.labels.classes.push(LabelClass { visible: false, ..layer.labels.default.clone() });
        layer.labels.classes[0].by.text = Some("@row_number".into());
        layer.labels.classes[0].where_ = Some("@row_number = 3".into());
        layer.sync_source(&around(2), true);
        assert!(said(&mut layer).is_empty());
        layer.labels.classes[0].visible = true;
        assert!(["@row_number", "@row_number = 3"].iter().all(|text| layer.drawing_expressions(None, None, true).contains(text)));
        layer.labels.classes.clear();
        layer.labels.enabled = false;

        // Said when the expression is given, without another read, and once.
        layer.symbol_by.size = Some("@row_number * 2".into());
        layer.sync_source(&around(2), true);
        let notes = said(&mut layer);
        assert_eq!(notes.texts().collect::<Vec<_>>(), [unnumbered(1)]);
        assert_eq!(notes[0].loss, Some(rustgis_data::loss::LossCode::DroppedCalculationResult));
        layer.sync_source(&around(1), true);
        assert_eq!(numbers(&layer), [Value::Null], "the window's first row isn't the layer's");
        assert!(said(&mut layer).is_empty());

        // A display filter reading `@row_number` hides unnumbered rows and says so once, while
        // keeping matching rows on a numbered window.
        layer.symbol_by.size = None;
        layer.source.as_mut().unwrap().forget_read_notes();
        layer.display_filters =
            vec![effects::DisplayFilter { name: "f".into(), min_scale: Some(1e5), max_scale: None, where_: "@row_number >= 1".into() }];
        // Not at a scale the filter doesn't apply at.
        layer.sync_source_with(&around(1), None, Some(1e6), None, true, true, &rustgis_data::query::Env::default());
        assert!(said(&mut layer).is_empty());
        layer.display_filters[0].min_scale = None;
        layer.sync_source_with(&around(1), None, Some(1e6), None, true, true, &rustgis_data::query::Env::default());
        assert_eq!(layer.drawn_rows_with(1e6, &rustgis_data::query::Env::default()), [false]);
        let notes = said(&mut layer);
        assert_eq!(notes.texts().collect::<Vec<_>>(), [unnumbered(1)]);
        assert_eq!(notes[0].loss, Some(rustgis_data::loss::LossCode::DroppedCalculationResult));

        // The file's first features, and all of them, are numbered.
        layer.sync_source(&around(0), true);
        assert_eq!(numbers(&layer), [Value::Int(1)]);
        assert_eq!(layer.drawn_rows_with(1e6, &rustgis_data::query::Env::default()), [true]);
        layer.sync_source(&Extent::WORLD_LONLAT, true);
        assert_eq!(numbers(&layer), [1, 2, 3].map(Value::Int));
        assert_eq!(layer.drawn_rows_with(1e6, &rustgis_data::query::Env::default()), [true, true, true]);

        // Paused labels aren't drawn, so they lose nothing until they are.
        layer.display_filters.clear();
        layer.source.as_mut().unwrap().forget_read_notes();
        layer.labels.enabled = true;
        layer.labels.default.by.text = Some("@row_number".into());
        layer.labels.classes = vec![layer.labels.default.clone()];
        let mut map = Map::new("Map");
        let id = map.add_layer(layer);
        map.label_display.paused = true;
        map.sync_sources(&around(2), 1e6, true);
        assert!(said(map.layer_mut(id).unwrap()).is_empty());
        map.label_display.paused = false;
        map.sync_sources(&around(2), 1e6, true);
        assert_eq!(said(map.layer_mut(id).unwrap()).texts().collect::<Vec<_>>(), [unnumbered(1)]);
    }

    /// A label class left out only by its viewing distance draws no labels, so its `@row_number`
    /// loses nothing and says nothing (#5507): the notice waits for a `closest`/`farthest` the
    /// distance is within, as it does for a class out of its scale range.
    #[test]
    fn a_label_class_out_of_its_viewing_distance_says_no_row_number() {
        let mut ds = Dataset::new("sites", GeometryType::Point, Vec::new());
        for x in [-20.0, 0.0, 20.0] {
            ds.push(Some(Geometry::Point(Coord::new(x, 0.0))), Vec::new());
        }
        let bytes = std::sync::Arc::new(rustgis_data::source::fgb::write(&ds).unwrap());
        let handle = rustgis_data::source::open_shared("sites.fgb", bytes.clone(), None).unwrap();
        let mut layer = Layer::new_streamed(1, source::SourceLayer::from_bytes("sites.fgb", bytes, None, handle));
        // One feature's window: its rows can't be numbered for the whole layer.
        let whole = layer.load_all().unwrap();
        let around = whole.features[2].geometry.as_ref().unwrap().extent().padded(0.0, 0.1);
        let said = |layer: &mut Layer| layer.source.as_mut().unwrap().take_read_notes();
        let env = rustgis_data::query::Env::default();
        layer.labels.enabled = true;
        let mut class = layer.labels.default.clone();
        class.by.text = Some("@row_number".into());
        layer.labels.classes = vec![class];

        // Too near for `closest`, too far for `farthest`: nothing said at either distance.
        layer.labels.classes[0].closest = Some(1e6);
        layer.sync_source_with(&around, None, Some(1e3), Some(1e3), true, true, &env);
        assert!(said(&mut layer).is_empty());
        layer.labels.classes[0].closest = None;
        layer.labels.classes[0].farthest = Some(10.0);
        layer.sync_source_with(&around, None, Some(1e3), Some(1e3), true, true, &env);
        assert!(said(&mut layer).is_empty());
        // Within both, the class draws and the notice is said once.
        layer.labels.classes[0].farthest = Some(1e6);
        layer.sync_source_with(&around, None, Some(1e3), Some(1e3), true, true, &env);
        assert_eq!(said(&mut layer).texts().collect::<Vec<_>>(), [unnumbered(1)]);
        layer.sync_source_with(&around, None, Some(1e3), Some(1e3), true, true, &env);
        assert!(said(&mut layer).is_empty());
        // No distance known keeps the class counted, as before.
        layer.source.as_mut().unwrap().forget_read_notes();
        layer.labels.classes[0].closest = Some(1e12);
        layer.sync_source_with(&around, None, Some(1e3), None, true, true, &env);
        assert_eq!(said(&mut layer).texts().collect::<Vec<_>>(), [unnumbered(1)]);
    }

    /// An output drawn on a copy reads its layers itself, though an earlier one left the map a window
    /// that would serve: what that read lost is this output's to say too (#1998).
    #[test]
    fn an_outputs_copy_reads_its_layers_again() {
        let mut ds = Dataset::new("sites", GeometryType::Point, Vec::new());
        ds.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), Vec::new());
        let bytes = std::sync::Arc::new(rustgis_data::source::fgb::write(&ds).unwrap());
        let handle = rustgis_data::source::open_shared("sites.fgb", bytes.clone(), None).unwrap();
        let mut map = Map::new("Map");
        map.layers.push(Layer::new_streamed(1, source::SourceLayer::from_bytes("sites.fgb", bytes, None, handle)));
        let reads = |map: &mut Map| {
            map.sync_sources(&Extent::new(-1.0, -1.0, 1.0, 1.0), 1e6, true);
            map.layers[0].source.as_ref().unwrap().reads
        };
        let drawn = reads(&mut map);
        assert_eq!(reads(&mut map), drawn, "the same output's next page keeps its window");
        assert_eq!(reads(&mut map.detached()), drawn + 1);
    }

    /// A Shapefile is drawn a chunk at a time from its first record, which numbers its features, so
    /// nothing is said of a window that can't (#1998).
    #[test]
    fn a_layer_drawn_in_chunks_says_nothing_of_its_windows_row_numbers() {
        let path = std::env::temp_dir().join(format!("rustgis-chunk-row-numbers-{}.shp", std::process::id()));
        let mut ds = Dataset::new("sites", GeometryType::Point, Vec::new());
        for x in [-20.0, 0.0, 20.0] {
            ds.push(Some(Geometry::Point(Coord::new(x, 0.0))), Vec::new());
        }
        rustgis_data::io::write_path(&ds, &path).unwrap();
        let handle = rustgis_data::source::open_path(&path, None).unwrap();
        let mut layer = Layer::new_streamed(1, source::SourceLayer::from_path(path.to_str().unwrap(), None, handle));
        layer.symbol_by.size = Some("@row_number * 2".into());
        layer.sync_source(&Extent::new(19.0, -1.0, 21.0, 1.0), true);
        assert_eq!(layer.dataset.features.row_numbers(), rustgis_data::RowNumbers::Unknown);
        assert!(layer.source.as_mut().unwrap().take_read_notes().is_empty());
        // A click still finds what a filter by number may have drawn.
        // But not what its other conditions leave out, false or null.
        for (where_, kept) in [
            ("@row_number >= 1", true),
            ("@row_number IS NOT NULL", true),
            ("@row_number >= 1 AND $id > 0", true),
            ("@row_number >= 1 AND $id < 0", false),
            ("@row_number >= 1 AND nullif($id, $id) = 1", false),
        ] {
            layer.display_filters =
                vec![effects::DisplayFilter { name: "f".into(), min_scale: None, max_scale: None, where_: where_.into() }];
            assert_eq!(layer.drawn_rows_with(1e6, &rustgis_data::query::Env::default()), [kept], "{where_}");
        }
        drop(layer);
        for extension in ["shp", "shx", "dbf", "prj", "cpg"] {
            let _ = std::fs::remove_file(path.with_extension(extension));
        }
    }

    #[test]
    fn geometry_only_lod_does_not_charge_for_unused_extents() {
        let l = long_line(100);
        let copy = lod::project_budgeted(&l.dataset.features, lod::Rows::LonLat, 20, usize::MAX).unwrap();
        let budget = lod::cache_bytes(&copy);
        assert_eq!(lod::project_budgeted(&l.dataset.features, lod::Rows::LonLat, 20, budget).unwrap(), copy);
        assert!(lod::display(&l.dataset.features, lod::Rows::LonLat, 0, 20, budget, true, false).is_err());
    }

    /// Tilted bands and zoom reversals reuse bounded display levels shared by snapshots.
    #[test]
    fn display_levels_are_reused_across_bands_and_bounded_together() {
        let flat = projection::Flat::Mercator;
        let mut l = long_line(lod::THIN_ABOVE + 1000);
        let tolerances = [12_000.0, 24_000.0, 48_000.0];
        let before = lod::DISPLAY_BUILDS.get();
        let mut pointers = Vec::new();
        for tol in tolerances {
            assert!(l.prepare_display(&flat, tol, false));
            pointers.push(l.display_cache().unwrap().0.as_ptr());
        }
        let mut copy = l.clone();
        for _ in 0..3 {
            for (tol, pointer) in tolerances.into_iter().zip(&pointers) {
                assert!(copy.prepare_display(&flat, tol, false));
                assert_eq!(copy.display_cache().unwrap().0.as_ptr(), *pointer);
            }
        }
        assert_eq!(lod::DISPLAY_BUILDS.get(), before + 3);
        assert!(copy.projected_cache().is_empty());
        let available = copy.display_levels.iter().map(|d| d.bytes).min().unwrap();
        let base = copy.view_memory.base(&copy.dataset.features, &copy.projected, &copy.projected_extents);
        let mut source = source::SourceLayer::default();
        source.byte_budget = base + available;
        copy.source = Some(source);
        assert!(copy.prepare_display(&flat, 48_000.0, false));
        assert!(copy.display_levels.iter().map(|d| d.bytes).sum::<usize>() <= available);
        assert_eq!(copy.display_levels.len(), 1);
        copy.touch_geometry();
        assert!(copy.prepare_display(&flat, 48_000.0, false));
        assert_eq!(lod::DISPLAY_BUILDS.get(), before + 4);
        copy.clear_cache();
        assert!(copy.display_levels.is_empty());
    }

    /// Unchanged budgets leave snapshot LOD arrays shared; only eviction needs a private array.
    #[test]
    fn trimming_lod_preserves_snapshot_sharing_when_nothing_is_evicted() {
        let flat = projection::Flat::Mercator;
        let mut l = long_line(lod::THIN_ABOVE + 1000);
        l.thinned_in(&flat, "mercator", 12_000.0);
        let mut copy = l.clone();
        copy.trim_thinned_levels(lod::CACHE_BYTES);
        assert!(std::sync::Arc::ptr_eq(&l.thinned, &copy.thinned));
        copy.trim_thinned_levels(0);
        assert!(!std::sync::Arc::ptr_eq(&l.thinned, &copy.thinned));
        assert!(l.thinned.iter().any(|(_, c)| c.is_some()));
        assert!(copy.thinned.iter().all(|(_, c)| c.is_none()));
    }

    /// Display and exact-consumer LOD levels coexist within one source budget, including shrinkage.
    #[test]
    fn display_and_exact_lod_share_one_budget() {
        let flat = projection::Flat::Mercator;
        let mut l = long_line(lod::THIN_ABOVE + 1000);
        assert!(l.prepare_display(&flat, 12_000.0, false));
        let display_bytes = l.display_levels[0].bytes;
        l.projected();
        assert_eq!(l.display_levels.len(), 1);
        let base = l.view_memory.base(&l.dataset.features, &l.projected, &l.projected_extents);
        let copy = lod::project_budgeted(&l.dataset.features, lod::Rows::LonLat, lod::level(24_000.0).unwrap(), usize::MAX).unwrap();
        let extra = lod::cache_bytes(&copy);
        let mut source = source::SourceLayer::default();
        source.byte_budget = base + display_bytes + extra;
        l.source = Some(source);
        l.thinned_in(&flat, "mercator", 24_000.0);
        assert_eq!(l.display_levels.len(), 1);
        assert!(l.thinned.iter().any(|(_, c)| c.is_some()));
        assert!(l.view_cache_bytes() <= base + display_bytes + extra);
        l.source.as_mut().unwrap().byte_budget = base + display_bytes;
        l.thinned_in(&flat, "mercator", 24_000.0);
        assert_eq!(l.display_levels.len(), 1);
        assert!(l.thinned.iter().all(|(_, c)| c.is_none()));
        assert!(l.view_cache_bytes() <= base + display_bytes);
        l.source.as_mut().unwrap().byte_budget = base;
        l.thinned_in(&flat, "mercator", f64::NAN);
        assert!(l.display_levels.is_empty());
        assert!(l.thinned.iter().all(|(_, c)| c.is_none()));
        assert!(l.view_cache_bytes() <= base);
    }

    /// Invalid requests hide the active display without discarding reusable Mercator levels.
    #[test]
    fn invalid_display_requests_clear_the_active_cache() {
        let flat = projection::Flat::Mercator;
        let mut l = long_line(lod::THIN_ABOVE + 1000);
        for tol in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert!(l.prepare_display(&flat, 12_000.0, false));
            assert!(l.display_cache().is_some());
            assert!(!l.prepare_display(&flat, tol, false));
            assert!(l.display_cache().is_none());
            assert_eq!(l.display_levels.len(), 1, "invalid requests keep the reusable level");
        }
        assert!(l.prepare_display(&flat, 12_000.0, false));
        let custom = projection::Flat::of(&Projection::Custom("EPSG:32637".into()));
        assert!(!l.prepare_display(&custom, 12_000.0, false));
        assert!(l.display_cache().is_none());
    }

    /// Alternating failed zoom levels must not repeatedly walk all source vertices.
    #[test]
    fn several_rejected_display_levels_are_memoized() {
        let flat = projection::Flat::Mercator;
        let mut l = long_line(lod::THIN_ABOVE + 1000);
        let before = lod::DISPLAY_BUILDS.get();
        for _ in 0..3 {
            for tol in [0.001, 0.002, 0.004] {
                assert!(!l.prepare_display(&flat, tol, false));
            }
        }
        assert_eq!(lod::DISPLAY_BUILDS.get(), before + 3);
        assert_eq!(l.display_rejected.len(), 3);
        l.touch_geometry();
        assert!(!l.prepare_display(&flat, 0.001, false));
        assert_eq!(lod::DISPLAY_BUILDS.get(), before + 4);
        // One more than `LEVELS_KEPT`: the least recently tried goes, the rest stay.
        l.touch_geometry();
        let tols: Vec<f64> = (0..=lod::LEVELS_KEPT).map(|i| 0.001 * f64::powi(2.0, i as i32)).collect();
        let before = lod::DISPLAY_BUILDS.get();
        for &tol in &tols {
            assert!(!l.prepare_display(&flat, tol, false));
        }
        assert_eq!(l.display_rejected.len(), lod::LEVELS_KEPT);
        for &tol in &tols[1..] {
            assert!(!l.prepare_display(&flat, tol, false));
        }
        assert_eq!(lod::DISPLAY_BUILDS.get(), before + tols.len());
        assert!(!l.prepare_display(&flat, tols[0], false));
        assert_eq!(lod::DISPLAY_BUILDS.get(), before + tols.len() + 1);
    }

    /// A layer held in another system keeps its globe copy in longitude/latitude beside a flat
    /// projection: hit-testing or snapping in Web Mercator doesn't make the globe convert it again.
    #[test]
    fn a_held_layers_globe_copy_and_flat_projection_are_kept_apart() {
        let mut d = Dataset::new("held", GeometryType::Point, vec![]);
        d.push(Some(Geometry::Point(Coord::new(11.5, 48.7))), vec![]);
        d.hold_in(Crs::Epsg(32632)).unwrap();
        let mut l = Layer::new(1, d);
        let before = l.view_cache_bytes();
        let globe = l.lonlat_in().as_ptr();
        assert!(l.view_cache_bytes() > before, "the globe copy is counted in the layer's cache memory");
        // A copy drawn only on the globe hands its copy back, with no flat projection to share.
        let mut receiver = l.clone();
        receiver.clear_cache();
        receiver.adopt_cache(&l);
        assert_eq!(receiver.lonlat_cache().as_ptr(), globe, "the globe copy wasn't adopted");
        let Some(Geometry::Point(c)) = &l.lonlat_cache()[0] else { panic!("a point") };
        assert!((c.x - 11.5).abs() < 1e-9 && (c.y - 48.7).abs() < 1e-9, "{c:?}");
        l.projected();
        assert!(l.is_cached("mercator"));
        assert_eq!(l.lonlat_in().as_ptr(), globe, "the flat projection evicted the globe copy");
        assert!(l.is_cached("mercator"), "the globe copy evicted the flat projection");
        // An edit makes both again; clearing the caches drops both.
        l.touch_geometry();
        assert!(l.lonlat_cache().is_empty());
        assert!(!l.lonlat_in().is_empty());
        l.clear_cache();
        assert!(l.lonlat_cache().is_empty());
        // A layer in longitude/latitude has none: the globe draws its rows.
        let mut plain = long_line(10);
        assert!(plain.lonlat_in().is_empty());
    }

    /// A held layer is drawn straight into a map whose projection is a coordinate system: as it
    /// is on a map in its own system, by the direct operation between the two on a map in another
    /// (DHDN 3-degree Gauss-Krüger zone 3 on ETRS89 UTM 32N, whose datums differ: the way through
    /// WGS 84 is 0.44 m off it, see `reproject.rs`), and through longitude/latitude on Web Mercator
    /// and a world projection. A place outside the map's area isn't drawn on it, as before, and
    /// isn't counted as one that can't be given in longitude/latitude.
    #[test]
    fn a_held_layer_is_drawn_straight_into_a_map_in_a_coordinate_system() {
        let line = Geometry::Line(vec![vec![Coord::new(9.18, 48.78), Coord::new(9.2, 48.8)]]);
        let held = |crs: Crs| {
            let mut d = Dataset::new("held", GeometryType::Polyline, vec![]);
            d.push(Some(line.clone()), vec![]);
            d.hold_in(crs).unwrap();
            Layer::new(1, d)
        };
        let flat = |code: &str| projection::Flat::of(&Projection::Custom(code.into()));
        let coords = |g: &Geometry| {
            let mut v = Vec::new();
            g.for_each_coord(|c| v.push(c));
            v
        };
        // On a map in its own system, its coordinates exactly.
        let mut gk = held(Crs::Epsg(31467));
        let stored = gk.dataset.features[0].geometry.clone().unwrap();
        // PROJ 9.9.0 (northing first in EPSG:31467's own axis order):
        //   echo "48.78 9.18" | cs2cs -f %.6f EPSG:4326 EPSG:31467  ->  5404737.597295 3513304.512454
        //   echo "48.8 9.2"   | cs2cs -f %.6f EPSG:4326 EPSG:31467  ->  5406965.390660 3514768.524742
        //   echo "5404737.597295 3513304.512454" | cs2cs -f %.6f EPSG:31467 EPSG:25832  ->  513223.740371 5403015.206314
        //   echo "5406965.390660 3514768.524742" | cs2cs -f %.6f EPSG:31467 EPSG:25832  ->  514687.172659 5405242.103035
        // ("DHDN to ETRS89 (2)"; through EPSG:4326 the first is 513223.539572 5403015.518478,
        // 0.37 m away). Within a millimetre.
        let near = |got: &[Coord], want: &[(f64, f64)]| {
            assert_eq!(got.len(), want.len());
            for (g, w) in got.iter().zip(want) {
                assert!((g.x - w.0).abs() < 1e-3 && (g.y - w.1).abs() < 1e-3, "{g:?} vs PROJ {w:?}");
            }
        };
        near(&coords(&stored), &[(3513304.512454, 5404737.597295), (3514768.524742, 5406965.390660)]);
        let on_own = gk.projected_in(&flat("EPSG:31467"), "gk").get(0).map(std::borrow::Cow::into_owned).unwrap();
        assert_eq!(coords(&on_own), coords(&stored));
        assert_eq!(gk.unplaced(), Some(&Ok(0)), "drawn as it is: none left out");
        // On ETRS89 UTM 32N, the direct operation's result, not the way through WGS 84.
        let utm = flat("EPSG:25832");
        assert_eq!(utm.direct_system(), Some(Crs::Epsg(25832)));
        let direct = Crs::Epsg(31467).to(Crs::Epsg(25832)).unwrap();
        let to_lonlat = Crs::Epsg(31467).to(Crs::LonLat).unwrap();
        let drawn = gk.projected_in(&utm, "utm").get(0).map(std::borrow::Cow::into_owned).unwrap();
        for (d, s) in coords(&drawn).into_iter().zip(coords(&stored)) {
            let want = direct.point(s).unwrap();
            assert!((d.x - want.x).abs() < 1e-6 && (d.y - want.y).abs() < 1e-6, "{d:?} vs {want:?}");
            let via = utm.forward_checked(to_lonlat.point(s).unwrap()).unwrap();
            assert!((d.x - via.x).hypot(d.y - via.y) > 0.1, "drawn through WGS 84: {d:?} vs {via:?}");
        }
        near(&coords(&drawn), &[(513223.740371, 5403015.206314), (514687.172659, 5405242.103035)]);
        assert_eq!(gk.unplaced(), Some(&Ok(0)));
        // Web Mercator and a world projection draw it from longitude/latitude, as before.
        for (map, key) in [(projection::Flat::Mercator, "mercator"), (flat("ESRI:54030"), "robinson")] {
            assert_eq!(map.direct_system(), None, "{key}");
            let want = map.project(&to_lonlat.geometry(&stored));
            assert_eq!(gk.projected_in(&map, key).get(0).as_deref(), Some(&want), "{key}");
        }
        // A place longitude/latitude can't give is counted where drawing goes through it (Web
        // Mercator), and not on a map in the layer's own system, which draws it as it is.
        let mut d = Dataset::new("wild", GeometryType::Point, vec![]);
        d.push(Some(Geometry::Point(Coord::new(1e15, 5_400_000.0))), vec![]);
        d.held_in = Crs::Epsg(31467);
        let mut wild = Layer::new(3, d);
        wild.projected_in(&projection::Flat::Mercator, "mercator");
        assert_eq!(wild.unplaced(), Some(&Ok(1)));
        wild.projected_in(&flat("EPSG:31467"), "gk");
        assert_eq!(wild.unplaced(), Some(&Ok(0)), "drawn as it is");
        // The globe, drawn from its longitude/latitude copy, leaves it out, and says so whatever
        // the flat map drew since; a flat drawing of its own system adds nothing to it.
        wild.lonlat_in();
        assert_eq!(wild.unplaced(), Some(&Ok(1)), "the globe's");
        wild.projected_in(&flat("EPSG:31467"), "gk");
        assert_eq!(wild.unplaced(), Some(&Ok(1)), "still the globe's");
        // A drawing made since its map was detached (an export) says only what it left out: one
        // in the layer's own system, none, though the live map's globe left one out.
        wild.drawn = DrawnBy::default();
        assert!(wild.unplaced_drawn().is_none(), "not drawn");
        wild.projected_in(&flat("EPSG:31467"), "gk");
        assert_eq!(wild.unplaced_drawn(), Some(&Ok(0)));
        wild.lonlat_in();
        assert_eq!(wild.unplaced_drawn(), Some(&Ok(1)), "and the globe's when it draws it too");
        // A layer held in Web Mercator is drawn on the Web Mercator map as it is.
        let mut merc = held(Crs::WebMercator);
        let stored_merc = merc.dataset.features[0].geometry.clone().unwrap();
        let on_merc = merc.projected_in(&projection::Flat::Mercator, "mercator").get(0).map(std::borrow::Cow::into_owned).unwrap();
        assert_eq!(coords(&on_merc), coords(&stored_merc));
        // A place far outside UTM 32N isn't drawn there, and isn't one longitude/latitude lacks.
        let mut d = Dataset::new("far", GeometryType::Point, vec![]);
        d.push(Some(Geometry::Point(Coord::new(50.0, 48.8))), vec![]);
        d.hold_in(Crs::Epsg(31467)).unwrap();
        let mut far = Layer::new(2, d);
        let drawn = far.projected_in(&utm, "utm").get(0).map(std::borrow::Cow::into_owned).unwrap();
        assert!(coords(&drawn).iter().all(|c| !c.is_finite()), "{drawn:?}");
        assert_eq!(far.unplaced(), Some(&Ok(0)));
    }

    #[test]
    fn rejected_display_levels_are_not_rebuilt_on_unchanged_frames() {
        let flat = projection::Flat::Mercator;
        let mut l = long_line(lod::THIN_ABOVE + 1000);
        assert!(!l.prepare_display(&flat, 0.001, false));
        let built = lod::DISPLAY_BUILDS.get();
        let levels = lod::LEVEL_BUILDS.get();
        let drawn = l.thinned_in(&flat, "mercator", 0.001).to_vec();
        // The level the display attempt found saves too little isn't built again: the full
        // projection is drawn, as when it was.
        assert_eq!(lod::LEVEL_BUILDS.get(), levels, "the refused level is built once");
        assert_eq!(l.projected_cache(), drawn[..]);
        assert!(!l.prepare_display(&flat, 0.001, false));
        assert_eq!(lod::DISPLAY_BUILDS.get(), built, "thinned_in builds geometry only");
        l.thinned_in(&flat, "mercator", 0.001);
        assert!(!l.prepare_display(&flat, 0.001, false));
        assert_eq!(lod::DISPLAY_BUILDS.get(), built);
        l.touch_geometry();
        assert!(!l.prepare_display(&flat, 0.001, false));
        assert_eq!(lod::DISPLAY_BUILDS.get(), built + 1, "a changed geometry must retry");
        // A level no display attempt refused is built by thinned_in itself.
        let levels = lod::LEVEL_BUILDS.get();
        l.thinned_in(&flat, "mercator", 0.0005);
        assert_eq!(lod::LEVEL_BUILDS.get(), levels + 1);
    }

    #[test]
    fn a_detailed_layer_draws_from_a_thinned_copy() {
        let flat = projection::Flat::Mercator;
        let mut l = long_line(lod::THIN_ABOVE + 1000);
        let full = lod::vertices(&l.projected().get(0).unwrap());
        // Seen whole (about 40 km a pixel), one vertex every 8 km (the level under 12 km) is enough.
        let thinned = lod::vertices(&l.thinned_in(&flat, "mercator", 12_000.0).get(0).unwrap());
        assert!(thinned < full / 40, "{thinned} of {full} vertices drawn");
        assert_eq!(lod::vertices(&l.thinned_cache(12_000.0).get(0).unwrap()), thinned);
        // Zoomed in past its vertex spacing, every vertex draws.
        assert_eq!(lod::vertices(&l.thinned_in(&flat, "mercator", 0.001).get(0).unwrap()), full);
        // Its extents are cached row for row, and a clone shares the caches.
        assert_eq!(l.projected_extents().len(), 1);
        let copy = l.clone();
        assert_eq!(copy.projected_cache().copies().map(<[_]>::as_ptr), l.projected_cache().copies().map(<[_]>::as_ptr));
        assert_eq!(copy.thinned_cache(12_000.0).copies().map(<[_]>::as_ptr), l.thinned_cache(12_000.0).copies().map(<[_]>::as_ptr));
        // A change of geometry drops the thinned copies with the projection.
        l.touch_geometry();
        l.projected();
        assert_eq!(l.thinned_cache(12_000.0).copies().map(<[_]>::as_ptr), l.projected_cache().copies().map(<[_]>::as_ptr));
    }

    #[test]
    fn a_level_saving_little_draws_in_full() {
        // Zoomed in past the vertex spacing, thinning drops nothing: no copy is kept.
        let flat = projection::Flat::Mercator;
        let mut l = long_line(lod::THIN_ABOVE + 1000);
        l.projected();
        assert_eq!(l.thinned_in(&flat, "mercator", 1.0).copies().map(<[_]>::as_ptr), l.projected_cache().copies().map(<[_]>::as_ptr));
        // Nor for points, however many.
        let mut d = Dataset::new("pts", GeometryType::Point, vec![]);
        let pts = (0..lod::THIN_ABOVE + 10).map(|i| Coord::new(i as f64 * 1e-6, 0.0)).collect();
        d.push(Some(Geometry::MultiPoint(pts)), vec![]);
        let mut p = Layer::new(2, d);
        p.projected();
        assert_eq!(p.thinned_in(&flat, "mercator", 1e6).copies().map(<[_]>::as_ptr), p.projected_cache().copies().map(<[_]>::as_ptr));
    }

    #[test]
    fn a_small_layer_always_draws_in_full() {
        let flat = projection::Flat::Mercator;
        let mut l = long_line(1000);
        let full = l.projected().to_vec();
        assert_eq!(l.thinned_in(&flat, "mercator", 1e6), full[..]);
    }

    /// A click on a cluster's circle reaches all its points, which aren't drawn themselves, and a
    /// rectangle reaching it selects them all (#882 piece 8c).
    #[test]
    fn a_cluster_is_hit_as_its_points() {
        let mut m = Map::new("Map");
        m.camera.res = 10.0;
        let mut d = Dataset::new("towns", GeometryType::Point, vec![]);
        // Two points 300 m apart (30 px), within 40 points of each other, and one 800 m off.
        for x in [-150.0, 150.0, 800.0] {
            d.push(Some(Geometry::Point(rustgis_geom::merc_to_lonlat(Coord::new(x, 0.0)))), vec![]);
        }
        let id = m.add_dataset(d);
        let cluster = effects::Cluster { distance: 40.0, size: 10.0, ..effects::Cluster::default() };
        m.layer_mut(id).unwrap().aggregation =
            Some(effects::Aggregation { cluster: Some(cluster), ..effects::Aggregation::bins(true, 24.0) });
        // Its circle, 50 m across the middle: both points.
        let mut at = m.hits_at(Coord::new(20.0, 0.0), 5.0, 1e5, |_| true, false, 10);
        at.sort_unstable();
        assert_eq!(at, vec![(id, 0), (id, 1)]);
        // Where a point in it lies, outside the circle: nothing, as nothing is drawn there.
        assert_eq!(m.hit(Coord::new(150.0, 0.0), 5.0, 1e5, |_| true), None);
        // The point alone is hit as before.
        assert_eq!(m.hit(Coord::new(800.0, 0.0), 5.0, 1e5, |_| true), Some((id, 2)));
        // A rectangle over the circle's edge selects both; one over a hidden point's place alone, none.
        assert_eq!(m.hits_in(&Extent::new(40.0, -10.0, 100.0, 10.0), 1e5), vec![(id, vec![0, 1])]);
        assert_eq!(m.hits_in(&Extent::new(100.0, -10.0, 200.0, 10.0), 1e5), vec![]);
        // One by the circle's corner, inside its square but not the circle: none.
        assert_eq!(m.hits_in(&Extent::new(40.0, 40.0, 45.0, 45.0), 1e5), vec![]);
        // Its points' clicked members together, by any one of them.
        assert_eq!(m.hit_rows(Coord::new(20.0, 0.0), 5.0, 1e5, |_| true).map(|(_, _, r)| r), Some(vec![0, 1]));
        assert_eq!(m.hit_rows(Coord::new(800.0, 0.0), 5.0, 1e5, |_| true), Some((id, 2, vec![2])));
        // An empty rectangle (one the projection can't show) reaches no cluster.
        assert_eq!(m.hits_in(&Extent::EMPTY, 1e5), vec![]);
        // Under a reference scale twice the map's, the circle is drawn twice as large: hit as drawn.
        assert_eq!(m.hit(Coord::new(80.0, 0.0), 5.0, 1e5, |_| true), None);
        m.layer_mut(id).unwrap().reference_scale = Some(2e5);
        assert!(m.hit(Coord::new(80.0, 0.0), 5.0, 1e5, |_| true).is_some());
        m.layer_mut(id).unwrap().reference_scale = None;
        // Zoomed in until they part, each is its own again.
        m.camera.res = 1.0;
        assert_eq!(m.hit(Coord::new(150.0, 0.0), 5.0, 1e4, |_| true), Some((id, 1)));
    }

    /// View Clipping leaves out of the clusters what the renderer leaves out: a point drawn
    /// alone, its neighbour beyond the distance, is hit alone.
    #[test]
    fn a_clipped_point_joins_no_cluster() {
        let mut m = Map::new("Map");
        m.camera.res = 10.0;
        let mut d = Dataset::new("towns", GeometryType::Point, vec![]);
        for x in [900.0, 1100.0] {
            d.push(Some(Geometry::Point(rustgis_geom::merc_to_lonlat(Coord::new(x, 0.0)))), vec![]);
        }
        let id = m.add_dataset(d);
        let cluster = effects::Cluster { distance: 40.0, size: 10.0, ..effects::Cluster::default() };
        m.layer_mut(id).unwrap().aggregation =
            Some(effects::Aggregation { cluster: Some(cluster), ..effects::Aggregation::bins(true, 24.0) });
        assert_eq!(m.hit_rows(Coord::new(1000.0, 0.0), 5.0, 1e5, |_| true).map(|(_, _, r)| r), Some(vec![0, 1]));
        m.view.clip_distance = Some(1000.0);
        assert_eq!(m.hit_rows(Coord::new(900.0, 0.0), 5.0, 1e5, |_| true), Some((id, 0, vec![0])));
        assert_eq!(m.hit(Coord::new(1000.0, 0.0), 5.0, 1e5, |_| true), None);
    }

    #[test]
    fn layer_order_and_hit() {
        let mut m = Map::new("Map");
        let poly = Dataset::new("poly", GeometryType::Polygon, vec![]);
        m.add_dataset(poly);
        let id = m.add_dataset(points());
        assert_eq!(m.layers[0].id, id, "points go on top of polygons");
        let p = lonlat_to_merc(Coord::new(10.0, 10.0));
        assert_eq!(m.hit(p, 1000.0, 1e6, |_| true), Some((id, 1)));
        let e = Extent::from_points(lonlat_to_merc(Coord::new(-1.0, -1.0)), lonlat_to_merc(Coord::new(1.0, 1.0)));
        assert_eq!(m.hits_in(&e, 1e6), vec![(id, vec![0])]);
        m.layers[0].definition_query = Some("n = 2".into());
        assert_eq!(m.hits_in(&e, 1e6), vec![]);
    }

    #[test]
    fn hits_at_finds_every_overlapping_feature() {
        let mut m = Map::new("Map");
        let mut d = points();
        d.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::Int(3)]);
        let below = m.add_dataset(d);
        let above = m.add_dataset(points());
        let p = lonlat_to_merc(Coord::new(0.0, 0.0));
        // Top layer first; in a layer, the feature drawn last (on top) first.
        assert_eq!(m.hits_at(p, 1000.0, 1e6, |_| true, false, 100), vec![(above, 0), (below, 2), (below, 0)]);
        assert_eq!(m.hits_at(p, 1000.0, 1e6, |_| true, false, 2), vec![(above, 0), (below, 2)]);
        assert_eq!(m.hits_at(p, 1000.0, 1e6, |l| l.id == below, false, 100), vec![(below, 2), (below, 0)]);
        // Only the top layer with a hit.
        assert_eq!(m.hits_at(p, 1000.0, 1e6, |_| true, true, 100), vec![(above, 0)]);
        assert_eq!(m.hits_at(p, 1000.0, 1e6, |l| l.id == below, true, 100), vec![(below, 2), (below, 0)]);
        // A higher depth priority draws on top, whatever the order.
        if let Some(l) = m.layers.iter_mut().find(|l| l.id == below) {
            l.priority = 1;
        }
        assert_eq!(m.hits_at(p, 1000.0, 1e6, |_| true, true, 100), vec![(below, 2), (below, 0)]);
        assert_eq!(m.hits_at(p, 1000.0, 1e6, |_| true, false, 100), vec![(below, 2), (below, 0), (above, 0)]);
        if let Some(l) = m.layers.iter_mut().find(|l| l.id == below) {
            l.priority = 0;
        }
        // Features the definition query hides aren't hit.
        if let Some(l) = m.layers.iter_mut().find(|l| l.id == below) {
            l.definition_query = Some("n = 1".into());
        }
        assert_eq!(m.hits_at(p, 1000.0, 1e6, |l| l.id == below, false, 100), vec![(below, 0)]);
    }

    #[test]
    fn draw_order_puts_a_higher_priority_on_top_with_its_tile_layers() {
        let mut m = Map::new("Map");
        let below = m.add_dataset(points());
        let above = m.add_dataset(points());
        let url = "https://a.tile.example.com/{z}/{x}/{y}.png";
        let mut over = tiles::TileLayer::new("Over", tiles::TileKind::Raster, url);
        over.over = Some(below);
        m.tiles.push(over);
        m.tiles.push(tiles::TileLayer::new("Under", tiles::TileKind::Raster, url));
        let (b, a) = (m.layer_index(below).unwrap(), m.layer_index(above).unwrap());
        // Equal priorities: the stack's order.
        assert_eq!(m.draw_order(), vec![Drawn::Layer(a), Drawn::Tile(0), Drawn::Layer(b), Drawn::Tile(1)]);
        assert_eq!(m.draw_order(), m.stack());
        // A higher depth priority draws on top whatever the order, its tile layer over it, and
        // those under all the layers stay last.
        if let Some(l) = m.layers.iter_mut().find(|l| l.id == below) {
            l.priority = 1;
        }
        assert_eq!(m.draw_order(), vec![Drawn::Tile(0), Drawn::Layer(b), Drawn::Layer(a), Drawn::Tile(1)]);
        assert_eq!(m.tiles_in_draw_order(), [0, 1]);
        // A tile layer over the layer drawn on top comes first, whatever its index.
        m.tiles.swap(0, 1);
        assert_eq!(m.tiles_in_draw_order(), [1, 0]);
        m.tiles.swap(0, 1);
        if let Some(l) = m.layers.iter_mut().find(|l| l.id == above) {
            l.priority = -5;
        }
        assert_eq!(m.draw_order(), vec![Drawn::Tile(0), Drawn::Layer(b), Drawn::Layer(a), Drawn::Tile(1)]);
    }

    #[test]
    fn hits_at_skips_features_display_filters_hide() {
        let mut m = Map::new("Map");
        let mut d = points();
        d.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::Int(3)]);
        let id = m.add_dataset(d);
        let p = lonlat_to_merc(Coord::new(0.0, 0.0));
        let filter = |min_scale| effects::DisplayFilter { name: "big".into(), min_scale, max_scale: None, where_: "n = 3".into() };
        m.layers[0].display_filters = vec![filter(None)];
        assert_eq!(m.layers[0].drawn_rows(1e6), vec![false, false, true]);
        assert_eq!(m.hits_at(p, 1000.0, 1e6, |_| true, false, 100), vec![(id, 2)]);
        // A filter that doesn't apply at this scale hides nothing.
        m.layers[0].display_filters = vec![filter(Some(1e5))];
        assert_eq!(m.hits_at(p, 1000.0, 1e6, |_| true, false, 100), vec![(id, 2), (id, 0)]);
    }

    /// A repeatable pseudo-random sequence in 0..1.
    fn sequence(mut seed: u64) -> impl FnMut() -> f64 {
        move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) as f64 / (1u64 << 53) as f64
        }
    }

    /// Features of every kind over a few degrees, some without a shape: polygons with a hole and
    /// of several parts, lines of several parts, a line of one place and shapes without any.
    fn shapes_of_every_kind(next: &mut impl FnMut() -> f64, n: usize) -> Dataset {
        let mut d = Dataset::new("shapes", GeometryType::Polygon, vec![Field::new("n", FieldType::Integer)]);
        for i in 0..n {
            let at = Coord::new(next() * 4.0 - 52.0, next() * 4.0 - 22.0);
            let mut path = |by: f64, n: usize| -> Vec<Coord> {
                (0..n).map(|_| Coord::new(at.x + (next() - 0.5) * by, at.y + (next() - 0.5) * by)).collect()
            };
            let square = |r: f64| -> Vec<Coord> {
                [(-r, -r), (r, -r), (r, r), (-r, r), (-r, -r)].iter().map(|(x, y)| Coord::new(at.x + x, at.y + y)).collect()
            };
            let g = match i % 9 {
                0 => Some(Geometry::Point(at)),
                1 => Some(Geometry::MultiPoint(path(0.5, 4))),
                2 => Some(Geometry::Line(vec![path(0.6, 5), path(0.6, 3)])),
                3 => Some(Geometry::Line(vec![vec![at]])),
                4 => Some(Geometry::Polygon(vec![vec![square(0.3), square(0.2)]])),
                5 => Some(Geometry::Polygon(vec![vec![path(0.4, 6)], vec![path(0.4, 4), path(0.1, 4)]])),
                6 => Some(Geometry::Polygon(vec![vec![square(0.1)]])),
                7 => Some(if i % 2 == 0 { Geometry::MultiPoint(vec![]) } else { Geometry::Polygon(vec![vec![vec![]]]) }),
                _ => None,
            };
            d.push(g, vec![Value::Int(i as i64)]);
        }
        d
    }

    /// What a click and a box find is what a search of every drawn shape finds, whatever the
    /// kind, at the very limit of the tolerance and beside it too.
    fn assert_finds_what_every_shape_gives(m: &mut Map, next: &mut impl FnMut() -> f64) {
        assert_finds_what_every_shape_gives_at(m, next, 1);
    }

    /// [`assert_finds_what_every_shape_gives`] at every `nth` place of the shapes, for a large layer.
    fn assert_finds_what_every_shape_gives_at(m: &mut Map, next: &mut impl FnMut() -> f64, nth: usize) {
        let scale = 1e6;
        let id = m.layers[0].id;
        let (flat, key) = (m.flat(), m.projection.code());
        let shapes = m.layers[0].projected_in(&flat, &key).to_vec();
        let drawn = m.layers[0].drawn_rows(scale);
        let places: Vec<Coord> = {
            let mut v = Vec::new();
            shapes.iter().flatten().for_each(|g| g.for_each_coord(|c| v.push(c)));
            v
        };
        let (mut found, mut boxed) = (0, 0);
        let mut check = |p: Coord, tol: f64| {
            let every: Vec<(u32, usize)> = (0..shapes.len())
                .rev()
                .filter(|r| drawn[*r] && shapes[*r].as_ref().is_some_and(|g| g.hit(p, tol)))
                .map(|r| (id, r))
                .collect();
            found += every.len();
            assert_eq!(m.hits_at(p, tol, scale, |_| true, false, usize::MAX), every, "{p:?} within {tol}");
        };
        for tol in [0.0, 1e-9, 0.1, 777.7, 20_000.0] {
            for c in places.iter().copied().step_by(nth).filter(|c| c.is_finite()) {
                check(c, tol);
                // The limit on each side, and the numbers next to it.
                for x in [c.x + tol, c.x - tol] {
                    for x in [x.next_down(), x, x.next_up()] {
                        check(Coord::new(x, c.y), tol);
                    }
                }
                for y in [c.y + tol, c.y - tol] {
                    for y in [y.next_down(), y, y.next_up()] {
                        check(Coord::new(c.x, y), tol);
                    }
                }
            }
            for _ in 0..200 {
                check(lonlat_to_merc(Coord::new(next() * 5.0 - 52.5, next() * 5.0 - 22.5)), tol);
            }
        }
        for i in 0..400 {
            let (a, b) = (places[(next() * places.len() as f64) as usize], places[(next() * places.len() as f64) as usize]);
            let near = Coord::new(a.x + (next() - 0.5) * 2e4, a.y + (next() - 0.5) * 2e4);
            // Corners on the shapes' own places (so boxes that only touch), and small boxes beside one.
            let e = Extent::from_points(a, if i % 2 == 0 { b } else { near });
            let every: Vec<usize> =
                (0..shapes.len()).filter(|r| drawn[*r] && shapes[*r].as_ref().is_some_and(|g| g.intersects_extent(&e))).collect();
            boxed += every.len();
            let expected = if every.is_empty() { vec![] } else { vec![(id, every)] };
            assert_eq!(m.hits_in(&e, scale), expected, "{e:?}");
        }
        assert!(found > 1000 && boxed > 100, "the fixture hits too little: {found} and {boxed}");
    }

    #[test]
    fn clicks_and_boxes_find_what_a_search_of_every_shape_finds() {
        let mut next = sequence(0x9E37_79B9_7F4A_7C15);
        for code in ["mercator", "EPSG:31983", "mollweide +lon_0=-90"] {
            let mut m = Map::new("Map");
            let id = m.add_dataset(shapes_of_every_kind(&mut next, 54));
            m.projection = Projection::from_code(code).unwrap();
            assert_finds_what_every_shape_gives(&mut m, &mut next);
            // Rows the definition query leaves out.
            m.layers[0].definition_query = Some("n > 20".into());
            assert_finds_what_every_shape_gives(&mut m, &mut next);
            m.layers[0].definition_query = None;
            // Shapes moved, added and removed: their boxes are those of the new ones.
            let l = m.layer_mut(id).unwrap();
            let far = Coord::new(-40.0, -10.0);
            l.dataset.features.set_geometry(0, Some(Geometry::Point(far)), &mut rustgis_data::ZmDrops::default());
            l.dataset.features.set_geometry(4, None, &mut rustgis_data::ZmDrops::default());
            l.dataset.features.set_geometry(
                8,
                Some(Geometry::Line(vec![vec![far, Coord::new(-39.0, -10.0)]])),
                &mut rustgis_data::ZmDrops::default(),
            );
            l.touch_geometry();
            let at = m.flat().forward(far).unwrap();
            assert_eq!(m.hits_at(at, 1.0, 1e6, |_| true, false, 10), vec![(id, 8), (id, 0)], "{code}");
            assert_finds_what_every_shape_gives(&mut m, &mut next);
        }
    }

    /// Through the index of a large layer's boxes (#2330), a click and a box find what a search of
    /// every drawn shape finds, in three projections, and on Mercator with a definition query and
    /// after an edit makes the boxes anew.
    #[test]
    fn clicks_and_boxes_through_the_index_find_what_a_search_of_every_shape_finds() {
        let mut next = sequence(0x2330_2330_2330_2330);
        for code in ["mercator", "EPSG:31983", "mollweide +lon_0=-90"] {
            let mut m = Map::new("Map");
            let id = m.add_dataset(shapes_of_every_kind(&mut next, 2 * hit_index::MIN_ROWS + 7));
            m.projection = Projection::from_code(code).unwrap();
            assert_finds_what_every_shape_gives_at(&mut m, &mut next, 397);
            let built = m.layers[0].hit_index_bytes();
            assert!(built > 0, "{code}: no index was made");
            if code != "mercator" {
                continue;
            }
            m.layers[0].definition_query = Some("n > 20".into());
            assert_finds_what_every_shape_gives_at(&mut m, &mut next, 397);
            m.layers[0].definition_query = None;
            // An edit makes the boxes anew, and the index with them.
            let l = m.layer_mut(id).unwrap();
            let far = Coord::new(-40.0, -10.0);
            l.dataset.features.set_geometry(0, Some(Geometry::Point(far)), &mut rustgis_data::ZmDrops::default());
            l.dataset.features.set_geometry(4, None, &mut rustgis_data::ZmDrops::default());
            l.dataset.features.set_geometry(
                8,
                Some(Geometry::Line(vec![vec![far, Coord::new(-39.0, -10.0)]])),
                &mut rustgis_data::ZmDrops::default(),
            );
            l.touch_geometry();
            let at = m.flat().forward(far).unwrap();
            assert_eq!(m.hits_at(at, 1.0, 1e6, |_| true, false, 10), vec![(id, 8), (id, 0)], "{code}");
            assert_finds_what_every_shape_gives_at(&mut m, &mut next, 397);
        }
    }

    /// An index packed on a worker: until it is ready every row is looked at, after that the
    /// index; one packed for boxes made again since is not kept.
    #[test]
    fn an_index_packed_on_a_worker_finds_the_same_and_is_dropped_when_stale() {
        hit_index::INLINE_FOR_TESTS.with(|n| n.set(hit_index::MIN_ROWS));
        let mut next = sequence(0x5EED);
        let mut m = Map::new("Map");
        let id = m.add_dataset(shapes_of_every_kind(&mut next, 3 * hit_index::MIN_ROWS));
        let (flat, key) = (m.flat(), m.projection.code());
        let near = |p: Coord| move |e: &Extent| box_may_hit(e, p, 1000.0);
        let p = lonlat_to_merc(Coord::new(-50.0, -20.0));
        m.layers[0].projected_in(&flat, &key);
        let rows = m.layers[0].projected_cache().len();
        // The first look at new boxes looks at every row; the second starts the packing, and
        // looks at every row too.
        assert_eq!(m.layers[0].projected_rows_where(near(p)).len(), rows);
        assert_eq!(m.layers[0].projected_rows_where(near(p)).len(), rows);
        let wait = std::time::Instant::now();
        while m.layers[0].hit_index_building() {
            std::thread::sleep(std::time::Duration::from_millis(1)); // test-wait: the worker's end is the signal; it has none to block on
            assert!(wait.elapsed().as_secs() < 60, "the worker never finished");
        }
        assert!(m.layers[0].hit_index_bytes() > 0);
        assert!(m.layers[0].projected_rows_where(near(p)).len() < rows);
        assert_finds_what_every_shape_gives_at(&mut m, &mut next, 397);
        // Drawn again from the same shapes, the boxes are those kept for them, and so is the index.
        m.layer_mut(id).unwrap().touch_geometry();
        m.layers[0].projected_in(&flat, &key);
        assert!(m.layers[0].projected_rows_where(near(p)).len() < rows);
        // Boxes made again while one is packed: that one goes, and one is packed for the new ones.
        let edit = |m: &mut Map, k: f64| {
            let l = m.layer_mut(id).unwrap();
            l.dataset.features.set_geometry(0, Some(Geometry::Point(Coord::new(-50.0 + k, -20.0))), &mut rustgis_data::ZmDrops::default());
            l.touch_geometry();
            l.projected_in(&flat, &key);
        };
        edit(&mut m, 0.1);
        assert_eq!(m.layers[0].projected_rows_where(near(p)).len(), rows);
        assert_eq!(m.layers[0].projected_rows_where(near(p)).len(), rows);
        edit(&mut m, 0.2);
        // Whether or not that packing ended meanwhile, its index isn't used for the new boxes.
        assert_eq!(m.layers[0].projected_rows_where(near(p)).len(), rows, "an index of the old boxes was used");
        // A layer's index let go while it is packed stops that packing.
        edit(&mut m, 0.25);
        let _ = m.layers[0].projected_rows_where(near(p));
        let _ = m.layers[0].projected_rows_where(near(p));
        let slot = std::sync::Arc::clone(&m.layers[0].hit_index.0);
        m.layers[0].clear_cache();
        assert!(slot.lock().unwrap().building.is_none());
        m.layers[0].projected_in(&flat, &key);
        // Boxes made anew on each change, asked for once each (a drag), are never packed.
        edit(&mut m, 0.3);
        assert_eq!(m.layers[0].projected_rows_where(near(p)).len(), rows);
        assert!(!m.layers[0].hit_index_building() && m.layers[0].hit_index_bytes() == 0);
        hit_index::INLINE_FOR_TESTS.with(|n| n.set(hit_index::INLINE_ROWS));
    }

    /// Times a click, Identify and box selection on a large layer with and without the index, and
    /// the index's packing and size (#2330):
    /// `cargo test --release -p rustgis-map -- --ignored --nocapture hit_index_timings`.
    #[test]
    #[ignore = "a timing, not a check: run by hand in a release build"]
    fn hit_index_timings() {
        let time = |f: &mut dyn FnMut()| {
            let mut runs: Vec<f64> = (0..61)
                .map(|_| {
                    let t = std::time::Instant::now();
                    f();
                    t.elapsed().as_secs_f64() * 1e3
                })
                .collect();
            runs.sort_by(f64::total_cmp);
            runs[30]
        };
        for (n, vertices) in [(50_000usize, 20usize), (500_000, 20), (5_500, 2_000), (500_000, 1)] {
            let mut next = sequence(n as u64);
            let mut d = Dataset::new("big", GeometryType::Polygon, vec![]);
            for _ in 0..n {
                let at = Coord::new(next() * 40.0 - 20.0, next() * 40.0 - 20.0);
                let g = if vertices == 1 {
                    Geometry::Point(at)
                } else {
                    let r = 0.01 + next() * 0.05;
                    let mut ring: Vec<Coord> = (0..vertices)
                        .map(|k| {
                            let a = k as f64 * std::f64::consts::TAU / vertices as f64;
                            Coord::new(at.x + r * a.cos(), at.y + r * a.sin())
                        })
                        .collect();
                    ring.push(ring[0]);
                    Geometry::Polygon(vec![vec![ring]])
                };
                d.push(Some(g), vec![]);
            }
            let mut m = Map::new("Map");
            m.add_dataset(d);
            let (flat, key) = (m.flat(), m.projection.code());
            m.layers[0].projected_in(&flat, &key);
            let places: Vec<Coord> = (0..61).map(|_| lonlat_to_merc(Coord::new(next() * 40.0 - 20.0, next() * 40.0 - 20.0))).collect();
            let tol = 2000.0;
            let side = lonlat_to_merc(Coord::new(20.0, 20.0)).x * 2.0;
            let mut report = Vec::new();
            // Packed where asked for, to time it.
            hit_index::INLINE_FOR_TESTS.with(|i| i.set(usize::MAX));
            for off in [true, false] {
                hit_index::OFF_FOR_TESTS.with(|o| o.set(off));
                let packed = time(&mut || {
                    if !off {
                        m.layers[0].hit_index = Default::default();
                        let _ = m.layers[0].projected_rows_where(|_| false);
                        let _ = m.layers[0].projected_rows_where(|_| false);
                    }
                });
                let mut k = 0;
                let mut at = || {
                    k += 1;
                    places[k % places.len()]
                };
                let hit = time(&mut || {
                    std::hint::black_box(m.hit(at(), tol, 1e6, |_| true));
                });
                let identify = time(&mut || {
                    std::hint::black_box(m.hits_at(at(), tol, 1e6, |_| true, false, 100));
                });
                let small = time(&mut || {
                    let p = at();
                    std::hint::black_box(m.hits_in(&Extent::from_points(p, Coord::new(p.x + side * 0.02, p.y + side * 0.02)), 1e6));
                });
                let half = time(&mut || {
                    let p = at();
                    std::hint::black_box(m.hits_in(&Extent::from_points(p, Coord::new(p.x + side * 0.5, p.y + side * 0.5)), 1e6));
                });
                report.push((off, packed, hit, identify, small, half));
            }
            let l = &m.layers[0];
            eprintln!(
                "{n} x {vertices}: index {} bytes ({:.1} a row), {:.3} of the layer's view memory ({} bytes)",
                l.hit_index_bytes(),
                l.hit_index_bytes() as f64 / n as f64,
                l.hit_index_bytes() as f64 / l.view_cache_bytes() as f64,
                l.view_cache_bytes()
            );
            for (off, packed, hit, identify, small, half) in report {
                eprintln!(
                    "  {}: pack {packed:.3} ms, hit {hit:.3}, identify {identify:.3}, box 2% {small:.3}, box half {half:.3}",
                    if off { "every row" } else { "index" }
                );
            }
        }
        hit_index::OFF_FOR_TESTS.with(|o| o.set(false));
        hit_index::INLINE_FOR_TESTS.with(|i| i.set(hit_index::INLINE_ROWS));
    }

    /// A mask looked for through the index finds what it finds row by row.
    #[test]
    fn a_mask_through_the_index_leaves_out_what_every_shape_does() {
        let mut next = sequence(0xA5A5);
        let mut m = Map::new("Map");
        m.add_dataset(shapes_of_every_kind(&mut next, 2 * hit_index::MIN_ROWS));
        let (flat, key) = (m.flat(), m.projection.code());
        let shapes = m.layers[0].projected_in(&flat, &key).to_vec();
        for _ in 0..300 {
            let p = lonlat_to_merc(Coord::new(next() * 5.0 - 52.5, next() * 5.0 - 22.5));
            // Even-odd within a shape, the shapes together.
            let covered = shapes.iter().flatten().any(|g| {
                let mut inside = false;
                if let Geometry::Polygon(polys) = g {
                    for ring in polys.iter().flatten() {
                        for run in ring.split(|c| !c.is_finite()) {
                            inside ^= rustgis_data::geometry::ring_contains(run, p);
                        }
                    }
                }
                inside
            });
            assert_eq!(m.mask_leaves_out("shapes", p, 1e6), Some(!covered), "{p:?}");
        }
        assert!(m.layers[0].hit_index_bytes() > 0);
        // Its index goes with the projected copy, whichever way that is let go.
        m.layers[0].clear_cache();
        assert_eq!(m.layers[0].hit_index_bytes(), 0);
        m.layers[0].projected_in(&flat, &key);
        let _ = m.layers[0].projected_rows_where(|_| true);
        let _ = m.layers[0].projected_rows_where(|_| true);
        assert!(m.layers[0].hit_index_bytes() > 0);
        m.layers[0].release_projected_other_than("another map");
        assert_eq!(m.layers[0].hit_index_bytes(), 0);
    }

    #[test]
    fn a_row_without_a_kept_box_is_searched_in_full() {
        let mut m = Map::new("Map");
        let mut d = Dataset::new("lines", GeometryType::Polyline, vec![]);
        let (a, b) = (Coord::new(0.0, 0.0), Coord::new(10.0, 10.0));
        d.push(Some(Geometry::Line(vec![vec![a, Coord::new(0.0, 10.0)]])), vec![]);
        d.push(Some(Geometry::Line(vec![vec![b, Coord::new(0.0, 10.0)]])), vec![]);
        let id = m.add_dataset(d);
        let (a, b) = (lonlat_to_merc(a), lonlat_to_merc(b));
        m.layers[0].projected();
        // Never left like this by drawing or reading; a shape isn't lost to it.
        m.layers[0].projected_extents = Default::default();
        assert_eq!(m.hits_at(b, 1.0, 1e6, |_| true, false, 10), vec![(id, 1)]);
        assert_eq!(m.hits_in(&Extent::from_points(a, b), 1e6), vec![(id, vec![0, 1])]);
    }

    /// #6335: as the frame fills it, a mask is the union of the features its layer draws.
    #[test]
    fn mask_leaves_out_nothing_where_two_features_overlap() {
        use rustgis_data::{Field, FieldType, Value};
        let square = |x: f64| {
            let ring = [(x, 0.0), (x + 20.0, 0.0), (x + 20.0, 20.0), (x, 20.0), (x, 0.0)];
            Geometry::Polygon(vec![vec![ring.map(|(x, y)| Coord::new(x, y)).to_vec()]])
        };
        let mut d = Dataset::new("Mask", GeometryType::Polygon, vec![Field::new("n", FieldType::Integer)]);
        d.push(Some(square(0.0)), vec![Value::Int(1)]);
        d.push(Some(square(10.0)), vec![Value::Int(2)]);
        let mut m = Map::new("m");
        let id = m.add_dataset(d);
        let at = |lon| lonlat_to_merc(Coord::new(lon, 10.0));
        let out = |m: &mut Map| [5.0, 15.0, 25.0, 35.0].map(|lon| m.mask_leaves_out("Mask", at(lon), 1e6));
        assert_eq!(out(&mut m), [Some(false), Some(false), Some(false), Some(true)]);
        m.layer_mut(id).unwrap().definition_query = Some("n = 1".into());
        assert_eq!(out(&mut m), [Some(false), Some(false), Some(true), Some(true)]);
    }

    /// A mask layer with non-finite projected vertices splits at them and closes each finite run,
    /// matching the renderer; a streamed or windowed mask layer returns `None` rather than judging
    /// from partial resident rows (#2530).
    #[test]
    fn mask_leaves_out_closes_finite_runs_and_skips_streamed_masks() {
        let mut m = Map::new("Map");
        let mut d = Dataset::new("Mask", GeometryType::Polygon, vec![]);
        let ring = [(f64::NAN, f64::NAN), (10.0, 10.0), (0.0, 10.0), (0.0, 0.0), (10.0, 0.0), (f64::NAN, f64::NAN)];
        d.push(Some(Geometry::Polygon(vec![vec![ring.iter().map(|(x, y)| Coord::new(*x, *y)).collect()]])), vec![]);
        m.add_dataset(d);
        let inside = lonlat_to_merc(Coord::new(5.0, 5.0));
        let outside = lonlat_to_merc(Coord::new(15.0, 5.0));
        assert_eq!(m.mask_leaves_out("Mask", inside, 1e6), Some(false));
        assert_eq!(m.mask_leaves_out("Mask", outside, 1e6), Some(true));
        // A windowed (streamed) mask layer holds only partial resident rows: ask as before.
        m.layers[0].dataset.windowed = true;
        assert_eq!(m.mask_leaves_out("Mask", outside, 1e6), None);
        m.layers[0].dataset.windowed = false;
        // Any source-backed mask (even non-chunk or unopened) returns None too.
        m.layers[0].source = Some(source::SourceLayer::default());
        assert_eq!(m.mask_leaves_out("Mask", outside, 1e6), None);
    }

    /// A ring with a place the projection can't show has a gap, through which its inside runs on
    /// to the left of it ([`Geometry::hit`]): it is hit where its other places are, as drawn.
    #[test]
    fn a_shape_with_a_place_not_shown_is_hit_only_by_its_box() {
        let mut m = Map::new("Map");
        let mut d = Dataset::new("p", GeometryType::Polygon, vec![]);
        let ring = [(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0), (f64::NAN, f64::NAN), (0.0, 0.0)];
        d.push(Some(Geometry::Polygon(vec![vec![ring.iter().map(|(x, y)| Coord::new(*x, *y)).collect()]])), vec![]);
        // And one with no place at all.
        d.push(Some(Geometry::Point(Coord::new(f64::NAN, 5.0))), vec![]);
        let id = m.add_dataset(d);
        let at = |x: f64, y: f64| lonlat_to_merc(Coord::new(x, y));
        let outside = at(-50.0, 5.0);
        assert!(m.layers[0].projected().get(0).unwrap().hit(outside, 1000.0), "the gap lets the inside out");
        assert_eq!(m.hits_at(outside, 1000.0, 1e6, |_| true, false, 10), vec![]);
        assert_eq!(m.hits_at(at(5.0, 5.0), 1000.0, 1e6, |_| true, false, 10), vec![(id, 0)]);
        assert_eq!(m.hits_at(at(10.0, 5.0), 1000.0, 1e6, |_| true, false, 10), vec![(id, 0)]);
    }

    #[test]
    fn select_hits_skip_hidden_features_and_follow_draw_order() {
        let mut m = Map::new("Map");
        let mut d = points();
        d.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::Int(3)]);
        let below = m.add_dataset(d);
        let above = m.add_dataset(points());
        let p = lonlat_to_merc(Coord::new(0.0, 0.0));
        let e = Extent::from_points(lonlat_to_merc(Coord::new(-1.0, -1.0)), lonlat_to_merc(Coord::new(1.0, 1.0)));
        let all = |_: &Layer| true;
        assert_eq!(m.hit(p, 1000.0, 1e6, all), Some((above, 0)));
        // A higher depth priority draws on top, whatever the order (#243).
        m.layers.iter_mut().filter(|l| l.id == below).for_each(|l| l.priority = 1);
        assert_eq!(m.hit(p, 1000.0, 1e6, all), Some((below, 2)));
        m.layers.iter_mut().filter(|l| l.id == below).for_each(|l| l.priority = 0);
        // Features a display filter hides are neither clicked nor boxed (#243).
        let only = |w: &str| vec![effects::DisplayFilter { name: "f".into(), min_scale: None, max_scale: None, where_: w.into() }];
        m.layers.iter_mut().filter(|l| l.id == above).for_each(|l| l.display_filters = only("n = 2"));
        m.layers.iter_mut().filter(|l| l.id == below).for_each(|l| l.display_filters = only("n = 3"));
        assert_eq!(m.hit(p, 1000.0, 1e6, all), Some((below, 2)));
        assert_eq!(m.hits_in(&e, 1e6), vec![(below, vec![2])]);
        // A layer the click doesn't take doesn't hide the ones below it.
        m.layers.iter_mut().for_each(|l| l.display_filters.clear());
        assert_eq!(m.hit(p, 1000.0, 1e6, |l| l.id != above), Some((below, 2)));
    }

    #[test]
    fn shown_extent_follows_the_definition_query() {
        let mut m = Map::new("Map");
        m.add_dataset(points());
        let l = &mut m.layers[0];
        assert_eq!(l.shown_extent(), Extent::new(0.0, 0.0, 10.0, 10.0));
        l.definition_query = Some("n = 2".into());
        assert_eq!(l.shown_extent(), Extent::new(10.0, 10.0, 10.0, 10.0));
        l.definition_query = Some("n = 3".into());
        assert!(l.shown_extent().is_empty());
        // An invalid query hides nothing.
        l.definition_query = Some("n = = 2".into());
        assert_eq!(l.shown_extent(), Extent::new(0.0, 0.0, 10.0, 10.0));
        // The map's shown extent (Full Extent) follows it too; its full extent doesn't.
        m.layers[0].definition_query = Some("n = 2".into());
        assert_eq!(m.shown_extent(), Extent::new(10.0, 10.0, 10.0, 10.0));
        assert_eq!(m.full_extent(), Extent::new(0.0, 0.0, 10.0, 10.0));
    }

    /// A layer's extents are in longitude/latitude, converted from its dataset's own coordinates
    /// (`Dataset::coord_crs`). A dataset made in code is in longitude/latitude, whatever system it
    /// records, so this covers the identity: the boxes are its geometry's. Rows past the last are
    /// left out.
    #[test]
    fn a_layers_extents_are_identity_converted_to_lonlat() {
        let mut m = Map::new("Map");
        let mut ds = points();
        ds.crs = Some(Crs::Epsg(2056));
        m.add_dataset(ds);
        let l = &mut m.layers[0];
        assert_eq!(l.extent(), Extent::new(0.0, 0.0, 10.0, 10.0));
        assert_eq!(l.extent(), l.dataset.lonlat_extent());
        assert_eq!(l.rows_extent([1, 99]), Extent::new(10.0, 10.0, 10.0, 10.0));
        assert!(l.rows_extent([99]).is_empty());
        l.selection = vec![0];
        assert_eq!(l.selection_extent(), Extent::new(0.0, 0.0, 0.0, 0.0));
        assert_eq!(m.selection_extent(), Extent::new(0.0, 0.0, 0.0, 0.0));
    }

    #[test]
    fn the_shown_legend_is_what_the_layer_draws() {
        let mut m = Map::new("Map");
        m.add_dataset(points());
        let l = &mut m.layers[0];
        // Classes for n = 1, 2 and 9: 9 is no feature's value.
        let s = |c| Symbol::default_for(GeometryType::Point, c);
        l.renderer = Renderer::Unique {
            field: "n".into(),
            classes: vec![("1".into(), s(0)), ("2".into(), s(1)), ("9".into(), s(2))],
            other: s(3),
            ramp: Ramp::Ember,
            class_labels: Default::default(),
            other_label: None,
            class_strokes: Default::default(),
            other_strokes: Vec::new(),
            class_fills: Default::default(),
            other_fills: Vec::new(),
            expression: None,
            keep_order: false,
            off: Default::default(),
            other_off: false,
            heading: None,
        };
        let labels = |l: &Layer, scale| l.shown_legend(scale).map(|v| v.into_iter().map(|e| e.label).collect::<Vec<_>>());
        assert_eq!(labels(l, 1e6), Some(vec!["1".to_string(), "2".to_string()]), "no 9, no <all other values>");
        // The definition query and display filters narrow it.
        l.definition_query = Some("n = 2".into());
        assert_eq!(labels(l, 1e6), Some(vec!["2".to_string()]));
        l.definition_query = None;
        l.display_filters = vec![effects::DisplayFilter { name: "f".into(), min_scale: None, max_scale: None, where_: "n = 1".into() }];
        assert_eq!(labels(l, 1e6), Some(vec!["1".to_string()]));
        // Nothing drawn: no legend at all.
        l.display_filters.clear();
        l.definition_query = Some("n = 3".into());
        assert_eq!(labels(l, 1e6), None);
        l.definition_query = None;
        l.min_scale = Some(1e5);
        assert_eq!(labels(l, 1e6), None, "out of its scale range");
        assert!(labels(l, 5e4).is_some());
        // The full legend is still there for "all classes".
        assert_eq!(l.renderer.legend().len(), 4);
        // An empty layer, with no query or filter to evaluate, draws nothing either.
        l.min_scale = None;
        l.dataset.features.truncate_rows(0);
        assert_eq!(labels(l, 1e6), None);
    }

    /// A definition query runs over the rows once after each change to what it reads (U5, #4678):
    /// its text, a value, the rows (an edit, a reload, a streamed layer's rows read again), the
    /// scale for one reading `@map_scale`; not each time the Layers pane, a hit test or a drawing
    /// asks. What it keeps is what running it afresh keeps, and the layer's copies (the pane's of
    /// each frame, an Undo step, a drawing) share what any of them found.
    #[test]
    fn a_definition_query_runs_once_a_change() {
        let mut m = Map::new("Map");
        m.add_dataset(points());
        let l = &mut m.layers[0];
        let runs = || query_mask::RUNS.with(|r| r.get());
        let far = rustgis_data::query::Env::default().at_scale(Some(1e6));
        let near = rustgis_data::query::Env::default().at_scale(Some(1e3));
        let mut before: Option<std::sync::Arc<[bool]>> = None;
        // Asked twice after a change: one run, what a fresh run keeps, not what was kept before.
        let mut asks = |l: &Layer, env: &rustgis_data::query::Env, what: &str| {
            let at = runs();
            let kept = l.query_rows_with(&l.dataset, env);
            let again = l.query_rows_with(&l.dataset, env);
            assert_eq!(again, kept, "{what}: the same when asked again");
            if let (Some(a), Some(b)) = (&kept, &again) {
                assert!(std::sync::Arc::ptr_eq(a, b), "{what}: cached hit shares the Arc slice");
            }
            assert_eq!(runs() - at, 1, "{what}: one run over the rows");
            let query = rustgis_data::rows::Query::compile(l.definition_query.as_deref(), &l.dataset).unwrap();
            let afresh = (0..l.dataset.features.len()).map(|r| query.matches(&l.dataset, r, env)).collect::<Vec<_>>();
            assert_eq!(kept.as_deref(), Some(afresh.as_slice()), "{what}: as run afresh");
            assert_ne!(kept, before, "{what}: changed");
            before = kept;
        };
        l.definition_query = Some("n >= 2".into());
        asks(l, &far, "a query set");
        assert_eq!(l.dataset.features.set_value(0, 0, Value::Int(5)), Some(Value::Int(1)));
        asks(l, &far, "a value set");
        l.dataset.push(Some(Geometry::Point(Coord::new(5.0, 5.0))), vec![Value::Int(1)]);
        asks(l, &far, "a row added");
        l.dataset.features = points().features;
        asks(l, &far, "the rows read again");
        l.definition_query = Some("n = 1".into());
        asks(l, &far, "another query");
        // A query that reads no scale isn't run again at another.
        let at = runs();
        assert_eq!(l.query_rows_with(&l.dataset, &near).as_deref(), Some(&[true, false][..]));
        assert_eq!(runs(), at, "the scale it doesn't read");
        // A copy, as Undo keeps one, takes what was found.
        let copy = l.clone();
        assert_eq!(copy.query_rows_with(&copy.dataset, &far).as_deref(), Some(&[true, false][..]));
        assert_eq!(runs(), at, "a copy of the layer");
        // What a copy finds serves the layer too: the Layers pane asks of a copy made each frame.
        l.dataset.features = points().features;
        let copy = l.clone();
        assert_eq!(copy.query_rows_with(&copy.dataset, &far).as_deref(), Some(&[true, false][..]));
        assert_eq!(l.query_rows_with(&l.dataset, &far).as_deref(), Some(&[true, false][..]));
        assert_eq!(runs(), at + 1, "one run, by the copy");
        l.definition_query = Some("@map_scale < 10000".into());
        asks(l, &far, "a query reading the scale");
        asks(l, &near, "the scale it reads");
        // Alternating two environments (such as default and scaled) does not evict either slot.
        let default_env = rustgis_data::query::Env::default();
        let at = runs();
        let default_kept = l.query_rows_with(&l.dataset, &default_env);
        let near_kept = l.query_rows_with(&l.dataset, &near);
        assert_eq!(runs() - at, 1, "default env populates second slot while near stays cached");
        assert_eq!(l.query_rows_with(&l.dataset, &default_env), default_kept);
        assert_eq!(l.query_rows_with(&l.dataset, &near), near_kept);
        assert_eq!(runs() - at, 1, "alternating default and scaled envs does not thrash");

        // Changing fields, crs, held_in or windowed each invalidates the mask once.
        l.definition_query = Some("n = 1".into());
        let at = runs();
        assert_eq!(l.query_rows_with(&l.dataset, &far).as_deref(), Some(&[true, false][..]));
        assert_eq!(runs() - at, 1, "prime before schema/crs/windowed checks");
        l.dataset.fields[0].name = "renamed".into();
        let at = runs();
        assert_eq!(l.query_rows_with(&l.dataset, &far), None, "field rename makes query invalid");
        assert_eq!(runs() - at, 1, "field rename invalidates cache");
        assert!(!l.query_mask.is_populated(), "invalid query clears retained mask");
        l.dataset.fields[0].name = "n".into();
        let at = runs();
        assert_eq!(l.query_rows_with(&l.dataset, &far).as_deref(), Some(&[true, false][..]));
        assert_eq!(runs() - at, 1, "field restored runs once");

        l.dataset.crs = Some(rustgis_data::raster::Crs::WebMercator);
        let at = runs();
        let _ = l.query_rows_with(&l.dataset, &far);
        let _ = l.query_rows_with(&l.dataset, &far);
        assert_eq!(runs() - at, 1, "crs change invalidates cache once");

        l.dataset.windowed = true;
        let at = runs();
        let _ = l.query_rows_with(&l.dataset, &far);
        let _ = l.query_rows_with(&l.dataset, &far);
        assert_eq!(runs() - at, 1, "windowed change invalidates cache once");

        // held_in affects geometry measurements ($length): LonLat (~111 km) vs Engineering (1 m).
        let mut lines = Dataset::new("lines", GeometryType::Polyline, vec![]);
        lines.push(Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(1.0, 0.0)]])), vec![]);
        let mut line_layer = Layer::new(99, lines);
        line_layer.definition_query = Some("$length > 1000".into());
        let at = runs();
        assert_eq!(line_layer.query_rows_with(&line_layer.dataset, &far).as_deref(), Some(&[true][..]));
        assert_eq!(line_layer.query_rows_with(&line_layer.dataset, &far).as_deref(), Some(&[true][..]));
        assert_eq!(runs() - at, 1, "geometry query in LonLat runs once");
        line_layer.dataset.held_in = rustgis_data::raster::Crs::Engineering;
        let at = runs();
        assert_eq!(line_layer.query_rows_with(&line_layer.dataset, &far).as_deref(), Some(&[false][..]));
        assert_eq!(line_layer.query_rows_with(&line_layer.dataset, &far).as_deref(), Some(&[false][..]));
        assert_eq!(runs() - at, 1, "held_in change invalidates cache and changes mask");

        // Removing the definition query clears the retained mask.
        assert!(line_layer.query_mask.is_populated());
        line_layer.definition_query = None;
        assert_eq!(line_layer.query_rows_with(&line_layer.dataset, &far), None);
        assert!(!line_layer.query_mask.is_populated(), "clearing definition query drops mask");
    }

    #[test]
    fn a_kept_definition_query_still_says_its_measures_were_approximated() {
        // Texas South Central on NAD27, whose best datum transformation needs grids RustGIS
        // doesn't have here (unit tests start with no grid folders): `$length` is measured through
        // an approximated one.
        let mut d = Dataset::new("roads", GeometryType::Polyline, vec![]);
        d.push(Some(Geometry::Line(vec![vec![Coord::new(2_000_000.0, 700_000.0), Coord::new(2_001_000.0, 700_000.0)]])), vec![]);
        d.held_in = Crs::Epsg(32040);
        let mut l = Layer::new(1, d);
        l.definition_query = Some("$length > 0".into());
        let env = rustgis_data::query::Env::default();
        let approximated = || rustgis_data::raster::crs::take_approximated().iter().any(|(_, label)| label == "EPSG:32040");
        let _ = rustgis_data::raster::crs::take_converted();
        let runs = query_mask::RUNS.with(|r| r.get());
        assert_eq!(l.query_rows_with(&l.dataset, &env).as_deref(), Some(&[true][..]));
        assert!(approximated(), "the run says so");
        // Kept: what it keeps still went through the approximated conversion.
        assert_eq!(l.query_rows_with(&l.dataset, &env).as_deref(), Some(&[true][..]));
        assert_eq!(query_mask::RUNS.with(|r| r.get()), runs + 1, "kept, not run again");
        assert!(approximated(), "a kept mask says so too");

        // When EPSG:32040 was already converted earlier in the same command before the cache miss,
        // the kept mask must still record the conversion so a later command hitting the cache
        // reports it too.
        let _ = l.dataset.lonlat_conversion().unwrap().point(Coord::new(2_000_000.0, 700_000.0));
        l.definition_query = Some("$length >= 0".into());
        assert_eq!(l.query_rows_with(&l.dataset, &env).as_deref(), Some(&[true][..]));
        let _ = rustgis_data::raster::crs::take_converted();
        assert_eq!(l.query_rows_with(&l.dataset, &env).as_deref(), Some(&[true][..]));
        assert!(approximated(), "kept mask still reports when miss followed an earlier conversion");

        // A short-circuited measure branch converts nothing on the miss and must stay silent on a hit.
        l.definition_query = Some("1 = 1 OR $length > 0".into());
        let _ = rustgis_data::raster::crs::take_converted();
        assert_eq!(l.query_rows_with(&l.dataset, &env).as_deref(), Some(&[true][..]));
        assert!(!approximated(), "short-circuited miss converts nothing");
        assert_eq!(l.query_rows_with(&l.dataset, &env).as_deref(), Some(&[true][..]));
        assert!(!approximated(), "short-circuited hit stays silent");

        // A query that measures nothing converts nothing.
        l.definition_query = Some("1 = 1".into());
        let _ = l.query_rows_with(&l.dataset, &env);
        let _ = l.query_rows_with(&l.dataset, &env);
        assert!(!approximated());

        // A layer whose rows have no geometry converts nothing on miss or hit.
        let mut empty_geom = Dataset::new("null_roads", GeometryType::Polyline, vec![]);
        empty_geom.push(None, vec![]);
        empty_geom.held_in = Crs::Epsg(32040);
        let mut null_layer = Layer::new(2, empty_geom);
        null_layer.definition_query = Some("$length > 0".into());
        let _ = rustgis_data::raster::crs::take_converted();
        assert_eq!(null_layer.query_rows_with(&null_layer.dataset, &env).as_deref(), Some(&[false][..]));
        assert!(!approximated(), "null-geometry miss converts nothing");
        assert_eq!(null_layer.query_rows_with(&null_layer.dataset, &env).as_deref(), Some(&[false][..]));
        assert!(!approximated(), "null-geometry hit stays silent");
    }

    /// The Layers pane asks for each legend on every frame (U5, #4678): the rows are walked for a
    /// Unique Values legend's classes once after each change to what they are found from (a value,
    /// the rows, the classes, the fields, the definition query, the scale an expression reads), not
    /// on each frame, and the legend shown is the one worked out without keeping anything.
    #[test]
    fn a_legend_walks_the_rows_once_a_change() {
        let mut m = Map::new("Map");
        m.add_dataset(points());
        let l = &mut m.layers[0];
        let s = |c| Symbol::default_for(GeometryType::Point, c);
        l.renderer = Renderer::Unique {
            field: "n".into(),
            classes: vec![("1".into(), s(0)), ("2".into(), s(1)), ("9".into(), s(2))],
            other: s(3),
            ramp: Ramp::Ember,
            class_labels: Default::default(),
            other_label: None,
            class_strokes: Default::default(),
            other_strokes: Vec::new(),
            class_fills: Default::default(),
            other_fills: Vec::new(),
            expression: None,
            keep_order: false,
            off: Default::default(),
            other_off: false,
            heading: None,
        };
        let walks = || legend_classes::WALKS.with(|w| w.get());
        let mut before: Vec<String> = Vec::new();
        // Two frames after a change: one walk between them, the legend as worked out afresh, and
        // not the one before the change.
        let mut frames = |l: &Layer, scale: f64, what: &str| {
            let at = walks();
            let shown = |l: &Layer| l.shown_legend(scale).unwrap_or_default().into_iter().map(|e| e.label).collect::<Vec<_>>();
            let first = shown(l);
            assert_eq!(shown(l), first, "{what}: the same on the next frame");
            assert_eq!(walks() - at, 1, "{what}: one walk over the rows");
            let env = rustgis_data::query::Env::default().at_scale(Some(scale));
            let fresh = l.renderer.used_classes(&l.dataset, &l.drawn_rows(scale), env.clone());
            let afresh =
                l.with_size_legend(l.renderer.legend_of_used(&l.dataset, || fresh)).into_iter().map(|e| e.label).collect::<Vec<_>>();
            assert_eq!(first, afresh, "{what}: as worked out afresh");
            assert_ne!(first, before, "{what}: changed");
            before = first;
        };
        frames(l, 1e6, "first");
        assert_eq!(l.dataset.features.set_value(1, 0, Value::Int(9)), Some(Value::Int(2)));
        frames(l, 1e6, "a value set");
        l.dataset.push(Some(Geometry::Point(Coord::new(5.0, 5.0))), vec![Value::Int(5)]);
        frames(l, 1e6, "a row added");
        if let Renderer::Unique { classes, .. } = &mut l.renderer {
            classes.push(("5".into(), s(4)));
        }
        frames(l, 1e6, "a class added");
        l.dataset.fields[0].name = "renamed".into();
        frames(l, 1e6, "the field renamed");
        l.dataset.fields[0].name = "n".into();
        frames(l, 1e6, "the field named back");
        l.definition_query = Some("n = 1".into());
        frames(l, 1e6, "a definition query");
        l.definition_query = None;
        if let Renderer::Unique { expression, .. } = &mut l.renderer {
            *expression = Some("CASE WHEN @map_scale < 10000 THEN '1' ELSE '2' END".into());
        }
        frames(l, 1e6, "classed by an expression");
        frames(l, 1e3, "the scale it reads");

        // Cloned copies share the cache; Layers pane and layout callers with different masks
        // coexist without evicting each other; query_legend reuses the cache; leaving Unique clears it.
        if let Renderer::Unique { expression, .. } = &mut l.renderer {
            *expression = None;
        }
        let at = walks();
        let pane = l.shown_legend(1e6).unwrap_or_default();
        let copy = l.clone();
        assert_eq!(copy.shown_legend(1e6).unwrap_or_default(), pane, "clone shares cache");
        assert_eq!(copy.query_legend(), pane, "query_legend without query reuses full-row entry");
        assert_eq!(walks() - at, 1, "one walk shared by shown_legend, clone, and query_legend");

        let subset = vec![true, false, false, false];
        let env = rustgis_data::query::Env::default();
        let layout_a = l.legend_of_rows(1e6, &env, &subset).unwrap_or_default();
        assert_eq!(walks() - at, 2, "layout subset walks once");
        assert_eq!(l.shown_legend(1e6).unwrap_or_default(), pane, "pane entry survives layout entry");
        assert_eq!(l.legend_of_rows(1e6, &env, &subset).unwrap_or_default(), layout_a, "layout entry survives pane entry");
        assert_eq!(walks() - at, 2, "alternating pane and layout callers do not thrash");

        l.renderer = Renderer::Single(s(0));
        let _ = l.shown_legend(1e6);
        assert_eq!(l.legend_classes.entry_count(), 0, "leaving Unique clears retained masks");
    }

    /// A Web Mercator map fits an extent reaching past its 85°, clamped, but not one wholly past
    /// them (the view unmoved).
    #[test]
    fn web_mercator_doesnt_fit_an_extent_wholly_past_its_latitudes() {
        let mut m = Map::new("m");
        let view = m.camera;
        assert!(!m.fit_lonlat(&Extent::new(-10.0, 86.0, 10.0, 89.0), 800.0, 600.0));
        assert!(!m.fit_lonlat(&Extent::new(-10.0, -89.0, 10.0, -86.0), 800.0, 600.0));
        assert_eq!(m.camera.center, view.center);
        assert_eq!(m.camera.res, view.res);
        assert!(m.fit_lonlat(&Extent::new(-10.0, 80.0, 10.0, 89.0), 800.0, 600.0));
        assert_ne!(m.camera.center, view.center);
    }

    /// A layer's ambiguous areas are counted once for its rows as they are, kept until they
    /// change, and none away from a pole (#4381): Apply Style and Paste Symbology don't read
    /// every feature each time.
    #[test]
    fn ambiguous_areas_are_counted_once_for_the_rows_as_they_are() {
        let ring = |c: &[(f64, f64)]| Geometry::Polygon(vec![vec![c.iter().map(|&(x, y)| Coord::new(x, y)).collect()]]);
        let polar = ring(&[(-180.0, 90.0), (180.0, 90.0), (-90.0, -90.0), (90.0, -80.0), (-180.0, 90.0)]);
        let mut ds = Dataset::new("World", GeometryType::Polygon, vec![]);
        ds.push(Some(polar.clone()), vec![]);
        let mut l = Layer::new(0, ds);
        let one = source::AmbiguousAreas { rings: 1, features: 1 };
        assert_eq!(l.ambiguous_areas(), one);
        // Asked again, the kept count answers: the rows aren't read.
        let marked = source::AmbiguousAreas { rings: 7, features: 7 };
        l.areas_cache.0.lock().unwrap().as_mut().unwrap().areas = marked;
        assert_eq!(l.ambiguous_areas(), marked);
        // Rows that change are counted again.
        l.dataset.push(Some(polar), vec![]);
        l.touch_geometry();
        assert_eq!(l.ambiguous_areas(), source::AmbiguousAreas { rings: 2, features: 2 });
        // A layer that doesn't reach both poles has none, and keeps that.
        let mut ds = Dataset::new("Land", GeometryType::Polygon, vec![]);
        ds.push(Some(ring(&[(0.0, -89.0), (10.0, -89.0), (10.0, 90.0), (0.0, -89.0)])), vec![]);
        let l = Layer::new(0, ds);
        assert_eq!(l.ambiguous_areas(), source::AmbiguousAreas::default());
        assert!(l.areas_cache.0.lock().unwrap().is_some());
        // A layer of mixed shapes declared points still counts its polygons.
        let mut ds = Dataset::new("Mixed", GeometryType::Point, vec![]);
        ds.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![]);
        ds.push(Some(ring(&[(-180.0, 90.0), (180.0, 90.0), (-90.0, -90.0), (90.0, -80.0), (-180.0, 90.0)])), vec![]);
        assert_eq!(Layer::new(0, ds).ambiguous_areas(), one);
    }

    /// A loop around a pole with no side to read (#1354), a ring along 0.3° N all the way round,
    /// is counted though its box reaches neither pole; an ordinary layer as wide, and a loop with a
    /// side to read, have none.
    #[test]
    fn a_refused_loop_is_counted_though_its_box_reaches_no_pole() {
        let parallel = |lat: f64| {
            let ring: Vec<Coord> = (0..12).map(|i| Coord::new(-30.0 * f64::from(i), lat)).chain([Coord::new(0.0, lat)]).collect();
            Geometry::Polygon(vec![vec![ring]])
        };
        let layer = |g: Geometry| {
            let mut ds = Dataset::new("Band", GeometryType::Polygon, vec![]);
            ds.push(Some(g), vec![]);
            Layer::new(0, ds)
        };
        // Counted by the background measure, and kept: asked on the spot, nothing is read or kept.
        let counted = |l: &Layer| {
            assert_eq!(l.ambiguous_areas(), source::AmbiguousAreas::default());
            let measure = l.ambiguous_areas_measure().unwrap();
            assert!(l.keep_ambiguous_areas(&measure, measure.run().unwrap()));
            assert!(l.ambiguous_areas_measure().is_none());
            l.ambiguous_areas()
        };
        assert_eq!(counted(&layer(parallel(0.3))), source::AmbiguousAreas { rings: 1, features: 1 });
        assert_eq!(counted(&layer(parallel(80.0))), source::AmbiguousAreas::default());
        let wide = Geometry::Polygon(vec![vec![
            [(-170.0, 0.0), (170.0, 0.0), (170.0, 10.0), (-170.0, 10.0), (-170.0, 0.0)].iter().map(|&(x, y)| Coord::new(x, y)).collect(),
        ]]);
        assert_eq!(counted(&layer(wide)), source::AmbiguousAreas::default());
        // Only a box wider than 180° of longitude, or reaching both poles, is read for one.
        assert!(rustgis_geom::extent_may_hold_ambiguous_area(&Extent::new(-330.0, 0.3, 0.0, 0.3)));
        assert!(!rustgis_geom::extent_may_hold_ambiguous_area(&Extent::new(0.0, -80.0, 180.0, 80.0)));
    }

    /// A remote source with complete-extent bounds stays on the existing whole-area path rather
    /// than entering piecewise Clip preparation.
    #[test]
    fn extent_pieces_declines_remote_sources() {
        use rustgis_data::source::{Batch, FeatureSource, Request, SourceInfo, remote};
        struct RemoteExtent(SourceInfo, std::sync::Arc<remote::Remote>);
        impl FeatureSource for RemoteExtent {
            fn info(&self) -> &SourceInfo {
                &self.0
            }
            fn read(&self, _: &Request) -> rustgis_data::Result<Batch> {
                Ok(Batch::default())
            }
            fn complete_extent_bounds(&self) -> Option<Extent> {
                Some(self.0.extent)
            }
            fn remote(&self) -> Option<std::sync::Arc<remote::Remote>> {
                Some(self.1.clone())
            }
        }
        let url = "https://example.invalid/extent-pieces-remote-test.parquet";
        let info = SourceInfo {
            name: "remote".into(),
            format: "GeoParquet",
            geometry_type: GeometryType::Point,
            fields: vec![],
            extent: Extent::new(0.0, 0.0, 10.0, 10.0),
            count: Some(10),
            crs: "EPSG:4326".into(),
            indexed: true,
            notes: Default::default(),
            zm_dropped: false,
            crs_block: None,
        };
        let src: Box<dyn FeatureSource> = Box::new(RemoteExtent(info, remote::file(url)));
        let layer = Layer::new_streamed(1, source::SourceLayer::from_path(url, None, src));
        let pieces = layer.extent_pieces(|_, bounds| Ok(Some(Request { extent: Some(bounds), ..Request::all() }))).unwrap();
        remote::forget_file(url);
        assert!(pieces.is_none(), "remote sources must not enter piecewise preparation");
    }

    #[test]
    fn empty_group_outline_and_anchor_maintenance() {
        let mut m = Map::new("Map");
        let l3 = m.add_dataset(Dataset::new("L3", GeometryType::Point, vec![]));
        let l2 = m.add_dataset(Dataset::new("L2", GeometryType::Point, vec![]));
        let l1 = m.add_dataset(Dataset::new("L1", GeometryType::Point, vec![]));
        // Layers are [l1, l2, l3] top to bottom.
        let mut g1 = LayerGroup::new("G1");
        g1.children = vec![l1];
        let g1_id = m.add_group(g1);
        let mut g2 = LayerGroup::new("G2");
        g2.children = vec![l2];
        g2.parent = Some(g1_id);
        let g2_id = m.add_group(g2);
        assert_eq!(m.outline(Some(g1_id)), vec![Outline::Layer(l1), Outline::Group(g2_id)]);

        // Outdenting l2 out of g2 into g1 leaves g2 anchored before l2.
        m.place_layer(l2, Some(g1_id), None).unwrap();
        assert_eq!(m.group(g2_id).unwrap().before, Some(l2));
        assert_eq!(m.outline(Some(g1_id)), vec![Outline::Layer(l1), Outline::Group(g2_id), Outline::Layer(l2)]);

        // Deleting l2 drops g2's anchor (no sibling follows l2 in g1).
        m.remove_layers(&[l2]);
        assert_eq!(m.group(g2_id).unwrap().before, None);
        assert_eq!(m.outline(Some(g1_id)), vec![Outline::Layer(l1), Outline::Group(g2_id)]);

        // Placing empty g2 before l1 via place_group sets g2.before = Some(l1); before None clears it.
        m.place_group(g2_id, Some(g1_id), Some(l1)).unwrap();
        assert_eq!(m.group(g2_id).unwrap().before, Some(l1));
        assert_eq!(m.outline(Some(g1_id)), vec![Outline::Group(g2_id), Outline::Layer(l1)]);
        m.place_group(g2_id, Some(g1_id), None).unwrap();
        assert_eq!(m.group(g2_id).unwrap().before, None);
        assert_eq!(m.outline(Some(g1_id)), vec![Outline::Layer(l1), Outline::Group(g2_id)]);

        // Adding a layer into an anchored empty group clears its anchor.
        m.place_group(g2_id, Some(g1_id), Some(l1)).unwrap();
        assert_eq!(m.group(g2_id).unwrap().before, Some(l1));
        m.place_layer(l3, Some(g2_id), None).unwrap();
        assert_eq!(m.group(g2_id).unwrap().before, None);
        assert_eq!(m.outline(Some(g1_id)), vec![Outline::Group(g2_id), Outline::Layer(l1)]);
    }

    #[test]
    fn tidy_groups_clears_invalid_and_non_empty_anchors() {
        let mut m = Map::new("Map");
        let l2 = m.add_dataset(Dataset::new("L2", GeometryType::Point, vec![]));
        let l1 = m.add_dataset(Dataset::new("L1", GeometryType::Point, vec![]));
        // Non-empty group with a bogus `before` (cleared silently; layers define its position).
        let mut g_full = LayerGroup::new("Full");
        g_full.children = vec![l1];
        let g_full_id = m.add_group(g_full);
        // Empty group with valid anchor `l2`.
        let g_valid_id = m.add_group(LayerGroup::new("Valid"));
        // Empty group with missing anchor id.
        let g_missing_id = m.add_group(LayerGroup::new("Missing"));
        // A tail leading into a 2-cycle (`Tail -> CycA -> CycB -> CycA`): breaking the cycle cuts
        // only the closing edge (`CycB`), leaving `Tail -> CycA -> CycB` valid.
        let g_tail = m.add_group(LayerGroup::new("Tail"));
        let g_cyc_a = m.add_group(LayerGroup::new("CycA"));
        let g_cyc_b = m.add_group(LayerGroup::new("CycB"));
        for g in &mut m.groups {
            if g.id == g_full_id || g.id == g_valid_id {
                g.before = Some(l2);
            } else if g.id == g_missing_id {
                g.before = Some(999_999);
            } else if g.id == g_tail {
                g.before = Some(g_cyc_a);
            } else if g.id == g_cyc_a {
                g.before = Some(g_cyc_b);
            } else if g.id == g_cyc_b {
                g.before = Some(g_cyc_a);
            }
        }
        // Before tidying, `outline` still terminates cleanly and falls back to the end for bad anchors.
        let before_tidy = m.outline(None);
        assert_eq!(before_tidy.len(), 7);
        let tidy = m.tidy_groups();
        assert_eq!(tidy.parents, 0);
        assert_eq!(tidy.anchors, 2, "missing anchor + one broken cycle edge");
        assert_eq!(m.group(g_full_id).unwrap().before, None);
        assert_eq!(m.group(g_valid_id).unwrap().before, Some(l2));
        assert_eq!(m.group(g_missing_id).unwrap().before, None);
        assert_eq!(m.group(g_tail).unwrap().before, Some(g_cyc_a));
        assert_eq!(m.group(g_cyc_a).unwrap().before, Some(g_cyc_b));
        assert_eq!(m.group(g_cyc_b).unwrap().before, None);
    }

    #[test]
    fn set_group_and_set_group_parent_honour_empty_group_anchor() {
        // `[G, B, C]` where empty `G` is anchored before `B`: moving `C` into `G` via `set_group`
        // keeps `G` ahead of `B` (`[G, B]`).
        let mut m = Map::new("Map");
        let c = m.add_dataset(Dataset::new("C", GeometryType::Point, vec![]));
        let b = m.add_dataset(Dataset::new("B", GeometryType::Point, vec![]));
        let g = m.add_group(LayerGroup::new("G"));
        m.place_group(g, None, Some(b)).unwrap();
        assert_eq!(m.outline(None), vec![Outline::Group(g), Outline::Layer(b), Outline::Layer(c)]);

        m.set_group(c, Some(g));
        assert_eq!(m.group(g).unwrap().before, None);
        assert_eq!(m.outline(None), vec![Outline::Group(g), Outline::Layer(b)]);

        // Same for `set_group_parent` moving a populated group `Sub` into an anchored empty `G2`.
        let mut m2 = Map::new("Map");
        let c2 = m2.add_dataset(Dataset::new("C", GeometryType::Point, vec![]));
        let b2 = m2.add_dataset(Dataset::new("B", GeometryType::Point, vec![]));
        let mut sub = LayerGroup::new("Sub");
        sub.children = vec![c2];
        let sub_id = m2.add_group(sub);
        let g2 = m2.add_group(LayerGroup::new("G2"));
        m2.place_group(g2, None, Some(b2)).unwrap();
        assert_eq!(m2.outline(None), vec![Outline::Group(g2), Outline::Layer(b2), Outline::Group(sub_id)]);

        m2.set_group_parent(sub_id, Some(g2)).unwrap();
        assert_eq!(m2.group(g2).unwrap().before, None);
        assert_eq!(m2.outline(None), vec![Outline::Group(g2), Outline::Layer(b2)]);
    }

    #[test]
    fn remove_groups_and_ungroup_preserve_sibling_order() {
        // Storage order `[A, D, B]` with `A.before = B`, `D.before = T`, `B.before = T`:
        // outline is `[D, A, B, T]`. Removing or ungrouping `B` must yield `[D, A, T]`, not `[A, D, T]`.
        for dissolve in [false, true] {
            let mut m = Map::new("Map");
            let t = m.add_dataset(Dataset::new("T", GeometryType::Point, vec![]));
            let a = m.add_group(LayerGroup::new("A"));
            let d = m.add_group(LayerGroup::new("D"));
            let b = m.add_group(LayerGroup::new("B"));
            for g in &mut m.groups {
                if g.id == a {
                    g.before = Some(b);
                } else if g.id == d || g.id == b {
                    g.before = Some(t);
                }
            }
            assert_eq!(m.outline(None), vec![Outline::Group(d), Outline::Group(a), Outline::Group(b), Outline::Layer(t)]);
            if dissolve {
                m.ungroup(b).unwrap();
            } else {
                m.remove_groups(&[b]);
            }
            assert_eq!(m.outline(None), vec![Outline::Group(d), Outline::Group(a), Outline::Layer(t)], "dissolve={dissolve}");
        }

        // Dissolving a group holding an empty subgroup promotes the subgroup in place.
        let mut m = Map::new("Map");
        let t = m.add_dataset(Dataset::new("T", GeometryType::Point, vec![]));
        let a = m.add_group(LayerGroup::new("A"));
        let b = m.add_group(LayerGroup::new("B"));
        let mut e = LayerGroup::new("E");
        e.parent = Some(b);
        let e_id = m.add_group(e);
        for g in &mut m.groups {
            if g.id == a {
                g.before = Some(b);
            } else if g.id == b {
                g.before = Some(t);
            }
        }
        assert_eq!(m.outline(None), vec![Outline::Group(a), Outline::Group(b), Outline::Layer(t)]);
        m.ungroup(b).unwrap();
        assert_eq!(m.outline(None), vec![Outline::Group(a), Outline::Group(e_id), Outline::Layer(t)]);
    }

    #[test]
    fn trailing_empty_anchor_and_shared_anchor_preceding_siblings() {
        // 1. `[C, B, G, H]` where `G` anchors to trailing unanchored empty `H`: moving `C` into
        // `G` puts `G` at the end of the level (`[B, G, H]`), not back above `B`.
        let mut m = Map::new("Map");
        let b = m.add_dataset(Dataset::new("B", GeometryType::Point, vec![]));
        let c = m.add_dataset(Dataset::new("C", GeometryType::Point, vec![]));
        let g = m.add_group(LayerGroup::new("G"));
        let h = m.add_group(LayerGroup::new("H"));
        m.groups.iter_mut().find(|x| x.id == g).unwrap().before = Some(h);
        assert_eq!(m.outline(None), vec![Outline::Layer(c), Outline::Layer(b), Outline::Group(g), Outline::Group(h)]);
        m.set_group(c, Some(g));
        assert_eq!(m.outline(None), vec![Outline::Layer(b), Outline::Group(g), Outline::Group(h)]);

        // 2. `[A, G, B, T, C]` where `A`, `G`, `B` all anchor to `T`: moving `C` into `G` keeps
        // `A` above `G` and `B` between `G` and `T` (`[A, G, B, T]`).
        let mut m2 = Map::new("Map");
        let c2 = m2.add_dataset(Dataset::new("C", GeometryType::Point, vec![]));
        let t2 = m2.add_dataset(Dataset::new("T", GeometryType::Point, vec![]));
        let a2 = m2.add_group(LayerGroup::new("A"));
        let g2 = m2.add_group(LayerGroup::new("G"));
        let b2 = m2.add_group(LayerGroup::new("B"));
        for x in &mut m2.groups {
            x.before = Some(t2);
        }
        assert_eq!(
            m2.outline(None),
            vec![Outline::Group(a2), Outline::Group(g2), Outline::Group(b2), Outline::Layer(t2), Outline::Layer(c2)]
        );
        m2.set_group(c2, Some(g2));
        assert_eq!(m2.group(a2).unwrap().before, Some(g2));
        assert_eq!(m2.group(g2).unwrap().before, None);
        assert_eq!(m2.group(b2).unwrap().before, Some(t2));
        assert_eq!(m2.outline(None), vec![Outline::Group(a2), Outline::Group(g2), Outline::Group(b2), Outline::Layer(t2)]);
    }

    #[test]
    fn drawn_rows_checked_matches_drawn_rows_and_stops_on_cancel() {
        use rustgis_data::{DataError, Field, FieldType, Value, progress};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct CancelAt(AtomicUsize);
        impl progress::Probe for CancelAt {
            fn cancelled(&self) -> bool {
                self.0.fetch_sub(1, Ordering::Relaxed) <= 1
            }
            fn begin(&self, _: u64) {}
            fn advance(&self, _: u64) {}
        }

        let mut ds =
            Dataset::new("Items", GeometryType::Point, vec![Field::new("n", FieldType::Integer), Field::new("date", FieldType::Text)]);
        for i in 0..600 {
            let day = (i % 5) + 1;
            ds.push(
                Some(Geometry::Point(Coord::new(i as f64 * 0.001, 0.0))),
                vec![Value::Int(i), Value::Text(format!("2025-01-0{day}T00:00:00Z"))],
            );
        }
        let mut l = Layer::new(1, ds);
        let scale = 10_000.0;
        assert!(!l.has_drawn_filter(scale));
        l.definition_query = Some("n % 7 <> 0".into());
        let start = time::instants(&l.dataset, "date")[0].unwrap();
        let end = time::instants(&l.dataset, "date")[3].unwrap();
        let mut binding = time::TimeBinding::new("date");
        binding.window = Some((start, end));
        l.time = Some(binding);
        l.display_filters = vec![effects::DisplayFilter {
            name: "Even".into(),
            min_scale: Some(scale * 2.0),
            max_scale: Some(scale * 0.5),
            where_: "n % 2 = 0".into(),
        }];
        assert!(l.has_drawn_filter(scale));

        // Cancel during definition query (check 3 = row 256), during time window, and during display filter:
        // none of them poison caches, and an uncancelled call afterwards matches `drawn_rows`.
        let expected = l.drawn_rows(scale);
        for check_n in [1, 3, 6, 10, 13] {
            let fresh = {
                let mut f = Layer::new(1, l.dataset.clone());
                f.definition_query = l.definition_query.clone();
                let mut b = time::TimeBinding::new("date");
                b.window = Some((start, end));
                f.time = Some(b);
                f.display_filters = l.display_filters.clone();
                f
            };
            {
                let _guard = progress::install(Some(Arc::new(CancelAt(AtomicUsize::new(check_n)))));
                assert!(matches!(fresh.drawn_rows_checked(scale), Err(DataError::Cancelled)), "check {check_n}");
            }
            assert_eq!(fresh.drawn_rows_checked(scale).unwrap(), expected, "after cancel at check {check_n}");
        }
    }
}
