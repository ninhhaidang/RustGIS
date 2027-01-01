//! The project: maps, standalone tables and geoprocessing history, saved as JSON (`.rgis`).

use std::path::Path;

use rustgis_data::loss::LossCode;
use rustgis_data::{Dataset, Features, Field, GeometryType};
use rustgis_map::Map;
use serde::{Deserialize, Serialize};

use crate::GpRecord;
use crate::received::Named;
use crate::render::rustgis_tiles::address::Reach;

#[path = "project_capabilities.rs"]
pub(crate) mod capabilities;
#[path = "project_label_losses.rs"]
pub(crate) mod label_losses;
pub(crate) use capabilities::{
    group_file_within, layer_file_within, layout_file_within, map_file_within, model_capabilities, style_file_items, style_file_within,
    task_capabilities,
};
#[cfg(test)]
pub(crate) use capabilities::{layer_file_bytes, map_file_bytes};

/// A map export cannot keep runtime-only download reservations, even in a larger project.
pub(crate) fn ensure_map_imports_complete(map: &Map) -> Result<(), String> {
    if map.layers.iter().any(|layer| layer.dataset.source.as_deref().is_some_and(|source| source.starts_with("geolibre-pending:")))
        || map.tiles.iter().any(|tile| tile.id.starts_with("geolibre-pending:"))
    {
        return Err("GeoLibre layers are still downloading; wait for them to finish before saving".into());
    }
    Ok(())
}

pub const EXTENSION: &str = "rgis";
/// The project extension earlier versions wrote; such files still open.
pub const LEGACY_EXTENSION: &str = "rgisx";

/// Whether a file name or path names a project file (`.rgis`, or the legacy `.rgisx`), ignoring case.
pub fn is_project_file(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    [EXTENSION, LEGACY_EXTENSION].iter().any(|x| n.strip_suffix(x).is_some_and(|s| s.ends_with('.')))
}

/// The extension of a project package (`project.package`): a project with its data, which opens
/// as a new, unsaved project.
pub const PACKAGE_EXTENSION: &str = "rgispkg";

/// Whether a file name or path opens as a project: a project file or a project package, ignoring
/// case. Unlike [`is_project_file`], this includes packages, which a project never saves to.
pub fn opens_as_project(name: &str) -> bool {
    is_project_file(name)
        || name.to_ascii_lowercase().strip_suffix(PACKAGE_EXTENSION).is_some_and(|s| s.ends_with('.'))
        || crate::cmd::field::is_field_package(name)
}

/// The command that opens a file given by its path, as the desktop app's command line and a file
/// dropped on its window do: native projects replace it, GeoLibre and ArcGIS Pro files import a map, a
/// Photoshop curves file (`.acv`, any case) is the selected raster's tone curve, as Tone Curve's
/// Open… and the browser's item list read it, and other files are added as data.
pub fn open_command(path: &str) -> &'static str {
    if rustgis_map::geolibre::is_project_file(path) {
        "project.importGeolibre"
    } else if rustgis_map::cim::is_file(path) {
        "project.importArcgisPro"
    } else if opens_as_project(path) {
        "project.open"
    } else if path.trim().to_ascii_lowercase().ends_with(".acv") {
        "raster.curve"
    } else {
        "layer.addData"
    }
}
/// The format this RustGIS writes: the saved-document compatibility version, independent of the
/// RustGIS release version. Advance it when an older reader would lose meaningful saved
/// information on resaving; within format 2, such an addition is named in `requires` instead
/// (see [`READ_FORMAT`] and [`CAPABILITIES`]).
pub const FORMAT: u32 = 2;
/// The newest format this RustGIS reads. Format 2 was made readable before writing began
/// (#1853): a document of format 2 opens when this RustGIS knows every capability it `requires`,
/// so what a later RustGIS adds to format 2, and an older one would lose, is listed there and
/// refused by name instead.
pub const READ_FORMAT: u32 = 2;
/// The saved additions this RustGIS understands. Writers require only capabilities used by
/// their payload, so a format-2 reader without them refuses instead of discarding their fields.
pub const CAPABILITIES: &[&str] = &[
    "terrain-block",
    "terrain-block-shape",
    "terrain-block-polygon",
    "terrain-water",
    "terrain-water-shore",
    "terrain-block-water",
    "terrain-block-water-bed",
    "terrain-block-walls-layer",
    "terrain-block-walls-top",
    "shaded-relief-effects",
    "normalized-legend-urls",
    "tile-style-file",
    "field-origin",
    "slope-percent",
    "terrain-method",
    "terrain-edges",
    "shaded-relief-light",
    "table-export-order",
    "tabulate-intersection-unit",
    "tabulate-intersection-empty-zones",
    "layout-element-background",
    SIZE_BY_CAPABILITY,
    "picture-markers",
    crate::cmd::group_file::LAYER_GROUP,
    "graticule-mgrs",
    "graticule-on-top",
    "graticule-color",
    "snapping-modes",
    "raster-shared-files",
    "ascii-grid-crs",
    "geotiff-crs",
    "grads-undef-kept",
    "grads-grid",
    "layout-element-ink",
    "layout-element-wrap",
    "layout-text-block",
    "layout-text-justify",
    "layout-text-polygon",
    "layout-text-markup",
    "layout-text-markup-size",
    "layout-text-literal",
    "layout-curved-lines",
    "layout-chart-data",
    "layout-chart-look",
    "layout-chart-classes",
    "layout-chart-stack",
    "layout-chart-facing",
    "layout-chart-outline",
    "layout-chart-treemap",
    "layout-chart-percent",
    "layout-chart-range",
    "layout-table-look",
    "layout-table-rows",
    "layout-table-in-frame",
    "layout-colorbar-labels",
    "layout-colorbar-classes",
    "layout-north-arrow-font",
    "layout-scale-bar-font",
    "layout-scale-bar-halo",
    "layout-north-arrow-halo",
    "layout-north-arrow-svg",
    "layout-text-halo",
    "layout-text-outline",
    "layout-text-hatch",
    "layout-legend-halo",
    "layout-scale-bar-division-value",
    "layout-element-rotation",
    "layout-grid-halo",
    "layout-grid-labels-outside",
    "layout-grid-step-y",
    "layout-multi-grid",
    "field-generation",
    "field-package",
    FIELD_CONFLICTS,
    "offline-map-area-id",
    "crs-wkt",
    "zarr-window",
    "grib-rows-source",
    "blank-paper",
    "blank-paper-white",
    "layout-frame-border",
    "layout-section",
    "layout-profile",
    "layout-section-line",
    "layout-profile-fills",
    "layout-section-scale",
    "layout-section-points",
    "layout-profile-highlight",
    "layout-bivariate",
    "layout-bivariate-shares",
    NATIVE_COORDINATES,
    CRS_BLOCK,
    POLYGON_ON_LEFT,
    FEATURE_HEIGHTS,
    ENGINEERING_CRS,
    "layout-text-size",
    "layout-legend-fit",
    "layout-legend-class-labels",
    "layout-legend-hidden-classes",
    "layout-legend-headings",
    "layout-legend-class-titles",
    "layout-legend-class-texts",
    "layout-legend-patches",
    "layout-legend-counts",
    "layout-legend-subtitle",
    "layout-legend-patch-size",
    "layout-legend-patch-shape",
    "layout-legend-line-patch",
    "layout-legend-scaling",
    "layout-legend-wrap",
    "layout-legend-font",
    "layout-legend-level-style",
    "layout-legend-level-size",
    "layout-legend-nested-sizes",
    "layout-extent-indicators",
    "layout-extent-numbers",
    "layout-map-graticule",
    "layout-frame-theme",
    "layout-extent-fill",
    "layout-frame-layer-shape",
    "layout-frame-shape-buffer",
    "layout-frame-shape-selected",
    "layout-legend-order",
    "layout-legend-column-breaks",
    "layout-legend-one-row",
    "layout-picture-source",
    DBF_ENCODING,
    FIELD_TIME_ZONE,
    LIDAR_CRS_OVERRIDE,
    PARQUET_COLUMNS,
    PARQUET_CRS_OVERRIDE,
    PARQUET_GEOMETRY_COLUMN,
    "layout-scale-bar-details",
    "label-guide",
    "label-weight",
    PROJECT_CRS,
    "dggs-system",
    "raster-pmtiles-format",
    "model-layer-lists",
    "label-clearance",
    "svg-markers",
    "label-duplicates",
    "label-stack",
    "label-shrink",
    "label-overrun",
    "label-along-line",
    "label-repel",
    "label-repel-breaks",
    "label-callout-from",
    "label-priority",
    "label-callout-line",
    "layer-raster-mask",
    "layer-shadow",
    "layer-glow",
    "layer-tone",
    "layer-tone-mask",
    "layer-joins",
    GPKG_NOT_WHOLE,
    "layer-credit",
    "layer-credit-sources",
    "add-data-credit",
    ATTENTION_EXCLUSIONS,
    "unique-keep-order",
    UNIQUE_HEADING,
    GRADUATED_NORMALIZATION,
    CLASSES_OFF,
    FILL_LEVELS,
    LINE_ARROWS,
    LINE_GRADIENTS,
    LINE_GRADIENT_EXPRESSIONS,
    "tile-resampling",
    "tile-source-style",
    "pmtiles-flavour",
    "raster-mosaic-operator",
    "tile-mask",
    "earth-engine-source",
    "earth-engine-composite",
    "layout-page-color",
    "layout-day-first-date",
    "layout-publication-language",
    "layout-publication-scale",
    "layout-publication-locator-map",
    "layout-text-statistics",
    "layout-publication-parts",
    "layout-publication-legend",
    "shaded-relief-shadow-softness",
    "shaded-relief-aerial",
    "shaded-relief-terrain-type",
    "shaded-relief-flats",
    "layout-publication-crs",
    "shaded-relief-generalize",
    "shaded-relief-texture",
    "shaded-relief-rock-hachures",
    PROJECT_OPEN_LAYOUT,
    "label-obstacles",
    LINE_WIDTH_BY_CAPABILITY,
    "shaded-relief-light-color",
    "raster-tone-curve",
    "shaded-relief-adapt",
    HEAT_MAP,
    "raster-relief-preset",
    "raster-scaled",
    "tile-public-dates",
    "scan-exif",
    "scan-fit",
    "scan-turn",
    POINT_CLUSTERS,
    FEATURES_MERGED,
    POLYGONS_INVERTED,
    "layout-element-anchor",
    POINT_DISPLACEMENT,
    DISPLACEMENT_CENTRE_OUTLINE,
    SHARED_ITEM_REMOTE,
    SHARED_ITEM_MAP,
    "raster-class-style",
    "raster-classify-manual",
    "layout-element-shadow",
    "layout-ellipse-shadow",
    FRAME_PICTURE_TEXT_SHADOW,
    KEYFRAME_TURN,
    "shaded-relief-z-scaling",
    EMPTY_GROUP_ORDER,
    MAP_THEMES,
    TABLE_DEFINITION_QUERY,
    "shaded-relief-tones",
    "layout-picture-clip",
    BLEND_ADD,
    FEATURE_BLEND,
    BLEND_TONES,
    SELECT_TABLE,
    DELETE_TABLE_ROWS,
    RASTER_COLOR_STOPS,
];
/// A layer or tile layer blended with Soft Light, Hard Light, Color or Luminosity
/// (`Blend::is_tones`, #3998): an older reader doesn't know the mode, so it can't read the layer.
pub(crate) const BLEND_TONES: &str = "blend-tones";
/// A raster coloured at fixed values (#4002).
pub(crate) const RASTER_COLOR_STOPS: &str = "raster-color-stops";
/// A layer whose features blend with each other (`Layer::feature_blend`, #2521): an older reader
/// would draw them over one another and save the project again without it.
pub(crate) const FEATURE_BLEND: &str = "feature-blend";
/// A layer or tile layer of additive blend (`Blend::Add`, #2521): an older reader doesn't know the
/// mode, so it can't read the layer.
pub(crate) const BLEND_ADD: &str = "blend-add";
/// A standalone table with a definition query (`Table::definition_query`, #4075): an older reader
/// would open the table without it and save the project again without the query.
pub(crate) const TABLE_DEFINITION_QUERY: &str = "table-definition-query";
/// A saved `select.byAttributes` given a standalone table (`"table"`, #4602): an older reader would
/// ignore it and select in a layer.
pub(crate) const SELECT_TABLE: &str = "select-table";
/// A saved `edit.delete` given a standalone table (`"table"`, #6501): an older reader would ignore
/// it and delete the selected features.
pub(crate) const DELETE_TABLE_ROWS: &str = "delete-table-rows";
/// A soft shadow on a layout map frame, picture or text with a background (`Element::shadow`,
/// #3458): an older reader whose rectangles and ellipses alone cast one would drop it on load and
/// save the layout without it.
pub(crate) const FRAME_PICTURE_TEXT_SHADOW: &str = "layout-frame-picture-text-shadow";
/// An animation keyframe keeping the view's bearing or pitch (`Keyframe::bearing`,
/// `Keyframe::pitch`, #4497), north-up and untilted too: an older reader would play and export it
/// at the camera's own bearing and pitch, and save the project without them, so that it would
/// follow the camera from then on.
pub(crate) const KEYFRAME_TURN: &str = "keyframe-turn";
/// An empty layer group keeping its place in the outline above a sibling (`LayerGroup::before`,
/// #4065): an older reader would list it at the end of its level and save the project without
/// the anchor.
pub(crate) const EMPTY_GROUP_ORDER: &str = "empty-group-order";
/// A map's themes (`Map::themes`, #4887): an older reader would save the map without them.
pub(crate) const MAP_THEMES: &str = "map-themes";
/// An offline area keeping the versions that lost a sync or a Bring Back
/// (`OfflineArea::conflicts`, #2468): an older reader would save it again without them.
pub(crate) const FIELD_CONFLICTS: &str = "field-conflicts";
/// A layer or table saved in a coordinate system of its own, not longitude/latitude
/// (`Dataset::held_in`, #2032 C2d): an older reader would read its coordinates as degrees.
pub(crate) const NATIVE_COORDINATES: &str = "native-coordinates";
/// A layer or table with a coordinate system block (`Dataset::crs_block`, #1853 piece 7): the
/// vertical system of its heights, which an older reader would save again without.
pub(crate) const CRS_BLOCK: &str = "crs-block";
/// A layer or table whose source says each polygon lies on the left of its rings
/// (`Dataset::polygon_on_left`, #1354): an older reader would read a ring looping around a pole as
/// its smaller side, and save the project again without saying which side is inside.
pub(crate) const POLYGON_ON_LEFT: &str = "polygon-on-left";
/// A feature saved with the heights or the measures of its vertices (`z` and `m` beside its
/// geometry, #726), in a layer, a table or a layer's archive of edits: an older reader would
/// open it in x and y alone, say nothing, and save the project again without them.
pub(crate) const FEATURE_HEIGHTS: &str = "feature-heights";
/// A local engineering system (`Crs::Engineering`, `Projection::Engineering`, #1971): an older
/// reader can't read it.
pub(crate) const ENGINEERING_CRS: &str = "engineering-crs";
/// A project with a coordinate system of its own (`Project::coordinate_system`, #2032 C3a): an
/// older reader would save it again without it. One still waiting to take a system from its first
/// layer (`Project::crs_from_first_layer`, on for every new project) doesn't need it.
pub(crate) const PROJECT_CRS: &str = "project-crs";
/// A project saved with a layout open (`Project::open_layout`, #3446): an older reader would
/// save it again without it.
pub(crate) const PROJECT_OPEN_LAYOUT: &str = "project-open-layout";
/// A point layer drawn as a heat map (`Aggregation::heat`, #882 piece 8b): an older reader would
/// draw it as bins and save it so.
pub(crate) const HEAT_MAP: &str = "heat-map";
/// A point layer drawn as clusters (`Aggregation::cluster`, #882 piece 8c): an older reader would
/// draw it as bins and save it so.
pub(crate) const POINT_CLUSTERS: &str = "point-clusters";
/// A layer whose features of one class are merged before they're drawn (#882 piece 8d): an older
/// reader would draw each feature with its own outline, and save it so.
pub(crate) const FEATURES_MERGED: &str = "features-merged";
/// A polygon layer filled outside its polygons (#882 piece 8d): an older reader would fill the
/// polygons themselves, the study area a mask is around, and save it so.
pub(crate) const POLYGONS_INVERTED: &str = "polygons-inverted";
/// Renderer classes kept switched off (a QGIS style's unticked classes under its point cluster or
/// displacement renderer, #882 piece 8c), left out of the layer's groups: an older reader would
/// group them, and save the project without them.
pub(crate) const CLASSES_OFF: &str = "classes-switched-off";
/// A heading set by hand over Unique Values' classes (#2549).
pub(crate) const UNIQUE_HEADING: &str = "unique-heading";
/// An older reader would class raw values against the bounds of a ratio.
pub(crate) const GRADUATED_NORMALIZATION: &str = "graduated-normalization";
/// A layer keeps exclusions from Needs attention (`layers[].exclusions`): an older reader would
/// drop them on saving, and the features they covered would need attention again.
pub(crate) const ATTENTION_EXCLUSIONS: &str = "attention-exclusions";
/// A polygon layer's fills or outlines kept at levels of their own (`FillLayer::level`,
/// `Layer::fill_outline_level`, #882 piece 16b): an older reader would save the project without them.
pub(crate) const FILL_LEVELS: &str = "fill-levels";
/// A line drawn with an arrow along it (`LineStroke::arrow`, #882 piece 9b): an older reader
/// would draw the stroke as a plain line and save the project without the arrow.
pub(crate) const LINE_ARROWS: &str = "line-arrows";
/// A line stroke that keeps a gradient along its line (`LineStroke::gradient`, #2524): an older
/// reader would draw the stroke in one colour and save the project without the gradient.
pub(crate) const LINE_GRADIENTS: &str = "line-gradients";
/// A line layer whose gradients take a colour from an expression (`SymbolBy::gradient_from`,
/// `gradient_to`, #2524): an older reader would draw every feature in the stroke's own two colours
/// and save the project without the expressions.
pub(crate) const LINE_GRADIENT_EXPRESSIONS: &str = "line-gradient-expressions";
/// A point layer drawn displaced (`Aggregation::displacement`, #882 piece 8c): an older reader
/// would draw it as bins and save it so.
pub(crate) const POINT_DISPLACEMENT: &str = "point-displacement";
/// A displacement's centre outline other than dark grey, or none (`Displacement::centre_outline`,
/// #882 piece 8c): an older reader would draw it dark grey and save it so.
pub(crate) const DISPLACEMENT_CENTRE_OUTLINE: &str = "displacement-centre-outline";
/// A shared item published to a server (`SharedItem::remote`, #3262): an older reader would save
/// the project again without its dataset key, and the next publish would make a second dataset.
pub(crate) const SHARED_ITEM_REMOTE: &str = "shared-item-remote";
/// A map published to a server, with the dataset each of its layers was sent to
/// (`RemoteItem::datasets`). An older reader would save the project without them, and a layer that
/// later takes an earlier one's id would replace its dataset.
pub(crate) const SHARED_ITEM_MAP: &str = "shared-item-map";
/// A layer listing rows its GeoPackage holds more of than it does, curves or parts that weren't loaded
/// (`GpkgEdit::not_whole`, #6170): an older reader would merge or cut them without the list, and its next
/// save to the table would delete the only copy of the curves.
pub(crate) const GPKG_NOT_WHOLE: &str = "gpkg-not-whole";
/// A layer or table keeping the explicit encoding used to read its dBASE text.
pub(crate) const DBF_ENCODING: &str = "dbf-encoding";
/// A date-time field with a time zone set (`Field::zone`, #1994): an older reader would compare its
/// clock times as UTC and save the project without the zone.
pub(crate) const FIELD_TIME_ZONE: &str = "field-time-zone";
/// A source using an explicit CRS for LAS/LAZ coordinates.
pub(crate) const LIDAR_CRS_OVERRIDE: &str = "lidar-crs-override";
/// A GeoParquet layer reading nested columns as fields (`SourceLayer::columns`, #3889): an older
/// reader would open it without them and save it so.
pub(crate) const PARQUET_COLUMNS: &str = "parquet-columns";
/// A GeoParquet layer read in a coordinate system it was given (`SourceLayer::parquet_crs`): an
/// older reader would open it in the one its file declares and save it so.
pub(crate) const PARQUET_CRS_OVERRIDE: &str = "parquet-crs-override";
/// A GeoParquet layer reading a geometry column it names (`SourceLayer::table`, `"layer"`): an
/// older reader would open the file's main geometry column instead and save it so.
pub(crate) const PARQUET_GEOMETRY_COLUMN: &str = "parquet-geometry-column";
/// Independent marker sizes alongside classified point colours (`Layer::size_by`).
pub(crate) const SIZE_BY_CAPABILITY: &str = "classified-point-size";
/// Line widths from a numeric field (`Layer::size_by` on a line layer, #3684): an older reader
/// would keep the mapping unused and draw every line at its symbol's width.
pub(crate) const LINE_WIDTH_BY_CAPABILITY: &str = "line-width-by-field";
/// The most entries a document's `requires` may list: past it the document is refused without
/// the rest being read.
pub(crate) const MAX_REQUIRES: usize = 512;
/// The longest capability name kept whole, in bytes: a longer one can't be a known capability
/// (none is longer, held below), so only its start is kept, marked `…`, for the refusal to show.
const MAX_CAPABILITY_BYTES: usize = 128;
const _: () = {
    // A save can list every capability when it cannot finish walking the project.
    assert!(CAPABILITIES.len() <= MAX_REQUIRES, "raise MAX_REQUIRES and regenerate the project schema before adding more capabilities");
    let mut i = 0;
    while i < CAPABILITIES.len() {
        assert!(CAPABILITIES[i].len() <= MAX_CAPABILITY_BYTES, "a known capability's name is at most MAX_CAPABILITY_BYTES");
        i += 1;
    }
};
/// Largest project file read or saved in the browser, or on a computer whose memory isn't known
/// (512 MiB): the floor of [`max_bytes`].
pub const BYTES_FLOOR: u64 = 512 << 20;

/// The most [`max_bytes`] grows to, however much memory the computer has (4 GiB).
pub const BYTES_CEILING: u64 = 4 << 30;

/// The memory an open project takes for each byte of its file, as measured on RustGIS 0.12.0 opening
/// projects of one layer from the command line, above what an empty run takes:
/// - points of 12 short text attributes, points of 30 one-letter attributes, and polygons of 40
///   vertices and 8 attributes: 0.7 to 0.8 (an 87 MB file took 69 MiB, a 121 MB one 96 MiB);
/// - points with no attributes and whole-number coordinates: 1.2;
/// - lines and polygons of a few vertices with one-digit coordinates and no attributes, about the
///   most a byte of file costs: 2.7 to 3 (a 77 MB file took 217 MiB).
///
/// Editing such a layer and saving it again took no more than 0.4 a byte beside that. Planned at 3:
/// at the limit, even the most measured takes about a quarter of the memory. Import Maps and a
/// recovery copy hold the text beside the project, about 1 more: up to a third. A file made for it
/// takes far more (polygons of one empty ring, `[[]],` each, 28): [`within_geometry_limit`] refuses it.
const MEMORY_PER_BYTE: u64 = 3;

/// The memory a document's geometry may take for each byte of the largest file ([`max_bytes`]),
/// whatever its own size: a third of the memory at most on the desktop above the [`BYTES_FLOOR`]
/// floor, and 2 GiB at the floor. Above [`MEMORY_PER_BYTE`], so a project of ordinary layers
/// saved at the limit opens.
const GEOMETRY_PER_BYTE: u64 = 4;

/// Reads a `kind` ("project") with `read`, refusing one whose geometry takes more than
/// [`GEOMETRY_PER_BYTE`] allows (#5388): the size of a file of empty parts doesn't bound it.
pub(crate) fn within_geometry_limit<T>(kind: &str, read: impl FnOnce() -> T) -> Result<T, String> {
    let limit = max_bytes().saturating_mul(GEOMETRY_PER_BYTE);
    rustgis_data::geometry_limit::within(usize::try_from(limit).unwrap_or(usize::MAX), read).map_err(|_| {
        format!(
            "the {kind}'s shapes take too much memory to open (maximum {}). Shapes with very many empty or one-point parts do this: remove those parts in the program that made them, or open the {kind} on a computer with more memory.",
            limit_said(limit)
        )
    })
}

/// Writes a project (`what`: "save", "package" or "keep a recovery copy") with `write`, refusing one whose
/// shapes would exceed [`GEOMETRY_PER_BYTE`] when opened again (#5388).
pub(crate) fn within_geometry_limit_to<T>(what: &str, write: impl FnOnce() -> T) -> Result<T, String> {
    let limit = max_bytes().saturating_mul(GEOMETRY_PER_BYTE);
    rustgis_data::geometry_limit::within(usize::try_from(limit).unwrap_or(usize::MAX), write).map_err(|_| {
        format!(
            "the project's shapes take too much memory to {what} (maximum {}): they would take too much memory to open again. Shapes with very many empty or one-point parts do this: remove those parts before saving.",
            limit_said(limit)
        )
    })
}

/// A `kind` ("layer file") read from its text ([`within_geometry_limit`]): the inner error is the
/// parser's, for the caller to word or to try another kind.
pub(crate) fn parsed<T: serde::de::DeserializeOwned>(text: &str, kind: &str) -> Result<Result<T, serde_json::Error>, String> {
    within_geometry_limit(kind, || serde_json::from_str(text))
}

/// Largest project file read or saved on this computer (#1615): on the desktop as much as a
/// quarter of its memory holds open at [`MEMORY_PER_BYTE`] a byte, from [`BYTES_FLOOR`] up to
/// [`BYTES_CEILING`], as the other memory limits follow it (#1291 step 2); [`BYTES_FLOOR`] in the
/// browser. Save and open use the same limit, so a project saved here opens here; one saved on a
/// computer with more memory may need one like it.
pub fn max_bytes() -> u64 {
    #[cfg(test)]
    if let Some(max) = TEST_MAX.with(std::cell::Cell::get) {
        return max;
    }
    max_bytes_for(rustgis_data::memory::physical())
}

/// [`max_bytes`] on a computer with `memory` bytes (`None`: not known). The formula is
/// [`rustgis_data::memory::scaled`]'s, worked out here in `u64`, as that one counts in `usize`,
/// which doesn't hold 4 GiB on a 32-bit build.
fn max_bytes_for(memory: Option<u64>) -> u64 {
    memory.map_or(BYTES_FLOOR, |m| (m / rustgis_data::memory::SHARE / MEMORY_PER_BYTE).clamp(BYTES_FLOOR, ceiling()))
}

/// The most [`max_bytes`] grows to in this build: [`BYTES_CEILING`] on a 64-bit build. A 32-bit
/// build stays at [`BYTES_FLOOR`] whatever the memory: an open project takes up to 3 times its file
/// in address space, which 4 GiB doesn't hold for a larger one.
fn ceiling() -> u64 {
    if usize::BITS >= 64 { BYTES_CEILING } else { BYTES_FLOOR }
}

/// The memory a 64-bit build needs for [`max_bytes`] to reach `bytes`: the inverse of
/// [`max_bytes_for`] above the floor.
fn memory_for(bytes: u64) -> u64 {
    bytes.saturating_mul(rustgis_data::memory::SHARE).saturating_mul(MEMORY_PER_BYTE)
}

