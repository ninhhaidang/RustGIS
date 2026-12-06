//! The attribute table element.

use super::*;
use rustgis_data::query::Env;
use rustgis_map::layout::{TABLE_COLUMN_PT, TABLE_TEXT_PT, TableRows, table_listing};

/// How a table is laid out: the rows and fields it shows, its text and whether it is headed.
#[derive(Clone, Copy)]
pub(super) struct TableLook<'a> {
    pub rows: usize,
    /// Its columns' fields, in order; empty, the layer's own.
    pub fields: &'a [String],
    pub text_size: f64,
    pub header: bool,
    /// Which features its rows are, in what order.
    pub listed: TableRows<'a>,
}

/// How much of a table its box holds: the size it draws at and the columns and rows shown.
pub(super) struct TableFit {
    pt: f32,
    px: f32,
    row_h: f32,
    col_w: f32,
    /// Columns drawn; one even in a layer without fields.
    pub cols: usize,
    /// Rows drawn under the header.
    pub rows: usize,
}

/// What a table of a layer with `fields` fields and `features` features to list shows in `r`: what
/// [`table`] draws and [`tables_cut`] counts.
pub(super) fn table_fit(r: Rect, look: TableLook, fields: usize, features: usize, ppp: f32) -> TableFit {
    let pt = rustgis_map::layout::layout_text_in_range(look.text_size, TABLE_TEXT_PT) as f32;
    let px = pt * 1.33 * ppp;
    let row_h = px * 1.6;
    // 90 points wide at the default size, and in proportion at another.
    let col_w = (TABLE_COLUMN_PT as f32 * (pt / TABLE_TEXT_PT as f32) * ppp).min(r.width());
    let cols = ((r.width() / col_w).floor() as usize).clamp(1, asked_columns(look, fields).max(1));
    let head = usize::from(look.header);
    let rows = look.rows.min(features).min(((r.height() / row_h) as usize).saturating_sub(head));
    TableFit { pt, px, row_h, col_w, cols, rows }
}

/// The columns a table is asked to show: its fields, or without any the layer's own.
fn asked_columns(look: TableLook, fields: usize) -> usize {
    if look.fields.is_empty() { fields } else { look.fields.len() }
}

/// A table that draws other than it is asked to: its box leaves out rows or columns, each as shown
/// and asked, or its layer no longer has the field it sorts by.
#[derive(Debug, Clone, PartialEq)]
pub struct TableCut {
    pub id: u32,
    pub name: String,
    /// Its layout's name, said with it: set by a report, whose pages draw several.
    pub layout: Option<String>,
    pub rows: (usize, usize),
    pub cols: (usize, usize),
    /// The field it sorts by that its layer no longer has: its rows come in the layer's order.
    pub lost_sort: Option<String>,
    /// The layer it lists when that is read in place and holds only part of its source's
    /// features (#3449): the rows its map frame read for its view.
    pub in_place: Option<String>,
}

impl TableCut {
    /// Whether its box leaves any of them out.
    pub fn is_cut(&self) -> bool {
        self.rows.0 < self.rows.1 || self.cols.0 < self.cols.1
    }

    /// Counts this table again on a later page of a map series, which draws it from the rows its
    /// frame reads there: the box and sort fields stay those of the first page that cuts it (the
    /// later page's when it hasn't been cut yet), and a layer read in place on any page keeps its
    /// reason (#3449).
    pub fn merge(&mut self, later: TableCut) {
        let in_place = self.in_place.take().or_else(|| later.in_place.clone());
        if !self.is_cut() {
            *self = later;
        }
        self.in_place = in_place;
    }
}

/// The tables of `layout` drawn at `dpi` whose boxes don't hold the rows and columns they are
/// asked to show (#3416), whose sort field is gone (#3409), or whose layer is read in place and
/// holds only part of its rows (#3449). A hidden table, one with none of its box on the page and
/// one drawn as a placeholder (no frame, map or layer) show nothing to count, and no table is
/// counted while the series index can't be read, as the page isn't drawn then. Each table's layer has its definition query read over it, once a call, besides the read
/// that draws it: what an export or a report pays to say them (#3478).
pub fn tables_cut(layout: &Layout, maps: &[Map], dpi: f64) -> Vec<TableCut> {
    // Where the page draws each table (#3925).
    let layout = &*super::anchored_page(layout, maps);
    layout.elements.iter().filter_map(|e| cut_of(layout, e, maps, dpi)).collect()
}

/// [`tables_cut`] of the element `id` alone, reading no other table's layer: what a change to one
/// table says.
pub fn table_cut(layout: &Layout, id: u32, maps: &[Map], dpi: f64) -> Option<TableCut> {
    let layout = &*super::anchored_page(layout, maps);
    cut_of(layout, layout.element(id)?, maps, dpi)
}

