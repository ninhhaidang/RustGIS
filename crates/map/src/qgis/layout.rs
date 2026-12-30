//! A QGIS project's print layouts as RustGIS layouts (piece 12a of #882): each page a layout,
//! its map items map frames (placed on the imported map by the engine, from the extent each shows),
//! its labels text, its pictures pictures (read by the engine, from the file each names), its
//! rectangles and ellipses those shapes, and its lines and polygons straight lines along their
//! edges. Items are drawn in QGIS's order (its `zValue`), placed where QGIS draws them on their
//! page in millimetres, each but a map frame and a line turned about its centre as QGIS turns it (a
//! line comes in between its turned ends). Its scale bars, north arrows, map overviews
//! ([`surround`]) and legends ([`legend`]) show their map's frame, and a map item's first grid
//! becomes its frame's ([`grid`]) (piece 12b). An attribute table's first frame becomes a table of
//! its layer ([`table`], piece 12c), and its atlas a map series of the first map following it on
//! each page ([`atlas`]).
//!
//! What a RustGIS layout has no place for is noted, counted over all the layouts: HTML and the
//! other item kinds, groups, blending, and settings set by expressions. A QGIS 2
//! composer isn't read.

use roxmltree::Node;

use super::{NoteKind, Report, annotation, child, color, labels, listed, symbol};
use crate::Rgba;
use crate::layout::{
    Background, ElementKind, FRAME_BORDER_COLOR, INDICATOR_COLOR, INDICATOR_WIDTH, Layout, LineDir, LineHead, TextAlign, TextVAlign,
};
use rustgis_data::loss::LossCode;

/// The most layouts an import reads; those past it are noted.
pub const MAX_LAYOUTS: usize = 200;
/// The most items of a page that become elements; a RustGIS layout keeps 500 ([`Layout::clamp`]).
pub const MAX_ELEMENTS: usize = 500;
/// The most pages of one layout read, each a layout of its own.
const MAX_PAGES: usize = 50;
/// The longest text kept of a label, in characters.
const MAX_TEXT: usize = crate::layout::MAX_TEXT_CHARS;
/// The longest layout name and element name kept, in characters.
const MAX_LAYOUT_NAME: usize = 200;
const MAX_ELEMENT_NAME: usize = 100;
/// The largest side an element has, in millimetres (`Layout::add` keeps it so).
const MAX_SIDE: f64 = 5000.0;
/// The most vertices of a line or polygon item read, each edge a line.
const MAX_NODES: usize = 200;
/// The most of the project's title and layouts' names written out into labels over an import, in
/// bytes: past it, a label is left without them, said.
const MAX_TITLE_TEXT: usize = 4 << 20;

/// A QGIS layout's page, as a RustGIS layout, with what the engine finishes: its map frames'
/// places and its pictures' images.
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectLayout {
    /// The layout: its map frames show no map yet (an empty `map`), centred on 0, 0 at 1:1.
    pub layout: Layout,
    pub frames: Vec<LayoutFrame>,
    pub pictures: Vec<LayoutPicture>,
    /// Its attribute tables and the layers they list.
    pub tables: Vec<LayoutTable>,
    /// Its map series, of the QGIS layout's atlas: the engine finds its layer and page names.
    pub series: Option<LayoutSeries>,
}

/// The map series a [`ProjectLayout`] has from its QGIS layout's atlas, before the engine finds
/// the layer it steps through as it came in, and the field naming its pages.
#[derive(Clone, Debug, PartialEq)]
pub struct LayoutSeries {
    /// The map frame it steps: the first map item following the atlas on its page.
    pub frame: u32,
    /// The coverage layer, by its index in [`super::Project::layers`].
    pub layer: usize,
    /// Its page name expression, as QGIS writes it: a field's name, raw or in double quotes,
    /// names its pages; empty, none (QGIS prints an empty name).
    pub name: String,
    /// The space around each page's feature, as a map series takes it (each side's share of the
    /// feature's extent).
    pub margin: f64,
    /// The first page of its atlas made a series: an atlas is counted in the notes there.
    pub first: bool,
}

/// An attribute table of a [`ProjectLayout`] and the project's layer it lists: the engine lists
/// that layer as it came in, and leaves the table out when it didn't.
#[derive(Clone, Debug, PartialEq)]
pub struct LayoutTable {
    /// The element: a table naming its layer as QGIS names it.
    pub element: u32,
    /// The layer, by its index in [`super::Project::layers`].
    pub layer: usize,
}

/// A map frame of a [`ProjectLayout`] and the extent its QGIS map item shows.
#[derive(Clone, Debug, PartialEq)]
pub struct LayoutFrame {
    /// The element.
    pub element: u32,
    /// [xmin, ymin, xmax, ymax], in `crs`: the rectangle the item shows, before its map's turn.
    pub extent: [f64; 4],
    /// The item's own coordinate system; `None`, the project's.
    pub crs: Option<String>,
}

/// A picture of a [`ProjectLayout`] and the image it shows.
#[derive(Clone, Debug, PartialEq)]
pub struct LayoutPicture {
    /// The element: a picture with no image yet.
    pub element: u32,
    /// The image: a file resolved from the project's folder, or `base64:…`.
    pub source: String,
    /// What it comes in as otherwise than QGIS draws it, as notes say it (`pictures whose
    /// image is turned inside their box, drawn upright`): said by the engine once the picture
    /// comes in, as one that doesn't read is left out.
    pub notes: Vec<&'static str>,
}

/// What the layouts held that their RustGIS layouts don't carry over, counted over them all.
#[derive(Default)]
pub(super) struct Tally {
    north_arrows: usize,
    html: usize,
    markers: usize,
    other: usize,
    other_kinds: Vec<String>,
    groups: usize,
    map_backgrounds: usize,
    grid: grid::Counts,
    /// The project's coordinate system, which a map item without one of its own shows.
    project_crs: Option<String>,
    /// The atlas of the QGIS layout being read, and what the layouts' atlases count.
    atlas_of: Option<atlas::Atlas>,
    atlas: atlas::Counts,
    /// Whether the label being read is on a page with a map following the atlas, and that atlas
    /// names its pages.
    atlas_here: Option<bool>,
    /// The QGIS layout being read has an atlas switched on that is left out: its labels print
    /// its page as written.
    atlas_left: bool,
    locked_layers: usize,
    turned_items: usize,
    blended: usize,
    translucent: usize,
    data_defined: usize,
    not_exported: usize,
    pub(super) expressions: usize,
    project_title: usize,
    html_labels: usize,
    justified: usize,
    svg: usize,
    no_picture: usize,
    bad_picture: Vec<String>,
    bad_pictures: usize,
    oversized: usize,
    polygon_fills: usize,
    joined_lines: usize,
    /// Lines with an arrow line, drawn as their symbol's top layer.
    arrow_lines: usize,
    /// Lines with an interpolated line, drawn as their symbol's top layer.
    faded_lines: usize,
    unplaced: usize,
    over: usize,
    pixels: usize,
    unread_text: Vec<&'static str>,
    unread_texts: usize,
    /// What reading their symbols and text sizes noted.
    notes: Report,
    cut_lines: usize,
    cut_texts: usize,
    /// Pages left out (past [`MAX_PAGES`], or whose size doesn't read), and the items on them.
    pages_left: usize,
    off_pages: usize,
    own_crs: usize,
    turned_backgrounds: usize,
    cut_names: usize,
    renamed: usize,
    date_formats: usize,
    /// Dates, times and map scales printed in RustGIS's format.
    formats: usize,
    /// Layouts with no page that reads, given an A4 one.
    no_pages: usize,
    /// Labels in QGIS 3's older style whose font size doesn't read.
    font_sizes: usize,
    /// The labels showing the project's title, as (layout, element, how many times, its whole
    /// text, whether reading its expressions stopped short), while their QGIS layout is read: on
    /// a page without a map, the title as written.
    titled: Vec<(usize, u32, usize, String, bool)>,
    /// Whether [`tokens`] stopped short of the text it was given (past what a text holds).
    pub(super) stopped: bool,
    /// Label sizes outside what a text takes (1 to 400 pt).
    label_sizes: usize,
    /// Labels' own text, layout names and titles written into labels with their braces as
    /// parentheses.
    braces: usize,
    /// Pages past the [`MAX_LAYOUTS`] layouts an import makes, and QGIS layouts with none left.
    pages_past: usize,
    layouts_past: usize,
    /// The bytes of the project's title and layouts' names written out into labels, and the
    /// labels left without the title, and the names left out, past [`MAX_TITLE_TEXT`].
    title_bytes: usize,
    titles_left: usize,
    names_left: usize,
    /// The length of the project's title as a label writes it, in bytes: what reading a label's
    /// expressions counts for each of its title's on a page without a map.
    pub(super) title_len: usize,
    /// Line edges whose box is narrower than an element can be across or down (a slanted edge
    /// nearly flat or upright, or a very short one), widened to it.
    thin_edges: usize,
    /// Items other than lines narrower than an element can be across or down, widened to it.
    tiny: usize,
    /// Labels whose margins leave their text less than an element can be across or down, its box
    /// widened to it.
    tiny_text: usize,
    /// The QGIS layout being read's map items, by (uuid, layout) to their elements, and the elements
    /// waiting for one's frame ([`surround::link`]).
    maps: std::collections::HashMap<(String, usize), u32>,
    /// The map items that will come in, by (uuid, layout) ([`surround::known_maps`]).
    known: std::collections::HashSet<(String, usize)>,
    /// Overviews past what a frame outlines, and scale bars' text bold, italic, underlined,
    /// buffered or shadowed.
    overviews_past: usize,
    /// Overviews of a map another overview of the same item already outlines, kept once.
    overviews_twice: usize,
    bar_text_styles: usize,
    /// Legends as RustGIS's: text sizes past a layout's, text styles of their own, groups listed
    /// flat, classes' own labels, hidden layers listed, lists past RustGIS's, columns past its,
    /// symbol sizes past its, spacing or layout of their own, and those given a size.
    legend_text_sizes: usize,
    legend_styles: usize,
    legend_groups: usize,
    legend_class_labels: usize,
    legend_hidden: usize,
    legend_cut: usize,
    legend_columns: usize,
    legend_patches: usize,
    legend_layout: usize,
    legend_sized: usize,
    /// Legends of layers some with a category for all other values and some without, the row shown for all.
    legend_other: usize,
    /// Legends in several columns keeping each layer whole, their columns evened.
    legend_split: usize,
    /// Legends whose own list gives a layer its own rows, text, symbol size or split.
    legend_rows: usize,
    /// Legends listing one of two layers of a name.
    legend_names: usize,
    /// Legends of a map not on their page, showing their page's first.
    legend_far: usize,
    /// Legends' titles and layer labels past a label's characters, cut.
    legend_long: usize,
    /// Legends' own names for a layer sharing its name with another labelled one, the first kept.
    legend_labels_dropped: usize,
    /// The layer names all legends keep so far, and the legends left out past
    /// [`legend::MAX_LEGEND_NAMES`].
    legend_names_kept: usize,
    legends_past: usize,
    /// Attribute tables on a page without a map, of the atlas's feature or a relation's children,
    /// of a layer that didn't come in, or showing no column: left out.
    tables_mapless: usize,
    table_sources: usize,
    table_layers: usize,
    table_empty: usize,
    /// Attribute tables' frames past their first, and tables adding frames as their rows need them.
    table_frames: usize,
    table_grow: usize,
    /// Each multi-frame's frames in the QGIS layout being read ([`table::frames_of`]).
    table_frames_of: std::collections::HashMap<String, (usize, String)>,
    /// The multi-frames whose table came in (or was read) in the QGIS layout being read.
    tables_in: std::collections::HashSet<String>,
    /// The columns all tables keep so far, and the tables left out past
    /// [`table::MAX_TABLE_FIELDS`].
    table_fields_kept: usize,
    tables_past: usize,
    /// Attribute tables with no text format RustGIS reads, drawn at QGIS's default.
    table_no_text: usize,
    /// Attribute tables of one of two layers of a name, with columns past those read, with their
    /// own headings, sorted by several columns, with most rows past RustGIS's, with text sizes
    /// past RustGIS's or styles of their own, with grids, cells, spacing or alignment of their
    /// own, or filtered.
    table_names: usize,
    table_columns: usize,
    table_headings: usize,
    table_sorts: usize,
    table_rows_raised: usize,
    table_rows: usize,
    table_text_sizes: usize,
    table_styles: usize,
    table_grid: usize,
    table_cells: usize,
    table_layout: usize,
    table_filters: usize,
    /// The import's layers, as a legend lists them.
    layers: legend::ProjectLayers,
    /// Pages whose fill is more than a colour (several layers, a pattern, another kind).
    papers: usize,
    /// Scale bars drawn with a symbol of several layers, patterned, dashed or of another kind.
    bar_symbols: usize,
    linked: Vec<surround::Linked>,
    /// Scale bars, north arrows and legends whose map isn't on their page, left out; overviews of a map
    /// not on theirs, not drawn.
    unlinked: usize,
    overviews_unlinked: usize,
    /// Overviews' fills (drawn as their outlines), and overviews inverted or centring their map.
    overview_fills: usize,
    overview_ways: usize,
    /// North arrows to true north or offset from the map's.
    true_north: usize,
    /// Numeric scale bars of a map other than their layout's first, printing its scale.
    numeric_other: usize,
    /// Numeric scale bars, printing the scale in RustGIS's format.
    numeric_formats: usize,
    /// Numeric scale bars' text sizes outside what a text takes (1 to 400 pt), and overviews
    /// switched off.
    numeric_sizes: usize,
    overviews_off: usize,
    /// Scale bars as RustGIS's nearest: their style, colours, units, divisions (past RustGIS's),
    /// subdivisions, division values chosen anew (a fitted bar's, or a fixed one RustGIS can't
    /// keep), placement, and text sizes (past a layout's).
    bar_styles: usize,
    bar_colors: usize,
    bar_units: usize,
    bar_divisions: usize,
    bar_subdivisions: usize,
    bar_values: usize,
    /// Scale bars of several divisions before zero, which QGIS draws as one division split into
    /// that many and RustGIS as that many whole divisions.
    bar_left_split: usize,
    bar_layout: usize,
    bar_text_sizes: usize,
}

