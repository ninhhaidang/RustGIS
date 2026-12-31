//! Shared classification for data-loss notices, independent of their wording.
//!
//! A code's identifier is public: scripts match on it (`rustgis-cli run --strict --allow`), so it
//! is never translated, renamed or reused. The guide has an entry for each code ([`GUIDE`]), checked by
//! `the_guide_lists_every_code`.

/// What happened to the data.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LossKind {
    Dropped,
    Changed,
    Approximated,
    Assumed,
}

impl LossKind {
    /// Every kind, in the order the guide lists them.
    pub const ALL: [LossKind; 4] = [Self::Dropped, Self::Changed, Self::Approximated, Self::Assumed];

    /// A language-independent name for this kind of loss.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Dropped => "dropped",
            Self::Changed => "changed",
            Self::Approximated => "approximated",
            Self::Assumed => "assumed",
        }
    }

    /// The kind this identifier names.
    pub fn from_id(id: &str) -> Option<LossKind> {
        Self::ALL.into_iter().find(|kind| kind.id() == id)
    }
}

/// Declares the codes once, so the list of every code can't miss one.
macro_rules! loss_codes {
    ($($code:ident => ($id:literal, $kind:ident, $meaning:literal, $action:literal $(,)?),)*) => {
        /// The specific cause of a loss. Add causes here so producers use the same code for the
        /// same loss.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        #[non_exhaustive]
        pub enum LossCode {
            $($code,)*
        }

        impl LossCode {
            /// Every code, in the order they are declared.
            pub const ALL: &'static [LossCode] = &[$(Self::$code,)*];

            /// The registry entry that supplies the untranslated identifier and remediation.
            pub const fn spec(self) -> LossSpec {
                match self {
                    $(Self::$code => LossSpec { id: $id, kind: LossKind::$kind, meaning: $meaning, action: $action },)*
                }
            }
        }
    };
}

