//! KML and KMZ: placemarks with their names, descriptions, extended data, folders and styles.
//!
//! A document becomes one layer per kind of geometry it holds (points, lines, polygons). Each
//! feature keeps its folder path and the id of its style; the styles (line and fill colours,
//! widths, icon colours) are returned beside the layer so the map can draw them. Ground overlays
//! (georeferenced images) are counted in a note, not drawn.
//!
//! The file is hostile: no DTD is read (so no entity expansion), the node count is capped, nesting
//! is bounded, and a malformed placemark is skipped and counted.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};

use roxmltree::{Node, ParsingOptions};
use rustgis_geom::Coord;

use crate::xml::{LeftOut, Losses, LossesByLayer, count_elements, left_out_list};

mod stream;
use crate::{DataError, Dataset, Field, FieldType, Geometry, GeometryType, ReadReport, Result, Value};
pub use stream::{FileRead, Stamp, read_file, read_layers, reads_from_file, with_reads_from_file_above};

/// Most extended-data columns (distinct names) a document gets.
const MAX_KEYS: usize = 256;
/// Deepest nesting of folders and multi-geometries followed.
const MAX_DEPTH: usize = 64;

/// The elements of a placemark, and of a `gx:Track`, that say something of the place and aren't
/// read. How Google Earth shows it (`visibility`, `open`, `LookAt`, `Camera`, `Region`) isn't
/// among them: it says nothing of the place itself.
const PLACEMARK_DETAILS: [&str; 10] =
    ["TimeStamp", "TimeSpan", "address", "AddressDetails", "phoneNumber", "Snippet", "snippet", "link", "author", "Metadata"];
const TRACK_DETAILS: [&str; 3] = ["when", "angles", "ExtendedData"];

/// Whether text holds anything but spaces.
fn filled(text: Option<&str>) -> bool {
    text.is_some_and(|t| !t.trim().is_empty())
}

/// Whether an element holds anything: text, or the address of a link. Some programs write an
/// empty `Snippet` on every placemark.
fn holds_something(n: &Node) -> bool {
    filled(n.attribute("href")) || n.descendants().any(|t| t.is_text() && filled(t.text()))
}

/// Whether a `NetworkLink` names a file: its `Link` (`Url` before KML 2.2) has an `href` with
/// text of its own. Only the children of each are looked at: an icon in its style is another
/// address, and elements nested in one another are then read once, however deep a file nests
/// them.
fn names_a_file(link: &Node) -> bool {
    link.children()
        .filter(|l| l.is_element() && matches!(local(l), "Link" | "Url"))
        .flat_map(|l| l.children())
        .filter(|h| h.is_element() && local(h) == "href")
        .any(|h| h.children().any(|t| t.is_text() && filled(t.text())))
}

/// How a KML style draws: colours as RGBA.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Style {
    /// The line (and polygon outline) colour.
    pub stroke: Option<[u8; 4]>,
    pub width: Option<f32>,
    /// The polygon fill; `None` when the style says not to fill.
    pub fill: Option<[u8; 4]>,
    /// Whether polygons are filled (`<fill>0</fill>` or `<fill>false</fill>` turns it off).
    pub filled: bool,
    /// Whether polygons are outlined (`<outline>0</outline>` or `<outline>false</outline>` turns it off).
    pub outlined: bool,
    /// The point icon's colour tint.
    pub icon: Option<[u8; 4]>,
    pub scale: Option<f32>,
}

/// A layer read from a KML document: its features, what was skipped, and the styles its features'
/// `style` field names.
pub struct Layer {
    pub dataset: Dataset,
    pub report: ReadReport,
    pub styles: Vec<(String, Style)>,
}

/// Reads a KML document, or the main document of a KMZ (`doc.kml`, else the first `.kml` in it).
pub fn read(file_name: &str, bytes: &[u8]) -> Result<Vec<Layer>> {
    let path = std::path::Path::new(file_name);
    let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("layer").to_string();
    let text_bytes = document(file_name, bytes)?;
    let text = std::str::from_utf8(&text_bytes).map_err(|_| DataError::Format(format!("{file_name} is not UTF-8 text")))?;
    let text = text.trim_start_matches('\u{feff}');
    let opts = ParsingOptions { allow_dtd: false, nodes_limit: crate::io::XML_NODES, ..ParsingOptions::default() };
    let doc = crate::xml::parse(text, opts).map_err(|e| DataError::Format(format!("{file_name}: {e}")))?;
    let mut r = Reader::new();
    r.collect_styles(doc.root());
    r.walk(doc.root(), &schema_strings(doc.root()), &mut Vec::new(), 0);
    r.collect_fields(doc.root());
    let links = r.network_links;
    let models = r.skipped_models;
    crate::progress::check()?;
    let layers = r.layers(&name)?;
    if layers.is_empty() && (links > 0 || models > 0) {
        return Err(DataError::Format(format!("{file_name}: nothing to draw: {}", nothing_to_draw_said(models, links))));
    }
    Ok(layers)
}

/// The KML document of a `.kml` or `.kmz`'s bytes: the bytes themselves, or the KMZ's inflated.
fn document<'a>(file_name: &str, bytes: &'a [u8]) -> Result<std::borrow::Cow<'a, [u8]>> {
    let path = std::path::Path::new(file_name);
    let is_kmz =
        path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("kmz")) || bytes.starts_with(b"PK\x03\x04");
    if !is_kmz {
        return Ok(bytes.into());
    }
    // Inflated within the size every computer reads (a KML or KMZ is read as it is added, on
    // the UI thread in the desktop app, so it stays there, #2408).
    let budget = usize::try_from(crate::io::BYTES_FLOOR).unwrap_or(usize::MAX);
    let mut entries =
        crate::zip::read_matching_within_kind(bytes, |n| n.to_ascii_lowercase().ends_with(".kml"), budget).map_err(|e| match e {
            // A document larger than the archive says is read from its file, whatever its size.
            crate::zip::ReadWithinError::Budget(m) => {
                DataError::Format(format!("{file_name}: {m}; extract its .kml document from the archive and open that"))
            }
            crate::zip::ReadWithinError::Other(m) => DataError::Format(format!("{file_name}: {m}")),
        })?;
    // doc.kml by convention, else the shallowest .kml.
    entries.sort_by_key(|(n, _)| (!n.eq_ignore_ascii_case("doc.kml"), n.matches('/').count(), n.clone()));
    entries
        .into_iter()
        .next()
        .map(|(_, b)| b.into())
        .ok_or_else(|| DataError::Format(format!("{file_name}: no .kml document in the archive")))
}

/// What is said of a document's `count` links to other KML files, which aren't followed.
fn links_said(count: usize) -> String {
    let (what, verb) = if count == 1 {
        ("link to another KML file (NetworkLink) was left out; the file it names", "isn't")
    } else {
        ("links to other KML files (NetworkLink) were left out; the files they name", "aren't")
    };
    format!("{count} {what} {verb} read")
}

/// What is said of skipped placemarks that hold a model RustGIS doesn't read.
fn models_said(count: usize) -> String {
    if count == 1 {
        "1 placemark is a 3D model, which RustGIS doesn't read".into()
    } else {
        format!("{count} placemarks are 3D models, which RustGIS doesn't read")
    }
}

/// What is said when a KML or KMZ has no placemark geometry RustGIS draws.
fn nothing_to_draw_said(models: usize, links: usize) -> String {
    match (models, links) {
        (0, links) => links_said(links),
        (models, 0) => models_said(models),
        (models, links) => format!("{}; {}", models_said(models), links_said(links)),
    }
}

/// What is said of skipped placemarks in a file that also has something to draw.
fn skipped_placemarks_said(name: &str, skipped: usize, models: usize) -> String {
    if skipped == models {
        return format!("{name}: {}", models_said(models));
    }
    let mut said = format!("{name}: {skipped} placemarks without a geometry RustGIS draws were skipped");
    if models > 0 {
        let model_count = if models == 1 { "1 of them is a 3D model".to_string() } else { format!("{models} of them are 3D models") };
        said.push_str(&format!("; {model_count}, which RustGIS doesn't read"));
    }
    said
}

/// The loss of the links a document with nothing else to read as a layer leaves unread, for a
/// caller that adds its ground overlays: [`read`] has no layer to say it with.
pub fn network_links_note(file_name: &str, bytes: &[u8]) -> Option<crate::loss::Note> {
    overlay_notes(file_name, bytes).into_iter().find(|note| note.loss == Some(crate::loss::LossCode::DroppedElement))
}

/// Losses to report when only ground overlays can be drawn, with no vector layer to carry them.
pub fn overlay_notes(file_name: &str, bytes: &[u8]) -> Vec<crate::loss::Note> {
    let Some(reader) = overlay_reader(file_name, bytes) else { return Vec::new() };
    let mut notes = Vec::new();
    if reader.network_links > 0 {
        notes.push(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedElement,
            format!("{file_name}: {}", links_said(reader.network_links)),
        ));
    }
    if reader.skipped_models > 0 {
        notes.push(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedFeature,
            format!("{file_name}: {}", models_said(reader.skipped_models)),
        ));
    }
    notes
}

fn overlay_reader(file_name: &str, bytes: &[u8]) -> Option<Reader> {
    let text = document(file_name, bytes).ok()?;
    let opts = ParsingOptions { allow_dtd: false, nodes_limit: crate::io::XML_NODES, ..ParsingOptions::default() };
    let doc = crate::xml::parse(std::str::from_utf8(&text).ok()?.trim_start_matches('\u{feff}'), opts).ok()?;
    // Counted by the walk [`read`] makes, so a link it passes over isn't counted here either.
    let mut reader = Reader::new();
    reader.walk(doc.root(), &schema_strings(doc.root()), &mut Vec::new(), 0);
    Some(reader)
}

/// A ground overlay: a picture laid over a longitude/latitude box.
#[derive(Clone, Debug, PartialEq)]
pub struct GroundOverlay {
    pub name: String,
    /// The picture's address, as the document gives it (a path inside a KMZ, a file beside the
    /// KML, or a web address).
    pub href: String,
    /// West, south, east, north.
    pub bbox: [f64; 4],
    /// Degrees counter-clockwise about the box's centre.
    pub rotation: f64,
}

/// A document's ground overlays: those it lays out (with a KMZ's pictures; other documents name
/// theirs by `href` only), how many can't be drawn (a `gx:LatLonQuad`, no picture, a bad box), and
/// how many of a KMZ's are left out because their pictures' copies would pass the archive's budget.
pub type Overlays = (Vec<(GroundOverlay, Option<Vec<u8>>)>, usize, usize);

/// The ground overlays a document lays out ([`Overlays`]).
pub fn ground_overlays(file_name: &str, bytes: &[u8]) -> Result<Overlays> {
    // As [`read`] inflates it: within the size every computer reads.
    ground_overlays_within(file_name, bytes, usize::try_from(crate::io::BYTES_FLOOR).unwrap_or(usize::MAX))
}

/// [`ground_overlays`] with a KMZ expanded, and its pictures copied, within `budget` bytes.
fn ground_overlays_within(file_name: &str, bytes: &[u8], budget: usize) -> Result<Overlays> {
    let is_kmz = std::path::Path::new(file_name).extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("kmz"))
        || bytes.starts_with(b"PK\x03\x04");
    let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
    let owned;
    let (doc_bytes, doc_dir): (&[u8], String) = if is_kmz {
        entries = crate::zip::read_matching_within(bytes, |_| true, budget).map_err(|e| DataError::Format(format!("{file_name}: {e}")))?;
        let mut docs: Vec<&(String, Vec<u8>)> = entries.iter().filter(|(n, _)| n.to_ascii_lowercase().ends_with(".kml")).collect();
        docs.sort_by_key(|(n, _)| (!n.eq_ignore_ascii_case("doc.kml"), n.matches('/').count(), n.clone()));
        let (n, b) = docs.first().ok_or_else(|| DataError::Format(format!("{file_name}: no .kml document in the archive")))?;
        owned = b.clone();
        (&owned, n.rsplit_once('/').map(|(d, _)| format!("{d}/")).unwrap_or_default())
    } else {
        (bytes, String::new())
    };
    let text = std::str::from_utf8(doc_bytes).map_err(|_| DataError::Format(format!("{file_name} is not UTF-8 text")))?;
    let opts = ParsingOptions { allow_dtd: false, nodes_limit: crate::io::XML_NODES, ..ParsingOptions::default() };
    let doc = crate::xml::parse(text.trim_start_matches('\u{feff}'), opts).map_err(|e| DataError::Format(format!("{file_name}: {e}")))?;
    let mut out = Vec::new();
    let mut undrawn = 0usize;
    // The pictures handed back are copies, one for each overlay naming one: together within the
    // budget the archive was expanded within, less the archive and the document's copy (held
    // while they are copied), so many overlays of one large picture aren't many copies of it. Past that an
    // overlay is left out, and counted.
    let held: usize = entries.iter().map(|(_, b)| b.len()).sum::<usize>() + if is_kmz { doc_bytes.len() } else { 0 };
    let mut pictures_left = budget.saturating_sub(held);
    let mut over_budget = 0usize;
    let all = doc.descendants().filter(|n| n.is_element() && local(n) == "GroundOverlay").count();
    // Past the first ones, overlays are counted as not drawn.
    undrawn += all.saturating_sub(MAX_OVERLAYS);
    for g in doc.descendants().filter(|n| n.is_element() && local(n) == "GroundOverlay").take(MAX_OVERLAYS) {
        let Some(overlay) = overlay_of(&g) else {
            undrawn += 1;
            continue;
        };
        let href = &overlay.href;
        // A KMZ's picture, by its path relative to the document.
        let found = is_kmz.then(|| {
            let want = format!("{doc_dir}{}", href.trim_start_matches("./"));
            entries
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(&want) || n.eq_ignore_ascii_case(href.trim_start_matches("./")))
                .map(|(_, b)| b)
        });
        if let Some(Some(b)) = found {
            let Some(left) = pictures_left.checked_sub(b.len()) else {
                over_budget += 1;
                continue;
            };
            pictures_left = left;
        }
        let picture = found.map(|b| b.cloned());
        out.push((overlay, picture.flatten()));
    }
    Ok((out, undrawn, over_budget))
}

/// The most ground overlays a document lays out; past them, they are counted as not drawn.
const MAX_OVERLAYS: usize = 256;

/// A ground overlay as it is laid out, or `None` when it can't be drawn: no picture, or no box
/// (`LatLonBox`) within longitude and latitude.
fn overlay_of(g: &Node) -> Option<GroundOverlay> {
    let href = g.descendants().find(|n| n.is_element() && local(n) == "Icon").and_then(|i| child_text(&i, "href"))?;
    let b = g.descendants().find(|n| n.is_element() && local(n) == "LatLonBox")?;
    let v = |k: &str| child_text(&b, k).and_then(|t| t.trim().parse::<f64>().ok()).filter(|x| x.is_finite());
    let (n, s, e, w) = (v("north")?, v("south")?, v("east")?, v("west")?);
    let rotation = v("rotation").unwrap_or(0.0);
    let inside = w < e
        && s < n
        && (-180.0..=180.0).contains(&w)
        && (-180.0..=180.0).contains(&e)
        && (-90.0..=90.0).contains(&s)
        && (-90.0..=90.0).contains(&n);
    let name = child_text(g, "name").unwrap_or_else(|| "Ground overlay".into());
    inside.then_some(GroundOverlay { name, href, bbox: [w, s, e, n], rotation })
}

/// One placemark, before it's put in a layer.
struct Row {
    geometry: Geometry,
    id: Option<String>,
    name: Option<String>,
    description: Option<String>,
    folder: String,
    style: Option<String>,
    data: Vec<(String, String)>,
    heights: Option<Box<Heights>>,
}