/// `value` as JSON text, or `None` as soon as it passes `max` bytes: the text of a project too
/// large to keep is never built whole, only up to the limit.
pub(crate) fn json_within<T: Serialize + ?Sized>(value: &T, max: u64) -> Result<Option<String>, String> {
    struct Capped {
        buf: Vec<u8>,
        max: usize,
        over: bool,
        /// Where Cancel was last looked at.
        checked: usize,
    }
    impl std::io::Write for Capped {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            if self.buf.len().saturating_add(b.len()) > self.max {
                self.over = true;
                return Err(std::io::Error::other("past the limit"));
            }
            // A save made off the window stops on Cancel between pieces of its text.
            if self.buf.len().saturating_sub(self.checked) >= 8 << 20 {
                self.checked = self.buf.len();
                rustgis_data::progress::check().map_err(std::io::Error::other)?;
            }
            // A machine short of memory gets an error, not an abort.
            self.buf.try_reserve(b.len()).map_err(|_| std::io::Error::other("out of memory"))?;
            self.buf.extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut w = Capped { buf: Vec::new(), max: usize::try_from(max).unwrap_or(usize::MAX), over: false, checked: 0 };
    match serde_json::to_writer(&mut w, value) {
        Ok(()) => String::from_utf8(w.buf).map(Some).map_err(|e| e.to_string()),
        Err(_) if w.over => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

/// The limit as a refusal says it: in MiB and, where it follows the computer's memory, that it
/// does, so a project refused here but opened elsewhere is understood.
pub fn limit_said(max: u64) -> String {
    // A 32-bit build keeps the floor whatever the memory: its limit doesn't follow it.
    if rustgis_data::memory::physical().is_some() && ceiling() > BYTES_FLOOR {
        format!("{} MiB on this computer, a limit that follows its memory", max >> 20)
    } else {
        format!("{} MiB", max >> 20)
    }
}

#[cfg(test)]
thread_local! {
    /// A smaller [`max_bytes`] for the tests on this thread ([`with_max_bytes`]), so a test of
    /// the limit doesn't build a project of gigabytes.
    static TEST_MAX: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// Runs `f` with [`max_bytes`] at `max` on the calling thread only (work `f` hands to another
/// thread sees the real limit); the limit is restored even if `f` panics.
#[cfg(test)]
pub(crate) fn with_max_bytes<T>(max: u64, f: impl FnOnce() -> T) -> T {
    struct Restore;
    impl Drop for Restore {
        fn drop(&mut self) {
            TEST_MAX.with(|m| m.set(None));
        }
    }
    TEST_MAX.with(|m| m.set(Some(max)));
    let _restore = Restore;
    f()
}

/// Runtime capabilities never survive a project boundary, including an in-process save restore.
/// `None` for an address that holds none, and for a wrapper that doesn't parse (kept as it is,
/// never emptied: its layer then fails to read, saying why).
pub(crate) fn without_login_binding(address: &str) -> Option<String> {
    // A shallow recorded string can contain arbitrarily many template prefixes. Walk its
    // suffixes without recursion, then rebuild the unchanged prefix only once.
    let mut inner = address;
    while let Some((_, archive)) = crate::sources::template_archive(inner) {
        inner = archive;
    }
    let bound = rustgis_data::login_address::parse(inner).ok().flatten()?;
    let prefix = address.get(..address.len() - inner.len())?;
    Some(format!("{prefix}{}", bound.url))
}

/// A recorded value may contain several addresses inside ordinary text. Remove just each
/// capability header, not URL queries or words that happen to match an active credential.
pub(crate) fn without_recorded_login_bindings(text: &str) -> Option<String> {
    let whole = without_login_binding(text);
    let text = whole.as_deref().unwrap_or(text);
    let mut rest = text;
    let mut public = None;
    while let Some(at) = rest.find(rustgis_data::login_address::PREFIX) {
        let candidate = &rest[at..];
        if let Some(url) = recorded_login_url(candidate) {
            let out = public.get_or_insert_with(|| {
                let mut out = String::with_capacity(text.len());
                out.push_str(&text[..text.len() - rest.len()]);
                out
            });
            out.push_str(&rest[..at]);
            rest = url;
        } else {
            // Keep malformed wrappers verbatim, advancing past this prefix so hostile input
            // cannot repeatedly rescan it.
            let end = at + rustgis_data::login_address::PREFIX.len();
            if let Some(out) = &mut public {
                out.push_str(&rest[..end]);
            }
            rest = &rest[end..];
        }
    }
    public
        .map(|mut out| {
            out.push_str(rest);
            out
        })
        .or(whole)
}

/// Finds a header's end without treating the surrounding prose as part of its URL. Validate
/// only through the URL authority with the shared parser; each candidate is size bounded.
fn recorded_login_url(text: &str) -> Option<&str> {
    let rest = text.strip_prefix(rustgis_data::login_address::PREFIX)?;
    let (binding, rest) = rest.split_once(':')?;
    if !(16..=64).contains(&binding.len()) || !binding.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    let (len, rest) = rest.split_once(':')?;
    if len.is_empty() || len.len() > 4 || !len.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let len: usize = len.parse().ok()?;
    let url = rest.get(len..)?.strip_prefix(':')?;
    let scheme = ["https://", "http://"].into_iter().find(|s| url.get(..s.len()).is_some_and(|head| head.eq_ignore_ascii_case(s)))?;
    let header_len = text.len() - url.len();
    let limit = 16384usize.checked_sub(header_len + scheme.len())?;
    let authority = &url[scheme.len()..];
    let end = authority
        .char_indices()
        .take_while(|(at, _)| *at < limit)
        .find(|(_, c)| matches!(*c, '/' | '?' | '#' | '\\') || c.is_whitespace() || c.is_control())
        .map(|(at, _)| at)
        .or_else(|| (authority.len() <= limit).then_some(authority.len()))?;
    let parsed = |end| {
        text.get(..header_len + scheme.len() + end).and_then(|candidate| rustgis_data::login_address::parse(candidate).ok().flatten())
    };
    if parsed(end).is_none() {
        // A bare host can be followed immediately by prose punctuation. Retry without that
        // suffix, but retain the closing bracket of an IPv6 host. Keep the original URL slice:
        // trimming here only chooses what the shared parser validates, not what we preserve.
        let authority = authority.get(..end)?;
        let ipv6_close = authority.strip_prefix('[').and_then(|rest| rest.find(']')).map(|at| at + 1);
        let trimmed = authority
            .char_indices()
            .rev()
            .find(|(at, c)| Some(*at) == ipv6_close || !matches!(*c, ']' | ')' | '}' | '"' | '\'' | ',' | ';' | '!' | '>' | ':' | '.'))
            .map_or(0, |(at, c)| at + c.len_utf8());
        parsed(trimmed)?;
    }
    Some(url)
}

pub(crate) fn clear_login_bindings<'a>(addresses: impl IntoIterator<Item = &'a mut String>) {
    for address in addresses {
        if let Some(public) = without_recorded_login_bindings(address) {
            *address = public;
        }
    }
}

/// Visits recorded strings without recursion; credential-named user data remains untouched.
pub(crate) fn recorded_addresses<'a>(value: &'a mut serde_json::Value, addresses: &mut Vec<&'a mut String>) {
    let mut pending = vec![value];
    while let Some(value) = pending.pop() {
        match value {
            serde_json::Value::String(text) => addresses.push(text),
            serde_json::Value::Array(values) => pending.extend(values),
            serde_json::Value::Object(values) => pending.extend(values.values_mut()),
            _ => {}
        }
    }
}

/// A role-independent runtime capability is never part of a recorded parameter's public form.
pub(crate) fn public_login_params(value: &serde_json::Value) -> Option<serde_json::Value> {
    let mut pending = vec![value];
    let mut found = false;
    while let Some(value) = pending.pop() {
        match value {
            serde_json::Value::String(text) if text.contains(rustgis_data::login_address::PREFIX) => {
                found = true;
                break;
            }
            serde_json::Value::Array(values) => pending.extend(values),
            serde_json::Value::Object(values) => pending.extend(values.values()),
            _ => {}
        }
    }
    if !found {
        return None;
    }
    let mut public = value.clone();
    let mut addresses = Vec::new();
    recorded_addresses(&mut public, &mut addresses);
    clear_login_bindings(addresses);
    (public != *value).then_some(public)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(remote = "Self")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Project {
    /// Which layers have been looked at for the project's coordinate system, and which wait for
    /// their pixels (`crate::cmd::project::take_first_layer_system`): never saved, and kept with
    /// the project so that Undo and a rolled-back command restore it with the layers.
    #[serde(skip)]
    pub(crate) first_layer: FirstLayerSeen,
    /// The items on a server that `share.removeItem` took out: never saved, and kept with the
    /// project so that Undo past the removal brings the item back as it was last published and Redo
    /// takes it again, though Undo otherwise keeps items on a server as they are.
    #[serde(skip)]
    pub(crate) removed_shared: Vec<crate::cmd::sharing::SharedItem>,
    /// Read-time adjustments (labels, diagrams, layouts), consumed by the session and never saved.
    #[serde(skip)]
    pub(crate) read_notices: Vec<(ReadPart, ReadNotice)>,
    /// Legends a read left levels of unset ([`STYLES_UNREAD`]), consumed by the session with
    /// `read_notices` and never saved.
    #[serde(skip)]
    pub(crate) styles_unread: usize,
    /// Raster layers a read couldn't read, said with the read's notices ([`Project::take_read_notices`])
    /// unless the open takes them first to count them with its own reads; never saved.
    #[serde(skip)]
    pub(crate) unread_rasters: Tally,
    /// The settings that didn't read of tile layers an import made raster layers, counted by the
    /// next repair with the other tile layers'; never saved.
    #[serde(skip)]
    pub(crate) converted_tile_settings: Tally,
    /// The layouts a read couldn't take halos in as given, each with how many of its elements
    /// ([`halos_unread_notice`]), consumed likewise.
    #[serde(skip)]
    pub(crate) halos_unread: Vec<(String, usize)>,
    /// The turns dropped as the project's layouts were read, by layout ([`turns_dropped_notice`]),
    /// consumed likewise.
    #[serde(skip)]
    pub(crate) turns_dropped: Vec<(String, usize)>,
    /// The format read from disk; serialization always declares the current writer's format.
    #[serde(default = "format", serialize_with = "write_format")]
    pub format: u32,
    pub name: String,
    /// Persistent home-project identity for offline returns; legacy projects acquire it when packaged.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub origin_id: String,
    /// The home and area this field copy belongs to, retained through ordinary saves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field_origin: Option<FieldOrigin>,
    /// The rows a field package from home gave, taken as it opened and not yet kept on this device
    /// (`offline.keepRows`). Never saved.
    #[serde(skip)]
    #[cfg_attr(feature = "schema", schemars(skip))]
    pub(crate) given: Option<std::sync::Arc<crate::cmd::field_changes::GivenRows>>,
    #[cfg_attr(feature = "schema", schemars(with = "Vec<crate::schema::Open>"))]
    pub maps: Vec<Map>,
    pub active_map: usize,
    #[serde(default)]
    pub tables: Vec<Table>,
    /// The id the next standalone table gets: removing a table, or undoing its addition, doesn't
    /// free its id.
    #[serde(default)]
    next_table_id: u32,
    #[serde(default)]
    pub gp_history: Vec<GpRecord>,
    #[serde(default)]
    #[cfg_attr(feature = "schema", schemars(with = "Vec<crate::schema::Open>"))]
    pub layouts: Vec<rustgis_map::layout::Layout>,
    /// The layout shown when the project was saved, an index into `layouts`; none is the map
    /// view. Kept as the session's open layout after each command, and opened with the project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_layout: Option<usize>,
    /// Folder connections shown in the Browser.
    #[serde(default)]
    pub folders: Vec<String>,
    /// Saved symbology, applied to layers by name.
    #[serde(default)]
    pub styles: Vec<StyleItem>,
    /// Custom colour ramps, offered beside the built-in ones (renderers keep their own copy).
    #[serde(default)]
    #[cfg_attr(feature = "schema", schemars(with = "Vec<crate::schema::Open>"))]
    pub ramps: Vec<rustgis_map::color::CustomRamp>,
    /// Step-by-step tasks: guided command sequences.
    #[serde(default)]
    pub tasks: Vec<Task>,
    /// Geoprocessing environment settings.
    #[serde(default)]
    pub gp_env: GpEnvironment,
    /// Models: chains of tools, each step able to use an earlier step's output.
    #[serde(default)]
    pub models: Vec<Model>,
    /// Graph replacements since opening this project. Layer renames edit a
    /// graph in place, and project Undo restores its previous revision.
    #[serde(skip)]
    pub(crate) model_revisions: Vec<(String, u64)>,
    /// Ortho and reality mapping workspaces.
    #[serde(default)]
    #[cfg_attr(feature = "schema", schemars(with = "Vec<crate::schema::Open>"))]
    pub workspaces: Vec<crate::cmd::imagery::Workspace>,
    /// Maps move together (View › Link Views).
    #[serde(default)]
    pub link_views: bool,
    /// The project's thumbnail (base64 PNG).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail: Option<String>,
    /// Workflow Manager jobs.
    #[serde(default)]
    pub jobs: Vec<Job>,
    /// Offline areas: snapshots of a map's data around an extent, synced back by feature id.
    #[serde(default)]
    pub offline_areas: Vec<OfflineArea>,
    /// Reports on layers' records.
    #[serde(default)]
    #[cfg_attr(feature = "schema", schemars(with = "Vec<crate::schema::Open>"))]
    pub reports: Vec<rustgis_map::report::Report>,
    /// Presentations: pages of maps, text, images and videos.
    #[serde(default)]
    #[cfg_attr(feature = "schema", schemars(with = "Vec<crate::schema::Open>"))]
    pub presentations: Vec<rustgis_map::presentation::Presentation>,
    /// Notebooks of text and command cells.
    #[serde(default)]
    #[cfg_attr(feature = "schema", schemars(with = "Vec<crate::schema::Open>"))]
    pub notebooks: Vec<crate::cmd::notebook::Notebook>,
    /// Trained deep learning models.
    #[serde(default)]
    #[cfg_attr(feature = "schema", schemars(with = "Vec<crate::schema::Open>"))]
    pub dl_models: Vec<crate::cmd::deeplearning::DlModel>,
    /// Shares made (Publish › Share As › Jobs) and the folders they go to.
    #[serde(default)]
    #[cfg_attr(feature = "schema", schemars(with = "Vec<crate::schema::Open>"))]
    pub shared: Vec<crate::cmd::sharing::SharedItem>,
    #[serde(default)]
    #[cfg_attr(feature = "schema", schemars(with = "Vec<crate::schema::Open>"))]
    pub data_stores: Vec<crate::cmd::sharing::DataStore>,
    /// The project's coordinate system (#2032 C3a): new maps are drawn in it, when a map can be,
    /// and new empty layers hold their coordinates in it. Maps and layers already in the project
    /// keep theirs. `None`: new maps in Web Mercator and new layers in longitude/latitude, as
    /// before there was one. Saved with [`PROJECT_CRS`], which an older reader refuses rather
    /// than saving the project again without it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coordinate_system: Option<rustgis_data::raster::Crs>,
    /// While the project has no coordinate system, the first layer added with one of its own
    /// gives it its system ([`Project::coordinate_system`]), and an empty map still in Web
    /// Mercator is drawn in it. On for a new project ([`Project::new`]); off for one saved
    /// without it, which keeps what it saved. Saved with [`PROJECT_CRS`] only once the project
    /// has a system: until then, it changes nothing an older reader draws, holds or saves.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub crs_from_first_layer: bool,
}

/// The layers a project taking its system from the first layer added has looked at, by instance
/// id: those looked at (each once, by the innermost step that added it), and rasters added whose
/// pixels were still to come and that weren't drawn from a header that says their system.
#[derive(Clone, Debug, Default)]
pub(crate) struct FirstLayerSeen {
    pub(crate) considered: std::collections::HashSet<u64>,
    pub(crate) pending: Vec<u64>,
}

impl FirstLayerSeen {
    /// The project has a system, or doesn't take one: the rasters waiting count as looked at.
    pub(crate) fn settle(&mut self) {
        self.considered.extend(self.pending.drain(..));
    }
}

/// A standalone table: a dataset without geometry, under an id that stays with it. Names can
/// repeat and positions change, so the id is what says which table is meant.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(from = "TableFile")]
pub struct Table {
    /// Unique among the project's tables, and never 0 once the project is loaded.
    pub id: u32,
    #[serde(flatten)]
    pub dataset: Dataset,
    /// SQL where clause filtering the table's rows for tools and exports, as a layer's does.
    /// Omitted when `None`, so projects without table definition queries save byte for byte as
    /// before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub definition_query: Option<String>,
    /// Runtime identity of these contents; snapshots retain it, wholesale replacements renew it.
    #[serde(skip)]
    instance_id: u64,
    /// Selected rows (indices into `dataset.features`, sorted, without repeats), as a layer's
    /// are. Not saved: a project file opens with nothing selected. Snapshots keep it, so Undo and
    /// Redo bring it back.
    #[serde(skip)]
    pub selection: Vec<usize>,
}

/// A fresh runtime identity, independent of reusable project-local table ids.
fn next_table_instance() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

impl Table {
    /// Wraps a dataset under its project-local id with a fresh, unsaved runtime identity.
    pub fn new(id: u32, dataset: Dataset) -> Self {
        Self { id, dataset, definition_query: None, instance_id: next_table_instance(), selection: Vec::new() }
    }

    /// Identifies these live contents across ordinary edits and undo snapshots, but not replacement.
    pub fn instance_id(&self) -> u64 {
        self.instance_id
    }

    /// Resolves which rows of `dataset` a consumer reads under `policy`, mirroring
    /// [`rustgis_map::Layer::resolve_rows`]: `Policy::All` reads every row, `Policy::Query`
    /// applies `definition_query` alone, and `Policy::SelectionAndQuery` intersects `selection`
    /// (when non-empty) with `definition_query`. An unreadable query leaves rows unfiltered and
    /// retains its parser error in `query_error` so callers can report it as a loss.
    pub fn resolve_rows(&self, dataset: &Dataset, policy: rustgis_map::rows::Policy) -> rustgis_map::rows::Resolved {
        use rustgis_map::rows::{Policy, Resolved, Rows};
        if policy == Policy::All {
            return Resolved { rows: Rows::All, query_error: None };
        }
        let current = (policy == Policy::SelectionAndQuery && !self.selection.is_empty()).then(|| self.selection.clone());
        let query = match rustgis_data::rows::Query::compile(self.definition_query.as_deref(), dataset) {
            Ok(query) if query.is_filtered() => query,
            other => return Resolved { rows: current.map_or(Rows::All, Rows::Subset), query_error: other.err() },
        };
        let env = rustgis_data::query::Env::default();
        let kept = |row: &usize| *row >= dataset.features.len() || query.matches(dataset, *row, &env);
        let rows = match current {
            Some(rows) => Rows::Subset(rows.into_iter().filter(kept).collect()),
            None => {
                // Allocate indices only once the query excludes a row, keeping the all-matching
                // path implicit as `Layer::resolve_rows` does.
                let first_hidden = (0..dataset.features.len()).find(|row| !kept(row));
                if let Some(first_hidden) = first_hidden {
                    let mut rows: Vec<usize> = (0..first_hidden).collect();
                    rows.extend((first_hidden + 1..dataset.features.len()).filter(kept));
                    Rows::Subset(rows)
                } else {
                    Rows::All
                }
            }
        };
        Resolved { rows, query_error: None }
    }
}

/// A table as a file holds it: the dataset's fields beside the id (absent from files written
/// before tables had ids), with what its read lost, as a layer keeps it: the coordinate system,
/// geometry lost to it and Z or M values dropped (absent from files written before tables kept
/// them). Read field by field, since `flatten` would buffer every row first.
#[derive(Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
struct TableFile {
    #[serde(default)]
    id: u32,
    name: String,
    geometry_type: GeometryType,
    fields: Vec<Field>,
    #[cfg_attr(feature = "schema", schemars(with = "Vec<rustgis_data::Feature>"))]
    features: Features,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    dbf_encoding: Option<String>,
    #[serde(default)]
    crs: Option<rustgis_data::raster::Crs>,
    #[serde(default)]
    crs_incomplete: bool,
    #[serde(default)]
    zm_dropped: bool,
    /// The system its features are in, when not longitude/latitude (`Dataset::held_in`).
    #[serde(default)]
    held_in: Option<rustgis_data::raster::Crs>,
    /// The vertical system of its heights (`Dataset::crs_block`).
    #[serde(default)]
    crs_block: Option<rustgis_data::crs_block::CrsBlock>,
    /// Its source says each polygon lies on the left of its rings (`Dataset::polygon_on_left`).
    #[serde(default)]
    polygon_on_left: bool,
    /// SQL where clause filtering the table's rows for tools and exports (`Table::definition_query`).
    #[serde(default)]
    definition_query: Option<String>,
}

impl From<TableFile> for Table {
    /// Loads stored data under a fresh runtime identity, never one supplied by the file.
    fn from(t: TableFile) -> Self {
        let TableFile {
            id,
            name,
            geometry_type,
            fields,
            features,
            source,
            dbf_encoding,
            crs,
            crs_incomplete,
            zm_dropped,
            held_in,
            crs_block,
            polygon_on_left,
            definition_query,
        } = t;
        Table {
            id,
            definition_query: definition_query.filter(|q| !q.trim().is_empty()),
            instance_id: next_table_instance(),
            selection: Vec::new(),
            dataset: Dataset {
                name,
                geometry_type,
                fields,
                features,
                source,
                dbf_encoding,
                crs,
                crs_incomplete,
                zm_dropped,
                windowed: false,
                // As `Dataset`'s own saving writes them.
                held_in: held_in.unwrap_or(rustgis_data::raster::Crs::LonLat),
                crs_block,
                shown_in: None,
                polygon_on_left,
            },
        }
    }
}

/// A table is saved as [`TableFile`] reads it.
#[cfg(feature = "schema")]
impl schemars::JsonSchema for Table {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Table".into()
    }
    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        let mut schema = TableFile::json_schema(generator);
        schema.insert(
            "description".into(),
            "A standalone table: a dataset without geometry, under an id unique among the project's tables (absent from files written before tables had ids).".into(),
        );
        schema
    }
}

/// The table a name or an id written as text stands for, as its position among `tables`: the
/// first of that name (names can repeat), else the first of that name ignoring case, else the
/// one of that id. The one rule commands and tools find a table by.
pub fn find_table(tables: &[Table], text: &str) -> Option<usize> {
    tables
        .iter()
        .position(|t| t.name == text)
        .or_else(|| tables.iter().position(|t| t.name.eq_ignore_ascii_case(text)))
        .or_else(|| text.trim().parse::<u32>().ok().and_then(|id| tables.iter().position(|t| t.id == id)))
}

impl std::ops::Deref for Table {
    type Target = Dataset;
    fn deref(&self) -> &Dataset {
        &self.dataset
    }
}

impl std::ops::DerefMut for Table {
    fn deref_mut(&mut self) -> &mut Dataset {
        &mut self.dataset
    }
}

/// A unit of work tracked in the Workflow Manager.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Job {
    pub id: u32,
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// "new", "in progress", "on hold" or "done".
    pub status: String,
    #[serde(default)]
    pub assigned: String,
    /// The area the job covers (longitude/latitude), if any.
    #[serde(default)]
    pub extent: Option<rustgis_geom::Extent>,
    /// Seconds since 1970.
    pub created: f64,
    #[serde(default)]
    pub updated: f64,
}

/// A field copy's exact home and offline-area identities (128 random bits each).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct FieldOrigin {
    pub project: String,
    pub area: String,
    /// The area's [`OfflineArea::generation`] when the package was made. Bring Back accepts a
    /// package without a list of its changes only while the area still has it. Empty for a package
    /// made before packages carried one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub generation: String,
    /// This package's own identity, new for each package made: Bring Back refuses a package whose
    /// identity its area has brought back already ([`OfflineArea::returned`]), and the phone finds
    /// the copy of the rows it was given by it. Empty for a package made before packages had one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub package: String,
    /// The highest feature id each of the package's layers had when it was made, by layer id: a
    /// feature added in the field is given an id above it, even after the features with the
    /// highest ids are deleted, so it is never taken for one the package gave.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    #[cfg_attr(feature = "schema", schemars(with = "std::collections::BTreeMap<u32, crate::schema::IdFloor>"))]
    pub ids: std::collections::BTreeMap<u32, u64>,
}

impl Project {
    /// Keeps the ids new features are given above those field packages hold: in a field project,
    /// those its package gave ([`FieldOrigin::ids`]); at home, those an offline area's packages gave
    /// ([`OfflineArea::ids`]), in both maps a feature can be added to for the area, its source map
    /// (by [`OfflineArea::map`]) and its offline map when open (by its area id, or the offline title
    /// a map saved before maps carried one has). The session runs it after every command, Undo and
    /// Redo, and when a project is opened ([`crate::Session::keep_field_floors`]), so a layer whose
    /// rows were replaced (reloaded, renewed, restored) still keeps them.
    pub(crate) fn keep_field_floors(&mut self) {
        if let (Some(origin), Some(map)) = (self.field_origin.clone(), self.maps.first_mut()) {
            origin.keep_ids(map);
        }
        for area in &self.offline_areas {
            let offline = format!("{}{}", area.name, crate::cmd::field::OFFLINE);
            let is_area_map = |m: &Map| {
                m.name.eq_ignore_ascii_case(&area.map)
                    || (!area.id.is_empty() && m.offline_area_id.as_deref() == Some(area.id.as_str()))
                    || (m.offline_area_id.is_none() && m.name.eq_ignore_ascii_case(&offline))
            };
            for map in self.maps.iter_mut().filter(|m| is_area_map(m)) {
                for (layer, id) in &area.ids {
                    if let Some(l) = map.layers.iter_mut().find(|l| l.id == *layer && !l.is_raster()) {
                        l.dataset.features.keep_ids_above(*id);
                    }
                }
            }
        }
    }
}

impl FieldOrigin {
    /// Keeps the ids new features of `map`'s layers are given above those the package gave
    /// ([`FieldOrigin::ids`]).
    pub(crate) fn keep_ids(&self, map: &mut Map) {
        for (layer, id) in &self.ids {
            if let Some(l) = map.layers.iter_mut().find(|l| l.id == *layer && !l.is_raster()) {
                l.dataset.features.keep_ids_above(*id);
            }
        }
    }
}

pub(crate) fn field_id() -> Result<String, String> {
    let mut bits = [0u8; 16];
    getrandom::fill(&mut bits).map_err(|e| format!("cannot make a field-package identity: {e}"))?;
    Ok(bits.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Whether the highest ids a field package's layers had ([`FieldOrigin::ids`], [`OfflineArea::ids`])
/// can be: below the largest id a GeoPackage or PostGIS feature can have (`i64::MAX`), so the next
/// new feature's id is one either can hold. One at or above it is hostile, and refused.
pub(crate) fn valid_id_floors(ids: &std::collections::BTreeMap<u32, u64>) -> bool {
    ids.values().all(|id| *id < i64::MAX.unsigned_abs())
}

pub(crate) fn valid_field_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// A map's data clipped to an extent, to take into the field.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct OfflineArea {
    /// Persistent identity, independent of the editable display name.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    pub name: String,
    /// The map it came from (by name).
    pub map: String,
    pub extent: rustgis_geom::Extent,
    pub created: f64,
    #[serde(default)]
    pub synced: f64,
    /// Which state of the area its field packages were made from: given when a package is first
    /// made of the area, and replaced at every sync or Bring Back. A package without a list of its
    /// changes, compared with the area as last synced, comes back only while the area still has the
    /// one it was made with, so it can't undo or repeat what came home since. Empty until a package
    /// is made.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub generation: String,
    /// The identities ([`FieldOrigin::package`]) of the field packages of this area already
    /// brought back: each comes back once, so its changes can't be applied twice.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub returned: Vec<String>,
    /// The highest feature id each layer of its map had in any field package made of the area, by
    /// layer id: a feature added to the map here is given an id above it, so a package still out
    /// never takes one added since for a feature it was given.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    #[cfg_attr(feature = "schema", schemars(with = "std::collections::BTreeMap<u32, crate::schema::IdFloor>"))]
    pub ids: std::collections::BTreeMap<u32, u64>,
    /// The versions that lost when a sync or a Bring Back of the area found a feature changed both
    /// here and in the field, oldest first: kept so they can be looked at again after the notice
    /// is gone (Data › Offline › Conflicts), until they are dismissed.
    // Each shared, so neither an Undo step's copy of the project nor a change to the list (one
    // added or dismissed) copies a conflict's values and shape: only the pointers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<std::sync::Arc<AreaConflict>>,
    /// The snapshot: the map's feature layers holding the features meeting the extent.
    #[cfg_attr(feature = "schema", schemars(with = "crate::schema::Open"))]
    pub data: Map,
}

/// A feature a sync or a Bring Back of an offline area changed in one place and found changed in
/// the other too, with the version that lost (#2468).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "SavedConflict")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema), schemars(!try_from))]
pub struct AreaConflict {
    /// When it was found, in seconds since 1970, as [`OfflineArea::synced`].
    pub at: f64,
    /// The field package that brought it ([`FieldOrigin::package`]); empty for a sync, or for a
    /// package made before packages had one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub package: String,
    /// The layer, by id, in the area's map, and its name then.
    pub layer: u32,
    pub layer_name: String,
    /// The feature, by its id in the map.
    pub feature: u64,
    pub kind: ConflictKind,
    /// The values that lost, by field name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<(String, rustgis_data::Value)>,
    /// Whether the shape lost too: then [`AreaConflict::geometry`] is the shape that lost, in
    /// longitude/latitude (`None`: it had none).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shape: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub geometry: Option<rustgis_data::Geometry>,
    /// The height (Z) of each vertex of [`AreaConflict::geometry`], as a feature's `z`: absent when
    /// it has none. A project that has one requires `feature-heights`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(with = "Option<Vec<Option<f64>>>"))]
    pub z: Option<rustgis_data::PerVertex<'static>>,
    /// The measure (M) of each vertex, as `z` gives the heights.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(with = "Option<Vec<Option<f64>>>"))]
    pub m: Option<rustgis_data::PerVertex<'static>>,
}

impl AreaConflict {
    /// The shape that lost, with the heights and measures of its vertices.
    pub fn lost_shape(&self) -> Result<Option<rustgis_data::Shape>, String> {
        rustgis_data::PerVertex::shape(self.geometry.clone(), self.z.clone(), self.m.clone())
    }
}

/// An [`AreaConflict`] as read, before its heights are known to be its shape's.
#[derive(Deserialize)]
struct SavedConflict {
    at: f64,
    #[serde(default)]
    package: String,
    layer: u32,
    layer_name: String,
    feature: u64,
    kind: ConflictKind,
    #[serde(default)]
    values: Vec<(String, rustgis_data::Value)>,
    #[serde(default)]
    shape: bool,
    #[serde(default)]
    geometry: Option<rustgis_data::Geometry>,
    #[serde(default)]
    z: Option<rustgis_data::PerVertex<'static>>,
    #[serde(default)]
    m: Option<rustgis_data::PerVertex<'static>>,
}

impl TryFrom<SavedConflict> for AreaConflict {
    type Error = String;

    /// Refuses heights or measures that aren't one for each vertex of the shape, as a feature's are.
    fn try_from(saved: SavedConflict) -> Result<AreaConflict, String> {
        let SavedConflict { at, package, layer, layer_name, feature, kind, values, shape, geometry, z, m } = saved;
        let conflict = AreaConflict { at, package, layer, layer_name, feature, kind, values, shape, geometry, z, m };
        if conflict.z.is_some() || conflict.m.is_some() {
            conflict.lost_shape().map_err(|e| format!("a conflict kept for feature {feature}: {e}"))?;
        }
        Ok(conflict)
    }
}

/// What happened to a feature changed in both places, and so which version an
/// [`AreaConflict`] keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum ConflictKind {
    /// Edited in both places: the field's version went in, and the values the map had lost.
    Replaced,
    /// Deleted in the field after a change in the map: deleted, and the map's feature lost.
    Deleted,
    /// Deleted in the field after a change in the map: kept, and only the deletion lost.
    Kept,
    /// Edited in the field but deleted in the map meanwhile: left deleted, and the field's edits
    /// lost.
    Dropped,
}

