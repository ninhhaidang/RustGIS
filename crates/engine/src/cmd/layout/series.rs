//! Map series.

use super::*;
use crate::notice_text::NoticeText;
use rustgis_data::loss::LossCode;

/// Said for a step that leaves the frame where it was (`changed.series-frame`), counted, so steps
/// a model or script runs say it once.
const SERIES_FRAME_KEPT: &str =
    "{n} map series page(s) left the frame where it was: the page's feature has no geometry, or none the frame's map can place";

/// Said for a step that fits the page by the box round its feature (`approximated.series-fit`),
/// counted as [`SERIES_FRAME_KEPT`] is.
const SERIES_FIT_BOXED: &str = "{n} map series page(s) fitted to the box round their feature, converted as a box to the frame's map, so with more room round it than its margin: a feature of more than 20,000 places, or with places that can't be converted";

/// [`SERIES_FRAME_KEPT`] for an export of every page, naming the pages.
const SERIES_FRAME_KEPT_PAGES: &str =
    "{n} map series page(s) left the frame where it was ({pages}): the page's feature has no geometry, or none the frame's map can place";

/// [`SERIES_FIT_BOXED`] for an export of every page, naming the pages.
const SERIES_FIT_BOXED_PAGES: &str = "{n} map series page(s) fitted to the box round their feature ({pages}), converted as a box to the frame's map, so with more room round it than its margin: a feature of more than 20,000 places, or with places that can't be converted";

/// The most pages a notice names; the rest are counted.
const NAMED_PAGES: usize = 10;

/// `pages` (0-based) as a notice names them, numbered from 1: "page 3", "pages 3, 7 and 12", or
/// the first [`NAMED_PAGES`] and how many more.
fn page_list(pages: &[usize]) -> NoticeText {
    let named: Vec<String> = pages.iter().take(NAMED_PAGES).map(|p| p.saturating_add(1).to_string()).collect();
    let more = pages.len().saturating_sub(NAMED_PAGES);
    // The numbers are data; the words round them are templates a front end translates.
    if more > 0 {
        return NoticeText::format(
            "pages {list} and {count} more",
            [("list", named.join(", ").into()), ("count", more.to_string().into())],
        );
    }
    match named.split_last() {
        Some((only, [])) => NoticeText::format("page {page}", [("page", only.clone().into())]),
        Some((last, rest)) => {
            NoticeText::format("pages {list} and {last}", [("list", rest.join(", ").into()), ("last", last.clone().into())])
        }
        None => String::new().into(),
    }
}

pub(in crate::cmd::layout) fn series(s: &mut Session, p: &Value) -> CmdResult {
    let li = index(s, p)?;
    if b(p, "off").unwrap_or(false) {
        if let Some(l) = s.project.layouts.get_mut(li) {
            l.series = None;
        }
        return Ok(Value::Null);
    }
    let l = s.project.layouts.get(li).ok_or("no layout")?;
    let frame = frame_of(l, p)?;
    let map = match l.element(frame).map(|e| &e.kind) {
        Some(ElementKind::MapFrame { map, .. }) => map.clone(),
        _ => return Err("no such frame".into()),
    };
    let m = frame_map(s, l, frame)?;
    let layer = crate::cmd::given_layer(m, p, "layer").ok_or("layer is required")??;
    if layer.is_raster() {
        return Err(format!("no feature layer '{}' in {map}", layer.name));
    }
    rustgis_map::layout::require_series_index(layer)?;
    if layer.dataset.features.is_empty() {
        return Err("the index layer has no features".into());
    }
    let name_field = match ps(p, "nameField") {
        Some(fl) => layer
            .dataset
            .field_index(fl)
            .and_then(|i| layer.dataset.fields.get(i))
            .map(|f| f.name.clone())
            .ok_or_else(|| format!("no field '{fl}'"))?,
        None => layer.labels.default.field.clone(),
    };
    let layer = crate::cmd::own_name(m, layer)?.to_string();
    let margin = f(p, "margin").unwrap_or(0.1).clamp(0.0, 5.0);
    if let Some(l) = s.project.layouts.get_mut(li) {
        l.series = Some(MapSeries { frame, layer, name_field, margin, page: 0 });
    }
    series_page(s, &json!({"layout": li, "page": 0}))
}

