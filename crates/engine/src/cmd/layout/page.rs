//! The page's size and guides.

use super::*;

pub(in crate::cmd::layout) fn page(s: &mut Session, p: &Value) -> CmdResult {
    let i = index(s, p)?;
    let cur = s.project.layouts.get(i).map(|l| (l.width, l.height));
    let (w, h) = page_size(p, cur)?;
    let comma = decimal_mark(p)?;
    let day_first = date_order(p)?;
    // The page's colour (#2855): absent keeps it, null or white gives the white page back.
    let paper = crate::cmd::opaque_color(p, "color")?;
    let l = s.project.layouts.get_mut(i).ok_or("no layout")?;
    l.width = w;
    l.height = h;
    if let Some(comma) = comma {
        l.decimal_comma = comma;
    }
    if let Some(day_first) = day_first {
        l.day_first_date = day_first;
    }
    if let Some(paper) = paper {
        l.paper = paper.filter(|c| *c != Rgba::rgb(0xFF, 0xFF, 0xFF));
    }
    let color = l.paper.map(Rgba::hex);
    let decimal = if l.decimal_comma { "," } else { "." };
    let date = if l.day_first_date { DAY_FIRST } else { YEAR_FIRST };
    // A page made smaller or turned can leave elements past its edge (#3389): their boxes, and
    // the texts and scale bars whose ink now runs off it, in one notice.
    if cur.is_some_and(|c| c != (w, h)) {
        say_page_off_page(s, i);
    }
    Ok(json!({"width": w, "height": h, "decimal": decimal, "date": date, "color": color}))
}

/// How `{date}` reads with the year first, the default, and with the day first (#3740).
const YEAR_FIRST: &str = "yyyy-mm-dd";
const DAY_FIRST: &str = "dd/mm/yyyy";

/// A `"date"` parameter: whether `{date}` reads day first; `None` when not given (or null).
fn date_order(p: &Value) -> Result<Option<bool>, String> {
    match p.get("date").filter(|v| !v.is_null()) {
        None => Ok(None),
        Some(v) => match v.as_str().map(str::trim) {
            Some(YEAR_FIRST) => Ok(Some(false)),
            Some(DAY_FIRST) => Ok(Some(true)),
            _ => Err(format!("date is \"{YEAR_FIRST}\" or \"{DAY_FIRST}\"")),
        },
    }
}

/// Says, in one counted notice, the elements of the layout `li` past its page's edge (#3389):
/// those [`rustgis_render::layout::elements_off_page`] finds by their boxes, and the texts and
/// scale bars whose ink crosses it, measured as [`say_text_fit`] measures them.
fn say_page_off_page(s: &mut Session, li: usize) {
    let Some(l) = s.project.layouts.get(li) else { return };
    let mut off = rustgis_render::layout::elements_off_page_placed(l, &s.project.maps);
    let inked: Vec<u32> = l
        .elements
        .iter()
        .filter(|e| e.visible && matches!(e.kind, ElementKind::Text { .. } | ElementKind::ScaleBar { .. }))
        .map(|e| e.id)
        .collect();
    // One whose background is past the edge is listed already; the others are measured from one
    // placement of the layout.
    let inked: Vec<u32> = inked.into_iter().filter(|id| !off.iter().any(|o| o.id == *id)).collect();
    for loss in text_fit_losses(s, li, &inked).into_iter().filter(|loss| loss.off_page) {
        off.push(rustgis_render::layout::OffPage { id: loss.id, name: loss.name, past: [0.0; 4], whole: false, frame: false });
    }
    // In the layout's order, as its elements are listed.
    if let Some(l) = s.project.layouts.get(li) {
        let at = |id: u32| l.elements.iter().position(|e| e.id == id).unwrap_or(usize::MAX);
        off.sort_by_key(|o| at(o.id));
    }
    if let Some(note) = rustgis_render::layout::elements_off_page_notice(&off) {
        s.warn(note);
    }
}

/// Sets a layout's ruler guides: the lists given replace those there.
pub(in crate::cmd::layout) fn guides(s: &mut Session, p: &Value) -> CmdResult {
    let read = |k: &str| -> Result<Option<Vec<f64>>, String> {
        let bad = || format!("{k} is a list of positions in mm");
        match p.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::Array(a)) if a.len() <= MAX_GUIDES => a
                .iter()
                .map(|v| v.as_f64().filter(|v| v.is_finite() && v.abs() <= 5000.0).ok_or_else(bad))
                .collect::<Result<Vec<_>, _>>()
                .map(Some),
            Some(Value::Array(_)) => Err(format!("a layout has at most {MAX_GUIDES} guides each way")),
            Some(_) => Err(bad()),
        }
    };
    // Checked before anything changes.
    let (x, y) = (read("x")?, read("y")?);
    let l = active(s, p)?;
    if b(p, "clear") == Some(true) {
        l.guides = Guides::default();
    }
    if let Some(x) = x {
        l.guides.x = x;
    }
    if let Some(y) = y {
        l.guides.y = y;
    }
    Ok(json!({"x": l.guides.x, "y": l.guides.y}))
}
