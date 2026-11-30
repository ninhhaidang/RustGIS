//! The attribute table element.

use super::*;
use rustgis_map::layout::TABLE_TEXT_PT;

/// How a table is laid out: the rows and fields it shows, its text and whether it is headed.
#[derive(Clone, Copy)]
pub(super) struct TableLook<'a> {
    pub rows: usize,
    /// Its columns' fields, in order; empty, the layer's own.
    pub fields: &'a [String],
    pub text_size: f64,
    pub header: bool,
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

/// What a table of a layer with `fields` fields and `features` features shows in `r`: what
/// [`table`] draws and [`tables_cut`] counts.
pub(super) fn table_fit(r: Rect, look: TableLook, fields: usize, features: usize, ppp: f32) -> TableFit {
    let pt = rustgis_map::layout::layout_text_in_range(look.text_size, TABLE_TEXT_PT) as f32;
    let px = pt * 1.33 * ppp;
    let row_h = px * 1.6;
    // 90 points wide at the default size, and in proportion at another.
    let col_w = (90.0 * (pt / TABLE_TEXT_PT as f32) * ppp).min(r.width());
    let cols = ((r.width() / col_w).floor() as usize).clamp(1, asked_columns(look, fields).max(1));
    let head = usize::from(look.header);
    let rows = look.rows.min(features).min(((r.height() / row_h) as usize).saturating_sub(head));
    TableFit { pt, px, row_h, col_w, cols, rows }
}

/// The columns a table is asked to show: its fields, or without any the layer's own.
fn asked_columns(look: TableLook, fields: usize) -> usize {
    if look.fields.is_empty() { fields } else { look.fields.len() }
}

/// A table whose box leaves out rows or columns it is asked to show, each as shown and asked.
#[derive(Debug, Clone, PartialEq)]
pub struct TableCut {
    pub id: u32,
    pub name: String,
    /// Its layout's name, said with it: set by a report, whose pages draw several.
    pub layout: Option<String>,
    pub rows: (usize, usize),
    pub cols: (usize, usize),
}

/// The tables of `layout` drawn at `dpi` whose boxes don't hold the rows and columns they are
/// asked to show (#3416). A hidden table, one with none of its box on the page and one drawn as a
/// placeholder (no frame, map or layer) show nothing to count.
pub fn tables_cut(layout: &Layout, maps: &[Map], dpi: f64) -> Vec<TableCut> {
    let k = page_geometry(layout, dpi).2;
    let ppp = (k / PT_PER_MM) as f32;
    let cut = layout.elements.iter().filter(|e| e.visible && on_page(layout, e)).filter_map(|e| {
        let ElementKind::Table { frame, layer, rows, fields, text_size, header, .. } = &e.kind else { return None };
        let ElementKind::MapFrame { map, .. } = &layout.element(*frame)?.kind else { return None };
        let ds = &maps.get(map_index(maps, map)?)?.layer_by_name(layer)?.dataset;
        // At least a pixel each way, as the page draws it.
        let r = Rect::from_xywh((e.x * k) as f32, (e.y * k) as f32, ((e.w * k) as f32).max(1.0), ((e.h * k) as f32).max(1.0))?;
        let look = TableLook { rows: *rows, fields, text_size: *text_size, header: *header };
        let fit = table_fit(r, look, ds.fields.len(), ds.features.len(), ppp);
        let asked = asked_columns(look, ds.fields.len());
        let shown_rows = (fit.rows, (*rows).min(ds.features.len()));
        let shown_cols = (fit.cols.min(asked), asked);
        (shown_rows.0 < shown_rows.1 || shown_cols.0 < shown_cols.1).then(|| TableCut {
            id: e.id,
            name: e.name.clone(),
            layout: None,
            rows: shown_rows,
            cols: shown_cols,
        })
    });
    cut.collect()
}

/// One notice for the tables [`tables_cut`] found: each with what it shows of what it is asked
/// to, the first ten by name and id, and how many more. `None` when there are none.
pub fn table_cut_notice(cut: &[TableCut]) -> Option<String> {
    let shown = |t: &TableCut| {
        let part = |(shown, asked): (usize, usize), what: &str| (shown < asked).then(|| format!("{shown} of {asked} {what}"));
        [part(t.rows, "rows"), part(t.cols, "columns")].into_iter().flatten().collect::<Vec<_>>().join(" and ")
    };
    let named = |t: &TableCut| {
        let layout = t.layout.as_ref().map(|l| format!(" in \"{}\"", notice_cut(l))).unwrap_or_default();
        format!("\"{}\" ({}){layout}", notice_cut(&t.name), t.id)
    };
    match cut {
        [] => None,
        [t] => Some(format!(
            "Table {}: its box shows {}; make it larger, reduce its text size, or show fewer rows or fields",
            named(t),
            shown(t)
        )),
        _ => {
            let mut each = cut.iter().take(10).map(|t| format!("{} {}", named(t), shown(t))).collect::<Vec<_>>().join("; ");
            if cut.len() > 10 {
                each.push_str(&format!("; and {} more", cut.len() - 10));
            }
            Some(format!(
                "{} tables show only part of what they are asked to: {each}; make them larger, reduce their text size, or show fewer rows or fields",
                cut.len()
            ))
        }
    }
}

/// The first rows of a table, with as many columns as fit: on white cells in dark grey, or
/// with an `ink` (#2257) in it on no paper of its own, its header and stripes a tint of the ink, so
/// it reads on whatever is behind it (a dark page, or the element's background). A column whose
/// field the layer hasn't (removed or renamed since) keeps its name, its cells a dash.
pub(super) fn table(pm: &mut Canvas, r: Rect, ds: &rustgis_data::Dataset, look: TableLook, ink: Option<Rgba>, ppp: f64) {
    let ppp = ppp as f32;
    let TableFit { pt, px, row_h, col_w, cols, rows: n } = table_fit(r, look, ds.fields.len(), ds.features.len(), ppp);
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
    for row in 0..n {
        let y = r.y() + row_h * (row + head) as f32;
        if row % 2 == 1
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
