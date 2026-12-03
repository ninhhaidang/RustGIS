//! A QGIS layout's attribute tables (piece 12c of #882) as RustGIS tables: the first frame of
//! each, listing the layer it names in the frame of the first map on its page (RustGIS's table
//! lists a layer of a map frame's map, and every frame of an import shows the same map). Its
//! columns, its first sort column, its most rows, its header and its text's size and colour come
//! in; what a RustGIS table draws otherwise is said. Which columns are fields of the layer is
//! known only once the layers are read: the engine leaves out the others, said.

use super::surround::{Counts, Link, Linked};
use super::*;
use crate::layout::LAYOUT_TEXT_SIZE;

/// The most rows a RustGIS table shows (as [`Layout::clamp`](crate::layout::Layout) holds them).
const MAX_TABLE_ROWS: f64 = 500.0;

/// The most columns of a table read: past it, left out, said.
pub(super) const MAX_TABLE_COLUMNS: usize = 1000;

/// The longest column (a field's name or an expression) read, in characters: longer, left out
/// (no field is named so), said.
const MAX_COLUMN_CHARS: usize = 1024;

/// Whether a map comes in on a table's page: one on a page without is left out, said, and
/// nothing else of it counted.
pub(super) fn table_on_page(place: &Placed, tally: &mut Tally) -> bool {
    let on = tally.known.iter().any(|(_, page)| *page == place.page);
    tally.tables_mapless += usize::from(!on);
    on
}

/// The frame items of a QGIS layout `node`, by the multi-frame each shows: how many, and the one an
/// attribute table comes in by (its first `childFrame` where an item is that frame, else its first
/// item in the file).
pub(super) fn frames_of<'a>(
    node: Node<'a, '_>,
    multiframes: &std::collections::HashMap<&'a str, Node<'a, '_>>,
) -> std::collections::HashMap<&'a str, (usize, &'a str)> {
    let items: Vec<(&str, &str)> = node
        .children()
        .filter(|c| c.has_tag_name("LayoutItem") && c.attribute("type") == Some(FRAME))
        // As `read_item` reads them: a missing multi-frame is the empty one.
        .map(|c| (c.attribute("multiFrame").unwrap_or_default(), c.attribute("uuid").unwrap_or_default()))
        .collect();
    let ids: std::collections::HashSet<(&str, &str)> = items.iter().copied().collect();
    let mut out: std::collections::HashMap<&str, (usize, &str)> = std::collections::HashMap::new();
    for (of, uuid) in items {
        let entry = out.entry(of).or_insert_with(|| {
            let first = multiframes
                .get(of)
                .and_then(|t| t.children().find(|c| c.has_tag_name("childFrame")))
                .and_then(|c| c.attribute("uuid"))
                .filter(|f| ids.contains(&(of, *f)));
            (0, first.unwrap_or(uuid))
        });
        entry.0 += 1;
    }
    out
}

/// Whether the frame `item` of the multi-frame `of` is the one its attribute table comes in by
/// ([`frames_of`]): each table comes in once (a second item of that frame is one of its others),
/// its other frames said with it.
pub(super) fn first_frame(item: Node, of: &str, tally: &mut Tally) -> bool {
    let uuid = item.attribute("uuid").unwrap_or_default();
    tally.table_frames_of.get(of).is_some_and(|(_, first)| first == uuid) && tally.tables_in.insert(of.to_string())
}

/// The most columns all of an import's tables keep: past it a table is left out, said, so a file
/// of many tables can't hold a column list each.
pub(super) const MAX_TABLE_FIELDS: usize = 100_000;

/// A column's field, as QGIS names one: a name, or a name in double quotes.
fn field_of(attribute: &str) -> std::borrow::Cow<'_, str> {
    let a = attribute.trim();
    unquoted_field(a).map_or(std::borrow::Cow::Borrowed(a), std::borrow::Cow::Owned)
}