/// What [`tables_cut`] says of the element `e` of `layout`; none when it isn't a table or has
/// nothing to say.
fn cut_of(layout: &Layout, e: &rustgis_map::layout::Element, maps: &[Map], dpi: f64) -> Option<TableCut> {
    if !e.visible || !on_page(layout, e) {
        return None;
    }
    let ElementKind::Table { frame, layer, rows, fields, text_size, header, sort, descending, selected_only, .. } = &e.kind else {
        return None;
    };
    let k = page_geometry(layout, dpi).2;
    let ppp = (k / PT_PER_MM) as f32;
    let (map, env) = frame_page_env(layout, maps, *frame).ok()??;
    let shown = map.layer_by_name(layer)?;
    let ds = &shown.dataset;
    // At least a pixel each way, as the page draws it.
    let r = Rect::from_xywh((e.x * k) as f32, (e.y * k) as f32, ((e.w * k) as f32).max(1.0), ((e.h * k) as f32).max(1.0))?;
    let listed = TableRows { sort: sort.as_deref(), descending: *descending, selected_only: *selected_only };
    let look = TableLook { rows: *rows, fields, text_size: *text_size, header: *header, listed };
    let listable = table_listing(shown, listed, &env).count();
    let fit = table_fit(r, look, ds.fields.len(), listable, ppp);
    let asked = asked_columns(look, ds.fields.len());
    let shown_rows = (fit.rows, (*rows).min(listable));
    let shown_cols = (fit.cols.min(asked), asked);
    // Spelled as stored, as the rows are ordered.
    let lost_sort = sort.as_ref().filter(|name| ds.fields.iter().all(|f| f.name != **name)).cloned();
    // A layer read in place lists the features its frame read, unless it already holds them all.
    let in_place = (shown.is_streamed() && shown.feature_count().is_none_or(|n| n > ds.features.len() as u64)).then(|| shown.name.clone());
    let table = TableCut { id: e.id, name: e.name.clone(), layout: None, rows: shown_rows, cols: shown_cols, lost_sort, in_place };
    (table.is_cut() || table.lost_sort.is_some() || table.in_place.is_some()).then_some(table)
}

/// A table as a notice names it: by name and id, and in a report by its layout.
fn named(t: &TableCut) -> String {
    let layout = t.layout.as_ref().map(|l| format!(" in \"{}\"", notice_cut(l))).unwrap_or_default();
    format!("\"{}\" ({}){layout}", notice_cut(&t.name), t.id)
}

/// The first ten of `tables`, each as `said` says it, and how many more.
fn listed(tables: &[&TableCut], said: impl Fn(&TableCut) -> String) -> String {
    let mut each = tables.iter().take(10).map(|t| said(t)).collect::<Vec<_>>().join("; ");
    if tables.len() > 10 {
        each.push_str(&format!("; and {} more", tables.len() - 10));
    }
    each
}

/// What to say of the tables [`tables_cut`] found: one notice for those whose boxes leave rows or
/// columns out, one for those whose sort field is gone, and one for those whose layer is read in
/// place.
pub fn table_notices(found: &[TableCut]) -> impl Iterator<Item = rustgis_data::loss::Note> {
    use rustgis_data::loss::{LossCode, Note};
    [
        table_cut_notice(found).map(|text| Note::loss(LossCode::ChangedCut, text)),
        table_sort_notice(found).map(|text| Note::loss(LossCode::ChangedRepaired, text)),
        table_in_place_notice(found).map(|text| Note::loss(LossCode::DroppedFeature, text)),
    ]
    .into_iter()
    .flatten()
}

/// One notice for the tables whose layer is read in place, each with that layer. `None` when there
/// are none.
fn table_in_place_notice(found: &[TableCut]) -> Option<String> {
    let partial: Vec<&TableCut> = found.iter().filter(|t| t.in_place.is_some()).collect();
    // Only the tables above, which have a layer.
    let layer = |t: &TableCut| match &t.in_place {
        Some(layer) => notice_cut(layer),
        None => String::new(),
    };
    match partial.as_slice() {
        [] => None,
        [t] => Some(format!(
            "Table {}: its layer \"{}\" is read in place, so it lists only the rows its map frame has read for its view; use Load All Features (layer.loadAll) to list every row",
            named(t),
            layer(t)
        )),
        _ => Some(format!(
            "{} tables list only part of layers read in place, the rows their map frames have read for their views: {}; use Load All Features (layer.loadAll) to list every row",
            partial.len(),
            listed(&partial, |t| format!("{} of \"{}\"", named(t), layer(t)))
        )),
    }
}

/// One notice for the tables whose sort field is gone, each with that field. `None` when there are
/// none.
fn table_sort_notice(found: &[TableCut]) -> Option<String> {
    let lost: Vec<&TableCut> = found.iter().filter(|t| t.lost_sort.is_some()).collect();
    let field = |t: &TableCut| notice_cut(t.lost_sort.as_deref().unwrap_or_default()).to_string();
    match lost.as_slice() {
        [] => None,
        [t] => Some(format!(
            "Table {}: its layer no longer has the field \"{}\" it sorts by, so its rows come in the layer's order; choose another field to sort by, or none",
            named(t),
            field(t)
        )),
        _ => Some(format!(
            "{} tables sort by a field their layer no longer has, so their rows come in the layer's order: {}; choose another field to sort each by, or none",
            lost.len(),
            listed(&lost, |t| format!("{} by \"{}\"", named(t), field(t)))
        )),
    }
}