loss_codes! {
    DroppedLegend => (
        "dropped.legend",
        Dropped,
        "A map service offered legend pictures that RustGIS does not show, so they were left out. These are pictures with addresses that fail RustGIS's checks, are in another format, or past the limit on legends per layer.",
        "Use a service with short HTTP or HTTPS addresses for its legend pictures.",
    ),
    DroppedRing => (
        "dropped.ring",
        Dropped,
        "A polygon ring was left out. Rings that could not be read, or that have no area, are skipped, and a format with no holes keeps only the outer edge of each polygon.",
        "Correct the unreadable polygon ring in the source, or write to a format that holds holes, such as GeoPackage.",
    ),
    DroppedRingSide => (
        "dropped.ring-side",
        Dropped,
        "A layer's source said its polygons lie on the left of their rings, and the file written doesn't keep that. A ring that goes around a pole without being cut at 180 degrees is read back as its smaller side, which may not be the side meant.",
        "Cut such rings at 180 degrees and close them along the pole on the side meant before exporting, or save the project, which keeps it.",
    ),
    DroppedExtraAttributes => (
        "dropped.extra-attributes",
        Dropped,
        "A row had more attribute values than the layer has fields, and the extra values were not kept.",
        "Add fields for the extra attribute values or remove those values from the input."
    ),
    DroppedTime => (
        "dropped.time",
        Dropped,
        "A date-time was written to a date field, which keeps only the day, so the time of day was lost.",
        "Write to a date-time field to keep the time of day.",
    ),
    DroppedViewExtent => (
        "dropped.view-extent",
        Dropped,
        "An exported frame shows only the middle of the map view, because fitting the whole view into it would zoom the map out past its farthest zoom.",
        "Set the keyframes at a closer scale, or export larger frames (up to 1920 × 1080).",
    ),
    DroppedColumn => (
        "dropped.column",
        Dropped,
        "A column was left out because its type cannot be held, its name repeats an earlier column's, or only one geometry column is read.",
        "Keep the source file. Convert unsupported columns to supported types or use a reader that supports them. Give repeated columns distinct names. Export additional geometry columns as separate layers before importing them."
    ),
    DroppedShapeMeasure => (
        "dropped.shape-measure",
        Dropped,
        "A File Geodatabase's area or length field (such as Shape_Area or Shape_Length) was left out. The geodatabase keeps these fields for each shape as stored, and RustGIS doesn't keep them in step, so after a clip or an edit they would describe the old shape.",
        "Use Calculate Geometry to add areas and lengths for the shapes as they are."
    ),
    DroppedCopyright => (
        "dropped.copyright",
        Dropped,
        "Copyright text could not be read or written in a raster's tag, or differs from the first input's and was not kept in the mosaic, or a credit was left out of a map's credit line.",
        "Keep the source credits and include the required attribution when sharing the raster or map; shorten long layer credits (`layer.credit`) so the credit line holds them all."
    ),
    DroppedGeoreference => (
        "dropped.georeference",
        Dropped,
        "A GeoTIFF's embedded transform or coordinate system was set aside in favor of the corresponding value in its .aux.xml sidecar.",
        "Check which georeference is correct. To use the embedded values, add a copy without the sidecar or correct the conflicting fields in the sidecar.",
    ),
    DroppedTileBandMetadata => (
        "dropped.tile-band-metadata",
        Dropped,
        "A GeoTIFF drawn as a tile layer leaves out its band names, class names, wavelengths or RGB colour interpretations.",
        "Add the GeoTIFF with a bounding box to read a window with its band metadata."
    ),
    DroppedValue => (
        "dropped.value",
        Dropped,
        "A value could not be kept and was read or written as empty (null). Examples are spreadsheet error cells, text in a date or yes/no column, and a result that is not a number. A setting of a layer or style that can't be read is left out, as if the file didn't give it, except a colour ramp with an unknown name, which is drawn gray.",
        "Correct the value in the source, or, on export, use a destination field that can hold it.",
    ),
    DroppedScale => (
        "dropped.scale",
        Dropped,
        "A raster band's scale or offset was not applied, so its values are as stored rather than in the units the file says they mean. Examples are a band read with its stored values, a band whose values are indexes or classes, and a scale or offset that is not a usable number.",
        "Multiply the values by the band's scale and add its offset (Raster Calculator), or fix the scale in the file's metadata or its .aux.xml sidecar.",
    ),
    DroppedRecoveryCommands => (
        "dropped.recovery-commands",
        Dropped,
        "Some unsaved changes couldn't be restored after RustGIS closed unexpectedly. Copies skipped because they are damaged or need a newer version stay on disk.",
        "Do the step the message names, and any after it, again. If no step is named, do your last changes again. If the copy needs a newer version, update RustGIS to restore it.",
    ),
    DroppedCheckpoints => (
        "dropped.checkpoints",
        Dropped,
        "The oldest checkpoints of the project were dropped, past the number or the memory kept for them.",
        "Save a copy of the project for any state you need to keep longer.",
    ),
    DroppedSessionCommands => (
        "dropped.session-commands",
        Dropped,
        "A session script leaves out commands, or has them only as comments: the session log no longer held them (past its limit, cleared, or run while it was off), or they can't be run as they ran (they failed, their parameters were cut or had secrets taken out, or a file they read is gone).",
        "Read the comments in the script: fill in what was taken out, or do the steps it names again by hand. Turn the session log on before work you want a script of.",
    ),
    DroppedRecordedStep => (
        "dropped.recorded-step",
        Dropped,
        "A recording stopped while a tool started in it was still running, so the tool's step was left out. When that was its only step, no task was made.",
        "Add the tool to the task as a step by hand. With no task made, record again and stop the recording once the tool has ended.",
    ),
    DroppedSourceDetails => (
        "dropped.source-details",
        Dropped,
        "Details of a saved data source were left out: ones this version doesn't support, when this session replaced its configuration, or ones given that can't be kept.",
        "Review the saved data source and give its details as short text, or re-enter unsupported ones in a version of RustGIS that supports them.",
    ),
    DroppedSortOrder => (
        "dropped.sort-order",
        Dropped,
        "A file written again no longer says its rows are sorted: they are written in the layer's order, which edits may have changed.",
        "If a program relies on the file's sort order, sort the file again with that program after publishing.",
    ),
    DroppedCells => (
        "dropped.cells",
        Dropped,
        "Cells of a raster, or of a tessellation, inside the area asked for were left out, because they could not be laid out in one grid with the rest of the area. An area across the antimeridian on a grid that does not go round the globe is one example, and one past the latitudes a map projection reaches is another. So were the values an ASCII grid holds past the cells its header gives.",
        "Where the notice says a box on each side reaches them, ask for one area on each side of the antimeridian; else read the whole raster. For a tessellation, choose a grid system that covers the globe (A5, H3 or S2), or a map projection that reaches the area. For an ASCII grid, check ncols and nrows in the header."
    ),
    DroppedOverlap => (
        "dropped.overlap",
        Dropped,
        "Tiles of a raster mosaic overlap and hold different values there. The mosaic shows the first tile listed, so the later tiles' values in those cells were left out.",
        "Put the tile to show first in the list, or clip the tiles so they don't overlap."
    ),
    DroppedOutsideInput => (
        "dropped.outside-input",
        Dropped,
        "Cells of a raster were left without a value in a result because they lie outside another raster the result combines them with, so there was nothing to combine them with there.",
        "Use a second raster that covers the first one, or clip the first raster to the area both cover before running the command, so the empty cells are not mistaken for a result of no change."
    ),
    DroppedCalculationResult => (
        "dropped.calculation-result",
        Dropped,
        "A calculation gave no result for some rows, or for some points along a line over an elevation raster, so the field or the elevation was left empty there, or a total the notice gives leaves them out or takes the ground there as level. The input may have no place that can be given in longitude and latitude, the result may be too large to hold, or a point may be off the raster or on no-data.",
        "Check the rows the notice names (or its expression, for a calculated field). For an elevation profile or a distance over the surface, use an elevation raster that covers the whole line, or fill its no-data cells first (Fill No Data)."
    ),
    DroppedZm => (
        "dropped.zm",
        Dropped,
        "Z (height) or M (measure) values were not kept.",
        "Keep the source file where heights or measures matter. GeoPackage, Shapefile, FlatGeobuf, GeoParquet, File Geodatabase, PostGIS or SQL Server tables, ArcGIS layers, GML, CSV and workbook WKT columns, and sources read through GDAL or DuckDB keep both where the geometry supports them. Exceptions include File Geodatabase multipatches, SQL Server curves and geographies larger than a hemisphere, GML boxes and envelopes, and the measures and some heights of layers with curves read through GDAL. GeoJSON, TopoJSON and KML keep heights. LandXML, supported DXF entities and city-model lines also keep vertex heights. To export features with both, write a GeoPackage, Shapefile, FlatGeobuf, GeoParquet 2.0, PostGIS table or CSV with WKT. GeoJSON, GeoParquet 1.1, KML, KMZ and GPX keep heights on export. GPX omits polygon holes and their heights."
    ),
    DroppedUnreadableZ => (
        "dropped.unreadable-z",
        Dropped,
        "A supplied height on an entity could not be read. Vertex heights are left missing. Some entities that supply only an elevation field use zero there. An unreadable block or INSERT placement height stops the import and names the block.",
        "Correct the unreadable height in the source drawing, or remove it if zero is intended."
    ),
    DroppedCrsName => (
        "dropped.crs-name",
        Dropped,
        "A coordinate system's name or definition could not be written with the data, so the file holds the coordinates without it.",
        "On reading, give the coordinate system in a form RustGIS reads (\"crs\" when adding the data, or Define Projection); on export, keep the source's coordinate system definition with it, or export in WGS 84, which every format can name."
    ),
    DroppedVerticalCrs => (
        "dropped.vertical-crs",
        Dropped,
        "A vertical system for heights is not kept: one a coordinate system gives, so heights are read as they are, without it, or a layer's own, which an exported file does not say.",
        "Nothing changes in x and y. Where heights matter, note the vertical system the message names, and compare heights only with data in the same one."
    ),
    ChangedStaleSidecar => (
        "changed.stale-sidecar",
        Changed,
        "A companion file was left behind and may no longer match the data written.",
        "Remove the named companion file before using the data in another program."
    ),
    DroppedShapefileCompanion => (
        "dropped.shapefile-companion",
        Dropped,
        "A Shapefile had several spellings of a companion file and was read with just one of them.",
        "Keep only the intended companion file beside the Shapefile before reading it again."
    ),
    DroppedArchivedSidecar => (
        "dropped.archived-sidecar",
        Dropped,
        "A file beside a GeoTIFF in a zip archive was not kept with the layer: its .aux.xml or world file applies to this session only, or its world file, .prj or external overviews were not used.",
        "Unzip the archive and add the GeoTIFF by itself, with a readable world file and .prj or .aux.xml beside it (external .ovr overviews aren't read for any GeoTIFF)."
    ),
    DroppedEpoch => (
        "dropped.epoch",
        Dropped,
        "The date the coordinates are valid at (the coordinate epoch) was not kept, so positions are read as if the coordinate system did not change over time.",
        "Keep the source file where the epoch matters, or convert the coordinates to a system that does not move with the ground before adding them."
    ),
    DroppedFeature => (
        "dropped.feature",
        Dropped,
        "Whole features, rows or items were left out because they could not be read, are not supported, or were replaced by a later GeoJSON \"features\" member.",
        "Correct those features in the source, or read the source in the way the notice suggests."
    ),
    DroppedUnreadFeature => (
        "dropped.unread-feature",
        Dropped,
        "A layer read in place held only the features loaded for its view, so the command looked at those and not at the rest of the layer.",
        "Load All Features on the layer (`layer.loadAll`), which clears its selection, then run the command again, first selecting again whatever it started from."
    ),
    DroppedGeometry => (
        "dropped.geometry",
        Dropped,
        "A feature's geometry could not be read or written, or its place can't be given in longitude and latitude. The feature was kept without its place, the place was left out, or the place was kept as the file holds it and doesn't draw.",
        "Correct the geometry in the source; when the notice names a coordinate system, give the one its coordinates are in."
    ),
    DroppedMask => (
        "dropped.mask",
        Dropped,
        "A layer's mask was cleared because its map no longer has a compatible mask layer by that name, or left out of a web map, web scene, web layer or web style, which draw each layer whole.",
        "Copy or add the mask layer with the layer it masks. For a web item, clip the layer to the mask first, or share a picture of the map, which keeps it."
    ),
    DroppedMaskCoverage => (
        "dropped.mask-coverage",
        Dropped,
        "Part of a mask lies past the squares of a raster that have four valid cell centres (outside the raster's edge or on no-data), so the contours stop short of the mask's boundary there.",
        "Use a raster that covers the whole mask (with at least a half-cell margin outside its boundary), fill its no-data cells first (Fill No Data), or shrink the mask to the valued area."
    ),
    DroppedTransparencyMask => (
        "dropped.transparency-mask",
        Dropped,
        "A TIFF's internal transparency mask was left out, so masked pixels show their stored values.",
        "Read the TIFF whole if it fits, or make a smaller copy that retains its transparency mask."
    ),
    DroppedPhotoPosition => (
        "dropped.photo-position",
        Dropped,
        "A picture's EXIF held a GPS position that was not used, or one that could not be read: the picture was read as a raster without coordinates.",
        "To see where it was taken, add it without \"as\": \"scan\" and with no world file placing it, as a point in the photo layer (not when its position could not be read); to place the picture itself, georeference it.",
    ),
    DroppedOverLimit => (
        "dropped.over-limit",
        Dropped,
        "RustGIS included only part of the data because it is past a size limit.",
        "Use less data at once, such as by filtering or clipping the source first, or keep fewer fields (columns) in it. In Simulation, lower the rate or count, simulate fewer polygons at a time, or split multi-part and thin polygons first."
    ),
    DroppedGlyph => (
        "dropped.glyph",
        Dropped,
        "Text characters were left out of a drawing because the fonts available to RustGIS do not have glyphs for them.",
        "Make a font that covers those characters available to RustGIS and draw or export again. For Japanese, Chinese or Korean, try Noto Sans CJK.",
    ),
    DroppedEffect => (
        "dropped.effect",
        Dropped,
        "A layer's drop shadow or outer glow was left out of a drawing, in whole or in part, because there wasn't memory for it, because a tilted view's extrusions cast none of it, or because a shadow's offset moved it mostly outside the layer's legend rows. Or a layer's extruded features were drawn over one another without its feature blend.",
        "Export a smaller map or page, or draw a smaller view, which may leave memory for it. In a tilted view, set the tilt to 0: a view with no tilt casts the effect under the extruded layer. In a legend, a taller legend patch or a smaller shadow offset may show it. For extruded features, turn the extrusion off, or set the layer's feature blend to Normal.",
    ),
    DroppedLegendSwatch => (
        "dropped.legend-swatch",
        Dropped,
        "A layer's legend swatch was left out because there wasn't memory for its picture.",
        "Export a smaller page or at a lower dpi, or make the legend or its patch smaller, which may leave memory for it.",
    ),
    DroppedOffPage => (
        "dropped.off-page",
        Dropped,
        "Part of a layout element lies past the page's edge, so the export cut it there, or the whole element is off the page and the export left it out.",
        "Move or resize the element so it lies inside the page, or make the page larger.",
    ),
    DroppedAnchored => (
        "dropped.anchored",
        Dropped,
        "A layout element anchored to a place on a map frame was left out of the export, because the frame doesn't show that place.",
        "Move the frame's centre or change its scale so the place is inside it, change the element's anchor, or remove the anchor.",
    ),
    DroppedSectionLine => (
        "dropped.section-line",
        Dropped,
        "A map frame's section line was left out of the layout because the frame can't draw it (its place is outside the frame, for one), or was drawn without the names at its ends because the frame has no room for them, or with tick marks left out (past the first 100, or where the line runs off the ground). The notice says which, and why.",
        "Move the section line, or the frame's centre or scale, so that all of it is inside the frame, make the frame larger or its shape wider where the names have no room, and give the ticks more km between them.",
    ),
    DroppedProfile => (
        "dropped.profile",
        Dropped,
        "A layout profile, or part of it, was left out: the whole profile, where it can't be drawn; stretches of its curve, where the section line has no data or runs off its raster; its polygons' colours or patterns, or polygons whose coordinates couldn't be converted to longitude and latitude; labels with no room; or section ticks past the first 100. The notice says which.",
        "Fix what the notice gives as the reason; move the section line to where the raster has data; check the polygon layer's coordinate system for polygons that couldn't be converted; make the profile larger for its labels; and give the ticks more km between them. A profile doesn't draw patterns, so tell those classes apart by colour or labels.",
    ),
    DroppedAnchorUnlinked => (
        "dropped.anchor-unlinked",
        Dropped,
        "A layout element that followed a place on a map frame is no longer anchored, because the frame was deleted. It keeps the place its box was set at.",
        "Anchor the element to another map frame, or move it to where it should be.",
    ),
    DroppedChartShape => (
        "dropped.chart-shape",
        Dropped,
        "A layout chart did not draw some of its values in full: a treemap draws no box for a value of zero or below, a box drawn under a point across not to its share, a line of its key wider than the chart cut short with an ellipsis, and nothing but its placeholder when its title or its key leaves its boxes no room; a range draws its rows as bars when its second field is gone from its layer, a row past its maximum to the end of its scale, and nothing but its placeholder when its labels, values and marks leave its rows no room.",
        "Give the chart a larger box, a shorter title, shorter names or fewer bars (a lower \"bars\" count, with an Other bar). A chart of a bar per feature can leave its values of zero and below out with a definition query; a grouped chart can't, as the query changes each group's sum."
    ),
    DroppedBentVertices => (
        "dropped.bent-vertices",
        Dropped,
        "A line with more than two vertices was bent between its two ends, so the vertices between them were left out.",
        "Keep the input layer where its path matters, or run Split Line At Vertices first to bend each segment on its own.",
    ),
    DroppedCurve => (
        "dropped.curve",
        Dropped,
        "A curves file held curves a raster layer's tone curve has no channel for, or more than one curve for the same channel, and those were not read: curves past the fourth in a file that lists them in order (often a CMYK or Lab file's), in a slot past blue in a version 1 file whose header is a bitmap of channels, or in a slot past blue of its Crv extension, when they change tones; and a curve its Crv extension replaces with another for the same channel. A curves file doesn't record its colour mode: curves listed in order are read as composite, red, green and blue, a bitmap header's go to the channels its bits name, and an extension's to the channels it names.",
        "Make the curve in RustGIS, or save it from an RGB image in the image editor, so the file holds the composite, red, green and blue curves.",
    ),
    DroppedClassStyle => (
        "dropped.class-style",
        Dropped,
        "Class labels or colours set by hand on a raster layer drawn by Classify were left out because its classes changed (other breaks, another number of classes or another band), another colour ramp replaced the colours, or another Symbology type or a band combination replaced Classify.",
        "Set the labels or colours again on the new classes, or apply the earlier breaks again (Undo brings them back).",
    ),
    DroppedReference => (
        "dropped.reference",
        Dropped,
        "Something that refers to an item that isn't there, such as a layout element or map series tied to a map frame its layout lacks, was left out.",
        "Correct the file so it holds the item referred to, or add what was left out again. After deleting a relationship's key field, Undo brings the relationship back; otherwise define it again.",
    ),
    DroppedTileSourceLayers => (
        "dropped.tile-source-layers",
        Dropped,
        "Source layer names that a vector tile service listed were left out of its tile layer: those past the first 64, and blank ones, ones past 200 bytes or ones with control characters. Where the layer keeps names, the source layers left out are not drawn.",
        "Set the tile layer's styleLayers with map.setTiles, with a style layer for each source layer to draw, those it kept included, as styleLayers replaces its layers.",
    ),
    DroppedSymbolLayers => (
        "dropped.symbol-layers",
        Dropped,
        "Symbol layers of an imported style past the most a layer holds were left out: a line symbol's strokes, a marker symbol's layers or a marker line's own symbol layers past the first 16, a fill symbol's fills past the first 8, or a line or fill symbol's layers past the first 64, so the layer draws its bottom ones. A fill symbol's outlines under its last one are left out too, as a polygon draws one outline, and a symbol nested more than 64 elements deep in its file (pattern fills' and arrow lines' symbols inside one another). An interpolated line's layer is left out where nothing of it is drawn, its values or widths all outside what it draws, where it shows only between two clear ends, or where it has no colour that reads.",
        "Merge symbol layers in the source style so that it has no more than that, or draw the rest as a copy of the layer above it; for outlines, keep one per fill symbol, or draw the others as a line layer of the polygons' outlines.",
    ),
    DroppedStyleEffect => (
        "dropped.style-effect",
        Dropped,
        "Draw effects of an imported style were left out: the drop shadows and outer glows of annotations', layout items', marker lines' markers, pattern fills', arrow lines', point clusters' and point displacements' own symbols, a group's draw effects where its layers are drawn as one, a second shadow or glow where one is already read (in one effect stack, a renderer inside another, or symbol layers beside the renderer's), shadows and glows that only change the next effect (QGIS's modifier draw mode), and effects RustGIS has none of (inner shadows and glows, blurs, colour effects, transforms, stacks inside a stack and the like).",
        "To draw one, set the layer's Shadow or Glow in RustGIS (its Effects); for an effect RustGIS has none of, change the source style to a drop shadow or an outer glow on its renderer.",
    ),
    DroppedQgisExport => (
        "dropped.qgis-export",
        Dropped,
        "A layer's look was exported as a QGIS style (.qml) without part of it: settings a style written by RustGIS doesn't hold yet (label callouts, other places tried round a point and every label drawn where they crowd, labels moved by hand, which QGIS keeps beside its style, classes of an empty value, diagrams, colours, outline widths and angles from expressions (and a field's angle under one) on a marker of several marks, colours and widths from expressions (widths by a field's range of values too) on a line of several strokes or a polygon of several fills, sizes from fields or expressions on marks of no size or of a symbol of no size, and masks), that a QGIS style doesn't hold (definition queries, which QGIS keeps on the layer as its filter rather than in its style, time windows, and the heading over a layer's classes in the Layers pane), that QGIS has no setting for (hexagon and square bins, display filters, draw priority, an extrusion's base and its walls facing away, labels' viewing distances, two lines or smaller sizes tried where a label doesn't fit, an order by expression, room kept round a label, duplicates left out, crowded labels moved apart, labels curved along or turned square to another layer's lines, names fitted to their lines, and other places tried along a line or inside a polygon), that a QGIS style can't keep undrawn (Merge features or Fill outside polygons, a heat map, clusters or displacement on a layer that isn't of points, clusters or displacement under a heat map, or an extrusion on a layer that isn't of polygons, or sizes, fill colours and angles from fields or expressions on layers RustGIS doesn't draw them on, each kept but not drawn), or that a QGIS renderer can't hold (an extrusion of a layer with classes or proportional symbols, in degrees, or of a height QGIS's 2.5D renderer can't take, written flat, and the point symbols kept under a heat map).",
        "Set what was left out again in QGIS after loading the style, or keep the layer's own look in a RustGIS project, which holds all of it.",
    ),
    DroppedArrowLine => (
        "dropped.arrow-line",
        Dropped,
        "Arrow lines of an imported style, or parts of them, were left out: an arrow line without its fill symbol, and the data-defined settings of an arrow line (its colours, widths, heads, offset and kinds), of its fill symbol, or of a line symbol holding an arrow line.",
        "Set the arrow's colours and outline width in the source style without data-defined overrides and give it a fill symbol, or set the layer's arrow in RustGIS (its Symbology).",
    ),
    DroppedPresetSetting => (
        "dropped.preset-setting",
        Dropped,
        "A relief preset held settings this version doesn't apply from a preset (a newer RustGIS saved them, or a key a preset doesn't take): the light was applied without them, the preset itself keeping them, or the preset was removed with them.",
        "Apply the preset in the RustGIS that saved it, or set those settings on the layer by hand where this version has them.",
    ),
    DroppedReliefColor => (
        "dropped.relief-color",
        Dropped,
        "A Shaded Relief's tones (its shadow, flat-ground and highlight colors), its color ramp or its colored light were left out because another way of coloring the relief replaced them: tones replace a color ramp or a colored light, a color ramp or a light color replaces the tones, as a relief takes one of them, and another Symbology type than Shaded Relief replaces the tones with its own colors.",
        "Set the one that was left out again, keeping only tones or a color ramp and colored light on the layer (Undo brings back what the layer held before the command); for a preset's tones, make the relief grey (`\"grey\": true` on `raster.symbology`) and apply the preset again.",
    ),
    DroppedLegendSetting => (
        "dropped.legend-setting",
        Dropped,
        "A legend dropped what it held for a layer, such as its label, its class labels or the classes it leaves out, because the layer was renamed to a name another layer already has, and a legend holds them by layer name.",
        "Rename the layer to a name no other layer has, then set the label, class labels or hidden classes on the legend again.",
    ),
    DroppedLegendDetail => (
        "dropped.legend-detail",
        Dropped,
        "A legend left out a code, title or text it gives a class (classDetails), or a classLabels text where the class also has a title: sizes drawn one inside another have room for their labels alone, a code is written only in a patch that is a box with room for it, a text is drawn up to its 200th line, and a title takes the classLabels text's place.",
        "List the sizes one under another (`sizes`: `rows`); give a class with a code a larger patch (`patchWidth`, `patchHeight`), a shorter code, or a line's row a patch of `shape` `box`; give a long text a wider `wrapWidth` or fewer line breaks; take off either the classLabels text or the title.",
    ),
    DroppedLabelMove => (
        "dropped.label-move",
        Dropped,
        "A layer's saved label moves were dropped because the label class they belong to isn't in the labels put on the layer (a saved style applied, or symbology pasted): the labels are drawn where the placement puts them.",
        "Move the labels again, or put on labels that have a class of the same name as the one the moves belong to.",
    ),
    DroppedCalloutLine => (
        "dropped.callout-line",
        Dropped,
        "A callout's line back to its feature was left out: Convert To Annotation could not give the feature's point in longitude and latitude, a saved callout line setting of a label class did not read when a project was opened, the fields its lines start at were deleted or are missing from the layer a style was put on, or a layer no longer gives them as numbers (a service refreshed, a source replaced, a project opened or a layer file added). The label is drawn without that line. Or Convert To Annotation left out the dot a polygon's line starts at, as other lines of its label class have none: the line is drawn without it.",
        "Convert the layer again in a coordinate system that can give longitude and latitude, or draw the line yourself; for a saved setting, convert the layer's labels again.",
    ),
    DroppedLabelPriority => (
        "dropped.label-priority",
        Dropped,
        "A label class's priority, which orders its labels where they compete, was removed: a field it reads was deleted, or a style or symbology with it was put on a layer that doesn't have its fields or where it gives no number; or it is kept but can give labels no number: its fields are gone or hold dates when a project is opened, labels are turned on or the layer's source gives other fields, or a refreshed service gives text in them. Labels it gives no number come after any it gives one.",
        "Set the label class's priority field again, in the Labeling pane or with labels.placement, to a field of the layer.",
    ),
    DroppedLockedLabel => (
        "dropped.locked-label",
        Dropped,
        "Labels were locked while a labelled layer was still loading, had failed to read or was drawn as a sample, so features whose rows are drawn afterwards have no label while the lock holds.",
        "Turn Lock off and on once the layer is drawn in full: loaded, or zoomed in past a sample. A layer that couldn't be read needs the view moved or its source fixed first.",
    ),
    DroppedLockedTileLabel => (
        "dropped.locked-tile-label",
        Dropped,
        "A tile layer's own labels, such as a vector basemap's place and road names, are hidden while labels are locked on a flat Web Mercator map that isn't tilted: a frame drawn with a lock draws none of them. On the globe and in other projections, tile layers draw no labels of their own, so nothing is hidden there.",
        "Turn Lock off to see them again, and Pause too if it is on.",
    ),
    DroppedHiddenFill => (
        "dropped.hidden-fill",
        Dropped,
        "Fills that No Fill hid on a layer, which Restore Fill would have put back, were dropped: No Fill was turned off by a change that gives the layer new fills or symbols (a new symbology, a style applied, symbology pasted, or the fills edited), so what it hid no longer matches.",
        "Undo the change, then Restore Fill on the layer before making it again.",
    ),
    DroppedPicture => (
        "dropped.picture",
        Dropped,
        "A layout picture was drawn as a grey box because it has no image, or its image can't be drawn: it is damaged, or too large to decode.",
        "Read the picture from its file again with layout.update and path (in the app, Choose File in the Format pane, and on the command line; in the browser, give it an image), or give it an image that is not damaged or too large.",
    ),
    DroppedNorthSvg => (
        "dropped.north-svg",
        Dropped,
        "A layout north arrow's own SVG could not be drawn, so the built-in arrow was drawn in its place: the text is not an SVG image, is over 256 KiB, or is one the reader refuses.",
        "Give the north arrow another SVG with layout.update and svg (or path, in the app and on the command line), or take it away with svg set to null (unlock the arrow first if it is locked) to keep the built-in arrow.",
    ),
    DroppedStylePicture => (
        "dropped.style-picture",
        Dropped,
        "A marker a QGIS style or project draws with a picture it names by file was drawn as a circle: for a call by the Assistant, an agent or a plugin, RustGIS reads only the pictures embedded in the style or project, since one it names by file may be anywhere and isn't among the files the call lists.",
        "Run Add Data, Import QGIS Style or Import QGIS Project yourself in RustGIS to read the pictures; or embed the pictures in the style or project.",
    ),
    DroppedMarkerPicture => (
        "dropped.marker-picture",
        Dropped,
        "A marker of a QGIS style or project was drawn as a circle because the picture it names couldn't be read. For any caller, this can happen when RustGIS doesn't read its address, its file is missing or unreadable, the import has no folder for its relative name, it isn't a PNG, JPEG or SVG RustGIS reads, or it is past an import, image, pixel or memory limit.",
        "Embed the picture in the QGIS style or project, or put a readable picture file within the limits beside the style or project and import that style or project from its file.",
    ),
    DroppedColorTable => (
        "dropped.color-table",
        Dropped,
        "A raster's colour table was not kept: its colour indexes were resampled as grey values, or written to a plain GeoTIFF, which holds a table only when it is written from band 1 alone of an 8-bit raster whose values and no-data value are all whole numbers from 0 to 255, so the result is drawn in greys, not in the table's colours.",
        "Draw the result with a colour ramp or classes; where the table's colours must be kept at a coarser size, export the map at a lower resolution instead of resampling the raster.",
    ),
    DroppedClassNames => (
        "dropped.class-names",
        Dropped,
        "A raster's class names were not kept because resampling can mix the values they describe.",
        "Use nearest-neighbour or mode resampling to keep class names, or set the class names again on the resampled values.",
    ),
    DroppedValueTable => (
        "dropped.value-table",
        Dropped,
        "An Arc/Info binary grid's value attribute table (vat.adf or a .vat.dbf beside the folder) was not read, so only the grid's integer cell values were loaded.",
        "Keep the source files; add a .vat.dbf beside the grid folder as a standalone table to inspect its class attributes, or convert the grid to GeoTIFF.",
    ),
    DroppedReliefTiles => (
        "dropped.relief-tiles",
        Dropped,
        "Elevation tiles of a hillshade or color-relief layer couldn't be read (a server error, a timeout or a tile that isn't heights), so the ground they cover was drawn flat, without shading or color.",
        "Check the layer's elevation tile address and that its server answers, then draw or export again. A map view says this once a project, with the count of the first view that had failures; an export says it again for its own. A tile that failed is asked for again after the tile cache's retry delay (60 seconds, or the delay the server asked for)."
    ),
    DroppedReliefLight => (
        "dropped.relief-light",
        Dropped,
        "Shaded Relief was drawn without its cast shadows, sky visibility, texture shading or landform-adapted light, because they couldn't be worked out (the raster is read in place with only its overview held, or they need more memory than is planned for them) or were still being worked out when the picture was made.",
        "Draw a raster read in place from a loaded copy, such as one clipped to the area drawn, and clip one that needs too much memory; where they were still being worked out, export again once the map shows them."
    ),
    DroppedTableDetail => (
        "dropped.table-detail",
        Dropped,
        "A GeoPackage table was replaced, and the old table's indexes, triggers, titles and descriptions (its own or its columns'), metadata links or extension records went with it, as the new table is made without them.",
        "Add the layer as a new table to keep the old one, or make them again on the new table with a GeoPackage or SQLite tool, from a copy of the file made before replacing."
    ),
    DroppedRasterTiles => (
        "dropped.raster-tiles",
        Dropped,
        "Tiles of a raster-dem source drawn by a plain raster layer (not hillshade or color relief) couldn't be read (a server error, a timeout or a tile that isn't a picture), so their parts of the layer's picture were left out.",
        "Check the raster-dem source's tile address and that its server answers, then draw or export again. A map view says this once a project, with the count of the first view that had failures; an export says it again for its own. A tile that failed is asked for again after the tile cache's retry delay (60 seconds, or the delay the server asked for)."
    ),
    DroppedPmtilesMetadata => (
        "dropped.pmtiles-metadata",
        Dropped,
        "An offline PMTiles extract leaves out the original download addresses and whole-archive statistics when present. They would describe the wrong tiles.",
        "Refer to the source archive for its addresses and statistics. The extract has its own bounds, centre and zoom range."
    ),
    DroppedPmtilesZooms => (
        "dropped.pmtiles-zooms",
        Dropped,
        "An offline PMTiles extract skips requested zoom levels outside the source archive's zoom range.",
        "Choose zoom levels within the source range, or use an archive that includes the missing levels."
    ),
    DroppedElevationTiles => (
        "dropped.elevation-tiles",
        Dropped,
        "Elevation tiles that were asked for couldn't be read or were not heights, or held pixels that were not opaque, so their cells have no value in the elevation raster made from them.",
        "Check the tiles address and that its server has tiles over the box, then make the raster again; a tile that failed is asked for again after the tile cache's retry delay (60 seconds, or the delay the server asked for). A smaller bbox or a lower zoom asks for fewer tiles."
    ),
    DroppedDisplayFilter => (
        "dropped.display-filter",
        Dropped,
        "Display filters that could not be read on a layer's reloaded fields were removed, or, after a cut-short answer, kept but not applied.",
        "Add the display filters again (Style › Drawing › Display Filters) once the fields return, or rewrite them for the current fields.",
    ),
    DroppedWebBlend => (
        "dropped.web-blend",
        Dropped,
        "A layer's blend mode was left out of a web map, web scene, web layer, web style or web tiles, which draw each layer in the Normal blend.",
        "Set the blend again in the program that shows the item, if it has one, or share a picture of the map, which keeps it.",
    ),
    DroppedExclusion => (
        "dropped.exclusion",
        Dropped,
        "Exclusions from Needs attention that this version can't use (from a newer RustGIS, or damaged) were not applied, so the features they cover can appear in Needs attention again. The entries are kept when the project is saved, unchanged except that a rejected duplicate gains \"ignored\": \"duplicate\", its other fields as they were.",
        "Open the project in a newer RustGIS to apply exclusions from a newer version, or inspect and re-exclude the features in Needs attention.",
    ),
    DroppedLayer => (
        "dropped.layer",
        Dropped,
        "A layer or a basemap was left out of a map published to a server, because the server can't show it, doesn't host its tiles or has no matching basemap.",
        "Publish the layer's data on its own, add the tiles to the map on the server, or pick a basemap the server offers there.",
    ),
    DroppedTable => (
        "dropped.table",
        Dropped,
        "Tables or views of a database file were left out because they have no geometry column.",
        "Join the table to one with a geometry column in an SQL query (`layer.addSql`), or export it to CSV and add that as a table.",
    ),
    DroppedTableLimit => (
        "dropped.table-limit",
        Dropped,
        "Tables of a database or a GeoPackage added together were left out because they didn't fit in memory beside those loaded before them.",
        "Add a table left out by its name (`\"layer\"` in `layer.addDatabase` or `layer.addData`), read the tables in place with `\"stream\": true` (a GeoPackage's attribute tables and local engineering drawings are always copied), or raise the whole-read cap if one is set.",
    ),
    ChangedRepaired => (
        "changed.repaired",
        Changed,
        "A value a file held that RustGIS can't use, such as a size out of range, a repeated id or a reference to something that isn't there, was changed or cleared.",
        "Check what the notice names, and correct it in the file or set it again.",
    ),
    ChangedCsvGuard => (
        "changed.csv-guard",
        Changed,
        "CSV text was prefixed with an apostrophe to protect against spreadsheet formula execution.",
        "Keep the protective prefix when opening CSV in a spreadsheet; use GeoPackage when exact text must be stored without a prefix."
    ),
    ChangedTruncated => (
        "changed.truncated",
        Changed,
        "A number lost its fractional part because the field holds whole numbers.",
        "Use a decimal field to keep the fractional part.",
    ),
    ChangedFieldName => (
        "changed.field-name",
        Changed,
        "A field name was changed to fit the format it was written to, or prefixed with an apostrophe for CSV spreadsheet protection.",
        "Use distinct names for GeoJSON. For a GeoPackage or Shapefile, use names that are unique ignoring case. A Shapefile also limits names to 10 bytes. For CSV, use names that do not need spreadsheet protection."
    ),
    ChangedCut => (
        "changed.cut",
        Changed,
        "Text, or a list a file gave, was cut short to fit a format or a limit.",
        "Shorten the text, name or list in the source; on export, to what the format holds (254 bytes for a Shapefile; nothing past a NUL character), or write to a format without the limit, such as GeoPackage."
    ),
    ChangedBody => (
        "changed.body",
        Changed,
        "Longitude and latitude on a body other than the Earth were written as Earth coordinates, because the format cannot say which body they are on.",
        "Export in the layer's own coordinate system, which keeps its body.",
    ),
    ChangedEncoding => (
        "changed.encoding",
        Changed,
        "Text could not be represented in its source or destination encoding, so replacement characters or equivalent ASCII text were used.",
        "For a Shapefile or dBASE table, set the encoding Add Data parameter or provide a matching .cpg file. Save a DXF as UTF-8 or with its $DWGCODEPAGE, or use a service that sends UTF-8. For a MapInfo file, correct the Charset line of its .mif. For a member of a ZIP, rename it and zip it again with UTF-8 names. TIFF copyright tags hold ASCII only. Keep the original credits with the exported file."
    ),
    ChangedDatabase => (
        "changed.database",
        Changed,
        "The database stored different coordinates, heights, measures or field values for a feature. The layer shows the saved values.",
        "Check the column types, defaults and triggers on the table before you edit the feature again."
    ),
    ChangedRounded => (
        "changed.rounded",
        Changed,
        "A number or time was rounded to what the format or the field holds.",
        "Keep the source file where finer values matter, or write to a format that holds them (times finer than the format keeps, numbers past a dBase field's precision, or whole numbers past 2^53 in a decimal field)."
    ),
    ChangedAlphaScale => (
        "changed.alpha-scale",
        Changed,
        "A georeferenced GeoTIFF stores alpha as a fraction of the opaque value. The opacity stays the same but the numbers change.",
        "For calculations in the original units, multiply the saved alpha by the divisor in the notice. Keep the original file."
    ),
    ChangedDateType => (
        "changed.date-type",
        Changed,
        "A date was changed to a date and time at midnight UTC, because the format it was sent in has no type for dates.",
        "Use only the day of these values where the data is read, or make the field a date there.",
    ),
    ChangedGridStep => (
        "changed.grid-step",
        Changed,
        "A map frame's graticule or measured grid was drawn at a wider step than asked, because its step was too fine for the frame: it would have taken more than about 200 lines (400 across, for a graticule's step across of its own), or 100 lines each way for a measured grid.",
        "Give the grid a larger step, or draw it over a smaller frame, to keep the step asked.",
    ),
    ChangedFrameShape => (
        "changed.frame-shape",
        Changed,
        "A map frame shaped by a layer's polygons was drawn as its rectangle, because the polygons couldn't shape it: its map has no polygon layer of that name (or more than one), the layer is read in place, the filter doesn't read or picks none of its polygons, they lie wholly outside the frame, an inward buffer leaves nothing of them in the frame, a buffer is too much to work out round so many corners, the frame's map can't place all of them (a tilted frame whose polygons reach past its horizon, or a polygon across the edge of a world projection's map), or the frame is on a globe.",
        "Name one polygon layer of the frame's map, held whole, give a filter that picks some of its polygons, move or untilt the frame's map over them, or use a smaller buffer or a filter that takes fewer polygons.",
    ),
    ApproximatedRockHachures => (
        "approximated.rock-hachures",
        Approximated,
        "A Shaded Relief's rock hachures were drawn otherwise than set: seeded farther apart, as the view would hold more seeds than one drawing tries, or as part of the layer's picture in a PDF or SVG, under its mask or tone curve or when memory ran short.",
        "For the spacing set, use a smaller map frame or page, or wider spacing; for vector strokes, take the layer's mask and tone curve away.",
    ),
    DroppedRockHachures => (
        "dropped.rock-hachures",
        Dropped,
        "A Shaded Relief's rock hachures weren't drawn, as its raster is read in place or memory ran short.",
        "Add the raster as a file read whole, or draw a smaller map frame or page.",
    ),
    ApproximatedFrameShape => (
        "approximated.frame-shape",
        Approximated,
        "A map frame shaped by a layer's polygons was cut to a thinned outline of them. The notice says what that lost: rings narrower than the outline's spacing; corners merged to stay under 65535 sides; detail finer than the whole layer's outline, where a polygon that can't be placed on the frame's map, or crosses its edge, keeps the frame from having its own; or holes no wider than 0.3 mm on the page, which an inward buffer closed instead of widening.",
        "Shape the frame by fewer or larger polygons, with a filter, or by a layer of simpler polygons; for detail lost to the whole layer's outline, leave out with a filter the polygons the frame's map can't place or that cross its edge; for a closed hole, draw the frame at a larger scale.",
    ),
    ChangedSeriesFrame => (
        "changed.series-frame",
        Changed,
        "A map series page left its frame showing what it showed before, because its feature has no geometry, or none the frame's map can place (all of it past an orthographic or polar map's horizon, or places that can't be converted).",
        "Give the page's feature a geometry, or show the frame's map in a projection that shows where the feature is.",
    ),
    ApproximatedSeriesFit => (
        "approximated.series-fit",
        Approximated,
        "A map series page was fitted to the box round its feature rather than to the feature as the map draws it, so the frame shows more room round it than its margin: on a map in another coordinate system, the feature has more than 20,000 places, which a page step doesn't convert one by one, or places the map can't convert.",
        "Show the frame's map in the index layer's own coordinate system, or simplify the index layer's features.",
    ),
    ApproximatedProfile => (
        "approximated.profile",
        Approximated,
        "A layout profile was drawn, but not exactly as its raster and settings give: read at 10,000 samples where its section line crosses more cells; cut flat at an end of its value axis; not at its map's scale; or with fill labels changed (cut to 100 characters, control characters replaced by spaces, or taken from the legend where the fill field is missing). The notice says which.",
        "To read every cell, shorten the section line; for values cut flat, widen or remove min and max, or make the box taller or the exaggeration smaller; for the map's scale, change the frame's scale or the section line until an element can be that wide; and for labels, correct the fill field and its values.",
    ),
    ChangedGridTypeStep => (
        "changed.grid-type-step",
        Changed,
        "A map frame's grid changed type, between a graticule and a measured grid, so the step it had, and its step across, were cleared, as degrees and map units don't carry over: the grid picks its own step.",
        "Give the grid a step for its new type (`step`, and `stepY` for a step across of its own), with the type or after it.",
    ),
    ChangedOverlayGrid => (
        "changed.overlay-grid",
        Changed,
        "Polygons or lines were written as the boolean overlay gave them: coordinates rounded to its fine grid and vertices in the middle of straight edges left out, so a border or an end shared with a feature the tool left whole may no longer match.",
        "Where shared borders or ends must match, snap the output to the input layer's vertices, or check it with a topology tool."
    ),
    ChangedInvalidGeometry => (
        "changed.invalid-geometry",
        Changed,
        "A valid polygon feature became invalid after simplifying (for example, rings that cross or parts that overlap), because Douglas-Peucker simplification does not preserve topology.",
        "Run Repair Geometry on the output (its default Shells Minus Holes rule joins overlapping parts; Even-Odd excludes the overlap), or simplify again with a smaller tolerance."
    ),
    ChangedPosition => (
        "changed.position",
        Changed,
        "Positions were moved to fit the coordinate system they were written in, for example vertices beyond 85.05 degrees north or south in Web Mercator.",
        "Export in a coordinate system that holds the positions, such as WGS 84."
    ),
    ChangedElevationBox => (
        "changed.elevation-box",
        Changed,
        "The box asked for reached past the area elevation tiles cover (longitudes within 180 degrees, latitudes within 85.05 degrees), so the elevation raster was made for the part of it inside that area.",
        "Ask for a box inside the area the tiles cover; elevation tiles have none beyond it."
    ),
    ChangedLabelField => (
        "changed.label-field",
        Changed,
        "A label class of a saved style applied to a layer named a field the layer doesn't have, so it labels another of the layer's fields: the Default class keeps the layer's own label field, and another class takes the Default class's field (or the first field that looks like a name).",
        "Add the field the style names to the layer, or set the label class's field or text in the layer's labels.",
    ),
    ApproximatedNorthSvg => (
        "approximated.north-svg",
        Approximated,
        "A layout north arrow's own SVG was drawn as a picture of 256 to 700 pixels on its longer side, not as vectors: a PDF or SVG export records the picture, and a page that enlarges it, such as a large arrow in a high-resolution PNG, draws it softer than the built-in vector arrow.",
        "Where a sharp arrow matters, use the built-in arrow, or, in a PNG, make the arrow's box smaller so its picture isn't enlarged.",
    ),
    ApproximatedTextHatch => (
        "approximated.text-hatch",
        Approximated,
        "Letters hatched with lines were drawn filled instead, as a line of text would take more than 50 000 lines at the hatch's spacing.",
        "Hatch the text with a wider spacing, make its letters smaller, or break it into shorter lines.",
    ),
    ApproximatedPdfBlend => (
        "approximated.pdf-blend",
        Approximated,
        "A PDF blends a layer, or a layer's features, set to the Additive blend with Screen, as PDF has no blend mode that sums colours: it looks the same over black, and can be darker elsewhere.",
        "Export a PNG, or an SVG to open in a web browser, where the colours are summed; or set the blend that is Additive, the layer's or its features', to Screen, so that the map and the PDF look alike.",
    ),
    ApproximatedLabelRepel => (
        "approximated.label-repel",
        Approximated,
        "Labels of a class that moves its crowded labels apart (repel) were placed one at a time, as a class that doesn't repel places them: labels along a line, turned, curved, moved by hand, all shown or whose duplicates are removed, crowded labels past the 300 one drawing moves apart together, crowded labels whose feature is out of sight in a tilted view, and crowded labels whose moving apart took more work than one drawing allows. Or crowded names were left out before every way to break them into lines was tried, as that took more work than one drawing allows.",
        "Use a point or polygon layer's upright, straight labels for the names to move apart, with Show All and Remove Duplicates off; where many are crowded, zoom in, or filter the layer so that fewer of them are drawn.",
    ),
    ApproximatedLabelObstacles => (
        "approximated.label-obstacles",
        Approximated,
        "Points, lines or polygons in view were left out of the obstacles that labels keep clear of, because a frame holds only as many obstacles as memory allows and walks only so much of its lines, outlines and fills.",
        "Zoom in, filter the layer, or set its obstacle weight to zero if labels may overlap its features.",
    ),
    ApproximatedLabelReport => (
        "approximated.label-report",
        Approximated,
        "A label report placed names approximately: either the map also shows layers read in place whose features weren't read from their sources (only rows already in memory were drawn, so their names and obstacles may differ from the full layers), or the layout's map frame has a non-rectangular shape and the report counts pre-clip placement inside its bounding box.",
        "Load layers read in place whole first (`layer.loadAll`) or hide them before running `labels.report`; for a shaped map frame, check the rendered page to see which labels the frame's shape clips.",
    ),
    ApproximatedTravelTime => (
        "approximated.travel-time",
        Approximated,
        "A travel time used a fallback speed, an estimated stop or station time, or a timetable with unknown clock changes.",
        "Supply missing speeds or set Speed. For transit, check missing stop times, station paths and the timetable on days the clocks change.",
    ),
    ApproximatedAreaGrid => (
        "approximated.area-grid",
        Approximated,
        "A reached-area polygon was drawn on a coarser grid than its trim distance asked for, to stay within memory, so its outline is rougher than the requested spacing.",
        "Use smaller breaks or a larger Trim Distance, or run on a computer with more free memory, for a finer polygon outline.",
    ),
    ApproximatedCoincidentPoints => (
        "approximated.coincident-points",
        Approximated,
        "Several input points of an interpolation lie at one place, so they were averaged into one point there: it goes through their mean, not through each of them.",
        "Where the points differ for a reason (a depth, a date, a repeated reading), interpolate them apart with a filter; a duplicate can be deleted.",
    ),
    ApproximatedDatum => (
        "approximated.datum",
        Approximated,
        "A datum RustGIS does not shift was treated as WGS 84, so places may be a little off.",
        "On reading, give the coordinate system with a known transformation to WGS 84; on export, export in the layer's own coordinate system."
    ),
    ApproximatedTransformation => (
        "approximated.transformation",
        Approximated,
        "A more accurate datum transformation, usually a grid shift, wasn't available or wasn't applied, so a less accurate one, or none, was used; places may be off by up to the difference.",
        "For a datum's grid, turn on Settings › Datum Grids › Download Datum Grids, or put the grid in the `datum-grids` folder in RustGIS's app data on a computer. A grid the file's own definition names isn't applied: give the layer its EPSG code, or a definition with a shift RustGIS applies."
    ),
    ApproximatedZm => (
        "approximated.zm",
        Approximated,
        "A Z (height) or M (measure) value was worked out between the values of the vertices beside it, not read from the data, or a new vertex was left without one where they have none or it lies on no edge.",
        "Give the vertex its measured height or measure where it matters: a value worked out is the one a straight edge between its neighbours has there."
    ),
    ApproximatedCurve => (
        "approximated.curve",
        Approximated,
        "Curves, circles, rotated boxes or edges that follow the Earth's curve were read, drawn or written as straight segments.",
        "Keep the source file where exact curves matter: RustGIS draws curves as straight segments."
    ),
    ApproximatedMultipatch => (
        "approximated.multipatch",
        Approximated,
        "A multipatch was drawn flat instead of as its 3D faces: as its footprint, with its lowest and highest Z in fields, or as the outline of its points where its faces could not be merged or none of them was seen from above.",
        "Keep the source file where the 3D faces matter: RustGIS draws a multipatch as its footprint or the outline of its points."
    ),
    ApproximatedOverview => (
        "approximated.overview",
        Approximated,
        "A raster's overview values were used instead of full-resolution samples, including for a georeference or projection warp.",
        "Run Spectral Analysis directly in the app, through the Assistant or MCP, for full-resolution in-place points or zones. For a script overview fallback, undo the script when appropriate or remove the affected features before recreating them with the feature-creation command separately in the app. Move that command out of the script before future runs to read original elevation pixels before the edit lands. For a reduced raster that cannot be read in place, load the whole raster before assigning heights when full-resolution values matter. Before georeferencing or projecting, load the full-resolution raster when full-resolution values matter."
    ),
    ApproximatedFeatureSample => (
        "approximated.feature-sample",
        Approximated,
        "The map drew a sample of the features in view.",
        "Zoom in to see all features.",
    ),
    ApproximatedGrouping => (
        "approximated.grouping",
        Approximated,
        "Some points of a clustered or displaced layer were drawn alone at their own place, because a view groups only as many points as memory allows.",
        "Filter or clip the layer to fewer points, or turn on the map's View Clipping so that only points near the view are grouped."
    ),
    ApproximatedLevels => (
        "approximated.levels",
        Approximated,
        "Symbol levels were drawn less strictly than set: part of a layer was drawn a feature, a point or a batch of features at a time instead of level by level, or a style's levels were read in part (levels past 255 drawn together, a symbol's polygon outlines at different levels drawn as its last one, at its level, the ones under it left out, outlines at different levels among a renderer's classes drawn at one, a lone marker drawn at level 0, a saved fill or outline level that isn't a whole number from 0 to 255 read as the nearest one, or as none: a fill at its place in the stack, an outline with its feature's top fill), so where features overlap, one feature's lower marks, strokes or fills may cover another's upper ones.",
        "Where the overlap matters, filter or clip the layer to fewer features, or draw those features without displacement, or as a layer of their own above the rest; for a symbol's outlines left out, draw them as a line layer of the polygons' outlines."
    ),
    ApproximatedPolygonsInverted => (
        "approximated.polygons-inverted",
        Approximated,
        "A polygon layer set to be filled outside its polygons drew them filled instead: it is read in place from its file, whose features are read a batch and a view at a time; it was drawn on the globe; its features are styled one by one (symbols by expression, sizes by field, Proportional Symbols) or it is extruded, the setting kept; or the rings it cuts out of the view have more vertices than memory allows copying. An imported style's inverted polygon renderer was left out where the layer can't take it: on a layer of lines or points it draws with the renderer inside it, on a graphics layer each graphic with its own symbol; one with no renderer inside it, or none RustGIS reads, or a heat map, draws without it.",
        "Load the whole layer (Load All Features, `layer.loadAll`) to fill outside it; on the globe, switch to a flat map; style the layer by class, not feature by feature, and without extrusion; zoom in, or filter or clip the layer to fewer features. Apply a style with an inverted polygon renderer to a polygon layer, with a renderer inside it.",
    ),
    ApproximatedKeptStyle => (
        "approximated.kept-style",
        Approximated,
        "A service refresh got an answer cut short that lacks a field the layer's symbology, marker sizes or labels read, or gives no numbers in one they need numbers from. They were kept, as what was left out may supply them, and may draw as unset until an answer does.",
        "Refresh again with a filter or limit that returns the whole answer, or set the symbology, sizes or labels to fields the layer has.",
    ),
    ApproximatedMergedFeatures => (
        "approximated.merged-features",
        Approximated,
        "A layer set to merge its features drew them apart, each with its own outline or line ends: it is read in place from its file, whose features are read a batch and a view at a time; it was drawn on the globe; its features are styled one by one (symbols by expression, sizes by field, Proportional Symbols) or it is extruded, the setting kept; or its lines and polygons have more vertices than memory allows merging. An imported style's merged feature renderer was left out where the layer can't take it: on a layer of points it draws with the renderer inside it, on a graphics layer each graphic with its own symbol; one with no renderer inside it, or none RustGIS reads, or a heat map, draws without it.",
        "Load the whole layer (Load All Features, `layer.loadAll`) to merge its features; on the globe, switch to a flat map to see them merged; style the layer by class, not feature by feature, and without extrusion; filter or clip a layer too large to merge to fewer features. Apply a style with a merged feature renderer to a line or polygon layer, with a renderer inside it.",
    ),
    ApproximatedStyleEffect => (
        "approximated.style-effect",
        Approximated,
        "Draw effects of an imported style were drawn otherwise than QGIS draws them: a symbol layer's shadow or glow under the whole layer, different ones in a layer's symbols as the first, one drawn over its symbols under them, one drawn without its symbols (no Source effect) with them, a ramp-coloured glow in its first colour, a blending mode other than normal (a shadow's default multiply too) as RustGIS blends, an offset, spread, blur or opacity past what RustGIS draws at its nearest, one in map units at a fixed scale or in a unit RustGIS doesn't know as millimetres, or a setting that doesn't read at QGIS's default.",
        "Check the layer's Shadow and Glow in RustGIS (its Effects) and adjust them where the drawing matters.",
    ),
    ApproximatedArrowLine => (
        "approximated.arrow-line",
        Approximated,
        "Arrow lines of an imported style were drawn otherwise than QGIS draws them: widths, heads, outlines or offsets past what RustGIS draws at the nearest, a length or offset that doesn't read as a number as QGIS's default or none, a kind of head or arrow RustGIS doesn't read at the end or whole, a curve or repeat setting it doesn't read as on, a hairline outline 1 point wide, an outline width too large or not a number as a hairline or QGIS's default width, a fill of a pattern or several layers in one colour with one outline, an arrow line in a line pattern fill as a plain line as wide as its body, without heads or outline, and an annotation's or a print layout line's symbol with an arrow line as one line in its top layer's colour and width (an arrow as wide as its body), without heads, outline, offset, markers or the layers under it, and in an annotation without dashes either.",
        "Check the layer's arrow in RustGIS (its Symbology) and adjust it where the drawing matters.",
    ),
    ApproximatedLineGradient => (
        "approximated.line-gradient",
        Approximated,
        "A layer whose strokes change colour along the line (a stroke's gradient) was drawn otherwise than set: from a copy with fewer vertices, as memory has no room for its full shapes, so the colours along a winding stretch may shift a little as the map zooms; or as pictures rather than vectors in a PDF or SVG, which have no such stroke. The layer's own data is not changed.",
        "To keep the colours still, filter or clip the layer to fewer features, or close other work that holds memory; for vector lines in a PDF or SVG, take the gradient off.",
    ),
    ApproximatedMarkOffset => (
        "approximated.mark-offset",
        Approximated,
        "Marks of an imported style were put nearer than QGIS puts them: a point's or a marker line's mark offset (with the line's own offset) past the farthest RustGIS puts a mark, 10,000 points along a line or 100 points to its side, drawn at that, and one that doesn't read as a number, or offsets infinite both ways whose sum isn't a number, drawn at none.",
        "Check the layer's markers in RustGIS (its Symbology) and move them where the drawing matters.",
    ),
    ApproximatedResolution => (
        "approximated.resolution",
        Approximated,
        "A page, or a map frame on it, was drawn at a lower resolution than asked, because a page holds at most 12,000 pixels a side and 100 million pixels in all (25 million in the browser), and a map, on its own or in a frame, at most 8,192 a side.",
        "Export a smaller page to keep the resolution asked. You can also ask for the dpi the notice gives when it is at least the lowest the command takes (36 dpi for a layout, 48 for a presentation, 72 for a report); a lower request is raised to that, so the notice comes back."
    ),
    ApproximatedScanTurn => (
        "approximated.scan-turn",
        Approximated,
        "A scan turned over the map was made at a coarser grid than its file's pixels, because the turned picture would hold more samples than this computer's limit for one raster.",
        "Crop the file, or turn a smaller scan, to keep its resolution; a computer with more free memory keeps more of it."
    ),
    ApproximatedRasterTurn => (
        "approximated.raster-turn",
        Approximated,
        "A raster layer with a rotation set (Style, Rotation) was drawn without it on the globe, where a raster lies as its file places it. The rotation is kept.",
        "Switch the map to a flat projection to see the raster turned, or set its rotation to 0."
    ),
    ApproximatedWarpGrid => (
        "approximated.warp-grid",
        Approximated,
        "A raster warped onto its control points was made on a coarser grid than its pixels, because the warped picture would hold more samples than this computer's limit for one raster.",
        "Crop the file to the part you need, add it, and place the control points on it again; a computer with more free memory keeps more of its resolution."
    ),
    ApproximatedTerrainTiles => (
        "approximated.terrain-tiles",
        Approximated,
        "A 3D terrain's elevation tiles couldn't be read, with no coarser tile to stand in for them, so the ground they cover has no known height and was drawn at 0 m. A lake with a level of its own keeps it.",
        "Check the terrain's tile address and that its server has tiles there, then draw or export again. A map view says this once a project, with the count of the first view that had failures; an export says it again for its own. A tile that failed is not asked for again at once: after fixing the server, wait for the tile cache's retry delay (60 seconds, or the delay the server asked for) before drawing again."
    ),
    ApproximatedNoDataGap => (
        "approximated.nodata-gap",
        Approximated,
        "A height or other value was interpolated across cells with no value: a place on a line whose cell is no-data, or that lies between vertices with no-data between them, got a value from the nearest vertices with one on either side.",
        "Fill the no-data cells of the elevation model (Fill Depressions, or Fill No Data) before measuring, or check the rows the notice counts."
    ),
    ApproximatedKrigingFallback => (
        "approximated.kriging-fallback",
        Approximated,
        "Ordinary Kriging could not solve the kriging equations of some cells or cross-validated points, so each of them took the inverse distance weighting of its nearest points instead, with the variogram's sill as its variance: a stand-in, not a kriging estimate or a measure of its uncertainty.",
        "Run Ordinary Kriging again with a small `nugget`, such as 1% of the `sill`. Joining points that lie almost at one place can be enough, and so can fewer `neighbours` or the Spherical or Exponential `model` when the `model` is Gaussian. Each of these changes the estimates, so check the new surface and its variance."
    ),
    ApproximatedSightLine => (
        "approximated.sight-line",
        Approximated,
        "A line of sight read the ground at points more than a cell apart, because it reads at most 10,000 points along a line, so a ridge narrower than their spacing can be missed; or it found no ground under part of the line, off the elevation raster or on no-data, and counted it as hidden.",
        "For a target on the ground (`targetHeight` 0), check it with a viewshed from the same observer (`analysis.viewshed`), which reads the ground a cell at a time along each ray; a viewshed sees only the ground, so it can't check a raised target. Splitting the line does not help: each part puts its observer on the ground where it starts. Where part of the line has no place in the raster's coordinate system, or is off the raster or on no-data, use an elevation raster whose coordinate system, extent and data cover the whole line."
    ),
    ApproximatedLineOverlap => (
        "approximated.line-overlap",
        Approximated,
        "Dissolve kept two slanted line segments apart that may overlap, because their coordinates are too large, too small or too close together to test exactly whether they lie on one line, so any length they share stays in the result twice.",
        "Project the layer to a coordinate system whose coordinates are of ordinary size (between 1e-100 and 1e100, and not closer together than 1e-100) before dissolving."
    ),
    ApproximatedCellScale => (
        "approximated.cell-scale",
        Approximated,
        "A terrain result measured a Mercator elevation model's cells as they are stored, not as long as they are on the ground, so its slopes or shading come out too flat (cells shorter on the ground) or too steep (cells longer on the ground), unless a zFactor already makes up for it.",
        "Pass `\"method\": \"ground\"` (removing any Mercator scale correction from `zFactor` while keeping elevation unit conversions) to scale each row's (or column's, for north-first Mercator definitions) cells by latitude on the ground, or project the elevation model to a local system (a UTM zone) before running slope or hillshade; when the zFactor is 1 the notice also gives a zFactor that fits the model's centre latitude, right only near it, unless the zFactor already makes up for it."
    ),
    ApproximatedResampled => (
        "approximated.resampled",
        Approximated,
        "A raster on another grid or coordinate system was resampled onto the output grid so its cells could be combined with the primary raster.",
        "Project the raster onto the output grid beforehand (`raster.project` with `grid`), or pass `resampling` to choose how it is sampled."
    ),
    ApproximatedMapProjection => (
        "approximated.map-projection",
        Approximated,
        "The map couldn't take a coordinate system as its projection, such as a QGIS project's custom system that no EPSG or ESRI code names or a geographic system on another datum or prime meridian, so it is drawn in Web Mercator or in Equirectangular (plate carrée) on WGS 84 instead; the layers keep their own systems.",
        "Set the map's projection yourself (map.projection) to an EPSG or ESRI code for the system, or for one near it."
    ),
    ApproximatedStagingScale => (
        "approximated.staging-scale",
        Approximated,
        "A GeoLibre tool's vector layers were staged in one UTM zone though they reach far from its central meridian, so a tool that measures on the plane measures lengths and areas too large there.",
        "Make a layer of the part within a few degrees of one zone (Make Layer From Selected Features, `select.layerFromSelection`) and run the tool on it, as a selection alone is staged in its whole layer's zone; or measure lengths and areas on the ellipsoid with Calculate Geometry (`edit.calculateGeometry`)."
    ),
    ApproximatedOverlayShare => (
        "approximated.overlay-share",
        Approximated,
        "An overlay tool took a feature's share of a zone from the map plane where the ground differs: a feature that crosses the antimeridian without being split there was taken the long way round, as the map draws it, and for a polygon with an edge beyond 85.05 degrees running east or west, or one so narrow next to its zones that the overlay's rounding can move its area by more than 1%, its share and its area on the ground can disagree.",
        "Split features at the antimeridian, and keep polygons' edges beyond 85.05 degrees along meridians, before running the tool; for a very narrow polygon, check its result against Calculate Geometry (`edit.calculateGeometry`) on the clipped parts."
    ),
    DroppedPdfAppearance => (
        "dropped.pdf-appearance",
        Dropped,
        "The PDF renderer could not draw some content, a mask or an annotation, so it was left blank or left out.",
        "Check the affected page against the original PDF."
    ),
    DroppedPlacement => (
        "dropped.placement",
        Dropped,
        "A PDF page's or world file's coordinates were left out, because the PDF stores them in a form RustGIS does not read (OGC /LGIDict), or the world file or its .prj could not be read or used, or differed from a GeoTIFF's own tags: the raster opens without them, or keeps its other coordinates.",
        "For a PDF, export the map again with coordinates in an ISO 32000 viewport. For a world file, put a readable world file and matching .prj beside the image and add it again, or check which coordinates are right."
    ),
    DroppedPackageDocument => (
        "dropped.package-document",
        Dropped,
        "An ArcGIS package's project, map, layer or layout file (.aprx, .mapx, .lyrx, .pagx, .mxd, .lyr) was left out: RustGIS opens the data the package holds, not how ArcGIS draws it, so its symbols, labels and layout are not used.",
        "Style the added layers in RustGIS, or export the map from ArcGIS as a PDF or a picture to see it as drawn there."
    ),
    DroppedPackageData => (
        "dropped.package-data",
        Dropped,
        "An ArcGIS package held data outside the folders RustGIS opens (its commondata folder and its newest version folder), in folders nested too deep to look through, in folders or files that couldn't be read, in text files, which may be tables (each is read as one when added by itself), or in files no reader of RustGIS opens, so it was left out.",
        "Add what RustGIS reads of that data by itself: by its path in the package with Add Data's \"layer\", or from the folder the package was unpacked to, in the packages folder. Data in a format no reader of RustGIS opens stays in that folder: convert it with a program that reads it."
    ),
    DroppedUnreadableLayer => (
        "dropped.unreadable-layer",
        Dropped,
        "A layer's data couldn't be read (its file is missing or unreadable, or its source refused the read), so the layer is in the project without its data: maps, exports and tools leave it out until it is read. The layer and its link to the data are kept and saved unchanged.",
        "Restore the file and open the project again, or point the layer at its data with Repair Data Source."
    ),
    DroppedPackageItem => (
        "dropped.package-item",
        Dropped,
        "An ArcGIS package held a geoprocessing toolbox (.atbx, .tbx, .pyt), an ArcGIS style (.stylx, .style), or a style beside a dataset or a text file (.qml, .sld), none of which is used when the package is added, so it was left out.",
        "Use the toolbox or the ArcGIS style in ArcGIS; the package's data is added without them. A QGIS style (.qml) beside a file, with exactly its name, is applied when that file is added by itself, from the folder the package was unpacked to; apply one beside a geodatabase to its layers with Import QGIS Style. RustGIS does not read a .sld style."
    ),
    DroppedColorKey => (
        "dropped.color-key",
        Dropped,
        "A layout's colorbar or bivariate key was drawn as an empty placeholder, as its layer is no longer drawn in a way it can show.",
        "Draw the layer again in a way the element shows, which its notice says, or pick another layer for it. For a bivariate key whose order no longer names the classes, give the order again, or null for the usual one."
    ),
    DroppedElement => (
        "dropped.element",
        Dropped,
        "An element of an XML file that this reader doesn't keep was left out, such as the extensions, links and satellite counts of GPX points.",
        "Keep the source file. Export the details you need to another format before importing, or read them with a tool that keeps them."
    ),
    DroppedTimeZone => (
        "dropped.time-zone",
        Dropped,
        "The time zone set on a date-time field was left out of a file, copy or shared item, which holds the clock times as written: a program that reads them as UTC takes them for other moments.",
        "Tell whoever uses the file which time zone its times are in, or share a project, which keeps the setting. An export to PostGIS writes the moments themselves."
    ),
    ApproximatedPictured => (
        "approximated.pictured",
        Approximated,
        "Part of a page, or all of it, was drawn as pictures and not vectors, because its vectors would pass the size a page's content may come to (256 MB, or 64 MB in the browser).",
        "Zoom in or hide layers with very many features to keep the vectors, or raise the dpi for sharper pictures."
    ),
    ApproximatedPdfFont => (
        "approximated.pdf-font",
        Approximated,
        "PDF text may be drawn with a substitute font, or not drawn, because a font the page chooses can't be read or isn't in the file.",
        "Embed the original fonts in the PDF before importing it, and where an embedded font can't be read, regenerate the PDF with a readable copy of it."
    ),
    ApproximatedStyle => (
        "approximated.style",
        Approximated,
        "A web style draws part of a layer's symbology differently from the map, such as line widths by a field that grow by area on the map and in a straight line in the style, labels whose priority the style leaves out, or stacked strokes a web style, layer, map or scene leaves out.",
        "Set the layer's symbology to what the style can draw (for widths by a field, Scaling In a straight line, and no Width expression over them; for stacked strokes, Use a Single Stroke, and Use the Layer's Strokes for each class with its own), then share or export the style again."
    ),
    ApproximatedQgisExport => (
        "approximated.qgis-export",
        Approximated,
        "An exported QGIS style (.qml) holds part of a layer's look otherwise than RustGIS draws it, such as proportional symbols of a layer that isn't of points written as one symbol of their base size, a blend mode QGIS doesn't have written as Normal, sizes and widths by a field's range of values left out under an expression's, markers smaller than a point, lines of no width or stacked marks larger or farther off than RustGIS draws them by such a range, a range too narrow for QGIS, classes by an expression, label classes by a clause, labels' text, sizes, colours and angles by an expression, or a heat map's weight written as RustGIS has it, which QGIS may read otherwise, a heat map's colour ramp sampled where the style has no room for all the places it turns, a stroke that fades along a dashed or offset line written in one colour, or without its cap and join, image markers written as circles, an extrusion raised on the map by QGIS's 2.5D renderer, labels beside a line's middle written centred on it, polygon labels curved along their centre lines written centred, offsets of labels QGIS doesn't offset left out, a halo in a colour that stands out from each label's own colour written in one colour, how much labels keep off the layer's features written as QGIS's obstacle weight, markers smaller than a point written at a point, classes switched off that only expressions paint written switched on, a class order set by hand that Import QGIS Style sorts again, font markers' characters XML can't hold written as A, a transparency that isn't a number written opaque, or class values, labels, field names, expressions and font names written without the characters XML can't hold.",
        "Check the layer in QGIS after loading the style, and set the part the notice names by hand there.",
    ),
    ApproximatedQgisImport => (
        "approximated.qgis-import",
        Approximated,
        "A QGIS style read by Import QGIS Style (or with a QGIS project) draws part of a layer's look otherwise than QGIS draws it: a heat map's radius, its colour ramp where RustGIS's fade from clear can't follow it, its render quality or its legend's colour bar, or the heat map left out on a layer that isn't of points or is drawn as tiles; point clusters' or displacement's colour, opacity, shape, distances, placement or labels, or grouping left out on a layer that isn't of points, is drawn as tiles or is under a heat map; or a 2.5D renderer's features drawn flat, some (a height of 0 or less, or no number) or all (a height or symbol RustGIS's extrusion doesn't take, a layer in degrees or not of polygons, a field the layer hasn't); sizes or widths by a field the layer hasn't are drawn at its symbols' own; an interpolated line is drawn fading between the two colours at its ends, in one colour where a field or an expression sets them or where only one is drawn, and in one width; a curve drawn by hand in a size, width or angle assistant isn't followed; line markers' dashes are drawn solid, their round ends square, and their square or round ends scaled with their length when sized by expression; the offsets of a marker's layers sized by expression are scaled with its size where QGIS leaves them; or a layer's features' blending mode is left out on a raster or on tiles.",
        "Check the layer against QGIS, and set the part the notice names by hand in the Symbology pane where it has the setting (RustGIS picks a heat map's render quality itself and draws its own colour bar in legends, which takes no QGIS legend settings).",
    ),
    ApproximatedServiceStyle => (
        "approximated.service-style",
        Approximated,
        "A map or feature service layer's own symbology was drawn otherwise than the service draws it, or left out in part or in whole, such as a symbol size or line width past RustGIS's largest drawn at it, hatched fills or dashed outlines drawn solid, a marker's angle or offset left out, a picture marker drawn as a circle, or a description that couldn't be read, so the layer has RustGIS's single symbol.",
        "Check the layer against the service's own map, and set its symbology by hand (Symbology pane) where it matters; the notice lists what was drawn otherwise."
    ),
    AssumedNullMarker => (
        "assumed.null-marker",
        Assumed,
        "A value written as the text <Null>, which some programs write for a missing value, was read as empty (null).",
        "Write the value another way if the text Null is meant as text, not as an empty value."
    ),
    AssumedCrs => (
        "assumed.crs",
        Assumed,
        "The file does not say which coordinate system its coordinates are in, or says one RustGIS cannot use, so RustGIS read them as longitude and latitude (WGS 84).",
        "Give the coordinate system the coordinates are in (\"crs\" when adding the data, or Define Projection)."
    ),
    AssumedEngineeringCrs => (
        "assumed.engineering-crs",
        Assumed,
        "The file says its coordinates are on a flat local plane without saying their unit, so RustGIS read them as a local engineering system in metres.",
        "If the coordinates are in another unit, or have a place on the globe, give the coordinate system (\"crs\" when adding the data, or Define Projection)."
    ),
    AssumedImageSize => (
        "assumed.image-size",
        Assumed,
        "A control point file says the size of the image it was made for, and the layer's file has another size, so RustGIS read the points' pixel positions as they are.",
        "Check the points on the layer. If the layer is a scaled copy of that image, scale the columns and rows of the points by the ratio of the two sizes, or load the points on the image they were made for."
    ),
    AssumedPointsFormat => (
        "assumed.points-format",
        Assumed,
        "A control point file starts its header with mapX, as a QGIS points file does, but has no residual column, so RustGIS read it as a CSV: the rows are the sourceY it holds, not with their sign changed.",
        "If the file is a QGIS points file, load it as a QGIS points file (format \"points\" in raster.gcpRead; the pane does this for a .points name)."
    ),
    AssumedBandColours => (
        "assumed.band-colours",
        Assumed,
        "RustGIS chose bands for the RGB display of a raster because its metadata did not identify all three colour channels.",
        "Choose the intended red, green and blue bands in the Symbology pane or with the Band Combination command."
    ),
    AssumedEncoding => (
        "assumed.encoding",
        Assumed,
        "The file does not name its text encoding, or names one RustGIS does not read, so RustGIS assumed one (UTF-8, Latin-1 for a DXF, or Windows-1252 for a MapInfo file).",
        "For a Shapefile or dBASE table, set the encoding Add Data parameter or provide a matching .cpg file. Save a DXF as UTF-8. Export a MapInfo file again as UTF-8, or correct the Charset line of its .mif."
    ),
    AssumedExtrusionDirection => (
        "assumed.extrusion-direction",
        Assumed,
        "A DXF entity was placed using a fallback extrusion direction because the supplied Z component (group 230) could not be read.",
        "Correct the extrusion direction in the source drawing and import it again."
    ),
    AssumedNoQuery => (
        "assumed.no-query",
        Assumed,
        "A layer's definition query could not be read, so RustGIS read the layer as if it had no query. A service refresh removes the query, unless the service cut its answer short: the query is then kept, as its field may be in what was left out, and isn't applied. Other operations ignore it for that operation.",
        "Fix or clear the layer's definition query (Data › Definition Query)."
    ),
    AssumedTimeZone => (
        "assumed.time-zone",
        Assumed,
        "The computer's time zone could not be read, so {date} and {time} printed the time in UTC.",
        "Set the computer's time zone (on Linux, a TZ that names a zone the system has, or its time zone data installed), then draw or export again."
    ),
    AssumedClockTime => (
        "assumed.clock-time",
        Assumed,
        "A date-time field with a time zone set holds clock times that aren't one moment there: skipped when clocks go forward, taken as the later moment, or shown twice when they go back, taken as the earlier one. Or layers merged into one set different time zones on the same field, which then has none, so its clock times are taken as UTC.",
        "Check those times where the hour matters: write them with their offset from UTC (2026-11-01T01:30:00-06:00) so the intended moment is kept (PostGIS stores timestamptz values in UTC without keeping the original offset), or correct them. For merged layers whose values were recorded in the same zone, set that time zone on the field in each first; if the layers hold values from different local zones, write explicit UTC offsets before merging."
    ),
    AssumedColourDepth => (
        "assumed.colour-depth",
        Assumed,
        "A virtual point cloud (.vpc) lists tiles whose colours pass 255 and tiles whose colours never do, so all were read as 16-bit colours, as LAS asks: if the dimmer tiles hold 8-bit colours, they show dark.",
        "Write the tiles with colours of one depth (16-bit, as LAS asks), or add a dimmer tile by itself, which reads colours that never pass 255 as 8-bit."
    ),
    AssumedVerticalCrs => (
        "assumed.vertical-crs",
        Assumed,
        "A layer's or table's heights are recorded in a vertical coordinate system RustGIS cannot use, so RustGIS takes them as in an unknown vertical system.",
        "Open the project in a RustGIS release that reads that vertical system (a newer one, if a newer release saved it), or correct the layer's vertical system in the project file."
    ),
    AssumedShapefileOrder => (
        "assumed.shapefile-order",
        Assumed,
        "A Shapefile's .shx index couldn't be read or isn't one, so RustGIS paired its shapes with the .dbf rows in the order the .shp holds them.",
        "Repair or rebuild the Shapefile's .shx index, or remove a corrupt .shx if file order is intended, then add the layer again."
    ),
    AssumedTravelDirection => (
        "assumed.travel-direction",
        Assumed,
        "A line's one-way value was not understood, so RustGIS took the line as open both ways.",
        "Write the one-way field using supported values (1, yes, FT or F as drawn; -1, reverse, TF or T against it; 0, no, B, both or empty for both ways; N or none for closed)."
    ),
    DroppedJoin => (
        "dropped.join",
        Dropped,
        "A join, or the fields it adds, was left out.",
        "Save or package the project, which holds the table or layer a join reads, and give a layer at most 16 joins."
    ),
    ChangedJoin => (
        "changed.join",
        Changed,
        "Joined fields were written as the layer's own fields, without the join that kept them up to date.",
        "Keep the project: what was packaged no longer follows changes to the joined table."
    ),
}