struct Reader {
    styles: HashMap<String, Style>,
    /// StyleMap id → the style its "normal" pair names.
    maps: HashMap<String, String>,
    /// Inline styles, given keys `#inline-1`, `#inline-2`… (equal ones share one; no document id
    /// holds a `#`, so they can't clash).
    inline: HashMap<String, usize>,
    rows: Vec<Row>,
    /// Extended data keys, in the order first seen.
    keys: Vec<String>,
    /// Explicit string keys from retained points, lines and polygons, each bounded by MAX_KEYS.
    string_keys: [HashSet<String>; 3],
    /// Names of `Data` without a `value`, which declare a column, each once.
    declared: Vec<String>,
    /// What was lost, by the layers ([`BITS`]) it was lost to.
    lost: LossesByLayer<KmlLosses>,
    /// Links to other KML files, which aren't opened.
    network_links: usize,
    /// Placemark rows skipped whole because they hold an unsupported `<Model>`.
    skipped_models: usize,
    /// About the bytes it keeps besides its rows, counted as they are added: the styles, the style
    /// maps, the inline styles' descriptions and the extended data keys (each perhaps again among
    /// a kind's string keys). A document read from its file keeps them within the budget with it.
    held: usize,
}

/// About the bytes a string kept in a map or a list takes, with its entry.
fn kept_bytes(text: &str) -> usize {
    text.len().saturating_add(size_of::<String>()).saturating_add(16)
}

/// The names of the fields the document's schemas declare, in order (empty ones left out).
fn schema_fields<'a>(root: Node<'a, '_>) -> impl Iterator<Item = &'a str> {
    let schemas = root.descendants().filter(|n| n.is_element() && local(n) == "Schema");
    let fields = schemas.flat_map(|s| s.children().filter(|f| f.is_element() && local(f) == "SimpleField"));
    fields.filter_map(|f| f.attribute("name")).filter(|n| !n.trim().is_empty())
}

/// The kinds of geometry a document's layers hold, in their order, with the word naming each.
const KINDS: [(GeometryType, &str); 3] =
    [(GeometryType::Point, "points"), (GeometryType::Polyline, "lines"), (GeometryType::Polygon, "polygons")];

/// The columns every layer has, in order: the id only when a placemark has one.
const FIXED: [&str; 5] = ["name", "description", "folder", "style", "id"];

/// Whether row `r`'s value for the extended data key `k` only repeats its fixed column `i`
/// ([`FIXED`]), or it has none.
fn repeats(r: &Row, i: usize, k: &str) -> bool {
    let fixed = match i {
        0 => r.name.as_deref(),
        1 => r.description.as_deref(),
        2 => Some(r.folder.as_str()),
        3 => r.style.as_deref(),
        _ => r.id.as_deref(),
    };
    r.data.iter().find(|(dk, _)| dk == k).is_none_or(|(_, v)| match fixed {
        Some(fixed) => v == fixed,
        // An explicit empty Data id differs from an absent source identifier.
        None => i != 4 && v.is_empty(),
    })
}

/// The columns of a document's layers: the fixed ones, then each extended data key's.
struct Columns {
    fields: Vec<Field>,
    fixed_fields: usize,
    /// Each extended data key's column, as (key, column name).
    keys: Vec<(String, String)>,
    renamed: Vec<(String, String)>,
}

/// Resolve an explicit XML Schema string type by namespace, independent of the chosen prefix.
/// KML's value element is already a schema string; the explicit annotation preserves an opaque
/// identifier through readers that would otherwise infer numbers from ExtendedData values.
fn explicit_string(n: &Node) -> bool {
    let Some(ty) = n.attribute(("http://www.w3.org/2001/XMLSchema-instance", "type")) else { return false };
    let (prefix, name) = ty.trim().split_once(':').map_or((None, ty.trim()), |(prefix, name)| (Some(prefix), name));
    name == "string" && n.lookup_namespace_uri(prefix) == Some("http://www.w3.org/2001/XMLSchema")
}

/// The (schema id, field name) pairs the file's own schemas declare `string`. A value is looked up by the
/// schema its SchemaData names; one found makes its column text for the whole layer it is in.
fn schema_strings<'a>(root: Node<'a, '_>) -> HashSet<(&'a str, &'a str)> {
    let mut strings = HashSet::new();
    for schema in root.descendants().filter(|n| local(n) == "Schema") {
        let Some(id) = schema.attribute("id") else { continue };
        // A type written with a prefix (`xs:string`) or spaces is the same type.
        let string = |n: &Node| n.attribute("type").map(str::trim).and_then(|t| t.rsplit(':').next()) == Some("string");
        for field in schema.children().filter(|n| local(n) == "SimpleField" && string(n)) {
            if let Some(name) = field.attribute("name") {
                strings.insert((id, name));
            }
        }
    }
    strings
}

fn local<'a>(n: &Node<'a, '_>) -> &'a str {
    n.tag_name().name()
}

fn child<'a, 'i>(n: &Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    n.children().find(|c| c.is_element() && local(c) == name)
}

/// The text and CDATA children joined, keeping description whitespace as data.
fn raw_text_of(n: &Node) -> String {
    n.children().filter(|c| c.is_text()).filter_map(|c| c.text()).collect()
}

/// The text of an element (its text and CDATA children joined), trimmed.
fn text_of(n: &Node) -> String {
    raw_text_of(n).trim().to_string()
}

/// The text of a field declared `string`, padding and all, without the line breaks and indentation an
/// indented file puts around it.
fn string_text(n: &Node) -> String {
    let raw = raw_text_of(n);
    let (start, end) = (raw.trim_start(), raw.trim_end());
    let lead = raw.len() - start.len();
    let trail = raw.len() - end.len();
    let broken = |edge: Option<&str>| edge.is_some_and(|s| s.contains('\n'));
    let from = if broken(raw.get(..lead)) { lead } else { 0 };
    let to = if broken(raw.get(end.len()..)) { raw.len() - trail } else { raw.len() };
    raw.get(from..to).unwrap_or_default().to_string()
}

fn data_text(n: &Node, key: &str) -> String {
    if key == "description" { raw_text_of(n) } else { text_of(n) }
}

fn child_text(n: &Node, name: &str) -> Option<String> {
    child(n, name).map(|c| text_of(&c)).filter(|t| !t.is_empty())
}

/// A KML colour, `aabbggrr` in hex, as RGBA.
fn color(s: &str) -> Option<[u8; 4]> {
    let s = s.trim().trim_start_matches('#');
    let v = u32::from_str_radix(s.get(..8)?, 16).ok()?;
    let [a, b, g, r] = v.to_be_bytes();
    Some([r, g, b, a])
}

fn style_of(n: &Node) -> Style {
    let mut s = Style { filled: true, outlined: true, ..Style::default() };
    if let Some(l) = child(n, "LineStyle") {
        s.stroke = child_text(&l, "color").and_then(|c| color(&c));
        s.width = child_text(&l, "width").and_then(|w| w.parse::<f32>().ok()).filter(|w| w.is_finite()).map(|w| w.clamp(0.0, 50.0));
    }
    if let Some(p) = child(n, "PolyStyle") {
        s.fill = child_text(&p, "color").and_then(|c| color(&c));
        // `xsd:boolean`s, which a file may write `0` or `false`.
        let off = |f: String| matches!(f.as_str(), "0" | "false");
        s.filled = !child_text(&p, "fill").is_some_and(off);
        s.outlined = !child_text(&p, "outline").is_some_and(off);
    }
    if let Some(i) = child(n, "IconStyle") {
        s.icon = child_text(&i, "color").and_then(|c| color(&c));
        s.scale = child_text(&i, "scale").and_then(|w| w.parse::<f32>().ok()).filter(|w| w.is_finite()).map(|w| w.clamp(0.1, 10.0));
    }
    s
}

#[derive(Clone, Copy, Default)]
struct HeightCounts {
    absolute: usize,
    relative: usize,
    clamped: usize,
    rejected: usize,
    infinite: usize,
}

impl HeightCounts {
    fn add(&mut self, other: Self) {
        self.absolute += other.absolute;
        self.relative += other.relative;
        self.clamped += other.clamped;
        self.rejected += other.rejected;
        self.infinite += other.infinite;
    }

    fn add_feature(&mut self, mut feature: Self) {
        feature.infinite = usize::from(feature.infinite > 0);
        self.add(feature);
    }

    fn record(self, ds: &mut Dataset) -> Vec<crate::loss::Note> {
        let mut notes = crate::loss::Notes::new();
        if self.absolute + self.relative + self.clamped > 0 {
            let vertical = if self.clamped == 0 && self.relative == 0 {
                crate::crs_block::CrsBlock::of_epsg(5773)
            } else {
                Some(crate::crs_block::CrsBlock::unknown())
            };
            ds.record_vertical(vertical);
        }
        if self.absolute > 0 && (self.clamped > 0 || self.relative > 0) {
            let what = if self.absolute == 1 { "altitude lost its" } else { "altitudes lost their" };
            notes.push(crate::loss::Note::loss(
                crate::loss::LossCode::DroppedVerticalCrs,
                format!("{}: {} absolute {what} EGM96 reference in a layer with mixed altitude modes", ds.name, self.absolute),
            ));
        }
        if self.relative > 0 {
            let what = if self.relative == 1 { "altitude is" } else { "altitudes are" };
            notes.push(crate::loss::Note::plain(format!("{}: {} {what} relative to the ground or sea floor", ds.name, self.relative)));
        }
        if self.rejected > 0 {
            ds.zm_dropped = true;
            let what = if self.rejected == 1 { "altitude was" } else { "altitudes were" };
            notes.push(crate::loss::Note::loss(
                crate::loss::LossCode::DroppedZm,
                format!("{}: {} unreadable {what} dropped", ds.name, self.rejected),
            ));
        }
        ds.zm_dropped |= self.infinite > 0;
        notes.count_infinite_zm(self.infinite as u64);
        notes.into_vec()
    }
}

#[derive(Default)]
struct Heights {
    values: Vec<f64>,
    vertices: usize,
    counts: HeightCounts,
}

impl Heights {
    /// Delay allocating until the first supplied altitude.
    fn push(&mut self, value: Option<f64>) {
        self.counts.infinite += usize::from(value.is_some_and(f64::is_infinite));
        self.counts.rejected += usize::from(value.is_none());
        let value = value.unwrap_or(f64::NAN);
        if self.values.is_empty() && value.is_finite() {
            self.values.resize(self.vertices, f64::NAN);
        }
        if !self.values.is_empty() || value.is_finite() {
            self.values.push(if value.is_finite() { value } else { f64::NAN });
        }
        self.vertices += 1;
    }

    fn append(&mut self, mut part: Self) {
        if self.values.is_empty() && !part.values.is_empty() {
            self.values.resize(self.vertices, f64::NAN);
        }
        if part.values.is_empty() {
            if !self.values.is_empty() {
                self.values.resize(self.vertices + part.vertices, f64::NAN);
            }
        } else {
            self.values.append(&mut part.values);
        }
        self.vertices += part.vertices;
        self.counts.add(part.counts);
    }

    fn append_geometry(&mut self, mut part: Self, node: &Node, inherited_mode: Option<&str>) {
        let count = part.values.iter().filter(|z| z.is_finite()).count();
        let own_mode = child_text(node, "altitudeMode");
        match own_mode.as_deref().or(inherited_mode) {
            Some("absolute") => part.counts.absolute = count,
            Some("relativeToGround" | "relativeToSeaFloor") => part.counts.relative = count,
            _ if part.values.iter().any(|z| z.is_finite() && *z != 0.0) => part.counts.clamped = count,
            _ => part.values.clear(),
        }
        self.append(part);
    }

    fn shape(self, geometry: Geometry) -> Result<crate::Shape> {
        if self.values.is_empty() {
            return Ok(crate::Shape::flat(geometry));
        }
        let z = crate::Zm::new(Some(self.values), None).map_err(|e| DataError::Format(e.to_string()))?;
        crate::Shape::with_zm(geometry, z).map_err(|e| DataError::Format(e.to_string()))
    }
}

fn altitude(text: Option<&str>) -> Option<f64> {
    text.map(str::trim).filter(|s| !s.is_empty()).map_or(Some(f64::NAN), |s| s.parse().ok())
}

/// Coordinates: `lon,lat[,alt]` tuples separated by white space.
fn coord(s: &str) -> Option<(Coord, Option<f64>)> {
    let mut it = s.split(',');
    let x = it.next()?.trim().parse::<f64>().ok()?;
    let y = it.next()?.trim().parse::<f64>().ok()?;
    crate::io::lon_lat_in_range(x, y).then(|| (Coord::new(x, y), altitude(it.next())))
}

fn coords(s: &str, unreadable: &Cell<usize>) -> (Vec<Coord>, Heights) {
    let mut xy = Vec::new();
    let mut z = Heights::default();
    for (i, t) in s.split_whitespace().enumerate() {
        if i.is_multiple_of(4096) && crate::progress::check().is_err() {
            break;
        }
        if let Some((p, value)) = coord(t) {
            xy.push(p);
            z.push(value);
        } else {
            unreadable.set(unreadable.get() + 1);
        }
    }
    (xy, z)
}

/// Whether reading keeps a placemark that [`crate::interop::to_kml`] writes with geometry `g`:
/// one with a point in range ([`coords`]), a line part of two such points, or a polygon whose
/// outer ring has three ([`geometry`]). It is read into the layer of `g`'s kind.
pub(crate) fn keeps(g: &Geometry) -> bool {
    let kept = |c: &&Coord| crate::io::lon_lat_in_range(c.x, c.y);
    match g {
        Geometry::Point(c) => kept(&c),
        Geometry::MultiPoint(v) => v.iter().any(|c| kept(&c)),
        Geometry::Line(parts) => parts.iter().any(|p| p.iter().filter(kept).count() >= 2),
        Geometry::Polygon(polys) => polys.iter().any(|rings| rings.first().is_some_and(|r| r.iter().filter(kept).count() >= 3)),
    }
}

/// The vertices of a placemark reading keeps ([`keeps`]) that don't read back with it: those
/// outside longitude/latitude ([`coords`]), and every vertex of a line part left with fewer than
/// two, a ring with fewer than three, or a polygon whose outer ring is dropped ([`geometry`]).
pub(crate) fn lost_vertices(g: &Geometry) -> usize {
    let in_range = |p: &[Coord]| p.iter().filter(|c| crate::io::lon_lat_in_range(c.x, c.y)).count();
    // A part reading keeps loses its vertices out of range; one it drops, all of them.
    let part = |p: &[Coord], min: usize| {
        let n = in_range(p);
        if n >= min { p.len().saturating_sub(n) } else { p.len() }
    };
    match g {
        Geometry::Point(_) => 0,
        Geometry::MultiPoint(v) => v.len().saturating_sub(in_range(v)),
        Geometry::Line(parts) => parts.iter().map(|p| part(p, 2)).sum(),
        Geometry::Polygon(polys) => polys
            .iter()
            .map(|rings| match rings.split_first() {
                Some((outer, inner)) if in_range(outer) >= 3 => part(outer, 3) + inner.iter().map(|r| part(r, 3)).sum::<usize>(),
                _ => rings.iter().map(Vec::len).sum(),
            })
            .sum(),
    }
}

/// Discards counted at their parsing seam, aggregated once per document.
#[derive(Default)]
struct GeometryLosses {
    unreadable: Cell<usize>,
    holes: usize,
    short_lines: usize,
    excess_points: usize,
    polygons: usize,
}

impl GeometryLosses {
    /// Adds a placemark's losses without repeating the document's notices per layer.
    fn add(&mut self, other: &Self) {
        self.unreadable.set(self.unreadable.get() + other.unreadable.get());
        self.holes += other.holes;
        self.short_lines += other.short_lines;
        self.excess_points += other.excess_points;
        self.polygons += other.polygons;
    }