/// Settings every geoprocessing run honours.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct GpEnvironment {
    /// Tools only process features meeting this longitude/latitude extent (when no features are
    /// selected).
    #[serde(default)]
    pub extent: Option<rustgis_geom::Extent>,
    /// The cell size (degrees) of rasters tools create, when they don't say.
    #[serde(default)]
    pub cell_size: Option<f64>,
    /// The projected coordinate system the Geostatistical Wizard makes its surface in, and the cell
    /// size in its units, when the run doesn't say; `None`: the projected system the layer was read in,
    /// else degrees with `cell_size`. Kept apart
    /// from `cell_size` so an older RustGIS, which reads only that, still makes it in degrees rather
    /// than reading this system's units as degrees: losing it costs that version the setting, not
    /// the raster.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projected: Option<ProjectedCells>,
}

impl GpEnvironment {
    /// The cell size set for rasters made in `crs`: the projected one's in its own system, the
    /// degree one in longitude/latitude (whether or not a system is set), none in another system.
    pub fn cell_in(&self, crs: rustgis_data::raster::Crs) -> Option<f64> {
        match self.projected {
            Some(g) if g.crs == crs => g.cell_size,
            _ if crs == rustgis_data::raster::Crs::LonLat => self.cell_size,
            _ => None,
        }
    }
}

/// A projected coordinate system for the rasters the environment sets ([`GpEnvironment::projected`]).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ProjectedCells {
    /// The system, never one in degrees: `gp.env` refuses those, and opening a project leaves one
    /// out.
    pub crs: rustgis_data::raster::Crs,
    /// The cell size in the system's units; `None`: the tool's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cell_size: Option<f64>,
}

/// A model: geoprocessing steps run in order. A parameter value `%n` stands for the output layer
/// of step n (1-based). A model drawn in Model Designer keeps its `graph` too, which is what runs;
/// `steps` then holds the same tools in run order, for older versions and web tools.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Model {
    pub name: String,
    #[serde(default)]
    pub steps: Vec<ModelStep>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graph: Option<ModelGraph>,
}

/// A model as Model Designer draws it: input, tool and output nodes joined by edges from an output
/// port to an input port (see `crate::model`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ModelGraph {
    #[serde(default)]
    pub nodes: Vec<ModelNode>,
    #[serde(default)]
    pub edges: Vec<ModelEdge>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum ModelNodeKind {
    /// A layer of the map the model reads.
    Input,
    /// A geoprocessing tool.
    #[default]
    Tool,
    /// A result the model keeps, under a name.
    Output,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ModelNode {
    pub id: String,
    pub kind: ModelNodeKind,
    /// Where the node sits on the canvas (its top-left corner).
    #[serde(default)]
    pub x: f32,
    #[serde(default)]
    pub y: f32,
    /// Input nodes: the layer (or standalone table) by name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer: Option<String>,
    /// Tool nodes: the tool id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    /// Tool nodes: parameter values not supplied by an edge.
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub params: serde_json::Value,
    /// Output nodes: the name of the layer the result becomes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// An edge from node `from`'s output port to node `to`'s input port (a tool parameter's name).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ModelEdge {
    pub from: String,
    #[serde(rename = "fromPort", default)]
    pub from_port: String,
    pub to: String,
    #[serde(rename = "toPort", default)]
    pub to_port: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ModelStep {
    pub tool: String,
    pub params: serde_json::Value,
}

/// A saved style: a layer's symbology and labels.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(remote = "Self")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema), schemars(rename = "StyleItem"))]
pub struct StyleItem {
    pub name: String,
    pub geometry: rustgis_data::GeometryType,
    #[cfg_attr(feature = "schema", schemars(with = "crate::schema::Open"))]
    pub renderer: rustgis_map::Renderer,
    #[cfg_attr(feature = "schema", schemars(with = "crate::schema::Open"))]
    pub labels: rustgis_map::Labeling,
    #[serde(default)]
    pub transparency: f32,
    /// What it was read with other than saved, to be said where it was read; none for a style not
    /// read from a file. Not part of the style: two styles alike but for it are equal.
    #[serde(skip)]
    pub levels_unread: rustgis_map::fills::Unread,
    /// Runtime counts of repaired renderer strokes; excluded from saved styles and equality.
    #[serde(skip)]
    pub stroke_repairs: rustgis_map::symbology::StrokeRepairs,
}

impl StyleItem {
    /// Clears transient renderer repairs once an imported style has reported them.
    pub(crate) fn clear_read_counts(&mut self) {
        self.levels_unread = Default::default();
        self.stroke_repairs = Default::default();
    }
}

impl PartialEq for StyleItem {
    fn eq(&self, other: &Self) -> bool {
        let Self { name, geometry, renderer, labels, transparency, levels_unread: _, stroke_repairs: _ } = self;
        *name == other.name
            && *geometry == other.geometry
            && *renderer == other.renderer
            && *labels == other.labels
            && *transparency == other.transparency
    }
}

impl Serialize for StyleItem {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        StyleItem::serialize(self, s)
    }
}

impl<'de> Deserialize<'de> for StyleItem {
    /// Read as saved, keeping the count of its own levels read as other than saved.
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let ((read, strokes), n) =
            rustgis_map::fills::counted(|| rustgis_map::symbology::counted_stroke_repairs(|| StyleItem::deserialize(d)));
        let mut item = read?;
        item.levels_unread = n;
        item.stroke_repairs = strokes;
        Ok(item)
    }
}

/// A task: steps that each run a command, in order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Task {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub steps: Vec<TaskStep>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct TaskStep {
    pub title: String,
    #[serde(default)]
    pub instructions: String,
    pub command: String,
    #[serde(default)]
    pub params: serde_json::Value,
}

fn format() -> u32 {
    FORMAT
}

/// Every project serialization, including templates and packages, describes the current
/// writer's payload rather than retaining the version of the file originally opened.
fn write_format<S: serde::Serializer>(_: &u32, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_u32(FORMAT)
}

impl Default for Project {
    fn default() -> Self {
        Project::new("Untitled")
    }
}

/// Resolve linked files and explicitly relative provenance against their containing document.
pub(crate) fn resolve_file_paths<'a>(dir: &str, paths: impl IntoIterator<Item = (&'a mut String, bool)>) {
    for (p, record) in paths {
        if (!record || ["./", "../", ".\\", "..\\"].iter().any(|prefix| p.starts_with(prefix)))
            && rustgis_map::paths::is_project_relative(p)
            && let Some(full) = rustgis_map::paths::resolve(dir, p)
        {
            *p = full;
        }
    }
}

/// Whether `path` is a plain `http://` or `https://` address: not a login or S3 wrapper, which a
/// raster layer downloads whole.
fn plain_web_address(path: &str) -> bool {
    let scheme = path.get(..8).map(str::to_ascii_lowercase).unwrap_or_default();
    scheme.starts_with("https://") || scheme.starts_with("http://")
}

/// Read only compatibility metadata before interpreting any saved payload.
#[derive(Deserialize)]
struct FileFormat {
    #[serde(default)]
    format: u64,
    #[serde(default)]
    requires: Requires,
}

/// What a document's `requires` holds, read without keeping anything else: the names it lists
/// (at most [`MAX_REQUIRES`]), or that it lists more, or something that isn't a list of names.
#[derive(Debug, Default)]
enum Requires {
    #[default]
    Nothing,
    Names(Vec<String>),
    TooMany,
    NotNames,
}

impl Requires {
    fn has(&self, capability: &str) -> bool {
        matches!(self, Requires::Names(names) if names.iter().any(|n| n == capability))
    }
}

impl<'de> Deserialize<'de> for Requires {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(RequiresVisitor)
    }
}

/// One entry of `requires`: a name, or anything else, skipped without being kept.
enum RequiredName {
    Name(String),
    Other,
}

impl<'de> Deserialize<'de> for RequiredName {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(RequiredNameVisitor)
    }
}

/// Skips the rest of a list without keeping any of it.
fn skip_seq<'de, A: serde::de::SeqAccess<'de>>(mut seq: A) -> Result<(), A::Error> {
    while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
    Ok(())
}

/// Skips the rest of an object without keeping any of it.
fn skip_map<'de, A: serde::de::MapAccess<'de>>(mut map: A) -> Result<(), A::Error> {
    while map.next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?.is_some() {}
    Ok(())
}

/// Implements the visitor methods for the JSON values that are neither a list nor a name: each
/// gives `$other`.
macro_rules! other_values {
    ($other:expr) => {
        fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> {
            Ok($other)
        }
        fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> {
            Ok($other)
        }
        fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Self::Value, E> {
            Ok($other)
        }
        fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> {
            Ok($other)
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
            skip_map(map)?;
            Ok($other)
        }
    };
}

struct RequiredNameVisitor;

impl<'de> serde::de::Visitor<'de> for RequiredNameVisitor {
    type Value = RequiredName;
    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a capability name")
    }
    fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
        // A long name keeps its first bytes (on a character's boundary) and `…` for the refusal;
        // longer than any known name (held by the assertion above), it can't be taken for one.
        if v.len() > MAX_CAPABILITY_BYTES {
            let mut end = MAX_CAPABILITY_BYTES;
            while !v.is_char_boundary(end) {
                end -= 1;
            }
            Ok(RequiredName::Name(format!("{}…", v.get(..end).unwrap_or_default())))
        } else {
            Ok(RequiredName::Name(v.to_string()))
        }
    }
    fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
        Ok(RequiredName::Other)
    }
    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, seq: A) -> Result<Self::Value, A::Error> {
        skip_seq(seq)?;
        Ok(RequiredName::Other)
    }
    other_values!(RequiredName::Other);
}

struct RequiresVisitor;

impl<'de> serde::de::Visitor<'de> for RequiresVisitor {
    type Value = Requires;
    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a list of capability names")
    }
    fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
        Ok(Requires::Nothing)
    }
    fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Self::Value, E> {
        Ok(Requires::NotNames)
    }
    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut names = Vec::new();
        loop {
            if names.len() >= MAX_REQUIRES {
                // One more entry is one too many; the rest is skipped unread.
                if seq.next_element::<serde::de::IgnoredAny>()?.is_some() {
                    skip_seq(seq)?;
                    return Ok(Requires::TooMany);
                }
                return Ok(Requires::Names(names));
            }
            match seq.next_element::<RequiredName>()? {
                None => return Ok(Requires::Names(names)),
                Some(RequiredName::Name(n)) => names.push(n),
                // Not a list of names, whatever else it holds: the rest is skipped unread.
                Some(RequiredName::Other) => {
                    skip_seq(seq)?;
                    return Ok(Requires::NotNames);
                }
            }
        }
    }
    other_values!(Requires::NotNames);
}

/// The capabilities a document requires that this RustGIS doesn't know, each once, or why its
/// `requires` can't be read (`open`: what that refusal says to update RustGIS for).
fn unknown_capabilities(requires: &Requires, kind: &str, open: &str) -> Result<Vec<String>, String> {
    let names = match requires {
        Requires::Nothing => return Ok(Vec::new()),
        Requires::Names(names) => names,
        Requires::TooMany => {
            return Err(format!(
                "this {kind} lists more than {MAX_REQUIRES} things it needs (`requires`), more than this RustGIS reads. It may be damaged, or from a newer RustGIS: update RustGIS to {open} it."
            ));
        }
        Requires::NotNames => {
            return Err(format!(
                "this {kind} lists what it needs (`requires`) as something other than names, so this RustGIS can't tell whether it reads it. It may be damaged, or from a newer RustGIS: update RustGIS to {open} it."
            ));
        }
    };
    let mut unknown: Vec<String> = Vec::new();
    for name in names {
        if !CAPABILITIES.contains(&name.as_str()) && !unknown.contains(name) {
            unknown.push(name.clone());
        }
    }
    Ok(unknown)
}

/// A capability name as a refusal says it: line breaks, other control characters and the
/// characters that reorder text as spaces, and `(unnamed)` for one with nothing else.
fn capability_said(name: &str) -> String {
    let shown: String = name.chars().map(rustgis_data::io::dbf_notice_char).collect();
    let shown = shown.trim();
    if shown.is_empty() { "(unnamed)".to_string() } else { shown.to_string() }
}

/// Whether a saved document's text, read for its format, is one to keep as written rather than
/// rewrite through RustGIS's types. For a kind whose reader looks at `requires` and reads format 2
/// (`reads_format_2`: projects and maps): of a format past [`READ_FORMAT`], or requiring anything,
/// as the typed copy wouldn't keep the list, even of capabilities it knows. For the others (tasks,
/// presentations, notebooks, models): of a format past [`FORMAT`], which the reader refuses; a
/// task's and a model's cleaned copy keeps `requires` itself (`roles::task_document`,
/// `roles::model_document`). A list (a legacy style file), or text whose `format` isn't a number,
/// isn't one.
pub(crate) fn kept_as_written(text: &str, reads_format_2: bool) -> bool {
    if text.trim_start().starts_with('[') {
        return false;
    }
    serde_json::from_str::<FileFormat>(text).is_ok_and(|h| {
        let requires_nothing = match &h.requires {
            Requires::Nothing => true,
            Requires::Names(names) => names.is_empty(),
            Requires::TooMany | Requires::NotNames => false,
        };
        if reads_format_2 { h.format > u64::from(READ_FORMAT) || !requires_nothing } else { h.format > u64::from(FORMAT) }
    })
}

/// Refuse future document formats before typed deserialization or normalization. Missing
/// metadata is legacy content; arrays include legacy style files. Up to [`READ_FORMAT`] is read,
/// unless the document requires a capability this RustGIS doesn't know: that refusal names them.
/// A change an older reader would lose names a capability in `requires` (see [`CAPABILITIES`]).
pub(crate) fn check_format(text: &str, kind: &str) -> Result<(), String> {
    text_requires(text, kind).map(|_| ())
}

/// Clears `source.table` on GeoParquet layers. A caller does this only for a file whose `requires`
/// lacks [`PARQUET_GEOMETRY_COLUMN`]: saved before it, a file could hold an unused value there
/// while the main column was read.
pub(crate) fn clear_legacy_parquet_tables<'a>(layers: impl IntoIterator<Item = &'a mut rustgis_map::Layer>) {
    for layer in layers {
        if let Some(source) = &mut layer.source
            && source.path.as_deref().or(source.file_name.as_deref()).is_some_and(crate::cmd::layer::is_parquet_name)
        {
            source.table = None;
        }
    }
}

/// Whether a document this version reads lists `capability` in its `requires`.
pub(crate) fn requires(text: &str, kind: &str, capability: &str) -> Result<bool, String> {
    text_requires(text, kind).map(|requires| requires.has(capability))
}

fn text_requires(text: &str, kind: &str) -> Result<Requires, String> {
    check_header(text.len() as u64, kind, || Ok((!text.trim_start().starts_with('[')).then(|| serde_json::from_str(text))))
}

/// [`check_format`] for a document of `len` bytes, checking the size limit before calling
/// `read_header` to read its header (`None` for a list, a legacy style file).
fn check_header(
    len: u64,
    kind: &str,
    read_header: impl FnOnce() -> Result<Option<Result<FileFormat, serde_json::Error>>, String>,
) -> Result<Requires, String> {
    let max = max_bytes();
    if len > max {
        return Err(format!("the {kind} file is too large (maximum {})", limit_said(max)));
    }
    let Some(header) = read_header()? else {
        return Ok(Requires::Nothing);
    };
    let header = header.map_err(|e| format!("not a RustGIS {kind}: {e}"))?;
    if header.format > u64::from(READ_FORMAT) {
        let detail = format!("this {kind} was saved by a newer RustGIS (format {}). Update RustGIS to open it.", header.format);
        return Err(rustgis_data::error::ErrorCode::UnsupportedDocumentVersion.message(detail));
    }
    requires_known(&header.requires, kind, "open")?;
    Ok(header.requires)
}

/// Refuse a document whose `requires` (`None` when it has none) lists a capability this RustGIS
/// doesn't know, naming them, as [`check_format`] does: for files read as JSON values, such as
/// models and web tools. `open` is what the refusal says to update RustGIS for ("import").
pub(crate) fn check_requires(requires: Option<&serde_json::Value>, kind: &str, open: &str) -> Result<(), String> {
    let requires = match requires {
        None => Requires::Nothing,
        Some(v) => Requires::deserialize(v).map_err(|e| format!("not a RustGIS {kind}: {e}"))?,
    };
    requires_known(&requires, kind, open)
}

/// Refuse what `requires` lists that this RustGIS doesn't know, each name said once.
fn requires_known(requires: &Requires, kind: &str, open: &str) -> Result<(), String> {
    let unknown = unknown_capabilities(requires, kind, open)?;
    if !unknown.is_empty() {
        let mut said: Vec<String> = Vec::new();
        for name in unknown.iter().map(|n| capability_said(n)) {
            if !said.contains(&name) {
                said.push(name);
            }
        }
        return Err(format!("this {kind} needs what this RustGIS can't read: {}. Update RustGIS to {open} it.", crate::names_said(&said)));
    }
    Ok(())
}

impl Project {
    /// Identifies the saved graph across layer renames. Models loaded from
    /// disk start at zero. A new save, including one after Undo, gets a fresh id.
    pub fn model_revision(&self, name: &str) -> u64 {
        self.model_revisions.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map_or(0, |(_, revision)| *revision)
    }

    pub(crate) fn record_model_save(&mut self, old: &str, name: &str) {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        self.model_revisions.retain(|(n, _)| !n.eq_ignore_ascii_case(old));
        self.model_revisions.push((name.to_owned(), NEXT.fetch_add(1, Ordering::Relaxed)));
    }

    fn file_paths_mut(&mut self) -> Vec<(&mut String, bool)> {
        let mut paths = Vec::new();
        for map in &mut self.maps {
            paths.extend(map.file_paths_mut());
        }
        for area in &mut self.offline_areas {
            paths.extend(area.data.file_paths_mut());
        }
        for table in &mut self.tables {
            if let Some(p) = &mut table.dataset.source
                && rustgis_map::paths::is_local(p)
            {
                paths.push((p, true));
            }
        }
        paths
    }

    fn resolve_paths(&mut self, dir: &str) {
        resolve_file_paths(dir, self.file_paths_mut());
    }

    pub fn new(name: impl Into<String>) -> Self {
        Project {
            first_layer: FirstLayerSeen::default(),
            removed_shared: Vec::new(),
            read_notices: Vec::new(),
            styles_unread: 0,
            unread_rasters: Tally::default(),
            converted_tile_settings: Tally::default(),
            halos_unread: Vec::new(),
            turns_dropped: Vec::new(),
            format: FORMAT,
            name: name.into(),
            origin_id: String::new(),
            field_origin: None,
            given: None,
            maps: vec![Map::new("Map")],
            active_map: 0,
            tables: Vec::new(),
            next_table_id: 1,
            gp_history: Vec::new(),
            layouts: Vec::new(),
            open_layout: None,
            folders: Vec::new(),
            styles: Vec::new(),
            ramps: Vec::new(),
            tasks: Vec::new(),
            gp_env: GpEnvironment::default(),
            models: Vec::new(),
            model_revisions: Vec::new(),
            workspaces: Vec::new(),
            link_views: false,
            thumbnail: None,
            jobs: Vec::new(),
            offline_areas: Vec::new(),
            reports: Vec::new(),
            presentations: Vec::new(),
            notebooks: Vec::new(),
            dl_models: Vec::new(),
            shared: Vec::new(),
            data_stores: Vec::new(),
            coordinate_system: None,
            // A new project takes its system from the first layer added, so a layer stored in a
            // projected system is drawn as it is stored, without a Web Mercator copy.
            crs_from_first_layer: true,
        }
    }

    /// Every map and offline snapshot's data addresses, followed by standalone tables' sources.
    pub fn addresses_mut(&mut self) -> Vec<&mut String> {
        let mut addresses = Vec::new();
        for map in &mut self.maps {
            addresses.extend(map.addresses_mut());
        }
        for area in &mut self.offline_areas {
            addresses.extend(area.data.addresses_mut());
        }
        for table in &mut self.tables {
            if let Some(source) = &mut table.dataset.source {
                addresses.push(source);
            }
        }
        addresses
    }

    /// The strings of recorded command parameters (geoprocessing history, tasks and models). They
    /// are not layer addresses, and only login bindings are taken from them when saving or opening.
    pub(crate) fn recorded_mut(&mut self) -> Vec<&mut String> {
        let mut addresses = Vec::new();
        for record in &mut self.gp_history {
            recorded_addresses(&mut record.params, &mut addresses);
            if let Some((_, params)) = &mut record.command {
                recorded_addresses(params, &mut addresses);
            }
        }
        for task in &mut self.tasks {
            for step in &mut task.steps {
                recorded_addresses(&mut step.params, &mut addresses);
            }
        }
        for model in &mut self.models {
            for step in &mut model.steps {
                recorded_addresses(&mut step.params, &mut addresses);
            }
            if let Some(graph) = &mut model.graph {
                for node in &mut graph.nodes {
                    recorded_addresses(&mut node.params, &mut addresses);
                    // node.layer selects a name, including names that resemble runtime URLs.
                }
            }
        }
        addresses
    }

    /// Runtime bindings that this output cannot restore: peer receivers never share a login;
    /// explicit files can resolve layers and tile owners with a recorded saved connection.
    pub(crate) fn bound_address_losses(&self, include_recorded: bool) -> usize {
        let only_bound = |a: &str| {
            without_login_binding(a)
                .is_some_and(|public| matches!(crate::durable::public_address(&public), crate::durable::Kept::Unchanged))
        };
        let mut n = 0usize;
        for map in self.maps.iter().chain(self.offline_areas.iter().map(|area| &area.data)) {
            let mut layers = std::collections::BTreeSet::new();
            let mut tiles = std::collections::BTreeSet::new();
            for slot in map.slots().into_iter().filter(|slot| slot.address && only_bound(slot.value)) {
                match slot.at {
                    rustgis_map::SlotPos::Layer { layer, .. } => {
                        if map.layers.get(layer).is_some_and(|l| include_recorded || l.connection.is_empty()) {
                            layers.insert(layer);
                        }
                    }
                    rustgis_map::SlotPos::Tile { tile, .. } => {
                        if map.tiles.get(tile).is_some_and(|t| include_recorded || t.connection.is_empty()) {
                            tiles.insert(tile);
                        }
                    }
                    rustgis_map::SlotPos::Group { .. } | rustgis_map::SlotPos::Terrain => n = n.saturating_add(1),
                }
            }
            n = n.saturating_add(layers.len()).saturating_add(tiles.len());
        }
        n.saturating_add(self.tables.iter().filter(|table| table.source.as_deref().is_some_and(only_bound)).count())
    }

    /// The standalone table of an id.
    pub fn table(&self, id: u32) -> Option<&Table> {
        self.tables.iter().find(|t| t.id == id)
    }

    /// An id no table has, for the next one.
    fn new_table_id(&mut self) -> u32 {
        let mut id = self.next_table_id.max(1);
        while self.tables.iter().any(|t| t.id == id) {
            id = id.wrapping_add(1).max(1);
        }
        self.next_table_id = id.wrapping_add(1).max(1);
        id
    }

    /// Keeps the ids given in another state of the project from being given again in this one,
    /// which takes its place (undo, redo): the counter never goes back.
    pub(crate) fn keep_table_ids(&mut self, other: &Project) {
        self.next_table_id = self.next_table_id.max(other.next_table_id);
    }

    /// Keeps the next layer id of each map published to GeoLens, from another state of the
    /// project, in this one, which takes its place (undo, redo, a failed command): it only goes up,
    /// so a layer added after an Undo never takes the id of one undone, which the map's item may still name.
    pub(crate) fn keep_layer_ids(&mut self, other: &Project) {
        let published = |name: &str| {
            other.shared.iter().any(|i| i.kind == crate::cmd::geolens::MAP_KIND && i.remote.as_ref().is_some_and(|r| r.map == name))
        };
        for m in &mut self.maps {
            if let Some(was) = other.maps.iter().find(|o| o.instance_id() == m.instance_id() && published(&o.name)) {
                m.keep_layer_ids(was);
            }
        }
    }

    /// Keeps the ids field packages hold, recorded in another state of the project, in this one,
    /// which takes its place (undo, redo): each offline area's ([`OfflineArea::ids`], by area id)
    /// and the field project's own ([`FieldOrigin::ids`], for the same package) only go up. A
    /// package sent goes on holding its ids whatever is undone at home.
    pub(crate) fn keep_field_ids(&mut self, other: &Project) {
        let up = |into: &mut std::collections::BTreeMap<u32, u64>, from: &std::collections::BTreeMap<u32, u64>| {
            for (layer, id) in from {
                let held = into.entry(*layer).or_insert(0);
                *held = (*held).max(*id);
            }
        };
        for area in self.offline_areas.iter_mut().filter(|a| !a.id.is_empty()) {
            if let Some(was) = other.offline_areas.iter().find(|o| o.id == area.id) {
                up(&mut area.ids, &was.ids);
            }
        }
        if let (Some(origin), Some(was)) = (self.field_origin.as_mut(), other.field_origin.as_ref())
            && !origin.package.is_empty()
            && origin.package == was.package
        {
            up(&mut origin.ids, &was.ids);
        }
    }

    /// Adds a standalone table, and returns the id it got.
    pub fn add_table(&mut self, dataset: Dataset) -> u32 {
        let id = self.new_table_id();
        self.tables.push(Table::new(id, dataset));
        id
    }

    /// Adds a tool's output table in place of the tables of its name, as running the tool again
    /// replaces its result: the first keeps its id, so an open view stays on it, but the fresh
    /// runtime identity invalidates drafts that belonged to the previous contents.
    pub fn put_table(&mut self, dataset: Dataset) -> u32 {
        let id = match self.tables.iter().find(|t| t.name == dataset.name) {
            Some(t) => t.id,
            None => self.new_table_id(),
        };
        self.tables.retain(|t| t.name != dataset.name);
        self.tables.push(Table::new(id, dataset));
        id
    }

    /// Takes the notices of what reading the project changed, keeping those of the parts given
    /// (an import says only what it takes); the rest are dropped.
    pub(crate) fn take_read_notices(&mut self, parts: &[ReadPart]) -> Vec<ReadNotice> {
        let mut notices: Vec<ReadNotice> =
            std::mem::take(&mut self.read_notices).into_iter().filter(|(part, _)| parts.contains(part)).map(|(_, n)| n).collect();
        let unread_rasters = std::mem::take(&mut self.unread_rasters);
        if parts.contains(&ReadPart::Maps) {
            notices.extend(unread_rasters.raster_read_warning());
        }
        if parts.contains(&ReadPart::AreaExpressions)
            && let Some(message) = crate::cmd::design::display_area_messages(self.maps.iter().flat_map(|map| map.layers.iter()))
        {
            notices.push(message.into());
        }
        if parts.contains(&ReadPart::Maps) {
            // Offline snapshots are saved with the project too.
            let layers = self.maps.iter().chain(self.offline_areas.iter().map(|a| &a.data)).flat_map(|map| map.layers.iter());
            notices.extend(
                picture_notices(layers.clone(), self.styles.iter().map(|s| (s.name.as_str(), &s.renderer)))
                    .into_iter()
                    .map(ReadNotice::from),
            );
            for (code, text) in crate::style_read_notices(layers.clone(), &self.styles) {
                notices.push(ReadNotice::loss(code, text));
            }
            if let Some((code, text)) = crate::vertical_unread_notice(layers.clone().map(|l| (l.name.as_str(), &l.dataset))) {
                notices.push(ReadNotice::loss(code, text));
            }
            if let Some((code, text)) = crate::attention::exclusions::read_notices(layers) {
                notices.push(ReadNotice::loss(code, text));
            }
            // Said once.
            let layers =
                self.maps.iter_mut().chain(self.offline_areas.iter_mut().map(|a| &mut a.data)).flat_map(|map| map.layers.iter_mut());
            layers.for_each(rustgis_map::Layer::clear_read_counts);
            self.styles.iter_mut().for_each(crate::project::StyleItem::clear_read_counts);
        }
        notices
    }

    /// Repairs invariants after loading (at least one map; a valid active index). Returns a
    /// notice for each kind of change that removed, cut or renamed something, for the session
    /// to show.
    #[must_use]
    pub fn normalize(&mut self) -> Vec<String> {
        self.normalize_text().into_iter().map(|n| n.english()).collect()
    }