/// The page names of a layout's map series, refusing a partial index.
pub fn series_pages(s: &Session, li: usize) -> Result<Option<Vec<String>>, String> {
    Ok(series_layer(s, li)?
        .map(|(layer, fi)| (0..layer.dataset.features.len()).map(|r| rustgis_map::layout::series_page_name(layer, fi, r)).collect()))
}

/// A map series' page count and the name of `page`, without naming every page.
pub fn series_info(s: &Session, li: usize, page: usize) -> Result<Option<(usize, String)>, String> {
    Ok(series_layer(s, li)?.map(|(layer, fi)| {
        let n = layer.dataset.features.len();
        (n, if page < n { rustgis_map::layout::series_page_name(layer, fi, page) } else { String::new() })
    }))
}

/// A map series' index layer and its name field.
pub(in crate::cmd::layout) fn series_layer(
    input: &impl crate::cmd::InputSource,
    li: usize,
) -> Result<Option<(&rustgis_map::Layer, Option<usize>)>, String> {
    let context = input.input_context();
    let s = &context;
    let Some(layout) = s.project.layouts.get(li) else { return Ok(None) };
    Ok(layout.series_index(&s.project.maps)?)
}

/// Steps a layout's map series to a page, fitting its frame to the page's feature. It runs on the
/// UI thread: a step reads one feature's places in its own system, as drawing the page does, and
/// converts them to the map only up to a bound (`rustgis_map::layout::series_plane`). An export of
/// every page runs off the UI thread but steps its pages by [`series_step`] too, so each prints as
/// it shows, and says how they fitted once for all of them.
/// A page whose feature the map can't place, or that is fitted by its box past the bound, is said
/// with its loss code.
pub(in crate::cmd::layout) fn series_page(s: &mut Session, p: &Value) -> CmdResult {
    let (stepped, fit) = series_step(s, p)?;
    s.notify_counted(Some(LossCode::ChangedSeriesFrame), SERIES_FRAME_KEPT, u32::from(fit == SeriesFit::Kept));
    s.notify_counted(Some(LossCode::ApproximatedSeriesFit), SERIES_FIT_BOXED, u32::from(fit == SeriesFit::Boxed));
    let li = index(s, p)?;
    if let Some(frame) = s.project.layouts.get(li).and_then(|l| l.series.as_ref()).map(|sr| sr.frame) {
        super::profile::say_profiles_unscaled(s, li, frame);
    }
    Ok(stepped)
}

/// How a step fitted its page's frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::cmd::layout) enum SeriesFit {
    /// To the feature as the frame's map draws it.
    Drawn,
    /// To the box round its feature, converted as a box: one past `SERIES_DRAWN_MAX_VERTICES`,
    /// or with places that can't be converted.
    Boxed,
    /// Not at all: the feature has no geometry, or none the map can place.
    Kept,
}

/// The pages (0-based) an export of every page left the frame on or fitted by their box, to say
/// once a kind.
#[derive(Default)]
pub(in crate::cmd::layout) struct SeriesFits {
    kept: Vec<usize>,
    boxed: Vec<usize>,
}

impl SeriesFits {
    /// Counts `page` by how it fitted.
    pub(in crate::cmd::layout) fn add(&mut self, page: usize, fit: SeriesFit) {
        match fit {
            SeriesFit::Kept => self.kept.push(page),
            SeriesFit::Boxed => self.boxed.push(page),
            SeriesFit::Drawn => {}
        }
    }
}

/// Says the pages of an export left where they were and those fitted by their box, each kind once
/// with its count and the pages it names. Once an export, so not merged as a step's counted notice
/// is.
pub(in crate::cmd::layout) fn say_series_fits(s: &mut Session, fits: &SeriesFits) {
    for (code, template, pages) in [
        (LossCode::ChangedSeriesFrame, SERIES_FRAME_KEPT_PAGES, &fits.kept),
        (LossCode::ApproximatedSeriesFit, SERIES_FIT_BOXED_PAGES, &fits.boxed),
    ] {
        if !pages.is_empty() {
            let text = NoticeText::format(template, [("n", pages.len().to_string().into()), ("pages", page_list(pages))]);
            s.notify_loss(code, text);
        }
    }
}