/// The guide's page of loss codes, which has an entry for each, anchored by its identifier.
pub const GUIDE: &str = "https://rustgis.app/user-guide/loss-codes/";

impl LossCode {
    /// The address of this code's entry in the guide: what it means, where it is said and what to
    /// do about it.
    pub fn doc_url(self) -> String {
        format!("{GUIDE}#{}", self.spec().id)
    }

    /// The code this identifier names.
    pub fn from_id(id: &str) -> Option<LossCode> {
        Self::ALL.iter().copied().find(|code| code.spec().id == id)
    }
}

/// A code's identifier, effect on the data, and what the user can do about it.
pub struct LossSpec {
    pub id: &'static str,
    pub kind: LossKind,
    /// What happened to the data, said the same way wherever the code comes from: the app shows it
    /// beside a notice, offline, and the guide's entry opens with it.
    pub meaning: &'static str,
    pub action: &'static str,
}

/// A message produced at the point a reader or tool detects a loss.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LossMessage {
    pub code: LossCode,
    pub text: String,
}

/// Something a reader, writer or tool says, and the loss it reports, if any: the code travels
/// with the text wherever the text goes, to the notice that says it.
///
/// It has no `Display` and turns into no `String`, so a code isn't dropped by formatting the note
/// or passing it on as text: [`Note::prefixed`] and [`Note::map_text`] keep it. The words alone
/// ([`Note::text`], [`Note::as_str`], [`Notes::texts`]) are for sinks that show or store text
/// only, such as a manifest or a refusal's message; a note read through them loses its code.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Note {
    pub text: String,
    pub loss: Option<LossCode>,
    /// What the note counts, for code that groups or adds up notes: it reads this, never the
    /// words, which may be reworded or translated. Boxed, so a note without one stays small.
    pub tally: Option<Box<Tally>>,
}