    /// The same repairs with deferred translation for session-owned interface notices.
    pub(crate) fn normalize_text(&mut self) -> Vec<ReadNotice> {
        let mut notices: Vec<ReadNotice> =
            self.repair(false, "while checking the project", false, false, true).into_iter().map(|(_, n)| n).collect();
        notices.extend(std::mem::take(&mut self.unread_rasters).raster_read_warning());
        notices
    }

    /// [`Project::normalize_text`] after something was added to the project, its notices saying
    /// `when` the repairs were made ("while importing the map"). Existing offline snapshots are
    /// left untouched so an item import does not report repairs on unrelated snapshots.
    /// With `defer_databases`, its saved database layers are left for a window to open off the
    /// frame (`connection_logins::resolve_project`).
    pub(crate) fn normalize_after(&mut self, when: &'static str, defer_databases: bool) -> Vec<ReadNotice> {
        let mut notices: Vec<ReadNotice> = self.repair(false, when, false, defer_databases, false).into_iter().map(|(_, n)| n).collect();
        // Only an open counts these with reads of its own; here they are said with the rest.
        notices.extend(std::mem::take(&mut self.unread_rasters).raster_read_warning());
        notices
    }

    /// [`Project::normalize`] for a project read from its file, which also opens its plain COG
    /// tile layers (a project saved before GeoTIFFs read in place were raster layers, or with
    /// those `map.addTiles` adds) as raster layers read in place: as the project opens only. A
    /// later repair (a layer file added, maps imported) leaves a tile layer added this session
    /// as it is. Returns a notice for each kind of change that removed, cut or renamed
    /// something, and one for the presentation pages whose map the project doesn't have, each
    /// with the part of the project it is about.
    pub(crate) fn normalize_opened(&mut self, defer_point_clouds: bool) -> Vec<(ReadPart, ReadNotice)> {
        let mut notices = self.repair(true, "while opening the project", defer_point_clouds, defer_point_clouds, true);
        let ignored = self.maps.iter().flat_map(|m| &m.tiles).filter_map(crate::cmd::tiles::ignored_tms);
        notices.extend(ignored.map(|text| (ReadPart::Maps, text.into())));
        // Frames centred where their map's projection can't show the centre (a pole on Web
        // Mercator) are drawn centred elsewhere: one counted notice for them all, as
        // `layout.import` says it (#2684). Said as the project opens only, not on each later
        // repair (a map imported, a layer file added), which leaves the layouts as they were.
        if let Some(said) = crate::cmd::layout::unplaced_in_layouts(&self.layouts, &self.maps, None) {
            notices.push((ReadPart::Layouts, said.into()));
        }
        // Pages naming a map the project doesn't have are drawn over the active map (#3191).
        use crate::cmd::presentation::{PagesOf, pages_without_their_map};
        notices.extend(pages_without_their_map(self, PagesOf::All).map(|notice| (ReadPart::Items, notice.into())));
        notices
    }

    /// Reports removed or shortened content, renamed items and repaired group display settings
    /// with their affected part, each saying `when` it was made. Table ids absent from older
    /// formats are filled in for compatibility. The saved point clouds and database layers it is
    /// told to defer are left for a window to open off the frame, and with the point clouds, the
    /// rasters read from their files (or from the project) and the GDAL layers and DuckDB tables
    /// whose conversion is gone or not kept.
    fn repair(
        &mut self,
        opened: bool,
        when: &'static str,
        defer_point_clouds: bool,
        defer_databases: bool,
        include_offline: bool,
    ) -> Vec<(ReadPart, ReadNotice)> {
        if self.maps.is_empty() {
            self.maps.push(Map::new("Map"));
        }
        if self.active_map >= self.maps.len() {
            self.active_map = 0;
        }
        // Tables from before they had ids (0), or with an id repeated by a hand edit, get new
        // ones; the others keep theirs, which commands and views may hold. The new ones come
        // after every id given so far, so none is that of a table removed earlier.
        let mut ids = std::collections::HashSet::new();
        let stale: Vec<usize> = self.tables.iter().enumerate().filter(|(_, t)| t.id == 0 || !ids.insert(t.id)).map(|(i, _)| i).collect();
        let top = self.tables.iter().map(|t| t.id).max().unwrap_or(0);
        let mut next = self.next_table_id.max(top.wrapping_add(1)).max(1);
        for i in stale {
            while !ids.insert(next) {
                next = next.wrapping_add(1).max(1);
            }
            if let Some(t) = self.tables.get_mut(i) {
                t.id = next;
            }
        }
        let top = self.tables.iter().map(|t| t.id).max().unwrap_or(0);
        self.next_table_id = self.next_table_id.max(top.wrapping_add(1)).max(1);
        let layouts_dropped = self.layouts.len().saturating_sub(MAX_LAYOUTS);
        self.layouts.truncate(MAX_LAYOUTS);
        let mut repairs = Vec::new();
        for l in &mut self.layouts {
            let r = l.clamp();
            self.styles_unread = self.styles_unread.saturating_add(r.styles_unread);
            if r.halos_unread > 0 {
                self.halos_unread.push((l.name.clone(), r.halos_unread));
            }
            if r.turns_dropped > 0 {
                self.turns_dropped.push((l.name.clone(), r.turns_dropped));
            }
            if !r.is_empty() {
                repairs.push((l.name.clone(), r));
            }
        }
        let mut added_fields: Vec<String> = Vec::new();
        let mut notices: Vec<(ReadPart, ReadNotice)> = layout_notices(&self.name, when, layouts_dropped, &repairs)
            .into_iter()
            .map(|(code, text)| (ReadPart::Layouts, ReadNotice::loss(code, text)))
            .collect();
        let mut done = Repaired { tile_settings: std::mem::take(&mut self.converted_tile_settings), ..Repaired::default() };
        let (mut unread_rasters, mut unread_vectors, mut unread_tiles) = (Tally::default(), Tally::default(), Tally::default());
        // Files skip the commands' limits, and notebooks and presentations are found (and
        // notebooks trusted) by name, so names are made unique.
        for (what, len) in [
            ("report(s)", self.reports.len()),
            ("presentation(s)", self.presentations.len()),
            ("notebook(s)", self.notebooks.len()),
            ("deep-learning model(s)", self.dl_models.len()),
            ("data store(s)", self.data_stores.len()),
            ("color ramp(s)", self.ramps.len()),
        ] {
            done.over_limit.add_kind(len.saturating_sub(MAX_ITEMS), what);
        }
        self.reports.truncate(MAX_ITEMS);
        self.presentations.truncate(MAX_ITEMS);
        self.notebooks.truncate(MAX_ITEMS);
        self.dl_models.truncate(MAX_ITEMS);
        self.dl_models.retain(|m| {
            let valid = m.model.validate().is_ok();
            if !valid {
                done.models_removed.add(1, &m.name);
            }
            valid
        });
        // Counted as removed, not as past the limit: items on a server all stay.
        let shared = self.shared.len();
        crate::cmd::sharing::keep_within_limit(&mut self.shared);
        done.over_limit.add_kind(shared - self.shared.len(), "shared item(s)");
        self.data_stores.truncate(MAX_ITEMS);
        for r in &mut self.reports {
            let repairs = r.clamp();
            done.content(repairs, &r.name);
        }
        for p in &mut self.presentations {
            let repairs = p.clamp();
            done.content(repairs, &p.name);
        }
        for nb in &mut self.notebooks {
            let repairs = nb.clamp();
            done.content(repairs, &nb.name);
        }
        done.renamed.add_kind(unique_names(self.presentations.iter_mut().map(|p| &mut p.name)), "presentation(s)");
        done.renamed.add_kind(unique_names(self.notebooks.iter_mut().map(|nb| &mut nb.name)), "notebook(s)");
        done.renamed.add_kind(unique_names(self.dl_models.iter_mut().map(|m| &mut m.name)), "deep-learning model(s)");
        // Custom ramps are found by name, before them the built-in schemes: a hand edit's repeated
        // or built-in name gets a suffix, so every ramp stays reachable.
        self.ramps.truncate(MAX_ITEMS);
        for r in &mut self.ramps {
            if rustgis_map::Ramp::from_name(r.name()).is_some() {
                done.ramps_suffixed.add(1, r.name());
                r.name_mut().push_str(" (custom)");
            }
        }
        done.renamed.add_kind(unique_names(self.ramps.iter_mut().map(|r| r.name_mut())), "color ramp(s)");
        // Saved database layers opened here open side by side, each database's together, before
        // each layer below takes what landed: one after another, each waits for its server's
        // replies in turn.
        #[cfg(not(target_arch = "wasm32"))]
        if !defer_databases {
            open_databases_in_place(&mut self.maps);
        }
        for m in &mut self.maps {
            // Groups from project files must stay shallow, bounded and unambiguous. Children
            // refer to existing ordinary layers; no layer belongs to two groups.
            let groups_before = m.service_groups.len() + m.groups.len();
            let (mut members_removed, mut names_cut) = (0usize, 0usize);
            m.service_groups.truncate(2000);
            let layer_ids: std::collections::HashSet<u32> = m.layers.iter().map(|l| l.id).collect();
            let mut ids = layer_ids.clone();
            let mut children = std::collections::HashSet::new();
            m.service_groups.retain_mut(|g| {
                if g.id == 0 || g.url.len() > 8192 || !ids.insert(g.id) {
                    return false;
                }
                names_cut += usize::from(g.name.chars().nth(200).is_some());
                g.name = g.name.chars().take(200).collect();
                let members = g.children.len();
                g.children.truncate(2000);
                g.children.retain(|c| layer_ids.contains(&c.layer) && children.insert(c.layer));
                members_removed += members - g.children.len();
                true
            });
            // Layer groups likewise: ids of their own, children that exist and are in no other
            // group, numbers in range, parents that exist without a loop or too many levels;
            // each group's layers kept together in the drawing order.
            m.groups.truncate(rustgis_map::MAX_GROUPS);
            m.groups.retain_mut(|g| {
                if g.id == 0 || !ids.insert(g.id) {
                    return false;
                }
                names_cut += usize::from(g.name.chars().nth(200).is_some());
                g.name = g.name.chars().take(200).collect();
                let (transparency, min_scale, max_scale) = (g.transparency, g.min_scale, g.max_scale);
                g.transparency = if g.transparency.is_finite() { g.transparency.clamp(0.0, 100.0) } else { 0.0 };
                g.min_scale = g.min_scale.filter(|v| v.is_finite() && *v > 0.0);
                g.max_scale = g.max_scale.filter(|v| v.is_finite() && *v > 0.0);
                done.group_settings.add(
                    usize::from(transparency != g.transparency)
                        + usize::from(min_scale != g.min_scale)
                        + usize::from(max_scale != g.max_scale),
                    &m.name,
                );
                let members = g.children.len();
                g.children.retain(|c| layer_ids.contains(c) && children.insert(*c));
                members_removed += members - g.children.len();
                true
            });
            done.groups_removed.add(groups_before - m.service_groups.len() - m.groups.len(), &m.name);
            done.members_removed.add(members_removed, &m.name);
            done.group_names_cut.add(names_cut, &m.name);
            let tidy = m.tidy_groups();
            done.group_parents.add(tidy.parents, &m.name);
            done.group_anchors.add(tidy.anchors, &m.name);
            done.themes(m.repair_themes(), &m.name);
            // A projection this version can't use (a hand edit, or a newer file) falls back to
            // Web Mercator rather than being named while another is drawn.
            if let rustgis_map::Projection::Custom(code) = &m.projection
                && let Err(e) = rustgis_map::projection::Projector::new(code)
            {
                log::warn!("{}: {e}; using Web Mercator", m.name);
                done.projection_lost.add(1, &m.name);
                done.bookmarks_kept |= !m.bookmarks.is_empty();
                m.projection = rustgis_map::Projection::WebMercator;
                // The camera is in the lost projection's units: start from the whole world.
                m.camera = rustgis_map::Camera::world();
            }
            // A terrain water's glint and shore band from 0 to 1, as `map.terrain` checks them:
            // another value (a hand edit, or a newer file) is brought into that range, and said.
            if let Some(w) = m.view.terrain.as_mut().and_then(|t| t.water.as_mut()) {
                let g = w.glint;
                w.glint = if g.is_finite() { g.clamp(0.0, 1.0) } else { rustgis_map::view::WATER_GLINT };
                done.water_glint.add(usize::from(w.glint != g), &m.name);
                let d = w.shore;
                w.shore = if d.is_finite() { d.clamp(0.0, 1.0) } else { rustgis_map::view::WATER_SHORE };
                done.water_shore.add(usize::from(w.shore != d), &m.name);
            }
            m.camera.clamp();
            // The time slider's window and dated tile addresses, before the addresses are checked.
            m.apply_time();
            // Tile layers with an address that can't be fetched (a hand edit) are dropped.
            let mut kept_tiles = 0usize;
            m.tiles.retain_mut(|t| {
                // Keep unresolved relative files without checking them against the process folder.
                let unbound = if let Some(f) = t.local_file().filter(|f| rustgis_map::paths::is_project_relative(f)) {
                    let error = rustgis_map::paths::unknown_folder(f);
                    let is_new = t.error.as_ref() != Some(&error);
                    t.error = Some(error);
                    is_new
                } else {
                    false
                };
                match t.repair_counted() {
                    Ok(repairs) => {
                        let converted = opened && crate::cmd::tiles::cog_tile_is_raster(t);
                        if converted || kept_tiles < rustgis_map::tiles::MAX_TILE_LAYERS {
                            done.tile(repairs, &t.name);
                            // Count only retained tile links here: tiles past MAX_TILE_LAYERS are
                            // truncated below and reported by `tiles_over_limit`, matching the
                            // post-truncate missing-file check (#4792).
                            unread_tiles.add(usize::from(unbound), &t.name);
                        }
                        if !converted {
                            kept_tiles += 1;
                        }
                        true
                    }
                    Err(e) => {
                        log::warn!("{}: {e}", m.name);
                        done.tiles_removed.add(1, &t.name);
                        false
                    }
                }
            });
            // GeoTIFFs read in place are raster layers (a project from before saved tile layers),
            // so they don't count toward the tile layers kept. As the project opens only: a tile
            // layer added this session stays one until the project is opened again.
            if opened {
                let dropped = crate::cmd::tiles::cog_tiles_to_rasters(m, |text| notices.push((ReadPart::Maps, text.into())));
                done.theme_entries_removed.add(dropped, &m.name);
                // A raster layer whose path is a plain web address, from no saved connection, is
                // read in place, the one way such a path is read (a login or S3 wrapper is
                // downloaded whole, as is a connection's address, plain here until its login is
                // made again): one saved by an older RustGIS, which didn't know `in_place` (it
                // showed the layer as missing and saved it again without the key), reads in
                // place again here, losing a pending look at most.
                for l in &mut m.layers {
                    if l.connection.is_empty()
                        && let Some(rl) = &mut l.raster
                        && !rl.in_place
                        && rl.embedded.is_none()
                        && rl.path.as_deref().is_some_and(plain_web_address)
                    {
                        rl.in_place = true;
                    }
                }
            }
            done.tiles_over_limit.add(m.tiles.len().saturating_sub(rustgis_map::tiles::MAX_TILE_LAYERS), &m.name);
            m.tiles.truncate(rustgis_map::tiles::MAX_TILE_LAYERS);
            #[cfg(not(target_arch = "wasm32"))]
            for t in &mut m.tiles {
                if t.error.is_none()
                    && let Some(f) = t.archive_file()
                    && !Path::new(f.strip_prefix("file://").unwrap_or(f)).is_file()
                {
                    t.error = Some(format!("{f}: the file isn't there"));
                    unread_tiles.add(1, &t.name);
                }
            }
            for l in &mut m.layers {
                if let Some(z) = l.raster.as_mut().and_then(|r| r.time_zarr.as_mut()) {
                    z.repair();
                }
                let unresolved = l
                    .file_paths_mut()
                    .into_iter()
                    .find(|(p, record)| !record && rustgis_map::paths::is_project_relative(p))
                    .map(|(p, _)| p.clone());
                if let Some(p) = &unresolved {
                    let error = rustgis_map::paths::unknown_folder(p);
                    if let Some(rl) = &mut l.raster {
                        if !rl.reads_off_window() && rl.error.as_ref() != Some(&error) {
                            unread_rasters.add(1, &l.name);
                        }
                        rl.error = Some(error.clone());
                        rl.data = None;
                    }
                    if let Some(src) = &mut l.source {
                        src.error = Some(error);
                    }
                }
                // The raster reads as its layer does: the flag isn't saved with the raster, so it
                // is mirrored before any read below, not only for those read in place.
                if let Some(rl) = &mut l.raster {
                    rl.anonymous |= l.anonymous;
                }
                // Read in place, read together below. Those it defers with the point clouds, a window
                // reads off the frame once the project is in (`cmd::project`, #4383).
                let deferred = defer_point_clouds
                    && unresolved.is_none()
                    && l.raster.as_ref().is_some_and(|rl| raster_needs_read(rl) && defers_at_open(rl));
                // A large tiled GeoTIFF is found so here, on the thread that reads the project, as a
                // waited read finds it: the read after the project shows reads it in place.
                if deferred && let Some(rl) = &mut l.raster {
                    rl.tiled = rustgis_map::raster::reads_in_place_here(rl);
                }
                if let Some(rl) = &mut l.raster
                    && raster_needs_read(rl)
                    && unresolved.is_none()
                    && !deferred
                {
                    let previous_error = rl.error.clone();
                    if let Err(e) = rl.reload() {
                        log::warn!("{}: {e}", l.name);
                        // Imports repair the same raster again when installing its map.
                        // Off-window reads have their own notice when they land.
                        if !rl.reads_off_window() && previous_error.as_deref() != Some(e.as_str()) {
                            unread_rasters.add(1, &l.name);
                        }
                    }
                }
                // A streamed layer's features are read again from its source. One read from an S3
                // bucket waits for [`crate::s3_connections::resolve_project_s3`], which opens it
                // with the saved connection that is to read it (or, with none to choose, as
                // before): reading a project fetches nothing with another session's keys.
                if let Some(src) = &mut l.source {
                    l.dataset.windowed = true;
                    if !src.is_open()
                        && src.error.is_none()
                        && !src.path.as_deref().is_some_and(crate::s3_connections::is_s3_backed)
                        // A window opens these off the frame once the project is in
                        // (`connection_logins::resolve_project` for database layers), and makes
                        // a GDAL layer's or DuckDB table's conversion again there (#4605, #5113).
                        && !(defer_point_clouds && (src.reopens_point_cloud() || src.reconverts_at_open())
                            || defer_databases && crate::connections::defers_database(src))
                    {
                        match l.open_saved_source(defer_point_clouds) {
                            Ok(Some(note)) => added_fields.push(note.prefixed(&l.name).text.to_string()),
                            Ok(None) => {}
                            Err(e) => {
                                log::warn!("{}: {e}", l.name);
                                // The session already reports errors that name a local file.
                                if let Some(src) = l.source.as_mut().filter(|src| src.linked_file().is_none()) {
                                    unread_vectors.add(1, &l.name);
                                    // Said with the open: the session's pass has nothing more to say of it.
                                    if src.converted_from_address() {
                                        let _ = src.error_unsaid();
                                    }
                                }
                            }
                        }
                    }
                }
                l.normalize_selection();
                let fields = l.dataset.fields.len();
                // Rows are kept a value per column, the shorter padded with Null: a row loses what
                // it holds past the fields, not the padding.
                let extra = l.dataset.features.rows().filter(|f| f.values().skip(fields).any(|v| !v.is_null())).count();
                done.values_cut.add(extra, &l.name);
                l.dataset.features.fit_values(fields);
                l.touch_geometry();
            }
            read_in_place(m);
        }
        if include_offline {
            for area in &mut self.offline_areas {
                let tidy = area.data.tidy_groups();
                done.group_parents.add(tidy.parents, &area.data.name);
                done.group_anchors.add(tidy.anchors, &area.data.name);
                done.themes(area.data.repair_themes(), &area.data.name);
                for t in &mut area.data.tiles {
                    let settings = usize::try_from(std::mem::take(&mut t.unread)).unwrap_or(usize::MAX);
                    done.tile_settings.add(settings, &t.name);
                }
            }
        }
        self.unread_rasters.absorb(unread_rasters);
        let failed_reads = [
            unread_vectors
                .read_warning("1 vector layer could not be read: {layers}", "{n} vector layers could not be read: {layers}")
                .map(ReadNotice::in_needs_attention),
            unread_tiles
                .read_warning("1 tile layer's file could not be opened: {layers}", "{n} tile layers' files could not be opened: {layers}"),
        ];
        notices.extend(failed_reads.into_iter().flatten().map(|notice| (ReadPart::Maps, notice)));
        // One notice, however many layers gained fields: the first few of them by name.
        if !added_fields.is_empty() {
            let more = added_fields.len().saturating_sub(5);
            added_fields.truncate(5);
            let more = if more > 0 { format!("; and {more} more layer(s)") } else { String::new() };
            notices.push((ReadPart::Maps, format!("{}{more}", added_fields.join("; ")).into()));
        }
        notices.extend(done.notices(&self.name, when));
        // After the themes are repaired: a frame follows one its map has, or none (#4887).
        let settled = crate::cmd::themes::settle_frame_themes(self);
        notices.extend(settled.map(|text| (ReadPart::Layouts, ReadNotice::loss(LossCode::ChangedRepaired, text))));
        notices
    }

    /// The layout the project was saved with open, as a session opens it; an index the project
    /// has no layout for is the map view.
    pub(crate) fn saved_open_layout(&self) -> Option<usize> {
        self.open_layout.filter(|i| *i < self.layouts.len())
    }

    pub fn map(&self) -> &Map {
        // `normalize` guarantees a map; fall back to the first for safety.
        self.maps.get(self.active_map).or_else(|| self.maps.first()).unwrap_or_else(|| empty_map())
    }

    pub fn map_mut(&mut self) -> &mut Map {
        if self.maps.is_empty() {
            self.maps.push(Map::new("Map"));
        }
        let i = if self.active_map < self.maps.len() { self.active_map } else { 0 };
        self.active_map = i;
        &mut self.maps[i]
    }

    /// A consumed download cannot run again when an older undo snapshot is restored.
    pub(crate) fn discard_import_reservation(&mut self, token: &str) {
        for map in &mut self.maps {
            let removed: Vec<u32> =
                map.layers.iter().filter(|layer| layer.dataset.source.as_deref() == Some(token)).map(|layer| layer.id).collect();
            map.remove_layers(&removed);
            map.tiles.retain(|tile| tile.id != token);
        }
    }

    /// Runtime download reservations cannot be reopened; refuse snapshots until they finish.
    pub(crate) fn ensure_imports_complete(&self) -> Result<(), String> {
        for map in self.maps.iter().chain(self.offline_areas.iter().map(|area| &area.data)) {
            ensure_map_imports_complete(map)?;
        }
        Ok(())
    }

    /// Omits runtime-only reservations on an owned recovery or bridge draft.
    pub(crate) fn omit_pending_imports(&mut self) {
        // A recovery copy preserves completed work without persisting runtime-only reservations.
        for map in self.maps.iter_mut().chain(self.offline_areas.iter_mut().map(|area| &mut area.data)) {
            let pending: Vec<u32> = map
                .layers
                .iter()
                .filter(|layer| layer.dataset.source.as_deref().is_some_and(|source| source.starts_with("geolibre-pending:")))
                .map(|layer| layer.id)
                .collect();
            map.remove_layers(&pending);
            map.tiles.retain(|tile| !tile.id.starts_with("geolibre-pending:"));
        }
    }

    /// Writes controlled durable fields and relative paths in one guarded transaction. Live
    /// fields are restored on every return and native unwind; only explicit saves are remembered.
    pub fn saved_text(&mut self, dir: Option<&Path>) -> Result<(String, crate::durable::Report), String> {
        self.saved_with(dir, project_text)
    }

    /// [`Self::saved_text`] with the text made by `write`, for a save held to less than a project
    /// file may come to, such as a download.
    pub(crate) fn saved_with(
        &mut self,
        dir: Option<&Path>,
        write: impl FnOnce(&Project) -> Result<String, String>,
    ) -> Result<(String, crate::durable::Report), String> {
        self.ensure_imports_complete()?;
        let unrecorded = self.bound_address_losses(false);
        let (text, mut report) =
            crate::durable::output_remembered(self, dir.and_then(Path::to_str), |p| within_geometry_limit_to("save", || write(p))?)?;
        report.addresses = report.addresses.saturating_add(u32::try_from(unrecorded).unwrap_or(u32::MAX));
        Ok((text, report))
    }

    /// [`Self::saved_with`] for a save `write` makes straight to its file rather than as text:
    /// `write` gives what it made and the identity of the text it wrote
    /// ([`crate::durable::Identifying`]), which keeps the save's logins for when the file opens again.
    fn saved_streamed<R>(
        &mut self,
        dir: Option<&Path>,
        write: impl FnOnce(&Project) -> Result<(R, (usize, u64)), String>,
    ) -> Result<(R, crate::durable::Report), String> {
        self.ensure_imports_complete()?;
        let unrecorded = self.bound_address_losses(false);
        let (made, mut report) = crate::durable::output_remembered_identified(self, dir.and_then(Path::to_str), |p| {
            within_geometry_limit_to("save", || write(p))?
        })?;
        report.addresses = report.addresses.saturating_add(u32::try_from(unrecorded).unwrap_or(u32::MAX));
        Ok((made, report))
    }

    /// The recovery text alone, without its counted loss report.
    /// Recovery stores should use [`Self::recovery_text_with_report`] to retain its notices.
    pub fn recovery_text(self) -> Result<String, String> {
        self.recovery_text_with_report().map(|(text, _)| text)
    }

    /// The project as an autosaved recovery copy keeps it: its text without passwords, keys, tokens
    /// or signatures in layer addresses, from a copy of the project (autosave writes it off the
    /// interface thread). Unlike [`Self::saved_text`], local file paths stay as the open project
    /// holds them, absolute: the copy lives in the app's recovery folder and is opened from there,
    /// not from the project's folder. Nor is it remembered as a file this process wrote, so
    /// frequent copies can't push the user's own saves out of the snapshots that restore secrets.
    /// Runtime import reservations are omitted while completed work remains recoverable.
    /// Text too large to open again is refused. Returns the text and its counted output notices.
    pub fn recovery_text_with_report(mut self) -> Result<(String, crate::durable::Report), String> {
        self.omit_pending_imports();
        let unrecorded = self.bound_address_losses(false);
        // Refused as a recovery copy, not as a save, and never built past the limit.
        let (text, mut report) = crate::durable::output_owned(self, |p| {
            let max = max_bytes();
            within_geometry_limit_to("keep a recovery copy", || json_within(p, max))??
                .ok_or_else(|| format!("the project is too large to keep a recovery copy (maximum {})", limit_said(max)))
        })?;
        report.addresses = report.addresses.saturating_add(u32::try_from(unrecorded).unwrap_or(u32::MAX));
        Ok((text, report))
    }

    /// Writes checked durable text atomically and returns counted losses from the guarded output.
    /// The text is written as it is made, never held whole ([`write_json_within`]).
    pub fn save(&mut self, path: &Path) -> Result<crate::durable::Report, String> {
        let dir = std::path::absolute(path).ok().and_then(|p| p.parent().map(Path::to_path_buf));
        let max = max_bytes();
        let ((), stripped) = self.saved_streamed(dir.as_deref(), |p| {
            let id =
                rustgis_data::io::write_atomic_with(path, |out| write_json_within(p, out, max)).map_err(|e| save_error(&e, path, max))?;
            Ok(((), id))
        })?;
        Ok(stripped)
    }