    /// Emits one counted notice per kind, only for nonzero totals.
    fn report(&self, name: &str, report: &mut ReadReport) {
        use crate::loss::LossCode::{DroppedGeometry, DroppedRing};
        // Each is a part left out of a kept placemark's geometry.
        for (count, one, many, code) in [
            (self.unreadable.get(), "unreadable KML coordinate tuple", "unreadable KML coordinate tuples", DroppedGeometry),
            (
                self.holes,
                "KML polygon hole with fewer than three usable coordinates",
                "KML polygon holes with fewer than three usable coordinates",
                DroppedRing,
            ),
            (
                self.short_lines,
                "KML line part with fewer than two usable coordinates",
                "KML line parts with fewer than two usable coordinates",
                DroppedGeometry,
            ),
            (self.excess_points, "excess KML Point coordinate tuple", "excess KML Point coordinate tuples", DroppedGeometry),
            (self.polygons, "KML polygon without a usable outer ring", "KML polygons without a usable outer ring", DroppedGeometry),
        ] {
            if count > 0 {
                let (subject, verb) = if count == 1 { (one, "was") } else { (many, "were") };
                report.messages.push(crate::loss::Note::loss(code, format!("{name}: {count} {subject} {verb} left out")));
            }
        }
    }
}

/// The bits of the layers of [`KINDS`], in its order ([`LossesByLayer`]).
const BITS: [u8; 3] = [1, 2, 4];

/// What is left out of the placemarks of a KML or of some of its layers.
#[derive(Default)]
struct KmlLosses {
    skipped: usize,
    /// Skipped placemarks that hold an unsupported `<Model>`.
    models: usize,
    duplicate_entries: usize,
    duplicate_placemarks: usize,
    /// Extended data entries past the column cap.
    dropped_keys: usize,
    geometry: GeometryLosses,
    /// Details of the placemarks kept that aren't read.
    left_out: LeftOut,
}

impl Losses for KmlLosses {
    fn add(&mut self, other: &Self) {
        self.skipped += other.skipped;
        self.models += other.models;
        self.duplicate_entries += other.duplicate_entries;
        self.duplicate_placemarks += other.duplicate_placemarks;
        self.dropped_keys += other.dropped_keys;
        self.geometry.add(&other.geometry);
        self.left_out.merge_whole(&other.left_out);
    }

    fn left_out(&mut self) -> &mut LeftOut {
        &mut self.left_out
    }
}

/// The parts of a geometry element: (points, lines, polygons), MultiGeometry flattened.
#[derive(Default)]
struct Parts {
    has_model: bool,
    points: Vec<Coord>,
    lines: Vec<Vec<Coord>>,
    polygons: Vec<Vec<Vec<Coord>>>,
    heights: [Heights; 3],
    /// What is left out of the points, lines and polygons.
    losses: [GeometryLosses; 3],
    /// The layers ([`BITS`]) its geometry elements are for, whether or not they can be read.
    meant: u8,
    /// Details of the tracks kept that aren't read.
    left_out: LeftOut,
}

/// A model at or below this geometry, following only geometry containers, never metadata.
/// XML depth has already been checked. No recursive geometry decoding is needed here.
fn has_model(n: &Node) -> bool {
    if !matches!(local(n), "MultiGeometry" | "MultiTrack") {
        return local(n) == "Model";
    }
    for (i, part) in n.descendants().enumerate() {
        if i.is_multiple_of(4096) && crate::progress::check().is_err() {
            break;
        }
        if part.is_element()
            && local(&part) == "Model"
            && part.ancestors().skip(1).take_while(|p| *p != *n).all(|p| matches!(local(&p), "MultiGeometry" | "MultiTrack"))
        {
            return true;
        }
    }
    false
}

/// Adds a geometry element's parts to `out` (MultiGeometry flattened, to `MAX_DEPTH`), marking
/// altitudes and counting discarded coordinate tuples, holes and line parts.
fn geometry(n: &Node, out: &mut Parts, depth: usize, inherited_mode: Option<&str>) {
    if depth > MAX_DEPTH {
        out.has_model |= has_model(n);
        return;
    }
    let [points, lines, polygons] = &mut out.losses;
    let [point_z, line_z, polygon_z] = &mut out.heights;
    match local(n) {
        // Altitudes count only for the parts kept.
        "Point" => {
            out.meant |= BITS[0];
            // Keep the first usable tuple and its altitude; count each tuple discarded.
            let mut first = None;
            if let Some(c) = child_text(n, "coordinates") {
                for (i, t) in c.split_whitespace().enumerate() {
                    if i.is_multiple_of(4096) && crate::progress::check().is_err() {
                        break;
                    }
                    match coord(t) {
                        Some(p) if first.is_none() => first = Some(p),
                        Some(_) => points.excess_points += 1,
                        None => points.unreadable.set(points.unreadable.get() + 1),
                    }
                }
            }
            if let Some((p, alt)) = first {
                let mut part = Heights::default();
                part.push(alt);
                point_z.append_geometry(part, n, None);
                out.points.push(p);
            }
        }
        "LineString" | "LinearRing" => {
            out.meant |= BITS[1];
            let text = child_text(n, "coordinates");
            let (c, z) = text.as_deref().map(|c| coords(c, &lines.unreadable)).unwrap_or_default();
            if c.len() >= 2 {
                line_z.append_geometry(z, n, None);
                out.lines.push(c);
            } else if text.is_some() {
                lines.short_lines += 1;
            }
        }
        "Polygon" => {
            out.meant |= BITS[2];
            let ring = |b: Node| {
                let text = child(&b, "LinearRing").and_then(|r| child_text(&r, "coordinates"))?;
                Some(coords(&text, &polygons.unreadable))
            };
            let outer = child(n, "outerBoundaryIs").and_then(ring);
            let mut has_coordinates = outer.is_some();
            let mut kept = outer.filter(|(r, _)| r.len() >= 3).map(|(r, alt)| (vec![r], alt));
            // Read every hole even if the outer ring failed. Valid holes lost with their
            // polygon are covered by the polygon count, not called unreadable holes.
            for inner in n.children().filter(|c| c.is_element() && local(c) == "innerBoundaryIs") {
                if let Some((r, a)) = ring(inner) {
                    has_coordinates = true;
                    if r.len() < 3 {
                        polygons.holes += 1;
                    } else if let Some((rings, alt)) = &mut kept {
                        alt.append(a);
                        rings.push(r);
                    }
                }
            }
            if let Some((rings, alt)) = kept {
                polygon_z.append_geometry(alt, n, None);
                out.polygons.push(rings);
            } else if has_coordinates {
                polygons.polygons += 1;
            }
        }
        // A track: gx:coord elements of "lon lat alt".
        "Track" => {
            out.meant |= BITS[1];
            let mut z = Heights::default();
            let mut has_coordinates = false;
            let mut c = Vec::new();
            for (i, node) in n.children().filter(|c| c.is_element() && local(c) == "coord").enumerate() {
                if i.is_multiple_of(4096) && crate::progress::check().is_err() {
                    break;
                }
                let t = text_of(&node);
                if t.is_empty() {
                    continue;
                }
                has_coordinates = true;
                let parsed = (|| {
                    let mut it = t.split_whitespace();
                    let x = it.next()?.parse::<f64>().ok()?;
                    let y = it.next()?.parse::<f64>().ok()?;
                    // A track keeps any finite coordinate, without the longitude/latitude range check.
                    if !(x.is_finite() && y.is_finite()) {
                        return None;
                    }
                    Some((Coord::new(x, y), altitude(it.next())))
                })();
                if let Some((p, alt)) = parsed {
                    c.push(p);
                    z.push(alt);
                } else {
                    lines.unreadable.set(lines.unreadable.get() + 1);
                }
            }
            if c.len() >= 2 {
                line_z.append_geometry(z, n, inherited_mode);
                out.lines.push(c);
                count_elements(n, "track", |c| TRACK_DETAILS.contains(&local(c)) && holds_something(c), &mut out.left_out);
            } else if has_coordinates {
                lines.short_lines += 1;
            }
        }
        "Model" => out.has_model = true,
        "MultiGeometry" => {
            for c in n.children().filter(|c| c.is_element()) {
                geometry(&c, out, depth + 1, None);
            }
        }
        "MultiTrack" => {
            let mode = child_text(n, "altitudeMode");
            let effective = mode.as_deref().or(inherited_mode);
            for c in n.children().filter(|c| c.is_element()) {
                geometry(&c, out, depth + 1, effective);
            }
        }
        _ => {}
    }
}

impl Reader {
    fn new() -> Self {
        Reader {
            styles: HashMap::new(),
            maps: HashMap::new(),
            inline: HashMap::new(),
            rows: Vec::new(),
            keys: Vec::new(),
            declared: Vec::new(),
            string_keys: Default::default(),
            lost: LossesByLayer::default(),
            network_links: 0,
            skipped_models: 0,
            held: 0,
        }
    }

    /// Styles and style maps anywhere in the document, by id.
    fn collect_styles(&mut self, root: Node) {
        for n in root.descendants().filter(|n| n.is_element()) {
            let Some(id) = n.attribute("id") else { continue };
            match local(&n) {
                "Style" => {
                    if self.styles.insert(id.to_string(), style_of(&n)).is_none() {
                        self.held = self.held.saturating_add(kept_bytes(id)).saturating_add(size_of::<Style>());
                    }
                }
                "StyleMap" => {
                    let normal = n
                        .children()
                        .filter(|p| p.is_element() && local(p) == "Pair")
                        .find(|p| child_text(p, "key").as_deref() == Some("normal"));
                    if let Some(url) = normal.and_then(|p| child_text(&p, "styleUrl")) {
                        let url = url.trim_start_matches('#');
                        self.map_to(id, url.to_string());
                    } else if let Some(s) = normal.and_then(|p| child(&p, "Style")) {
                        // A key no document id can be (ids can't hold '#').
                        let key = format!("#{id}-normal");
                        let added = kept_bytes(&key);
                        if self.styles.insert(key.clone(), style_of(&s)).is_none() {
                            self.held = self.held.saturating_add(added).saturating_add(size_of::<Style>());
                        }
                        self.map_to(id, key);
                    }
                }
                _ => {}
            }
        }
    }

    /// Maps style map `id` to the style `to`, counting what is kept: a map of an id seen before
    /// replaces it, and what the old one held is given back.
    fn map_to(&mut self, id: &str, to: String) {
        let added = kept_bytes(&to);
        match self.maps.insert(id.to_string(), to) {
            Some(old) => self.held = self.held.saturating_sub(kept_bytes(&old)).saturating_add(added),
            None => self.held = self.held.saturating_add(kept_bytes(id)).saturating_add(added),
        }
    }

    /// Adds declared headers, a `Schema`'s and those of `Data` without a value, after populated
    /// keys, so empty declarations cannot displace fields with values at the column cap. It retains
    /// only the existing bounded key list.
    fn collect_fields(&mut self, root: Node) {
        self.add_declared(schema_fields(root));
    }