mod atlas;
mod grid;
mod legend;
mod surround;
mod table;
pub use atlas::{ATLAS_TEXTS_LEFT, atlas_texts};
pub use table::unquoted_field;

/// The map series' margin for a QGIS atlas map's, and whether it was brought within a series',
/// for the tests.
#[cfg(test)]
pub(super) fn atlas_margin(qgis: f64) -> (f64, bool) {
    atlas::series_margin_of(qgis)
}

/// The most columns of an attribute table read ([`table::MAX_TABLE_COLUMNS`]), for the tests.
#[cfg(test)]
pub(super) fn table_columns_read() -> usize {
    table::MAX_TABLE_COLUMNS
}

/// The most columns all of an import's tables keep ([`table::MAX_TABLE_FIELDS`]), for the tests.
#[cfg(test)]
pub(super) fn table_fields_kept_read() -> usize {
    table::MAX_TABLE_FIELDS
}

/// `text` written into a label as it reads: its braces as parentheses, as a brace starts one of
/// RustGIS's tokens (`{date}`).
fn as_written(text: &str) -> String {
    text.replace('{', "(").replace('}', ")")
}

/// Reads the project's print layouts (`<Layouts>`), each page a [`ProjectLayout`], `dir` the
/// project's folder (pictures named relative to it), `title` the project's title. What can't be
/// carried over is noted.
pub fn read_layouts(
    root: Node,
    dir: &str,
    (title, crs, layers, annotations): (&str, Option<&str>, &[super::ProjectLayer], Option<&super::ProjectLayer>),
    report: &mut Report,
) -> Vec<ProjectLayout> {
    let composers = root.children().filter(|c| c.has_tag_name("Composer")).count();
    if composers > 0 {
        report.skipped("", format!("its print composers of QGIS 2 ({composers})"));
    }
    let Some(list) = child(root, "Layouts") else { return Vec::new() };
    let mut tally = Tally::default();
    // A label holds no more than its text's characters of it (one that holds it cut is said).
    let cut = title.chars().nth(MAX_TEXT).is_some();
    let title = Title { text: as_written(&title.chars().take(MAX_TEXT).collect::<String>()), cut, braced: title.contains(['{', '}']) };
    tally.title_len = title.text.len();
    tally.layers = legend::project_layers(layers, annotations);
    tally.project_crs = child(root, "projectCrs").and_then(grid::readable_crs).or_else(|| crs.map(str::to_string));
    let mut out = Vec::new();
    let mut names = Vec::new();
    let all: Vec<Node> = list.children().filter(|c| c.has_tag_name("Layout")).collect();
    for layout in all.iter().take(MAX_LAYOUTS) {
        // An import makes no more layouts than it keeps: a page a layout, counted over them all.
        let room = MAX_LAYOUTS.saturating_sub(out.len());
        if room == 0 {
            tally.layouts_past += 1;
            continue;
        }
        let read = read_layout(*layout, dir, &title, room, &mut tally);
        if read.len() > 1 {
            names.push(read.first().map(|l| l.layout.name.clone()).unwrap_or_default());
        }
        out.extend(read);
    }
    // Those read for no room and those not read, together.
    let past = tally.layouts_past + all.len().saturating_sub(MAX_LAYOUTS);
    if past > 0 {
        report.lost(
            "",
            NoteKind::Skipped,
            LossCode::DroppedOverLimit,
            format!("its print layouts past the {MAX_LAYOUTS} layouts an import makes (a page a layout) ({past})"),
        );
    }
    if !names.is_empty() {
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        report.approximated("", format!("print layouts of several pages, each page a layout of its own ({})", listed(&refs)));
    }
    tally.say(report);
    out
}

/// The project's title as a label on a page without a map writes it: its text (braces as
/// parentheses), whether it was cut to fit a text, and whether it had braces.
struct Title {
    text: String,
    cut: bool,
    braced: bool,
}