    /// Hashes the bytes during the staged write, and takes the modification time from the file
    /// that was installed. The text is written as it is made, never held whole
    /// ([`write_json_within`]).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn save_stamped(
        &mut self,
        path: &Path,
    ) -> Result<(crate::durable::Report, Option<rustgis_data::provenance::FileStamp>), String> {
        let max = max_bytes();
        let mut hash = rustgis_data::provenance::FileHash::default();
        let (staged, report) = self.saved_streamed(path.parent(), |p| {
            rustgis_data::io::stage_streamed(path, |out| write_json_within(p, hash.track(out), max)).map_err(|e| save_error(&e, path, max))
        })?;
        let observed = staged.open_output().ok().and_then(|file| {
            let meta = file.metadata().ok()?;
            Some((file, hash.stamp(&meta)?))
        });
        staged.commit().map_err(|e| save_error(&e, path, max))?;
        let stamp = observed.and_then(|(file, stamp)| file.metadata().ok().filter(|meta| stamp.matches_metadata(meta)).map(|_| stamp));
        Ok((report, stamp))
    }

    /// Reads a project from its JSON text (a browser upload).
    pub fn from_json(text: &str) -> Result<Project, String> {
        Self::read_json(text, true, None, true, None, None, false, false).map(|(p, _)| p)
    }

    /// [`Project::from_json`] for a file whose addresses reach no wider than `reach`
    /// ([`crate::Session::file_reach`]), held so before anything it names is read.
    pub(crate) fn from_json_within(text: &str, reach: Reach, defer_point_clouds: bool) -> Result<(Project, Named), String> {
        Self::read_json(text, true, None, true, None, Some(reach), defer_point_clouds, false)
    }

    /// Reads imported JSON (including package contents) without restoring a saved file's secrets.
    /// A command reads through [`Project::from_import_json_within`], which holds what it names.
    #[cfg(test)]
    pub(crate) fn from_import_json(text: &str, dir: Option<&Path>) -> Result<Project, String> {
        Self::read_json(text, false, dir, true, None, None, false, false).map(|(p, _)| p)
    }

    /// Whether imported JSON reads as a project, refused as [`Project::from_import_json`] refuses
    /// it, without its repair: nothing it names is read.
    pub(crate) fn check_import_json(text: &str, dir: Option<&Path>) -> Result<(), String> {
        Self::read_json(text, false, dir, false, None, None, false, false).map(|_| ())
    }

    /// [`Project::from_import_json`] within `reach`, as [`Project::from_json_within`].
    pub(crate) fn from_import_json_within(
        text: &str,
        dir: Option<&Path>,
        reach: Reach,
        defer_point_clouds: bool,
    ) -> Result<(Project, Named), String> {
        Self::read_json(text, false, dir, true, None, Some(reach), defer_point_clouds, false)
    }

    /// [`Project::from_import_json_within`] for Import Styles, which takes label styles from the
    /// map layers alone: a project's saved styles aren't imported, so their losses aren't said.
    pub(crate) fn from_import_styles_json_within(
        text: &str,
        dir: Option<&Path>,
        reach: Reach,
        defer_point_clouds: bool,
    ) -> Result<(Project, Named), String> {
        Self::read_json(text, false, dir, true, None, Some(reach), defer_point_clouds, true)
    }

    /// Repairs only the maps the import will retain, so excluded maps produce no notices.
    #[cfg(test)]
    pub(crate) fn from_import_maps_json(text: &str, dir: Option<&Path>, limit: usize) -> Result<Project, String> {
        Self::read_json(text, false, dir, true, Some(limit), None, false, false).map(|(p, _)| p)
    }

    /// Repairs only the maps the import will retain, so excluded maps produce no notices, holding
    /// their addresses within `reach`, as [`Project::from_json_within`]; with `defer_databases`,
    /// its saved database layers are left for a window to open off the frame.
    pub(crate) fn from_import_maps_json_within(
        text: &str,
        dir: Option<&Path>,
        limit: usize,
        reach: Reach,
        defer_databases: bool,
    ) -> Result<(Project, Named), String> {
        Self::read_json(text, false, dir, true, Some(limit), Some(reach), defer_databases, false)
    }

    /// Peer census must precede normalization: duplicate ids cannot become proof of a unique
    /// matching slot after the normalizer renumbers or drops them. Saved-text restore is absent.
    pub(crate) fn from_peer_raw(text: &str) -> Result<Project, String> {
        Self::read_json(text, false, None, false, None, None, false, false).map(|(p, _)| p)
    }

    /// Validates compatibility before typed decoding. Saved files may restore exact fields;
    /// peer input stays unnormalized until its slot census has rejected ambiguous identities.
    /// With `held`, every address the project keeps is held within that reach
    /// ([`crate::received::hold`]) before its repair reads anything it names (rasters read in
    /// place, streamed sources). With `defer_point_clouds`, a window opens its saved point clouds
    /// and database layers off the frame; maps imported (`map_limit`), their database layers only.
    fn read_json(
        text: &str,
        restore: bool,
        dir: Option<&Path>,
        normalize: bool,
        map_limit: Option<usize>,
        held: Option<Reach>,
        defer_point_clouds: bool,
        styles_only: bool,
    ) -> Result<(Project, Named), String> {
        Self::read_doc(Doc::Text(text), restore, dir, normalize, map_limit, held, defer_point_clouds, styles_only)
    }

    /// [`Project::read_json`] for its text or, too large to hold whole, its file ([`Doc`]).
    fn read_doc(
        mut doc: Doc<'_, '_>,
        restore: bool,
        dir: Option<&Path>,
        normalize: bool,
        map_limit: Option<usize>,
        held: Option<Reach>,
        defer_point_clouds: bool,
        styles_only: bool,
    ) -> Result<(Project, Named), String> {
        // A scan fitted to control points is warped as its layer is read, before any session is made.
        crate::cmd::imagery::register_georef();
        // Text is checked for its format before its project is read. A file read in passes is
        // read once for the project, and again for its format only where that can refuse it:
        // the project unread, `requires` there, or a newer format. Either way nothing it holds
        // is repaired or opened before a refusal.
        let ahead = matches!(doc, Doc::Text(_));
        let mut has_parquet_geometry_column = false;
        if ahead {
            has_parquet_geometry_column = doc.check_format("project")?.has(PARQUET_GEOMETRY_COLUMN);
        }
        let refused = |e: serde_json::Error| {
            let msg = e.to_string();
            if msg.contains("unknown variant") {
                format!("this project may have been saved by a newer RustGIS: {msg}. Update RustGIS to open it.")
            } else {
                format!("not a RustGIS project: {msg}")
            }
        };
        // Keys this version doesn't read (a hand-edited file, or one another program wrote) are
        // left out, as before, and now said: counted, a few named (#2639).
        let mut unknown = UnknownKeys::default();
        let parsed = within_geometry_limit("project", || doc.project(&mut unknown))??;
        if !ahead && (unknown.requires || parsed.as_ref().is_ok_and(|p| p.format > READ_FORMAT) || parsed.is_err()) {
            has_parquet_geometry_column = doc.check_format("project")?.has(PARQUET_GEOMETRY_COLUMN);
        }
        let mut p = parsed.map_err(refused)?;
        // While its ids are the file's own (#4161).
        crate::cmd::join::bind_saved_sources(&mut p);
        // Projects saved before `parquet-geometry-column` could store an unused `"layer"` value in
        // `source.table` on a GeoParquet layer while always reading its main column. Clear that
        // legacy value when normalizing an opened project so upgrading preserves the main column
        // instead of switching geometry or failing to open, while leaving raw capability inspection
        // (`normalize = false`) intact.
        if normalize && !has_parquet_geometry_column {
            let areas = p.offline_areas.iter_mut().flat_map(|area| &mut area.data.layers);
            clear_legacy_parquet_tables(p.maps.iter_mut().flat_map(|map| &mut map.layers).chain(areas));
        }
        let mut area_ids = std::collections::HashSet::new();
        let mut offline_map_ids = std::collections::HashSet::new();
        if (!p.origin_id.is_empty() && !valid_field_id(&p.origin_id))
            || p.field_origin.as_ref().is_some_and(|origin| {
                !valid_field_id(&origin.project)
                    || !valid_field_id(&origin.area)
                    || (!origin.generation.is_empty() && !valid_field_id(&origin.generation))
                    || (!origin.package.is_empty() && !valid_field_id(&origin.package))
                    || !valid_id_floors(&origin.ids)
            })
            || p.offline_areas.iter().any(|area| {
                (!area.id.is_empty() && (!valid_field_id(&area.id) || !area_ids.insert(area.id.as_str())))
                    || (!area.generation.is_empty() && !valid_field_id(&area.generation))
                    || area.returned.iter().any(|id| !valid_field_id(id))
                    || !valid_id_floors(&area.ids)
            })
            || p.maps.iter().any(|map| map.offline_area_id.as_deref().is_some_and(|id| !valid_field_id(id) || !offline_map_ids.insert(id)))
        {
            return Err("not a RustGIS project: an offline field identity is invalid or duplicated".into());
        }
        p.ensure_imports_complete().map_err(|_| "a project file cannot contain runtime GeoLibre download reservations".to_string())?;
        // (A backstop: `check_format` has refused it already.)
        if p.format > READ_FORMAT {
            return Err(format!("this project was saved by a newer RustGIS (format {}). Update RustGIS to open it.", p.format));
        }
        if restore {
            doc.restore(&mut p);
        }
        // A binding is this computer's runtime token for a login: one in a file is no authority
        // to use any login here.
        crate::s3_connections::clear_bindings(p.addresses_mut());
        clear_login_bindings(p.addresses_mut());
        clear_login_bindings(p.recorded_mut());
        if let Some(d) = dir.and_then(Path::to_str) {
            p.resolve_paths(d);
        }
        let excluded_maps = map_limit.map_or(0, |limit| p.maps.len().saturating_sub(limit));
        if let Some(limit) = map_limit {
            p.maps.truncate(limit);
        }
        let named = held.map(|reach| crate::received::hold(p.addresses_mut(), reach)).unwrap_or_default();
        // Finish reading the document (and checking its revision if the label audit needs its own
        // pass) before normalization opens linked layers. Text has no check inside it, so Cancel
        // is looked at before it starts (a file read in passes looks at it as it reads).
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        let label_file = doc.labels()?;
        // Maps imported from a project are read as it opens, and said as imported.
        let repair_notices = match (normalize, map_limit) {
            (false, _) => Vec::new(),
            (true, None) => p.normalize_opened(defer_point_clouds),
            // A map import defers only its database layers and excludes offline snapshots.
            (true, Some(_)) => p.repair(true, "while importing the maps", false, defer_point_clouds, false),
        };
        p.read_notices = label_losses::notices_for_file(label_file, &p, map_limit.is_some(), styles_only);
        // Drop shadows and outer glows not drawn as saved (#3734), each a loss: the maps' and, as the label audit
        // reads them, the offline snapshots' (not when only the maps or styles are imported).
        let snapshots = p.offline_areas.iter().filter(|_| map_limit.is_none() && !styles_only).map(|a| &a.data);
        let shadows = label_losses::effect_notices(p.maps.iter().chain(snapshots).flat_map(|m| &m.layers));
        p.read_notices.extend(shadows.into_iter().map(|(code, text)| (ReadPart::Maps, ReadNotice::loss(code, text))));
        let snapshots = p.offline_areas.iter().filter(|_| map_limit.is_none() && !styles_only).map(|a| &a.data);
        if let Some((code, text)) = label_losses::unmasked_tones(p.maps.iter().chain(snapshots)) {
            p.read_notices.push((ReadPart::Maps, ReadNotice::loss(code, text)));
        }
        // The snapshots' too as the project opens; not when only its maps or styles are imported.
        let snapshots = p.offline_areas.iter_mut().filter(|_| map_limit.is_none() && !styles_only).map(|a| &mut a.data);
        if let Some(text) = shared_files_lost(p.maps.iter_mut().chain(snapshots)) {
            p.read_notices.push((ReadPart::Maps, ReadNotice::loss(LossCode::DroppedReference, text)));
        }
        p.read_notices.extend(repair_notices);
        // Vertical systems this version can't use, in one notice for the layers (offline snapshots'
        // too) and the tables as the whole project opens; an import says its maps' layers as it
        // takes them (`take_read_notices`) and none of the tables, which it doesn't take.
        if map_limit.is_none() && !styles_only {
            let layers = p.maps.iter().chain(p.offline_areas.iter().map(|a| &a.data)).flat_map(|m| &m.layers);
            let read = layers.map(|l| (l.name.as_str(), &l.dataset)).chain(p.tables.iter().map(|t| (t.dataset.name.as_str(), &t.dataset)));
            if let Some((code, text)) = crate::vertical_unread_notice(read) {
                p.read_notices.push((ReadPart::Maps, ReadNotice::loss(code, text)));
            }
            let layers = p.maps.iter_mut().chain(p.offline_areas.iter_mut().map(|a| &mut a.data)).flat_map(|m| m.layers.iter_mut());
            layers.filter_map(|l| l.dataset.crs_block.as_mut()).for_each(rustgis_data::crs_block::CrsBlock::clear_unread);
        }
        p.tables.iter_mut().filter_map(|t| t.dataset.crs_block.as_mut()).for_each(rustgis_data::crs_block::CrsBlock::clear_unread);
        // What `gp.env` refuses, which only a hand-edited file holds, is left out, and said: a system
        // in degrees or geocentric (its cell size would be read in the wrong units) or one this
        // version can't project to, and a cell size that isn't above 0.
        if let Some(g) = p.gp_env.projected.filter(|g| g.crs.is_geographic() || g.crs.is_geocentric() || g.crs.transformer().is_err()) {
            p.gp_env.projected = None;
            p.read_notices.push((
                ReadPart::Items,
                ReadNotice::loss(
                    LossCode::DroppedValue,
                    NoticeText::format(
                        "the environment's coordinate system {crs} isn't a projected one this version can use, so it was left out",
                        [("crs", g.crs.label().into())],
                    ),
                ),
            ));
        }
        // A measured graticule's system `map.graticule` would refuse (too long, unreadable here, or
        // in degrees), from a hand-edited file or one saved where it reads (a PROJ string the web
        // app can't): left out, said, and the graticule falls back to the map's own system.
        // One notice for all of them, with how many and which.
        let mut left_out = Vec::new();
        for m in &mut p.maps {
            let Some(c) = m.graticule_crs.take() else { continue };
            let usable = c.trim().chars().nth(rustgis_map::layout::MAX_GRID_CRS).is_none()
                && rustgis_data::raster::Crs::parse(c.trim())
                    .is_ok_and(|r| !r.is_geographic() && !r.is_geocentric() && r.transformer().is_ok());
            if usable {
                m.graticule_crs = Some(c);
            } else {
                left_out.push(format!("{} ({})", m.name, rustgis_map::graticule::short_crs(&c)));
            }
        }
        if !left_out.is_empty() {
            let n = left_out.len();
            let mut which = left_out.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
            if n > 3 {
                which = format!("{which} and {} more", n - 3);
            }
            p.read_notices.push((
                ReadPart::Maps,
                ReadNotice::loss(LossCode::DroppedValue, NoticeText::format(
                    "{n} map(s): the measured graticule's coordinate system isn't a projected one this version can use, so it was left out (the map's own, else the UTM zone at the centre, is used): {which}",
                    [("n", n.to_string().into()), ("which", which.into())],
                )),
            ));
        }
        if let Some(g) = p.gp_env.projected.as_mut()
            && let Some(c) = g.cell_size.filter(|c| !(c.is_finite() && *c > 0.0))
        {
            g.cell_size = None;
            p.read_notices.push((
                ReadPart::Items,
                ReadNotice::loss(
                    LossCode::DroppedValue,
                    NoticeText::format(
                        "the environment's cell size {size} isn't above 0, so it was left out",
                        [("size", c.to_string().into())],
                    ),
                ),
            ));
        }
        if excluded_maps > 0 {
            p.read_notices.push((
                ReadPart::Maps,
                ReadNotice::loss(
                    LossCode::DroppedOverLimit,
                    NoticeText::format("{n} map(s) beyond the import limit left out", [("n", excluded_maps.to_string().into())]),
                ),
            ));
        }
        p.read_notices.extend(unknown.notices(map_limit).into_iter().map(|(part, notice)| (part, notice.into())));
        Ok((p, named))
    }

    /// Opens a project file (a regular file within [`max_bytes`]; see `read_file`), resolving
    /// its relative paths against its folder.
    pub fn load(path: &Path) -> Result<Project, String> {
        Self::load_within(path, None, false).map(|(p, _)| p)
    }

    /// [`Project::load`], holding what the file names within `held`, as
    /// [`Project::from_json_within`].
    pub(crate) fn load_within(path: &Path, held: Option<Reach>, defer_point_clouds: bool) -> Result<(Project, Named), String> {
        Self::load_with_reader(path, held, defer_point_clouds, None).map(|(project, named, _)| (project, named))
    }

    /// Opens as usual, hashing the bytes being read for desktop recovery when the file
    /// stays unchanged during that read.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn load_observed(
        path: &Path,
        held: Option<Reach>,
        defer_point_clouds: bool,
    ) -> Result<(Project, Named, Option<rustgis_data::provenance::FileStamp>), String> {
        let mut hash = rustgis_data::provenance::FileHash::default();
        let (project, named, (file, before, read)) =
            Self::load_with_reader(path, held, defer_point_clouds, Some(&mut hash.track(std::io::sink())))?;
        let stamp = if read_revision_matches(&file, &before, read) { hash.stamp(&before) } else { None };
        Ok((project, named, stamp))
    }

    /// Reads the project file at `path`, giving `tee` a copy of the bytes the project is read
    /// from. A file up to [`STREAM_FROM`] is read whole and parsed as text; a larger one is read
    /// from the file a pass at a time ([`FileDoc`]), so its text is never held whole beside the
    /// project it makes. Returns the file, its metadata as opened, and the bytes read.
    fn load_with_reader(
        path: &Path,
        held: Option<Reach>,
        defer_point_clouds: bool,
        tee: Option<&mut dyn std::io::Write>,
    ) -> Result<(Project, Named, (std::fs::File, std::fs::Metadata, u64)), String> {
        let max = max_bytes();
        // Past the limit: said with its size and the limit here, before anything is read.
        if let Ok(meta) = std::fs::metadata(path)
            && meta.is_file()
            && meta.len() > max
        {
            // A computer with more memory opens it, up to the ceiling; past that none does.
            // The memory a 64-bit build needs to open it (whole GiB, rounded up).
            let needed = memory_for(meta.len()).div_ceil(1 << 30);
            let more = if meta.len() > BYTES_CEILING {
                format!(": no computer opens a project past {} MiB", BYTES_CEILING >> 20)
            } else if meta.len() > ceiling() {
                // Only a 32-bit build stops below the ceiling.
                format!(": a 64-bit RustGIS on a computer with at least {needed} GiB of memory opens it")
            } else if rustgis_data::memory::physical().is_some() {
                format!(": a computer with at least {needed} GiB of memory opens it")
            } else {
                String::new()
            };
            return Err(format!(
                "{} is {} MiB, more than a project can be (maximum {}){more}",
                path.display(),
                // Rounded up: a file a byte past 512 MiB isn't "512 MiB".
                meta.len().div_ceil(1 << 20),
                limit_said(max)
            ));
        }
        let (file, meta) = open_checked(path, max)?;
        let dir = std::path::absolute(path).ok().and_then(|p| p.parent().map(Path::to_path_buf));
        if meta.len() > stream_from() {
            let read = {
                let tee = tee.map(|t| t as &mut dyn std::io::Write);
                let mut doc = FileDoc { file: &file, path, size: meta.len(), max, tee, identity: None, labels: None };
                let (project, named) =
                    Self::read_doc(Doc::File(&mut doc), true, dir.as_deref(), true, None, held, defer_point_clouds, false)?;
                (project, named, doc.identity.map_or(0, |(len, _)| len as u64))
            };
            let (project, named, read) = read;
            return Ok((project, named, (file, meta, read)));
        }
        let mut bytes = Vec::new();
        {
            use std::io::Read;
            let io = |e: std::io::Error| rustgis_data::DataError::from(e).with_context(path.display()).to_string();
            // Room for the whole file and the check for its end, so reading it doesn't grow the buffer.
            let capacity = usize::try_from(meta.len().saturating_add(1)).map_err(|_| io(std::io::ErrorKind::OutOfMemory.into()))?;
            bytes.try_reserve_exact(capacity).map_err(|e| io(std::io::Error::other(e)))?;
            let mut reader = Counted::of((&file).take(max.saturating_add(1)), meta.len());
            match tee {
                Some(tee) => Tee { reader, tee }.read_to_end(&mut bytes),
                None => reader.read_to_end(&mut bytes),
            }
            .map_err(io)?;
        }
        if bytes.len() as u64 > max {
            return Err(too_large_file(path, max));
        }
        rustgis_data::provenance::buffer(path, &file, &bytes);
        let read = bytes.len() as u64;
        // Parsing counts nothing it can measure: the progress shows it busy, and Cancel still
        // stops it between a layer's rows (`rustgis_data::Features`) and before the label audit,
        // which reads the text a second time without a check of its own ([`Project::read_json`]).
        rustgis_data::progress::begin(0);
        let text = String::from_utf8(bytes).map_err(|_| format!("{} isn't a RustGIS project", path.display()))?;
        let (project, named) = Self::read_json(&text, true, dir.as_deref(), true, None, held, defer_point_clouds, false)?;
        Ok((project, named, (file, meta, read)))
    }
}

/// The size past which a project file is read a pass at a time from the file ([`FileDoc`])
/// rather than held whole as text: the largest buffer provenance hashes, so a file it hashes is
/// still read whole and hashed. Below it the text is small beside what it opens to.
const STREAM_FROM: u64 = 8 << 20;

#[cfg(test)]
thread_local! {
    /// A smaller [`STREAM_FROM`] for the tests on this thread ([`with_stream_from`]).
    static TEST_STREAM_FROM: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// [`STREAM_FROM`], or a test's own.
fn stream_from() -> u64 {
    #[cfg(test)]
    if let Some(at) = TEST_STREAM_FROM.with(std::cell::Cell::get) {
        return at;
    }
    STREAM_FROM
}

/// Runs `f` with project files past `at` bytes read from the file a pass at a time, on the calling
/// thread only; restored even if `f` panics.
#[cfg(test)]
pub(crate) fn with_stream_from<T>(at: u64, f: impl FnOnce() -> T) -> T {
    struct Restore;
    impl Drop for Restore {
        fn drop(&mut self) {
            TEST_STREAM_FROM.with(|m| m.set(None));
        }
    }
    TEST_STREAM_FROM.with(|m| m.set(Some(at)));
    let _restore = Restore;
    f()
}

/// A reader that gives `tee` a copy of what it reads.
struct Tee<'a, R> {
    reader: R,
    tee: &'a mut dyn std::io::Write,
}

impl<R: std::io::Read> std::io::Read for Tee<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.reader.read(buf)?;
        std::io::Write::write_all(self.tee, buf.get(..n).unwrap_or_default())?;
        Ok(n)
    }
}

/// A project's JSON as [`Project::read_doc`] reads it: its text, or its file, too large to hold
/// as text beside the project it makes ([`STREAM_FROM`]).
enum Doc<'a, 'b> {
    Text(&'a str),
    File(&'a mut FileDoc<'b>),
}

impl Doc<'_, '_> {
    /// [`check_format`] for the document, returning its `requires` header.
    fn check_format(&mut self, kind: &str) -> Result<Requires, String> {
        match self {
            Doc::Text(text) => {
                check_header(text.len() as u64, kind, || Ok((!text.trim_start().starts_with('[')).then(|| serde_json::from_str(text))))
            }
            Doc::File(file) => check_header(file.size, kind, || {
                // Only an unread first pass can be a legacy list: a decoded Project is always an
                // object, so its header must come from the identity-checked pass.
                if file.identity.is_none() && file.starts_list()? {
                    return Ok(None);
                }
                Ok(Some(file.parse(false, |de| FileFormat::deserialize(de))?))
            }),
        }
    }

    /// The project, keys it doesn't read counted in `unknown`: the error is the parser's, for the
    /// caller to word, or a read's, already worded.
    fn project(&mut self, unknown: &mut UnknownKeys) -> Result<Result<Project, serde_json::Error>, String> {
        match self {
            Doc::Text(text) => {
                let mut de = serde_json::Deserializer::from_str(text);
                Ok(project_from(&mut de, unknown).and_then(|p| de.end().map(|()| p)))
            }
            Doc::File(file) => file.parse(true, |de| project_from(de, unknown)),
        }
    }

    /// Restores the logins a save made in this process left out ([`crate::durable::restore`]).
    fn restore(&self, p: &mut Project) {
        match self {
            Doc::Text(text) => crate::durable::restore(p, text),
            Doc::File(file) => {
                if let Some(id) = file.identity {
                    crate::durable::restore_identified(p, id);
                }
            }
        }
    }

    /// The label audit's own reading of the maps ([`label_losses::notices_for_file`]).
    fn labels(&mut self) -> Result<label_losses::File, String> {
        let worded = |e: serde_json::Error| format!("could not read project label settings: {e}");
        match self {
            Doc::Text(text) => serde_json::from_str(text).map_err(worded),
            Doc::File(file) => match file.labels.take().map(|(_, handle)| handle.join()) {
                Some(Ok(read)) => read.map_err(worded),
                // Read on no thread of its own, or on one that stopped: the file is read again.
                _ => file.parse(false, |de| label_losses::File::deserialize(de))?.map_err(worded),
            },
        }
    }
}

/// The project read through `de`, keys it doesn't read counted in `unknown`.
fn project_from<'de, R: serde_json::de::Read<'de>>(
    de: &mut serde_json::Deserializer<R>,
    unknown: &mut UnknownKeys,
) -> Result<Project, serde_json::Error> {
    serde_ignored::deserialize(de, |path| unknown.add(&path.to_string()))
}

/// A project file read from its start for each pass that [`Project::read_doc`] makes of it (the
/// project, its format where that can refuse it), so its text is never held whole. Each pass reads
/// it to its end; one that reads other bytes than the first did refuses the file as changed. The
/// label audit reads the project's pass's bytes on a thread of its own ([`Self::labels_beside`]),
/// or makes a pass of its own where it has none.
struct FileDoc<'a> {
    file: &'a std::fs::File,
    path: &'a Path,
    size: u64,
    max: u64,
    /// Given a copy of the bytes the project is read from.
    tee: Option<&'a mut dyn std::io::Write>,
    /// The identity of the bytes the first pass read ([`crate::durable::Identifying`]).
    identity: Option<(usize, u64)>,
    /// The label audit's reading of the project's pass's bytes ([`Self::labels_beside`]), paired
    /// with a stop signal used on early exit so the worker is joined rather than detached.
    labels: Option<(std::sync::Arc<std::sync::atomic::AtomicBool>, std::thread::JoinHandle<Result<label_losses::File, serde_json::Error>>)>,
}

impl Drop for FileDoc<'_> {
    fn drop(&mut self) {
        if let Some((stop, handle)) = self.labels.take() {
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
            let _ = handle.join();
        }
    }
}

impl FileDoc<'_> {
    /// What a read that failed says.
    fn io_error(&self, e: std::io::Error) -> String {
        read_error(self.path, e)
    }

    /// Starts the label audit's reading of the file on a thread of its own, from the bytes the
    /// project's pass sends it as it reads them, so the audit adds no pass: the same bytes,
    /// read as a pass of its own would. `None` with one thread to use, or where the system
    /// refuses the thread: the audit then reads the file itself.
    fn labels_beside(&mut self) -> Option<std::sync::mpsc::SyncSender<Vec<u8>>> {
        if rustgis_data::threads::max() < 2 {
            return None;
        }
        // At most a megabyte waits for the audit.
        let (sent, received) = std::sync::mpsc::sync_channel(16);
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let reader = Received { received, stop: std::sync::Arc::clone(&stop), chunk: Vec::new(), at: 0 };
        let audit = std::thread::Builder::new().name("project labels".into()).spawn(move || {
            let mut de = serde_json::Deserializer::from_reader(std::io::BufReader::with_capacity(64 << 10, reader));
            label_losses::File::deserialize(&mut de).and_then(|file| de.end().map(|()| file))
        });
        self.labels = Some((stop, audit.ok()?));
        Some(sent)
    }

    /// Whether the document is a list (a legacy style file): its first byte past white space.
    fn starts_list(&mut self) -> Result<bool, String> {
        use std::io::{BufRead, Seek};
        let mut file = self.file;
        file.seek(std::io::SeekFrom::Start(0)).map_err(|e| self.io_error(e))?;
        let mut reader = std::io::BufReader::new(std::io::Read::take(file, self.max));
        loop {
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
            let buf = reader.fill_buf().map_err(|e| self.io_error(e))?;
            match buf.iter().find(|b| !b.is_ascii_whitespace()) {
                Some(b) => return Ok(*b == b'['),
                None if buf.is_empty() => return Ok(false),
                None => {
                    let n = buf.len();
                    reader.consume(n);
                }
            }
        }
    }

    /// One pass: the file read from its start through `parse` to its end. Only the project's own
    /// pass (`counted`) counts its bytes for the progress and gives them to `tee`; each stops on
    /// Cancel between pieces of the file. The error is the parser's, for the caller to word, or the
    /// read's (Cancel, a file past the limit or changed since the first pass), already worded.
    fn parse<T>(
        &mut self,
        counted: bool,
        parse: impl FnOnce(
            &mut serde_json::Deserializer<serde_json::de::IoRead<std::io::BufReader<&mut Pass<'_>>>>,
        ) -> Result<T, serde_json::Error>,
    ) -> Result<Result<T, serde_json::Error>, String> {
        use std::io::Seek;
        let mut file = self.file;
        file.seek(std::io::SeekFrom::Start(0)).map_err(|e| self.io_error(e))?;
        if counted {
            rustgis_data::progress::begin(usize::try_from(self.size).unwrap_or(usize::MAX));
        }
        let path = self.path;
        let beside = if counted { self.labels_beside() } else { None };
        let tee = if counted { self.tee.as_mut().map(|t| &mut **t as &mut dyn std::io::Write) } else { None };
        let mut pass = Pass {
            file: std::io::Read::take(file, self.max.saturating_add(1)),
            id: crate::durable::Identifying::new(),
            utf8: Utf8Check::default(),
            utf8_invalid: false,
            counted,
            tee,
            beside,
        };
        let parsed = {
            let mut de = serde_json::Deserializer::from_reader(std::io::BufReader::with_capacity(64 << 10, &mut pass));
            parse(&mut de).and_then(|t| de.end().map(|()| t))
        };
        let id = pass.id.finish();
        let utf8_invalid = pass.utf8_invalid || (parsed.is_ok() && pass.utf8.finish().is_err());
        let parsed = match parsed {
            Err(e) if e.is_io() => {
                let io: std::io::Error = e.into();
                if io.get_ref().is_some_and(|inner| inner.is::<InvalidUtf8>()) {
                    if id.0 as u64 > self.max {
                        return Err(too_large_file(self.path, self.max));
                    }
                    return Err(format!("{} isn't a RustGIS project", self.path.display()));
                }
                return Err(read_error(path, io));
            }
            parsed => parsed,
        };
        if id.0 as u64 > self.max {
            return Err(too_large_file(self.path, self.max));
        }
        if utf8_invalid {
            return Err(format!("{} isn't a RustGIS project", self.path.display()));
        }
        // Only a pass that read the file to its end has its identity: one the parser stopped
        // early, refusing the file, has none to compare.
        if parsed.is_ok() {
            match self.identity {
                None => self.identity = Some(id),
                Some(first) if first != id => {
                    return Err(format!("{} changed while it was read: open it again", self.path.display()));
                }
                Some(_) => {}
            }
        }
        Ok(parsed)
    }
}

