//! The kinds of element a layout holds, and what each one takes.

use super::*;

/// The most grids a map frame takes by command and draws (#4019); a file's further ones are
/// saved again but not drawn.
pub const MAX_GRIDS: usize = 4;

/// What an element is.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ElementKind {
    MapFrame {
        /// The map shown (by name).
        map: String,
        /// Centre (longitude/latitude) and scale denominator on paper.
        center: Coord,
        scale: f64,
        #[serde(default)]
        shape: FrameShape,
        #[serde(default)]
        grid: Option<Grid>,
        /// The grids drawn over `grid`, in order (#4019). Left out with none, so layouts saved
        /// before keep their bytes.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        grids: Vec<Grid>,
        /// The section lines drawn over the frame (#2863). Left out with none, so layouts saved
        /// before keep their bytes.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        sections: Vec<Section>,
        /// Another frame whose extent this one outlines (an extent indicator).
        #[serde(default)]
        extent_of: Option<u32>,
        /// The extent indicator's outline colour and width (points): red and 2 unless set.
        #[serde(default = "indicator_color", skip_serializing_if = "is_indicator_color")]
        extent_color: Rgba,
        #[serde(default = "indicator_width", skip_serializing_if = "is_indicator_width")]
        extent_width: f64,
        /// The first extent indicator's fill (#4019), as [`ExtentIndicator::fill`]: read and set
        /// with [`ElementKind::extent_indicators`] and [`ElementKind::set_extent_indicators`].
        /// Left out when none, so layouts saved before keep their bytes.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        extent_fill: Option<Rgba>,
        /// The further frames it outlines (#3394), after `extent_of`'s: read and set the whole
        /// list with [`ElementKind::extent_indicators`] and
        /// [`ElementKind::set_extent_indicators`]. The first stays in the fields above, and this
        /// is left out when empty, so a frame with one indicator keeps its bytes.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        more_extents: Vec<ExtentIndicator>,
        /// Whether each outline carries its place in that list (1, 2, 3…) at its centre (#3394).
        /// Left out when not, so layouts saved before keep their bytes.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        extent_numbers: bool,
        /// Whether the frame leaves out its map's own graticule (#3261), the map view keeping it.
        /// Left out when not, so layouts saved before keep their bytes.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        hide_graticule: bool,
        /// The map theme it follows (#4887), by the name its map has it by: the frame shows what
        /// that theme records, whatever the map view shows ([`super::Layout::with_themes`]). Left
        /// out when none, so layouts saved before keep their bytes.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        theme: Option<String>,
        /// The outline drawn round the frame, along its shape: its colour and width (points), 0
        /// for none (#2557). Dark grey and 0.8 unless set, and left out then, so layouts saved
        /// before keep their bytes.
        #[serde(default = "frame_border_color", skip_serializing_if = "is_frame_border_color")]
        border_color: Rgba,
        #[serde(default = "frame_border_width", skip_serializing_if = "is_frame_border_width")]
        border_width: f64,
        /// The map turned to a bearing (degrees clockwise from north) and tilted to a pitch
        /// (degrees from looking straight down, 0 to 85), as the map view is.
        #[serde(default, skip_serializing_if = "is_zero")]
        bearing: f64,
        #[serde(default, skip_serializing_if = "is_zero")]
        pitch: f64,
    },
    NorthArrow {
        frame: u32,
        #[serde(default)]
        style: ArrowStyle,
        /// The filled parts.
        #[serde(default = "ink")]
        fill: Rgba,
        /// The outline and the `N`.
        #[serde(default = "ink")]
        outline: Rgba,
        /// The `N`'s family, as a text's `font`; left out when sans.
        #[serde(default, skip_serializing_if = "is_sans")]
        font: FontFamily,
        /// An installed family for the `N`, as a text's `font_name`.
        #[serde(default, deserialize_with = "de_element_font", skip_serializing_if = "Option::is_none")]
        font_name: Option<String>,
        /// The halo behind the `N` (#3645); left out until one is set, so layouts saved before
        /// keep their bytes.
        #[serde(default, deserialize_with = "de_text_halo", skip_serializing_if = "is_default")]
        halo: TextHalo,
        /// The user's own SVG (its text) drawn in place of the arrow and the `N`, turned with the
        /// map (#4308); left out when there is none, so layouts saved before keep their bytes.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        svg: Option<std::sync::Arc<str>>,
    },
    ScaleBar {
        frame: u32,
        #[serde(default)]
        units: ScaleUnits,
        /// Divisions along the bar, 1 to [`MAX_SCALE_DIVISIONS`].
        #[serde(default = "divisions")]
        divisions: usize,
        #[serde(default)]
        style: ScaleBarStyle,
        /// The lines, the alternating bar's dark divisions and the labels.
        #[serde(default = "ink")]
        color: Rgba,
        /// The alternating bar's light divisions.
        #[serde(default = "white")]
        fill: Rgba,
        /// The size of its labels, in points, within [`LAYOUT_TEXT_SIZE`] (#2581): the room over
        /// the bar and between labels follows in proportion, the bar keeping its size.
        /// [`SCALE_BAR_TEXT_PT`] unless set, and left out then, so layouts saved before keep their
        /// bytes.
        #[serde(default = "scale_bar_text_pt", skip_serializing_if = "is_scale_bar_text_pt")]
        text_size: f64,
        /// Parts the first division after zero is split into, 0 (none) to [`MAX_SCALE_SUBDIVISIONS`].
        #[serde(default, skip_serializing_if = "is_default")]
        subdivisions: usize,
        /// Divisions drawn left of zero, 0 to [`MAX_SCALE_BEFORE_ZERO`].
        #[serde(default, skip_serializing_if = "is_default")]
        divisions_before_zero: usize,
        /// Where the numbers sit against the bar.
        #[serde(default, skip_serializing_if = "is_default")]
        label_position: ScaleLabelPosition,
        /// Text printed in place of the units' abbreviation. `None` prints the abbreviation and
        /// `Some("")` prints nothing.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unit_label: Option<String>,
        /// Where the unit label sits.
        #[serde(default, skip_serializing_if = "is_default")]
        unit_label_position: UnitLabelPosition,
        /// Decimal places in the numbers, 0 to [`MAX_SCALE_DECIMALS`], their thousands set apart;
        /// none (auto), the decimals each label needs, as bars always printed.
        #[serde(default, deserialize_with = "de_scale_decimals", skip_serializing_if = "Option::is_none")]
        decimals: Option<u8>,
        /// What gives way when the bar's length does not fit its box.
        #[serde(default, skip_serializing_if = "is_default")]
        fit: ScaleBarFit,
        /// The length of each division in its units, metres with automatic units (#3741): the
        /// bar has `divisions` of exactly this length whatever its box's width, and `fit` isn't
        /// read. `None`, the fit decides it; left out then, so layouts saved before keep their
        /// bytes. From [`MIN_SCALE_DIVISION_VALUE`] to [`MAX_SCALE_DIVISION_VALUE`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        division_value: Option<f64>,
        /// The numbers' and unit's family, as a text's `font`; left out when sans.
        #[serde(default, skip_serializing_if = "is_sans")]
        font: FontFamily,
        /// An installed family for them, as a text's `font_name`.
        #[serde(default, deserialize_with = "de_element_font", skip_serializing_if = "Option::is_none")]
        font_name: Option<String>,
        /// The halo behind the numbers and unit (#3633); left out until one is set, so layouts
        /// saved before keep their bytes.
        #[serde(default, deserialize_with = "de_text_halo", skip_serializing_if = "is_default")]
        halo: TextHalo,
    },
    Legend {
        frame: u32,
        title: String,
        /// List every class of every visible layer. Off (the default), the legend shows what the
        /// frame draws: classes some drawn feature has, `<all other values>` only when used, and
        /// no layer that draws nothing at the frame's scale (#207).
        #[serde(default)]
        all_classes: bool,
        /// Leave `<all other values>` out of the legend, in either mode. Only the legend changes:
        /// the features it stands for are drawn as before.
        #[serde(default)]
        hide_other: bool,
        /// Include the grey fallback for Graduated Colors' missing numeric values. Absent in
        /// older layouts, whose appearance is preserved; this changes only the legend.
        #[serde(default, skip_serializing_if = "is_false")]
        show_no_data: bool,
        /// Layers (by name, any case) the legend leaves out though the map draws them: a mask, a
        /// highlight, a basemap-like layer. Empty, it lists every layer it would otherwise.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        exclude: Vec<String>,
        /// The layers (by name, any case) it lists first, in this order; the others follow as the
        /// map draws them (#3279). Empty, the map's order, and left out then, so layouts saved
        /// before keep their bytes.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        layer_order: Vec<String>,
        /// The layers (by name, any case) that each start a column (#3445): with any, its columns
        /// are those they open, and `columns` is not used. Empty, and left out then, so layouts
        /// saved before keep their bytes.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        column_breaks: Vec<String>,
        /// Every entry side by side in one row, however many (#3487): it sets the columns, so `columns`
        /// and `column_breaks` are not used with it. Left out when off, so layouts saved before keep
        /// their bytes.
        #[serde(default, skip_serializing_if = "is_false")]
        one_row: bool,
        /// The columns its rows are laid in, 1 to [`MAX_LEGEND_COLUMNS`], under its title: as even
        /// as they can be, a layer's name staying with the row under it. Under a fit that adds
        /// columns ([`LegendFit::AdjustColumns`], [`LegendFit::AdjustColumnsAndSize`]), the fewest
        /// it starts from.
        #[serde(default = "one_column", skip_serializing_if = "is_one_column")]
        columns: usize,
        /// The label it shows for a layer instead of the layer's name, by the layer's name (any
        /// case, as the map spells it): its row, or the name over its classes (#1654). The layer
        /// keeps its name everywhere else. A layer not in it shows its name.
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        labels: BTreeMap<String, String>,
        /// The colour of its text and lines (#2257); none, the dark grey of [`INK`]. Left out
        /// when none, so layouts saved before keep their bytes.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        color: Option<Rgba>,
        /// The size of its layers' names, in points, within [`LAYOUT_TEXT_SIZE`] (#2581); its
        /// classes' labels and subtitle are drawn at 17/18 of it (#4210). Its title, rows, swatches
        /// and gaps follow in proportion, a point symbol keeping the size the map draws it at unless
        /// `scaling` says otherwise. [`LEGEND_TEXT_PT`] unless set, and left out then, so layouts
        /// saved before keep their bytes.
        #[serde(default = "legend_text_pt", skip_serializing_if = "is_legend_text_pt")]
        text_size: f64,
        /// How its rows are fitted into its box: in its columns and at its text size as set
        /// (manual), or with its text shrunk, columns added, or both. Left out when manual, so
        /// layouts saved before keep their bytes.
        #[serde(default, skip_serializing_if = "LegendFit::is_manual")]
        fit: LegendFit,
        /// Whether it shows each layer's name over the layer's classes. Left out when shown, so
        /// layouts saved before keep their bytes.
        #[serde(default, skip_serializing_if = "LayerNames::is_shown")]
        show_layer_names: LayerNames,
        /// Its own labels for its layers' classes (#3187); a class not in them shows the label its
        /// layer gives it. Left out when empty, so layouts saved before keep their bytes.
        #[serde(default, skip_serializing_if = "ClassLabels::is_empty")]
        class_labels: ClassLabels,
        /// The classes it leaves out though the map draws them (#3735), by the label their layer
        /// gives them. Left out when empty, so layouts saved before keep their bytes.
        #[serde(default, skip_serializing_if = "HiddenClasses::is_empty")]
        hidden_classes: HiddenClasses,
        /// Its headings (#5196), each over a block of the layers and classes it names; what none
        /// names stays before the first. Left out when none, so layouts saved before keep their
        /// bytes.
        #[serde(default, skip_serializing_if = "LegendHeadings::is_empty")]
        headings: LegendHeadings,
        /// The codes, titles and texts it writes for classes (#5196). Left out when none, so layouts
        /// saved before keep their bytes.
        #[serde(default, skip_serializing_if = "ClassDetails::is_empty")]
        class_details: ClassDetails,
        /// Its own patches for layers and classes (#3735), drawn in place of their symbols' colours,
        /// width and form. Left out when empty, so layouts saved before keep their bytes.
        #[serde(default, skip_serializing_if = "LegendPatches::is_empty")]
        patches: LegendPatches,
        /// Whether its rows end in the number of features each stands for (#3237). Left out when
        /// not, so layouts saved before keep their bytes.
        #[serde(default, skip_serializing_if = "FeatureCounts::is_hidden")]
        show_counts: FeatureCounts,
        /// One line under its title (#3324), in the legend's ink at its rows' text size, at most
        /// [`MAX_LEGEND_SUBTITLE_CHARS`]. Left out when empty, so layouts saved before keep their
        /// bytes.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        subtitle: String,
        /// How it draws a point layer's rows of sizes (#3347). Left out as rows, so layouts saved
        /// before keep their bytes.
        #[serde(default, skip_serializing_if = "LegendSizes::is_rows")]
        sizes: LegendSizes,
        /// How wide and how tall the patch of a line or polygon row is (#3559), in points at the
        /// default text size within [`LEGEND_PATCH_WIDTH_RANGE`] and [`LEGEND_PATCH_HEIGHT_RANGE`]:
        /// they grow with `text_size`, a point symbol keeps the size the map draws it at unless
        /// `scaling` says otherwise, and its column is as wide as the widest. Each is left out at
        /// its default, so layouts saved before keep their bytes.
        #[serde(default = "legend_patch_width", skip_serializing_if = "is_legend_patch_width")]
        patch_width: f64,
        #[serde(default = "legend_patch_height", skip_serializing_if = "is_legend_patch_height")]
        patch_height: f64,
        /// The shape of its area patches (#3835); left out as a rectangle, so layouts saved before
        /// keep their bytes.
        #[serde(default, skip_serializing_if = "LegendPatchShape::is_rectangle")]
        patch_shape: LegendPatchShape,
        /// How its line rows are drawn (#3736); left out as a zigzag, so layouts saved before keep
        /// their bytes.
        #[serde(default, skip_serializing_if = "LegendLinePatch::is_zigzag")]
        line_patch: LegendLinePatch,
        /// How large its point symbols are drawn and how far apart its rows are (#3736); left out as
        /// usual, so layouts saved before keep their bytes.
        #[serde(default, deserialize_with = "de_legend_scaling", skip_serializing_if = "LegendScaling::is_usual")]
        scaling: LegendScaling,
        /// The width in mm its layer names and class labels are broken to (#3854), within
        /// [`LEGEND_WRAP_RANGE`]; left out when none, so layouts saved before keep their bytes.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        wrap_width: Option<f64>,
        /// The family of all its texts (#3639), as a text's `font`; left out when sans, so layouts
        /// saved before keep their bytes.
        #[serde(default, skip_serializing_if = "is_sans")]
        font: FontFamily,
        /// An installed family for them, as a text's `font_name`.
        #[serde(default, deserialize_with = "de_element_font", skip_serializing_if = "Option::is_none")]
        font_name: Option<String>,
        /// The weight and colour of each level of its texts (#3676); left out until one is set, so
        /// layouts saved before keep their bytes.
        #[serde(default, deserialize_with = "de_legend_styles", skip_serializing_if = "is_default")]
        styles: LegendStyles,
        /// The halo behind all its texts (#3722); left out until one is set, so layouts saved
        /// before keep their bytes.
        #[serde(default, deserialize_with = "de_text_halo", skip_serializing_if = "is_default")]
        halo: TextHalo,
    },
    /// The colour scale of a raster layer in a frame's map: a gradient bar for a stretch, steps
    /// for classes, a block per value for unique values and colour tables (#326); or a vector
    /// layer's Graduated Colors classes, a box each (#5197).
    Colorbar {
        frame: u32,
        /// The raster or Graduated Colors layer (by name); `None` is the frame map's top shown
        /// raster with a colour scale that isn't drawn by classes ([`colorbar_layer`]).
        #[serde(default)]
        layer: Option<String>,
        /// Drawn beside the bar, e.g. the units: `Elevation (m)`.
        #[serde(default)]
        title: String,
        #[serde(default)]
        orientation: Orientation,
        /// Labelled values along a continuous bar, the ends included (2 labels the minimum and
        /// maximum). Classes, unique values and a raster's stops (#4002) label their own breaks and
        /// values.
        #[serde(default = "ticks")]
        ticks: usize,
        #[serde(default)]
        tick_side: TickSide,
        /// Run the other way: low values on the right of a horizontal bar (left by default), at
        /// the top of a vertical one (the bottom by default).
        #[serde(default)]
        reverse: bool,
        /// The colour of its text and lines (#2257); none, the dark grey of [`INK`]. Left out
        /// when none, so layouts saved before keep their bytes.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        color: Option<Rgba>,
        /// The size of its labels, in points, within [`LAYOUT_TEXT_SIZE`]: the bar makes room
        /// for them. This and `decimals` are left out at their defaults, so layouts saved before
        /// keep their bytes.
        #[serde(default = "colorbar_text_pt", skip_serializing_if = "is_colorbar_text_pt")]
        text_size: f64,
        /// The decimals its labels are written with, 0 to [`MAX_COLORBAR_DECIMALS`], their
        /// thousands set apart; none (auto), a ramp's labels with the decimals that tell them
        /// apart, classes' and values' shortened and a raster's stops as they are.
        #[serde(default, deserialize_with = "de_scale_decimals", skip_serializing_if = "Option::is_none")]
        decimals: Option<u8>,
    },
    /// Text; dynamic tokens (`{page}`, `{date}`, `{scale}`…) expand when drawn.
    Text {
        text: String,
        size: f64,
        color: Rgba,
        #[serde(default)]
        bold: bool,
        /// Slanted, as water and ocean names are.
        #[serde(default, skip_serializing_if = "is_false")]
        italic: bool,
        /// Where each line sits across the element.
        #[serde(default, skip_serializing_if = "is_left")]
        align: TextAlign,
        /// Justified (#5198): each line its wrap breaks off a paragraph spread to the box's width
        /// by widening its spaces only; a paragraph's last line, and a line without a space, sit
        /// at the left whatever `align` says, so a text that doesn't wrap draws at the left. The
        /// commands set `align` to left with it. Left out when off, so layouts saved before keep
        /// their bytes.
        #[serde(default, skip_serializing_if = "is_false")]
        justify: bool,
        /// Space added between letters, in points (spaced-out ocean names); negative tightens.
        #[serde(default, skip_serializing_if = "is_zero")]
        letter_spacing: f64,
        /// Sans-serif or serif; left out when sans, so layouts saved before keep their bytes. With
        /// `font_name`, the family drawn where that one isn't installed.
        #[serde(default, skip_serializing_if = "is_sans")]
        font: FontFamily,
        /// An installed font family, by the name the font gives it ("Garamond", #762): drawn in
        /// it where it is installed, else in `font`. Left out when none; kept as a label's font is
        /// (trimmed, bounded, none when not a name).
        #[serde(default, deserialize_with = "de_element_font", skip_serializing_if = "Option::is_none")]
        font_name: Option<String>,
        /// Turned about the centre of its box, in degrees clockwise as a frame's `bearing` is
        /// (90 reads top to bottom, -90 bottom to top), -180 to 180 ([`rotation()`]); the element's
        /// box stays the unturned one. Left out when 0, so layouts saved before keep their bytes.
        #[serde(default, skip_serializing_if = "is_zero")]
        rotation: f64,
        /// Broken into lines at spaces to fit the width of its (unturned) box when drawn, after
        /// its dynamic text is filled in (#2346); off, its lines break only where the text has a
        /// line break. Left out when off, so layouts saved before keep their bytes.
        #[serde(default, skip_serializing_if = "is_false")]
        wrap: bool,
        /// Where its block of lines sits down the (unturned) box. Left out when top, so layouts
        /// saved before keep their bytes.
        #[serde(default, skip_serializing_if = "is_top")]
        valign: TextVAlign,
        /// The space between its lines, as a multiple of the usual ([`MIN_LINE_SPACING`] to
        /// [`MAX_LINE_SPACING`]). Left out when usual, so layouts saved before keep their bytes.
        #[serde(default = "line_spacing", skip_serializing_if = "is_line_spacing", deserialize_with = "de_line_spacing")]
        line_spacing: f64,
        /// Its words in upper or lower case when drawn, after its dynamic text is filled in. Left
        /// out when as typed, so layouts saved before keep their bytes.
        #[serde(default, skip_serializing_if = "is_no_case")]
        case: TextCase,
        /// The halo behind its letters (#3690); left out until one is set, so layouts saved
        /// before keep their bytes.
        #[serde(default, deserialize_with = "de_text_halo", skip_serializing_if = "is_default")]
        halo: TextHalo,
        /// The line along its letters' edges (#3459); left out when none, so layouts saved
        /// before keep their bytes.
        #[serde(default, deserialize_with = "de_text_outline", skip_serializing_if = "Option::is_none")]
        outline: Option<TextOutline>,
        /// What fills its letters (#3459); left out when solid, so layouts saved before keep their
        /// bytes.
        #[serde(default, skip_serializing_if = "is_solid_fill")]
        fill: TextFill,
        /// Its inline marks are read (#5198): `**bold**`, `*italic*` and
        /// `{color=#A8431F}…{/color}` ([`read_markup`]) draw their part in that look, the marks
        /// themselves left out; off, they are drawn as typed. Left out when off, so layouts saved
        /// before keep their bytes.
        #[serde(default, skip_serializing_if = "is_false")]
        markup: bool,
        /// Its dynamic text is drawn as typed (#5303): `{date}` stays `{date}`, as in a credit
        /// another party wrote. Left out when off, so layouts saved before keep their bytes.
        #[serde(default, skip_serializing_if = "is_false")]
        literal: bool,
        /// A simple boundary, relative to this text's box. Always wraps when present.
        #[serde(default, rename = "flowPolygon", skip_serializing_if = "Option::is_none")]
        flow_polygon: Option<FlowPolygon>,
    },
    Picture {
        /// Base64 PNG or JPEG.
        image: String,
        /// The file it was read from, as the command was given it, when [`picture_source_kept`]
        /// keeps it: a picture whose image is missing names it, and can be read from it again.
        /// Left out when none, so layouts saved before keep their bytes.
        #[serde(default, deserialize_with = "de_picture_source", skip_serializing_if = "picture_source_unkept")]
        source: Option<String>,
        /// The shape its image is cut to (#5200): a rectangle, the default, fits the whole image
        /// in its box as pictures always drew; any other shape is covered by the image, centred
        /// and cut, never stretched. Left out when a rectangle, so layouts saved before keep their
        /// bytes.
        #[serde(default, skip_serializing_if = "is_default")]
        clip: PictureClip,
        /// Its corners rounded by this much, in millimetres, when `clip` is rounded (0: square
        /// corners; drawn at most half its shorter side). Left out when 0.
        #[serde(default, skip_serializing_if = "is_zero")]
        radius: f64,
    },
    /// The attribute table of a layer in a frame's map.
    Table {
        frame: u32,
        layer: String,
        #[serde(default = "rows")]
        rows: usize,
        /// The colour of its text and lines (#2257); none, the dark grey of [`INK`]. Left out
        /// when none, so layouts saved before keep their bytes.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        color: Option<Rgba>,
        /// The fields shown as its columns, in this order, by their own names; none, the layer's
        /// fields in its own order. A name the layer has no field of, spelled so, is drawn over a
        /// dash in each row, and a field given that name later is shown there. This and the
        /// options below are left out at their defaults, so layouts saved before keep their bytes.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        fields: Vec<String>,
        /// The size of its text, in points, within [`LAYOUT_TEXT_SIZE`]: its rows and columns
        /// follow in proportion.
        #[serde(default = "table_text_pt", skip_serializing_if = "is_table_text_pt")]
        text_size: f64,
        /// The row of field names over its rows.
        #[serde(default = "yes", skip_serializing_if = "is_true")]
        header: bool,
        /// The field its rows are ordered by, by its own name; none, the layer's order. Kept when
        /// the layer loses the field, and its rows then come in the layer's order.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sort: Option<String>,
        /// The largest value of `sort` first.
        #[serde(default, skip_serializing_if = "is_false")]
        descending: bool,
        /// Only the layer's selected features: with none selected, no rows.
        #[serde(default, skip_serializing_if = "is_false")]
        selected_only: bool,
        /// Only the features the frame shows: those inside it that its filters draw, whether or
        /// not the layer is turned on.
        #[serde(default, skip_serializing_if = "is_false")]
        in_frame_only: bool,
    },
    /// A bar chart of a numeric field of a layer in a frame's map: one bar per feature, or one
    /// per value of a `group` field ([`ElementKind::chart_data_of`], #2487).
    Chart {
        frame: u32,
        layer: String,
        field: String,
        /// Bars are labelled with this field, if set (not read when grouped: a bar is labelled
        /// with its value of `group`).
        #[serde(default)]
        label: Option<String>,
        /// The colour of its labels and title (#2257); none, the dark grey of [`INK`]. Its bars
        /// keep their own colour. Left out when none, so layouts saved before keep their bytes.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        color: Option<Rgba>,
        /// One bar per value of this field, its height `statistic` of `field` over the features
        /// with that value; none, one bar per feature. The fields below are left out at their
        /// defaults, so layouts saved before keep their bytes.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        group: Option<String>,
        /// What a grouped bar measures (sum by default); a bar per feature is its own value.
        #[serde(default, skip_serializing_if = "is_default")]
        statistic: StatKind,
        #[serde(default, skip_serializing_if = "is_default")]
        order: ChartOrder,
        /// The most bars drawn, 1 to [`MAX_CHART_BARS`] (read clamped).
        #[serde(default = "chart_bars", skip_serializing_if = "is_chart_bars")]
        bars: usize,
        /// The bars past `bars` gathered in a last "Other" bar (so `bars` - 1 of their own),
        /// rather than left out.
        #[serde(default, skip_serializing_if = "is_false")]
        other: bool,
        /// Bars running across (the default) or columns standing up ([`ChartLook`]). This and the
        /// options below are left out at their defaults, so layouts saved before keep their bytes.
        #[serde(default, skip_serializing_if = "is_default")]
        orientation: Orientation,
        /// Each bar's value written past its end.
        #[serde(default, skip_serializing_if = "is_false")]
        values: bool,
        /// The decimals those values are written with, 0 to [`MAX_CHART_DECIMALS`]; none, up to
        /// two, the zeros they end in dropped.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        decimals: Option<u8>,
        /// Its own title, "" for none; none, the title it is given ([`ElementKind::chart_title`]).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        /// Its bars' colour; none, [`CHART_BAR`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bar_color: Option<Rgba>,
        /// Where bars running across have their labels in the labels' column: at its left (the
        /// default), or at its right, against the bars. Columns have theirs centred under them.
        #[serde(default, skip_serializing_if = "is_left")]
        label_align: TextAlign,
        /// Each bar in the colour its features have on the map, by the layer's symbology classes
        /// (#2487 part 3): a bar per feature its feature's, a grouped bar the colour its features
        /// share. A bar whose features have several, and an Other bar, keep `bar_color`.
        #[serde(default, skip_serializing_if = "is_false")]
        classes: bool,
        /// Each grouped bar split by the values of this field, a stretch per value, with a key over
        /// the bars (#2487 part 3b). Read only when the chart groups by another field and sums or
        /// counts, so that its stretches add up to their bar ([`ElementKind::chart_stack`]).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stack: Option<String>,
        /// Drawn as its mirror image, its text reading as ever (#2487 part 4): bars running across
        /// from the right, their labels at the right; columns hanging from the top, their labels
        /// over them. Beside a chart drawn the usual way, the two face each other.
        #[serde(default, skip_serializing_if = "is_false")]
        mirror: bool,
        /// The value at the far end of its bars' room, so that charts given the same one share a
        /// scale; a bar past it runs to that end. None, or one not above 0 (not read), its bars'
        /// own. Drawn as a range (#5314), any number, the end of its scale ([`range_limits`]).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max: Option<f64>,
        /// Its labels left out, their room given to the bars.
        #[serde(default, skip_serializing_if = "is_false")]
        hide_labels: bool,
        /// A line round each bar, or each stretch of a stacked one; none by default.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bar_outline: Option<ChartOutline>,
        /// The shape it draws its bars' values as (#2860): bars, the default, or a treemap. Read
        /// only when it can take it ([`ElementKind::chart_form`]); left out at its default, so
        /// layouts saved before keep their bytes.
        #[serde(default, skip_serializing_if = "is_default")]
        form: ChartForm,
        /// Its values written as their share of the whole, a percentage (#2860 part 2): read with
        /// `values` on, by a form whose shapes are parts of a whole ([`ChartLook::percent`]); kept
        /// for one otherwise. Left out when off, so layouts saved before keep their bytes.
        #[serde(default, skip_serializing_if = "is_false")]
        percent: bool,
        /// Drawn as a range (#5314), the field of each row's second value, at its diamond end: per
        /// feature, or grouped its `statistic` over the group's features, as `field`'s. Grouped without
        /// one, a range draws each group's least and greatest value of `field`. Read only by
        /// a range; left out when none, so layouts saved before keep their bytes.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        field2: Option<String>,
        /// Drawn as a range, the colours of its first and second ends; none, [`CHART_RANGE_ENDS`].
        /// Its line between them takes `bar_color`, [`CHART_RANGE_LINE`] without one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        end_colors: Option<[Rgba; 2]>,
        /// Drawn as a range, the names its key gives its first and second ends; none, or a blank
        /// one, its field's ([`ElementKind::chart_end_names`]).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        end_names: Option<[String; 2]>,
        /// Drawn as a range, the start of its scale, any number ([`range_limits`]); none, its
        /// smallest value rounded down.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min: Option<f64>,
    },
    /// A rectangle drawn on the page (a neatline or a backdrop). `width` is the outline's, in
    /// points (0: none).
    Rectangle {
        fill: Rgba,
        outline: Rgba,
        width: f64,
        /// Its corners rounded by this much, in millimetres (0: square corners).
        #[serde(default, skip_serializing_if = "is_zero")]
        radius: f64,
        /// Dashed: the pattern along the outline, in points, as a line layer's stroke takes it
        /// ([`Dash`]); `None` is solid. Left out when solid, so layouts saved before keep their bytes.
        #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::symbology::de_dash")]
        dash: Option<Dash>,
    },
    /// An ellipse filling the element's box: a circle in a square one.
    Ellipse {
        fill: Rgba,
        outline: Rgba,
        width: f64,
        /// Dashed: the pattern along the outline, in points, as a line layer's stroke takes it
        /// ([`Dash`]); `None` is solid. Left out when solid, so layouts saved before keep their bytes.
        #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::symbology::de_dash")]
        dash: Option<Dash>,
    },
    /// A line across the element's box, `width` points wide: straight, or a curve through `points`.
    Line {
        color: Rgba,
        width: f64,
        #[serde(default)]
        dir: LineDir,
        /// Arrowheads: none makes it a plain line.
        #[serde(default)]
        head: LineHead,
        /// Dashed: the pattern along the line, in points, as a line layer's stroke takes it
        /// ([`Dash`]); `None` is solid. Only the shaft is dashed: arrowheads stay solid. Left out
        /// when solid, so layouts saved before keep their bytes.
        #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::symbology::de_dash")]
        dash: Option<Dash>,
        /// The points a curve goes through from its start to its end (#5199), 0..1 across the
        /// element's box, so it moves and is resized with it ([`curve_drawn`]). Empty, and left out,
        /// for a straight line, which runs as `dir` says.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        points: Vec<(f64, f64)>,
    },
    /// A raster's profile along a section line of a map frame, beside the frame (#2863 part 2).
    Profile(Profile),
    /// The key of a layer drawn by two variables at once: a grid of its class colours (#5197).
    Bivariate(BivariateKey),
}