impl Note {
    /// A note that reports a loss.
    pub fn loss(code: LossCode, text: impl Into<String>) -> Self {
        Self { text: text.into(), loss: Some(code), tally: None }
    }

    /// A note that reports no loss.
    pub fn plain(text: impl Into<String>) -> Self {
        Self { text: text.into(), loss: None, tally: None }
    }

    /// A note that says `tally` in its own words ([`Tally::text`]), with the loss it reports, if any.
    pub fn tallied(loss: Option<LossCode>, tally: Tally) -> Self {
        Self { text: tally.text(), loss, tally: Some(Box::new(tally)) }
    }

    /// The same note, counting `tally`.
    pub fn with_tally(self, tally: Tally) -> Self {
        Self { tally: Some(Box::new(tally)), ..self }
    }

    /// The same note, its text after `prefix: ` (the layer or file it is about).
    pub fn prefixed(self, prefix: &str) -> Self {
        Self { text: format!("{prefix}: {}", self.text), ..self }
    }

    /// The same note, its text changed by `f` (a qualifier added).
    pub fn map_text(self, f: impl FnOnce(String) -> String) -> Self {
        Self { text: f(self.text), ..self }
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }

    pub fn contains(&self, pattern: &str) -> bool {
        self.text.contains(pattern)
    }