/// What the label audit reads on its thread ([`FileDoc::labels_beside`]): the pieces the project's
/// pass sends, in order, ending where it stops sending or is told to stop early.
struct Received {
    received: std::sync::mpsc::Receiver<Vec<u8>>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    chunk: Vec<u8>,
    at: usize,
}

impl std::io::Read for Received {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.stop.load(std::sync::atomic::Ordering::Relaxed) {
            return Ok(0);
        }
        while self.at >= self.chunk.len() {
            match self.received.recv() {
                Ok(chunk) => {
                    if self.stop.load(std::sync::atomic::Ordering::Relaxed) {
                        return Ok(0);
                    }
                    (self.chunk, self.at) = (chunk, 0);
                }
                Err(_) => return Ok(0),
            }
        }
        let n = std::io::Read::read(&mut self.chunk.get(self.at..).unwrap_or_default(), buf)?;
        self.at += n;
        Ok(n)
    }
}

/// What stops [`Pass`] on bytes that aren't valid UTF-8.
#[derive(Debug)]
struct InvalidUtf8;

impl std::fmt::Display for InvalidUtf8 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("invalid UTF-8")
    }
}

impl std::error::Error for InvalidUtf8 {}

/// Validates UTF-8 across chunk boundaries without retaining the text.
#[derive(Default)]
struct Utf8Check {
    tail: [u8; 4],
    tail_len: usize,
}

impl Utf8Check {
    fn update(&mut self, mut bytes: &[u8]) -> Result<(), ()> {
        if self.tail_len > 0 {
            let need = (4 - self.tail_len).min(bytes.len());
            if let Some(dst) = self.tail.get_mut(self.tail_len..self.tail_len + need)
                && let Some(src) = bytes.get(..need)
            {
                dst.copy_from_slice(src);
            }
            let combined_len = self.tail_len + need;
            let combined = self.tail.get(..combined_len).unwrap_or_default();
            match std::str::from_utf8(combined) {
                Ok(_) => {
                    self.tail_len = 0;
                    bytes = bytes.get(need..).unwrap_or_default();
                }
                Err(e) => {
                    let valid = e.valid_up_to();
                    if valid > 0 {
                        let consumed = valid.saturating_sub(self.tail_len);
                        self.tail_len = 0;
                        bytes = bytes.get(consumed..).unwrap_or_default();
                    } else if e.error_len().is_some() {
                        return Err(());
                    } else {
                        self.tail_len = combined_len;
                        return Ok(());
                    }
                }
            }
        }
        match std::str::from_utf8(bytes) {
            Ok(_) => Ok(()),
            Err(e) if e.error_len().is_none() => {
                let rem = bytes.get(e.valid_up_to()..).unwrap_or_default();
                if let Some(dst) = self.tail.get_mut(..rem.len()) {
                    dst.copy_from_slice(rem);
                    self.tail_len = rem.len();
                    Ok(())
                } else {
                    Err(())
                }
            }
            Err(_) => Err(()),
        }
    }

    fn finish(&self) -> Result<(), ()> {
        if self.tail_len == 0 { Ok(()) } else { Err(()) }
    }
}

/// What a read of `path` that failed says.
fn read_error(path: &Path, e: std::io::Error) -> String {
    rustgis_data::DataError::from(e).with_context(path.display()).to_string()
}

/// The reader of one [`FileDoc`] pass.
struct Pass<'a> {
    file: std::io::Take<&'a std::fs::File>,
    id: crate::durable::Identifying,
    utf8: Utf8Check,
    utf8_invalid: bool,
    counted: bool,
    tee: Option<&'a mut dyn std::io::Write>,
    /// Sent a copy of each piece read, for the label audit ([`FileDoc::labels_beside`]); dropped,
    /// at the end of the pass, it ends what the audit reads.
    beside: Option<std::sync::mpsc::SyncSender<Vec<u8>>>,
}

impl std::io::Read for Pass<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = std::io::Read::read(&mut self.file, buf)?;
        let part = buf.get(..n).unwrap_or_default();
        self.id.update(part);
        let utf8_ok = if n == 0 { self.utf8.finish() } else { self.utf8.update(part) };
        if utf8_ok.is_err() {
            self.utf8_invalid = true;
            return Err(std::io::Error::other(InvalidUtf8));
        }
        if let Some(tee) = self.tee.as_deref_mut() {
            std::io::Write::write_all(tee, part)?;
        }
        // An audit that stopped (the file isn't one it reads) takes no more.
        if !part.is_empty() && self.beside.as_ref().is_some_and(|beside| beside.send(part.to_vec()).is_err()) {
            self.beside = None;
        }
        // Not `Interrupted`, which the reader would retry.
        if self.counted {
            rustgis_data::progress::step(n).map_err(std::io::Error::other)?;
        } else {
            rustgis_data::progress::check().map_err(std::io::Error::other)?;
        }
        Ok(n)
    }
}

/// Opens the saved database layers of `maps` side by side, each database's together
/// ([`rustgis_map::source::open_databases_in_place`]), for a project opened in place: those a
/// window would open off the frame ([`crate::connections::defers_database`]), not open, opening or
/// failed. Returns once each has landed, for its layer to take as it is repaired.
///
/// One refusal answers for every layer opened together, so they are those that log in with the same
/// password: grouped by the exact address, as passwords are kept, not by its label. An address that
/// holds a password in one of its layers is left to the repair, one layer after another, as each of
/// them may bring another.
#[cfg(not(target_arch = "wasm32"))]
fn open_databases_in_place(maps: &mut [Map]) {
    use crate::connections::{defers_database, layer_database};
    use rustgis_data::source::duckdb::Database;
    let own_passwords: std::collections::BTreeSet<String> = maps
        .iter()
        .flat_map(|m| &m.layers)
        .filter_map(|l| layer_database(l.source.as_ref()?))
        .map(|(_, db)| Database::parse_secret(db))
        .filter_map(|(db, password)| password.map(|_| db.label()))
        .collect();
    let mut databases = std::collections::BTreeMap::<String, Vec<rustgis_map::source::LocalOpen>>::new();
    for l in maps.iter_mut().flat_map(|m| m.layers.iter_mut()) {
        // As the repair below: a layer with a path it can't place (a project-relative one, read
        // without its folder) is refused there before its source opens, so it isn't opened here.
        if l.file_paths_mut().into_iter().any(|(p, record)| !record && rustgis_map::paths::is_project_relative(p)) {
            continue;
        }
        let Some(src) = l.source.as_mut() else { continue };
        // As the repair below: a layer read from an S3 bucket waits for its connection.
        if !defers_database(src) || src.path.as_deref().is_some_and(crate::s3_connections::is_s3_backed) {
            continue;
        }
        let Some(key) = layer_database(src).map(|(_, db)| Database::parse_secret(db).0.label()) else { continue };
        if own_passwords.contains(&key) {
            continue;
        }
        if let Some(open) = src.defer_database_open() {
            databases.entry(key).or_default().push(open);
        }
    }
    rustgis_map::source::open_databases_in_place(databases.into_values().collect());
}

/// Starts reading the overviews of a map's raster layers read in place and not read yet, all at
/// once (see [`rustgis_map::raster::read_together`]): a project or an import of several waits for
/// the slowest, not for each in turn, where the session waits for them
/// ([`crate::Session::wait_in_place_reads`]); elsewhere they land as the map draws. One read from
/// an S3 bucket waits for its connection (see [`crate::s3_connections::resolve_project_s3`]). One
/// that failed is left to [`crate::Session::read_in_place_again`], which reads it again once its
/// wait is over, and one that couldn't start (an address the project keeps that can't be read)
/// stays as it is, said once: a repair of the project (a layer file added, maps imported) doesn't
/// start either over.
pub(crate) fn read_in_place(m: &mut Map) {
    let mut named: Vec<(String, &mut rustgis_map::raster::RasterLayer)> = m
        .layers
        .iter_mut()
        .filter_map(|l| {
            let name = l.name.clone();
            let anon = l.anonymous;
            let rl = l.raster.as_mut()?;
            rl.anonymous |= anon;
            (rl.in_place && rl.error.is_none() && !rl.path.as_deref().is_some_and(crate::s3_connections::is_s3_backed))
                .then_some((name, rl))
        })
        .collect();
    let mut layers: Vec<&mut rustgis_map::raster::RasterLayer> = named.iter_mut().map(|(_, rl)| &mut **rl).collect();
    let failed = rustgis_map::raster::read_together(&mut layers, false);
    for (i, e) in failed {
        if let Some((name, _)) = named.get(i) {
            log::warn!("{name}: {e}");
        }
    }
}

/// A saved raster whose pixels are read from its file (or from the project) as its project opens:
/// none yet and none being read, and not read in place ([`read_in_place`]) or from an S3 bucket,
/// which wait for reads of their own. Nor one whose read off the window failed or was cancelled
/// (#4383): Reload Data reads it again, not a later repair, waited for on the window.
pub(crate) fn raster_needs_read(rl: &rustgis_map::raster::RasterLayer) -> bool {
    // A large tiled GeoTIFF's read off the window too (#4383), which keeps its flag for drawing.
    let unread_off_window = rl.reads_off_window() && !rl.in_place && rl.error.is_some();
    rl.data.is_none()
        && !rl.is_reading()
        && !rl.in_place
        && !unread_off_window
        && !rl.path.as_deref().is_some_and(crate::s3_connections::is_s3_backed)
}

/// Whether a window leaves the raster `rl` unread as its project opens, to be read off the frame
/// once the project shows (#4383): a file read whole, a raster the project holds (decoded off the
/// window, `cmd::project`), a large tiled GeoTIFF read in place (found so by the caller, on the
/// thread that reads the project, as a waited read finds it; one whose in-place read fails is read
/// whole off the window), and a saved terrain block's DEM (the block is checked against it once it lands, as
/// the open would have: `cmd::terrain_blocks`). A login-wrapped address is downloaded with the
/// project, as before.
fn defers_at_open(rl: &rustgis_map::raster::RasterLayer) -> bool {
    rl.embedded.is_some() || !rl.path.as_deref().is_some_and(rustgis_data::login_address::is_wrapper)
}

/// A local file's bytes, refused past `max`. Only a regular file is opened: a device such as
/// `/dev/zero` reports no size and never ends, and opening a named pipe waits for a writer.
/// Reading stops a byte past `max`, so a file growing as it is read can't exhaust memory either.
pub(crate) fn read_file(path: &Path, max: u64) -> Result<Vec<u8>, String> {
    use std::io::Read;
    read_file_and_handle(path, max, |mut reader, bytes, _| reader.read_to_end(bytes)).map(|(bytes, _, _)| bytes)
}

#[cfg(not(target_arch = "wasm32"))]
fn read_revision_matches(file: &std::fs::File, before: &std::fs::Metadata, size: u64) -> bool {
    use crate::observe::FileRevision;
    before.len() == size && FileRevision::of(before).is_some_and(|before| before.matches_handle(file))
}

/// A project file's reader that reads at most [`Counted::CHUNK`] bytes at a time, counting them
/// for the progress and stopping once the run was cancelled ([`rustgis_data::progress`]): a
/// project file can be a gigabyte, which the desktop reads on a thread of its own as it opens.
struct Counted<R>(R);

impl<R> Counted<R> {
    const CHUNK: usize = 8 << 20;

    /// Counts the reading of a file of `size` bytes.
    fn of(reader: R, size: u64) -> Self {
        rustgis_data::progress::begin(usize::try_from(size).unwrap_or(usize::MAX));
        Self(reader)
    }
}

impl<R: std::io::Read> std::io::Read for Counted<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let end = buf.len().min(Self::CHUNK);
        let n = self.0.read(buf.get_mut(..end).unwrap_or_default())?;
        // Not `Interrupted`, which `read_to_end` would retry.
        rustgis_data::progress::step(n).map_err(std::io::Error::other)?;
        Ok(n)
    }
}

fn read_file_and_handle(
    path: &Path,
    max: u64,
    read: impl FnOnce(std::io::Take<&std::fs::File>, &mut Vec<u8>, u64) -> std::io::Result<usize>,
) -> Result<(Vec<u8>, std::fs::File, std::fs::Metadata), String> {
    use std::io::Read;
    let (file, meta) = open_checked(path, max)?;
    // Sized from its length, so reading it doesn't double the buffer past it.
    let mut bytes = Vec::new();
    let cap = usize::try_from(meta.len().min(max)).unwrap_or(0);
    bytes
        .try_reserve_exact(cap)
        .map_err(|e| rustgis_data::DataError::from(std::io::Error::new(std::io::ErrorKind::OutOfMemory, e)).with_context(path.display()))?;
    read((&file).take(max.saturating_add(1)), &mut bytes, meta.len())
        .map_err(|e| rustgis_data::DataError::from(e).with_context(path.display()))?;
    if bytes.len() as u64 > max {
        return Err(too_large_file(path, max));
    }
    rustgis_data::provenance::buffer(path, &file, &bytes);
    Ok((bytes, file, meta))
}

/// A local file opened to be read, refused unless it is a regular file within `max` bytes, by
/// its metadata before and after it is opened; with its metadata as opened.
fn open_checked(path: &Path, max: u64) -> Result<(std::fs::File, std::fs::Metadata), String> {
    let meta = std::fs::metadata(path).map_err(|e| rustgis_data::DataError::from(e).with_context(path.display()))?;
    if !meta.is_file() {
        return Err(format!("{} isn't a file", path.display()));
    }
    if meta.len() > max {
        return Err(too_large_file(path, max));
    }
    let file = rustgis_data::provenance::open(path).map_err(|e| rustgis_data::DataError::from(e).with_context(path.display()))?;
    let meta = file.metadata().map_err(|e| rustgis_data::DataError::from(e).with_context(path.display()))?;
    if !meta.is_file() {
        return Err(format!("{} isn't a file", path.display()));
    }
    if meta.len() > max {
        return Err(too_large_file(path, max));
    }
    Ok((file, meta))
}

/// Why a file past `max` bytes isn't read.
fn too_large_file(path: &Path, max: u64) -> String {
    // In MiB, or KiB under one MiB (a small cap would read "0 MiB").
    let cap = if max >= 1 << 20 { format!("{} MiB", max >> 20) } else { format!("{} KiB", max >> 10) };
    format!("{} is too large (maximum {cap})", path.display())
}

fn empty_map() -> &'static Map {
    static M: std::sync::OnceLock<Map> = std::sync::OnceLock::new();
    M.get_or_init(|| Map::new("Map"))
}

/// Most reports, presentations and notebooks a project file may hold.
pub const MAX_ITEMS: usize = 1000;

/// What a read made of the image markers of `layers` and saved `styles` (by name): those not
/// kept, which saving loses, and those the renderer draws as circles, by why (not a PNG, JPEG
/// or SVG that decodes, past `render::MARKER_PIXELS`, an SVG with too much to draw or with
/// filters, text, images, animation or links to other files, or past what the run has left of
/// `render::RUN_MARKER_PIXELS`; each image checked once); both are drawn as circles. Checking
/// decodes each new image, on the UI thread: at most what the run decodes, once.
pub(crate) fn picture_notices<'a>(
    layers: impl IntoIterator<Item = &'a rustgis_map::Layer>,
    styles: impl IntoIterator<Item = (&'a str, &'a rustgis_map::Renderer)>,
) -> Vec<NoticeText> {
    picture_notices_by(layers, styles, &|p| rustgis_render::picture_marker_kept_check(p).err())
}

/// [`picture_notices`], each kept image's refusal given by `check` (the renderer's; a test's own,
/// to say what a run past its budget says without spending the process's).
pub(crate) fn picture_notices_by<'a>(
    layers: impl IntoIterator<Item = &'a rustgis_map::Layer>,
    styles: impl IntoIterator<Item = (&'a str, &'a rustgis_map::Renderer)>,
    check: &dyn Fn(rustgis_map::Picture) -> Option<rustgis_render::MarkerRefusal>,
) -> Vec<NoticeText> {
    use rustgis_map::Picture;
    use rustgis_map::symbology::{MAX_PICTURE_BYTES, MAX_PICTURES, MAX_PICTURES_BYTES};
    use rustgis_render::MarkerRefusal;
    let seen = std::cell::RefCell::new(std::collections::HashMap::new());
    let refused = |p: Picture| {
        if p.is_default() {
            return None;
        }
        *seen.borrow_mut().entry(p).or_insert_with(|| check(p))
    };
    // The names with an image refused so, by each refusal in `WHY`, in the order their notices go.
    const WHY: [MarkerRefusal; 11] = [
        MarkerRefusal::NotAnImage,
        MarkerRefusal::TooManyBytes,
        MarkerRefusal::TooManyPixels,
        MarkerRefusal::TooMuchToDraw,
        MarkerRefusal::SvgTooMuchToRead,
        MarkerRefusal::SvgTooNested,
        MarkerRefusal::SvgUnknownRadius,
        MarkerRefusal::SvgTooSmall,
        MarkerRefusal::SvgNotUtf8,
        MarkerRefusal::SvgUndrawn,
        MarkerRefusal::PastRunPixels,
    ];
    let (mut dropped, mut bad) = (Vec::new(), WHY.map(|_| Vec::<&str>::new()));
    let mut note = |name: &'a str, any: &dyn Fn(&dyn Fn(Picture) -> bool) -> bool| {
        if any(&Picture::is_dropped) {
            dropped.push(name);
        }
        // One walk of the symbols (answering no to see them all), noting each refusal met.
        let met = std::cell::Cell::new([false; WHY.len()]);
        any(&|p| {
            if let Some(why) = refused(p)
                && let Some(i) = WHY.iter().position(|w| *w == why)
            {
                let mut seen = met.get();
                seen[i] = true;
                met.set(seen);
            }
            false
        });
        for (names, met) in bad.iter_mut().zip(met.get()) {
            if met {
                names.push(name);
            }
        }
    };
    for l in layers {
        note(&l.name, &|f| l.any_picture(f));
    }
    for (name, renderer) in styles {
        note(name, &|f| renderer.any_picture(f));
    }
    let mut notices = Vec::new();
    if !dropped.is_empty() {
        notices.push(NoticeText::format(
            "Image markers in {names} weren't kept (longer than {mib} MiB, or past the {count} images or {total} MiB a run keeps) and are drawn as circles; saving loses them",
            [
                ("names", picture_names(&dropped)),
                ("mib", (MAX_PICTURE_BYTES >> 20).to_string().into()),
                ("count", MAX_PICTURES.to_string().into()),
                ("total", (MAX_PICTURES_BYTES >> 20).to_string().into()),
            ],
        ));
    }
    let [not_images, too_long, too_large, too_much, too_much_to_read, too_nested, unknown_radius, too_small, not_utf8, filtered, past_run] =
        &bad;
    if !not_images.is_empty() {
        notices.push(NoticeText::format(
            "Image markers in {names} aren't PNG, JPEG or SVG images and are drawn as circles",
            [("names", picture_names(not_images))],
        ));
    }
    if !too_long.is_empty() {
        notices.push(NoticeText::format(
            "Image markers in {names} are longer than {mib} MiB as base64 and are drawn as circles",
            [("names", picture_names(too_long)), ("mib", (MAX_PICTURE_BYTES >> 20).to_string().into())],
        ));
    }
    if !too_large.is_empty() {
        notices.push(NoticeText::format(
            "Image markers in {names} have more pixels than {side} × {side} and are drawn as circles",
            [("names", picture_names(too_large)), ("side", rustgis_render::MARKER_PIXELS_SIDE.to_string().into())],
        ));
    }
    if !too_much.is_empty() {
        notices.push(NoticeText::format(
            "Image markers in {names} are SVGs with more to draw than a {side} × {side} image and are drawn as circles",
            [("names", picture_names(too_much)), ("side", rustgis_render::MARKER_PIXELS_SIDE.to_string().into())],
        ));
    }
    // Each SVG's own cause (#2713), its figures as the renderer's phrase gives them.
    for (names, what) in [
        (
            too_much_to_read,
            "Image markers in {names} are SVGs whose style sheets, element attributes, namespaces or entities take more to read than RustGIS allows and are drawn as circles",
        ),
        (
            too_nested,
            "Image markers in {names} are SVGs with more than 40,000 XML nodes or nested deeper than 64 levels and are drawn as circles",
        ),
        (
            unknown_radius,
            "Image markers in {names} are SVGs with a radius whose size RustGIS can't know (in em or ex, or in % of a size in em or ex, or of a nested size in % over 100%), and are drawn as circles",
        ),
        (too_small, "Image markers in {names} are SVGs too small to draw and are drawn as circles"),
        (not_utf8, "Image markers in {names} are SVGs that aren't UTF-8 text and are drawn as circles"),
    ] {
        if !names.is_empty() {
            notices.push(NoticeText::format(what, [("names", picture_names(names))]));
        }
    }
    if !filtered.is_empty() {
        notices.push(NoticeText::format(
            "Image markers in {names} are SVGs with filters, text, images, animation or links to other files, which RustGIS doesn't draw in marker images, and are drawn as circles",
            [("names", picture_names(filtered))],
        ));
    }
    if !past_run.is_empty() {
        notices.push(NoticeText::format(
            "Image markers in {names} are past what RustGIS decodes of marker images until it restarts ({mpx} megapixels, {mib} MiB) and are drawn as circles",
            [
                ("names", picture_names(past_run)),
                ("mpx", (rustgis_render::RUN_MARKER_PIXELS / 1_000_000).to_string().into()),
                ("mib", (rustgis_render::RUN_MARKER_BYTES >> 20).to_string().into()),
            ],
        ));
    }
    notices
}

/// Literal layer and style names, the first five, and a translatable count of the rest.
fn picture_names(names: &[&str]) -> NoticeText {
    const SHOWN: usize = 5;
    let shown: NoticeText = names.iter().take(SHOWN).map(|n| format!("\"{}\"", short_name(n))).collect::<Vec<_>>().join(", ").into();
    match names.len().saturating_sub(SHOWN) {
        0 => shown,
        more => NoticeText::format("{names} and {n} more", [("names", shown), ("n", more.to_string().into())]),
    }
}

/// The part of a project a read notice is about, so an import says only what it takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ReadPart {
    AreaExpressions,
    Labels,
    Diagrams,
    /// Diagrams that won't show for their layer's aggregation or extrusion (#1596).
    HiddenDiagrams,
    Layouts,
    /// The maps' groups, projections, tile layers and attribute values.
    Maps,
    /// The project's other lists: reports, presentations, notebooks, models, ramps and the like.
    Items,
}

/// The most keys an unknown-keys notice names for each part; the rest are counted.
const MAX_UNKNOWN_NAMED: usize = 3;

/// The keys a project file has that this version doesn't read, by the part of the project each
/// is in: counted, and the first few kept by their place in the file (`maps.0.layers.2.glow`).
#[derive(Default)]
struct UnknownKeys {
    /// (part, map index for a key inside a map, place in the file), the first few of each part and
    /// map.
    named: Vec<(ReadPart, Option<usize>, String)>,
    /// How many keys each part (and each map) has.
    counted: std::collections::HashMap<(ReadPart, Option<usize>), usize>,
    /// Whether the header's `requires` was there.
    requires: bool,
}

impl UnknownKeys {
    /// Notes the key at `place` (serde_ignored's path, segments joined by dots).
    fn add(&mut self, place: &str) {
        // The header's `requires`, which `check_format` reads.
        if place == "requires" {
            self.requires = true;
            return;
        }
        let mut parts = place.split('.');
        let (part, map) = match parts.next() {
            Some("maps") => (ReadPart::Maps, parts.next().and_then(|i| i.parse().ok())),
            Some("layouts") => (ReadPart::Layouts, None),
            _ => (ReadPart::Items, None),
        };
        // The first few of each part and map, so an import that leaves some maps out still names
        // those of the maps it takes.
        let seen = self.counted.entry((part, map)).or_default();
        if *seen < MAX_UNKNOWN_NAMED {
            // A key from the file is shown on one line of plain text: controls and directional
            // marks flattened, as field names are.
            let shown: String = place.chars().map(rustgis_data::io::dbf_notice_char).collect();
            self.named.push((part, map, crate::project::short_name(&shown)));
        }
        *seen += 1;
    }

    /// One notice for each part with keys left out, leaving out keys in maps past `map_limit`
    /// (an import that doesn't take those maps says nothing of them).
    fn notices(self, map_limit: Option<usize>) -> Vec<(ReadPart, NoticeText)> {
        let kept = |map: &Option<usize>| map_limit.is_none_or(|limit| map.is_none_or(|i| i < limit));
        [ReadPart::Maps, ReadPart::Layouts, ReadPart::Items]
            .into_iter()
            .filter_map(|part| {
                let n: usize = self.counted.iter().filter(|((p, m), _)| *p == part && kept(m)).map(|(_, n)| n).sum();
                if n == 0 {
                    return None;
                }
                let named: Vec<&str> = self
                    .named
                    .iter()
                    .filter(|(p, m, _)| *p == part && kept(m))
                    .map(|(.., place)| place.as_str())
                    .take(MAX_UNKNOWN_NAMED)
                    .collect();
                let mut which = named.join(", ");
                if n > named.len() {
                    which = format!("{which} and {} more", n - named.len());
                }
                Some((
                    part,
                    NoticeText::format(
                        "{n} key(s) this version doesn't read were left out (from a newer RustGIS, another program or a hand edit): {which}",
                        [("n", n.to_string().into()), ("which", which.into())],
                    ),
                ))
            })
            .collect()
    }
}

/// A notice of what reading a project changed, with its loss code when it is a loss.
#[derive(Clone, Debug)]
pub(crate) struct ReadNotice {
    pub(crate) text: NoticeText,
    pub(crate) loss: Option<LossCode>,
    pub(crate) severity: rustgis_data::diagnostics::Severity,
}

impl ReadNotice {
    pub(crate) fn loss(code: LossCode, text: NoticeText) -> Self {
        ReadNotice { text, loss: Some(code), severity: rustgis_data::diagnostics::Severity::Warning }
    }

    /// Marks a notice whose layers all have a Needs attention row, so it makes no toast where
    /// the badge shows them.
    fn in_needs_attention(self) -> Self {
        ReadNotice { text: NoticeText::SourceAttention(Box::new(self.text)), ..self }
    }

    pub(crate) fn english(&self) -> String {
        self.text.english()
    }
}

impl From<NoticeText> for ReadNotice {
    fn from(text: NoticeText) -> Self {
        ReadNotice { text, loss: None, severity: rustgis_data::diagnostics::Severity::Info }
    }
}

impl From<String> for ReadNotice {
    fn from(text: String) -> Self {
        NoticeText::from(text).into()
    }
}

/// Every part: a whole project opened.
pub(crate) const ALL_PARTS: [ReadPart; 7] = [
    ReadPart::AreaExpressions,
    ReadPart::Labels,
    ReadPart::Diagrams,
    ReadPart::HiddenDiagrams,
    ReadPart::Layouts,
    ReadPart::Maps,
    ReadPart::Items,
];

/// The most layouts a project keeps (`layout.*` commands refuse to make more).
pub(crate) const MAX_LAYOUTS: usize = 200;
// A QGIS import makes at most as many layouts as a project holds.
const _: () = assert!(rustgis_map::qgis::MAX_LAYOUTS == MAX_LAYOUTS);

/// A name cut to 100 characters for a notice, so a long one can't crowd out the count (a
/// notice too long is withheld whole).
pub(crate) fn short_name(name: &str) -> String {
    match name.char_indices().nth(100) {
        Some((i, _)) => format!("{}…", name.get(..i).unwrap_or_default()),
        None => name.to_string(),
    }
}

/// The layouts `of` counts any repair in, as a notice names them ([`Tally::places`]).
fn layout_names(
    repairs: &[(String, rustgis_map::layout::LayoutRepairs)],
    of: impl Fn(&rustgis_map::layout::LayoutRepairs) -> usize,
) -> NoticeText {
    let mut layouts = Tally::default();
    for (name, r) in repairs {
        layouts.add(of(r), name);
    }
    layouts.places()
}

/// A count of one kind of repair and where it was made: the first few names (of maps, layers or
/// items) and how many there were in all.
#[derive(Clone, Debug, Default)]
pub(crate) struct Tally {
    count: usize,
    names: Vec<String>,
    places: usize,
    kinds: Vec<(usize, &'static str)>,
}

impl Tally {
    /// Adds `n` repairs made in `place`; nothing when `n` is 0.
    pub(crate) fn add(&mut self, n: usize, place: &str) {
        if n == 0 {
            return;
        }
        self.count = self.count.saturating_add(n);
        self.places += 1;
        if self.names.len() < 3 {
            self.names.push(place.to_string());
        }
    }