pub(super) fn rows() -> usize {
    12
}

fn is_true(v: &bool) -> bool {
    *v
}

/// The place in `ds` of the field a name typed for a table's column means: spelled exactly, else
/// ignoring case. A column's stored name is the field's own and is drawn only from that field.
pub fn table_field(ds: &rustgis_data::Dataset, name: &str) -> Option<usize> {
    ds.fields.iter().position(|f| f.name == name).or_else(|| ds.field_index(name))
}

/// Which of a layer's features a table lists, and in what order.
#[derive(Clone, Copy, Debug, Default)]
pub struct TableRows<'a> {
    /// The field they are ordered by, spelled as the layer stores it; none, the layer's order.
    pub sort: Option<&'a str>,
    /// The largest value of `sort` first.
    pub descending: bool,
    /// Only the layer's selected features.
    pub selected_only: bool,
    /// Only these rows, a flag per row: those the table's frame shows, its filters applied. None,
    /// every row the definition query keeps.
    pub shown: Option<&'a [bool]>,
}

/// Whether a definition query's answer `kept` ([`crate::Layer::query_rows_with`]) keeps `row`; none
/// keeps every row.
fn is_kept(kept: Option<&[bool]>, row: usize) -> bool {
    kept.is_none_or(|k| k.get(row) == Some(&true))
}

