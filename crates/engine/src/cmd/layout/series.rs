//! Map series.

use super::*;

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

pub(in crate::cmd::layout) fn series_page(s: &mut Session, p: &Value) -> CmdResult {
    let li = index(s, p)?;
    let (layer, field) = series_layer(s, li)?.ok_or("the layout has no map series")?;
    let n = layer.dataset.features.len();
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
    // The page's feature extent, with the series margin.
    // A feature without geometry (common in CSV and GeoJSON) leaves the frame where it was.
    let e = layer.rows_extent([page]);
    let name = if page < n { rustgis_map::layout::series_page_name(layer, field, page) } else { String::new() };
    if !e.is_empty() {
        set_frame(s, li, sr.frame, &rustgis_map::layout::series_extent(&e, sr.margin))?;
    }
    if let Some(sr) = s.project.layouts.get_mut(li).and_then(|l| l.series.as_mut()) {
        sr.page = page;
    }
    Ok(json!({"page": page, "pages": n, "name": name}))
}