    /// Adds what `other` counted, keeping the first few names of both.
    pub(crate) fn absorb(&mut self, other: Tally) {
        self.count = self.count.saturating_add(other.count);
        self.places = self.places.saturating_add(other.places);
        self.names.extend(other.names.into_iter().take(3usize.saturating_sub(self.names.len())));
        self.kinds.extend(other.kinds);
    }

    /// Reports synchronous raster failures that have no background read to announce them, as
    /// [`LossCode::DroppedUnreadableLayer`]: the layer stays, without its data.
    pub(crate) fn raster_read_warning(&self) -> Option<ReadNotice> {
        self.read_warning("1 raster layer could not be read: {layers}", "{n} raster layers could not be read: {layers}")
            .map(ReadNotice::in_needs_attention)
    }

    fn read_warning(&self, one: &'static str, many: &'static str) -> Option<ReadNotice> {
        (self.count > 0).then(|| {
            ReadNotice::loss(
                LossCode::DroppedUnreadableLayer,
                NoticeText::format(
                    if self.count == 1 { one } else { many },
                    [("n", self.count.to_string().into()), ("layers", self.places())],
                ),
            )
        })
    }

    /// Adds `n` repairs of the kind of item `what` (as "notebook(s)"); nothing when `n` is 0.
    /// Every kind is named: a tally has a few kinds at most.
    fn add_kind(&mut self, n: usize, what: &'static str) {
        if n > 0 {
            self.count = self.count.saturating_add(n);
            self.places += 1;
            self.kinds.push((n, what));
        }
    }

    /// How many repairs there were.
    pub(crate) fn count(&self) -> usize {
        self.count
    }

    /// Literal project names and a translatable count of places beyond the first three.
    pub(crate) fn places(&self) -> NoticeText {
        let names: NoticeText = self.names.iter().map(|name| format!("\"{}\"", short_name(name))).collect::<Vec<_>>().join(", ").into();
        if self.places > 3 {
            NoticeText::format("{names} and {n} more", [("names", names), ("n", (self.places - 3).to_string().into())])
        } else {
            names
        }
    }

    /// A counted list whose item-kind labels are translated independently of saved names.
    fn kinds(&self) -> NoticeText {
        NoticeText::list(
            self.kinds
                .iter()
                .map(|(n, kind)| NoticeText::format("{n} {kind}", [("n", n.to_string().into()), ("kind", NoticeText::term(kind))])),
        )
    }
}

/// The same content notices for a standalone import, published only after it succeeds.
pub(crate) fn content_notices(repairs: rustgis_map::content::ContentRepairs, name: &str) -> Vec<NoticeText> {
    let mut done = Repaired::default();
    done.content(repairs, name);
    done.notices(name, "while importing the item").into_iter().map(|(_, n)| n.text).collect()
}

/// Successful tile additions use the same counted, redacted notices as project reads.
pub(crate) fn tile_notices(repairs: rustgis_map::tiles::TileRepairs, name: &str) -> Vec<ReadNotice> {
    let mut done = Repaired::default();
    done.tile(repairs, name);
    done.notices(name, "while checking the tile layer").into_iter().map(|(_, n)| n).collect()
}

/// What [`Project::repair`] removed, cut or renamed outside the layouts, for its notices.
#[derive(Default)]
struct Repaired {
    over_limit: Tally,
    models_removed: Tally,
    renamed: Tally,
    ramps_suffixed: Tally,
    groups_removed: Tally,
    members_removed: Tally,
    group_names_cut: Tally,
    group_settings: Tally,
    group_parents: Tally,
    group_anchors: Tally,
    content_text: Tally,
    content_filters: Tally,
    content_entries: Tally,
    content_images: Tally,
    content_settings: Tally,
    projection_lost: Tally,
    water_glint: Tally,
    water_shore: Tally,
    /// A map whose projection was lost has bookmarks, which stay in that projection's units.
    bookmarks_kept: bool,
    themes_removed: Tally,
    theme_entries_removed: Tally,
    theme_tile_entries_removed: Tally,
    themes_renamed: Tally,
    theme_tile_names_cut: Tally,
    tile_addresses: Tally,
    tile_entries: Tally,
    tile_styles: Tally,
    tile_text: Tally,
    tile_settings: Tally,
    tiles_removed: Tally,
    tiles_over_limit: Tally,
    values_cut: Tally,
}

impl Repaired {
    /// What a map's themes lost or had renamed to be read.
    fn themes(&mut self, done: rustgis_map::themes::ThemeRepairs, map: &str) {
        self.themes_removed.add(done.themes_removed, map);
        self.theme_entries_removed.add(done.entries_removed, map);
        self.theme_tile_entries_removed.add(done.tile_entries_removed, map);
        self.themes_renamed.add(done.renamed, map);
        self.theme_tile_names_cut.add(done.tile_names_cut, map);
    }

    /// Groups successful tile repairs by kind without keeping any saved addresses.
    fn tile(&mut self, repairs: rustgis_map::tiles::TileRepairs, name: &str) {
        self.tile_addresses.add(repairs.addresses, name);
        self.tile_entries.add(repairs.entries, name);
        self.tile_styles.add(repairs.styles, name);
        self.tile_text.add(repairs.text, name);
        self.tile_settings.add(repairs.settings, name);
    }

    /// Keeps loss kinds separate while aggregating affected item names across their clamps.
    fn content(&mut self, repairs: rustgis_map::content::ContentRepairs, name: &str) {
        self.content_text.add(repairs.text, name);
        self.content_filters.add(repairs.filters, name);
        self.content_entries.add(repairs.entries, name);
        self.content_images.add(repairs.images, name);
        self.content_settings.add(repairs.settings, name);
    }

    /// One deferred notice per kind: only trusted templates and kind labels are translated.
    fn notices(&self, name: &str, when: &'static str) -> Vec<(ReadPart, ReadNotice)> {
        let name = short_name(name);
        let mut notices: Vec<(ReadPart, ReadNotice)> = Vec::new();
        let mut say = |part, tally: &Tally, text: NoticeText| {
            if tally.count > 0 {
                notices.push((part, NoticeText::format("{name}: {message}", [("name", name.clone().into()), ("message", text)]).into()));
            }
        };
        let message = |key, t: &Tally, extra: Vec<(&'static str, NoticeText)>| {
            let mut args = vec![("n", t.count.to_string().into()), ("places", t.places()), ("when", NoticeText::term(when))];
            args.extend(extra);
            NoticeText::format(key, args)
        };
        let t = &self.over_limit;
        say(
            ReadPart::Items,
            t,
            message(
                "{kinds} beyond the {limit} of each a project holds removed {when}",
                t,
                vec![("kinds", t.kinds()), ("limit", MAX_ITEMS.to_string().into())],
            ),
        );
        for (t, key) in [
            (&self.content_text, "{n} report, presentation or notebook text field(s) shortened to supported limits {when} ({places})"),
            (&self.content_filters, "{n} report filter(s) shortened to 2000 characters; included records may change {when} ({places})"),
            (
                &self.content_entries,
                "{n} report field(s), group(s), statistic(s), section(s), presentation page(s) or notebook cell(s) beyond supported limits removed {when} ({places})",
            ),
            (&self.content_images, "{n} presentation picture(s) or video poster(s) beyond the size limit removed {when} ({places})"),
            (
                &self.content_settings,
                "{n} report or presentation page-size, timing or map-view setting(s) brought into supported ranges {when} ({places})",
            ),
        ] {
            say(ReadPart::Items, t, message(key, t, vec![]));
        }
        let t = &self.models_removed;
        say(ReadPart::Items, t, message("{n} deep-learning model(s) this version can't use removed {when} ({places})", t, vec![]));
        let t = &self.renamed;
        say(ReadPart::Items, t, message("names used more than once renamed with a number {when}: {kinds}", t, vec![("kinds", t.kinds())]));
        let t = &self.ramps_suffixed;
        say(
            ReadPart::Items,
            t,
            message("{n} color ramp(s) named like a built-in ramp renamed with \" (custom)\" {when} ({places})", t, vec![]),
        );
        let t = &self.groups_removed;
        say(
            ReadPart::Maps,
            t,
            message(
                "{n} layer group(s) with no id, a repeated id, an over-long address or beyond the limit removed {when} (in {places})",
                t,
                vec![],
            ),
        );
        let t = &self.members_removed;
        say(
            ReadPart::Maps,
            t,
            message(
                "{n} group member(s) for a missing layer, a layer already in another group or beyond the limit removed {when} (in {places})",
                t,
                vec![],
            ),
        );
        let t = &self.group_names_cut;
        say(ReadPart::Maps, t, message("{n} group name(s) cut to 200 characters {when} (in {places})", t, vec![]));
        let t = &self.group_settings;
        say(
            ReadPart::Maps,
            t,
            message(
                "{n} group transparency or scale-range setting(s) replaced or removed to fit supported values {when} (in {places})",
                t,
                vec![],
            ),
        );
        let t = &self.group_parents;
        say(ReadPart::Maps, t, message("{n} group(s) with an invalid parent moved to the top level {when} (in {places})", t, vec![]));
        let t = &self.water_glint;
        say(
            ReadPart::Maps,
            t,
            message("{n} terrain water glint(s) outside 0 to 1 brought into that range {when} (in {places})", t, vec![]),
        );
        let t = &self.water_shore;
        say(
            ReadPart::Maps,
            t,
            message("{n} terrain water shore band(s) outside 0 to 1 brought into that range {when} (in {places})", t, vec![]),
        );
        let t = &self.projection_lost;
        let bookmarks = if self.bookmarks_kept {
            NoticeText::term("; their bookmarks are still in the old projection's units")
        } else {
            String::new().into()
        };
        say(
            ReadPart::Maps,
            t,
            message(
                "{n} map(s) with a projection this version can't use drawn in Web Mercator from the whole world {when} ({places}){bookmarks}",
                t,
                vec![("bookmarks", bookmarks)],
            ),
        );
        for (t, key) in [
            (&self.tile_addresses, "{n} invalid, repeated or excess dated tile address(es) removed {when} ({places})"),
            (&self.tile_entries, "{n} invalid or excess tile layer-name or subdomain entry(ies) removed {when} ({places})"),
            (&self.tile_styles, "{n} unreadable tile style definition(s) removed {when}; the tiles keep their colours ({places})"),
            (&self.tile_text, "{n} tile address, name, attribution or identifier field(s) shortened or replaced {when} ({places})"),
        ] {
            say(ReadPart::Maps, t, message(key, t, vec![]));
        }
        let t = &self.tiles_removed;
        say(ReadPart::Maps, t, message("{n} tile layer(s) with an address that can't be used removed {when} ({places})", t, vec![]));
        let t = &self.tiles_over_limit;
        say(
            ReadPart::Maps,
            t,
            message(
                "{n} tile layer(s) beyond the {limit} a map holds removed {when} (in {places})",
                t,
                vec![("limit", rustgis_map::tiles::MAX_TILE_LAYERS.to_string().into())],
            ),
        );
        let t = &self.values_cut;
        say(
            ReadPart::Maps,
            t,
            message(
                "{n} feature(s) with more attribute values than their layer has fields lost the extra values {when} (in {places})",
                t,
                vec![],
            ),
        );
        let t = &self.group_anchors;
        if t.count > 0 {
            let text = message(
                "{n} empty group(s) with an invalid position anchor moved to the end of their level {when} (in {places})",
                t,
                vec![],
            );
            let full = NoticeText::format("{name}: {message}", [("name", name.clone().into()), ("message", text)]);
            notices.push((ReadPart::Maps, ReadNotice::loss(LossCode::DroppedReference, full)));
        }
        for (t, code, key) in [
            (&self.themes_removed, LossCode::DroppedOverLimit, "{n} map theme(s) past the 200 a map keeps removed {when} (in {places})"),
            (
                &self.theme_entries_removed,
                LossCode::DroppedOverLimit,
                "{n} map theme record(s) past the 10000 a theme keeps of each kind removed {when} (in {places})",
            ),
            (
                &self.theme_tile_entries_removed,
                LossCode::DroppedOverLimit,
                "{n} web tile layer record(s) past the 32 a map theme keeps removed {when} (in {places})",
            ),
            (
                &self.themes_renamed,
                LossCode::ChangedRepaired,
                "{n} map theme name(s) cut to 120 characters, filled in or numbered {when} (in {places})",
            ),
            (
                &self.theme_tile_names_cut,
                LossCode::ChangedTruncated,
                "{n} web tile layer name(s) in map themes cut to 120 characters {when} (in {places})",
            ),
        ] {
            if t.count > 0 {
                let full = NoticeText::format("{name}: {message}", [("name", name.clone().into()), ("message", message(key, t, vec![]))]);
                notices.push((ReadPart::Maps, ReadNotice::loss(code, full)));
            }
        }
        let t = &self.tile_settings;
        if t.count > 0 {
            let text = message(
                "{n} tile coverage, legend, hidden layer or numeric setting(s) left out or brought into range {when} ({places})",
                t,
                vec![],
            );
            let full = NoticeText::format("{name}: {message}", [("name", name.into()), ("message", text)]);
            notices.push((ReadPart::Maps, ReadNotice::loss(LossCode::ChangedRepaired, full)));
        }
        notices
    }
}

/// Read notices with loss codes for map theme repairs made while importing a standalone map file.
pub(crate) fn theme_repair_notices(
    project_name: &str,
    map_name: &str,
    when: &'static str,
    repairs: rustgis_map::themes::ThemeRepairs,
) -> Vec<ReadNotice> {
    let mut done = Repaired::default();
    done.themes(repairs, map_name);
    done.notices(project_name, when).into_iter().map(|(_, n)| n).collect()
}

/// The raster layers of `maps` whose shared embedded file the read couldn't find
/// (`embedded_same` naming no layer with one, or an id two layers have: a hand edit), left
/// without data: marks cleared, one counted notice by map, said as a `dropped.reference` loss.
/// `None` when there are none.
pub(crate) fn shared_files_lost<'a>(maps: impl Iterator<Item = &'a mut Map>) -> Option<NoticeText> {
    let mut lost = Tally::default();
    for m in maps {
        let mut n = 0;
        for r in m.layers.iter_mut().filter_map(|l| l.raster.as_mut()) {
            n += usize::from(std::mem::take(&mut r.embedded_lost));
        }
        lost.add(n, &m.name);
    }
    (lost.count > 0).then(|| {
        NoticeText::format(
            "{n} raster layer(s) sharing an embedded file the project doesn't hold for them were left without data (in {places})",
            [("n", lost.count.to_string().into()), ("places", lost.places())],
        )
    })
}

/// The loss said for legends whose levels a read left unset (#3676), counted.
pub(crate) const STYLES_UNREAD: &str =
    "{n} legend(s) whose title, layer-name or label weight, colour or size couldn't be read were left unset";

/// The loss said for layout elements whose halo a read couldn't take in full (#3722): how many,
/// and in which of `layouts`, each given with its count. `None` when there are none.
pub(crate) fn halos_unread_notice(layouts: &[(String, usize)]) -> Option<NoticeText> {
    let mut halos = Tally::default();
    for (name, n) in layouts {
        halos.add(*n, name);
    }
    (halos.count > 0).then(|| {
        NoticeText::format(
            "{n} layout element(s) had halo settings that couldn't be read as given, left at their defaults or brought into range (in {places})",
            [("n", halos.count.to_string().into()), ("places", halos.places())],
        )
    })
}

/// What a read says of the turns its layouts' elements gave and their kinds don't keep, by layout.
pub(crate) fn turns_dropped_notice(layouts: &[(String, usize)]) -> Option<NoticeText> {
    let mut turns = Tally::default();
    for (name, n) in layouts {
        turns.add(*n, name);
    }
    (turns.count > 0).then(|| {
        NoticeText::format(
            "{n} layout element(s) had a turn their kind doesn't keep, dropped (in {places})",
            [("n", turns.count.to_string().into()), ("places", turns.places())],
        )
    })
}

/// One notice per kind of change [`Project::repair`] made to the layouts of a project read from
/// its file, each with the loss code that names it: layouts beyond the limit, elements brought
/// into range or removed, page settings.
pub(crate) fn layout_notices(
    name: &str,
    when: &'static str,
    dropped: usize,
    repairs: &[(String, rustgis_map::layout::LayoutRepairs)],
) -> Vec<(LossCode, NoticeText)> {
    type Count = fn(&rustgis_map::layout::LayoutRepairs) -> usize;
    let name = short_name(name);
    let when = || NoticeText::term(when);
    let mut notices = Vec::new();
    if dropped > 0 {
        let said = NoticeText::format(
            "{name}: {n} layout(s) beyond the {max} a project holds removed {when}",
            [("name", name.clone().into()), ("n", dropped.to_string().into()), ("max", MAX_LAYOUTS.to_string().into()), ("when", when())],
        );
        notices.push((LossCode::DroppedOverLimit, said));
    }
    // One notice for what `of` counts, over every layout, naming those it counts any of.
    let mut say = |code: LossCode, key: &'static str, of: Count| {
        let n = repairs.iter().map(|(_, r)| of(r)).fold(0usize, usize::saturating_add);
        if n > 0 {
            let args =
                [("name", name.clone().into()), ("n", n.to_string().into()), ("when", when()), ("places", layout_names(repairs, of))];
            notices.push((code, NoticeText::format(key, args)));
        }
    };
    say(
        LossCode::ChangedRepaired,
        "{name}: {n} layout element(s) with a value out of range, a repeated id, an over-long name, a missing map frame reference, a repeated extent indicator, a background on a map frame, a map frame grid's coordinate system too long to keep, a shadow on an element that casts none, a text outline or fill that couldn't be read, letters with neither a fill nor an outline (filled again) or columns beside a legend's one row repaired {when} (in {places})",
        |r| r.elements_adjusted,
    );
    say(
        LossCode::ChangedCut,
        "{name}: {n} layout element(s) with a name, title, text, polygon or curve points, section lines, extent indicators, legend exclusions, scale bar unit labels or legend labels cut to their limits, or with map frame grids past the fourth left undrawn, {when} (in {places})",
        |r| r.elements_cut,
    );
    say(LossCode::DroppedOverLimit, "{name}: {n} layout element(s) beyond the 500 a layout holds removed {when} (in {places})", |r| {
        r.elements_over_limit
    });
    say(LossCode::DroppedReference, "{name}: {n} layout element(s) tied to a missing map frame removed {when} (in {places})", |r| {
        r.elements_removed.saturating_sub(r.elements_over_limit)
    });
    say(
        LossCode::ChangedRepaired,
        "{name}: the page size, guides, page colour or map series margin of {n} layout(s) adjusted {when} (in {places})",
        |r| r.page_adjusted,
    );
    say(
        LossCode::ChangedRepaired,
        "{name}: MGRS labels turned off on {n} map frame grid(s) that weren't measured grids in a WGS 84 UTM zone (named by its EPSG code) {when} (in {places})",
        |r| r.mgrs_off,
    );
    say(
        LossCode::ChangedRepaired,
        "{name}: {n} map frame grid(s) with a label position that couldn't be read, left inside the frame, {when} (in {places})",
        |r| r.label_positions_unread,
    );
    say(LossCode::DroppedReference, "{name}: the map series of {n} layout(s) removed, its map frame missing, {when} (in {places})", |r| {
        r.series_removed
    });
    say(
        LossCode::DroppedValue,
        "{name}: {n} layout element(s) with a font name that couldn't be kept left without one {when} (in {places})",
        |r| r.fonts_unread,
    );
    say(
        LossCode::DroppedPicture,
        "{name}: {n} layout picture(s) with an image too large to keep left without it {when} (in {places}): give each an image, or read it from its file again",
        |r| r.pictures_dropped,
    );
    notices
}

/// Renames names repeated (ignoring case) after their first use: "Tour", "Tour 2", …. Each base
/// name remembers the last number it gave, so many repeats cost no more than a few each.
/// Returns how many it renamed.
fn unique_names<'a>(names: impl Iterator<Item = &'a mut String>) -> usize {
    let mut seen = std::collections::HashSet::new();
    let mut next: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut renamed = 0;
    for name in names {
        if seen.insert(name.to_ascii_lowercase()) {
            continue;
        }
        renamed += 1;
        let base = name.clone();
        let k = next.entry(base.to_ascii_lowercase()).or_insert(1);
        loop {
            *k += 1;
            *name = format!("{base} {k}");
            if seen.insert(name.to_ascii_lowercase()) {
                break;
            }
        }
    }
    renamed
}

// Durable ownership is classified here so private fields cannot disappear from the inventory.
use crate::durable::{Durable, FieldMut, Leaf, Owner, Prepare};
use crate::notice_text::NoticeText;

impl Durable for Project {
    /// Offers classified whole fields once, before any live mutation.
    fn prepare(&self, p: &mut Prepare<'_>) {
        let Self {
            first_layer: _,
            removed_shared: _,
            read_notices: _,
            styles_unread: _,
            unread_rasters: _,
            converted_tile_settings: _,
            halos_unread: _,
            turns_dropped: _,
            format: _,
            name: _,
            origin_id: _,
            field_origin: _,
            given: _,
            maps,
            active_map: _,
            tables,
            next_table_id: _,
            gp_history,
            layouts: _,
            open_layout: _,
            folders: _,
            styles: _,
            ramps: _,
            tasks,
            gp_env: _,
            models,
            model_revisions: _,
            workspaces: _,
            link_views: _,
            thumbnail: _,
            jobs: _,
            offline_areas,
            reports: _,
            presentations,
            notebooks,
            dl_models: _,
            shared: _,
            data_stores: _,
            coordinate_system: _,
            crs_from_first_layer: _,
        } = self;
        for (i, v) in maps.iter().enumerate() {
            p.child(Owner::Map(i), v);
        }
        for (i, v) in offline_areas.iter().enumerate() {
            let OfflineArea { id: _, name, map: _, extent: _, created: _, synced: _, generation: _, returned: _, ids: _, conflicts, data } =
                v;
            p.child(Owner::Area(i), data);
            p.count_conflicts(name, conflicts);
        }
        for (i, v) in tables.iter().enumerate() {
            p.child(Owner::Table(i), v);
        }
        for (i, v) in tasks.iter().enumerate() {
            p.child(Owner::Task(i), v);
        }
        for (i, v) in models.iter().enumerate() {
            p.child(Owner::Model(i), v);
        }
        for (i, v) in gp_history.iter().enumerate() {
            p.child(Owner::History(i), v);
        }
        for (i, v) in notebooks.iter().enumerate() {
            p.child(Owner::Notebook(i), v);
        }
        for (i, v) in presentations.iter().enumerate() {
            p.child(Owner::Presentation(i), v);
        }
    }

    /// Resolves a prepared location through owned fields, without allocation or policy.
    fn field_mut(&mut self, owners: &[Owner], leaf: &Leaf) -> Option<FieldMut<'_>> {
        let (owner, rest) = owners.split_first()?;
        match owner {
            Owner::Map(i) => self.maps.get_mut(*i)?.field_mut(rest, leaf),
            Owner::Area(i) => self.offline_areas.get_mut(*i)?.data.field_mut(rest, leaf),
            Owner::Table(i) => self.tables.get_mut(*i)?.field_mut(rest, leaf),
            Owner::Task(i) => self.tasks.get_mut(*i)?.field_mut(rest, leaf),
            Owner::Model(i) => self.models.get_mut(*i)?.field_mut(rest, leaf),
            Owner::History(i) => self.gp_history.get_mut(*i)?.field_mut(rest, leaf),
            Owner::Notebook(i) => self.notebooks.get_mut(*i)?.field_mut(rest, leaf),
            Owner::Presentation(i) => self.presentations.get_mut(*i)?.field_mut(rest, leaf),
            Owner::Graph => None,
        }
    }
}

impl Durable for Table {
    /// Offers classified whole fields once, before any live mutation.
    fn prepare(&self, p: &mut Prepare<'_>) {
        let Self { id: _, dataset, definition_query: _, instance_id: _, selection: _ } = self;
        let Dataset {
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
            p.string(Leaf::Table, v, true, rustgis_map::paths::is_local(v));
        }
        p.count_numbers(dataset);
    }

    /// Resolves a prepared location through owned fields, without allocation or policy.
    fn field_mut(&mut self, owners: &[Owner], leaf: &Leaf) -> Option<FieldMut<'_>> {
        if owners.is_empty() && *leaf == Leaf::Table { self.dataset.source.as_mut().map(FieldMut::Text) } else { None }
    }
}

impl Durable for Task {
    /// Offers classified whole fields once, before any live mutation.
    fn prepare(&self, p: &mut Prepare<'_>) {
        let Self { name: _, description: _, steps } = self;
        for (i, TaskStep { title: _, instructions: _, command, params }) in steps.iter().enumerate() {
            p.command(Leaf::Task(i), Leaf::TaskCommand(i), command, params);
        }
    }

    /// Resolves a prepared location through owned fields, without allocation or policy.
    fn field_mut(&mut self, owners: &[Owner], leaf: &Leaf) -> Option<FieldMut<'_>> {
        if !owners.is_empty() {
            return None;
        }
        match leaf {
            Leaf::Task(i) => Some(FieldMut::Json(&mut self.steps.get_mut(*i)?.params)),
            Leaf::TaskCommand(i) => Some(FieldMut::Text(&mut self.steps.get_mut(*i)?.command)),
            _ => None,
        }
    }
}

impl Durable for Model {
    /// Offers classified whole fields once, before any live mutation.
    fn prepare(&self, p: &mut Prepare<'_>) {
        let Self { name: _, steps, graph } = self;
        for (i, ModelStep { tool, params }) in steps.iter().enumerate() {
            p.tool(Leaf::ModelStep(i), Leaf::ModelStepTool(i), tool, params);
        }
        if let Some(g) = graph {
            p.child(Owner::Graph, g);
        }
    }

    /// Resolves a prepared location through owned fields, without allocation or policy.
    fn field_mut(&mut self, owners: &[Owner], leaf: &Leaf) -> Option<FieldMut<'_>> {
        if let Some((Owner::Graph, rest)) = owners.split_first() {
            return self.graph.as_mut()?.field_mut(rest, leaf);
        }
        if !owners.is_empty() {
            return None;
        }
        match leaf {
            Leaf::ModelStep(i) => Some(FieldMut::Json(&mut self.steps.get_mut(*i)?.params)),
            Leaf::ModelStepTool(i) => Some(FieldMut::Text(&mut self.steps.get_mut(*i)?.tool)),
            _ => None,
        }
    }
}

impl Durable for ModelGraph {
    /// Offers classified whole fields once, before any live mutation.
    fn prepare(&self, p: &mut Prepare<'_>) {
        let Self { nodes, edges: _ } = self;
        for (i, ModelNode { id: _, kind: _, x: _, y: _, layer: _, tool, params, name: _ }) in nodes.iter().enumerate() {
            p.tool(Leaf::ModelNode(i), Leaf::ModelNodeTool(i), tool.as_deref().unwrap_or(""), params);
        }
    }

    /// Resolves a prepared location through owned fields, without allocation or policy.
    fn field_mut(&mut self, owners: &[Owner], leaf: &Leaf) -> Option<FieldMut<'_>> {
        if !owners.is_empty() {
            return None;
        }
        match leaf {
            Leaf::ModelNode(i) => Some(FieldMut::Json(&mut self.nodes.get_mut(*i)?.params)),
            Leaf::ModelNodeTool(i) => self.nodes.get_mut(*i)?.tool.as_mut().map(FieldMut::Text),
            _ => None,
        }
    }
}

/// Enforces the opening bound inside the formatter, before any destination is replaced.
fn project_text(p: &Project) -> Result<String, String> {
    let max = max_bytes();
    json_within(p, max)?.ok_or_else(|| too_large_to_save(max))
}

/// What stops [`write_json_within`] at its limit.
#[derive(Debug)]
struct PastLimit;

impl std::fmt::Display for PastLimit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("past the limit")
    }
}

impl std::error::Error for PastLimit {}

/// `value` written to `out` as JSON as it is made, so its text is never held whole: stopped with
/// an error once it passes `max` bytes ([`save_error`] says why) and by Cancel between pieces of
/// it (the first piece, then every 8 MiB). Returns the identity of the text written
/// ([`crate::durable::Identifying`]).
fn write_json_within<T: Serialize + ?Sized>(value: &T, out: impl std::io::Write, max: u64) -> std::io::Result<(usize, u64)> {
    struct Capped<W> {
        out: W,
        id: crate::durable::Identifying,
        written: u64,
        max: u64,
        /// Where Cancel was last looked at.
        checked: Option<u64>,
    }
    impl<W: std::io::Write> std::io::Write for Capped<W> {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            if self.written.saturating_add(b.len() as u64) > self.max {
                return Err(std::io::Error::other(PastLimit));
            }
            if self.checked.is_none_or(|at| self.written.saturating_sub(at) >= 8 << 20) {
                self.checked = Some(self.written);
                rustgis_data::progress::check().map_err(std::io::Error::other)?;
            }
            let n = self.out.write(b)?;
            self.id.update(b.get(..n).unwrap_or(b));
            self.written = self.written.saturating_add(n as u64);
            Ok(n)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            self.out.flush()
        }
    }
    // How long the text will be isn't known until it is made: the progress shows it busy.
    rustgis_data::progress::begin(0);
    // The serializer writes a few bytes at a time: gathered before they are counted, hashed and staged.
    let mut w =
        std::io::BufWriter::with_capacity(64 << 10, Capped { out, id: crate::durable::Identifying::new(), written: 0, max, checked: None });
    serde_json::to_writer(&mut w, value).map_err(std::io::Error::from)?;
    let mut capped = w.into_inner().map_err(std::io::IntoInnerError::into_error)?;
    std::io::Write::flush(&mut capped.out)?;
    Ok(capped.id.finish())
}