/// The features of a layer a table has to list from, whatever rows it asks for: those its
/// definition query keeps, or the selected ones among them, worked out once for the count and the
/// order.
pub struct TableListing<'a> {
    layer: &'a crate::Layer,
    look: TableRows<'a>,
    /// The definition query's answer, a byte a row; none when no query filters the rows.
    kept: Option<std::sync::Arc<[bool]>>,
    /// The selected rows it keeps, each once, in the layer's order; none when not only those are
    /// listed.
    selected: Option<Vec<usize>>,
}

/// What a table showing `look` lists from in `layer`, its definition query read in `env`, the
/// map frame's scale and the series page (#3478). Each call reads the query over every row of the
/// layer, in one step without a look at Cancel, as drawing the map frame reads a layer it draws:
/// every draw of the table and every count of its cut pays it, and nothing is kept between them. A
/// query that doesn't read keeps every row, as the map draws it; `layer.definitionQuery` refuses to
/// set one.
pub fn table_listing<'a>(layer: &'a crate::Layer, look: TableRows<'a>, env: &rustgis_data::query::Env) -> TableListing<'a> {
    // The frame's rows have passed the definition query already.
    let kept = look.shown.map(std::sync::Arc::from).or_else(|| layer.query_rows_with(&layer.dataset, env));
    let selected = look.selected_only.then(|| {
        let listed = |r: &usize| *r < layer.dataset.features.len() && is_kept(kept.as_deref(), *r);
        let mut rows: Vec<usize> = layer.selection.iter().copied().filter(listed).collect();
        rows.sort_unstable();
        rows.dedup();
        rows
    });
    TableListing { layer, look, kept, selected }
}

/// How many rows a table or a chart reads between looks at Cancel.
const LOOK_EVERY: usize = 4096;

/// Whether the run reading `read` rows was asked to stop, looked at every [`LOOK_EVERY`] rows.
fn stopped_at(read: usize) -> bool {
    read.is_multiple_of(LOOK_EVERY) && rustgis_data::progress::check().is_err()
}

/// A feature in a table's order: by its value, then by its place in the layer.
struct Sorted<'a> {
    value: rustgis_data::ValueRef<'a>,
    /// A text value in lowercase, once its row is kept: a kept row is compared many times, and
    /// lowering both texts each time took seconds over many rows (#3493). A row only weighed
    /// against the last kept one holds none, and is lowered no further than their first
    /// difference.
    lowered: Option<String>,
    row: usize,
    descending: bool,
}

/// `text` in lowercase, character by character ([`fold_case`](rustgis_data::value::fold_case)), as
/// [`cmp_values`](rustgis_data::value::cmp_values) reads it.
fn lowered(text: &str) -> impl Iterator<Item = char> + '_ {
    text.chars().flat_map(rustgis_data::value::fold_case)
}

impl Sorted<'_> {
    /// The same, ready to be compared many times.
    fn with_lowered(mut self) -> Self {
        if let rustgis_data::ValueRef::Text(text) = self.value {
            self.lowered = Some(lowered(text).collect());
        }
        self
    }
}

impl Ord for Sorted<'_> {
    /// The kind of value first (empty, yes or no, number, date, text), then
    /// [`cmp_values`](rustgis_data::value::cmp_values) within a kind: a total order, so a heap
    /// keeps the same rows however the layer holds them, which [`Value`]'s own order isn't (kinds
    /// compare as text, and so does an infinity). A float that is no number is an empty value.
    ///
    /// [`Value`]: rustgis_data::Value
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use rustgis_data::ValueRef;
        let kind = |v: ValueRef<'_>| match v {
            ValueRef::Null => 0,
            ValueRef::Float(f) if f.is_nan() => 0,
            ValueRef::Bool(_) => 1,
            ValueRef::Int(_) | ValueRef::Float(_) => 2,
            ValueRef::Date(_) | ValueRef::DateTime(_) => 3,
            ValueRef::Text(_) => 4,
        };
        let by_value = kind(self.value).cmp(&kind(other.value)).then_with(|| match kind(self.value) {
            // Two empty values, a NaN among them, are equal.
            0 => std::cmp::Ordering::Equal,
            _ => match (self.value, other.value) {
                // As `cmp_values` orders text, from the lowercase already held.
                (ValueRef::Text(a), ValueRef::Text(b)) => match (&self.lowered, &other.lowered) {
                    (Some(x), Some(y)) => x.cmp(y),
                    (None, Some(y)) => lowered(a).cmp(y.chars()),
                    (Some(x), None) => x.chars().cmp(lowered(b)),
                    (None, None) => lowered(a).cmp(lowered(b)),
                }
                .then_with(|| a.cmp(b)),
                _ => rustgis_data::value::cmp_values(self.value, other.value),
            },
        });
        let by_value = if self.descending { by_value.reverse() } else { by_value };
        by_value.then(self.row.cmp(&other.row))
    }
}