/// The name inside `"…"` (a column naming a field in an expression's quotes), when it is one: a
/// quote in the name is written doubled (`"a""b"` names `a"b`); any other quote inside makes it
/// an expression, `None`.
pub fn unquoted_field(name: &str) -> Option<String> {
    let inner = name.strip_prefix('"').and_then(|n| n.strip_suffix('"')).filter(|n| !n.is_empty())?;
    if inner.replace("\"\"", "").contains('"') {
        return None;
    }
    Some(inner.replace("\"\"", "\""))
}

/// The attribute table `table` shown in its frame `item`, of the layer it names, linked to its
/// page's first map frame.
pub(super) fn table_item(
    item: Node,
    table: Node,
    place: &Placed,
    id: Option<String>,
    fade: impl Fn(Rgba) -> Rgba,
    target: &mut ProjectLayout,
    tally: &mut Tally,
) {
    // Of the atlas's feature or a relation's children: RustGIS's table lists a layer.
    if num(table, "source").is_some_and(|s| s != 0.0) {
        tally.table_sources += 1;
        return;
    }
    let layers = &tally.layers;
    let Some(i) = table.attribute("vectorLayer").map(str::trim).and_then(|id| layers.by_id(id)) else {
        tally.table_layers += 1;
        return;
    };
    let Some(layer) = layers.layer_name(i) else {
        tally.table_layers += 1;
        return;
    };
    let layer = layer.to_string();
    let layers = &tally.layers;
    let mut counts = Counts::default();
    // Its frames past the one it comes in by, their rows left out.
    let of = item.attribute("multiFrame").unwrap_or_default();
    counts.table_frames += tally.table_frames_of.get(of).map_or(0, |(n, _)| n.saturating_sub(1));
    // Turned: drawn upright.
    counts.turned_items += usize::from(place.turn.rem_euclid(360.0) != 0.0);
    // RustGIS names a table's layer: one of two of a name lists the first, said.
    counts.table_names += usize::from(layers.named(&layer) > 1);
    // Its columns, in order: what each shows (a field, or an expression the engine leaves out)
    // and its own heading, width and alignment.
    let columns: Vec<Node> =
        child(table, "displayColumns").map(|d| d.children().filter(|c| c.has_tag_name("column")).collect()).unwrap_or_default();
    counts.table_columns += columns.len().saturating_sub(MAX_TABLE_COLUMNS);
    let mut fields = Vec::new();
    // A column's own background (QGIS writes one, transparent, for each).
    let mut backgrounds = false;
    for c in columns.iter().take(MAX_TABLE_COLUMNS) {
        let attribute = c.attribute("attribute").unwrap_or_default();
        let field = field_of(attribute);
        if field.is_empty() || field.chars().nth(MAX_COLUMN_CHARS).is_some() {
            counts.table_columns += 1;
            continue;
        }
        // Its own heading (QGIS 3.16 writes none for a column headed by its field).
        let heading = c.attribute("heading").map(str::trim).unwrap_or_default();
        counts.table_headings += usize::from(!heading.is_empty() && heading != field.as_ref() && heading != attribute.trim());
        counts.table_layout += usize::from(
            num(*c, "width").is_some_and(|w| w > 0.0)
                || num(*c, "hAlignment").is_some_and(|a| a != 1.0)
                || num(*c, "vAlignment").is_some_and(|a| a != 128.0),
        );
        backgrounds |= child(*c, "backgroundColor").is_some_and(|b| num(b, "alpha").is_some_and(|a| a > 0.0));
        // As written: a field may be named in double quotes itself, which the engine looks for
        // before the name inside them.
        fields.push(attribute.trim().to_string());
    }
    // A table showing none lists no field in QGIS; a RustGIS table of no fields lists them all.
    if fields.is_empty() {
        tally.table_empty += 1;
        return;
    }
    // Its columns kept, within what all tables keep.
    if tally.table_fields_kept.saturating_add(fields.len()) > MAX_TABLE_FIELDS {
        tally.tables_past += 1;
        return;
    }
    tally.table_fields_kept += fields.len();
    // Its sort columns: QGIS 3.16's own list, else the columns ranked for sorting before it.
    let listed: Vec<Node> =
        child(table, "sortColumns").map(|d| d.children().filter(|c| c.has_tag_name("column")).collect()).unwrap_or_default();
    let sorting: Vec<Node> = if child(table, "sortColumns").is_some() {
        listed
    } else {
        let mut ranked: Vec<(f64, Node)> =
            columns.iter().filter_map(|c| num(*c, "sortByRank").filter(|r| *r > 0.0).map(|r| (r, *c))).collect();
        ranked.sort_by(|a, b| a.0.total_cmp(&b.0));
        ranked.into_iter().map(|(_, c)| c).collect()
    };
    // The first sorts it, when it names something no longer than a field's name; one naming
    // nothing or longer is left out, said (a column of the list's own: one ranked among its
    // columns is said with them), and the table is in its layer's order.
    let usable = |c: &Node| {
        let f = field_of(c.attribute("attribute").unwrap_or_default());
        !f.is_empty() && f.chars().nth(MAX_COLUMN_CHARS).is_none()
    };
    if child(table, "sortColumns").is_some() {
        counts.table_columns += sorting.iter().filter(|c| !usable(c)).count();
    }
    let first = sorting.first().filter(|c| usable(c));
    // Several, sorted by the first alone (one unsorted, its first left out, is said so).
    counts.table_sorts += usize::from(first.is_some() && sorting.len() > 1);
    let (sort, descending) = first.map_or((None, false), |c| {
        (Some(c.attribute("attribute").unwrap_or_default().trim().to_string()), num(*c, "sortOrder") == Some(1.0))
    });
    // Its most rows (QGIS's `maxFeatures`, 30 by default), within RustGIS's.
    let wanted = num(table, "maxFeatures").map_or(30.0, f64::trunc);
    let rows = wanted.clamp(1.0, MAX_TABLE_ROWS);
    // Past RustGIS's most, rows not listed; fewer than one, one listed.
    counts.table_rows += usize::from(wanted > rows);
    counts.table_rows_raised += usize::from(wanted < rows);
    // Its header: on the first frame or on every frame (the same on one frame), or none.
    let header = num(table, "headerMode") != Some(2.0);
    // Its cells' text: its size and colour; the header's and any face or font of its own, said.
    let text = child(table, "contentTextFormat").and_then(|f| child(f, "text-style"));
    let head = child(table, "headerTextFormat").and_then(|f| child(f, "text-style"));
    // Its colour, faded by its opacity.
    let (size, ink) = match text {
        Some(t) => {
            let unit = t.attribute("fontSizeUnit").unwrap_or("Point");
            let size = labels::points(num(t, "fontSize").unwrap_or(10.0), unit, "attribute tables' text sizes", "", &mut counts.notes);
            let opacity = num(t, "textOpacity").unwrap_or(1.0).clamp(0.0, 1.0);
            let c = t.attribute("textColor").and_then(color).unwrap_or(Rgba::rgb(0, 0, 0));
            (size, c.with_alpha((f64::from(c.a()) * opacity).round() as u8))
        }
        None => (10.0, Rgba::rgb(0, 0, 0)),
    };
    let text_size = size.clamp(*LAYOUT_TEXT_SIZE.start(), *LAYOUT_TEXT_SIZE.end());
    counts.table_text_sizes += usize::from(text_size != size);
    let styled = |t: Node| {
        let (bold, italic) = labels::bold_italic(t);
        bold || italic
            || t.attribute("fontFamily").map(str::trim).is_some_and(|f| !f.is_empty() && !annotation::generic(f))
            || child(t, "text-buffer").is_some_and(|n| n.attribute("bufferDraw") == Some("1"))
    };
    // A text's size in points and its colour, as read, to tell a header's from its cells'.
    let look = |t: Node| {
        let size = labels::points(
            num(t, "fontSize").unwrap_or(10.0),
            t.attribute("fontSizeUnit").unwrap_or("Point"),
            "",
            "",
            &mut Report::default(),
        );
        let opacity = num(t, "textOpacity").unwrap_or(1.0).clamp(0.0, 1.0);
        (size, t.attribute("textColor").and_then(color).map(|c| c.with_alpha((f64::from(c.a()) * opacity).round() as u8)))
    };
    counts.table_styles += usize::from(
        text.is_some_and(styled)
            || (header
                && match (head, text) {
                    (Some(h), Some(t)) => {
                        let ((hs, hc), (ts, tc)) = (look(h), look(t));
                        (hs - ts).abs() > 1e-9 || hc != tc || styled(h)
                    }
                    // A header of its own over cells of no text format read: its face or font.
                    (Some(h), None) => styled(h),
                    _ => false,
                }),
    );
    // No text format of QGIS 3.16's or later: QGIS's default size and colour, said.
    counts.table_no_text += usize::from(text.is_none());
    // Its grid lines (QGIS shows them unless switched off, either way): RustGIS's table bands its
    // rows instead, said.
    let off = |k: &str| table.attribute(k).is_some_and(|v| v.trim() == "0");
    counts.table_grid += usize::from(!off("showGrid") && !(off("horizontalGrid") && off("verticalGrid")));
    let background = table.attribute("backgroundColor").and_then(color);
    counts.table_cells += usize::from(
        background.is_some_and(|b| b.a() > 0 && b != Rgba::rgb(255, 255, 255))
            || backgrounds
            || table.attribute("useConditionalStyling").is_some_and(|v| v.trim() == "1")
            || child(table, "cellStyles").is_some_and(|s| s.descendants().any(|d| d.attribute("enabled") == Some("1"))),
    );
    counts.table_layout += usize::from(
        num(table, "cellMargin").is_some_and(|m| (m - 1.0).abs() > 1e-9)
            || num(table, "headerHAlignment").is_some_and(|a| a != 0.0)
            || num(table, "wrapBehavior").is_some_and(|w| w != 0.0)
            || table.attribute("wrapString").is_some_and(|w| !w.is_empty()),
    );
    // What it shows when empty, or empty rows filling its frame: as RustGIS draws a table.
    counts.table_layout += usize::from(
        num(table, "emptyTableMode").is_some_and(|m| m != 0.0) || table.attribute("showEmptyRows").is_some_and(|v| v.trim() == "1"),
    );
    // Its rows filtered (by an expression, its map's view, the atlas's feature, to unique rows):
    // all its layer's listed, as its definition query keeps them, said.
    let on = |k: &str| table.attribute(k).is_some_and(|v| matches!(v.trim(), "1" | "true"));
    counts.table_filters += usize::from(
        (on("filterFeatures") && table.attribute("featureFilter").is_some_and(|f| !f.trim().is_empty()))
            || on("showOnlyVisibleFeatures")
            || on("filterToAtlasIntersection")
            || on("showUniqueRowsOnly"),
    );
    // Frames added as its rows need them: its first frame alone, said.
    counts.table_grow += usize::from(num(table, "resizeMode").is_some_and(|m| m != 0.0));
    let kind = ElementKind::Table {
        frame: 0,
        layer,
        rows: rows as usize,
        color: Some(fade(ink)),
        fields,
        text_size,
        header,
        sort,
        descending,
        selected_only: false,
    };
    let element = target.layout.add(name_or(id, "Table"), (place.x, place.y, place.w, place.h), kind);
    if let Some(e) = target.layout.element_mut(element) {
        e.background = backdrop(item, true, place.dpi, &fade);
    }
    target.tables.push(LayoutTable { element, layer: i });
    tally.linked.push(Linked { page: place.page, element, map: String::new(), link: Link::FirstFrame, counts });
}