/// [`series_page`] without saying how the page fitted: its result and how it fitted, for the
/// caller to say (an export of every page says each kind once).
pub(in crate::cmd::layout) fn series_step(s: &mut Session, p: &Value) -> Result<(Value, SeriesFit), String> {
    let li = index(s, p)?;
    let (layer, field) = series_layer(s, li)?.ok_or("the layout has no map series")?;
    let n = layer.dataset.features.len();
    // An index whose features were all deleted has no page to step to, as `layout.series` refuses.
    if n == 0 {
        return Err("the index layer has no features".into());
    }
    let l = s.project.layouts.get(li).ok_or("no layout")?;
    let sr = l.series.clone().ok_or("the layout has no map series")?;
    let page = match p.get("page") {
        Some(Value::String(t)) if t == "next" => (sr.page + 1).min(n.saturating_sub(1)),
        Some(Value::String(t)) if t == "previous" => sr.page.saturating_sub(1),
        Some(Value::String(t)) if t == "current" => sr.page.min(n.saturating_sub(1)),
        Some(v) => v
            .as_u64()
            .and_then(|v| usize::try_from(v).ok())
            .filter(|v| *v < n)
            .ok_or_else(|| format!("page must be 0 to {}", n.saturating_sub(1)))?,
        None => return Err("page is required".into()),
    };
    // The page's feature as the frame's map draws it, with the series margin, fitted edge to edge
    // (#4496).
    let name = if page < n { rustgis_map::layout::series_page_name(layer, field, page) } else { String::new() };
    let el = l.element(sr.frame).ok_or("no such frame")?;
    let ElementKind::MapFrame { bearing, .. } = &el.kind else { return Err("no such frame".into()) };
    let m = frame_map(s, l, sr.frame)?;
    let plane = rustgis_map::layout::series_plane(layer, &m.flat(), page, sr.margin);
    let placed = if plane.extent.is_empty() {
        None
    } else {
        Some(rustgis_map::layout::fit_scale_plane_exact(m, &plane.extent, (el.w, el.h), *bearing).ok_or("nothing to zoom to")?)
    };
    // A feature without geometry (common in CSV and GeoJSON), or none the map can place (none of
    // it converts, or it's all past the map's horizon), still steps to its page, so stepping and an
    // export of every page go past it, but leaves the frame where it was, for the caller to say.
    let fit = match placed {
        None => SeriesFit::Kept,
        Some(_) if plane.boxed => SeriesFit::Boxed,
        Some(_) => SeriesFit::Drawn,
    };
    if let Some((c, sc)) = placed
        && let Some(ElementKind::MapFrame { center, scale, .. }) =
            s.project.layouts.get_mut(li).and_then(|l| l.element_mut(sr.frame)).map(|e| &mut e.kind)
    {
        *center = c;
        *scale = sc;
    }
    // A profile at the frame's scale is as wide as this page's says (#5194).
    if let Some(l) = s.project.layouts.get_mut(li) {
        l.fit_scale_widths();
    }
    if let Some(sr) = s.project.layouts.get_mut(li).and_then(|l| l.series.as_mut()) {
        sr.page = page;
    }
    Ok((json!({"page": page, "pages": n, "name": name}), fit))
}

#[cfg(test)]
mod page_list_tests {
    use super::page_list;

    /// A notice names its pages from 1: one, a few joined with "and", past ten the first ten and
    /// how many more.
    #[test]
    fn a_notice_names_its_pages_from_one_and_counts_past_ten() {
        assert_eq!(page_list(&[2]).english(), "page 3");
        assert_eq!(page_list(&[0, 6, 11]).english(), "pages 1, 7 and 12");
        let many: Vec<usize> = (0..13).collect();
        assert_eq!(page_list(&many).english(), "pages 1, 2, 3, 4, 5, 6, 7, 8, 9, 10 and 3 more");
    }
}