impl PartialOrd for Sorted<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Sorted<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for Sorted<'_> {}

impl TableListing<'_> {
    /// How many features there are to list.
    pub fn count(&self) -> usize {
        match (&self.selected, &self.kept) {
            (Some(rows), _) => rows.len(),
            (None, Some(kept)) => kept.iter().filter(|k| **k).count(),
            (None, None) => self.layer.dataset.features.len(),
        }
    }

    /// The first `limit` rows the table lists: kind by kind, numbers by value, dates by instant, text
    /// ignoring case and then by case, equal values in the layer's order. One pass over every row it
    /// lists from per call. Sorted, only the `limit` best rows seen so far are held (a heap), not the
    /// whole layer's order: a table shows a few hundred rows of what may be millions. A sorted pass
    /// looks at Cancel every few thousand rows it lists from and stops there, with the rows kept so
    /// far: the export drawing them refuses its page as cancelled.
    pub fn first(self, limit: usize) -> Vec<usize> {
        let ds = &self.layer.dataset;
        let descending = self.look.descending;
        // Spelled as stored, as a column's field is.
        let field = self.look.sort.and_then(|name| ds.fields.iter().position(|f| f.name == name));
        let kept = self.kept.as_deref();
        let unselected = (0..ds.features.len()).filter(|row| is_kept(kept, *row));
        let Some(field) = field else {
            return match self.selected {
                Some(rows) => rows.into_iter().take(limit).collect(),
                None => unselected.take(limit).collect(),
            };
        };
        use std::ops::ControlFlow;
        let mut best = std::collections::BinaryHeap::new();
        let mut offer = |(read, row): (usize, usize)| {
            if stopped_at(read) {
                return ControlFlow::Break(());
            }
            let next = Sorted { value: ds.value(row, field), lowered: None, row, descending };
            if best.len() < limit {
                best.push(next.with_lowered());
            } else if let Some(mut last) = best.peek_mut()
                && next < *last
            {
                *last = next.with_lowered();
            }
            ControlFlow::Continue(())
        };
        // Cancelled or walked to the end, what is kept by then is returned.
        let _ = match self.selected {
            Some(rows) => rows.into_iter().enumerate().try_for_each(&mut offer),
            None => unselected.enumerate().try_for_each(&mut offer),
        };
        best.into_sorted_vec().into_iter().map(|s| s.row).collect()
    }
}

impl ElementKind {
    /// A text element in the plain style: upright, left-aligned, normally spaced.
    pub fn text(text: impl Into<String>, size: f64, color: Rgba, bold: bool) -> ElementKind {
        ElementKind::Text {
            text: text.into(),
            size,
            color,
            bold,
            italic: false,
            align: TextAlign::Left,
            justify: false,
            letter_spacing: 0.0,
            font: FontFamily::Sans,
            font_name: None,
            rotation: 0.0,
            wrap: false,
            valign: TextVAlign::Top,
            line_spacing: LINE_SPACING,
            case: TextCase::None,
            halo: TextHalo::default(),
            outline: None,
            fill: TextFill::Solid,
            markup: false,
            literal: false,
            flow_polygon: None,
        }
    }

    /// A north arrow for `frame`, in the default style.
    pub fn north_arrow(frame: u32) -> ElementKind {
        ElementKind::NorthArrow {
            frame,
            style: ArrowStyle::default(),
            fill: ink(),
            outline: ink(),
            font: FontFamily::Sans,
            font_name: None,
            halo: TextHalo::default(),
            svg: None,
        }
    }

    /// A scale bar for `frame`, in the default style.
    pub fn scale_bar(frame: u32) -> ElementKind {
        ElementKind::ScaleBar {
            frame,
            units: ScaleUnits::default(),
            divisions: divisions(),
            style: ScaleBarStyle::default(),
            color: ink(),
            fill: white(),
            text_size: SCALE_BAR_TEXT_PT,
            subdivisions: 0,
            divisions_before_zero: 0,
            label_position: ScaleLabelPosition::default(),
            unit_label: None,
            unit_label_position: UnitLabelPosition::default(),
            decimals: None,
            fit: ScaleBarFit::default(),
            division_value: None,
            font: FontFamily::Sans,
            font_name: None,
            halo: TextHalo::default(),
        }
    }

    /// Whether this is a text whose block alignment, line spacing or case is not the default, once
    /// brought into range as [`Layout::clamp`] does: what a layout file needs a newer reader for.
    pub fn text_uses_block(&self) -> bool {
        let ElementKind::Text { valign, line_spacing, case, .. } = self else {
            return false;
        };
        valign.kept() != TextVAlign::Top || case.kept() != TextCase::None || line_spacing_in_range(*line_spacing) != LINE_SPACING
    }

    /// Whether this is a justified text (#5198): what a layout file needs a newer reader for.
    pub fn text_justifies(&self) -> bool {
        matches!(self, ElementKind::Text { justify: true, .. })
    }

    /// Whether this is a line or an arrow curved through points (#5199): what a layout file needs a
    /// newer reader for.
    pub fn line_curves(&self) -> bool {
        matches!(self, ElementKind::Line { points, .. } if !points.is_empty())
    }

    /// Whether this is a text whose inline marks are read (#5198): what a layout file needs a
    /// newer reader for.
    pub fn text_reads_markup(&self) -> bool {
        matches!(self, ElementKind::Text { markup: true, .. })
    }

    /// Whether this is a text whose marks are read and that has a size one (#5198), which a reader
    /// of its other marks draws as typed: what a layout file needs a newer reader for.
    pub fn text_sizes_parts(&self) -> bool {
        matches!(self, ElementKind::Text { markup: true, text, .. } if marks_size(text))
    }

    /// Whether this is a text whose dynamic text is drawn as typed (#5303): what a layout file
    /// needs a newer reader for.
    pub fn text_is_literal(&self) -> bool {
        matches!(self, ElementKind::Text { literal: true, .. })
    }

    /// The text whose dynamic text is filled in when it is drawn: none for a literal one (#5303),
    /// which reads nothing of the map or the page.
    pub fn dynamic_text(&self) -> Option<&str> {
        match self {
            ElementKind::Text { text, literal: false, .. } => Some(text),
            _ => None,
        }
    }

    /// Whether this is a legend whose fit is not manual, whose layer names are left off, or whose
    /// columns are more than [`LEGEND_COLUMNS_BEFORE_FIT`], once brought into range as
    /// [`Layout::clamp`] does: what a layout file needs a newer reader for.
    pub fn legend_uses_fit(&self) -> bool {
        let ElementKind::Legend { fit, show_layer_names, columns, .. } = self else {
            return false;
        };
        !fit.is_manual() || !show_layer_names.is_shown() || legend_columns_in_range(*columns) > LEGEND_COLUMNS_BEFORE_FIT
    }

    /// Whether this is a legend with a text of its own for a class: a blank one, which a load
    /// drops, isn't one.
    pub fn legend_labels_classes(&self) -> bool {
        let ElementKind::Legend { class_labels, .. } = self else { return false };
        class_labels.by_layer.values().flat_map(|classes| classes.values()).any(|text| !text.trim().is_empty())
    }

    /// Whether this is a legend that leaves out a class: a layer listed with none, which a load
    /// drops, isn't one.
    pub fn legend_hides_classes(&self) -> bool {
        let ElementKind::Legend { hidden_classes, .. } = self else { return false };
        hidden_classes.by_layer.values().any(|classes| !classes.is_empty())
    }

    /// Whether this is a legend with headings (#5196).
    pub fn legend_has_headings(&self) -> bool {
        matches!(self, ElementKind::Legend { headings, .. } if !headings.is_empty())
    }

    /// Whether this is a legend that gives a class a code, title or text (#5196).
    pub fn legend_details_classes(&self) -> bool {
        matches!(self, ElementKind::Legend { class_details, .. } if class_details.any(|d| !d.is_blank()))
    }

    /// Whether this is a legend that gives a layer or class a patch of its own (#3735).
    pub fn legend_has_patches(&self) -> bool {
        let ElementKind::Legend { patches, .. } = self else { return false };
        patches.changes_any()
    }

    /// Whether this is a legend that shows feature counts: what a layout file needs a newer reader
    /// for.
    pub fn legend_counts_features(&self) -> bool {
        matches!(self, ElementKind::Legend { show_counts, .. } if show_counts.shown())
    }

    /// Whether this is a legend whose patches aren't drawn at their default size: what a layout file
    /// needs a newer reader for (#3559).
    pub fn legend_patch_features(&self) -> bool {
        matches!(self, ElementKind::Legend { patch_width, patch_height, .. }
            if !is_legend_patch_width(patch_width) || !is_legend_patch_height(patch_height))
    }

    /// Whether this is a legend whose area patches aren't rectangles: what a layout file needs a
    /// newer reader for (#3835).
    pub fn legend_patch_shape_features(&self) -> bool {
        matches!(self, ElementKind::Legend { patch_shape, .. } if !patch_shape.is_rectangle())
    }

    /// Whether this is a legend whose line rows aren't zigzags: what a layout file needs a newer
    /// reader for (#3736).
    pub fn legend_line_patch_features(&self) -> bool {
        matches!(self, ElementKind::Legend { line_patch, .. } if !line_patch.is_zigzag())
    }

    /// Whether this is a legend whose point symbols or rows aren't sized and spaced as usual: what a
    /// layout file needs a newer reader for (#3736).
    pub fn legend_scaling_features(&self) -> bool {
        matches!(self, ElementKind::Legend { scaling, .. } if !scaling.is_usual())
    }

    /// Whether this is a legend whose names and labels are broken at a width: what a layout file
    /// needs a newer reader for (#3854).
    pub fn legend_wrap_features(&self) -> bool {
        matches!(self, ElementKind::Legend { wrap_width: Some(_), .. })
    }

    /// Whether this is a legend with a subtitle: what a layout file needs a newer reader for.
    pub fn legend_subtitle_features(&self) -> bool {
        matches!(self, ElementKind::Legend { subtitle, .. } if !subtitle.is_empty())
    }

    /// Whether this is a legend that draws sizes nested: what a layout file needs a newer reader
    /// for.
    pub fn legend_nested_sizes_features(&self) -> bool {
        matches!(self, ElementKind::Legend { sizes: LegendSizes::Nested, .. })
    }

    /// Whether this is a scale bar with any of the details set: subdivisions, divisions before
    /// zero, a label or unit label placement, a unit label, decimals or a fit. Its text size
    /// isn't one: [`ElementKind::has_custom_text_size`] tells that.
    pub fn scale_bar_uses_details(&self) -> bool {
        let ElementKind::ScaleBar {
            frame,
            subdivisions,
            divisions_before_zero,
            label_position,
            unit_label,
            unit_label_position,
            decimals,
            fit,
            ..
        } = self
        else {
            return false;
        };
        let ElementKind::ScaleBar {
            subdivisions: s0,
            divisions_before_zero: z0,
            label_position: lp0,
            unit_label: u0,
            unit_label_position: up0,
            decimals: d0,
            fit: f0,
            ..
        } = ElementKind::scale_bar(*frame)
        else {
            return false;
        };
        // One subdivision is none: it clamps to 0, and an imported text is checked before that.
        // Before clamp a file's invalid decimals read as 255 (a detail): over-requires for an invalid file only.
        let subdivisions = if *subdivisions == 1 { 0 } else { *subdivisions };
        (subdivisions, *divisions_before_zero, *label_position, unit_label, *unit_label_position, *decimals, *fit)
            != (s0, z0, lp0, &u0, up0, d0, f0)
    }