    pub fn starts_with(&self, pattern: &str) -> bool {
        self.text.starts_with(pattern)
    }

    pub fn ends_with(&self, pattern: &str) -> bool {
        self.text.ends_with(pattern)
    }
}

/// A name read from a file (a layer's, a table's) as a notice shows it: its control characters
/// (C0, DEL and C1), which could drive a terminal, written as `\u{..}` escapes; every other
/// character as it is.
pub fn shown(name: &str) -> String {
    name.chars().map(|c| if c.is_control() { c.escape_unicode().to_string() } else { c.to_string() }).collect()
}

impl From<String> for Note {
    fn from(text: String) -> Self {
        Self::plain(text)
    }
}

impl From<&str> for Note {
    fn from(text: &str) -> Self {
        Self::plain(text)
    }
}

impl From<&String> for Note {
    fn from(text: &String) -> Self {
        Self::plain(text.as_str())
    }
}

impl From<LossMessage> for Note {
    fn from(loss: LossMessage) -> Self {
        Self::loss(loss.code, loss.text)
    }
}

/// A plain note equals its words; a note that reports a loss equals no plain text.
impl PartialEq<str> for Note {
    fn eq(&self, other: &str) -> bool {
        self.loss.is_none() && self.text == other
    }
}

impl PartialEq<&str> for Note {
    fn eq(&self, other: &&str) -> bool {
        self == *other
    }
}