/// A layout's pages, each as a layout of its own: the first under the layout's name, the others
/// numbered by their place among the QGIS layout's pages (`Plan (page 2)`); no more than `room`.
fn read_layout(node: Node, dir: &str, title: &Title, room: usize, tally: &mut Tally) -> Vec<ProjectLayout> {
    let given = node.attribute("name").map(str::trim).filter(|n| !n.is_empty()).unwrap_or("Layout");
    tally.cut_names += usize::from(given.chars().nth(MAX_LAYOUT_NAME).is_some());
    let name: String = given.chars().take(MAX_LAYOUT_NAME).collect();
    // The resolution a size in pixels is read at.
    let dpi = num(node, "printResolution").filter(|d| *d >= 1.0 && *d <= 10_000.0).unwrap_or(300.0);
    // Its pages, each where it starts down the layout, and read (its size) when it is one of
    // the first [`MAX_PAGES`] and reads.
    let collection = child(node, "PageCollection");
    // The paper: a page's fill symbol's colour (when not white), else its collection's.
    let collection_paper = collection.and_then(paper_of).unwrap_or((None, false));
    let entries =
        collection.map_or(0, |pc| pc.children().filter(|c| c.has_tag_name("LayoutItem") && c.attribute("type") == Some(PAGE)).count());
    tally.pages_left += entries.saturating_sub(MAX_PAGE_NODES);
    let mut pages: Vec<Slot> = collection
        .map(|pc| {
            pc.children()
                .filter(|c| c.has_tag_name("LayoutItem") && c.attribute("type") == Some(PAGE))
                .take(MAX_PAGE_NODES)
                .enumerate()
                .map(|(i, p)| {
                    let (paper, paper_rough) = paper_of(p).unwrap_or(collection_paper);
                    Slot {
                        top: p.attribute("position").and_then(|v| pair(v, dpi)).map(|(_, y)| y),
                        page: if i < MAX_PAGES { Page::read(p, dpi) } else { None },
                        paper,
                        paper_rough,
                        layout: None,
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    tally.pages_left += pages.iter().filter(|s| s.page.is_none()).count();
    if pages.iter().all(|s| s.page.is_none()) {
        // A layout with no page QGIS can read: A4 portrait, as QGIS starts one, said (the pages
        // that don't read counted above).
        tally.no_pages += 1;
        let (paper, paper_rough) = collection_paper;
        pages = vec![Slot { top: Some(0.0), page: Some(Page { top: 0.0, w: 210.0, h: 297.0 }), paper, paper_rough, layout: None }];
    }
    let mut layouts: Vec<ProjectLayout> = Vec::new();
    for (i, slot) in pages.iter_mut().enumerate() {
        let Some(p) = &slot.page else { continue };
        let n = layouts.len();
        if n >= room {
            // Its items are counted with the pages left out.
            tally.pages_past += 1;
            continue;
        }
        let name = if n == 0 {
            name.clone()
        } else {
            // Room for the page's number (its place among the QGIS layout's) in a name's characters.
            let page = format!(" (page {})", i + 1);
            let room = MAX_LAYOUT_NAME.saturating_sub(page.chars().count());
            tally.cut_names += usize::from(name.chars().nth(room).is_some());
            format!("{}{page}", name.chars().take(room).collect::<String>().trim_end())
        };
        let mut layout = Layout::new(name, p.w, p.h);
        layout.paper = slot.paper;
        tally.papers += usize::from(slot.paper_rough);
        slot.layout = Some(n);
        layouts.push(ProjectLayout { layout, frames: Vec::new(), pictures: Vec::new(), tables: Vec::new(), series: None });
    }
    // The items bottom first, as QGIS draws them (by `zValue`, ties in the file's order, which
    // lists them top first).
    let mut items: Vec<(f64, usize, Node)> = node
        .children()
        .filter(|c| c.has_tag_name("LayoutItem"))
        .enumerate()
        .map(|(i, n)| (num(n, "zValue").unwrap_or(0.0), usize::MAX - i, n))
        .collect();
    items.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    // Each multi-frame's type, by its id: what a frame item shows.
    let multiframes: std::collections::HashMap<&str, Node> =
        node.children().filter(|c| c.has_tag_name("LayoutMultiFrame")).filter_map(|m| Some((m.attribute("uuid")?, m))).collect();
    // `@layout_name` prints the QGIS layout's name as far as a text holds, not the layout's.
    let pages = Pages::new(pages, entries.max(1), given.chars().take(MAX_TEXT).collect());
    tally.table_frames_of =
        table::frames_of(node, &multiframes).into_iter().map(|(of, (n, first))| (of.to_string(), (n, first.to_string()))).collect();
    tally.tables_in.clear();
    tally.titled.clear();
    tally.maps.clear();
    tally.linked.clear();
    tally.known = surround::known_maps(&items, &pages, dpi);
    // Its atlas, read before its items: a label prints its page where a map follows it.
    tally.atlas_left = false;
    tally.atlas_of = atlas::read(node, &items, &pages, dpi, tally);
    for (_, _, item) in items {
        read_item(item, &pages, &mut layouts, &multiframes, dir, dpi, tally);
    }
    atlas::finish(&mut layouts, tally);
    // Its scale bars, north arrows and overviews, each with its map's frame on its page.
    surround::link(&mut layouts, tally);
    // A page without a map shows the project's title as written (a frame shows its map's name).
    // Its text is cut to what a text holds after that, and a cut said.
    for (page, element, n, whole, stopped) in std::mem::take(&mut tally.titled) {
        let Some(l) = layouts.get_mut(page) else { continue };
        if l.layout.elements.iter().any(|e| matches!(e.kind, ElementKind::MapFrame { .. })) {
            tally.cut_texts += usize::from(stopped || whole.chars().nth(MAX_TEXT).is_some());
            continue;
        }
        let Some(e) = l.layout.element_mut(element) else { continue };
        let ElementKind::Text { text, .. } = &mut e.kind else { continue };
        tally.project_title = tally.project_title.saturating_sub(1);
        // The title's bytes this label writes out (no more than a text holds).
        let cost = n.saturating_mul(title.text.len()).min(4 * MAX_TEXT);
        if tally.title_bytes.saturating_add(cost) > MAX_TITLE_TEXT {
            // Past what an import writes out of it: the label without its title, said.
            tally.titles_left += 1;
            let kept = whole.replace("{map}", "");
            tally.cut_texts += usize::from(stopped || kept.chars().nth(MAX_TEXT).is_some());
            *text = kept.chars().take(MAX_TEXT).collect();
            continue;
        }
        tally.braces += usize::from(title.braced);
        // Written out no further than a text holds.
        let mut parts = whole.split("{map}");
        let mut titled = parts.next().unwrap_or_default().to_string();
        for part in parts {
            if titled.len() > 4 * MAX_TEXT {
                break;
            }
            titled.push_str(&title.text);
            titled.push_str(part);
        }
        tally.cut_texts += usize::from(stopped || title.cut || titled.chars().nth(MAX_TEXT).is_some());
        *text = titled.chars().take(MAX_TEXT).collect();
        tally.title_bytes += cost;
    }
    layouts
}

/// The paper a fill symbol under `node` gives (its first layer switched on): `None` with no
/// symbol; else its colour, none for white (or a colour that doesn't read, a fill switched off
/// or no layer switched on), and whether the fill is more than that colour (several layers, a
/// pattern, an outline, another kind), drawn as that colour alone.
fn paper_of(node: Node) -> Option<(Option<Rgba>, bool)> {
    let s = node.children().find(|c| c.has_tag_name("symbol"))?;
    let mut on = s.children().filter(|d| d.has_tag_name("layer") && d.attribute("enabled") != Some("0"));
    let Some(layer) = on.next() else { return Some((None, false)) };
    let props = super::props(layer);
    let style = super::prop(&props, "style").map(str::trim);
    let rough = on.next().is_some()
        || !matches!(layer.attribute("class"), Some("SimpleFill") | None)
        || style.is_some_and(|v| !matches!(v, "solid" | "no"))
        || super::prop(&props, "outline_style").is_some_and(|v| v.trim() != "no");
    let paper =
        (style != Some("no")).then(|| super::prop(&props, "color").and_then(color)).flatten().filter(|c| *c != Rgba::rgb(255, 255, 255));
    Some((paper, rough))
}

/// A layout's pages, with where each starts in order (for finding an item's page by halving)
/// and how many pages the QGIS layout has.
struct Pages {
    slots: Vec<Slot>,
    /// (top, index in `slots`), by top, then index.
    order: Vec<(f64, usize)>,
    total: usize,
    /// The QGIS layout's name.
    name: String,
}

impl Pages {
    fn new(slots: Vec<Slot>, total: usize, name: String) -> Pages {
        let mut order: Vec<(f64, usize)> = slots.iter().enumerate().filter_map(|(i, s)| Some((s.top?, i))).collect();
        order.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        Pages { slots, order, total, name }
    }

    /// The page a point `y` down the layout is on: the one starting last above it.
    /// With its place among the QGIS layout's pages (0 for the first).
    fn at(&self, y: f64) -> Option<(usize, &Slot)> {
        let n = self.order.partition_point(|(top, _)| *top <= y + 1e-6);
        let i = n.checked_sub(1).and_then(|k| self.order.get(k)).map_or(0, |(_, i)| *i);
        self.slots.get(i).map(|s| (i, s))
    }
}

/// QGIS's layout item types, as `type` names them.
const PAGE: &str = "65638";
const MAP: &str = "65639";
const PICTURE: &str = "65640";
const LABEL: &str = "65641";
const LEGEND: &str = "65642";
const SHAPE: &str = "65643";
const POLYGON: &str = "65644";
const POLYLINE: &str = "65645";
const SCALE_BAR: &str = "65646";
const FRAME: &str = "65647";
const GROUP: &str = "65637";
const MARKER: &str = "65653";
/// QGIS's multi-frame types: an HTML frame, an attribute table.
const HTML: &str = "65648";
const ATTRIBUTE_TABLE: &str = "65649";

/// The most page entries of one layout looked at.
const MAX_PAGE_NODES: usize = 10_000;

/// A page of a QGIS layout: where it starts, the page when it is read, its paper, and the layout
/// it became.
struct Slot {
    top: Option<f64>,
    page: Option<Page>,
    paper: Option<Rgba>,
    /// Its fill more than a colour, drawn as one.
    paper_rough: bool,
    layout: Option<usize>,
}

/// A page: where it sits in the layout's coordinates (pages are stacked down, a gap between
/// them) and its size, in millimetres.
struct Page {
    top: f64,
    w: f64,
    h: f64,
}

impl Page {
    fn read(node: Node, dpi: f64) -> Option<Page> {
        let (_, top) = pair(node.attribute("position")?, dpi)?;
        let (w, h) = pair(node.attribute("size")?, dpi)?;
        (w > 0.0 && h > 0.0).then_some(Page { top, w, h })
    }
}

/// An item's box on its page, unturned: (page, x, y, w, h) in millimetres, and its turn.
struct Placed {
    /// The layout its page became, its page's place among the QGIS layout's (0 for the first),
    /// and how many pages that has.
    page: usize,
    number: usize,
    pages: usize,
    /// The resolution a size in pixels is read at.
    dpi: f64,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    /// Degrees clockwise, as QGIS's `itemRotation`.
    turn: f64,
}

impl Placed {
    /// The point (mm, on the page) of `(u, v)` in the item's own unturned box.
    fn at(&self, u: f64, v: f64) -> (f64, f64) {
        let (cx, cy) = (self.x + self.w / 2.0, self.y + self.h / 2.0);
        let (sin, cos) = self.turn.to_radians().sin_cos();
        let (dx, dy) = (u - self.w / 2.0, v - self.h / 2.0);
        (cx + dx * cos - dy * sin, cy + dx * sin + dy * cos)
    }
}

/// Where `item` is drawn: QGIS saves the place of its reference point (`referencePoint`, its top
/// left by default) after its turn (`itemRotation`, about its centre), in its layout's units.
fn placed(item: Node, pages: &Pages, dpi: f64, tally: &mut Tally) -> Option<Placed> {
    let read = |k: &str| item.attribute(k).and_then(|v| pair(v, dpi));
    let (Some((px, py)), Some((w, h))) = (read("position"), read("size")) else {
        tally.unplaced += 1;
        return None;
    };
    let turn = num(item, "itemRotation").unwrap_or(0.0);
    // The reference point: 0 to 8, by rows from the top left.
    let r = num(item, "referencePoint").map_or(0, |r| r as i64).clamp(0, 8);
    let (rx, ry) = ((r % 3) as f64 / 2.0, (r / 3) as f64 / 2.0);
    let (sin, cos) = turn.to_radians().sin_cos();
    let (dx, dy) = (rx * w - w / 2.0, ry * h - h / 2.0);
    let (cx, cy) = (px - (dx * cos - dy * sin), py - (dx * sin + dy * cos));
    let (x, y) = (cx - w / 2.0, cy - h / 2.0);
    if ![x, y, w, h, turn].iter().all(|v| v.is_finite()) {
        tally.unplaced += 1;
        return None;
    }
    // Its page: where QGIS saves it as on its page (`positionOnPage`, its reference point there),
    // the page starting where the two differ; else the one its top left corner (turned) is on.
    let on_page = read("positionOnPage").map(|(_, oy)| py - oy + 0.5).filter(|v| v.is_finite());
    let corner = cy - (w / 2.0) * sin - (h / 2.0) * cos;
    let Some((number, page, top)) = pages.at(on_page.unwrap_or(corner)).and_then(|(i, s)| Some((i, s.layout?, s.page.as_ref()?.top)))
    else {
        tally.off_pages += 1;
        return None;
    };
    Some(Placed { page, number, pages: pages.total, dpi, x, y: y - top, w: w.max(0.0), h: h.max(0.0), turn })
}

fn read_item(
    item: Node,
    pages: &Pages,
    layouts: &mut [ProjectLayout],
    multiframes: &std::collections::HashMap<&str, Node>,
    dir: &str,
    dpi: f64,
    tally: &mut Tally,
) {
    let kind = item.attribute("type").unwrap_or_default();
    match kind {
        PAGE => return,
        GROUP => {
            tally.groups += 1;
            return;
        }
        MARKER => {
            tally.markers += 1;
            return;
        }
        FRAME => {
            let of = item.attribute("multiFrame").unwrap_or_default();
            let multiframe = multiframes.get(of).copied();
            match multiframe.and_then(|m| m.attribute("type")) {
                // An attribute table's first frame comes in; its others are counted.
                Some(ATTRIBUTE_TABLE) if table::first_frame(item, of, tally) => {}
                Some(ATTRIBUTE_TABLE) => return,
                Some(HTML) => {
                    tally.html += 1;
                    return;
                }
                _ => {
                    tally.other += 1;
                    return;
                }
            }
        }
        MAP | PICTURE | LABEL | SHAPE | POLYGON | POLYLINE | SCALE_BAR | LEGEND => {}
        other => {
            tally.other += 1;
            if !other.is_empty() && tally.other_kinds.len() < 8 && !tally.other_kinds.iter().any(|k| k == other) {
                tally.other_kinds.push(other.chars().take(20).collect());
            }
            return;
        }
    }
    let Some(place) = placed(item, pages, dpi, tally) else { return };
    let Some(target) = layouts.get_mut(place.page) else {
        tally.unplaced += 1;
        return;
    };
    // A picture is counted where it would come in (one that can't is said as such).
    // A scale bar whose map isn't on its page is left out first, said as that.
    if kind == SCALE_BAR && !surround::bar_on_page(item, &place, tally) {
        return;
    }
    if kind == LEGEND && !legend::legend_on_page(&place, tally) {
        return;
    }
    if kind == FRAME && !table::table_on_page(&place, tally) {
        return;
    }
    if kind != PICTURE && target.layout.elements.len() >= MAX_ELEMENTS {
        tally.over += elements_needed(item, kind);
        return;
    }
    let opacity = num(item, "opacity").unwrap_or(1.0).clamp(0.0, 1.0);
    let blended = num(item, "blendMode").is_some_and(|b| b != 0.0);
    let data_defined = child(item, "LayoutObject").is_some_and(|o| {
        o.descendants().any(|d| d.has_tag_name("Option") && d.attribute("name") == Some("active") && d.attribute("value") == Some("true"))
    });
    let shown = item.attribute("visibility") != Some("0");
    let exported = item.attribute("excludeFromExports") != Some("1");
    let fade = |c: Rgba| c.with_alpha((f64::from(c.a()) * opacity).round() as u8);
    let first = target.layout.elements.len();
    let given = item.attribute("id").map(str::trim).filter(|i| !i.is_empty());
    let id_cut = given.is_some_and(|i| i.chars().nth(MAX_ELEMENT_NAME).is_some());
    let id = given.map(|i| i.chars().take(MAX_ELEMENT_NAME).collect::<String>());
    // `Layout::add` numbers it: said, as it is the user's own name that changes.
    let id_taken = id.as_deref().is_some_and(|i| target.layout.named(i).next().is_some());
    match kind {
        MAP => map_item(item, &place, id, target, tally),
        LABEL => label_item(item, &place, (id, &pages.name), fade, target, tally),
        PICTURE => picture_item(item, &place, id, dir, fade, target, tally),
        SHAPE => shape_item(item, &place, id, fade, target, tally),
        SCALE_BAR => surround::scale_bar_item(item, &place, id, fade, target, tally),
        LEGEND => legend::legend_item(item, &place, id, fade, target, tally),
        FRAME => {
            if let Some(t) = multiframes.get(item.attribute("multiFrame").unwrap_or_default()) {
                table::table_item(item, *t, &place, id, fade, target, tally);
            }
        }
        _ => line_item(item, kind, &place, id, fade, target, tally),
    }
    // Counted for what came in: a picture's said by the engine once its image reads.
    let added = target.layout.elements.len() > first;
    let pixels = item.attribute("position").is_some_and(|p| p.ends_with(",px"));
    // A layout's elements are at most 5 m a side: a larger one is cut to it.
    let oversized = place.w > MAX_SIDE || place.h > MAX_SIDE;
    // Narrower than an element can be across or down: widened to it (a line's edges are counted
    // as they are drawn).
    // A legend sized to its content (QGIS saves no size until it draws it) is given one, said as that.
    let sized = kind == LEGEND && item.attribute("resizeToContents") != Some("0");
    let tiny = !matches!(kind, POLYLINE | POLYGON)
        && !sized
        && (place.w < crate::layout::MIN_ELEMENT_MM || place.h < crate::layout::MIN_ELEMENT_MM);
    // A picture's notes wait for its image (a north arrow, also a QGIS picture, is not one).
    let picture = target.layout.elements.get(first).is_some_and(|e| matches!(e.kind, ElementKind::Picture { .. }));
    let mut counted = surround::Counts::default();
    let counts = [
        (id_cut, &mut counted.cut_names, "pictures' ids longer than 100 characters, cut to fit"),
        (pixels, &mut counted.pixels, "picture positions in pixels, read at the layout's print resolution"),
        (oversized, &mut counted.oversized, "pictures larger than 5 m a side, cut to it"),
        (tiny, &mut counted.tiny, "pictures less than 0.05 mm across or down, widened to it"),
        (blended, &mut counted.blended, "pictures' blending modes, drawn normally"),
        (data_defined, &mut counted.data_defined, "pictures with settings set by expressions, drawn as set"),
        (opacity < 1.0 && (kind == MAP || picture), &mut counted.translucent, "translucent pictures, drawn opaque"),
        (shown && !exported, &mut counted.not_exported, "pictures left out of exports, kept hidden"),
    ];
    tally.renamed += usize::from(added && id_taken);
    for (set, count, picture_note) in counts {
        if !(added && set) {
            continue;
        }
        if picture {
            if let Some(p) = target.pictures.last_mut() {
                p.notes.push(picture_note);
            }
        } else {
            *count += 1;
        }
    }
    // A scale bar's or north arrow's wait for its link (one that doesn't link says only that).
    let element = target.layout.elements.get(first).map(|e| e.id);
    match tally.linked.last_mut() {
        Some(l)
            if added
                && l.page == place.page
                && element == Some(l.element)
                && matches!(l.link, surround::Link::Surround | surround::Link::Numeric | surround::Link::FirstFrame) =>
        {
            l.counts.merge(counted);
        }
        _ => counted.add_to(tally),
    }
    // A hidden item, and one QGIS leaves out of its exports, is kept hidden.
    let locked = item.attribute("positionLock") == Some("true");
    for e in target.layout.elements.iter_mut().skip(first) {
        // Turned as QGIS turns it; a map frame and a line don't turn.
        e.set_rotation(place.turn);
        e.visible = shown && exported;
        e.locked = locked;
    }
}

/// The elements `item` comes in as (a line one an edge, a label with a background two), counted
/// when a full layout leaves it out.
fn elements_needed(item: Node, kind: &str) -> usize {
    match kind {
        // The edges `line_item` would draw: of the vertices it reads, closed as it closes them.
        POLYLINE | POLYGON => {
            // One whose vertices don't read counts as the one item left out; one of a single point
            // repeated draws nothing, so leaves nothing out.
            let (points, _) = outline(item, kind);
            if points.len() < 2 { 1 } else { points.windows(2).filter(|w| drawn(w[0], w[1])).count() }
        }
        SHAPE if item.attribute("shapeType") == Some("2") => 3,
        LABEL => {
            // As `backdrop` reads it: a background or frame with its colour.
            let boxed = (item.attribute("background") == Some("true") && child(item, "BackgroundColor").and_then(rgba_of).is_some())
                || (item.attribute("frame") == Some("true") && child(item, "FrameColor").and_then(rgba_of).is_some());
            1 + usize::from(boxed && num(item, "itemRotation").is_none_or(|r| r.rem_euclid(360.0) == 0.0))
        }
        _ => 1,
    }
}

/// The background and frame QGIS draws for an item (`background`, `frame`), as an element's.
fn backdrop(item: Node, fill_too: bool, dpi: f64, fade: &impl Fn(Rgba) -> Rgba) -> Option<Background> {
    let fill = (fill_too && item.attribute("background") == Some("true")).then(|| rgba_of(child(item, "BackgroundColor")?)).flatten();
    let frame = (item.attribute("frame") == Some("true")).then(|| rgba_of(child(item, "FrameColor")?)).flatten();
    let width = item.attribute("outlineWidthM").and_then(|m| length(m, dpi)).unwrap_or(0.3) * crate::layout::PT_PER_MM;
    if fill.is_none() && frame.is_none() {
        return None;
    }
    let none = Rgba::new(0, 0, 0, 0);
    Some(
        Background {
            fill: fill.map_or(none, fade),
            outline: frame.map_or(none, fade),
            width: if frame.is_some() { width } else { 0.0 },
            radius: 0.0,
            padding: 0.0,
        }
        .clamped(),
    )
}

/// A colour element's `red`, `green`, `blue` and `alpha`.
fn rgba_of(n: Node) -> Option<Rgba> {
    let c = |k: &str| n.attribute(k).and_then(|v| v.trim().parse::<u8>().ok());
    Some(Rgba::new(c("red")?, c("green")?, c("blue")?, c("alpha").unwrap_or(255)))
}

fn name_or(id: Option<String>, kind: &str) -> String {
    id.unwrap_or_else(|| kind.to_string())
}

/// A map item's extent (`Extent`), [xmin, ymin, xmax, ymax]: `None` where it doesn't read or is
/// empty, and the item then doesn't come in.
fn map_extent(item: Node) -> Option<[f64; 4]> {
    let e = child(item, "Extent")?;
    let v = |k: &str| num(e, k);
    let x = [v("xmin")?, v("ymin")?, v("xmax")?, v("ymax")?];
    (x[0] < x[2] && x[1] < x[3]).then_some(x)
}

fn map_item(item: Node, place: &Placed, id: Option<String>, target: &mut ProjectLayout, tally: &mut Tally) {
    if place.turn.rem_euclid(360.0) != 0.0 {
        tally.turned_items += 1;
    }
    let Some(extent) = map_extent(item) else {
        tally.unplaced += 1;
        return;
    };
    let crs = child(item, "crs").and_then(super::crs_of);
    tally.own_crs += usize::from(crs.is_some());
    // Its grid, in the system it shows its extent in (its own, else the project's), a page
    // millimetre being its extent's width over its own.
    let map_crs = child(item, "crs").and_then(grid::readable_crs).or_else(|| tally.project_crs.clone());
    let per_mm = (place.w > 0.0).then(|| (extent[2] - extent[0]) / place.w).filter(|v| v.is_finite() && *v > 0.0);
    let turn = num(item, "mapRotation").filter(|r| r.is_finite()).unwrap_or(0.0);
    let grid = grid::map_grid(item, map_crs.as_deref(), extent, per_mm, turn, tally);
    if item.attribute("keepLayerSet") == Some("true") || item.attribute("followPreset") == Some("true") {
        tally.locked_layers += 1;
    }
    let framed = item.attribute("frame") == Some("true");
    let border_color = child(item, "FrameColor").and_then(rgba_of).filter(|_| framed).unwrap_or(FRAME_BORDER_COLOR);
    let border_width = if framed {
        item.attribute("outlineWidthM").and_then(|m| length(m, place.dpi)).unwrap_or(0.3) * crate::layout::PT_PER_MM
    } else {
        0.0
    };
    let bearing = crate::layout::rotation(-num(item, "mapRotation").unwrap_or(0.0));
    let kind = ElementKind::MapFrame {
        map: String::new(),
        center: rustgis_geom::Coord::new(0.0, 0.0),
        scale: 1.0,
        shape: Default::default(),
        grid,
        grids: Vec::new(),
        sections: Vec::new(),
        extent_of: None,
        extent_color: INDICATOR_COLOR,
        extent_width: INDICATOR_WIDTH,
        border_color,
        border_width,
        bearing,
        pitch: 0.0,
        extent_fill: None,
        more_extents: Vec::new(),
        extent_numbers: false,
        hide_graticule: false,
        theme: None,
    };
    // Its background shows only where the map draws nothing: a frame draws its map's own.
    let white = Rgba::rgb(255, 255, 255);
    if item.attribute("background") == Some("true")
        && child(item, "BackgroundColor").and_then(rgba_of).is_some_and(|c| c.a() > 0 && c != white)
    {
        tally.map_backgrounds += 1;
    }
    let element = target.layout.add(name_or(id, "Map"), (place.x, place.y, place.w, place.h), kind);
    target.frames.push(LayoutFrame { element, extent, crs });
    atlas::drive(item, element, target, tally);
    // The surrounds and overviews of its map find its frame by its id.
    if let Some(uuid) = item.attribute("uuid").map(str::trim).filter(|u| !u.is_empty()) {
        tally.maps.entry((uuid.to_string(), place.page)).or_insert(element);
    }
    surround::overviews(item, place.page, element, tally);
}

/// A label, `id` its name and `layout` its QGIS layout's.
fn label_item(
    item: Node,
    place: &Placed,
    (id, layout): (Option<String>, &str),
    fade: impl Fn(Rgba) -> Rgba,
    target: &mut ProjectLayout,
    tally: &mut Tally,
) {
    // Both or neither: the text with the rectangle under it. Decided first, so a label left out
    // counts for nothing else.
    let backdrop = backdrop(item, true, place.dpi, &fade);
    let turned = place.turn.rem_euclid(360.0) != 0.0;
    let needs = 1 + usize::from(backdrop.is_some() && !turned);
    if target.layout.elements.len() + needs > MAX_ELEMENTS {
        tally.over += needs;
        return;
    }
    let raw = item.attribute("labelText").unwrap_or_default();
    let html = item.attribute("htmlState") == Some("1");
    tally.html_labels += usize::from(html);
    let plain = if html { annotation::plain(raw) } else { raw.to_string() };
    let titles = tally.project_title;
    tally.stopped = false;
    tally.atlas_here = tally.atlas_of.as_ref().filter(|a| a.pages.contains(&place.page)).map(atlas::Atlas::named);
    let text = tokens(&plain, tally, (place.number, place.pages), layout);
    tally.atlas_here = None;
    let (titles, stopped) = (tally.project_title - titles, tally.stopped);
    // Counted once per label, however many times it shows the title.
    tally.project_title -= titles.saturating_sub(1);
    // A label showing the title is cut (and said) once its page is known to have a map or not.
    let cut: String = text.chars().take(MAX_TEXT).collect();
    let whole = if titles > 0 {
        Some(text)
    } else {
        tally.cut_texts += usize::from(stopped || text.chars().nth(MAX_TEXT).is_some());
        None
    };
    let text = cut;
    let style = child(item, "text-style");
    let (size, color, bold, italic, spacing, font) = match style {
        Some(s) => {
            let unit = s.attribute("fontSizeUnit").unwrap_or("Point");
            let size = labels::points(num(s, "fontSize").unwrap_or(10.0), unit, "label sizes", "", &mut tally.notes);
            let opacity = num(s, "textOpacity").unwrap_or(1.0).clamp(0.0, 1.0);
            let c = s.attribute("textColor").and_then(color).unwrap_or(Rgba::rgb(0, 0, 0));
            let c = c.with_alpha((f64::from(c.a()) * opacity).round() as u8);
            let (mut bold, mut italic) = labels::bold_italic(s);
            bold |= s.attribute("forcedBold") == Some("1");
            italic |= s.attribute("forcedItalic") == Some("1");
            let spacing = num(s, "fontLetterSpacing")
                .filter(|v| *v != 0.0)
                .map_or(0.0, |v| labels::points(v, unit, "letter spacing", "", &mut tally.notes));
            let font = s.attribute("fontFamily").map(str::trim).filter(|f| !f.is_empty() && !annotation::generic(f)).map(str::to_string);
            let unread = [
                (s.attribute("capitalization").is_some_and(|c| c != "0"), "capitalisation"),
                (s.attribute("fontUnderline") == Some("1"), "underlines"),
                (s.attribute("fontStrikeout") == Some("1"), "strikeouts"),
                (child(s, "background").is_some_and(|n| n.attribute("shapeDraw") == Some("1")), "backgrounds"),
                (child(s, "shadow").is_some_and(|n| n.attribute("shadowDraw") == Some("1")), "shadows"),
                (child(s, "text-buffer").is_some_and(|n| n.attribute("bufferDraw") == Some("1")), "buffers"),
            ];
            tally.unread_texts += usize::from(unread.iter().any(|(set, _)| *set));
            for (set, what) in unread {
                if set && !tally.unread_text.contains(&what) {
                    tally.unread_text.push(what);
                }
            }
            (size, c, bold, italic, spacing, font)
        }
        None => older_style(item, tally),
    };
    // Qt's alignment flags: across left 1, right 2, centre 4, justified 8; down top 32, bottom 64,
    // centre 128.
    let h = num(item, "halign").map_or(1, |a| a as i64);
    tally.justified += usize::from(h & 8 != 0);
    let align = match h & 0xF {
        2 => TextAlign::Right,
        4 => TextAlign::Center,
        _ => TextAlign::Left,
    };
    let valign = match num(item, "valign").map_or(32, |a| a as i64) & 0xE0 {
        64 => TextVAlign::Bottom,
        128 => TextVAlign::Middle,
        _ => TextVAlign::Top,
    };
    let kept = size.clamp(1.0, 400.0);
    let mut kind = ElementKind::text(text, kept, fade(color), bold);
    if let ElementKind::Text { italic: i, align: a, valign: v, letter_spacing, font_name, rotation, wrap, .. } = &mut kind {
        *i = italic;
        *a = align;
        *v = valign;
        *letter_spacing = spacing;
        *font_name = font;
        *rotation = crate::layout::rotation(place.turn);
        // QGIS breaks a label's lines to fit its box.
        *wrap = true;
    }
    // Its margins inside its box, on both sides; its background and frame fill the whole box:
    // a rectangle under it, or, turned, its own background (one element that turns with it),
    // reaching the smaller margin past it.
    let (mx, my) = (num(item, "marginX").unwrap_or(0.0).max(0.0), num(item, "marginY").unwrap_or(0.0).max(0.0));
    let (mx, my) = (mx.min(place.w / 2.0), my.min(place.h / 2.0));
    let name = name_or(id, "Text");
    if let Some(b) = backdrop.filter(|_| !turned) {
        let kind = ElementKind::Rectangle { fill: b.fill, outline: b.outline, width: b.width, radius: 0.0, dash: None };
        target.layout.add(format!("{name} background"), (place.x, place.y, place.w, place.h), kind);
    }
    let (px, py) = if turned && backdrop.is_some() { (mx.min(my), mx.min(my)) } else { (mx, my) };
    tally.turned_backgrounds += usize::from(turned && backdrop.is_some() && (mx - my).abs() > 1e-9);
    let (tw, th) = (place.w - 2.0 * mx, place.h - 2.0 * my);
    // Per side: a side too small itself is counted with the other items.
    let min = crate::layout::MIN_ELEMENT_MM;
    tally.tiny_text += usize::from((tw < min && place.w >= min) || (th < min && place.h >= min));
    let element = target.layout.add(name, (place.x + mx, place.y + my, tw, th), kind);
    tally.label_sizes += usize::from(kept != size);
    if titles > 0 {
        tally.titled.push((place.page, element, titles, whole.unwrap_or_default(), stopped));
    }
    if turned && let Some(e) = target.layout.element_mut(element) {
        e.background = backdrop.map(|b| Background { padding: px.min(py), ..b }.clamped());
    }
}

/// A label's style as QGIS 3 wrote it before `text-style` (`LabelFont`, Qt's font description,
/// and `FontColor`): its size, colour, bold, italic, letter spacing and font. A size that doesn't
/// read is 10 pt, counted.
fn older_style(item: Node, tally: &mut Tally) -> (f64, Rgba, bool, bool, f64, Option<String>) {
    let c = child(item, "FontColor").and_then(rgba_of).unwrap_or(Rgba::rgb(0, 0, 0));
    let Some(font) = child(item, "LabelFont").and_then(|f| f.attribute("description")) else {
        return (10.0, c, false, false, 0.0, None);
    };
    // Family, size in points, size in pixels, style hint, weight, italic, …
    let parts: Vec<&str> = font.split(',').map(str::trim).collect();
    let family = parts.first().filter(|f| !f.is_empty() && !annotation::generic(f)).map(|f| f.to_string());
    let size = parts.get(1).and_then(|v| v.parse::<f64>().ok()).filter(|v| v.is_finite() && *v > 0.0);
    tally.font_sizes += usize::from(size.is_none());
    // Bold from demibold: 63 on Qt 5's scale (to 99), 600 on Qt 6's.
    let weight = parts.get(4).and_then(|v| v.parse::<i64>().ok()).unwrap_or(50);
    let bold = (63..=99).contains(&weight) || weight >= 600;
    let italic = parts.get(5) == Some(&"1");
    // Underline and strikeout, which RustGIS's text lacks: said.
    let unread = [(parts.get(6) == Some(&"1"), "underlines"), (parts.get(7) == Some(&"1"), "strikeouts")];
    tally.unread_texts += usize::from(unread.iter().any(|(set, _)| *set));
    for (set, what) in unread {
        if set && !tally.unread_text.contains(&what) {
            tally.unread_text.push(what);
        }
    }
    (size.unwrap_or(10.0), c, bold, italic, 0.0, family)
}

/// A label's text with its `[% … %]` expressions as RustGIS's layout tokens where one prints
/// the same (its QGIS layout's name, `layout`, as written, its braces as parentheses, counted), or
/// in RustGIS's format (counted);
/// the others kept as written, counted. Its own words keep their braces as parentheses (counted),
/// so only the tokens put here are read as RustGIS's.
pub(super) fn tokens(text: &str, tally: &mut Tally, (page, pages): (usize, usize), layout: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    // The layout's name as written, made once a label prints it.
    let mut name: Option<String> = None;
    // Its titles (`{map}`), as many bytes as the title a page without a map writes for each.
    let mut titles = 0usize;
    // The bytes of `out` whose characters are counted, and how many.
    let mut seen = (0usize, 0usize);
    while let Some(open) = rest.find("[%") {
        // Past what a text holds (its characters at most 4 bytes) on a page with a map and on one
        // without (its titles written out): it is cut there anyway, and said.
        let written_out = out.len().saturating_sub(5 * titles).saturating_add(titles.saturating_mul(tally.title_len));
        if out.len().min(written_out) > 4 * MAX_TEXT {
            tally.stopped = true;
            return out;
        }
        written(&mut out, &rest[..open], tally);
        let after = &rest[open + 2..];
        let Some(close) = after.find("%]") else {
            written(&mut out, &rest[open..], tally);
            return out;
        };
        let expr = after[..close].trim();
        let compact: String = expr.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_ascii_lowercase();
        // A layout of several pages is a layout a page: its page's number, and how many.
        // On a map series' page, `{page}` and `{pages}` count its features: the layout's page
        // is its number.
        let (number, count) = ((page + 1).to_string(), pages.to_string());
        let numbered = pages > 1 || tally.atlas_here.is_some();
        // An atlas's page on a page without its map: kept as written, said as that.
        let elsewhere = tally.atlas_here.is_none() && tally.atlas_of.is_some();
        let token = match compact.as_str() {
            "@layout_page" => Some(if numbered { number.as_str() } else { "{page}" }),
            "@layout_numpages" => Some(if numbered { count.as_str() } else { "{pages}" }),
            "@layout_name" => {
                // Written out within what an import writes of names and titles, charged for the
                // part a text keeps (its characters before this at least those of `out` without
                // its titles); past it, left out.
                seen.1 += out[seen.0..].chars().count();
                seen.0 = out.len();
                let room = MAX_TEXT.saturating_sub(seen.1.saturating_sub(5 * titles));
                let name = name.get_or_insert_with(|| as_written(layout));
                let cost = name.char_indices().nth(room).map_or(name.len(), |(i, _)| i);
                if tally.title_bytes.saturating_add(cost) > MAX_TITLE_TEXT {
                    tally.names_left += 1;
                    Some("")
                } else {
                    tally.title_bytes += cost;
                    tally.braces += usize::from(name != layout);
                    Some(name.as_str())
                }
            }
            "@atlas_pagename" | "@atlas_featurenumber" | "@atlas_totalfeatures" if elsewhere || tally.atlas_left => None,
            // QGIS prints an empty name for an atlas without a page name expression.
            "@atlas_pagename" => Some(if tally.atlas_here == Some(false) { "" } else { "{pageName}" }),
            "@atlas_featurenumber" if tally.atlas_here.is_some() => Some("{page}"),
            "@atlas_totalfeatures" if tally.atlas_here.is_some() => Some("{pages}"),
            "@map_scale" => {
                tally.formats += 1;
                Some("{scale}")
            }
            // The map's coordinate system by its name, where QGIS prints the project's code.
            "@project_crs" => {
                tally.formats += 1;
                Some("{crs}")
            }
            "@project_title" => {
                // The map an import makes is named for the project's title.
                tally.project_title += 1;
                titles += 1;
                Some("{map}")
            }
            "now()" => {
                tally.formats += 1;
                Some("{date} {time}")
            }
            "to_date(now())" => {
                tally.formats += 1;
                Some("{date}")
            }
            // A date in a format of its own (the whole expression): RustGIS's date, noted.
            e if e.strip_prefix("format_date(now(),'").and_then(|f| f.strip_suffix("')")).is_some_and(|f| !f.contains('\'')) => {
                tally.date_formats += 1;
                Some("{date}")
            }
            _ => None,
        };
        match token {
            Some(t) => out.push_str(t),
            None => {
                let atlas = matches!(compact.as_str(), "@atlas_pagename" | "@atlas_featurenumber" | "@atlas_totalfeatures");
                if elsewhere && atlas {
                    tally.atlas.texts += 1;
                } else {
                    tally.expressions += 1;
                }
                written(&mut out, &rest[open..open + 2 + close + 2], tally);
            }
        }
        rest = &after[close + 2..];
    }
    written(&mut out, rest, tally);
    out
}

/// `text`, a label's own words, pushed onto `out` as it reads ([`as_written`]): a brace in it is
/// counted, as RustGIS would read it as the start of a token.
fn written(out: &mut String, text: &str, tally: &mut Tally) {
    if text.contains(['{', '}']) {
        tally.braces += 1;
        out.push_str(&as_written(text));
    } else {
        out.push_str(text);
    }
}

fn picture_item(
    item: Node,
    place: &Placed,
    id: Option<String>,
    dir: &str,
    fade: impl Fn(Rgba) -> Rgba,
    target: &mut ProjectLayout,
    tally: &mut Tally,
) {
    let file = item.attribute("file").map(str::trim).unwrap_or_default();
    if item.attribute("mapUuid").is_some_and(|m| !m.trim().is_empty()) && item.attribute("northMode").is_some() {
        surround::north_arrow(item, place, id, fade, target, tally);
        return;
    }
    if file.is_empty() {
        tally.no_picture += 1;
        return;
    }
    if file.to_ascii_lowercase().ends_with(".svg") || file.to_ascii_lowercase().ends_with(".svgz") {
        tally.svg += 1;
        return;
    }
    let source = match super::source::local_image_source(file, dir) {
        Ok(super::source::ImageSource::Base64) => file.to_string(),
        Ok(super::source::ImageSource::File(path)) => path,
        Err(why) => {
            tally.bad_pictures += 1;
            if tally.bad_picture.len() < 8 {
                tally.bad_picture.push(format!("{}: {why}", picture_named(file)));
            }
            return;
        }
    };
    if target.layout.elements.len() >= MAX_ELEMENTS {
        tally.over += 1;
        return;
    }
    let mut notes = Vec::new();
    if num(item, "pictureRotation").is_some_and(|r| r.rem_euclid(360.0) != 0.0) {
        notes.push("pictures whose image is turned inside their box, drawn upright");
    }
    // Resize modes: zoom 0 and zoom-and-resize-frame 3 fit it keeping its aspect, as RustGIS
    // draws a picture; stretch 1, clip 2 and frame-to-image-size 4 don't.
    let mode = num(item, "resizeMode").unwrap_or(0.0);
    if mode == 1.0 || mode == 2.0 || mode == 4.0 {
        notes.push("pictures stretched, clipped or sized to their image, drawn fitted in their box");
    } else if mode == 0.0 && num(item, "anchorPoint").is_some_and(|a| a != 4.0) {
        // Zoom fits it keeping its aspect at its anchor (QGIS's default the top left); RustGIS
        // centres it, which moves one whose aspect isn't its box's.
        notes.push("pictures fitted at a corner or side of their box, drawn centred in it");
    }
    let element =
        target.layout.add(name_or(id, "Picture"), (place.x, place.y, place.w, place.h), ElementKind::picture(String::new(), None));
    if let Some(e) = target.layout.element_mut(element) {
        e.background = backdrop(item, true, place.dpi, &fade);
    }
    target.pictures.push(LayoutPicture { element, source, notes });
}

/// A picture's file as a note names it: its file name, cut to 80 characters; never a web or
/// `file:` address, nor where an attachment or a folder is, which may hold a login or a user's name.
pub fn picture_named(file: &str) -> String {
    let file = file.trim();
    let attachment = file.get(..11).is_some_and(|p| p.eq_ignore_ascii_case("attachment:"));
    let host = file.starts_with("//") || file.starts_with("\\\\");
    if !attachment && (file.contains("://") || host || file.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("file:"))) {
        return "an address".to_string();
    }
    // An attachment's address may hold a login (`user:pass@`) or a host before its name: one
    // that holds `@` or a further `:` is not named.
    if attachment && file.get(11..).is_some_and(|rest| rest.contains(['@', ':'])) {
        return "an attachment".to_string();
    }
    // Its name (the last part of its path), without a query or fragment (which may hold a key).
    let name = file.rsplit(['/', '\\', ':']).next().unwrap_or(file);
    let name = name.split(['?', '#']).next().unwrap_or_default();
    name.chars().take(80).collect()
}

/// A fill symbol's fill, outline and outline width (points), and its outline's dash.
fn fill_of(item: Node, fade: &impl Fn(Rgba) -> Rgba, notes: &mut Report) -> (Rgba, Rgba, f64, Option<crate::symbology::Dash>) {
    match item.children().find(|c| c.has_tag_name("symbol")) {
        Some(s) => {
            let c = symbol::read_alone(s, "", notes);
            let dash = c.strokes.first().and_then(|st| st.dash);
            (fade(c.symbol.fill), fade(c.symbol.stroke), f64::from(c.symbol.stroke_width), dash)
        }
        None => (fade(Rgba::rgb(255, 255, 255)), fade(Rgba::rgb(0, 0, 0)), 0.3 * crate::layout::PT_PER_MM, None),
    }
}

fn shape_item(item: Node, place: &Placed, id: Option<String>, fade: impl Fn(Rgba) -> Rgba, target: &mut ProjectLayout, tally: &mut Tally) {
    let (fill, outline, width, dash) = fill_of(item, &fade, &mut tally.notes);
    let (x, y, w, h) = (place.x, place.y, place.w, place.h);
    let shape = item.attribute("shapeType").unwrap_or("1");
    match shape {
        "0" => {
            target.layout.add(name_or(id, "Ellipse"), (x, y, w, h), ElementKind::Ellipse { fill, outline, width, dash });
        }
        "2" => {
            // A triangle: its point at the top's middle.
            if fill.a() > 0 {
                tally.polygon_fills += 1;
            }
            let corners = [(w / 2.0, 0.0), (w, h), (0.0, h), (w / 2.0, 0.0)];
            edges(&corners, place, id, outline, width, dash, (false, false), target, tally);
        }
        _ => {
            let radius = item.attribute("cornerRadiusMeasure").and_then(|m| length(m, place.dpi)).unwrap_or(0.0).max(0.0);
            target.layout.add(name_or(id, "Rectangle"), (x, y, w, h), ElementKind::Rectangle { fill, outline, width, radius, dash });
        }
    }
}

fn line_item(
    item: Node,
    kind: &str,
    place: &Placed,
    id: Option<String>,
    fade: impl Fn(Rgba) -> Rgba,
    target: &mut ProjectLayout,
    tally: &mut Tally,
) {
    let (points, cut) = outline(item, kind);
    tally.cut_lines += usize::from(cut);
    if points.len() < 2 {
        tally.unplaced += 1;
        return;
    }
    let (color, width, dash) = if kind == POLYLINE {
        match item.children().find(|c| c.has_tag_name("symbol")) {
            Some(s) => {
                let c = symbol::read_alone(s, "", &mut tally.notes);
                // The top layer's, as its colour and width are.
                let dash = c.strokes.last().and_then(|st| st.dash);
                // (A line is drawn as its symbol's top layer, an arrow as its body: said once.)
                tally.arrow_lines += usize::from(c.strokes.iter().any(|st| st.arrow.is_some()));
                tally.faded_lines += usize::from(c.strokes.iter().any(|st| st.fade().is_some()));
                (fade(c.symbol.stroke), f64::from(c.symbol.stroke_width), dash)
            }
            None => (fade(Rgba::rgb(0, 0, 0)), 0.3 * crate::layout::PT_PER_MM, None),
        }
    } else {
        let (fill, outline, width, dash) = fill_of(item, &fade, &mut tally.notes);
        if fill.a() > 0 {
            tally.polygon_fills += 1;
        }
        (outline, width, dash)
    };
    tally.joined_lines += usize::from(points.len() > 2);
    // Arrowheads (QGIS's marker modes: 1 an arrowhead; 2 an SVG, drawn as one).
    let heads = (
        kind == POLYLINE && num(item, "startMarkerMode").is_some_and(|m| m > 0.0),
        kind == POLYLINE && num(item, "markerMode").is_some_and(|m| m > 0.0),
    );
    edges(&points, place, id, color, width, dash, heads, target, tally);
}

/// A line or polygon item's vertices (in its own box), the first [`MAX_NODES`] that read, a polygon
/// closed unless cut short (its last edge would cross it); and whether it was cut.
fn outline(item: Node, kind: &str) -> (Vec<(f64, f64)>, bool) {
    let all = child(item, "nodes").map_or(0, |n| n.children().filter(|c| c.has_tag_name("node")).count());
    let cut = all > MAX_NODES;
    let mut points: Vec<(f64, f64)> = child(item, "nodes")
        .map(|n| {
            n.children().filter(|c| c.has_tag_name("node")).filter_map(|c| Some((num(c, "x")?, num(c, "y")?))).take(MAX_NODES).collect()
        })
        .unwrap_or_default();
    if kind == POLYGON
        && !cut
        && points.len() >= 2
        && let Some(first) = points.first().copied()
        && points.last() != Some(&first)
    {
        points.push(first);
    }
    (points, cut)
}

/// Whether the edge from `a` to `b` (in an item's own box) is drawn: not of no length.
fn drawn(a: (f64, f64), b: (f64, f64)) -> bool {
    (b.0 - a.0).abs() >= 1e-9 || (b.1 - a.1).abs() >= 1e-9
}

/// Straight lines along `points` (in the item's own box), turned with it, the start's head on
/// the first edge drawn and the end's on the last.
#[expect(clippy::too_many_arguments, reason = "one edge's look, place and heads, and where it goes")]
fn edges(
    points: &[(f64, f64)],
    place: &Placed,
    id: Option<String>,
    color: Rgba,
    width: f64,
    dash: Option<crate::symbology::Dash>,
    (start_head, end_head): (bool, bool),
    target: &mut ProjectLayout,
    tally: &mut Tally,
) {
    let name = name_or(id, "Line");
    // The heads go on the first and last edges drawn (an edge of no length isn't).
    let first = points.windows(2).position(|w| drawn(w[0], w[1]));
    let last = points.windows(2).rposition(|w| drawn(w[0], w[1]));
    for (i, pair) in points.windows(2).enumerate() {
        if target.layout.elements.len() >= MAX_ELEMENTS {
            // This edge and those after it that would be drawn.
            tally.over += points.windows(2).skip(i).filter(|w| drawn(w[0], w[1])).count();
            return;
        }
        let [(u0, v0), (u1, v1)] = pair else { continue };
        if !drawn((*u0, *v0), (*u1, *v1)) {
            continue;
        }
        let ((x0, y0), (x1, y1)) = (place.at(*u0, *v0), place.at(*u1, *v1));
        let (dx, dy) = (x1 - x0, y1 - y0);
        let flat = dy.abs() < 1e-6 * dx.abs().max(1.0) || dy.abs() < 1e-3;
        let upright = dx.abs() < 1e-3;
        // The line's own way across its box, and whether this edge runs against it.
        let (dir, against) = if flat {
            (LineDir::Horizontal, dx < 0.0)
        } else if upright {
            (LineDir::Vertical, dy < 0.0)
        } else if (dx > 0.0) == (dy > 0.0) {
            (LineDir::Falling, dx < 0.0)
        } else {
            (LineDir::Rising, dx < 0.0)
        };
        let (start, end) = (start_head && Some(i) == first, end_head && Some(i) == last);
        let (start, end) = if against { (end, start) } else { (start, end) };
        let head = match (start, end) {
            (true, true) => LineHead::Both,
            (true, false) => LineHead::Start,
            (false, true) => LineHead::End,
            (false, false) => LineHead::None,
        };
        // A box at least as thick as the line, so a flat or upright one has room.
        let thick = (width / crate::layout::PT_PER_MM).max(crate::layout::MIN_ELEMENT_MM);
        let (bx, bw) = if upright { (x0 - thick / 2.0, thick) } else { (x0.min(x1), dx.abs()) };
        let (by, bh) = if flat { (y0 - thick / 2.0, thick) } else { (y0.min(y1), dy.abs()) };
        // A side under what an element holds is widened to it when added: said.
        tally.thin_edges += usize::from(bw < crate::layout::MIN_ELEMENT_MM || bh < crate::layout::MIN_ELEMENT_MM);
        // A hairline (width 0) is drawn thinnest, as QGIS draws one a pixel wide.
        let width = width.max(0.1);
        target.layout.add(name.clone(), (bx, by, bw, bh), ElementKind::Line { color, width, dir, head, dash, points: Vec::new() });
    }
}

impl Tally {
    pub(super) fn say(&self, report: &mut Report) {
        let skipped = [
            (self.unlinked, "scale bars, north arrows and legends whose map isn't on their page, or is left out"),
            (self.legends_past, &format!("legends past the {} layer names an import's legends keep", legend::MAX_LEGEND_NAMES)),
            (self.legend_groups, "legends' groups, their layers listed on their own"),
            (self.legend_class_labels, "legends' own labels for their layers' classes, showing the layers'"),
            (self.legend_hidden, "legends listing layers the map hides, which a RustGIS legend leaves out"),
            (
                self.legend_cut,
                &format!(
                    "legends' lists of layers past the {} a legend keeps, or past the entries an import reads, cut there",
                    crate::layout::MAX_LEGEND_EXCLUDED
                ),
            ),
            (self.overviews_unlinked, "map overviews of their own map, or of a map not on their page or left out"),
            (self.overviews_off, "map overviews and grids switched off"),
            (self.overviews_twice, "map overviews of a map their map item already outlines (kept once)"),
            (self.overviews_past, &format!("map overviews past the {} a frame outlines", crate::layout::MAX_EXTENT_INDICATORS)),
            (self.bar_subdivisions, "scale bars' subdivisions"),
            (self.table_cells, "attribute tables' background colours and cell styles"),
            (self.html, "HTML frames"),
            (self.markers, "marker items"),
            (self.svg, "SVG pictures (RustGIS's pictures are PNG or JPEG)"),
            (self.no_picture, "pictures that name no file"),
            (self.unplaced, "items whose place or shape doesn't read"),
            (self.no_pages, "layouts with no page that reads, given an A4 page"),
            (self.pages_left, &format!("pages past the first {MAX_PAGES} of a layout, or whose size doesn't read")),
            (self.off_pages, "items on those pages"),
            (self.over, &format!("elements past the {MAX_ELEMENTS} a layout keeps")),
            (
                self.titles_left,
                &format!(
                    "labels showing the project's title past the {} MiB of titles and layout names an import writes out, left without it",
                    MAX_TITLE_TEXT >> 20
                ),
            ),
            (
                self.names_left,
                &format!(
                    "layout names past the {} MiB of titles and layout names an import writes out, left out of their labels",
                    MAX_TITLE_TEXT >> 20
                ),
            ),
        ];
        // Tables left out, their frames' rows and their columns: what they list of their layers'
        // data, said with its code.
        let lost = [
            (
                self.tables_mapless,
                LossCode::DroppedFeature,
                "attribute tables on a page without a map (a RustGIS table lists a layer of a map frame's map)",
            ),
            (self.table_sources, LossCode::DroppedFeature, "attribute tables of the atlas's feature or of a relation's children"),
            (self.table_layers, LossCode::DroppedFeature, "attribute tables of a layer that didn't come in"),
            (self.table_empty, LossCode::DroppedFeature, "attribute tables showing no column"),
            (
                self.tables_past,
                LossCode::DroppedFeature,
                &format!("attribute tables past the {} columns an import's tables keep", table::MAX_TABLE_FIELDS),
            ),
            (self.table_frames, LossCode::DroppedFeature, "attribute tables' frames past their first, their rows left out"),
            (
                self.table_grow,
                LossCode::DroppedFeature,
                "attribute tables adding frames as their rows need them, showing what their first frame holds",
            ),
            (self.table_rows, LossCode::DroppedFeature, "attribute tables' rows past the 500 RustGIS's table lists"),
            (
                self.pages_past,
                LossCode::DroppedOverLimit,
                &format!("pages past the {MAX_LAYOUTS} layouts an import makes (a page a layout)"),
            ),
            (
                self.table_columns,
                LossCode::DroppedColumn,
                &format!(
                    "attribute tables' columns past the first {}, naming nothing, or longer than a field's name",
                    table::MAX_TABLE_COLUMNS
                ),
            ),
        ];
        for (n, code, what) in lost {
            if n > 0 {
                report.lost("", NoteKind::Skipped, code, format!("its print layouts' {what} ({n})"));
            }
        }
        if self.arrow_lines > 0 {
            report.lost(
                "",
                NoteKind::Approximated,
                LossCode::ApproximatedArrowLine,
                format!(
                    "its print layouts' lines with an arrow line, drawn as one line in their top layer's colour, width and dashes (an arrow as wide as its body), without heads, outline, offset, markers or the layers under it ({})",
                    self.arrow_lines
                ),
            );
        }
        if self.faded_lines > 0 {
            report.lost(
                "",
                NoteKind::Approximated,
                LossCode::ApproximatedQgisImport,
                format!("its print layouts' lines with an interpolated line, drawn as one line in their top layer's colour, an interpolated one's halfway along it ({})", self.faded_lines),
            );
        }
        for (n, what) in skipped {
            if n > 0 {
                report.skipped("", format!("its print layouts' {what} ({n})"));
            }
        }
        if self.other > 0 {
            let kinds = if self.other_kinds.is_empty() { String::new() } else { format!(": types {}", self.other_kinds.join(", ")) };
            report.skipped("", format!("its print layouts' items of other kinds ({}{kinds})", self.other));
        }
        if !self.bad_picture.is_empty() {
            let first =
                if self.bad_pictures > self.bad_picture.len() { format!("the first {}: ", self.bad_picture.len()) } else { String::new() };
            report.skipped(
                "",
                format!("its print layouts' pictures that can't be read ({}; {first}{})", self.bad_pictures, self.bad_picture.join("; ")),
            );
        }
        let approximated = [
            (self.renamed, "items whose id another element's name had, numbered"),
            (self.groups, "item groups, their items kept on their own"),
            (self.north_arrows, "north arrows (pictures turned with a map), drawn as RustGIS's arrow"),
            (self.true_north, "north arrows to true north or offset from the map's, pointing to the map's north"),
            (self.overview_fills, "map overviews' fills, drawn as their outlines"),
            (self.overview_ways, "map overviews inverted, centring their map, blended or dashed, drawn as plain outlines"),
            (
                self.bar_symbols,
                "scale bars drawn with symbols of several layers, patterned, dashed, outlined or of another kind, in a plain colour",
            ),
            (self.papers, "pages whose fill has several layers, a pattern, an outline or is of another kind, drawn as a plain colour"),
            (self.legend_text_sizes, "legends' text sizes outside 4 to 100 pt, drawn at the nearest"),
            (self.table_names, "attribute tables of one of two layers of a name, listing the first"),
            (self.table_rows_raised, "attribute tables showing no row, showing one"),
            (self.table_headings, "attribute tables' columns headed in words of their own, headed by their fields' names"),
            (self.table_sorts, "attribute tables sorted by several columns, by the first alone"),
            (self.table_text_sizes, "attribute tables' text sizes outside 4 to 100 pt, drawn at the nearest"),
            (
                self.table_styles,
                "attribute tables' text bold, italic, buffered or in a font of its own, or headers in a size or colour of their own, drawn in RustGIS's",
            ),
            (self.table_grid, "attribute tables' grid lines, drawn as RustGIS's banded rows"),
            (
                self.table_layout,
                "attribute tables' column widths, alignment, margins, wrapping or what they show when empty, as RustGIS draws a table",
            ),
            (
                self.table_filters,
                "attribute tables filtered by an expression, their map's view, the atlas's feature or to unique rows, listing all their layer's features",
            ),
            (self.table_no_text, "attribute tables whose text format doesn't read, drawn at 10 pt in black"),
            (
                self.legend_styles,
                "legends' title, group and layer texts in sizes, faces or fonts of their own, in RustGIS's proportion to their rows",
            ),
            (self.legend_columns, &format!("legends' columns brought within RustGIS's (1 to {})", crate::layout::MAX_LEGEND_COLUMNS)),
            (self.legend_patches, "legends' symbol sizes brought within RustGIS's"),
            (
                self.legend_layout,
                "legends' spacing, alignment, wrapping, symbol size limits, even columns or atlas filter, as RustGIS draws a legend",
            ),
            (
                self.legend_other,
                "legends of layers drawn by categories, some with one for all other values and some without, showing that row for all",
            ),
            (self.legend_split, "legends in several columns keeping each layer whole, their columns evened, a layer split between them"),
            (
                self.legend_rows,
                "legends giving a layer rows of its own (classes left out or reordered), a text by an expression, a symbol size or a split, as RustGIS lists a layer",
            ),
            (self.legend_names, "legends listing one of two layers of a name, which RustGIS's legend lists both of"),
            (
                self.legend_long,
                &format!("legends' titles and layer labels longer than {} characters, cut there", crate::layout::MAX_LEGEND_LABEL_CHARS),
            ),
            (self.legend_labels_dropped, "legends' own names for a layer sharing its name with another they name, the first kept"),
            (self.legend_far, "legends of a map not on their page (or not read), showing their page's first map"),
            (self.legend_sized, "legends sized to their content that QGIS hasn't sized yet, given room for a row a layer"),
            (self.bar_text_styles, "scale bars' text bold, italic, underlined, buffered or shadowed, drawn plain"),
            (self.numeric_formats, "numeric scale bars, printing the scale in RustGIS's format (1:25,000)"),
            (self.numeric_sizes, "numeric scale bars' text sizes outside 1 to 400 pt, drawn at the nearest"),
            (self.numeric_other, "numeric scale bars of a map other than their layout's first, printing the first's scale"),
            (self.bar_styles, "scale bars of a double box, hollow, ticks down or across, or another style, in RustGIS's nearest"),
            (self.bar_colors, "scale bars whose lines, labels and dark divisions differ in colour, drawn in one"),
            (
                self.bar_units,
                "scale bars in map units, degrees, yards, nautical miles, centimetres or millimetres, in RustGIS's choice of units",
            ),
            (
                self.bar_divisions,
                &format!(
                    "scale bars' divisions brought within RustGIS's (1 to {}, {} before zero)",
                    crate::layout::MAX_SCALE_DIVISIONS,
                    crate::layout::MAX_SCALE_BEFORE_ZERO
                ),
            ),
            (self.bar_values, "scale bars' division values, chosen anew to fit their box"),
            (
                self.bar_left_split,
                "scale bars' divisions before zero, drawn each a whole division where QGIS splits one division into them",
            ),
            (
                self.bar_layout,
                "scale bars' heights, line widths, spacing, alignment in their box or labels over their divisions' middles, as RustGIS draws them",
            ),
            (self.bar_text_sizes, "scale bars' text sizes outside 4 to 100 pt, drawn at the nearest"),
            (self.map_backgrounds, "map items' background colours, drawn as the map's own"),
            (self.locked_layers, "map items showing a set of layers or a map theme of their own, showing the map's layers"),
            (self.turned_items, "turned maps, drawn upright"),
            (self.blended, "items' blending modes, drawn normally"),
            (self.translucent, "translucent maps, drawn opaque"),
            (self.data_defined, "items with settings set by expressions, drawn as set"),
            (self.not_exported, "items left out of exports, kept hidden"),
            (self.expressions, "label expressions with no RustGIS counterpart, kept as written"),
            (self.project_title, "labels showing the project's title, which show the name of the map the import makes"),
            (self.html_labels, "labels in HTML, as their plain text"),
            (self.justified, "justified labels, aligned left"),
            (self.polygon_fills, "filled polygons and triangles, drawn as their outlines"),
            (self.joined_lines, "lines and polygons of several edges, drawn as straight lines that don't join"),
            (self.pixels, "item positions in pixels, read at the layout's print resolution"),
            (self.oversized, "items larger than 5 m a side, cut to it"),
            (self.own_crs, "map items in a coordinate system of their own, showing their extent in the map's"),
            (
                self.turned_backgrounds,
                "turned labels with a background, whose margins differ across and down, the background reaching the smaller past them",
            ),
            (self.cut_lines, &format!("lines and polygons of more than {MAX_NODES} vertices, cut there (a polygon left open)")),
            (self.cut_texts, &format!("labels longer than {MAX_TEXT} characters, cut there")),
            (self.tiny, &format!("items less than {} mm across or down, widened to it", crate::layout::MIN_ELEMENT_MM)),
            (
                self.tiny_text,
                &format!(
                    "labels whose margins leave their text less than {} mm across or down, its box widened to it",
                    crate::layout::MIN_ELEMENT_MM
                ),
            ),
            (
                self.thin_edges,
                &format!("edges of lines and polygons less than {} mm across or down, widened to it", crate::layout::MIN_ELEMENT_MM),
            ),
            (
                self.cut_names,
                &format!(
                    "layout names longer than {MAX_LAYOUT_NAME} characters (a later page's with its number) and item ids longer than {MAX_ELEMENT_NAME}, cut to fit"
                ),
            ),
            (self.date_formats, "dates in a format of their own, in RustGIS's"),
            (
                self.formats,
                "label expressions printing a date, a time, the map's scale or the map's coordinate system (its name, nothing on a page without a map), in RustGIS's format",
            ),
            (self.font_sizes, "labels in QGIS 3's older style whose font size doesn't read, drawn at 10 pt"),
            (self.label_sizes, "label sizes outside 1 to 400 pt, drawn at the nearest"),
            (
                self.braces,
                "pieces of labels' text, layout names and project titles with braces, written as parentheses (a brace starts a RustGIS token)",
            ),
        ];
        for (n, what) in approximated {
            if n > 0 {
                report.approximated("", format!("its print layouts' {what} ({n})"));
            }
        }
        // What their symbols and sizes noted, as theirs.
        report.merge_as("print layouts", &self.notes);
        self.grid.say(report);
        self.atlas.say(report);
        if self.unread_texts > 0 {
            report.skipped("", format!("its print layouts' labels' {} ({})", self.unread_text.join(", "), self.unread_texts));
        }
    }
}

/// A number attribute.
fn num(n: Node, k: &str) -> Option<f64> {
    n.attribute(k).and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| v.is_finite())
}

/// `x,y,unit` (a position or a size) in millimetres.
fn pair(s: &str, dpi: f64) -> Option<(f64, f64)> {
    let mut parts = s.split(',').map(str::trim);
    let (x, y, unit) = (parts.next()?.parse::<f64>().ok()?, parts.next()?.parse::<f64>().ok()?, parts.next().unwrap_or("mm"));
    let k = unit_mm(unit, dpi)?;
    let (x, y) = (x * k, y * k);
    (x.is_finite() && y.is_finite() && x.abs() <= 1e6 && y.abs() <= 1e6).then_some((x, y))
}

/// `value,unit` (a measurement) in millimetres.
fn length(s: &str, dpi: f64) -> Option<f64> {
    let mut parts = s.split(',').map(str::trim);
    let (v, unit) = (parts.next()?.parse::<f64>().ok()?, parts.next().unwrap_or("mm"));
    let v = v * unit_mm(unit, dpi)?;
    (v.is_finite() && v.abs() <= 1e6).then_some(v)
}

/// Millimetres in one of QGIS's layout units.
fn unit_mm(unit: &str, dpi: f64) -> Option<f64> {
    Some(match unit {
        "mm" => 1.0,
        "cm" => 10.0,
        "m" => 1000.0,
        "in" => 25.4,
        "ft" => 304.8,
        "pt" => 25.4 / 72.0,
        "pi" => 25.4 / 6.0,
        "px" => 25.4 / dpi,
        _ => return None,
    })
}

/// The width an overview's hairline outline is drawn at, for tests.
#[cfg(test)]
pub(super) fn surround_hairline() -> f64 {
    surround::HAIRLINE_PT
}

/// The layer names all of an import's legends keep, for tests.
#[cfg(test)]
pub(super) fn legend_names_limit() -> usize {
    legend::MAX_LEGEND_NAMES
}