/// What a save that failed to write `path` says: that the project is too large past `max`
/// ([`write_json_within`]), else the error.
fn save_error(e: &std::io::Error, path: &Path, max: u64) -> String {
    if e.get_ref().is_some_and(|inner| inner.is::<PastLimit>()) {
        too_large_to_save(max)
    } else {
        crate::cmd::exports::io_error(e, format_args!("could not save {}", path.display()))
    }
}

/// Why a project whose text passes `max` bytes isn't saved.
pub(crate) fn too_large_to_save(max: u64) -> String {
    format!("the project is too large to save (maximum {})", limit_said(max))
}

#[cfg(test)]
mod requires_tests {
    use super::*;

    fn requires(names: serde_json::Value) -> Requires {
        serde_json::from_value::<FileFormat>(serde_json::json!({"format": 2, "requires": names})).map(|h| h.requires).unwrap_or_default()
    }

    /// At most [`MAX_REQUIRES`] entries are read, and a long name keeps only its start.
    #[test]
    fn requires_is_read_within_its_bounds() {
        let names = |n: usize| serde_json::Value::from((0..n).map(|i| format!("c{i}")).collect::<Vec<_>>());
        assert!(matches!(requires(names(MAX_REQUIRES)), Requires::Names(n) if n.len() == MAX_REQUIRES));
        assert!(matches!(requires(names(MAX_REQUIRES + 1)), Requires::TooMany));
        // A name of a million characters is kept as its first 128 bytes and `…`; a long name of
        // characters of three bytes is cut on a boundary, and a short one kept whole.
        let Requires::Names(n) = requires(serde_json::json!(["y".repeat(1_000_000), "名".repeat(50), "名".repeat(42)])) else { panic!() };
        assert_eq!(n[0], format!("{}…", "y".repeat(MAX_CAPABILITY_BYTES)));
        assert_eq!(n[1], format!("{}…", "名".repeat(42)));
        assert_eq!(n[2], "名".repeat(42));
        // The first entry that isn't a name ends the reading.
        assert!(matches!(requires(serde_json::json!(["a", 1, "b"])), Requires::NotNames));
    }
}

#[cfg(test)]
mod limit_tests {
    use super::*;

    const GIB: u64 = 1 << 30;

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_same_size_rewrite_invalidates_the_read_revision() {
        let path = std::env::temp_dir().join(format!("rustgis-project-rewrite-{}.rgis", std::process::id()));
        std::fs::write(&path, b"original").unwrap();
        let file = std::fs::File::open(&path).unwrap();
        let before = file.metadata().unwrap();
        assert!(read_revision_matches(&file, &before, 8));

        std::fs::write(&path, b"modified").unwrap();
        let writer = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        writer.set_modified(before.modified().unwrap() - std::time::Duration::from_secs(60)).unwrap();
        drop(writer);
        assert_eq!(file.metadata().unwrap().len(), 8);
        assert!(!read_revision_matches(&file, &before, 8));
        drop(file);
        std::fs::remove_file(&path).unwrap();
    }

    /// A quarter of the memory, at 3 bytes a byte of project: a twelfth of it, from 512 MiB to
    /// 4 GiB; 512 MiB where the memory isn't known (the browser).
    #[test]
    fn the_project_limit_follows_the_memory() {
        assert_eq!(max_bytes_for(None), BYTES_FLOOR);
        assert_eq!(max_bytes_for(Some(5 * GIB)), BYTES_FLOOR, "never below the floor");
        // Within this build's ceiling: a 32-bit build stays at the floor.
        let within = |v: u64| v.clamp(BYTES_FLOOR, ceiling());
        assert_eq!(max_bytes_for(Some(16 * GIB)), within(16 * GIB / 12));
        assert_eq!(max_bytes_for(Some(32 * GIB)), within(32 * GIB / 12));
        assert_eq!(max_bytes_for(Some(48 * GIB)), ceiling());
        assert_eq!(max_bytes_for(Some(1024 * GIB)), ceiling(), "never above the ceiling");
        assert_eq!(max_bytes_for(Some(u64::MAX)), ceiling(), "no overflow");
        // The 659 MiB project of #1615 opens on a computer sold as 16 GB, which reports less (in a
        // 64-bit build, as the app is).
        if usize::BITS >= 64 {
            assert!(max_bytes_for(Some(15 * GIB)) > 659 << 20);
            assert_eq!(ceiling(), BYTES_CEILING);
        } else {
            assert_eq!(ceiling(), BYTES_FLOOR);
        }
        let max = max_bytes();
        assert!((BYTES_FLOOR..=BYTES_CEILING).contains(&max), "{max}");
        // The memory named for a refused file is enough to open it, and not much more.
        let size: u64 = 659 << 20;
        let needed = memory_for(size).div_ceil(GIB) * GIB;
        if usize::BITS >= 64 {
            assert!(max_bytes_for(Some(needed)) >= size && max_bytes_for(Some(needed - GIB)) < size);
        }
        assert_eq!(needed / GIB, 8);
    }

    /// Writing stops at the limit: what comes after it is never serialized.
    #[test]
    fn serializing_stops_at_the_limit() {
        struct Probe<'a>(&'a std::cell::Cell<bool>);
        impl Serialize for Probe<'_> {
            fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                self.0.set(true);
                s.serialize_unit()
            }
        }
        let visited = std::cell::Cell::new(false);
        let v = ("x".repeat(100), Probe(&visited));
        assert_eq!(json_within(&v, 50).ok(), Some(None));
        assert!(!visited.get(), "the value after the limit was serialized");
        assert!(json_within(&v, 1000).ok().flatten().is_some() && visited.get());
    }

    /// The text stops at the limit: whole within it, none past it, never built past it.
    #[test]
    fn json_is_never_built_past_the_limit() {
        let v = serde_json::json!({"a": "x".repeat(100)});
        let whole = serde_json::to_string(&v).unwrap_or_default();
        assert_eq!(json_within(&v, whole.len() as u64).ok().flatten(), Some(whole.clone()));
        assert_eq!(json_within(&v, whole.len() as u64 - 1).ok(), Some(None));
    }
}

#[cfg(test)]
mod login_binding_tests {
    use super::*;

    #[test]
    fn a_near_limit_encoded_legend_survives_save_and_recovery_unbinding() {
        use rustgis_data::{login_address, ogc::Legend};
        let document = login_address::bind("0123456789abcdef", "https://maps.test", "https://maps.test/wms").unwrap();
        let prefix = "https://maps.test/legend?name=";
        let raw = format!("{prefix}{}x", " ".repeat(rustgis_map::tiles::MAX_LEGEND_URL - prefix.len() - 1));
        let bound = login_address::inherit(&document, &raw);
        let mut tile = rustgis_map::TileLayer::new("Legend", rustgis_map::tiles::TileKind::Raster, "https://maps.test/{z}/{x}/{y}.png");
        tile.legends = rustgis_map::tiles::checked_legends([Legend { url: bound.clone(), ..Default::default() }]);
        assert_eq!(tile.legends.len(), 1);
        let mut project = Project::default();
        project.map_mut().tiles.push(tile);
        let (saved, _) = project.saved_text(None).unwrap();
        for text in [saved, project.recovery_text().unwrap()] {
            assert!(!text.contains(login_address::PREFIX));
            let opened = Project::from_json(&text).unwrap();
            let legends = &opened.map().tiles[0].legends;
            assert_eq!(legends.len(), 1, "unbinding must not make an accepted legend too long");
            assert_eq!(legends[0].url, login_address::inner(&bound));
        }
    }

    #[test]
    fn saves_and_imports_strip_runtime_capabilities_including_recorded_urls() {
        let url = rustgis_data::login_address::bind(
            "0123456789abcdef",
            "https://project757.example.org",
            "https://project757.example.org/tiles/{z}/{x}/{y}.png",
        )
        .unwrap();
        let mut project = Project::default();
        project.map_mut().tiles.push(rustgis_map::TileLayer::new("Bound", rustgis_map::tiles::TileKind::Raster, &url));
        project.tasks.push(Task {
            name: "Recorded".into(),
            description: String::new(),
            steps: vec![TaskStep {
                title: "Add".into(),
                instructions: String::new(),
                command: "map.addTiles".into(),
                params: serde_json::json!({"url": url, "connection": "saved-id"}),
            }],
        });
        let forged = serde_json::to_string(&project).unwrap();
        let (saved, _) = project.saved_text(None).unwrap();
        assert!(!saved.contains(rustgis_data::login_address::PREFIX));
        assert_eq!(project.map().tiles[0].url, url);
        for text in [&saved, &forged] {
            let opened = Project::from_json(text).unwrap();
            assert_eq!(opened.map().tiles[0].url, rustgis_data::login_address::inner(&url));
            assert_eq!(opened.tasks[0].steps[0].params["url"], rustgis_data::login_address::inner(&url));
            assert_eq!(opened.tasks[0].steps[0].params["connection"], "saved-id");
        }
        let recovery = project.recovery_text().unwrap();
        assert!(!recovery.contains(rustgis_data::login_address::PREFIX));
    }

    fn bound(url: &str) -> String {
        rustgis_data::login_address::bind("0123456789abcdef", "https://project757.example.org", url).unwrap()
    }

    fn tiles(name: &str, url: &str, connection: &str) -> rustgis_map::TileLayer {
        let mut t = rustgis_map::TileLayer::new(name, rustgis_map::tiles::TileKind::Raster, url);
        t.connection = connection.into();
        t
    }

    #[test]
    fn recorded_parameters_are_not_layer_addresses() {
        let mut project = Project::default();
        let note = "https://user@project757.example.org/data.csv#part";
        project.tasks.push(Task {
            name: "Recorded".into(),
            description: String::new(),
            steps: vec![TaskStep {
                title: "Add".into(),
                instructions: String::new(),
                command: "layer.addUrl".into(),
                params: serde_json::json!({"url": note}),
            }],
        });
        assert!(project.addresses_mut().is_empty());
        let (saved, stripped) = project.saved_text(None).unwrap();
        assert_eq!(stripped.layer_addresses(), 0);
        assert_eq!(Project::from_json(&saved).unwrap().tasks[0].steps[0].params["url"], note);
    }

    /// String nesting is independent of JSON depth and must never consume the thread's stack.
    #[test]
    fn hostile_nested_templates_in_recorded_parameters_do_not_recurse() {
        let prefix = "pmtiles:x@".repeat(16_384);
        let plain = "https://project757.example.org/data.csv";
        let clean = format!("{prefix}{plain}");
        let mut project = Project::default();
        project.tasks.push(Task {
            name: "Nested".into(),
            description: String::new(),
            steps: vec![TaskStep {
                title: "Read".into(),
                instructions: String::new(),
                command: "layer.addUrl".into(),
                params: serde_json::json!({"url":format!("{prefix}{}", bound(plain)),"clean":clean}),
            }],
        });
        let text = serde_json::to_string(&project).unwrap();
        let opened = Project::from_json(&text).unwrap();
        assert_eq!(opened.tasks[0].steps[0].params["url"], clean);
        assert_eq!(opened.tasks[0].steps[0].params["clean"], clean);
    }

    #[test]
    fn embedded_recorded_bindings_are_removed_from_saves_recovery_and_exports() {
        let first = "https://project757.example.org/first.csv?token=ordinary#part";
        let second = "https://project757.example.org/second.csv";
        let note = format!("préface [{}], then [{}]; tail", bound(first), bound(second));
        let plain = format!("préface [{first}], then [{second}]; tail");
        let clean = "ordinary abc123 https://user@project757.example.org/data.csv?token=abc123#part";
        let params = serde_json::json!({"nested": [{"note": note}], "clean": clean});
        let mut session = crate::Session::new(Project::default());
        session
            .run(
                "task.new",
                &serde_json::json!({"name": "Recorded", "steps": [{"title": "Read", "command": "layer.addUrl", "params": params}]}),
            )
            .unwrap();
        session.run("model.new", &serde_json::json!({"name": "Recorded", "steps": [{"tool": "buffer", "params": params}]})).unwrap();
        session.project.gp_history.push(GpRecord {
            tool: "Recorded".into(),
            id: "buffer".into(),
            params: params.clone(),
            command: Some(("layer.addUrl".into(), params.clone())),
            at: 0,
            ok: true,
            messages: Vec::new(),
            millis: 0,
            outputs: Vec::new(),
        });
        let forged = serde_json::to_string(&session.project).unwrap();
        let (saved, stripped) = session.project.saved_text(None).unwrap();
        assert_eq!(stripped.layer_addresses(), 0);
        let recovery = session.project.clone().recovery_text().unwrap();
        for text in [&saved, &recovery] {
            assert!(!text.contains(rustgis_data::login_address::PREFIX));
            assert!(!text.contains("0123456789abcdef"));
        }
        for text in [&saved, &recovery, &forged] {
            let mut opened = Project::from_json(text).unwrap();
            for value in opened.recorded_mut() {
                assert!(!value.contains(rustgis_data::login_address::PREFIX));
                assert!(value.as_str() == plain || value.as_str() == clean, "{value}");
            }
            assert_eq!(opened.tasks[0].steps[0].params["nested"][0]["note"], plain);
            assert_eq!(opened.models[0].steps[0].params["nested"][0]["note"], plain);
            assert_eq!(opened.gp_history[0].params["nested"][0]["note"], plain);
            assert_eq!(opened.gp_history[0].command.as_ref().unwrap().1["nested"][0]["note"], plain);
        }
        let path = std::env::temp_dir().join(format!("recorded-text-757-{}.rgistask", std::process::id()));
        session.run("task.save", &serde_json::json!({"task": "Recorded", "path": path.to_string_lossy()})).unwrap();
        let task = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        let model = session.run("model.export", &serde_json::json!({"model": "Recorded"})).unwrap();
        for text in [task.as_str(), model["text"].as_str().unwrap()] {
            assert!(!text.contains(rustgis_data::login_address::PREFIX));
            assert!(!text.contains("0123456789abcdef"));
            assert!(text.contains(&plain));
            assert!(text.contains(clean));
        }
        assert_eq!(session.project.tasks[0].steps[0].params, params);
        assert_eq!(session.project.models[0].steps[0].params, params);
        assert_eq!(session.project.gp_history[0].params, params);
        assert_eq!(session.project.gp_history[0].command.as_ref().unwrap().1, params);
    }

    #[test]
    fn recorded_binding_scanner_preserves_malformed_and_wrapped_values() {
        let public = "https://project757.example.org/archive.pmtiles";
        let url = bound(public);
        for (wrapped, plain) in [
            (format!("pmtiles:{{z}}/{{x}}/{{y}}@{url}"), format!("pmtiles:{{z}}/{{x}}/{{y}}@{public}")),
            (format!("rustgis-s3:0123456789abcdef:0::{url}"), format!("rustgis-s3:0123456789abcdef:0::{public}")),
        ] {
            let mut value = wrapped;
            clear_login_bindings([&mut value]);
            assert_eq!(value, plain);
        }
        let malformed = [
            "rustgis-login:nothex:5:https://project757.example.org/path",
            "rustgis-login:0123456789abcdef:999999999999999999999999:https://project757.example.org/path",
            "rustgis-login:0123456789abcdef:1:é:https://project757.example.org/path",
            "rustgis-login:0123456789abcdef:9999:short",
        ];
        for bad in malformed {
            let mut unchanged = bad.to_string();
            clear_login_bindings([&mut unchanged]);
            assert_eq!(unchanged, bad);
            let mut mixed = format!("before {bad} then {url} after");
            clear_login_bindings([&mut mixed]);
            assert_eq!(mixed, format!("before {bad} then {public} after"));
        }
        let mut long = format!("{} {url} {}", "é".repeat(20_000), "tail ".repeat(4_000));
        clear_login_bindings([&mut long]);
        assert_eq!(long, format!("{} {public} {}", "é".repeat(20_000), "tail ".repeat(4_000)));
    }

    #[test]
    fn recorded_bare_origins_keep_prose_punctuation_and_validate_the_binding() {
        for (origin, url) in [
            ("https://project757.example.org", "https://project757.example.org"),
            ("https://project757.example.org", "HTTPS://PROJECT757.EXAMPLE.ORG.:443"),
            ("https://project757.example.org:8443", "https://project757.example.org:8443"),
            ("https://[::1]", "https://[::1]"),
            ("https://[::1]", "HTTPS://[0:0:0:0:0:0:0:1]:443"),
        ] {
            let bound = rustgis_data::login_address::bind("0123456789abcdef", origin, url).unwrap();
            for (left, right) in [("[", "]"), ("(", ")"), ("\"", "\""), ("[{(", ")}];"), ("", "!")] {
                let mut text = format!("before {left}{bound}{right} after");
                clear_login_bindings([&mut text]);
                assert_eq!(text, format!("before {left}{url}{right} after"));
            }
        }
        let origin = "https://project757.example.org";
        for invalid in [
            format!("rustgis-login:0123456789abcdef:{}:{origin}:https://foreign757.example.org", origin.len()),
            format!("rustgis-login:nothex:{}:{origin}:{origin}", origin.len()),
            format!("rustgis-login:0123456789abcdef:99999999999999999999:{origin}:{origin}"),
        ] {
            let original = format!("before [{invalid}] after");
            let mut text = original.clone();
            clear_login_bindings([&mut text]);
            assert_eq!(text, original);
        }
    }

    #[test]
    fn a_malformed_wrapper_is_withheld_at_durable_output() {
        let bad = "rustgis-login:nothex:5:https://project757.example.org/{z}/{x}/{y}.png";
        let mut project = Project::default();
        project.tasks.push(Task {
            name: "Recorded".into(),
            description: String::new(),
            steps: vec![TaskStep {
                title: "Add".into(),
                instructions: String::new(),
                command: "map.addTiles".into(),
                params: serde_json::json!({"url": bad}),
            }],
        });
        let (saved, report) = project.saved_text(None).unwrap();
        // Inspect the durable bytes: from_json may restore a credential edit from this
        // process's explicit-save cache, including an invalid address that still cannot run.
        let written: serde_json::Value = serde_json::from_str(&saved).unwrap();
        assert_eq!(written["tasks"][0]["steps"][0]["params"]["url"], rustgis_data::login_address::PREFIX);
        assert_eq!((report.withheld, report.steps, report.layer_addresses()), (1, 1, 0));
        assert_eq!(report.notices().len(), 2, "the withheld slot and affected executable step are distinct report dimensions");
        assert_eq!(project.tasks[0].steps[0].params["url"], bad, "the live project is restored");
        let mut address = bad.to_string();
        clear_login_bindings([&mut address]);
        assert_eq!(address, bad);
    }

    #[test]
    fn only_lost_secrets_are_counted_when_saving() {
        let plain = "https://project757.example.org/{z}/{x}/{y}.png";
        let mut project = Project::default();
        project.map_mut().tiles.push(tiles("Recorded", &bound(plain), "saved-id"));
        assert_eq!(
            project.saved_text(None).unwrap().1.layer_addresses(),
            0,
            "a layer that records its connection asks for the login again"
        );

        project.map_mut().tiles.push(tiles("Unrecorded", &bound(plain), ""));
        assert_eq!(project.saved_text(None).unwrap().1.layer_addresses(), 1, "a bound layer with no connection can't ask for one");

        project.map_mut().tiles.clear();
        project.map_mut().tiles.push(tiles("Token", &format!("{plain}?token=abc123"), ""));
        assert_eq!(project.saved_text(None).unwrap().1.layer_addresses(), 1, "a real token is still lost");

        project.map_mut().tiles.clear();
        project.map_mut().tiles.push(tiles("Both", &bound(&format!("{plain}?token=abc123")), "saved-id"));
        assert_eq!(project.saved_text(None).unwrap().1.layer_addresses(), 1, "the token under a binding is lost too");

        project.map_mut().tiles.clear();
        project.map_mut().tiles.push(tiles("Unrecorded token", &bound(&format!("{plain}?token=abc123")), ""));
        assert_eq!(project.saved_text(None).unwrap().1.layer_addresses(), 1, "a bound layer with no connection and a token is one layer");

        project.map_mut().tiles.clear();
        let legend = "https://project757.example.org/legend.png";
        let mut tile = tiles("Legend only", plain, "");
        tile.legends = vec![rustgis_data::ogc::Legend { url: bound(legend), ..Default::default() }; 2];
        project.map_mut().tiles.push(tile);
        let (saved, report) = project.saved_text(None).unwrap();
        assert_eq!(report.layer_addresses(), 1, "several lost legend logins count their tile once");
        assert_eq!(project.map().tiles[0].legends[0].url, bound(legend), "the live login is restored");
        assert_eq!(Project::from_json(&saved).unwrap().map().tiles[0].legends[0].url, legend, "a saved binding is never restored");

        project.map_mut().tiles[0].legends.clear();
        project.map_mut().tiles[0].time_url = Some(bound(plain));
        assert_eq!(project.saved_text(None).unwrap().1.layer_addresses(), 1, "an unrecorded time URL loses its login too");
        project.map_mut().tiles[0].time_url = None;
        project.map_mut().tiles[0].time_urls = vec![(0.0, bound(plain)), (1.0, bound(plain))];
        assert_eq!(project.saved_text(None).unwrap().1.layer_addresses(), 1, "dated URLs count their tile once");
        project.map_mut().tiles[0].time_urls.clear();
        assert_eq!(project.saved_text(None).unwrap().1.layer_addresses(), 0, "a clean tile loses no login");
    }
}

#[cfg(test)]
#[test]
fn opening_a_ragged_table_bounds_dense_padding() {
    let fixture = include_str!("../../../schema/fixtures/ragged_table.rgis");
    let clean = Project::from_json(fixture).unwrap();
    let read = &clean.tables[0].dataset.features;
    assert_eq!(read.value(0, 0), &rustgis_data::Value::Null);
    assert_eq!(read.value(1, 0), &rustgis_data::Value::Text("Second".into()));

    // A small file with one wide row would otherwise allocate over 512 MiB of padding.
    let mut expanded: serde_json::Value = serde_json::from_str(fixture).unwrap();
    let mut rows = vec![expanded["tables"][0]["features"][0].clone(); 6_000];
    rows.push(serde_json::json!({"id": 6001, "geometry": null, "attrs": vec!["Null"; 5000]}));
    expanded["tables"][0]["features"] = serde_json::Value::Array(rows);
    let error = Project::from_json(&expanded.to_string()).unwrap_err();
    assert!(error.contains("too much attribute padding"), "{error}");
}

/// #5388: a file whose shapes are empty or one-point parts opens to many times its size.
#[cfg(test)]
#[test]
fn a_document_of_empty_parts_is_refused_before_it_takes_the_memory() {
    let layer = |geometry: &str, part: &str| {
        let shape = format!(r#"{{"{geometry}":[{}]}}"#, vec![part; 50_000].join(","));
        let data = rustgis_data::Dataset::new("Crafted", rustgis_data::GeometryType::Polygon, Vec::new());
        let mut layer = serde_json::to_value(rustgis_map::Layer::new(1, data)).unwrap();
        layer["dataset"]["features"] = serde_json::json!([{"id": 1, "geometry": "SHAPE", "attrs": []}]);
        layer.to_string().replace("\"SHAPE\"", &shape)
    };
    let ring = r#"[[{"x":0.0,"y":0.0},{"x":1.0,"y":0.0},{"x":1.0,"y":1.0},{"x":0.0,"y":0.0}]]"#;
    let five_point_ring = r#"[[{"x":0.0,"y":0.0},{"x":1.0,"y":0.0},{"x":1.0,"y":1.0},{"x":0.0,"y":1.0},{"x":0.0,"y":0.0}]]"#;
    let project = |layer: &str| {
        let mut p = serde_json::to_value(Project::default()).unwrap();
        p["maps"][0]["layers"] = serde_json::json!(["LAYER"]);
        p.to_string().replace("\"LAYER\"", layer)
    };
    let map = |layer: &str| {
        let mut m = serde_json::to_value(Map::new("Crafted")).unwrap();
        m["layers"] = serde_json::json!(["LAYER"]);
        m.to_string().replace("\"LAYER\"", layer)
    };
    let group = |layer: &str| format!(r#"{{"format":2,"requires":["layer-group"],"groups":[],"layers":[{layer}]}}"#);
    let run = |command: &str, text: &str| {
        let mut s = crate::Session::new(Project::default());
        s.run(command, &serde_json::json!({ "text": text })).map(|_| ()).map_err(|e| e.to_string())
    };
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let dir = Cleanup(std::env::temp_dir().join(format!("rustgis-empty-parts-{}", std::process::id())));
    std::fs::create_dir_all(&dir.0).unwrap();
    let path = dir.0.join("crafted.rgis");
    let open_file = |text: &str| {
        std::fs::write(&path, text).unwrap();
        with_stream_from(0, || Project::load(&path)).map(|_| ())
    };
    for (geometry, part) in [("Polygon", "[]"), ("Polygon", "[[]]"), ("Polygon", "[[[0,0]]]"), ("Line", "[]"), ("Line", "[[0,0]]")] {
        let layer = layer(geometry, part);
        let (project, map, group) = (project(&layer), map(&layer), group(&layer));
        // As large as a document may be here, the empty parts take over four times it.
        with_max_bytes(project.len().max(map.len()) as u64, || {
            for (what, read) in [
                ("project's", Project::from_json(&project).map(|_| ())),
                ("project's", open_file(&project)),
                ("layer file's", run("layer.addLayerFile", &layer)),
                ("layer file's", run("layer.addLayerFile", &group)),
                ("map file's", run("map.import", &map)),
                ("layer file's", run("style.import", &layer)),
            ] {
                let error = read.unwrap_err();
                assert!(error.contains(what) && error.contains("shapes take too much memory"), "{geometry} {part}: {error}");
            }
            // What a saved command keeps of it can't be checked for credentials, so none of it is kept.
            for (cmd, text) in [("project.openText", &project), ("map.import", &map)] {
                let (clean, report) = crate::roles::command(cmd, &serde_json::json!({ "text": text }), 0);
                assert_eq!(
                    (clean, report.withheld),
                    (Some(serde_json::json!({ "text": "[parameters withheld]" })), 1),
                    "{geometry} {part} {cmd}"
                );
            }
        });
    }
    // Save and autosave recovery refuse a project whose shapes exceed the open limit.
    let crafted_text = project(&layer("Polygon", "[[]]"));
    let mut crafted = Project::from_json(&crafted_text).unwrap();
    let save_path = dir.0.join("saved.rgis");
    std::fs::write(&save_path, b"keep-me").unwrap();
    with_max_bytes(crafted_text.len() as u64, || {
        let e = crafted.saved_text(None).unwrap_err();
        assert!(e.contains("shapes take too much memory to save"), "{e}");
        let e = crafted.save(&save_path).unwrap_err();
        assert!(e.contains("shapes take too much memory to save"), "{e}");
        assert_eq!(std::fs::read(&save_path).unwrap(), b"keep-me");
        let e = crafted.clone().recovery_text_with_report().unwrap_err();
        assert!(e.contains("shapes take too much memory to keep a recovery copy"), "{e}");
    });
    // Shapes as RustGIS writes them (including 5-point rings that grow Vec<Coord> to 8) open and save at the same limit.
    for shape_ring in [ring, five_point_ring] {
        let ordinary = project(&layer("Polygon", shape_ring));
        with_max_bytes(ordinary.len() as u64, || {
            let mut opened = Project::from_json(&ordinary).unwrap();
            open_file(&ordinary).unwrap();
            opened.saved_text(None).unwrap();
            opened.recovery_text_with_report().unwrap();
        });
    }
}

#[cfg(test)]
#[test]
fn utf8_check_matches_str_from_utf8_across_chunk_splits() {
    let valid = "plain café 日本語 🌍 tail".as_bytes();
    for chunk_size in 1..=7 {
        let mut check = Utf8Check::default();
        for chunk in valid.chunks(chunk_size) {
            assert!(check.update(chunk).is_ok(), "chunk_size={chunk_size}");
        }
        assert!(check.finish().is_ok(), "chunk_size={chunk_size}");
    }

    // Invalid continuation across a chunk boundary.
    let mut bad_cont = Utf8Check::default();
    assert!(bad_cont.update(&[0xC3]).is_ok());
    assert!(bad_cont.update(&[0x20]).is_err());

    // Valid completion followed by an invalid byte in the same chunk.
    let mut bad_after = Utf8Check::default();
    assert!(bad_after.update(&[0xC3]).is_ok());
    assert!(bad_after.update(&[0xA9, 0xFF]).is_err());

    // Truncated sequence at EOF.
    let mut truncated = Utf8Check::default();
    assert!(truncated.update(&[0xF0, 0x9F]).is_ok());
    assert!(truncated.finish().is_err());
}

#[cfg(test)]
#[test]
fn decoded_file_doc_never_skips_header_check_when_replaced_with_list() {
    let dir = std::env::temp_dir().join(format!("rustgis-header-list-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("replaced.rgis");
    std::fs::write(&path, " [] ").unwrap();
    let file = std::fs::File::open(&path).unwrap();
    let mut doc = FileDoc { file: &file, path: &path, size: 4, max: 1 << 20, tee: None, identity: Some((100, 7)), labels: None };
    let err = Doc::File(&mut doc).check_format("project").unwrap_err();
    assert!(err.contains("changed while it was read"), "{err}");
    std::fs::remove_dir_all(&dir).ok();
}