impl PartialEq<String> for Note {
    fn eq(&self, other: &String) -> bool {
        self == other.as_str()
    }
}

/// Who found what a [`Tally`] counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Finder {
    /// GDAL's conversion of a file RustGIS doesn't read itself.
    Gdal,
    /// DuckDB's conversion of a table.
    Duckdb,
    /// RustGIS's own check.
    Rustgis,
}

impl Finder {
    fn prefix(self) -> &'static str {
        match self {
            Self::Gdal => "GDAL: ",
            Self::Duckdb => "DuckDB: ",
            Self::Rustgis => "",
        }
    }
}

/// What a [`Tally`] counts.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Counted {
    /// Features or rows of another geometry type than the layer's, left out.
    OtherGeometryType,
    /// Rows without a geometry, left out.
    RowsWithoutGeometry,
    /// Features with an infinite Z or M value, read as missing.
    InfiniteZm,
    /// Features with curves, whose Z or M values GDAL loses as it makes them straight.
    CurveZm,
    /// Lines and polygons that may have been such, where a field hides the types of the shapes.
    HiddenCurveZm,
    /// Features with Z or M values read in x and y only, as GDAL makes the curves of a collection among
    /// them straight only so.
    CollectionZm,
    /// Rows that couldn't be read while checking a replacement.
    UnreadableRows,
    /// A layer with no declared coordinate system, left unprojected: its count is 1.
    NoDeclaredCrs,
    /// Integer overflow warnings, whatever value overflowed.
    IntegerOverflow,
    /// Times a converting program gave this warning, in its own words.
    Warning(String),
}