    /// [`Reader::collect_fields`] with the schemas' field names given.
    fn add_declared<'a>(&mut self, names: impl Iterator<Item = &'a str>) {
        let declared = std::mem::take(&mut self.declared);
        for name in names {
            self.declare(name);
        }
        for name in &declared {
            self.declare(name);
        }
    }

    /// Adds a declared column, unless it is known or the columns are full (counted).
    fn declare(&mut self, name: &str) {
        if !self.keys.iter().any(|k| k == name) {
            if self.keys.len() >= MAX_KEYS {
                // A declared name no placemark holds is no layer's.
                self.lost.of(0).dropped_keys += 1;
            } else {
                self.held = self.held.saturating_add(kept_bytes(name).saturating_mul(4));
                self.keys.push(name.to_string());
            }
        }
    }

    /// The style id a placemark draws with: its inline style, else its styleUrl (through a style
    /// map). Only ids defined in this document count.
    fn style_for(&mut self, pm: &Node) -> Option<String> {
        if let Some(s) = child(pm, "Style") {
            let s = style_of(&s);
            // Equal styles share a key, found by their description (not a scan of every style).
            let sig = format!("{s:?}");
            let n = self.inline.len();
            let added = kept_bytes(&sig).saturating_add(size_of::<usize>());
            let i = *self.inline.entry(sig).or_insert(n);
            // A key no document id can be (ids can't hold '#').
            let id = format!("#inline-{}", i + 1);
            if i == n {
                self.held = self.held.saturating_add(added);
            }
            let id_bytes = kept_bytes(&id);
            if self.styles.insert(id.clone(), s).is_none() {
                self.held = self.held.saturating_add(id_bytes).saturating_add(size_of::<Style>());
            }
            return Some(id);
        }
        let url = child_text(pm, "styleUrl")?;
        // Only references within the document (`#id`); a style in another file isn't read.
        let id = url.strip_prefix('#')?.to_string();
        let mut id = id;
        // A style map points to a style (bounded, in case maps point at each other).
        for _ in 0..4 {
            match self.maps.get(&id) {
                Some(next) => id = next.clone(),
                None => break,
            }
        }
        self.styles.contains_key(&id).then_some(id)
    }

    /// Past the folder limit, count a skipped model once without building a folder path or decoding coordinates.
    fn deep_placemark(&mut self, pm: &Node) {
        if pm.children().filter(Node::is_element).any(|g| has_model(&g)) {
            let lost = self.lost.of(0);
            lost.skipped += 1;
            lost.models += 1;
            self.skipped_models += 1;
        }
    }

    /// Visits nested folders in source order, keeping the path used by each placemark.
    fn walk(&mut self, n: Node, strings: &HashSet<(&str, &str)>, folders: &mut Vec<String>, depth: usize) {
        if depth > MAX_DEPTH {
            // Scan the omitted subtree iteratively, following the same containers as the walk.
            for (i, pm) in n.descendants().enumerate() {
                if i.is_multiple_of(4096) && crate::progress::check().is_err() {
                    break;
                }
                if pm.is_element()
                    && local(&pm) == "Placemark"
                    && pm.ancestors().skip(1).take_while(|p| *p != n).all(|p| matches!(local(&p), "Folder" | "Document" | "kml"))
                {
                    self.deep_placemark(&pm);
                }
            }
            return;
        }
        for c in n.children().filter(|c| c.is_element()) {
            match local(&c) {
                "Folder" | "Document" => {
                    let named = local(&c) == "Folder";
                    if named {
                        folders.push(child_text(&c, "name").unwrap_or_default());
                    }
                    self.walk(c, strings, folders, depth + 1);
                    if named {
                        folders.pop();
                    }
                }
                "Placemark" => self.placemark(&c, strings, folders),
                // Pictures, read by `ground_overlays`.
                "GroundOverlay" => {}
                // One without an address names no file.
                "NetworkLink" if names_a_file(&c) => self.network_links += 1,
                "kml" => self.walk(c, strings, folders, depth + 1),
                _ => {}
            }
        }
    }

    /// Keeps the first value for each extended data field and retains each drawable geometry kind.
    fn placemark(&mut self, pm: &Node, strings: &HashSet<(&str, &str)>, folders: &[String]) {
        let mut parts = Parts::default();
        for g in pm.children().filter(|c| c.is_element()) {
            geometry(&g, &mut parts, 0, None);
        }
        // A placemark left out whole is said as one; only a kept one's parts left out are its
        // geometry's loss.
        let losses = std::mem::take(&mut parts.losses);
        let mut data = Vec::new();
        let mut string_indices = Vec::new();
        let mut seen = HashSet::new();
        let (mut duplicates, mut dropped_keys) = (0usize, 0usize);
        if let Some(ext) = child(pm, "ExtendedData") {
            for d in ext.descendants().filter(|d| d.is_element()) {
                if local(&d) == "Data" && child(&d, "value").is_none() {
                    // One more than the column cap is enough for `collect_fields` to say so.
                    if let Some(k) = d.attribute("name").filter(|k| !k.trim().is_empty())
                        && self.declared.len() <= MAX_KEYS
                        && !self.declared.iter().any(|known| known == k)
                    {
                        self.declared.push(k.to_string());
                    }
                    continue;
                }
                let pair = match local(&d) {
                    "Data" => d.attribute("name").map(|k| {
                        let value = child(&d, "value");
                        let string = value.as_ref().is_some_and(explicit_string);
                        let text = value.map(|v| if string { raw_text_of(&v) } else { data_text(&v, k) }).unwrap_or_default();
                        (k.to_string(), text, string)
                    }),
                    "SimpleData" => d.attribute("name").map(|k| {
                        let string = d
                            .parent_element()
                            .filter(|parent| local(parent) == "SchemaData")
                            .and_then(|parent| parent.attribute("schemaUrl"))
                            .and_then(|url| url.strip_prefix('#'))
                            .is_some_and(|id| strings.contains(&(id, k)));
                        let text = if string && k != "description" { string_text(&d) } else { data_text(&d, k) };
                        (k.to_string(), text, string)
                    }),
                    _ => None,
                };
                if let Some((k, v, string)) = pair.filter(|(k, _, _)| !k.trim().is_empty()) {
                    // The attribute reader uses the first entry for a key. Count and discard
                    // later entries here, including duplicates across Data and SimpleData and
                    // names past the column cap.
                    if !seen.insert(k.clone()) {
                        duplicates += 1;
                        continue;
                    }
                    if !self.keys.contains(&k) {
                        // At most MAX_KEYS columns of extended data; the rest are dropped.
                        if self.keys.len() >= MAX_KEYS {
                            dropped_keys += 1;
                            continue;
                        }
                        self.held = self.held.saturating_add(kept_bytes(&k).saturating_mul(4));
                        self.keys.push(k.clone());
                    }
                    if string {
                        string_indices.push(data.len());
                    }
                    data.push((k, v));
                }
            }
        }
        let style = self.style_for(pm);
        let folder = folders.iter().filter(|f| !f.is_empty()).cloned().collect::<Vec<_>>().join(" / ");
        let name = child_text(pm, "name");
        let description = child(pm, "description").map(|n| raw_text_of(&n));
        // A placemark mixing kinds (a MultiGeometry of a point and a line) gives one feature per
        // kind, each in its layer.
        let mut kept = 0u8;
        let mut push = |geometry: Geometry, kind: u8, heights: Heights, rows: &mut Vec<Row>, typed: &mut HashSet<String>| {
            kept |= kind;
            // Only retained rows affect inference, and each geometry layer is typed separately.
            // The temporary indices avoid another string copy for each placemark's annotation.
            for index in &string_indices {
                if let Some((key, _)) = data.get(*index)
                    && !typed.contains(key)
                {
                    typed.insert(key.clone());
                }
            }
            rows.push(Row {
                geometry,
                id: pm.attribute("id").map(str::to_string),
                name: name.clone(),
                description: description.clone(),
                folder: folder.clone(),
                style: style.clone(),
                data: data.clone(),
                heights: (!heights.values.is_empty() || heights.counts.rejected > 0 || heights.counts.infinite > 0)
                    .then(|| Box::new(heights)),
            });
        };
        let [point_z, line_z, polygon_z] = parts.heights;
        match parts.points.as_slice() {
            [] => {}
            [p] => push(Geometry::Point(*p), BITS[0], point_z, &mut self.rows, &mut self.string_keys[0]),
            _ => push(Geometry::MultiPoint(parts.points), BITS[0], point_z, &mut self.rows, &mut self.string_keys[0]),
        }
        if !parts.lines.is_empty() {
            push(Geometry::Line(parts.lines), BITS[1], line_z, &mut self.rows, &mut self.string_keys[1]);
        }
        if !parts.polygons.is_empty() {
            push(Geometry::Polygon(parts.polygons), BITS[2], polygon_z, &mut self.rows, &mut self.string_keys[2]);
        }
        if kept == 0 {
            let lost = self.lost.of(parts.meant);
            lost.skipped += 1;
            if parts.has_model {
                // The skipped placemark count already includes its model.
                lost.models += 1;
                self.skipped_models += 1;
            }
            lost.dropped_keys += dropped_keys;
            return;
        }
        for (kind, lost) in BITS.into_iter().zip(&losses) {
            self.lost.of(kind).geometry.add(lost);
        }
        // A kept track's details are the lines layer's; the placemark's own, every layer's it is in.
        self.lost.leave_out(BITS[1], |left_out| left_out.merge(&parts.left_out));
        self.lost.leave_out(kept, |left_out| {
            // A model beside drawable geometry costs a detail, not the whole placemark.
            if parts.has_model {
                left_out.add("placemark", "3D model", 1);
            }
            count_elements(pm, "placemark", |c| PLACEMARK_DETAILS.contains(&local(c)) && holds_something(c), left_out);
        });
        let lost = self.lost.of(kept);
        lost.dropped_keys += dropped_keys;
        if duplicates > 0 {
            lost.duplicate_entries += duplicates;
            lost.duplicate_placemarks += 1;
        }
    }

    /// The layers' columns ([`Columns`]). A key named like a fixed column, ignoring case, is left
    /// out when it only repeats that column in every row (`all_repeat`; an exported name field
    /// does), else kept under a free name.
    fn columns(&self, has_ids: bool, all_repeat: impl Fn(usize, &str) -> bool) -> Columns {
        let mut fields: Vec<Field> = FIXED.iter().take(if has_ids { 5 } else { 4 }).map(|n| Field::new(*n, FieldType::Text)).collect();
        let fixed_fields = fields.len();
        let mut taken: Vec<Field> =
            fields.iter().cloned().chain(self.keys.iter().map(|k| Field::new(k.clone(), FieldType::Text))).collect();
        let mut keys: Vec<(String, String)> = Vec::new();
        let mut renamed: Vec<(String, String)> = Vec::new();
        // A fixed column can stand in for only one source field, even when two have equal values.
        let mut represented = vec![false; fixed_fields];
        for k in &self.keys {
            let Some(i) = fields.iter().position(|f| f.name.eq_ignore_ascii_case(k)) else {
                keys.push((k.clone(), k.clone()));
                continue;
            };
            if (i != 1 || k == "description")
                && all_repeat(i, k)
                && let Some(slot) = represented.get_mut(i)
                && !*slot
            {
                *slot = true;
                continue;
            }
            let column = crate::io::free_column_name(&taken, k);
            taken.push(Field::new(column.clone(), FieldType::Text));
            renamed.push((k.clone(), column.clone()));
            keys.push((k.clone(), column));
        }
        fields.extend(keys.iter().map(|(_, c)| Field::new(c.clone(), FieldType::Text)));
        Columns { fields, fixed_fields, keys, renamed }
    }

    /// Says what the document lost in the reports of its `layers`, whose bits ([`BITS`]) are
    /// `given`, then each one's own `heights`.
    fn say(
        &self,
        name: &str,
        renamed: &[(String, String)],
        has_ids: bool,
        given: &[u8],
        layers: &mut [Layer],
        heights: Vec<Vec<crate::loss::Note>>,
    ) {
        let say = |lost: &KmlLosses, report: &mut ReadReport| self.notes(name, renamed, has_ids, lost, report);
        self.lost.say(given, layers.iter_mut().map(|l| &mut l.report), say);
        for (layer, note) in layers.iter_mut().zip(heights) {
            let alone = layer.report.alone.as_deref_mut().map(|alone| &mut alone.messages);
            for messages in std::iter::once(&mut layer.report.messages).chain(alone) {
                messages.extend(note.clone());
            }
        }
    }

    /// What reading the document left out or renamed, where `lost` is what its layers lost.
    fn notes(&self, name: &str, renamed: &[(String, String)], has_ids: bool, lost: &KmlLosses, report: &mut ReadReport) {
        lost.geometry.report(name, report);
        if !lost.left_out.is_empty() {
            report.messages.push(crate::loss::Note::loss(
                crate::loss::LossCode::DroppedElement,
                format!("{name}: KML details this reader doesn't keep were left out: {}", left_out_list(&lost.left_out)),
            ));
        }
        if self.network_links > 0 {
            report.messages.push(crate::loss::Note::loss(
                crate::loss::LossCode::DroppedElement,
                format!("{name}: {}", links_said(self.network_links)),
            ));
        }
        report.skipped = lost.skipped;
        if lost.skipped > 0 {
            report.messages.push(crate::loss::Note::loss(
                crate::loss::LossCode::DroppedFeature,
                skipped_placemarks_said(name, lost.skipped, lost.models),
            ));
        }
        if lost.duplicate_entries > 0 {
            report.messages.push(crate::loss::Note::loss(
                crate::loss::LossCode::DroppedValue,
                format!(
                    "{name}: {} repeated ExtendedData entries in {} placemarks were left out",
                    lost.duplicate_entries, lost.duplicate_placemarks
                ),
            ));
        }
        if lost.dropped_keys > 0 {
            report.messages.push(crate::loss::Note::loss(
                crate::loss::LossCode::DroppedOverLimit,
                format!("{name}: extended data past {MAX_KEYS} distinct names was left out"),
            ));
        }
        if !renamed.is_empty() {
            let listed: Vec<String> = renamed
                .iter()
                .take(5)
                .map(|(k, c)| format!("'{}' → '{}'", crate::io::dbf_notice_name(k), crate::io::dbf_notice_name(c)))
                .collect();
            let more = if renamed.len() > 5 { format!(" and {} more", renamed.len() - 5) } else { String::new() };
            let count = if renamed.len() == 1 {
                "1 extended data name was".to_string()
            } else {
                format!("{} extended data names were", renamed.len())
            };
            let columns = if has_ids { "name, description, folder, style and id" } else { "name, description, folder and style" };
            report
                .messages
                .push(format!("{name}: {count} renamed, as RustGIS gives every placemark a {columns} column: {}{more}", listed.join(", ")));
        }
    }

    /// The layers: one per kind of geometry, in points, lines, polygons order.
    fn layers(mut self, name: &str) -> Result<Vec<Layer>> {
        let present: Vec<_> = KINDS.iter().filter(|(k, _)| self.rows.iter().any(|r| r.geometry.kind() == *k)).collect();
        let has_ids = self.rows.iter().any(|r| r.id.is_some());
        let Columns { fields, fixed_fields, keys, renamed } = self.columns(has_ids, |i, k| self.rows.iter().all(|r| repeats(r, i, k)));
        let mut out = Vec::new();
        let mut zm = Vec::new();
        for (kind, label) in &present {
            let title = if present.len() == 1 { name.to_string() } else { format!("{name} {label}") };
            let mut ds = Dataset::new(title, *kind, fields.clone());
            let mut used: Vec<String> = Vec::new();
            let mut heights = HeightCounts::default();
            for r in self.rows.iter_mut().filter(|r| r.geometry.kind() == *kind) {
                let mut attrs = vec![
                    r.name.clone().map(Value::Text).unwrap_or_default(),
                    r.description.clone().map(Value::Text).unwrap_or_default(),
                    if r.folder.is_empty() { Value::Null } else { Value::Text(r.folder.clone()) },
                    r.style.clone().map(Value::Text).unwrap_or_default(),
                ];
                if has_ids {
                    attrs.push(r.id.clone().map(Value::Text).unwrap_or_default());
                }
                attrs.extend(
                    keys.iter()
                        .map(|(k, _)| r.data.iter().find(|(dk, _)| dk == k).map(|(_, v)| Value::Text(v.clone())).unwrap_or_default()),
                );
                if let Some(s) = &r.style
                    && !used.contains(s)
                {
                    used.push(s.clone());
                }
                let shape = if let Some(z) = r.heights.take() {
                    heights.add_feature(z.counts);
                    z.shape(r.geometry.clone())?
                } else {
                    crate::Shape::flat(r.geometry.clone())
                };
                ds.push_next_shape(Some(shape), attrs);
            }
            // Fixed columns and this layer's explicitly typed strings stay text; other data
            // is inferred from its own retained rows, even when only one kind is present.
            let string_keys = match *kind {
                GeometryType::Point => &self.string_keys[0],
                GeometryType::Polyline => &self.string_keys[1],
                _ => &self.string_keys[2],
            };
            crate::io::type_text_columns_keeping(&mut ds, |column, _| {
                column < fixed_fields || keys.get(column - fixed_fields).is_some_and(|(key, _)| string_keys.contains(key))
            });
            zm.push(heights.record(&mut ds));
            let styles = used.into_iter().filter_map(|id| self.styles.get(&id).map(|s| (id, *s))).collect();
            out.push(Layer { dataset: ds, report: ReadReport::default(), styles });
        }
        let given: Vec<u8> = BITS.into_iter().zip(&KINDS).filter(|(_, kind)| present.contains(kind)).map(|(bit, _)| bit).collect();
        self.say(name, &renamed, has_ids, &given, &mut out, zm);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A retained point makes discarded sibling geometry observable in both KML containers.
    fn mixed_geometry_layers(geometry: &str, ext: &str) -> Vec<Layer> {
        let xml = format!(
            r#"<kml xmlns:gx="http://www.google.com/kml/ext/2.2"><Placemark><name>kept</name><MultiGeometry><Point><coordinates>1,2</coordinates></Point>{geometry}</MultiGeometry></Placemark></kml>"#
        );
        let bytes = if ext == "kmz" { crate::zip::write(&[("doc.kml".into(), xml.into_bytes())]).unwrap() } else { xml.into_bytes() };
        read(&format!("a.{ext}"), &bytes).unwrap()
    }

    #[test]
    fn kml_preserves_vertex_altitudes() {
        let xml = r#"<kml xmlns="http://www.opengis.net/kml/2.2"><Placemark><LineString>
            <altitudeMode>absolute</altitudeMode><coordinates>1,2,0 1,2,-5 3,4</coordinates>
            </LineString></Placemark></kml>"#;
        let layers = read("survey.kml", xml.as_bytes()).unwrap();
        let ds = &layers[0].dataset;
        let zm = ds.features.zm(0).unwrap();
        let z = zm.z().unwrap();
        assert_eq!(&z[..2], &[0.0, -5.0]);
        assert!(z[2].is_nan());
        assert_eq!(ds.crs_block, crate::crs_block::CrsBlock::of_epsg(5773));
        assert!(!ds.zm_dropped);
    }

    #[test]
    fn xml_loss_polygon_without_outer_ring_counts_its_rings() {
        let geometry = r#"<Polygon><outerBoundaryIs><LinearRing><coordinates>0,0,8 bad</coordinates></LinearRing></outerBoundaryIs><innerBoundaryIs><LinearRing><coordinates>1,1,99 2,1 2,2</coordinates></LinearRing></innerBoundaryIs><innerBoundaryIs><LinearRing><coordinates>bad</coordinates></LinearRing></innerBoundaryIs></Polygon><Polygon><innerBoundaryIs><LinearRing><coordinates>1,1 2,1 2,2</coordinates></LinearRing></innerBoundaryIs></Polygon>"#;
        for ext in ["kml", "kmz"] {
            let layers = mixed_geometry_layers(geometry, ext);
            assert_eq!(layers.len(), 1);
            assert_eq!(layers[0].dataset.features.len(), 1);
            assert_eq!(layers[0].dataset.features[0].geometry, Some(Geometry::Point(Coord::new(1.0, 2.0))));
            assert_eq!(layers[0].dataset.features[0].attrs[0], Value::Text("kept".into()));
            assert!(!layers[0].dataset.zm_dropped, "discarded rings do not set a retained point's altitude flag");
            assert_eq!(
                layers[0].report.messages.texts().collect::<Vec<_>>(),
                [
                    "a: 2 unreadable KML coordinate tuples were left out",
                    "a: 1 KML polygon hole with fewer than three usable coordinates was left out",
                    "a: 2 KML polygons without a usable outer ring were left out"
                ]
            );
            use crate::loss::LossCode::{DroppedGeometry, DroppedRing};
            let codes: Vec<_> = layers[0].report.messages.iter().map(|m| m.loss).collect();
            assert_eq!(codes, [Some(DroppedGeometry), Some(DroppedRing), Some(DroppedGeometry)]);
            for clean in [
                "<Polygon/>",
                "<Polygon><outerBoundaryIs><LinearRing><coordinates> </coordinates></LinearRing></outerBoundaryIs><innerBoundaryIs/><innerBoundaryIs><LinearRing><coordinates> </coordinates></LinearRing></innerBoundaryIs></Polygon>",
                "<Polygon><outerBoundaryIs><LinearRing><coordinates>0,0 4,0 4,4 0,0</coordinates></LinearRing></outerBoundaryIs><innerBoundaryIs><LinearRing><coordinates>1,1 2,1 2,2</coordinates></LinearRing></innerBoundaryIs></Polygon>",
            ] {
                assert!(mixed_geometry_layers(clean, ext).iter().all(|l| l.report.messages.is_empty()), "{clean}");
            }
        }
    }

    #[test]
    fn xml_loss_track_counts_nonempty_bad_coordinates() {
        let geometry = "<gx:Track><gx:coord>0 0</gx:coord><gx:coord>bad 1</gx:coord><gx:coord>2 2</gx:coord></gx:Track><gx:Track><gx:coord>3 3 99</gx:coord><gx:coord> </gx:coord></gx:Track><gx:Track><gx:coord>bad</gx:coord></gx:Track>";
        for ext in ["kml", "kmz"] {
            let layers = mixed_geometry_layers(geometry, ext);
            assert_eq!(layers.len(), 2);
            assert_eq!(layers[0].dataset.features[0].geometry, Some(Geometry::Point(Coord::new(1.0, 2.0))));
            assert_eq!(
                layers[1].dataset.features[0].geometry,
                Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(2.0, 2.0)]]))
            );
            assert!(layers.iter().all(|l| !l.dataset.zm_dropped && l.dataset.features[0].attrs[0] == Value::Text("kept".into())));
            assert_eq!(
                layers[0].report.messages.texts().collect::<Vec<_>>(),
                [
                    "a: 2 unreadable KML coordinate tuples were left out",
                    "a: 2 KML line parts with fewer than two usable coordinates were left out"
                ]
            );
            assert!(layers[1].report.messages.is_empty());
            let clean = mixed_geometry_layers(
                "<gx:Track/><gx:Track><gx:coord> </gx:coord><gx:coord/></gx:Track><gx:Track><gx:coord>200 100</gx:coord><gx:coord>201 101</gx:coord></gx:Track>",
                ext,
            );
            assert!(
                clean.iter().all(|l| l.report.messages.is_empty()),
                "empty tracks stay quiet; finite track coordinates keep their existing range policy"
            );
            assert_eq!(
                clean[1].dataset.features[0].geometry,
                Some(Geometry::Line(vec![vec![Coord::new(200.0, 100.0), Coord::new(201.0, 101.0)]]))
            );
        }
    }

    /// What is lost to a placemark in two layers is said once for the file, and by each layer taken
    /// alone; a layer's heights stay its own, and a file of one layer has nothing to tell apart.
    #[test]
    fn each_layer_alone_says_its_own_losses() {
        let mixed = r#"<kml><Placemark><ExtendedData><Data name="a"><value>1</value></Data><Data name="a"><value>2</value></Data></ExtendedData>
<MultiGeometry><Point><coordinates>1,2</coordinates></Point><LineString><coordinates>0,0,bad 1,1,5</coordinates></LineString></MultiGeometry></Placemark>
<Placemark><LineString><coordinates/></LineString></Placemark><Placemark/></kml>"#;
        let repeated = "a: 1 repeated ExtendedData entries in 1 placemarks were left out";
        let skipped = |n: usize| format!("a: {n} placemarks without a geometry RustGIS draws were skipped");
        let heights = "a lines: 1 unreadable altitude was dropped";
        let said = |r: &ReadReport| r.messages.texts().map(str::to_string).collect::<Vec<_>>();
        let layers = read("a.kml", mixed.as_bytes()).unwrap();
        let [points, lines] = layers.as_slice() else { panic!("{} layers", layers.len()) };
        assert_eq!((said(&points.report), points.report.skipped), (vec![skipped(2), repeated.into()], 2));
        assert_eq!(said(&lines.report), [heights]);
        // The line without coordinates isn't the points layer's; the placemark with nothing is anyone's.
        let alone = points.report.alone.as_deref().unwrap();
        assert_eq!((said(alone), alone.skipped), (vec![skipped(1), repeated.into()], 1));
        let alone = lines.report.alone.as_deref().unwrap();
        assert_eq!((said(alone), alone.skipped), (vec![skipped(2), repeated.into(), heights.into()], 2));

        let one = read("a.kml", b"<kml><Placemark><Point><coordinates>1,2 3,4</coordinates></Point></Placemark></kml>").unwrap();
        assert!(one.len() == 1 && one[0].report.alone.is_none());

        let clean = r#"<kml><Placemark><Point><coordinates>1,2</coordinates></Point></Placemark>
<Placemark><LineString><coordinates>0,0 1,1</coordinates></LineString></Placemark></kml>"#;
        let clean = read("a.kml", clean.as_bytes()).unwrap();
        assert_eq!(clean.len(), 2);
        assert!(clean.iter().all(|l| l.report.messages.is_empty() && l.report.alone.as_ref().unwrap().messages.is_empty()));
    }

    /// A placemark left out whole is said once, as one: the parts of it that couldn't be read
    /// aren't also a kept placemark's geometry loss.
    #[test]
    fn a_placemark_left_out_whole_is_said_once() {
        let layers = read(
            "a.kml",
            br#"<kml><Placemark><LineString><coordinates>x,y 1,2</coordinates></LineString></Placemark><Placemark><Point><coordinates>1,2</coordinates></Point></Placemark></kml>"#,
        )
        .unwrap();
        let said: Vec<_> = layers.iter().flat_map(|l| l.report.messages.iter().map(|m| (m.as_str(), m.loss))).collect();
        assert_eq!(said, [("a: 1 placemarks without a geometry RustGIS draws were skipped", Some(crate::loss::LossCode::DroppedFeature))]);
    }

    #[test]
    fn model_only_documents_explain_why_nothing_can_be_drawn() {
        let one =
            br#"<kml><Placemark><Model><Location><longitude>1</longitude><latitude>2</latitude></Location></Model></Placemark></kml>"#;
        let two = br#"<kml><Placemark><Model/></Placemark><Placemark><MultiGeometry><Model/><Model/></MultiGeometry></Placemark></kml>"#;
        let kmz = crate::zip::write(&[("doc.kml".into(), two.to_vec())]).unwrap();
        let one_error = read("one.kml", one).err().map(|e| e.to_string()).unwrap_or_default();
        assert_eq!(one_error, "one.kml: nothing to draw: 1 placemark is a 3D model, which RustGIS doesn't read");
        let two_error = read("two.kmz", &kmz).err().map(|e| e.to_string()).unwrap_or_default();
        assert_eq!(two_error, "two.kmz: nothing to draw: 2 placemarks are 3D models, which RustGIS doesn't read");
    }

    #[test]
    fn skipped_models_are_counted_once_inside_the_existing_feature_loss() {
        let xml = r#"<kml><Placemark><Point><coordinates>1,2</coordinates></Point></Placemark>
<Placemark><Model><Location><longitude>3</longitude><latitude>4</latitude></Location></Model></Placemark>
<Placemark/></kml>"#;
        let kmz = crate::zip::write(&[("doc.kml".into(), xml.as_bytes().to_vec())]).unwrap();
        for (file_name, bytes) in [("mixed.kml", xml.as_bytes()), ("mixed.kmz", kmz.as_slice())] {
            let layers = read(file_name, bytes).unwrap();
            assert_eq!(layers.len(), 1, "{file_name}");
            let report = &layers[0].report;
            assert_eq!(report.skipped, 2, "{file_name}: the model is already among skipped placemarks");
            let losses: Vec<_> = report.messages.iter().map(|m| (m.as_str(), m.loss)).collect();
            assert_eq!(
                losses,
                [(
                    "mixed: 2 placemarks without a geometry RustGIS draws were skipped; 1 of them is a 3D model, which RustGIS doesn't read",
                    Some(crate::loss::LossCode::DroppedFeature)
                )],
                "{file_name}"
            );
        }
    }

    #[test]
    fn skipped_placemark_without_model_keeps_its_existing_notice() {
        let xml = b"<kml><Placemark><Point><coordinates>1,2</coordinates></Point></Placemark><Placemark/></kml>";
        let kmz = crate::zip::write(&[("doc.kml".into(), xml.to_vec())]).unwrap();
        for (file_name, bytes) in [("control.kml", xml.as_slice()), ("control.kmz", kmz.as_slice())] {
            let layers = read(file_name, bytes).unwrap();
            assert_eq!(layers.len(), 1, "{file_name}");
            assert_eq!(layers[0].report.skipped, 1, "{file_name}");
            assert_eq!(
                layers[0].report.messages.iter().map(|m| (m.as_str(), m.loss)).collect::<Vec<_>>(),
                [("control: 1 placemarks without a geometry RustGIS draws were skipped", Some(crate::loss::LossCode::DroppedFeature))],
                "{file_name}"
            );
        }
        let clean = read("clean.kml", b"<kml><Placemark><Point><coordinates>1,2</coordinates></Point></Placemark></kml>").unwrap();
        assert!(clean.iter().all(|layer| layer.report.messages.is_empty()));
    }

    #[test]
    fn xml_loss_partial_geometry_losses_are_counted() {
        let xml = br#"<kml><Placemark><name>kept</name><MultiGeometry>
<Point><coordinates>1,2 3,4 5,6</coordinates></Point>
<LineString><coordinates>0,0 bad 2,2</coordinates></LineString>
<LineString><coordinates>8,8</coordinates></LineString>
<Polygon><outerBoundaryIs><LinearRing><coordinates>0,0 4,0 4,4 0,0</coordinates></LinearRing></outerBoundaryIs>
<innerBoundaryIs><LinearRing><coordinates>1,1 x,y</coordinates></LinearRing></innerBoundaryIs>
</Polygon></MultiGeometry></Placemark></kml>"#;
        for ext in ["kml", "kmz"] {
            let bytes = if ext == "kmz" { crate::zip::write(&[("doc.kml".into(), xml.to_vec())]).unwrap() } else { xml.to_vec() };
            let layers = read(&format!("a.{ext}"), &bytes).unwrap();
            assert_eq!(layers.len(), 3);
            assert_eq!(layers[0].dataset.features[0].geometry, Some(Geometry::Point(Coord::new(1.0, 2.0))));
            assert_eq!(
                layers[1].dataset.features[0].geometry,
                Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(2.0, 2.0)]]))
            );
            assert_eq!(
                layers[2].dataset.features[0].geometry,
                Some(Geometry::Polygon(vec![vec![vec![
                    Coord::new(0.0, 0.0),
                    Coord::new(4.0, 0.0),
                    Coord::new(4.0, 4.0),
                    Coord::new(0.0, 0.0)
                ]]]))
            );
            assert!(layers.iter().all(|l| l.dataset.features[0].attrs[0] == Value::Text("kept".into())));
            let messages: Vec<_> = layers.iter().flat_map(|l| l.report.messages.iter().map(|m| m.as_str())).collect();
            assert_eq!(
                messages,
                [
                    "a: 2 unreadable KML coordinate tuples were left out",
                    "a: 1 KML polygon hole with fewer than three usable coordinates was left out",
                    "a: 1 KML line part with fewer than two usable coordinates was left out",
                    "a: 2 excess KML Point coordinate tuples were left out"
                ]
            );
            use crate::loss::LossCode::{DroppedGeometry, DroppedRing};
            let codes: Vec<_> = layers.iter().flat_map(|l| l.report.messages.iter().map(|m| m.loss)).collect();
            assert_eq!(codes, [Some(DroppedGeometry), Some(DroppedRing), Some(DroppedGeometry), Some(DroppedGeometry)]);
        }
        let clean = read("a.kml", br#"<kml><Placemark><MultiGeometry><Point><coordinates>1,2</coordinates></Point><LineString/><LineString><coordinates> </coordinates></LineString><Polygon><outerBoundaryIs><LinearRing><coordinates>0,0 4,0 4,4 0,0</coordinates></LinearRing></outerBoundaryIs><innerBoundaryIs/><innerBoundaryIs><LinearRing><coordinates> </coordinates></LinearRing></innerBoundaryIs></Polygon></MultiGeometry></Placemark></kml>"#).unwrap();
        assert!(clean[0].report.messages.is_empty());
    }

    /// A KMZ's overlays of one picture are copied within the archive's budget; those past it are
    /// left out and counted apart from those that can't be drawn.
    #[test]
    fn overlay_pictures_are_copied_within_the_budget() {
        let overlay = r#"<GroundOverlay><Icon><href>p.png</href></Icon><LatLonBox><north>1</north><south>0</south><east>1</east><west>0</west></LatLonBox></GroundOverlay>"#;
        let doc = format!(r#"<kml xmlns="http://www.opengis.net/kml/2.2"><Document>{}</Document></kml>"#, overlay.repeat(5));
        let kmz = crate::zip::write(&[("doc.kml".to_string(), doc.clone().into_bytes()), ("p.png".to_string(), vec![7; 1000])]).unwrap();
        // Room for the archive, the document's copy and two and a half copies of the picture:
        // two are made.
        let max = (2 * doc.len() + 1000 + 2500) as u64;
        let (out, undrawn, over_budget) = ground_overlays_within("a.kmz", &kmz, max as usize).unwrap();
        assert_eq!((out.len(), undrawn, over_budget), (2, 0, 3));
        assert!(out.iter().all(|(_, p)| p.as_deref().is_some_and(|p| p.len() == 1000)));
        let (out, _, over_budget) = ground_overlays("a.kmz", &kmz).unwrap();
        assert_eq!((out.len(), over_budget), (5, 0));
    }

    const DOC: &str = r##"<?xml version="1.0" encoding="UTF-8"?>
<kml xmlns="http://www.opengis.net/kml/2.2" xmlns:gx="http://www.google.com/kml/ext/2.2">
<Document><name>Trip</name>
  <Style id="red"><LineStyle><color>ff0000ff</color><width>3</width></LineStyle><PolyStyle><color>7f00ff00</color><outline>0</outline></PolyStyle></Style>
  <Style id="pin-n"><IconStyle><color>ffff0000</color><scale>1.5</scale></IconStyle></Style>
  <StyleMap id="pin"><Pair><key>normal</key><styleUrl>#pin-n</styleUrl></Pair><Pair><key>highlight</key><styleUrl>#red</styleUrl></Pair></StyleMap>
  <Folder><name>Day 1</name>
    <Placemark><name>Start &amp; end</name><styleUrl>#pin</styleUrl><description><![CDATA[<b>Café</b>]]></description>
      <ExtendedData><Data name="rating"><value>5</value></Data><SchemaData><SimpleData name="kind">cafe</SimpleData></SchemaData></ExtendedData>
      <Point><coordinates>2.35,48.85,30</coordinates></Point></Placemark>
    <Folder><name>Walk</name>
      <Placemark><name>Route</name><styleUrl>#red</styleUrl><LineString><coordinates>2.35,48.85 2.36,48.86
        2.37,48.87</coordinates></LineString></Placemark>
    </Folder>
  </Folder>
  <Placemark><name>Park</name><Style><PolyStyle><color>ff00aa00</color></PolyStyle></Style>
    <MultiGeometry><Polygon><outerBoundaryIs><LinearRing><coordinates>0,0 1,0 1,1 0,0</coordinates></LinearRing></outerBoundaryIs>
      <innerBoundaryIs><LinearRing><coordinates>0.1,0.1 0.2,0.1 0.2,0.2 0.1,0.1</coordinates></LinearRing></innerBoundaryIs></Polygon>
      <Point><coordinates>0.5,0.5</coordinates></Point></MultiGeometry></Placemark>
  <Placemark><name>Track</name><gx:Track><when>2020-01-01T00:00:00Z</when><gx:coord>1 2 3</gx:coord><gx:coord>1.1 2.1 3</gx:coord></gx:Track></Placemark>
  <Placemark><name>Nothing</name></Placemark>
  <GroundOverlay><Icon><href>map.png</href></Icon></GroundOverlay>
</Document></kml>"##;

    /// What a placemark or track says of its place besides what is read is said once for the
    /// document, with its count and code. How Google Earth shows it, an empty element, and the
    /// details of a placemark or track left out whole are not.
    #[test]
    fn details_this_reader_doesnt_keep_are_said() {
        let doc = |content: &str| {
            format!(
                r#"<kml xmlns="http://www.opengis.net/kml/2.2" xmlns:gx="http://www.google.com/kml/ext/2.2" xmlns:atom="http://www.w3.org/2005/Atom"><Document>{content}</Document></kml>"#
            )
        };
        let point = "<Point><coordinates>1,2</coordinates></Point>";
        let lossy = doc(&format!(
            r#"<Placemark><name>a</name><TimeStamp><when>2024-07-01</when></TimeStamp><address>1 Main St</address><Snippet>hi</Snippet><atom:link href="https://example.com/a"/><atom:link href="https://example.com/b"/>{point}</Placemark>
<Placemark><TimeStamp><when>2024-07-02</when></TimeStamp><MultiGeometry>{point}<LineString><coordinates>1,2 3,4</coordinates></LineString></MultiGeometry></Placemark>
<Placemark><TimeSpan><begin>2024</begin></TimeSpan><gx:Track><when>2024-07-01T00:00:00Z</when><when>2024-07-01T00:01:00Z</when><gx:coord>1 2 0</gx:coord><gx:coord>3 4 0</gx:coord></gx:Track></Placemark>
<Placemark><phoneNumber>tel:2</phoneNumber></Placemark>
<Placemark><MultiGeometry>{point}<gx:Track><when>2024</when><gx:coord>1 2 0</gx:coord></gx:Track></MultiGeometry></Placemark>
<Folder><NetworkLink><Link><href>b.kml</href></Link></NetworkLink><NetworkLink><Url><href><![CDATA[c.kml]]></href></Url></NetworkLink></Folder>"#
        ));
        let clean = doc(&format!(
            r#"<visibility>1</visibility><open>1</open><Placemark><name>a</name><description>d</description><visibility>0</visibility><open>1</open><Snippet maxLines="0"></Snippet><address> </address><LookAt><longitude>1</longitude></LookAt><Region><LatLonAltBox><north>1</north></LatLonAltBox></Region><styleUrl>#s</styleUrl><ExtendedData><Data name="address"><value>1 Main St</value></Data></ExtendedData>{point}</Placemark>
<NetworkLink><name>n</name><Link><href> </href></Link></NetworkLink><NetworkLink/>
<NetworkLink><Style><ListStyle><ItemIcon><href>fetching.png</href></ItemIcon></ListStyle></Style><Link><href/></Link></NetworkLink>
<Placemark><atom:link href=""/><atom:link href=" "/>{point}</Placemark>
<Placemark><Camera><longitude>1</longitude></Camera><gx:Track><altitudeMode>absolute</altitudeMode><gx:coord>1 2 0</gx:coord><gx:coord>3 4 0</gx:coord></gx:Track></Placemark>"#
        ));
        let said = |file: &str, bytes: &[u8]| -> Vec<Vec<String>> {
            let dropped = Some(crate::loss::LossCode::DroppedElement);
            let layers = read(file, bytes).unwrap();
            layers
                .iter()
                .map(|l| l.report.messages.iter().filter(|m| m.loss == dropped).map(|m| m.as_str().to_string()).collect())
                .collect()
        };
        let kmz = |xml: &str| crate::zip::write(&[("doc.kml".into(), xml.as_bytes().to_vec())]).unwrap();
        for (file, lossy, clean) in [("a.kml", lossy.clone().into_bytes(), clean.clone().into_bytes()), ("a.kmz", kmz(&lossy), kmz(&clean))]
        {
            let first = vec![
                "a: KML details this reader doesn't keep were left out: TimeStamp on 2 placemarks, Snippet on 1 placemark, \
                 TimeSpan on 1 placemark, address on 1 placemark, link on 1 placemark, when on 1 track"
                    .to_string(),
                "a: 2 links to other KML files (NetworkLink) were left out; the files they name aren't read".to_string(),
            ];
            assert_eq!(said(file, &lossy), [first, Vec::new()], "{file}: once, with the first layer");
            assert_eq!(said(file, &clean), [Vec::<String>::new(), Vec::new()], "{file}");
        }
        let track = doc(
            "<Placemark><phoneNumber>tel:1</phoneNumber><gx:Track><when>2024</when><gx:coord>1 2 0</gx:coord><gx:coord>3 4 0</gx:coord><gx:angles>45 0 0</gx:angles></gx:Track></Placemark><NetworkLink><Link><href>b.kml</href></Link></NetworkLink>",
        );
        assert_eq!(
            said("t.kml", track.as_bytes()),
            [[
                "t: KML details this reader doesn't keep were left out: phoneNumber on 1 placemark, angles on 1 track, when on 1 track",
                "t: 1 link to another KML file (NetworkLink) was left out; the file it names isn't read"
            ]]
        );
    }

    #[test]
    fn duplicate_extended_data_is_counted_once_per_document() {
        let xml = r#"<kml><Document>
<Placemark><ExtendedData><Data name="n"><value>0</value></Data><Data name="n"><value>5</value></Data>
<SchemaData><SimpleData name="n">9</SimpleData><SimpleData name="kind">first</SimpleData>
<SimpleData name="kind">later</SimpleData></SchemaData></ExtendedData>
<MultiGeometry><Point><coordinates>1,2</coordinates></Point><LineString><coordinates>1,2 2,3</coordinates></LineString></MultiGeometry></Placemark>
<Placemark><ExtendedData><Data name="n"><value>7</value></Data><Data name="n"><value>8</value></Data></ExtendedData>
<Point><coordinates>3,4</coordinates></Point></Placemark>
</Document></kml>"#;
        let layers = read("duplicates.kml", xml.as_bytes()).unwrap();
        assert_eq!(layers.len(), 2);
        let messages: Vec<_> = layers.iter().flat_map(|l| &l.report.messages).collect();
        assert_eq!(
            messages.iter().map(|m| m.as_str()).collect::<Vec<_>>(),
            ["duplicates: 4 repeated ExtendedData entries in 2 placemarks were left out"]
        );
        assert_eq!(messages[0].loss, Some(crate::loss::LossCode::DroppedValue));
        for layer in &layers {
            let ds = &layer.dataset;
            assert_eq!(ds.value(0, ds.field_index("n").unwrap()), &Value::Int(0));
            assert_eq!(ds.value(0, ds.field_index("kind").unwrap()), &Value::Text("first".into()));
        }
        assert_eq!(layers[0].dataset.value(1, layers[0].dataset.field_index("n").unwrap()), &Value::Int(7));
    }

    /// Extended data past the column cap is said by the layers whose placemarks held it, and a
    /// declared name no placemark holds by every layer.
    #[test]
    fn each_layer_alone_says_its_own_names_past_the_column_cap() {
        let data = (0..MAX_KEYS).map(|i| format!("<Data name=\"k{i}\"><value>1</value></Data>")).collect::<String>();
        let schema = (0..=MAX_KEYS).map(|i| format!("<SimpleField name=\"k{i}\" type=\"string\"/>")).collect::<String>();
        for (schema, extra, said) in [
            (String::new(), "", [false, false]),
            (String::new(), "<Data name=\"extra\"><value>1</value></Data>", [false, true]),
            (format!("<Schema name=\"s\" id=\"s\">{schema}</Schema>"), "", [true, true]),
        ] {
            let xml = format!(
                "<kml><Document>{schema}<Placemark><ExtendedData>{data}</ExtendedData><Point><coordinates>1,2</coordinates></Point></Placemark>\
                 <Placemark><ExtendedData>{extra}</ExtendedData><LineString><coordinates>0,0 1,1</coordinates></LineString></Placemark></Document></kml>"
            );
            let layers = read("cap.kml", xml.as_bytes()).unwrap();
            let says = |r: &ReadReport| r.messages.iter().any(|m| m.contains("distinct names"));
            let alone: Vec<_> = layers.iter().map(|l| says(l.report.alone.as_ref().unwrap())).collect();
            assert_eq!(alone, said);
            assert_eq!(says(&layers[0].report), said.contains(&true));
        }
    }

    #[test]
    fn repeated_names_past_the_column_cap_are_counted() {
        let mut first = String::from("<Placemark><ExtendedData>");
        for i in 0..MAX_KEYS {
            first.push_str(&format!("<Data name=\"k{i}\"><value>1</value></Data>"));
        }
        first.push_str("</ExtendedData><Point><coordinates>1,2</coordinates></Point></Placemark>");
        let over = |extra: &str| {
            format!(
                "<kml><Document>{first}<Placemark><ExtendedData>{extra}</ExtendedData>\
                 <Point><coordinates>3,4</coordinates></Point></Placemark></Document></kml>"
            )
        };
        let twice = over("<Data name=\"extra\"><value>1</value></Data><Data name=\"extra\"><value>2</value></Data>");
        let layers = read("cap.kml", twice.as_bytes()).unwrap();
        let messages: Vec<_> = layers.iter().flat_map(|l| &l.report.messages).collect();
        assert!(messages.iter().any(|m| m.contains("1 repeated ExtendedData entries in 1 placemarks")), "{messages:?}");
        assert!(messages.iter().any(|m| m.contains("distinct names")), "the cap is still said: {messages:?}");
        assert_eq!(layers[0].dataset.fields.len() - layers[0].dataset.field_index("k0").unwrap(), MAX_KEYS);
        // Once past the cap is the cap only, not a repeat.
        let once = over("<Data name=\"extra\"><value>1</value></Data>");
        let layers = read("cap.kml", once.as_bytes()).unwrap();
        let messages: Vec<_> = layers.iter().flat_map(|l| &l.report.messages).collect();
        assert!(!messages.iter().any(|m| m.contains("repeated")), "{messages:?}");
        assert!(messages.iter().any(|m| m.contains("distinct names")), "{messages:?}");
    }

    /// Schema-only headers fill remaining capacity after populated data, regardless of their
    /// earlier position in the document; the omitted headers are still reported.
    #[test]
    fn declared_empty_headers_do_not_displace_populated_kml_keys() {
        let fields = (0..=MAX_KEYS).map(|i| format!("<SimpleField name=\"empty{i}\" type=\"string\"/>")).collect::<String>();
        let xml = format!(
            "<kml><Document><Schema id=\"fields\">{fields}</Schema><Placemark><ExtendedData><Data name=\"important\"><value>7</value></Data></ExtendedData><Point><coordinates>1,2</coordinates></Point></Placemark></Document></kml>"
        );
        let layer = read("capped.kml", xml.as_bytes()).unwrap().remove(0);
        let column = layer.dataset.field_index("important").unwrap();
        assert_eq!(layer.dataset.value(0, column), &Value::Int(7));
        assert_eq!(layer.dataset.fields.len(), 4 + MAX_KEYS);
        assert!(layer.report.messages.iter().any(|n| n.contains("distinct names")), "{:?}", layer.report.messages);
    }

    #[test]
    fn distinct_extended_data_keys_across_placemarks_are_clean() {
        let xml = r#"<kml><Document><Placemark><ExtendedData><Data name="n"><value>0</value></Data>
<SchemaData><SimpleData name="kind">cafe</SimpleData></SchemaData></ExtendedData><Point><coordinates>1,2</coordinates></Point></Placemark>
<Placemark><ExtendedData><Data name="n"><value>5</value></Data></ExtendedData><Point><coordinates>3,4</coordinates></Point></Placemark>
</Document></kml>"#;
        let layers = read("clean.kml", xml.as_bytes()).unwrap();
        assert!(layers.iter().all(|l| l.report.messages.is_empty()));
        assert_eq!(layers[0].dataset.features.len(), 2);
    }

    #[test]
    fn digits_a_number_cannot_hold_stay_text() {
        let doc = r#"<kml><Document><Placemark><ExtendedData><Data name="id"><value>12345678901234567891</value></Data>
            </ExtendedData><Point><coordinates>1,2</coordinates></Point></Placemark></Document></kml>"#;
        let layers = read("ids.kml", doc.as_bytes()).unwrap();
        let ds = &layers[0].dataset;
        let id = ds.field_index("id").unwrap();
        assert_eq!(ds.value(0, id), &Value::Text("12345678901234567891".into()));
    }

    /// A local schema keeps numeric-looking house numbers as text, including padding.
    #[test]
    fn local_kml_schema_strings_keep_their_spelling() {
        let xml = br##"<kml><Document>
          <Placemark><ExtendedData><SchemaData schemaUrl="#permits">
            <SimpleData name="House"> 12 </SimpleData><SimpleData name="sequence">7</SimpleData>
          </SchemaData></ExtendedData><Point><coordinates>1,2</coordinates></Point></Placemark>
          <Placemark><ExtendedData><SchemaData schemaUrl="#roads">
            <SimpleData name="House">42</SimpleData>
          </SchemaData></ExtendedData><LineString><coordinates>1,2 3,4</coordinates></LineString></Placemark>
          <Schema id="permits"><SimpleField name="House" type="string"/><SimpleField name="sequence" type="int"/></Schema>
          <Schema id="roads"><SimpleField name="House" type="int"/></Schema>
        </Document></kml>"##;
        let layers = read("permits.kml", xml).unwrap();
        let points = &layers[0].dataset;
        let house = points.field_index("House").unwrap();
        assert_eq!(points.fields[house].ty, FieldType::Text);
        assert_eq!(points.value(0, house), &Value::Text(" 12 ".into()));
        assert_eq!(points.value(0, points.field_index("sequence").unwrap()), &Value::Int(7));
        let lines = &layers[1].dataset;
        assert_eq!(lines.value(0, lines.field_index("House").unwrap()), &Value::Int(42));
        assert!(layers.iter().all(|layer| layer.report.messages.is_empty()));
    }

    /// An indented file's line breaks around a value aren't in it, and a value of one layer declared
    /// `string` makes the layer's column text.
    #[test]
    fn local_kml_schema_strings_leave_out_the_files_indentation() {
        let place = |schema: &str, house: &str| {
            format!(
                "<Placemark><ExtendedData><SchemaData schemaUrl=\"#{schema}\"><SimpleData name=\"House\">{house}</SimpleData></SchemaData></ExtendedData><Point><coordinates>1,2</coordinates></Point></Placemark>"
            )
        };
        let values = ["\n            012\n          ", " 12 ", "\n ", "a\nb", "\n  12 "];
        let places: String = values.iter().map(|v| place("permits", v)).collect();
        let xml = format!(
            "<kml><Document><Schema id=\"permits\"><SimpleField name=\"House\" type=\"string\"/></Schema><Schema id=\"other\"><SimpleField name=\"House\" type=\"int\"/></Schema>{places}{}</Document></kml>",
            place("other", "7")
        );
        let layers = read("permits.kml", xml.as_bytes()).unwrap();
        let ds = &layers[0].dataset;
        let house = ds.field_index("House").unwrap();
        assert_eq!(ds.fields[house].ty, FieldType::Text);
        let read: Vec<String> = (0..6).map(|r| ds.value(r, house).to_string()).collect();
        assert_eq!(read, ["012", " 12 ", "", "a\nb", "12 ", "7"]);
    }

    #[test]
    fn source_ids_and_declared_empty_columns_survive_kml_round_trips() {
        let xml = r##"<kml><Document><Schema id="fields"><SimpleField name="empty" type="string"/></Schema>
          <Placemark id="Permits.001"><ExtendedData><SchemaData schemaUrl="#fields"/></ExtendedData><Point><coordinates>1,2</coordinates></Point></Placemark>
          <Placemark id="Permits.002"><Point><coordinates>3,4</coordinates></Point></Placemark></Document></kml>"##;
        let layer = read("permits.kml", xml.as_bytes()).unwrap().remove(0);
        let ds = &layer.dataset;
        let id = ds.field_index("id").expect("keep the original opaque identifier");
        assert_eq!(ds.fields[id].ty, FieldType::Text);
        assert_eq!(ds.value(0, id), &Value::Text("Permits.001".into()));
        assert_eq!(ds.value(1, id), &Value::Text("Permits.002".into()));
        let empty = ds.field_index("empty").expect("keep a declared field with no populated values");
        assert_eq!(ds.value(0, empty), &Value::Null);
        assert_eq!(ds.value(1, empty), &Value::Null);
        assert!(layer.report.messages.is_empty());
        let exported = crate::interop::to_kml(ds, None).unwrap();
        let back = read("again.kml", exported.as_bytes()).unwrap().remove(0);
        assert!(back.dataset.field_index("id_1").is_none());
        assert_eq!(back.dataset.value(0, back.dataset.field_index("id").unwrap()), &Value::Text("Permits.001".into()));
        assert!(back.dataset.field_index("empty").is_some());
    }

    /// The first placemark names the columns it has no value for; the ones after it don't.
    #[test]
    fn columns_with_no_value_are_named_once_and_survive_a_kml_round_trip() {
        let fields = ["never", "later", "Shape.STArea()"].map(|n| Field::new(n, FieldType::Text)).to_vec();
        let mut ds = Dataset::new("t", GeometryType::Point, fields);
        ds.push(None, vec![Value::Null, Value::Text("no place".into()), Value::Null]);
        for (x, later) in [(1.0, Value::Null), (2.0, Value::Text("b".into())), (3.0, Value::Null)] {
            ds.push(Some(Geometry::Point(Coord::new(x, 2.0))), vec![Value::Null, later, Value::Text("5 ha".into())]);
        }
        let xml = crate::interop::to_kml(&ds, None).unwrap();
        assert_eq!(xml.matches("<Data name=\"never\"/>").count(), 1, "{xml}");
        assert_eq!(xml.matches("<Data name=\"later\"/>").count(), 1, "{xml}");
        assert!(!xml.contains("<Schema"));
        let back = read("t.kml", xml.as_bytes()).unwrap().remove(0);
        assert!(back.report.messages.is_empty(), "{:?}", back.report.messages);
        let column = |name: &str| {
            let at = back.dataset.field_index(name).unwrap();
            (0..3).map(|row| back.dataset.value(row, at).to_value()).collect::<Vec<_>>()
        };
        assert_eq!(column("never"), [Value::Null, Value::Null, Value::Null]);
        assert_eq!(column("later"), [Value::Null, Value::Text("b".into()), Value::Null]);
        assert_eq!(column("Shape.STArea()")[0], Value::Text("5 ha".into()));
    }

    /// With no placemark to name the columns in, a `Schema` does.
    #[test]
    fn a_kml_without_placemarks_still_names_its_columns() {
        let mut ds = Dataset::new("t", GeometryType::Point, vec![Field::new("a b", FieldType::Text)]);
        for _ in 0..2 {
            let xml = crate::interop::to_kml(&ds, None).unwrap();
            assert!(xml.contains("<SimpleField name=\"a b\" type=\"string\"/>"), "{xml}");
            ds.push(None, vec![Value::Text("no place".into())]);
        }
    }

    /// In any file, a `Data` without a value is null, and a value given for its name elsewhere counts.
    #[test]
    fn data_without_a_value_names_a_column_and_gives_none() {
        let xml = br#"<kml><Document>
          <Placemark><ExtendedData><Data name="k"/><Data name="k"><value>7</value></Data><Data name="only"/></ExtendedData><Point><coordinates>1,2</coordinates></Point></Placemark>
          <Placemark><ExtendedData><Data name="k"/><Data name="e"><value></value></Data></ExtendedData><Point><coordinates>3,4</coordinates></Point></Placemark>
        </Document></kml>"#;
        let layer = read("t.kml", xml).unwrap().remove(0);
        assert!(layer.report.messages.is_empty(), "{:?}", layer.report.messages);
        let ds = &layer.dataset;
        let value = |row, name: &str| ds.value(row, ds.field_index(name).unwrap()).to_value();
        assert_eq!([value(0, "k"), value(1, "k")], [Value::Int(7), Value::Null]);
        assert_eq!([value(0, "only"), value(1, "only")], [Value::Null, Value::Null]);
    }

    /// Numeric-looking source identifiers are opaque text even when an accepted input id is
    /// not an XML ID; exporting it as ordinary untyped Data must not change its spelling.
    #[test]
    fn numeric_source_identifiers_stay_text_in_kml_and_kmz_round_trips() {
        let ids = ["123", "1e3", "-7", " 1e3 "];
        let placemarks = ids
            .iter()
            .map(|id| format!("<Placemark id=\"{id}\"><Point><coordinates>1,2</coordinates></Point></Placemark>"))
            .collect::<String>();
        let source = format!("<kml>{placemarks}</kml>");
        let layer = read("source.kml", source.as_bytes()).unwrap().remove(0);
        let xml = crate::interop::to_kml(&layer.dataset, None).unwrap();
        for ext in ["kml", "kmz"] {
            let bytes = if ext == "kmz" {
                crate::zip::write(&[("doc.kml".into(), xml.as_bytes().to_vec())]).unwrap()
            } else {
                xml.as_bytes().to_vec()
            };
            let back = read(&format!("again.{ext}"), &bytes).unwrap().remove(0);
            let id = back.dataset.field_index("id").unwrap();
            assert_eq!(back.dataset.fields[id].ty, FieldType::Text);
            for (row, value) in ids.iter().enumerate() {
                assert_eq!(back.dataset.value(row, id), &Value::Text((*value).into()));
            }
        }
        let untyped = br#"<kml><Placemark><ExtendedData><Data name="id"><value>123</value></Data></ExtendedData><Point><coordinates>1,2</coordinates></Point></Placemark></kml>"#;
        let plain = read("plain.kml", untyped).unwrap().remove(0);
        assert_eq!(plain.dataset.value(0, plain.dataset.field_index("id").unwrap()), &Value::Int(123));
    }

    /// Type annotations use namespace identities, and apply to their exact data key rather
    /// than every column sharing a case-insensitive spelling.
    #[test]
    fn explicit_kml_strings_resolve_namespaces_without_typing_other_keys() {
        let xml =
            br#"<kml xmlns:i="http://www.w3.org/2001/XMLSchema-instance" xmlns:t="http://www.w3.org/2001/XMLSchema" xmlns:fake="urn:other">
          <Placemark><ExtendedData>
            <Data name="id"><value i:type="t:string"> 1e3 </value></Data>
            <Data name="ID"><value>7</value></Data>
            <Data name="other"><value i:type="fake:string">9</value></Data>
          </ExtendedData><Point><coordinates>1,2</coordinates></Point></Placemark></kml>"#;
        let layer = read("typed.kml", xml).unwrap().remove(0);
        assert_eq!(layer.dataset.value(0, layer.dataset.field_index("id").unwrap()), &Value::Text(" 1e3 ".into()));
        assert_eq!(layer.dataset.value(0, layer.dataset.fields.iter().position(|f| f.name == "ID").unwrap()), &Value::Int(7));
        assert_eq!(layer.dataset.value(0, layer.dataset.field_index("other").unwrap()), &Value::Int(9));
    }

    /// Skipped placemarks and other geometry layers cannot determine a retained column's type.
    #[test]
    fn explicit_kml_string_types_follow_retained_geometry_layers() {
        let point = "<Point><coordinates>1,2</coordinates></Point>";
        let line = "<LineString><coordinates>1,2 2,3</coordinates></LineString>";
        let polygon =
            "<Polygon><outerBoundaryIs><LinearRing><coordinates>0,0 1,0 0,1 0,0</coordinates></LinearRing></outerBoundaryIs></Polygon>";
        for (typed_geometry, plain_geometry, plain_kind) in [
            ("", point, GeometryType::Point),
            ("", line, GeometryType::Polyline),
            ("", polygon, GeometryType::Polygon),
            (point, line, GeometryType::Polyline),
            (line, polygon, GeometryType::Polygon),
        ] {
            let xml = format!(
                r#"<kml xmlns:i="http://www.w3.org/2001/XMLSchema-instance" xmlns:t="http://www.w3.org/2001/XMLSchema">
              <Placemark><ExtendedData><Data name="code"><value i:type="t:string"> 1e3 </value></Data></ExtendedData>{typed_geometry}</Placemark>
              <Placemark><ExtendedData><Data name="code"><value>7</value></Data></ExtendedData>{plain_geometry}</Placemark></kml>"#
            );
            let layers = read("kinds.kml", xml.as_bytes()).unwrap();
            let plain = &layers.iter().find(|layer| layer.dataset.geometry_type == plain_kind).unwrap().dataset;
            assert_eq!(plain.value(0, plain.field_index("code").unwrap()), &Value::Int(7));
            if !typed_geometry.is_empty() {
                let typed = &layers.iter().find(|layer| layer.dataset.geometry_type != plain_kind).unwrap().dataset;
                assert_eq!(typed.value(0, typed.field_index("code").unwrap()), &Value::Text(" 1e3 ".into()));
            }
        }
    }

    /// A missing XML id is null, while explicitly empty extended data is present text. Only
    /// present, equal identifiers coalesce; retaining both columns reports the collision.
    #[test]
    fn empty_kml_data_identifier_does_not_repeat_an_absent_xml_identifier() {
        let xml = br#"<kml xmlns:i="http://www.w3.org/2001/XMLSchema-instance" xmlns:t="http://www.w3.org/2001/XMLSchema">
          <Placemark id="A"><ExtendedData><Data name="id"><value i:type="t:string">A</value></Data></ExtendedData><Point><coordinates>1,2</coordinates></Point></Placemark>
          <Placemark><ExtendedData><Data name="id"><value i:type="t:string"></value></Data></ExtendedData><Point><coordinates>3,4</coordinates></Point></Placemark></kml>"#;
        let layer = read("ids.kml", xml).unwrap().remove(0);
        let ds = &layer.dataset;
        assert_eq!(ds.value(1, ds.field_index("id").unwrap()), &Value::Null);
        let data = ds.field_index("id_1").expect("empty data differs from an absent source id");
        assert_eq!(ds.value(0, data), &Value::Text("A".into()));
        assert_eq!(ds.value(1, data), &Value::Text(String::new()));
        assert_eq!(layer.report.messages.iter().filter(|n| n.contains("'id' → 'id_1'")).count(), 1);
    }

    #[test]
    fn source_id_collision_keeps_both_distinct_values_and_names_the_rename() {
        let xml = br#"<kml><Placemark id="Permits.001"><ExtendedData><Data name="id"><value>different</value></Data></ExtendedData><Point><coordinates>1,2</coordinates></Point></Placemark></kml>"#;
        let layer = read("permits.kml", xml).unwrap().remove(0);
        assert_eq!(layer.dataset.value(0, layer.dataset.field_index("id").unwrap()), &Value::Text("Permits.001".into()));
        assert_eq!(layer.dataset.value(0, layer.dataset.field_index("id_1").unwrap()), &Value::Text("different".into()));
        assert_eq!(layer.report.messages.len(), 1);
        assert!(layer.report.messages[0].contains("'id' → 'id_1'"));
    }

    /// `fill` and `outline` are `xsd:boolean`s in the KML 2.2 schema: `false` turns them off as `0`
    /// does, and `true` leaves them on.
    #[test]
    fn fill_and_outline_read_false_as_off() {
        let doc = r##"<kml xmlns="http://www.opengis.net/kml/2.2"><Document>
  <Style id="hollow"><PolyStyle><fill>false</fill><outline>false</outline></PolyStyle></Style>
  <Style id="solid"><PolyStyle><fill>true</fill><outline>1</outline></PolyStyle></Style>
  <Placemark><styleUrl>#hollow</styleUrl><Polygon><outerBoundaryIs><LinearRing><coordinates>0,0 1,0 1,1 0,0</coordinates></LinearRing></outerBoundaryIs></Polygon></Placemark>
  <Placemark><styleUrl>#solid</styleUrl><Polygon><outerBoundaryIs><LinearRing><coordinates>0,0 1,0 1,1 0,0</coordinates></LinearRing></outerBoundaryIs></Polygon></Placemark>
</Document></kml>"##;
        let layers = read("a.kml", doc.as_bytes()).unwrap();
        let style = |id: &str| layers[0].styles.iter().find(|(s, _)| s == id).unwrap().1;
        assert_eq!((style("hollow").filled, style("hollow").outlined), (false, false));
        assert_eq!((style("solid").filled, style("solid").outlined), (true, true));
    }

    #[test]
    fn reads_placemarks_folders_data_and_styles() {
        let layers = read("trip.kml", DOC.as_bytes()).unwrap();
        let names: Vec<&str> = layers.iter().map(|l| l.dataset.name.as_str()).collect();
        assert_eq!(names, ["trip points", "trip lines", "trip polygons"]);
        let pts = &layers[0];
        let ds = &pts.dataset;
        assert_eq!(ds.features.len(), 2, "the start and the park's point");
        let f = |n: &str| ds.field_index(n).unwrap();
        assert_eq!(ds.value(0, f("name")), &Value::Text("Start & end".into()));
        assert_eq!(ds.value(0, f("description")), &Value::Text("<b>Café</b>".into()));
        assert_eq!(ds.value(0, f("folder")), &Value::Text("Day 1".into()));
        assert_eq!(ds.value(0, f("rating")), &Value::Int(5), "a whole-number column is typed");
        assert_eq!(ds.value(0, f("kind")), &Value::Text("cafe".into()));
        // The style map resolves to its normal style.
        assert_eq!(ds.value(0, f("style")), &Value::Text("pin-n".into()));
        let pin = pts.styles.iter().find(|(id, _)| id == "pin-n").unwrap().1;
        assert_eq!(pin.icon, Some([0, 0, 255, 255]));
        assert_eq!(pin.scale, Some(1.5));
        assert_eq!(pts.report.skipped, 1);
        assert!(layers.iter().all(|l| !l.dataset.zm_dropped));
        assert_eq!(ds.features.zm(0).as_deref().and_then(crate::Zm::z), Some([30.0].as_slice()));
        assert_eq!(layers[1].dataset.features.zm(1).as_deref().and_then(crate::Zm::z), Some([3.0, 3.0].as_slice()));
        // The ground overlay has no box: it can't be laid out.
        let (overlays, undrawn, over_budget) = ground_overlays("t.kml", DOC.as_bytes()).unwrap();
        assert_eq!((overlays.len(), undrawn, over_budget), (0, 1, 0));

        let lines = &layers[1].dataset;
        assert_eq!(lines.features.len(), 2, "the route and the track");
        assert_eq!(lines.value(0, lines.field_index("folder").unwrap()), &Value::Text("Day 1 / Walk".into()));
        let red = layers[1].styles.iter().find(|(id, _)| id == "red").unwrap().1;
        assert_eq!((red.stroke, red.width), (Some([255, 0, 0, 255]), Some(3.0)));
        assert!(matches!(&lines.features[1].geometry, Some(Geometry::Line(p)) if p[0].len() == 2));

        let polys = &layers[2];
        assert!(matches!(&polys.dataset.features[0].geometry, Some(Geometry::Polygon(p)) if p[0].len() == 2));
        let style = polys.dataset.value(0, polys.dataset.field_index("style").unwrap()).to_string();
        assert_eq!(style, "#inline-1");
        assert_eq!(polys.styles[0].1.fill, Some([0, 170, 0, 255]));
    }

    #[test]
    fn exported_text_descriptions_keep_their_column_on_repeated_kml_and_kmz_round_trips() {
        let descriptions = [
            Some("<b>Café & \"river\"</b>\nSecond line"),
            Some("]]> <plain> & text"),
            Some("a\rb"),
            Some("a\r\nb"),
            Some("a\u{7f}b\u{85}c\u{9f}"),
            Some(" padded \n"),
            Some("\t  \r\n "),
            Some(""),
            None,
        ];
        for ext in ["kml", "kmz"] {
            let mut ds = Dataset::new(
                "places",
                GeometryType::Point,
                vec![Field::new("name", FieldType::Text), Field::new("description", FieldType::Text)],
            );
            for (row, description) in descriptions.iter().enumerate() {
                ds.push(
                    Some(Geometry::Point(Coord::new(row as f64, 2.0))),
                    vec![Value::Text(format!("Place {row}")), description.map(|v| Value::Text(v.into())).unwrap_or_default()],
                );
            }
            for _ in 0..3 {
                let xml = crate::interop::to_kml(&ds, Some(0)).unwrap();
                let doc = roxmltree::Document::parse(&xml).unwrap();
                let placemarks: Vec<_> =
                    doc.descendants().filter(|n| n.has_tag_name(("http://www.opengis.net/kml/2.2", "Placemark"))).collect();
                for (pm, expected) in placemarks.iter().zip(descriptions) {
                    assert_eq!(child(pm, "description").map(|n| raw_text_of(&n)).as_deref(), expected);
                }
                let (bytes, skipped) = crate::io::write_bytes(&ds, ext).unwrap();
                assert_eq!(skipped, 0);
                let layers = read(&format!("places.{ext}"), &bytes).unwrap();
                assert_eq!(layers.len(), 1);
                let layer = &layers[0];
                assert!(layer.report.messages.is_empty(), "{ext}: {:?}", layer.report.messages);
                let back = &layer.dataset;
                assert!(back.field_index("description_1").is_none());
                let fi = back.field_index("description").unwrap();
                for (row, expected) in descriptions.iter().enumerate() {
                    let expected = expected.map(|v| Value::Text(v.into())).unwrap_or_default();
                    assert_eq!(back.value(row, fi), &expected, "{ext}, row {row}");
                }
                ds = back.clone();
            }
        }
    }

    /// Names, field names and values are held as they are or refused with a count, like a
    /// description: never cleaned without a word, and never written as XML that can't be read.
    #[test]
    fn unrepresentable_characters_elsewhere_are_refused_and_legal_ones_kept() {
        let layer = |name: &str, value: &str| {
            let mut ds =
                Dataset::new("places", GeometryType::Point, vec![Field::new("name", FieldType::Text), Field::new("note", FieldType::Text)]);
            ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Value::Text(name.into()), Value::Text(value.into())]);
            ds
        };
        let error = crate::interop::to_kml(&layer("ok", "a\u{1}b\u{ffff}c"), Some(0)).unwrap_err().to_string();
        assert!(error.contains("field 'note': 2 character(s)") && error.contains("U+0001"), "{error}");
        let error = crate::interop::to_kml(&layer("a\u{fffe}", "ok"), Some(0)).unwrap_err().to_string();
        assert!(error.contains("'name': 1 character(s)") && error.contains("U+FFFE"), "{error}");
        let error = crate::interop::to_gpx(&layer("a\u{1}", "ok"), Some(0)).unwrap_err().to_string();
        assert!(error.starts_with("GPX: places") && error.contains("name: 1 character(s)"), "{error}");
        let mut bad_field = layer("ok", "ok");
        bad_field.fields[1].name = "n\u{2}".into();
        assert!(crate::interop::to_kml(&bad_field, Some(0)).unwrap_err().to_string().contains("field name"));
        // Characters XML 1.0 holds (DEL, C1 controls) are kept, and the file reads back.
        let legal = "a\u{7f}b\u{85}c";
        let xml = crate::interop::to_kml(&layer(legal, legal), Some(0)).unwrap();
        roxmltree::Document::parse(&xml).unwrap();
        let back = read("places.kml", xml.as_bytes()).unwrap();
        let ds = &back[0].dataset;
        assert_eq!(ds.value(0, ds.field_index("note").unwrap()), &Value::Text(legal.into()));
        roxmltree::Document::parse(&crate::interop::to_gpx(&layer(legal, legal), Some(0)).unwrap()).unwrap();
    }

    #[test]
    fn unrepresentable_description_characters_are_refused_with_their_count_and_location() {
        for bad in ['\0', '\u{b}', '\u{1b}', '\u{1f}', '\u{fffe}', '\u{ffff}'] {
            let mut ds = Dataset::new("places", GeometryType::Point, vec![Field::new("description", FieldType::Text)]);
            ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Value::Text(format!("a{bad}b{bad}c"))]);
            let error = crate::interop::to_kml(&ds, None).unwrap_err().to_string();
            assert!(error.contains("places") && error.contains(&format!("feature id {}", ds.features[0].id)), "{error}");
            assert!(error.contains("description: 2 character(s)") && error.contains(&format!("U+{:04X}", bad as u32)), "{error}");
            for ext in ["kml", "kmz"] {
                assert_eq!(crate::io::write_bytes(&ds, ext).unwrap_err().to_string(), error);
            }
        }
    }

    #[test]
    fn description_copies_keep_whitespace_in_data_and_simple_data() {
        for copy in [
            "<Data name=\"description\"><value> padded &#13;\n</value></Data>",
            "<SchemaData><SimpleData name=\"description\"> padded &#13;\n</SimpleData></SchemaData>",
        ] {
            let xml = format!(
                "<kml><Placemark><description> padded &#13;\n</description><ExtendedData>{copy}</ExtendedData><Point><coordinates>1,2</coordinates></Point></Placemark></kml>"
            );
            let layers = read("spaces.kml", xml.as_bytes()).unwrap();
            let layer = &layers[0];
            assert!(layer.report.messages.is_empty(), "{:?}", layer.report.messages);
            let ds = &layer.dataset;
            assert_eq!(ds.value(0, ds.field_index("description").unwrap()), &Value::Text(" padded \r\n".into()));
            assert!(ds.field_index("description_1").is_none());
        }
    }

    #[test]
    fn exported_case_variant_descriptions_stay_distinct_from_the_canonical_column() {
        for variant in ["Description", "DESCRIPTION"] {
            for other in ["Keep case", "Another value"] {
                for ext in ["kml", "kmz"] {
                    let mut ds = Dataset::new(
                        "places",
                        GeometryType::Point,
                        vec![
                            Field::new("name", FieldType::Text),
                            Field::new("description", FieldType::Text),
                            Field::new(variant, FieldType::Text),
                        ],
                    );
                    ds.push(
                        Some(Geometry::Point(Coord::new(1.0, 2.0))),
                        vec![Value::Text("Place".into()), Value::Text("Keep case".into()), Value::Text(other.into())],
                    );
                    let (bytes, _) = crate::io::write_bytes(&ds, ext).unwrap();
                    let layers = read(&format!("places.{ext}"), &bytes).unwrap();
                    let layer = &layers[0];
                    let back = &layer.dataset;
                    assert_eq!(back.value(0, back.field_index("description").unwrap()), &Value::Text("Keep case".into()));
                    assert_eq!(back.value(0, back.field_index(&format!("{variant}_1")).unwrap()), &Value::Text(other.into()));
                    assert_eq!(layer.report.messages.len(), 1, "{:?}", layer.report.messages);
                    assert!(layer.report.messages[0].contains(&format!("'{variant}' → '{variant}_1'")), "{:?}", layer.report.messages);
                }
            }
        }
    }

    #[test]
    fn exported_other_reserved_columns_still_report_their_collisions() {
        for (name, ty, value) in [
            ("description", FieldType::Double, Value::Float(2.5)),
            ("Description", FieldType::Text, Value::Text("Keep case".into())),
            ("folder", FieldType::Text, Value::Text("My folder".into())),
            ("style", FieldType::Text, Value::Text("My style".into())),
        ] {
            let mut ds = Dataset::new("places", GeometryType::Point, vec![Field::new(name, ty)]);
            ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![value.clone()]);
            let xml = crate::interop::to_kml(&ds, None).unwrap();
            assert!(!xml.contains("<description>"), "{xml}");
            let layers = read("places.kml", xml.as_bytes()).unwrap();
            let layer = &layers[0];
            let fi = layer.dataset.field_index(&format!("{name}_1")).unwrap();
            assert_eq!(layer.dataset.value(0, fi), &value);
            assert_eq!(layer.report.messages.len(), 1, "{:?}", layer.report.messages);
            assert!(layer.report.messages[0].contains("renamed"), "{:?}", layer.report.messages);
        }
    }

    #[test]
    fn extended_data_named_like_a_fixed_column_is_kept_under_a_free_name() {
        // `name` becomes the placemark's name and, like every field, extended data too; `NAME`
        // clashes with the name column ignoring case but holds something else.
        let mut ds =
            Dataset::new("t", GeometryType::Point, vec![Field::new("name", FieldType::Double), Field::new("NAME", FieldType::Integer)]);
        ds.push_next(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Value::Float(0.0), Value::Int(1)]);
        let kml = crate::interop::to_kml(&ds, crate::io::name_field(&ds)).unwrap();
        let layers = read("t.kml", kml.as_bytes()).unwrap();
        let (back, report) = (&layers[0].dataset, &layers[0].report);
        let names: Vec<&str> = back.fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["name", "description", "folder", "style", "NAME_1"], "the copy of the name isn't a column of its own");
        assert_eq!(back.value(0, 0), &Value::Text("0".into()));
        assert_eq!(back.value(0, 4), &Value::Int(1));
        assert_eq!(
            report.messages,
            [
                "t: 1 extended data name was renamed, as RustGIS gives every placemark a name, description, folder and style column: 'NAME' → 'NAME_1'"
            ]
        );

        // Without a clash, nothing is said.
        let layers = read("trip.kml", DOC.as_bytes()).unwrap();
        assert!(layers[0].report.messages.iter().all(|m| !m.contains("renamed")), "{:?}", layers[0].report.messages);
    }

    #[test]
    fn equal_name_fields_keep_separate_columns_on_a_kml_round_trip() {
        let mut ds =
            Dataset::new("places", GeometryType::Point, vec![Field::new("NAME", FieldType::Text), Field::new("name", FieldType::Text)]);
        ds.push_next(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::Text("Port".into()), Value::Text("Port".into())]);
        let kml = crate::interop::to_kml(&ds, crate::io::name_field(&ds)).unwrap();
        let layers = read("places.kml", kml.as_bytes()).unwrap();
        let back = &layers[0].dataset;
        for field in ["name", "name_1"] {
            let index = back.fields.iter().position(|f| f.name == field).expect(field);
            assert_eq!(back.value(0, index), &Value::Text("Port".into()));
        }
        assert!(layers[0].report.messages.iter().any(|m| m.contains("'name' → 'name_1'")));
    }

    /// A schema-only `Description`, which can't stand in for the fixed description column, keeps
    /// its empty column, so an all-empty field the KML writer declares reads back.
    #[test]
    fn a_schema_only_description_variant_keeps_its_column() {
        let doc = r#"<kml xmlns="http://www.opengis.net/kml/2.2"><Document>
            <Schema name="s" id="s"><SimpleField name="Description" type="string"/></Schema>
            <Placemark><name>Port</name><Point><coordinates>1,2</coordinates></Point></Placemark></Document></kml>"#;
        let layers = read("places.kml", doc.as_bytes()).unwrap();
        let names: Vec<&str> = layers[0].dataset.fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["name", "description", "folder", "style", "Description_1"]);
    }

    /// A schema type written with a prefix keeps its column as text, as `string` does.
    #[test]
    fn a_prefixed_schema_string_type_keeps_its_column_as_text() {
        for ty in ["string", "xs:string", " string "] {
            let doc = format!(
                r##"<kml xmlns="http://www.opengis.net/kml/2.2"><Document>
                <Schema name="s" id="s"><SimpleField name="code" type="{ty}"/></Schema>
                <Placemark><ExtendedData><SchemaData schemaUrl="#s"><SimpleData name="code">007</SimpleData></SchemaData></ExtendedData>
                <Point><coordinates>1,2</coordinates></Point></Placemark></Document></kml>"##
            );
            let layers = read("codes.kml", doc.as_bytes()).unwrap();
            let ds = &layers[0].dataset;
            let k = ds.fields.iter().position(|f| f.name == "code").unwrap();
            assert_eq!(ds.fields[k].ty, FieldType::Text, "{ty:?}");
            assert_eq!(ds.value(0, k), &Value::Text("007".into()), "{ty:?}");
        }
    }

    #[test]
    fn three_equal_name_fields_keep_separate_columns_on_a_kml_round_trip() {
        let mut ds = Dataset::new(
            "places",
            GeometryType::Point,
            vec![Field::new("NAME", FieldType::Text), Field::new("name", FieldType::Text), Field::new("Name", FieldType::Text)],
        );
        ds.push_next(
            Some(Geometry::Point(Coord::new(0.0, 0.0))),
            vec![Value::Text("Port".into()), Value::Text("Port".into()), Value::Text("Port".into())],
        );
        let kml = crate::interop::to_kml(&ds, crate::io::name_field(&ds)).unwrap();
        let layers = read("places.kml", kml.as_bytes()).unwrap();
        let back = &layers[0].dataset;
        for field in ["name", "name_1", "Name_2"] {
            let index = back.fields.iter().position(|f| f.name == field).expect(field);
            assert_eq!(back.value(0, index), &Value::Text("Port".into()));
        }
    }

    #[test]
    fn kmz_and_hostile_input() {
        let kmz = crate::zip::write(&[("files/x.png".into(), vec![1, 2]), ("doc.kml".into(), DOC.as_bytes().to_vec())]).unwrap();
        assert_eq!(read("trip.kmz", &kmz).unwrap().len(), 3);
        // An entity bomb's DTD is refused.
        let bomb = r#"<?xml version="1.0"?><!DOCTYPE kml [<!ENTITY a "aaaaaaaaaa"><!ENTITY b "&a;&a;&a;&a;&a;">]><kml><Document><name>&b;</name></Document></kml>"#;
        assert!(read("b.kml", bomb.as_bytes()).is_err());
        assert!(read("x.kml", b"<kml><Placemark>").is_err());
        assert!(read("x.kml", &[0xff, 0xfe, 0x00]).is_err());
        assert!(read("x.kmz", b"PK\x03\x04junk").is_err());
        // Deep nesting is bounded, not followed to a stack overflow.
        let deep = format!(
            "<kml>{}<Placemark><Point><coordinates>1,2</coordinates></Point></Placemark>{}</kml>",
            "<Folder>".repeat(500),
            "</Folder>".repeat(500)
        );
        let _ = read("deep.kml", deep.as_bytes());
        for n in (0..DOC.len()).step_by(53) {
            let _ = read("t.kml", &DOC.as_bytes()[..n]);
        }
        // A placemark named with digits keeps its name as text; coordinates off the globe drop.
        let named = r#"<kml><Placemark><name>42</name><Point><coordinates>1,2</coordinates></Point></Placemark><Placemark><name>x</name><Point><coordinates>500,2</coordinates></Point></Placemark></kml>"#;
        let l = read("n.kml", named.as_bytes()).unwrap();
        assert_eq!(l[0].dataset.value(0, 0), &Value::Text("42".into()));
        assert_eq!(l[0].dataset.features.len(), 1);
        // An empty document has no layers.
        assert!(read("e.kml", b"<kml><Document/></kml>").unwrap().is_empty());
    }
}