/// One notice for the tables whose boxes leave some out: each with what it shows of what it is
/// asked to, the first ten by name and id, and how many more. `None` when there are none.
fn table_cut_notice(found: &[TableCut]) -> Option<String> {
    let cut: Vec<&TableCut> = found.iter().filter(|t| t.is_cut()).collect();
    let shown = |t: &TableCut| {
        let part = |(shown, asked): (usize, usize), what: &str| (shown < asked).then(|| format!("{shown} of {asked} {what}"));
        [part(t.rows, "rows"), part(t.cols, "columns")].into_iter().flatten().collect::<Vec<_>>().join(" and ")
    };
    match cut.as_slice() {
        [] => None,
        [t] => Some(format!(
            "Table {}: its box shows {}; make it larger, reduce its text size, or show fewer rows or fields",
            named(t),
            shown(t)
        )),
        _ => Some(format!(
            "{} tables show only part of what they are asked to: {}; make them larger, reduce their text size, or show fewer rows or fields",
            cut.len(),
            listed(&cut, |t| format!("{} {}", named(t), shown(t)))
        )),
    }
}

/// The rows of a table, those its layer's definition query keeps in `env`, with as many columns as fit:
/// on white cells in dark grey, or with an `ink` (#2257) in it on no paper of its own, its header and
/// stripes a tint of the ink, so it reads on whatever is behind it (a dark page, or the element's
/// background). A column whose field the layer hasn't (removed or renamed since) keeps its name, its
/// cells a dash.
pub(super) fn table(pm: &mut Canvas, r: Rect, (layer, env): (&rustgis_map::Layer, &Env), look: TableLook, ink: Option<Rgba>, ppp: f64) {
    let ppp = ppp as f32;
    let ds = &layer.dataset;
    let listing = table_listing(layer, look.listed, env);
    let TableFit { pt, px, row_h, col_w, cols, rows: n } = table_fit(r, look, ds.fields.len(), listing.count(), ppp);
    // Each column shown: its field's place in the layer, and its heading.
    let columns: Vec<(Option<usize>, &str)> = if look.fields.is_empty() {
        ds.fields.iter().enumerate().take(cols).map(|(i, f)| (Some(i), f.display())).collect()
    } else {
        look.fields
            .iter()
            .take(cols)
            .map(|name| {
                // Spelled as stored: a field added since under another case is not the one chosen.
                let at = ds.fields.iter().position(|f| f.name == *name);
                (at, at.and_then(|i| ds.fields.get(i)).map_or(name.as_str(), |f| f.display()))
            })
            .collect()
    };
    let head = usize::from(look.header);
    let dark = ink.unwrap_or(INK);
    // Without an ink, the white paper, header and stripes it always had, so a table drawn before
    // draws to the same pixels. With one, white cells could hide a light ink.
    let ((header, header_alpha), (stripe, stripe_alpha)) = match ink {
        None => ((Rgba::rgb(0xE4, 0xE8, 0xEE), 1.0), (Rgba::rgb(0xF5, 0xF6, 0xF8), 1.0)),
        Some(c) => ((c, 0.18), (c, 0.08)),
    };
    if ink.is_none()
        && let Some(bg) = Rect::from_xywh(r.x(), r.y(), col_w * cols as f32, row_h * (n + head) as f32)
    {
        pm.fill_rect(bg, &paint(Rgba::rgb(0xFF, 0xFF, 0xFF), 1.0), Transform::identity(), None);
    }
    if look.header
        && let Some(hdr) = Rect::from_xywh(r.x(), r.y(), col_w * cols as f32, row_h)
    {
        pm.fill_rect(hdr, &paint(header, header_alpha), Transform::identity(), None);
    }
    let fit = |s: &str| -> String {
        let mut t: String = s.chars().take(40).collect();
        while !t.is_empty() && text::measure(&t, pt, false) * ppp > col_w - 6.0 * ppp {
            t.pop();
        }
        t
    };
    if look.header {
        for (c, (_, heading)) in columns.iter().enumerate() {
            text::text_at(
                pm,
                &fit(heading),
                r.x() + c as f32 * col_w + 3.0 * ppp,
                r.y() + row_h / 2.0,
                px,
                dark,
                true,
                text::Align::Left,
                false,
            );
        }
    }
    for (line, row) in listing.first(n).into_iter().enumerate() {
        let y = r.y() + row_h * (line + head) as f32;
        if line % 2 == 1
            && let Some(b) = Rect::from_xywh(r.x(), y, col_w * cols as f32, row_h)
        {
            pm.fill_rect(b, &paint(stripe, stripe_alpha), Transform::identity(), None);
        }
        for (c, (field, _)) in columns.iter().enumerate() {
            let value = field.map_or_else(|| "—".to_string(), |i| ds.value(row, i).to_string());
            text::text_at(
                pm,
                &fit(&value),
                r.x() + c as f32 * col_w + 3.0 * ppp,
                y + row_h / 2.0,
                px,
                dark,
                false,
                text::Align::Left,
                false,
            );
        }
    }
}