/// What a note counts, how many and who found it: what notes from several layers are grouped and
/// added up by, so that rewording a note changes no decision or total.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Tally {
    pub by: Finder,
    pub counted: Counted,
    /// How many, or `None` where the number isn't known.
    pub count: Option<u64>,
}

impl Tally {
    pub fn new(by: Finder, counted: Counted, count: Option<u64>) -> Self {
        Self { by, counted, count }
    }

    /// What this count says, naming no layer, so that it also says a total over several.
    pub fn text(&self) -> String {
        let n = self.count.map_or_else(|| "an unknown number of".to_string(), |n| n.to_string());
        let what = match (&self.counted, self.by) {
            (Counted::OtherGeometryType, Finder::Duckdb) => match self.count {
                Some(_) => format!("{n} rows of another geometry type were left out"),
                None => format!("{n} rows of another geometry type may have been left out"),
            },
            (Counted::OtherGeometryType, _) => match self.count {
                Some(_) => format!("{n} features of another geometry type were left out"),
                None => format!("{n} features of another geometry type may have been left out"),
            },
            (Counted::RowsWithoutGeometry, _) => match self.count {
                Some(_) => format!("{n} rows without a geometry were left out"),
                None => format!("{n} rows without a geometry may have been left out"),
            },
            (Counted::InfiniteZm, _) => {
                let features = if self.count == Some(1) { "feature" } else { "features" };
                format!("{n} {features} had infinite Z or M values (heights or measures), which are read as missing")
            }
            (Counted::CurveZm, _) => {
                let features = if self.count == Some(1) { "feature" } else { "features" };
                format!("{n} {features} with curves lost Z or M values (heights or measures) as the curves were made straight")
            }
            (Counted::HiddenCurveZm, _) => {
                let features = if self.count == Some(1) { "feature" } else { "features" };
                format!(
                    "{n} {features} lost Z or M values (heights or measures): a field named OGR_GEOMETRY hides which shapes had curves, whose values can't be trusted"
                )
            }
            (Counted::CollectionZm, _) => {
                let features = if self.count == Some(1) { "feature" } else { "features" };
                let lost = if self.count.is_some() { "lost" } else { "may have lost" };
                format!(
                    "{n} {features} {lost} Z or M values (heights or measures), because a collection with curves in the layer is converted in x and y only"
                )
            }
            (Counted::UnreadableRows, _) => format!("{n} rows could not be read while checking the replacement"),
            // Said of each layer that has none, so with no count.
            (Counted::NoDeclaredCrs, _) => "no declared coordinate system; the coordinates were left unprojected".to_string(),
            (Counted::IntegerOverflow, _) => format!("{n} integer overflow warning(s)"),
            (Counted::Warning(line), _) => format!("{line} ({n} occurrence(s))"),
        };
        format!("{}{what}", self.by.prefix())
    }
}

