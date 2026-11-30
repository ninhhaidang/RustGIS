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

/// The first rows of a table, with as many columns as fit: on white cells in dark grey, or
/// with an `ink` (#2257) in it on no paper of its own, its header and stripes a tint of the ink, so
/// it reads on whatever is behind it (a dark page, or the element's background). A column whose
/// field the layer hasn't (removed or renamed since) keeps its name, its cells a dash.
pub(super) fn table(pm: &mut Canvas, r: Rect, ds: &rustgis_data::Dataset, look: TableLook, ink: Option<Rgba>, ppp: f64) {
    let ppp = ppp as f32;
    let pt = rustgis_map::layout::layout_text_in_range(look.text_size, TABLE_TEXT_PT) as f32;
    let px = pt * 1.33 * ppp;
    let row_h = px * 1.6;
    // 90 points wide at the default size, and in proportion at another.
    let col_w = (90.0 * (pt / TABLE_TEXT_PT as f32) * ppp).min(r.width());
    let count = if look.fields.is_empty() { ds.fields.len() } else { look.fields.len() };
    let cols = ((r.width() / col_w).floor() as usize).clamp(1, count.max(1));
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
    let n = look.rows.min(ds.features.len()).min(((r.height() / row_h) as usize).saturating_sub(head));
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