    pub fn code(&self) -> &'static str {
        match self {
            ElementKind::MapFrame { .. } => "mapFrame",
            ElementKind::NorthArrow { .. } => "northArrow",
            ElementKind::ScaleBar { .. } => "scaleBar",
            ElementKind::Legend { .. } => "legend",
            ElementKind::Colorbar { .. } => "colorbar",
            ElementKind::Text { .. } => "text",
            ElementKind::Picture { .. } => "picture",
            ElementKind::Table { .. } => "table",
            ElementKind::Chart { .. } => "chart",
            ElementKind::Rectangle { .. } => "rectangle",
            ElementKind::Ellipse { .. } => "ellipse",
            ElementKind::Line { .. } => "line",
            ElementKind::Profile(_) => "profile",
            ElementKind::Bivariate(_) => "bivariate",
        }
    }
    pub fn label(&self) -> &'static str {
        match self {
            ElementKind::MapFrame { .. } => "Map Frame",
            ElementKind::NorthArrow { .. } => "North Arrow",
            ElementKind::ScaleBar { .. } => "Scale Bar",
            ElementKind::Legend { .. } => "Legend",
            ElementKind::Colorbar { .. } => "Colorbar",
            ElementKind::Text { .. } => "Text",
            ElementKind::Picture { .. } => "Picture",
            ElementKind::Table { .. } => "Table Frame",
            ElementKind::Chart { .. } => "Chart Frame",
            ElementKind::Rectangle { .. } => "Rectangle",
            ElementKind::Ellipse { .. } => "Ellipse",
            ElementKind::Line { .. } => "Line",
            ElementKind::Profile(_) => "Profile",
            ElementKind::Bivariate(_) => "Bivariate Key",
        }
    }
    /// Whether an element of this kind takes a background (#2257): all but a map frame, which
    /// draws its map and the paper behind it itself.
    pub fn takes_background(&self) -> bool {
        !matches!(self, ElementKind::MapFrame { .. })
    }

    /// Whether an element of this kind draws the soft shadow it is given of its own shape (#3458): a
    /// rectangle and an ellipse, of their fill and outline; a map frame, along its shape and
    /// border; a picture, along its opaque pixels. A text casts the shadow of its background
    /// instead, when it has one ([`Element::casts_shadow`](crate::layout::Element::casts_shadow)).
    pub fn casts_shadow(&self) -> bool {
        matches!(
            self,
            ElementKind::Rectangle { .. } | ElementKind::Ellipse { .. } | ElementKind::MapFrame { .. } | ElementKind::Picture { .. }
        )
    }

    /// Whether an element of this kind turns about its centre: all but a map frame, which has its
    /// map's bearing, and a line, which has its angle.
    pub fn takes_rotation(&self) -> bool {
        !matches!(self, ElementKind::MapFrame { .. } | ElementKind::Line { .. })
    }

    /// Whether an element of this kind can be anchored to a place on a map frame (#3925): not a
    /// map frame or a line, which are placed by their own box and points, nor a profile, which
    /// sits beside its frame.
    pub fn takes_anchor(&self) -> bool {
        !matches!(self, ElementKind::MapFrame { .. } | ElementKind::Line { .. } | ElementKind::Profile(_))
    }

    /// Whether an element of this kind takes an ink (#2257): a legend, colorbar, table, chart,
    /// profile or bivariate key, whose text and lines are otherwise dark grey. The other kinds'
    /// colours are their own options.
    pub fn takes_ink(&self) -> bool {
        matches!(
            self,
            ElementKind::Legend { .. }
                | ElementKind::Colorbar { .. }
                | ElementKind::Table { .. }
                | ElementKind::Chart { .. }
                | ElementKind::Profile(_)
                | ElementKind::Bivariate(_)
        )
    }

    /// Whether `key` given as null changes an element of this kind, giving it back its default:
    /// an ink's `color`, a chart's `title` (the title it is given), `barColor`, `endColors`, `endNames`, `min`, `max` (its bars'
    /// own scale) and `barOutline` (none), a legend's, scale bar's or table's `textSize` (#2581), a
    /// scale bar's `unitLabel` (its unit's abbreviation) and `divisionValue` (the fit, #3741), a
    /// text's, north arrow's, scale bar's or legend's `haloColor` (automatic) and `haloWidth`, a
    /// text's `outline` (none) and `fill` (solid, #3459), a table's `sort` (none), a north arrow's `svg` (its
    /// own drawing, the built-in arrow back), and a profile's
    /// `fill` (none), `min` and `max` (its samples' own) and `scale` (its box's own width, #5194), a bivariate key's `xClasses` and `yClasses`
    /// (the order its classes are found in, #5197), a curved line's `points` (straight, #5199),
    /// a legend's `linePatch` (a zigzag), `pointSymbols`, `pointScale` and `rowGap` (the map's size
    /// and the usual space, #3736) and the weight, colour and size of each of
    /// its levels (#3676).
    pub fn null_resets(&self, key: &str) -> bool {
        (self.takes_ink() && key == "color")
            || (matches!(self, ElementKind::Chart { .. })
                && matches!(key, "title" | "barColor" | "endColors" | "endNames" | "min" | "max" | "barOutline"))
            || (matches!(
                self,
                ElementKind::Legend { .. }
                    | ElementKind::ScaleBar { .. }
                    | ElementKind::Table { .. }
                    | ElementKind::Colorbar { .. }
                    | ElementKind::Bivariate(_)
            ) && key == "textSize")
            || (matches!(self, ElementKind::ScaleBar { .. }) && matches!(key, "unitLabel" | "divisionValue"))
            || (matches!(
                self,
                ElementKind::Text { .. } | ElementKind::NorthArrow { .. } | ElementKind::ScaleBar { .. } | ElementKind::Legend { .. }
            ) && matches!(key, "haloColor" | "haloWidth"))
            || (matches!(self, ElementKind::Text { .. }) && matches!(key, "outline" | "fill" | "flowPolygon"))
            || (matches!(self, ElementKind::Table { .. }) && key == "sort")
            || (matches!(self, ElementKind::Profile(_)) && matches!(key, "fills" | "highlight"))
            || (matches!(self, ElementKind::MapFrame { .. }) && key == "theme")
            || (self.line_curves() && key == "points")
            || (matches!(self, ElementKind::NorthArrow { .. }) && key == "svg")
            || (self.is_profile() && matches!(key, "fill" | "min" | "max" | "exaggeration" | "scale"))
            || (matches!(self, ElementKind::Bivariate(_)) && matches!(key, "xClasses" | "yClasses"))
            || (matches!(self, ElementKind::Legend { .. })
                && matches!(
                    key,
                    "linePatch"
                        | "pointSymbols"
                        | "pointScale"
                        | "rowGap"
                        | "titleBold"
                        | "titleColor"
                        | "titleSizeFactor"
                        | "layerNameBold"
                        | "layerNameColor"
                        | "layerNameSizeFactor"
                        | "labelBold"
                        | "labelColor"
                        | "labelSizeFactor"
                ))
    }

    /// Its ink, when it [takes one](ElementKind::takes_ink) and has one; `None` draws in [`INK`].
    pub fn ink(&self) -> Option<Rgba> {
        match self {
            ElementKind::Legend { color, .. }
            | ElementKind::Colorbar { color, .. }
            | ElementKind::Table { color, .. }
            | ElementKind::Chart { color, .. }
            | ElementKind::Profile(Profile { color, .. })
            | ElementKind::Bivariate(BivariateKey { color, .. }) => *color,
            _ => None,
        }
    }

    /// Its ink to change, when it [takes one](ElementKind::takes_ink).
    pub fn ink_mut(&mut self) -> Option<&mut Option<Rgba>> {
        match self {
            ElementKind::Legend { color, .. }
            | ElementKind::Colorbar { color, .. }
            | ElementKind::Table { color, .. }
            | ElementKind::Chart { color, .. }
            | ElementKind::Profile(Profile { color, .. })
            | ElementKind::Bivariate(BivariateKey { color, .. }) => Some(color),
            _ => None,
        }
    }

    /// Whether it is a legend whose text, a scale bar whose labels or a map frame whose grid's
    /// labels aren't their default size (#2581).
    pub fn has_custom_text_size(&self) -> bool {
        match self {
            ElementKind::Legend { text_size, .. } => !is_legend_text_pt(text_size),
            ElementKind::ScaleBar { text_size, .. } => !is_scale_bar_text_pt(text_size),
            ElementKind::MapFrame { .. } => self.grid_list().any(|g| !is_grid_label_pt(&g.label_size)),
            _ => false,
        }
    }

    /// Whether it is a map frame whose border isn't the default one (#2557).
    pub fn has_custom_border(&self) -> bool {
        matches!(self, ElementKind::MapFrame { border_color, border_width, .. }
            if !is_frame_border_color(border_color) || !is_frame_border_width(border_width))
    }

    /// The frames a map frame outlines, in order; none for another kind.
    pub fn extent_indicators(&self) -> Vec<ExtentIndicator> {
        let ElementKind::MapFrame { extent_of, extent_color, extent_width, extent_fill, more_extents, .. } = self else {
            return Vec::new();
        };
        let first = extent_of.map(|of| ExtentIndicator { of, color: *extent_color, width: *extent_width, fill: *extent_fill });
        first.into_iter().chain(more_extents.iter().copied()).collect()
    }

    /// Sets the frames a map frame outlines. Emptied, the first one's colour and width are kept
    /// for the next one added, and its fill is not: a file saves no fill the project doesn't
    /// require a reader to know (#4019).
    pub fn set_extent_indicators(&mut self, indicators: Vec<ExtentIndicator>) {
        let ElementKind::MapFrame { extent_of, extent_color, extent_width, extent_fill, more_extents, .. } = self else { return };
        let mut rest = indicators.into_iter();
        let first = rest.next();
        *extent_of = first.map(|i| i.of);
        *extent_fill = first.and_then(|i| i.fill);
        if let Some(i) = first {
            (*extent_color, *extent_width) = (i.color, i.width);
        }
        *more_extents = rest.collect();
    }

    /// Whether it is a map frame holding an extent indicator's fill (#4019), which an older
    /// reader would drop on saving. A file can hold the first one's with no frame outlined.
    pub fn has_extent_fill(&self) -> bool {
        matches!(self, ElementKind::MapFrame { extent_fill: Some(_), .. }) || self.extent_indicators().iter().any(|i| i.fill.is_some())
    }

    /// Whether it is a map frame that outlines more than one other frame (#3394).
    pub fn has_more_extents(&self) -> bool {
        matches!(self, ElementKind::MapFrame { more_extents, .. } if !more_extents.is_empty())
    }

    /// Whether a map frame leaves out its map's own graticule (#3261).
    pub fn hides_graticule(&self) -> bool {
        matches!(self, ElementKind::MapFrame { hide_graticule: true, .. })
    }

    /// The map theme a map frame follows (#4887).
    pub fn theme(&self) -> Option<&str> {
        match self {
            ElementKind::MapFrame { theme, .. } => theme.as_deref(),
            _ => None,
        }
    }

    /// Whether it is a map frame that numbers its extent indicators (#3394).
    pub fn numbers_extents(&self) -> bool {
        matches!(self, ElementKind::MapFrame { extent_numbers: true, .. })
    }

    /// Whether it is a map frame with section lines (#2863).
    pub fn has_sections(&self) -> bool {
        matches!(self, ElementKind::MapFrame { sections, .. } if !sections.is_empty())
    }

    /// Whether it is a profile (#2863 part 2).
    pub fn is_profile(&self) -> bool {
        matches!(self, ElementKind::Profile(_))
    }

    /// The map frame this element belongs to.
    pub fn frame(&self) -> Option<u32> {
        match self {
            ElementKind::NorthArrow { frame, .. }
            | ElementKind::ScaleBar { frame, .. }
            | ElementKind::Legend { frame, .. }
            | ElementKind::Colorbar { frame, .. }
            | ElementKind::Table { frame, .. }
            | ElementKind::Chart { frame, .. }
            | ElementKind::Profile(Profile { frame, .. })
            | ElementKind::Bivariate(BivariateKey { frame, .. }) => Some(*frame),
            _ => None,
        }
    }

    /// Whether this is a text with its halo on (#3690): an older reader would draw it without
    /// and save it again without.
    pub fn text_uses_halo(&self) -> bool {
        matches!(self, ElementKind::Text { halo, .. } if halo.on)
    }

    /// Whether this is a text with an outline or without a fill (#3459): an older reader would
    /// draw it solid and save it again so.
    pub fn text_uses_outline(&self) -> bool {
        matches!(self, ElementKind::Text { outline, fill, .. } if outline.is_some() || *fill == TextFill::None)
    }

    /// Whether this is a text whose letters are hatched (#3459): an older reader would draw them
    /// solid and save them again so.
    pub fn text_uses_hatch(&self) -> bool {
        matches!(self, ElementKind::Text { fill: TextFill::Hatch(_), .. })
    }

    /// Its halo to change, when it is of a kind that takes one.
    pub(super) fn halo_mut(&mut self) -> Option<&mut TextHalo> {
        match self {
            ElementKind::Text { halo, .. }
            | ElementKind::ScaleBar { halo, .. }
            | ElementKind::NorthArrow { halo, .. }
            | ElementKind::Legend { halo, .. } => Some(halo),
            _ => None,
        }
    }

    /// A map frame's grids, in drawing order; none for another kind.
    pub fn grid_list(&self) -> impl Iterator<Item = &Grid> {
        let (grid, rest) = match self {
            ElementKind::MapFrame { grid, grids, .. } => (grid.as_ref(), grids.as_slice()),
            _ => (None, &[][..]),
        };
        grid.into_iter().chain(rest)
    }

    /// Sets a map frame's grids: the first in `grid`, the others in `grids`.
    pub fn set_grid_list(&mut self, list: Vec<Grid>) {
        if let ElementKind::MapFrame { grid, grids, .. } = self {
            let mut list = list.into_iter();
            *grid = list.next();
            *grids = list.collect();
        }
    }

    /// Whether this is a frame whose grid's halo isn't [`GRID_HALO`]: an older reader would
    /// draw its usual white border and save it again without.
    pub fn grid_uses_halo(&self) -> bool {
        self.grid_list().any(Grid::has_own_halo)
    }

    /// Whether this is a frame whose grid has a step across of its own (#4019): an older reader
    /// would draw one step both ways and save the grid again without it.
    pub fn grid_has_step_y(&self) -> bool {
        self.grid_list().any(|g| g.step_y.is_some())
    }

    /// Whether this is a frame whose grid's labels are set outside it, drawn or off (#3847): an
    /// older reader would draw them inside and save it again without.
    pub fn grid_has_outside_position(&self) -> bool {
        self.grid_list().any(|g| g.label_position == LabelPosition::Outside)
    }

    /// Whether this is a legend with its halo on (#3722): an older reader would draw it
    /// without and save it again without.
    pub fn legend_uses_halo(&self) -> bool {
        matches!(self, ElementKind::Legend { halo, .. } if halo.on)
    }

    /// Whether this is a north arrow with its halo on (#3645): an older reader would draw it
    /// without and save it again without.
    pub fn north_arrow_uses_halo(&self) -> bool {
        matches!(self, ElementKind::NorthArrow { halo, .. } if halo.on)
    }

    /// Whether this is a north arrow drawn from an SVG (#4308): an older reader would draw the
    /// arrow and save it again without the SVG.
    pub fn north_arrow_uses_svg(&self) -> bool {
        matches!(self, ElementKind::NorthArrow { svg: Some(_), .. })
    }

    /// Whether this is a scale bar with its halo on (#3633): an older reader would draw it
    /// without and save it again without.
    pub fn scale_bar_uses_halo(&self) -> bool {
        matches!(self, ElementKind::ScaleBar { halo, .. } if halo.on)
    }

    /// Whether this is a scale bar with a division's length asked for (#3741): an older reader
    /// would fit another bar to its box and save it again without the length.
    pub fn scale_bar_uses_division_value(&self) -> bool {
        matches!(self, ElementKind::ScaleBar { division_value: Some(_), .. })
    }

    /// Whether this is a table with its fields chosen, its text sized or its header left off
    /// (#3409): an older reader would draw it without and save it again without.
    pub fn table_uses_look(&self) -> bool {
        matches!(self, ElementKind::Table { fields, text_size, header, .. }
            if !fields.is_empty() || !is_table_text_pt(text_size) || !header)
    }

    /// Whether this is a table with its rows sorted or only the selected ones listed (#3409): an
    /// older reader would draw the layer's first rows and save it again without.
    pub fn table_uses_rows(&self) -> bool {
        matches!(self, ElementKind::Table { sort, descending, selected_only, .. }
            if sort.is_some() || *descending || *selected_only)
    }

    /// Whether this is a table listing only what its frame shows (#3409): an older reader would
    /// list every row and save it again without.
    pub fn table_uses_in_frame(&self) -> bool {
        matches!(self, ElementKind::Table { in_frame_only: true, .. })
    }

    /// Whether this is a colorbar with its labels sized or their decimals chosen (#3437): an
    /// older reader would draw it without and save it again without.
    pub fn colorbar_uses_labels(&self) -> bool {
        matches!(self, ElementKind::Colorbar { text_size, decimals, .. } if !is_colorbar_text_pt(text_size) || decimals.is_some())
    }

    /// The installed family a text, a north arrow's `N`, a scale bar's labels or a legend's texts
    /// are set in by name.
    pub fn named_font(&self) -> Option<&str> {
        match self {
            ElementKind::Text { font_name, .. }
            | ElementKind::NorthArrow { font_name, .. }
            | ElementKind::ScaleBar { font_name, .. }
            | ElementKind::Legend { font_name, .. } => font_name.as_deref(),
            _ => None,
        }
    }

    /// Whether this is a north arrow with a font of its own (#3467): an older reader would draw
    /// its `N` in the sans and save it again without.
    pub fn north_arrow_uses_font(&self) -> bool {
        matches!(self, ElementKind::NorthArrow { font, font_name, .. } if !is_sans(font) || font_name.is_some())
    }

    /// Whether this is a scale bar with a font of its own (#3468): an older reader would draw its
    /// labels in the sans and save it again without.
    pub fn scale_bar_uses_font(&self) -> bool {
        matches!(self, ElementKind::ScaleBar { font, font_name, .. } if !is_sans(font) || font_name.is_some())
    }

    /// Whether this is a legend with a font of its own (#3639): an older reader would draw its
    /// texts in the sans and save it again without.
    pub fn legend_uses_font(&self) -> bool {
        matches!(self, ElementKind::Legend { font, font_name, .. } if !is_sans(font) || font_name.is_some())
    }

    /// Whether this is a legend with a level of its texts styled (#3676): an older reader would draw
    /// it as any other and save it again without.
    pub fn legend_uses_styles(&self) -> bool {
        // Not its damaged mark, which styles nothing: a saved import is read without [`Layout::clamp`].
        matches!(self, ElementKind::Legend { styles, .. } if LegendStyles { damaged: false, ..*styles } != LegendStyles::default())
    }

    /// Whether this is a legend with a level of its texts sized (#3676): a reader that knows only
    /// their weight and colour would leave the size out and save it again without.
    pub fn legend_uses_level_size(&self) -> bool {
        matches!(self, ElementKind::Legend { styles, .. } if [styles.title, styles.layer, styles.label].iter().any(|l| l.size.is_some()))
    }

    /// Whether a chart uses what a chart had none of before (grouping, its statistic, its order,
    /// its limit, an "Other" bar): an older reader would draw it as one bar per feature, the 20
    /// largest, and save it again without them; a statistic kept while ungrouped is lost so too.
    pub fn chart_uses_data_options(&self) -> bool {
        matches!(self, ElementKind::Chart { group, statistic, order, bars, other, .. }
            if group.is_some() || *statistic != StatKind::default() || *order != ChartOrder::default() || *bars != CHART_BARS || *other)
    }

    /// [`ElementKind::chart_data_of`]'s bars of every row of `ds`, without colours, for tests.
    #[cfg(test)]
    pub(super) fn chart_data(&self, ds: &rustgis_data::Dataset) -> Option<ChartData> {
        self.chart_data_with(ds, None, None)
    }

    /// The bars a chart draws of `layer`'s features (#2487); `None` for another kind, or when its field
    /// or group field isn't in `layer`. Ungrouped, a bar per feature with a number in its field;
    /// grouped, a bar per value of the group field ([`CHART_BLANK`] for none), its statistic of the
    /// field over that value's features. Ordered, then cut to its limit, the bars past it left out or
    /// gathered in a last [`CHART_OTHER`] bar, the statistic over their features (their sum,
    /// ungrouped), whatever the order.
    ///
    /// Drawn as a range (#5314), a bar is a row with two values, its field's and its `field2`'s
    /// ([`ChartData::ends`]), and a row with only one of them is left out and counted; grouped with
    /// no second field, its group's least and greatest value ([`chart_spans_groups`]).
    ///
    /// It holds a value and an index per feature with a number (16 bytes) ungrouped. Grouped, it
    /// holds a 48-byte tally (two as a range) and an index per value, with the value's name once: at most the
    /// group field's own text again when every feature has a value of its own; a number or a
    /// yes/no value also has its key and index. That is bounded (#4191): past [`tally_limit`] bytes
    /// for its values, their names, its stack's values and their pairs it reads no bars and says
    /// [`ChartData::too_many_values`]. Labels are read only for the bars drawn, except
    /// sorted by label: then, while it sorts, a label and its lowercase copy are held for every
    /// bar not yet cut to its limit (every feature with a number, ungrouped), about the label
    /// field's own text twice over.
    ///
    /// It looks at Cancel every few thousand features, and a cancelled read is no data. Ordering
    /// the bars once they are read is one step, without a look.
    ///
    /// The features are those its definition query keeps in `env` (#3478), the frame's scale and the
    /// series page, as the map frame draws them (all of them under a query that doesn't read, which
    /// `layer.definitionQuery` refuses to set); the query's answer is held while they are read, a byte
    /// a feature, and reading it is one step, without a look at Cancel. A chart coloured by classes
    /// reads each feature's colour as the frame draws it ([`crate::Layer::styler_with`]), by the
    /// feature's own geometry, the layer's where it has none
    /// ([`crate::symbology::Symbol::shown_colour`]). A feature its symbol draws nothing of, in a hidden
    /// class, has none. The layer's transparency isn't read: a bar is drawn whole.
    pub fn chart_data_of(&self, layer: &crate::Layer, env: &rustgis_data::query::Env) -> Option<ChartData> {
        let ds = &layer.dataset;
        let kept = layer.query_rows_with(ds, env);
        let kept = kept.as_deref();
        if !self.chart_uses_classes() {
            return self.chart_data_with(ds, kept, None);
        }
        let styler = layer.styler_with(env.clone());
        let colour = |row: usize| {
            let g = ds.features.row(row).and_then(rustgis_data::RowRef::kind).unwrap_or(ds.geometry_type);
            styler.symbol(row).shown_colour(g)
        };
        self.chart_data_with(ds, kept, Some(&colour))
    }

    /// [`ElementKind::chart_data_of`] of the rows `kept` marks of `ds` (all of them without it), each
    /// bar coloured by `colour` (a feature row's colour, none for a feature drawn with nothing) when
    /// given: a bar per feature its row's, a grouped bar the colour all the features its statistic
    /// reads share (a count's every feature, another's those with a number), those drawn with nothing
    /// aside. A bar without one keeps the chart's. Grouped, it holds a colour (5 bytes) per value
    /// besides, and reads no more colours of a value once its features have two; each colour read is
    /// the feature's symbol, as drawing the map reads it.
    ///
    /// Stacked ([`ElementKind::chart_stack`]), the colours go to the values of the stack field
    /// instead: each one takes the colour all its features on the bars shown share, else its
    /// palette colour, so the key holds one colour per value. Stacked, it also holds a sum, a
    /// colour and two indexes (32 bytes, and the B-tree's own room) for each pair of a group value
    /// and a stack value that some feature has, at most one per feature, and the stack field's
    /// names once, as the group field's.
    pub(super) fn chart_data_with(
        &self,
        ds: &rustgis_data::Dataset,
        kept: Option<&[bool]>,
        colour: Option<&dyn Fn(usize) -> Option<Rgba>>,
    ) -> Option<ChartData> {
        self.chart_data_within(ds, kept, colour, None)
    }

    /// [`ElementKind::chart_data_with`] with the tally held to `tally_cap` bytes (#4191); `None` holds it
    /// to [`tally_limit`], asked only once the tally passes [`TALLY_FLOOR`], so an ordinary chart,
    /// drawn on every frame, never asks the system for its free memory. Grouped, past the cap the
    /// read stops with no bars and [`ChartData::too_many_values`], rather than hold a tally in step
    /// with the rows: the group values, the stack values and their pairs are measured as each row is
    /// read, so it holds at most one row's more than the cap.
    pub(super) fn chart_data_within(
        &self,
        ds: &rustgis_data::Dataset,
        kept: Option<&[bool]>,
        colour: Option<&dyn Fn(usize) -> Option<Rgba>>,
        tally_cap: Option<usize>,
    ) -> Option<ChartData> {
        let planned = std::cell::OnceCell::new();
        let too_big = |bytes: usize| match tally_cap {
            Some(cap) => bytes > cap,
            None => bytes > TALLY_FLOOR && bytes > *planned.get_or_init(tally_limit),
        };
        let ElementKind::Chart { field, field2, label, group, statistic, order, bars, other, .. } = self else { return None };
        let fi = ds.field_index(field)?;
        let gi = match group {
            Some(g) => Some(ds.field_index(g)?),
            None => None,
        };
        // Drawn as a range (#5314), each row's second value is its `field2`'s; a range has no Other
        // row and no colours by classes, which its look doesn't draw.
        // A second field the layer hasn't (deleted since, say) draws it as bars, which
        // `field2_gone` says: its stack, title and look are then a bar chart's.
        let form = self.chart_form_over(ds)?;
        let field2_gone = self.chart_form() == Some(ChartForm::Range) && form == ChartForm::Bars;
        let range = form == ChartForm::Range;
        let f2 = field2.as_deref().filter(|_| range).and_then(|f| ds.field_index(f));
        // Each group's least value, its greatest at the row's second end, whatever the statistic.
        let spans = chart_spans_groups(form, group.as_deref(), field2.as_deref());
        let statistic = if spans { &StatKind::Min } else { statistic };
        let other = &(*other && !range);
        let colour = colour.filter(|_| !range);
        let second = |row: usize| f2.and_then(|f| ds.value(row, f).as_f64().filter(|v| v.is_finite()));
        let (mut no_number2, mut one_end) = (0, 0);
        // Grouped as a range, the tally of each group value's second field, in step with `groups`.
        let mut seconds: Vec<Tally> = Vec::new();
        // Stacked only grouped by another field, summing or counting; a stack field the layer
        // hasn't (deleted since, say) leaves the bars whole, which `stack_gone` says.
        let si = self.chart_stack_in(form).and_then(|st| ds.field_index(st));
        let stack_gone = self.chart_stack_in(form).is_some() && si.is_none();
        let number = |row: usize| ds.value(row, fi).as_f64().filter(|v| v.is_finite());
        let (mut no_number, mut out_of_range) = (0, 0);
        // Grouped, a tally per value of the group field, in the order the values first come, and
        // each one's name (none: blank, apart from a value that reads "(blank)").
        let mut groups: Vec<Tally> = Vec::new();
        let mut names: Vec<Option<String>> = Vec::new();
        // Each bar's value and its group, or ungrouped its feature's row.
        let mut drawn: Vec<(f64, usize)> = Vec::new();
        // Coloured, grouped: the colour each value's features share, by the tallies' order.
        let mut shades: Vec<Shade> = Vec::new();
        // Stacked: the total of each pair of a group value and a stack value, and coloured the
        // colour the pair's features share, so a value's colour is read only over the bars shown.
        // Only a sum or a count stacks, so a total is all a stretch needs.
        let mut stacks = ValueIndex::default();
        let mut cells = std::collections::BTreeMap::<(usize, usize), (f64, Shade)>::new();
        // The pair the last features were in, their total and colour: features in a row of the
        // same pair (as sorted or nearby rows often are) are added up before the map is looked up.
        let mut run: Option<((usize, usize), (f64, Shade))> = None;
        let stat = match gi {
            Some(gi) => {
                let mut index = ValueIndex::default();
                for row in 0..ds.features.len() {
                    if stopped_at(row) {
                        return None;
                    }
                    if !is_kept(kept, row) {
                        continue;
                    }
                    let at = index.slot(ds.value(row, gi));
                    if at == groups.len() {
                        groups.push(Tally::default());
                    }
                    let Some(t) = groups.get_mut(at) else { continue };
                    t.records += 1;
                    // A count reads no number.
                    let n = if *statistic == StatKind::Count { None } else { number(row) };
                    let counted = *statistic == StatKind::Count
                        || match n {
                            Some(n) => {
                                t.add(n, *statistic == StatKind::Mean);
                                true
                            }
                            None => {
                                no_number += 1;
                                false
                            }
                        };
                    if f2.is_some() {
                        seconds.resize_with(groups.len(), Tally::default);
                        if let Some(t) = seconds.get_mut(at) {
                            t.records += 1;
                            match second(row) {
                                Some(n) => t.add(n, *statistic == StatKind::Mean),
                                None => no_number2 += 1,
                            }
                        }
                    }
                    if let Some(si) = si.filter(|_| counted) {
                        let pair = (at, stacks.slot(ds.value(row, si)));
                        // Another pair ends the run: its total and colour go to its pair's cell.
                        let same = run.as_ref().is_some_and(|(p, _)| *p == pair);
                        if !same && let Some((p, cell)) = run.replace((pair, (0.0, Shade::Unread))) {
                            add_cell(&mut cells, p, cell);
                        }
                        if let Some((_, (total, shade))) = &mut run {
                            // A sum adds the feature's number; a count, the feature.
                            *total += n.unwrap_or(1.0);
                            // Once mixed, a pair's colour is settled: no more symbols are read.
                            if let Some(colour) = colour.filter(|_| !matches!(shade, Shade::Mixed)) {
                                shade.add(colour(row));
                            }
                        }
                    } else if let Some(colour) = colour.filter(|_| counted) {
                        shades.resize(groups.len(), Shade::Unread);
                        if let Some(shade) = shades.get_mut(at).filter(|s| !matches!(s, Shade::Mixed)) {
                            shade.add(colour(row));
                        }
                    }
                    // Past what memory gives the tally, no bars: the chart says so, never a cut tally.
                    if too_big(tally_bytes(&index, &stacks, cells.len()).saturating_add(seconds.len().saturating_mul(PER_TALLY))) {
                        return Some(ChartData { too_many_values: true, ..ChartData::default() });
                    }
                }
                if let Some((pair, cell)) = run.take() {
                    add_cell(&mut cells, pair, cell);
                }
                // A value whose features have no number has no bar: they are counted in `no_number`;
                // one whose statistic is past a number's range, in `out_of_range`.
                names = index.names();
                // A range's row needs both values: one with only one is counted in `one_end`.
                let none = Tally::default();
                for (i, t) in groups.iter().enumerate() {
                    let t2 = seconds.get(i).unwrap_or(&none);
                    let past = |t: &Tally| t.numbers > 0 && t.value(*statistic).is_none();
                    match (t.value(*statistic), t2.value(*statistic)) {
                        _ if past(t) || f2.is_some() && past(t2) => out_of_range += 1,
                        (Some(v), _) if f2.is_none() => drawn.push((v, i)),
                        (Some(v), Some(_)) => drawn.push((v, i)),
                        (Some(_), None) | (None, Some(_)) if f2.is_some() => one_end += 1,
                        _ => {}
                    }
                }
                *statistic
            }
            None => {
                for row in 0..ds.features.len() {
                    if stopped_at(row) {
                        return None;
                    }
                    if !is_kept(kept, row) {
                        continue;
                    }
                    // A range's row needs both values: neither is no number, one alone `one_end`.
                    match (number(row), f2.map(|_| second(row))) {
                        (Some(n), None | Some(Some(_))) => drawn.push((n, row)),
                        (None, None | Some(None)) => no_number += 1,
                        _ => one_end += 1,
                    }
                }
                StatKind::Sum
            }
        };
        let li = label.as_deref().and_then(|l| ds.field_index(l));
        let name = |i: usize| match gi {
            Some(_) => names.get(i).and_then(|n| n.as_deref()).unwrap_or(CHART_BLANK).to_string(),
            None => li.map(|l| ds.value(i, l).to_string()).unwrap_or_default(),
        };
        // A range's second value of the row of the group, or ungrouped of the feature, `i`.
        let end = |i: usize| match gi {
            Some(_) if spans => groups.get(i).and_then(|t| t.value(StatKind::Max)),
            Some(_) => seconds.get(i).and_then(|t| t.value(stat)),
            None => second(i),
        };
        // Stable sorts: equal values keep the layer's order. A form drawing parts of a whole always
        // takes the largest first (#2860), so its limit keeps the largest.
        let largest_first = form.is_whole();
        match if largest_first { &ChartOrder::Descending } else { order } {
            // By halves, so a difference past a number's range is measured too; not below zero, it
            // orders as its bits do.
            ChartOrder::Difference if range => drawn.sort_by_cached_key(|(v, i)| {
                let half = end(*i).map_or(0.0, |e| (e / 2.0 - v / 2.0).abs());
                std::cmp::Reverse(half.to_bits())
            }),
            ChartOrder::Descending | ChartOrder::Difference => {
                drawn.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal))
            }
            ChartOrder::Ascending => drawn.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal)),
            ChartOrder::Category => drawn.sort_by_cached_key(|(_, i)| name(*i).to_lowercase()),
            ChartOrder::Layer => {}
        }
        let limit = (*bars).clamp(1, MAX_CHART_BARS);
        let mut left_out = 0;
        // The whole a share is of (#2860 part 2): every bar's own value above zero, before the limit
        // leaves bars out or gathers them, as parts of the largest.
        let own = || drawn.iter().map(|(v, _)| *v).filter(|v| v.is_finite() && *v > 0.0);
        let share_unit = own().fold(0.0, f64::max);
        let whole_parts = if share_unit > 0.0 { own().map(|v| v / share_unit).sum() } else { 0.0 };
        let mut gathered = None;
        // Drawn as parts of a whole, the bars an Other bar gathers with a value of zero or below.
        let mut gathered_without_area = 0;
        let mut gathered_below_zero = 0.0;
        let mut gathered_negative = 0;
        // Stacked, the groups an Other bar gathers, whose stretches it adds up.
        let mut rest_groups: Vec<usize> = Vec::new();
        if drawn.len() > limit {
            if *other {
                let rest = drawn.split_off(limit - 1);
                let mut t = Tally::default();
                for (v, i) in &rest {
                    match gi {
                        Some(_) => t.merge(groups.get(*i)),
                        None => {
                            t.records += 1;
                            t.add(*v, false);
                        }
                    }
                }
                gathered = t.value(stat);
                // Drawn as parts of a whole (#2860 part 2), an Other box is its bars' own values above
                // zero, as their own boxes would be: a value of zero or below has no area, and is said.
                let mut none_above_zero = false;
                if largest_first {
                    let area = |v: &f64| v.is_finite() && *v > 0.0;
                    gathered_without_area = rest.iter().filter(|(v, _)| !area(v)).count();
                    let sum: f64 = rest.iter().map(|(v, _)| *v).filter(area).sum();
                    none_above_zero = sum == 0.0;
                    gathered = Some(sum).filter(|s| s.is_finite() && *s > 0.0);
                    if gathered.is_some() {
                        let below = || rest.iter().map(|(v, _)| *v).filter(|v| v.is_finite() && *v < 0.0);
                        (gathered_below_zero, gathered_negative) = (below().sum(), below().count());
                    }
                }
                if none_above_zero {
                    // No Other box: every bar it would gather has no area, and is said so.
                    gathered_without_area = rest.len();
                } else if gathered.is_none() {
                    // A gathered statistic past a number's range has no bar: its bars are said.
                    gathered_without_area = 0;
                    out_of_range += rest.len();
                } else if si.is_some() {
                    rest_groups = rest.iter().map(|(_, i)| *i).collect();
                }
            } else {
                left_out = drawn.len() - limit;
                drawn.truncate(limit);
            }
        }
        // Stacked, the key and each bar's stretches, an Other bar's from the groups it gathers.
        let (key, stretches, key_kept, key_gathered, whole) = match si {
            None => (Vec::new(), Vec::new(), 0, 0, 0),
            Some(_) => {
                let mut bar_of = vec![None; groups.len()];
                for (bar, (_, g)) in drawn.iter().enumerate() {
                    if let Some(b) = bar_of.get_mut(*g) {
                        *b = Some(bar);
                    }
                }
                for g in &rest_groups {
                    if let Some(b) = bar_of.get_mut(*g) {
                        *b = Some(drawn.len());
                    }
                }
                let bars = drawn.len() + usize::from(gathered.is_some());
                stack_bars(&cells, &bar_of, bars, stacks.names(), colour.is_some(), *order == ChartOrder::Category)
            }
        };
        // Coloured, each bar's colour, those without one counted; an Other bar keeps the chart's.
        let (mut mixed, mut unshown) = (0, 0);
        let colors: Vec<Option<Rgba>> = match colour.filter(|_| si.is_none()) {
            None => Vec::new(),
            Some(colour) => drawn
                .iter()
                .map(|(_, i)| {
                    let shown = match gi {
                        None => colour(*i),
                        Some(_) => match shades.get(*i) {
                            Some(Shade::One(c)) => Some(*c),
                            Some(Shade::Mixed) => {
                                mixed += 1;
                                return None;
                            }
                            _ => None,
                        },
                    };
                    if shown.is_none() {
                        unshown += 1;
                    }
                    shown
                })
                .chain(gathered.map(|_| None))
                .collect(),
        };
        // A range's second values, read as its rows were kept: each one has both.
        let ends: Vec<f64> = if range { drawn.iter().map(|(_, i)| end(*i).unwrap_or(f64::NAN)).collect() } else { Vec::new() };
        let mut out: Vec<(f64, String)> = drawn.into_iter().map(|(v, i)| (v, name(i))).collect();
        out.extend(gathered.map(|v| (v, CHART_OTHER.to_string())));
        let title = match self {
            ElementKind::Chart { title: Some(t), .. } => t.clone(),
            _ => self.chart_given_title_in(form).unwrap_or_default(),
        };
        // An Other bar is named, so it isn't taken for one feature's.
        let labelled = gi.is_some() || li.is_some() || gathered.is_some();
        Some(ChartData {
            bars: out,
            labelled,
            left_out,
            out_of_range,
            no_number,
            too_many_values: false,
            title,
            colors,
            mixed,
            unshown,
            key,
            stretches,
            key_kept,
            key_gathered,
            whole,
            stack_gone,
            whole_parts,
            share_unit,
            gathered_without_area,
            gathered_below_zero,
            gathered_negative,
            ends,
            end_names: if range { self.chart_end_names().unwrap_or_default() } else { Default::default() },
            no_number2,
            one_end,
            field2_gone,
        })
    }

    /// A chart's title: its own, "" for none, or the title it is given: its field, or the
    /// statistic of its field by the group; `None` for another kind.
    pub fn chart_title(&self) -> Option<String> {
        match self {
            ElementKind::Chart { title: Some(t), .. } => Some(t.clone()),
            _ => self.chart_given_title(),
        }
    }

    /// The title a chart is given when it has none of its own: its field, or the statistic of
    /// its field by the group; `None` for another kind.
    pub fn chart_given_title(&self) -> Option<String> {
        self.chart_given_title_in(self.chart_form()?)
    }

    /// The title a chart drawn in `form` is given when it has none of its own: a range (#5314)
    /// names both its fields; drawn as bars, with its second field gone, only its first.
    pub fn chart_given_title_in(&self, form: ChartForm) -> Option<String> {
        let ElementKind::Chart { field, field2, group, statistic, .. } = self else { return None };
        if let Some(g) = group.as_deref().filter(|g| chart_spans_groups(form, Some(g), field2.as_deref())) {
            return Some(format!("Minimum and maximum of {field} by {g}"));
        }
        let both;
        let field = match field2.as_deref().filter(|_| form == ChartForm::Range) {
            Some(f2) => {
                both = format!("{field} and {f2}");
                &both
            }
            None => field,
        };
        Some(match (group, statistic) {
            (Some(g), StatKind::Count) => format!("Count by {g}"),
            (Some(g), s) => format!("{} of {field} by {g}", s.label()),
            (None, _) => field.to_string(),
        })
    }

    /// The names a range's key (#5314) gives its first and second ends: each one given, or its
    /// own ([`Self::chart_given_end_names`]) where it is blank or none is; `None` for a chart with
    /// none, or another kind.
    pub fn chart_end_names(&self) -> Option<[String; 2]> {
        let ElementKind::Chart { end_names, .. } = self else { return None };
        let own = self.chart_given_end_names()?;
        let Some([first, second]) = end_names else { return Some(own) };
        let [a, b] = own;
        let named = |given: &String, own: String| if given.trim().is_empty() { own } else { given.clone() };
        Some([named(first, a), named(second, b)])
    }

    /// The names a range's ends have when given none: its two fields, or grouped without a second one,
    /// [`CHART_SPAN_ENDS`]; `None` for a chart with neither, or another kind.
    pub fn chart_given_end_names(&self) -> Option<[String; 2]> {
        let ElementKind::Chart { field, field2, group, .. } = self else { return None };
        match field2.as_deref().filter(|f| !f.trim().is_empty()) {
            Some(f2) => Some([field.clone(), f2.to_string()]),
            None => group.as_ref().map(|_| CHART_SPAN_ENDS.map(String::from)),
        }
    }

    /// Whether a chart uses what a chart had none of before #2487's look options (columns,
    /// values, their decimals, its own title or none, a bar colour, labels against the bars): an
    /// older reader would draw it as bars running across in the default blue, with the title it
    /// is given, and save it again without them.
    pub fn chart_uses_look_options(&self) -> bool {
        // Only part 2's options: facing another chart is its own capability ([`Self::chart_uses_facing`]).
        // A range's own line colour and ends are its capability too (#5314): its bar colour is read
        // as stored.
        let stored = match self {
            ElementKind::Chart { bar_color, .. } => bar_color.unwrap_or(CHART_BAR),
            _ => CHART_BAR,
        };
        let part_two = |l: ChartLook| ChartLook {
            mirror: false,
            max: None,
            min: None,
            hide_labels: false,
            bar_outline: None,
            form: ChartForm::Bars,
            percent: false,
            bar_color: stored,
            end_colors: CHART_RANGE_ENDS,
            ..l
        };
        matches!(self, ElementKind::Chart { title: Some(_), .. }) || self.chart_look().is_some_and(|l| part_two(l) != ChartLook::default())
    }

    /// Whether a chart colours its bars by its layer's classes, which a chart had no way to before
    /// #2487 part 3: an older reader would draw them all in its bar colour, and save it again
    /// without.
    pub fn chart_uses_classes(&self) -> bool {
        matches!(self, ElementKind::Chart { classes: true, .. })
    }

    /// The field a chart stacks its bars by: only when it groups by another field and sums or
    /// counts, so that a bar's stretches add up to it. Stored otherwise, it is drawn unstacked
    /// (commands refuse it or let it go, saying so).
    /// A chart drawn in another form than bars stacks nothing: its form has no stretches.
    pub fn chart_stack(&self) -> Option<&str> {
        self.chart_stack_in(self.chart_form()?)
    }

    /// The field a chart drawn in `form` stacks its bars by ([`Self::chart_stack`]): a range whose
    /// second field is gone is drawn as bars, stacked (#5314).
    pub fn chart_stack_in(&self, form: ChartForm) -> Option<&str> {
        match self {
            ElementKind::Chart { stack: Some(st), group, statistic, .. }
                if chart_stack_refusal(group.as_deref(), *statistic, st).is_none() && form == ChartForm::Bars =>
            {
                Some(st)
            }
            _ => None,
        }
    }

    /// Whether a chart has a stack field (a blank one stacks nothing), which a chart had no way to
    /// before #2487 part 3b: an older reader would draw its bars whole, and save it again without.
    pub fn chart_uses_stack(&self) -> bool {
        matches!(self, ElementKind::Chart { stack: Some(s), .. } if !s.trim().is_empty())
    }

    /// The form a chart is drawn in over the features `ds` (#5314): [`Self::chart_form`], but bars
    /// for a range whose `field2` isn't one of `ds`'s fields, as it is drawn and said
    /// ([`ChartData::field2_gone`]); `None` for another kind.
    pub fn chart_form_over(&self, ds: &rustgis_data::Dataset) -> Option<ChartForm> {
        let form = self.chart_form()?;
        let gone = matches!(self, ElementKind::Chart { field2: Some(f), .. }
            if form == ChartForm::Range && !f.trim().is_empty() && ds.field_index(f).is_none());
        Some(if gone { ChartForm::Bars } else { form })
    }

    /// The form a chart is drawn in with `data` read: bars when its second field is gone (#5314).
    pub fn chart_drawn_form(&self, data: &ChartData) -> Option<ChartForm> {
        if data.field2_gone && self.chart_form().is_some() { Some(ChartForm::Bars) } else { self.chart_form() }
    }

    /// The look a chart is drawn in with `data` read: a bar chart's, its own colours or the bars'
    /// defaults, when its second field is gone (#5314).
    pub fn chart_drawn_look(&self, data: &ChartData) -> Option<ChartLook> {
        self.chart_look_in(self.chart_drawn_form(data)?)
    }

    /// The form a chart is drawn in (#2860): its own when it can take it
    /// ([`chart_form_refusal`]), else bars; `None` for another kind.
    pub fn chart_form(&self) -> Option<ChartForm> {
        let ElementKind::Chart { form, group, statistic, field2, .. } = self else { return None };
        Some(if chart_form_refusal(*form, group.as_deref(), *statistic, field2.as_deref()).is_none() { *form } else { ChartForm::Bars })
    }

    /// Whether a chart is stored as a range or with a range's second field, end colours or names,
    /// minimum or order by difference (#5314), which a chart had no way to before: an older reader
    /// would draw its bars, and save it again without them. Kept on a chart drawn in another form, so
    /// it still requires it.
    pub fn chart_uses_range(&self) -> bool {
        self.chart_uses_form(ChartForm::Range)
            || matches!(self, ElementKind::Chart { field2, end_colors, end_names, min, order, .. }
                if field2.is_some() || end_colors.is_some() || end_names.is_some() || min.is_some() || *order == ChartOrder::Difference)
    }

    /// Whether a chart is stored in `form`, which a chart had no way to be drawn in before #2860:
    /// an older reader would draw its bars, and save it again without. A form it can't take is
    /// drawn as bars, but kept, so it still requires its capability.
    pub fn chart_uses_form(&self, form: ChartForm) -> bool {
        matches!(self, ElementKind::Chart { form: f, .. } if *f == form && form != ChartForm::Bars)
    }

    /// How a chart draws its bars; `None` for another kind.
    pub fn chart_look(&self) -> Option<ChartLook> {
        self.chart_look_in(self.chart_form()?)
    }

    /// How a chart drawn in `form` draws its bars ([`Self::chart_look`]).
    pub fn chart_look_in(&self, form: ChartForm) -> Option<ChartLook> {
        let ElementKind::Chart {
            orientation,
            values,
            decimals,
            bar_color,
            label_align,
            mirror,
            max,
            hide_labels,
            bar_outline,
            percent,
            end_colors,
            min,
            ..
        } = self
        else {
            return None;
        };
        // A range's line is light grey unless given a colour (#5314), and its scale runs between any
        // two numbers, not from zero.
        let range = form == ChartForm::Range;
        let line = if range { CHART_RANGE_LINE } else { CHART_BAR };
        Some(ChartLook {
            orientation: *orientation,
            values: *values,
            decimals: *decimals,
            bar_color: bar_color.unwrap_or(line),
            label_align: *label_align,
            mirror: *mirror,
            max: if range { max.filter(|m| m.is_finite()) } else { chart_max(*max) },
            min: min.filter(|m| range && m.is_finite()),
            hide_labels: *hide_labels,
            bar_outline: chart_outline(*bar_outline),
            form,
            percent: *percent && form.is_whole(),
            end_colors: end_colors.unwrap_or(CHART_RANGE_ENDS),
            // The page that draws it says what is under it.
            paper: ChartLook::default().paper,
        })
    }

    /// Whether a chart faces another: mirrored, given a maximum or with its labels hidden, which a
    /// chart had no way to before #2487 part 4: an older reader would draw it the usual way round,
    /// on its bars' own scale, labelled, and save it again without. A maximum not above 0 is let go
    /// when the layout is read ([`Layout::clamp`]), so a stored one is always drawn to; but for one
    /// of a chart with a second field, which its range draws to (#5314).
    pub fn chart_uses_facing(&self) -> bool {
        matches!(self, ElementKind::Chart { mirror, max, hide_labels, .. } if *mirror || *hide_labels || max.is_some())
    }

    /// Whether a chart is stored writing its values as shares of the whole, which a chart had no
    /// way to before #2860 part 2: an older reader would write the values themselves, and save it
    /// again without. Kept on a chart that doesn't read it (bars), so it still requires it.
    pub fn chart_uses_percent(&self) -> bool {
        matches!(self, ElementKind::Chart { percent: true, .. })
    }

    /// Whether a chart draws a line round its bars, which a chart had no way to before #2487 part
    /// 4b: an older reader would draw them without, and save it again without.
    pub fn chart_uses_outline(&self) -> bool {
        matches!(self, ElementKind::Chart { bar_outline, .. } if chart_outline(*bar_outline).is_some())
    }
}