/// What a reader, a source or a write says, in order: plain text pushed onto it stays plain, and
/// a [`Note::loss`] keeps its code.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Notes(Vec<Note>);

impl Notes {
    pub fn new() -> Self {
        Self(Vec::new())
    }

    pub fn push(&mut self, note: impl Into<Note>) {
        self.0.push(note.into());
    }

    pub fn insert(&mut self, at: usize, note: impl Into<Note>) {
        self.0.insert(at, note.into());
    }

    /// Says that `features` more had an infinite height or measure, read as missing: one note,
    /// whose count grows.
    pub(crate) fn count_infinite_zm(&mut self, features: u64) {
        // Called for each feature read: only one that has such a value makes the note again.
        if features == 0 {
            return;
        }
        let infinite = |note: &&mut Note| note.tally.as_ref().is_some_and(|t| t.counted == Counted::InfiniteZm);
        let note = self.0.iter_mut().find(infinite);
        let before = note.as_ref().and_then(|n| n.tally.as_ref()?.count).unwrap_or(0);
        let Some(count) = before.checked_add(features).filter(|n| *n > 0) else { return };
        let counted = Note::tallied(Some(LossCode::DroppedZm), Tally::new(Finder::Rustgis, Counted::InfiniteZm, Some(count)));
        match note {
            Some(note) => *note = counted,
            None => self.0.push(counted),
        }
    }

    pub fn retain(&mut self, keep: impl FnMut(&Note) -> bool) {
        self.0.retain(keep);
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub fn truncate(&mut self, len: usize) {
        self.0.truncate(len);
    }

    pub fn drain(&mut self, range: impl std::ops::RangeBounds<usize>) -> std::vec::Drain<'_, Note> {
        self.0.drain(range)
    }

    pub fn dedup(&mut self) {
        self.0.dedup();
    }

    pub fn pop(&mut self) -> Option<Note> {
        self.0.pop()
    }

    /// Their words alone, without their codes: for a sink that shows or stores text only.
    pub fn texts(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(Note::as_str)
    }

    /// Whether one of them has the text `text`, whatever its code: a match by wording alone,
    /// where `==` with a string matches a plain note only.
    pub fn says(&self, text: &str) -> bool {
        self.0.iter().any(|n| n.text == text)
    }

    /// Each, its text after `prefix: `.
    pub fn prefixed(self, prefix: &str) -> Self {
        Self(self.0.into_iter().map(|n| n.prefixed(prefix)).collect())
    }

    pub fn into_vec(self) -> Vec<Note> {
        self.0
    }
}

impl std::ops::Deref for Notes {
    type Target = [Note];
    fn deref(&self) -> &[Note] {
        &self.0
    }
}

impl<N: Into<Note>> Extend<N> for Notes {
    fn extend<I: IntoIterator<Item = N>>(&mut self, notes: I) {
        self.0.extend(notes.into_iter().map(Into::into));
    }
}

impl<N: Into<Note>> FromIterator<N> for Notes {
    fn from_iter<I: IntoIterator<Item = N>>(notes: I) -> Self {
        Self(notes.into_iter().map(Into::into).collect())
    }
}

impl<N: Into<Note>> From<Vec<N>> for Notes {
    fn from(notes: Vec<N>) -> Self {
        notes.into_iter().collect()
    }
}

impl IntoIterator for Notes {
    type Item = Note;
    type IntoIter = std::vec::IntoIter<Note>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

impl<'a> IntoIterator for &'a Notes {
    type Item = &'a Note;
    type IntoIter = std::slice::Iter<'a, Note>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

impl<S, const N: usize> PartialEq<[S; N]> for Notes
where
    Note: PartialEq<S>,
{
    fn eq(&self, other: &[S; N]) -> bool {
        self.0.len() == N && self.0.iter().zip(other).all(|(a, b)| a == b)
    }
}

impl<S> PartialEq<&[S]> for Notes
where
    Note: PartialEq<S>,
{
    fn eq(&self, other: &&[S]) -> bool {
        self.0.len() == other.len() && self.0.iter().zip(other.iter()).all(|(a, b)| a == b)
    }
}

impl<S> PartialEq<Vec<S>> for Notes
where
    Note: PartialEq<S>,
{
    fn eq(&self, other: &Vec<S>) -> bool {
        self.0.len() == other.len() && self.0.iter().zip(other).all(|(a, b)| a == b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A plain note equals its words and a coded one no plain words; prefixing, rewording,
    /// collecting and extending keep a code; `says` matches by wording alone.
    #[test]
    fn notes_keep_their_codes() {
        let plain = Note::plain("3 rows left out");
        let coded = Note::loss(LossCode::DroppedRing, "1 ring left out");
        assert_eq!(plain, "3 rows left out");
        assert_ne!(coded, "1 ring left out");
        assert_eq!(coded.clone().prefixed("a.rss"), Note::loss(LossCode::DroppedRing, "a.rss: 1 ring left out"));
        assert_eq!(coded.clone().map_text(|t| format!("{t}, in the view")).loss, Some(LossCode::DroppedRing));
        let mut notes: Notes = ["first"].into_iter().collect();
        notes.push(coded.clone());
        notes.extend([plain.clone()]);
        assert_eq!(notes.iter().map(|n| n.loss).collect::<Vec<_>>(), [None, Some(LossCode::DroppedRing), None]);
        assert!(notes.says("1 ring left out") && !notes.says("1 ring"));
        assert_eq!(notes.clone().prefixed("x")[1], Note::loss(LossCode::DroppedRing, "x: 1 ring left out"));
        assert_ne!(notes, ["first", "1 ring left out", "3 rows left out"]);
        assert_eq!(Notes::from(vec![String::from("a")]), ["a"]);
    }

    #[test]
    fn codes_are_unique_and_named_after_their_kind() {
        for (i, code) in LossCode::ALL.iter().enumerate() {
            let spec = code.spec();
            assert!(spec.id.starts_with(&format!("{}.", spec.kind.id())), "{} is not under {}", spec.id, spec.kind.id());
            assert!(LossCode::ALL[..i].iter().all(|other| other.spec().id != spec.id), "{} is declared twice", spec.id);
            assert_eq!(LossCode::from_id(spec.id), Some(*code));
        }
        assert_eq!(LossCode::from_id("dropped"), None);
        assert_eq!(LossKind::from_id("assumed"), Some(LossKind::Assumed));
        assert_eq!(LossKind::from_id("dropped.ring"), None);
    }

    #[test]
    fn the_guide_lists_every_code() {
        let guide = include_str!("../../../docs/user-guide/loss-codes.md").replace("\r\n", "\n");
        let headings: Vec<&str> = guide.lines().filter(|l| l.starts_with("### `")).collect();
        for code in LossCode::ALL {
            let spec = code.spec();
            // The anchor each notice links to ([`LossCode::doc_url`]), and what to do under it.
            let heading = format!("### `{0}` {{ #{0} }}", spec.id);
            let entry = guide.split(&format!("\n{heading}\n")).nth(1).unwrap_or_default();
            let entry = entry.split("\n### ").next().unwrap_or_default().split("\n## ").next().unwrap_or_default();
            assert!(!entry.is_empty(), "docs/user-guide/loss-codes.md should have the entry\n{heading}");
            let opening = entry.trim_start().split("\n\n").next().unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ");
            assert_eq!(opening.replace('`', ""), spec.meaning, "docs/user-guide/loss-codes.md: `{}` should open with its meaning", spec.id);
            let action = format!("**What to do:** {}", spec.action);
            assert!(entry.replace('\n', " ").contains(&action), "docs/user-guide/loss-codes.md: `{}` should say\n{action}", spec.id);
            assert!(code.doc_url().ends_with(&format!("/user-guide/loss-codes/#{}", spec.id)));
        }
        for heading in headings {
            let id = heading.trim_start_matches("### `").split('`').next().unwrap_or_default();
            assert!(LossCode::from_id(id).is_some(), "docs/user-guide/loss-codes.md lists `{id}`, which is not a loss code");
        }
    }
}
