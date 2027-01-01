//! A view is decoded and projected on the source worker. The UI installs Arc-backed caches.
use rustgis_data::query::Expr;
use rustgis_data::raster::Crs;
use rustgis_data::source::{Applied, Batch, FeatureSource, Request, WindowRowOrder, memory};
use rustgis_data::{DataError, Dataset, Field, Geometry, Result};
use rustgis_geom::Extent;
use std::sync::Arc;

#[derive(Clone)]
pub(crate) struct Cache {
    pub areas: super::AmbiguousAreas,
    pub projected: Arc<Vec<Option<Geometry>>>,
    /// Whether the rows are drawn as they are (on a map in the source's own system), with no
    /// projected copy (`projected` empty, [`crate::Layer::projected_in`]).
    pub own: bool,
    pub extents: Arc<Vec<Extent>>,
    pub vertices: usize,
    pub key: String,
    pub mean_bytes: usize,
    pub projected_bytes: usize,
    /// The read kept the definition query's matches (its `matched` counts them).
    pub filtered: bool,
    /// How much of the definition query the source applied as it read, when it applied some (its
    /// `matched` counts the rows it kept).
    pub narrowed: Option<Applied>,
    /// Whether this retained read was verified to hold the complete source.
    pub whole: bool,
    /// Whole-layer positions established for this window's definition query.
    pub row_order: Option<WindowRowOrder>,
    pub row_order_refused: bool,
    /// How `@row_number` numbers the window's rows, with or without a definition query.
    pub numbers: rustgis_data::RowNumbers,
    /// The system its rows are given in, the source's own ([`FeatureSource::coord_crs`]).
    pub crs: Crs,
}

fn base_bytes(batch: &Batch, projected: &Drawn) -> usize {
    memory::features_bytes(&batch.features)
        .max(rustgis_data::Features::held_bytes_for_rows(&batch.features))
        .saturating_add(projected.as_ref().map_or(0, crate::lod::cache_bytes))
        .saturating_add(batch.features.len().saturating_mul(std::mem::size_of::<Extent>()))
}

/// A window's rows as drawn ([`projected_rows`]): `None` when drawn as they are, with no copy.
type Drawn = Option<Vec<Option<Geometry>>>;

/// The extents, the vertices thinning can drop, and the bytes of a window's rows as drawn.
fn drawn_stats(features: &[rustgis_data::Feature], projected: &Drawn) -> (Arc<Vec<Extent>>, usize, usize) {
    // One walk over the rows as drawn, with no list of them beside the window.
    let mut vertices = 0;
    let mut extent = |g: Option<&Geometry>| {
        vertices += g.map_or(0, crate::lod::thinnable);
        g.map_or(Extent::EMPTY, Geometry::extent)
    };
    let extents = Arc::new(match projected {
        Some(p) => p.iter().map(|g| extent(g.as_ref())).collect(),
        None => features.iter().map(|f| extent(geometry(f).as_deref())).collect(),
    });
    (extents, vertices, projected.as_ref().map_or(0, crate::lod::cache_bytes))
}

fn retain_evenly<T>(items: &mut Vec<T>, kept: usize) {
    let total = items.len();
    let mut carry = total.saturating_sub(kept);
    items.retain(|_| {
        carry += kept;
        if carry >= total {
            carry -= total;
            true
        } else {
            false
        }
    });
    items.shrink_to_fit();
}

/// A layer's definition query, with the fields it names columns from (the layer's).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Query {
    pub text: String,
    pub fields: Vec<Field>,
    pub env: rustgis_data::query::Env,
}

/// The bytes of features held at once while a filtered read walks the source.
const FILTER_CHUNK_BYTES: usize = 8 << 20;

pub(super) const ROW_ORDER_REFUSAL: &str =
    "The definition query uses @row_number, but this view can't determine the rows' positions in the whole layer. Use Load All Features.";

/// Reads a view for the worker: within `bytes` (an interactive view) or whole up to `req.limit`
/// (`full`, a render or export), with the layer's definition query applied before the limit.
pub(super) fn read_mode(
    source: &dyn FeatureSource,
    req: &Request,
    bytes: usize,
    projection: &crate::Projection,
    estimate: usize,
    full: bool,
    fields: Option<usize>,
    query: Option<&Query>,
) -> Result<(Batch, Cache)> {
    let read = |source: &dyn FeatureSource| -> Result<(Batch, Cache)> {
        if full {
            Ok(whole(source.read(req)?, projection, source.coord_crs()))
        } else {
            read_with_fields(source, req, bytes, projection, estimate, fields)
        }
    };
    // A query that doesn't parse draws every feature, so the view is read as without one.
    let Some(query) = query else { return read(source) };
    let Some((scratch, expr)) = parsed_query(source, query) else { return read(source) };
    let row_number = rustgis_data::query::reads_row_number(&query.text);
    // A source that applies the query as it reads (a database, in its own query) reads only the
    // rows it keeps, so a sample is of them. The layer still filters what it reads by the whole
    // query, which rows that already match pass.
    let narrowed = if row_number { None } else { source.narrowed(&expr, &query.fields) };
    let (source, applied) = match &narrowed {
        Some(n) => (n.source.as_ref(), Some(n.applied)),
        None => (source, None),
    };
    // A view read whole is filtered exactly by the layer. A sampled one would leave matches out
    // (#1456): the source is walked instead, keeping up to the view's limit of the matches.
    // Half the budget holds them; their projection and display levels take the rest.
    let mut first = read(source)?;
    if full {
        check_areas(&expr, &scratch, &first.0.features, &source.info().name, first.0.complete)?;
    }
    // Every row read matches, and the read's count is of matches.
    first.1.narrowed = applied;
    if applied == Some(Applied::Exactly) {
        first.1.filtered = true;
        return Ok(first);
    }
    if row_number {
        // Known positions for a sample do not prove that the query's matches survived thinning.
        first.1.row_order = first.0.complete.then(|| source.window_row_order(&first.0)).flatten();
        first.1.row_order_refused = !first.0.complete || (first.1.row_order.is_none() && !first.0.features.is_empty());
        return Ok(first);
    }
    if first.0.complete || !source.walks_views() {
        return Ok(first);
    }
    drop(first);
    let (batch, areas) = read_filtered(source, req, if full { usize::MAX } else { bytes / 2 }, scratch, &expr, full, &query.env)?;
    let crs = source.coord_crs();
    let (batch, mut cache) = if full { whole(batch, projection, crs) } else { fit(batch, bytes, projection, fields, crs)? };
    cache.filtered = true;
    if rustgis_data::query::uses_area(&expr) {
        cache.areas = areas;
    }
    Ok((batch, cache))
}

/// How much of `query` `source` applies as it reads, `None` for none of it:
/// [`FeatureSource::narrowed`]. Reads nothing.
pub(super) fn narrows(source: &dyn FeatureSource, query: &Query) -> Option<Applied> {
    if rustgis_data::query::reads_row_number(&query.text) {
        return None;
    }
    let (_, expr) = parsed_query(source, query)?;
    source.narrowed(&expr, &query.fields).map(|n| n.applied)
}

/// What a sampled view of `source` is walked with, keeping the matches: the parsed `query` and a
/// dataset of its fields to hold each chunk. `None` when the source doesn't walk a view
/// ([`FeatureSource::walks_views`]), the query doesn't parse, or a spatial walk cannot number
/// every matching row in the layer.
pub(super) fn walked(source: &dyn FeatureSource, query: &Query) -> Option<(Dataset, Expr)> {
    if !source.walks_views() {
        return None;
    }
    parsed_query(source, query).filter(|_| !rustgis_data::query::reads_row_number(&query.text))
}

/// Parse against metadata even when a source cannot be walked: its decoded view still needs
/// validation before a geometry measurement expression is evaluated by the layer.
fn parsed_query(source: &dyn FeatureSource, query: &Query) -> Option<(Dataset, Expr)> {
    let info = source.info();
    let mut scratch = Dataset::new(info.name.clone(), info.geometry_type, query.fields.clone());
    // Its chunks come in the source's own system, which `$area` and `$length` measure from.
    scratch.held_in = source.coord_crs();
    // `$area` reads a loop around a pole by the side its source says is inside (#1354).
    scratch.polygon_on_left = source.polygon_on_left();
    let expr = rustgis_data::query::parse(&query.text, &scratch).ok()?;
    Some((scratch, expr))
}

/// The features of `req` that `expr` keeps, walking every feature of its extent: an evenly
/// spread sample of the matches when more than `req.limit` of them, or more than `bytes`, match.
/// `scratch` holds each chunk, with the fields `expr` was parsed against.
fn read_filtered(
    source: &dyn FeatureSource,
    req: &Request,
    bytes: usize,
    mut scratch: Dataset,
    expr: &Expr,
    strict: bool,
    env: &rustgis_data::query::Env,
) -> Result<(Batch, super::AmbiguousAreas)> {
    let limit = req.limit.max(1);
    let (mut kept, mut kept_bytes, mut step, mut seen) = (Vec::new(), 0usize, 1u64, 0u64);
    let mut areas = super::AmbiguousAreas::default();
    let measures_area = rustgis_data::query::uses_area(expr);
    // By the whole request, its box in the source's own system too, where the source narrows by
    // that box itself (a Shapefile, as its first read does): a map in that system keeps features
    // its longitude/latitude extent would leave out (#2778). Another source is walked by the
    // extent, as before, which keeps its index; walking it by its own box would visit every
    // feature.
    let walked = if source.walks_own_box() { *req } else { Request { own: None, ..*req } };
    let summary = source.visit_request_chunks(&walked, FILTER_CHUNK_BYTES, &mut |chunk| {
        scratch.features = chunk.into();
        if strict
            && measures_area
            && let Some(message) = scratch.ambiguous_area_message(scratch.features.rows().filter_map(|f| f.geometry()))
        {
            return Err(DataError::Format(format!(
                "Definition query: {}: {message}; count covers this decoded chunk of {} feature(s)",
                scratch.name,
                scratch.features.len()
            )));
        }
        if measures_area && !strict {
            areas.include(super::AmbiguousAreas::from_features_in(&scratch.features, scratch.held_in));
        }
        let keep: Vec<bool> = (0..scratch.features.len()).map(|r| rustgis_data::query::matches(expr, &scratch, r, env)).collect();
        for (feature, _) in std::mem::take(&mut scratch.features).into_iter().zip(keep).filter(|(_, k)| *k) {
            seen += 1;
            if !(seen - 1).is_multiple_of(step) {
                continue;
            }
            kept_bytes = kept_bytes.saturating_add(memory::feature_bytes(&feature));
            kept.push(feature);
            // Every other match kept, at twice the step, as a source's own sample does.
            while kept.len() > 1 && (kept.len() > limit || kept_bytes > bytes) {
                let mut i = 0;
                kept.retain(|_| {
                    i += 1;
                    i % 2 == 1
                });
                kept_bytes = memory::features_bytes(&kept);
                step = step.saturating_mul(2);
            }
        }
        Ok(())
    })?;
    Ok((
        Batch {
            features: kept,
            matched: seen,
            complete: step == 1,
            skipped: summary.skipped,
            unread_dates: summary.unread_dates,
            rounded_dates: summary.rounded_dates,
            null_text: summary.null_text,
            notes: summary.notes,
            not_utf8: summary.not_utf8,
            every_row: None,
        },
        areas,
    ))
}

/// Why the extent of the features `query` keeps can't be measured on `source`: `None` when it
/// can, by a source that applies every term of the query as it reads (a database), or when the
/// query doesn't parse (it shows every feature). A file isn't read whole to find them (#4301).
/// Reads nothing.
pub(super) fn unmeasured(source: &dyn FeatureSource, query: &Query) -> Option<&'static str> {
    if rustgis_data::query::reads_row_number(&query.text) {
        return Some("a query using @row_number");
    }
    if rustgis_data::query::reads_series_page(&query.text) {
        return Some("a query using the map series page");
    }
    let (_, expr) = parsed_query(source, query)?;
    match source.narrowed(&expr, &query.fields).map(|n| n.applied) {
        Some(Applied::Exactly | Applied::Rechecked) => None,
        Some(Applied::Part) => Some("the database applies only part of the query"),
        None => Some("only a database that applies the whole query measures the features it shows"),
    }
}

/// The extent in longitude/latitude of the features of `source` that `query` keeps, measured by
/// the source where it applies every term of the query as it reads
/// ([`FeatureSource::measured_extent`]; one request, which doesn't stop for Cancel), else refused
/// ([`unmeasured`]). A query that doesn't parse shows every feature ([`super::Measured::Whole`]).
pub(super) fn shown_extent(source: &dyn FeatureSource, query: &Query) -> Result<super::Measured> {
    if let Some(why) = unmeasured(source, query) {
        return Ok(super::Measured::Refused(why.into()));
    }
    let Some((_, expr)) = parsed_query(source, query) else { return Ok(super::Measured::Whole) };
    // A query rechecked for a LIKE is measured by the source too: the expression only gives up on a
    // LIKE (unknown, so the row isn't shown) where the source decides it, so the source matches
    // every row the layer shows and perhaps a few more, and its extent holds every one shown.
    let narrowed = source.narrowed(&expr, &query.fields).filter(|n| n.applied != Applied::Part);
    match narrowed.and_then(|n| n.source.measured_extent()) {
        Some(measured) => measured.map(super::Measured::Extent),
        None => Ok(super::Measured::Refused("the database couldn't measure it".into())),
    }
}

/// An expression parsed against source metadata still needs validation against decoded geometry.
/// `held`, the query's scratch dataset, holds its coordinates as the source gives them, so the
/// features' places are read in longitude/latitude from that system.
fn check_areas(expr: &Expr, held: &Dataset, features: &[rustgis_data::Feature], name: &str, complete: bool) -> Result<()> {
    if rustgis_data::query::uses_area(expr)
        && let Some(message) = held.ambiguous_area_message(features.iter().filter_map(|f| f.as_row().geometry()))
    {
        let scope = if complete { String::new() } else { format!("; count covers the {} feature(s) read for this view", features.len()) };
        return Err(DataError::Format(format!("Definition query: {name}: {message}{scope}")));
    }
    Ok(())
}

/// A whole read's cache: every feature projected, without a byte budget.
fn whole(batch: Batch, projection: &crate::Projection, crs: Crs) -> (Batch, Cache) {
    let flat = crate::projection::Flat::of(projection);
    let projected = projected_rows(&flat, crs, &batch.features);
    let (extents, vertices, projected_bytes) = drawn_stats(&batch.features, &projected);
    let cache = Cache {
        areas: super::AmbiguousAreas::from_features_in(batch.features.iter().map(rustgis_data::Feature::as_row), crs),
        extents,
        vertices,
        mean_bytes: 0,
        projected_bytes,
        own: projected.is_none(),
        projected: Arc::new(projected.unwrap_or_default()),
        key: projection.code(),
        filtered: false,
        narrowed: None,
        whole: false,
        row_order: None,
        row_order_refused: false,
        numbers: rustgis_data::RowNumbers::Unknown,
        crs,
    };
    (batch, cache)
}

/// Each feature's geometry, given in `crs` (the source's own system), in the map's coordinates on
/// `flat`, as the map draws a layer held there ([`crate::projection::Flat::held`]): none when the
/// system can't be converted, as the map draws none of such a layer.
/// A window's rows as `flat` draws them: `None` on a map in the system they are given in, which
/// draws them as they are, with no copy (#2032 C2f).
fn projected_rows(flat: &crate::projection::Flat, crs: Crs, features: &[rustgis_data::Feature]) -> Drawn {
    if crs == Crs::LonLat {
        return Some(features.iter().map(|f| geometry(f).map(|g| flat.project(&g))).collect());
    }
    match flat.held(crs) {
        Ok(held) if held.is_identity() => None,
        Ok(held) => Some(features.iter().map(|f| geometry(f).map(|g| held.geometry(&g).0)).collect()),
        Err(_) => Some(features.iter().map(|_| None).collect()),
    }
}

/// A window row's geometry.
fn geometry(f: &rustgis_data::Feature) -> Option<std::borrow::Cow<'_, Geometry>> {
    f.as_row().geometry()
}

#[cfg(test)]
fn read(
    source: &dyn FeatureSource,
    req: &Request,
    bytes: usize,
    projection: &crate::Projection,
    estimate: usize,
) -> Result<(Batch, Cache)> {
    read_with_fields(source, req, bytes, projection, estimate, None)
}

/// The same row count bound sizes a view read and a render sample. Leave room for
/// projection and display levels beside the estimated bytes of the decoded rows.
pub(super) fn count_for(limit: usize, bytes: usize, mean_bytes: usize) -> usize {
    let base_budget = bytes.saturating_mul(3) / 4;
    limit.min(base_budget.saturating_mul(9) / 10 / mean_bytes.max(1)).max(usize::from(limit > 0))
}

/// Reads a view within `bytes`: a small probe sizes the rows (unless `estimate` already has),
/// then as many as fit, padded to the layer's `fields`.
fn read_with_fields(
    source: &dyn FeatureSource,
    req: &Request,
    bytes: usize,
    projection: &crate::Projection,
    estimate: usize,
    fields: Option<usize>,
) -> Result<(Batch, Cache)> {
    let flat = crate::projection::Flat::of(projection);
    let crs = source.coord_crs();
    let count_for = |cost| count_for(req.limit, bytes, cost);
    let mut request = Request { limit: if estimate == 0 { req.limit.min(64) } else { count_for(estimate) }, ..*req };
    let mut batch =
        if estimate == 0 || req.limit == 0 { source.read_budgeted(&request, bytes)? } else { source.read_to_fit(&request, bytes)? };
    // Trusted row sizes avoid a second probe, but never exempt a newly oversized row.
    refuse_oversized(&batch, bytes)?;
    pad(&mut batch, bytes, fields)?;
    let project = |batch: &Batch| projected_rows(&flat, crs, &batch.features);
    let mut projected = project(&batch);
    // The first small uniform sample measures real geometry and trimmed attributes rather
    // than padded DBF widths. Later windows reuse the measured bytes per row, avoiding a
    // second probe. This fills the available budget instead of leaving most of it unused.
    if estimate == 0 && !batch.complete {
        // An initial sample may hit only deleted/unreadable rows. It is not proof that
        // the matching extent is empty; let the bounded provider try a wider sample.
        let mean = if batch.features.is_empty() {
            std::mem::size_of::<rustgis_data::Feature>().saturating_mul(4)
        } else {
            base_bytes(&batch, &projected).div_ceil(batch.features.len())
        };
        let target = count_for(mean);
        if target > request.limit {
            drop(projected);
            drop(batch);
            request.limit = target;
            batch = source.read_budgeted(&request, bytes)?;
            pad(&mut batch, bytes, fields)?;
            projected = project(&batch);
        }
    }
    trim(batch, projected, bytes, projection, crs)
}

/// A view read some other way (a filtered walk) fitted to the view's `bytes` as a read is.
fn fit(mut batch: Batch, bytes: usize, projection: &crate::Projection, fields: Option<usize>, crs: Crs) -> Result<(Batch, Cache)> {
    refuse_oversized(&batch, bytes)?;
    pad(&mut batch, bytes, fields)?;
    let flat = crate::projection::Flat::of(projection);
    let projected = projected_rows(&flat, crs, &batch.features);
    trim(batch, projected, bytes, projection, crs)
}

/// Refuses a read holding a feature larger than the whole view budget.
fn refuse_oversized(batch: &Batch, bytes: usize) -> Result<()> {
    if batch.features.iter().any(|f| std::mem::size_of::<rustgis_data::Feature>().saturating_add(memory::feature_bytes(f)) > bytes) {
        return Err(DataError::Format("one feature exceeds the view memory budget; load it explicitly for full processing".into()));
    }
    Ok(())
}

/// Gives every feature the layer's `fields` attributes, first keeping as many rows as their
/// padded attributes fit in `bytes`.
fn pad(batch: &mut Batch, bytes: usize, fields: Option<usize>) -> Result<()> {
    if let Some(fields) = fields {
        let row =
            fields.saturating_mul(std::mem::size_of::<rustgis_data::Value>()).saturating_add(std::mem::size_of::<rustgis_data::Feature>());
        let kept = bytes / row;
        if !batch.features.is_empty() && kept == 0 {
            return Err(DataError::Format(
                "one attribute row exceeds the view memory budget; load it explicitly for full processing".into(),
            ));
        }
        if batch.features.len() > kept {
            retain_evenly(&mut batch.features, kept);
            batch.complete = false;
        }
        for feature in &mut batch.features {
            feature.fit_values(fields);
        }
    }
    Ok(())
}

/// Thins the rows and their projection evenly until they fit three quarters of `bytes`, and
/// builds the window's cache.
fn trim(mut batch: Batch, mut projected: Drawn, bytes: usize, projection: &crate::Projection, crs: Crs) -> Result<(Batch, Cache)> {
    let base_budget = bytes.saturating_mul(3) / 4;
    // Keep room for display levels. Actual allocation accounting also handles projections
    // that split at a world seam and create more parts than the original geometry.
    loop {
        let used = base_bytes(&batch, &projected);
        // The display-cache reservation is optional: one indivisible feature may
        // use the entire assigned budget, leaving no room for display copies.
        if used <= base_budget || (batch.features.len() <= 1 && used <= bytes) {
            break;
        }
        if batch.features.len() <= 1 {
            return Err(DataError::Format(
                "one projected feature exceeds the view memory budget; load it explicitly for full processing".into(),
            ));
        }
        let kept = batch.features.len().saturating_mul(base_budget) / used.max(1);
        let kept = kept.max(1).min(batch.features.len() - 1);
        retain_evenly(&mut batch.features, kept);
        if let Some(p) = &mut projected {
            retain_evenly(p, kept);
        }
        batch.complete = false;
    }
    let (extents, vertices, projected_bytes) = drawn_stats(&batch.features, &projected);
    let mean_bytes = base_bytes(&batch, &projected).div_ceil(batch.features.len().max(1));
    let areas = super::AmbiguousAreas::from_features_in(batch.features.iter().map(rustgis_data::Feature::as_row), crs);
    Ok((
        batch,
        Cache {
            areas,
            own: projected.is_none(),
            projected: Arc::new(projected.unwrap_or_default()),
            extents,
            vertices,
            key: projection.code(),
            mean_bytes,
            projected_bytes,
            filtered: false,
            narrowed: None,
            whole: false,
            row_order: None,
            row_order_refused: false,
            numbers: rustgis_data::RowNumbers::Unknown,
            crs,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_data::{Dataset, Field, FieldType, GeometryType, Value};
    use rustgis_geom::Coord;

    #[test]
    fn ambiguous_polar_area_queries_fail_for_complete_and_chunked_sources() {
        let c = Coord::new;
        let bad = vec![c(-180.0, 90.0), c(180.0, 90.0), c(-90.0, -90.0), c(90.0, -80.0)];
        let mut ds = Dataset::new("Polar", GeometryType::Polygon, vec![]);
        ds.push(Some(Geometry::Polygon(vec![vec![bad.clone()]])), vec![]);
        ds.push(Some(Geometry::Polygon(vec![vec![bad]])), vec![]);
        let (bytes, _) = rustgis_data::io::write_bytes(&ds, "fgb").unwrap();
        let source = rustgis_data::source::open_bytes("polar.fgb", bytes, None).unwrap();
        let query = Query { text: "$area > 0".into(), fields: vec![], env: Default::default() };
        let req = Request::all();
        let error =
            read_mode(source.as_ref(), &req, usize::MAX, &crate::Projection::WebMercator, 0, true, None, Some(&query)).err().unwrap();
        assert!(error.to_string().contains("2 ring(s) in 2 feature(s)"), "{error}");
        let scratch = Dataset::new("Polar", GeometryType::Polygon, vec![]);
        let expr = rustgis_data::query::parse(&query.text, &scratch).unwrap();
        let error =
            read_filtered(source.as_ref(), &Request { extent: None, limit: 1, own: None }, usize::MAX, scratch, &expr, true, &query.env)
                .unwrap_err();
        assert!(error.to_string().contains("Polar") && error.to_string().contains("2 ring(s) in 2 feature(s)"), "{error}");
        // Text mentioning $area is ordinary text, not a request to measure the geometry.
        let text = Query { text: "'$area' = '$area'".into(), fields: vec![], env: Default::default() };
        let (batch, _) = read_mode(source.as_ref(), &req, usize::MAX, &crate::Projection::WebMercator, 0, true, None, Some(&text)).unwrap();
        assert_eq!(batch.features.len(), 2);
        struct Opaque(Box<dyn FeatureSource>);
        impl FeatureSource for Opaque {
            fn info(&self) -> &rustgis_data::source::SourceInfo {
                self.0.info()
            }
            fn read(&self, req: &Request) -> Result<Batch> {
                self.0.read(req)
            }
        }
        let opaque = Opaque(source);
        assert!(!opaque.visits_chunks());
        let error = read_mode(&opaque, &req, usize::MAX, &crate::Projection::WebMercator, 0, true, None, Some(&query)).err().unwrap();
        assert!(error.to_string().contains("2 ring(s) in 2 feature(s)"), "{error}");
    }

    /// A source read whole, and narrowed to the rows of week 1 as a database narrows its query
    /// ([`FeatureSource::narrowed`]), applying `applied` of it.
    struct Narrowing {
        whole: Box<dyn FeatureSource>,
        applied: Applied,
    }

    fn points(keep: impl Fn(i64) -> bool) -> Box<dyn FeatureSource> {
        let mut ds = Dataset::new("weeks", GeometryType::Point, vec![Field::new("week", FieldType::Integer)]);
        for i in (0..400).filter(|i| keep(i % 4)) {
            ds.push(Some(Geometry::Point(Coord::new(i as f64 * 0.01, 0.0))), vec![Value::Int(i % 4)]);
        }
        let (bytes, _) = rustgis_data::io::write_bytes(&ds, "fgb").unwrap();
        rustgis_data::source::open_bytes("weeks.fgb", bytes, None).unwrap()
    }

    /// A source that can't be walked, as a database's.
    struct Unwalked(Box<dyn FeatureSource>);
    impl FeatureSource for Unwalked {
        fn info(&self) -> &rustgis_data::source::SourceInfo {
            self.0.info()
        }
        fn read(&self, req: &Request) -> Result<Batch> {
            self.0.read(req)
        }
        fn measured_extent(&self) -> Option<Result<Extent>> {
            Some(Ok(self.0.info().extent))
        }
    }

    impl FeatureSource for Narrowing {
        fn info(&self) -> &rustgis_data::source::SourceInfo {
            self.whole.info()
        }
        fn read(&self, req: &Request) -> Result<Batch> {
            self.whole.read(req)
        }
        fn narrowed(&self, _: &Expr, _: &[Field]) -> Option<rustgis_data::source::Narrowed> {
            Some(rustgis_data::source::Narrowed { source: Box::new(Unwalked(points(|w| w == 1))), applied: self.applied })
        }
    }

    /// A source a whole read walks (a database's) but a view doesn't.
    struct Loaded(Narrowing);
    impl FeatureSource for Loaded {
        fn info(&self) -> &rustgis_data::source::SourceInfo {
            self.0.info()
        }
        fn read(&self, req: &Request) -> Result<Batch> {
            self.0.read(req)
        }
        fn narrowed(&self, query: &Expr, fields: &[Field]) -> Option<rustgis_data::source::Narrowed> {
            let n = self.0.narrowed(query, fields)?;
            Some(rustgis_data::source::Narrowed {
                source: Box::new(Loaded(Narrowing { whole: n.source, applied: n.applied })),
                applied: n.applied,
            })
        }
        fn visits_chunks(&self) -> bool {
            true
        }
        fn walks_views(&self) -> bool {
            false
        }
    }

    /// A sampled view of a source that applies part of the query keeps its sample when the
    /// source doesn't walk views, though it can be walked whole.
    #[test]
    fn a_source_that_doesnt_walk_views_keeps_its_sample() {
        let query = Query { text: "week = 1".into(), fields: vec![Field::new("week", FieldType::Integer)], env: Default::default() };
        let req = Request { extent: None, limit: 50, own: None };
        let source = Loaded(Narrowing { whole: points(|_| true), applied: Applied::Part });
        let (batch, cache) = read_mode(&source, &req, usize::MAX, &crate::Projection::WebMercator, 0, true, None, Some(&query)).unwrap();
        assert_eq!((batch.matched, cache.filtered, cache.narrowed), (100, false, Some(Applied::Part)));
        assert!(source.visits_chunks() && walked(&source, &query).is_none());
    }

    /// A view of a source that applies the query as it reads is a sample of the matches, counted,
    /// where one that can't is a sample of every row (which the layer then filters).
    #[test]
    fn a_source_that_applies_the_query_reads_only_its_matches() {
        let query = Query { text: "week = 1".into(), fields: vec![Field::new("week", FieldType::Integer)], env: Default::default() };
        let req = Request { extent: None, limit: 50, own: None };
        let read = |source: &dyn FeatureSource| {
            read_mode(source, &req, usize::MAX, &crate::Projection::WebMercator, 0, true, None, Some(&query)).unwrap()
        };
        let weeks = |b: &Batch| b.features.iter().map(|f| f.attrs.first().cloned()).collect::<Vec<_>>();
        let (batch, cache) = read(&Narrowing { whole: points(|_| true), applied: Applied::Exactly });
        assert_eq!((batch.features.len(), batch.matched, batch.complete, cache.filtered), (50, 100, false, true));
        assert!(weeks(&batch).iter().all(|w| *w == Some(Value::Int(1))));
        assert_eq!(narrows(&Narrowing { whole: points(|_| true), applied: Applied::Exactly }, &query), Some(Applied::Exactly));
        // Part of the query applied: the rows still need the whole of it, so the read isn't
        // taken as its matches.
        let (batch, cache) = read(&Narrowing { whole: points(|_| true), applied: Applied::Part });
        assert_eq!((batch.matched, cache.filtered, cache.narrowed), (100, false, Some(Applied::Part)));
        assert_eq!(narrows(&Narrowing { whole: points(|_| true), applied: Applied::Part }, &query), Some(Applied::Part));
        // Every term applied, one the layer may answer otherwise: still checked by the layer.
        let (batch, cache) = read(&Narrowing { whole: points(|_| true), applied: Applied::Rechecked });
        assert_eq!((batch.matched, cache.filtered, cache.narrowed), (100, false, Some(Applied::Rechecked)));
        // Not narrowed: a sample of every row.
        let unwalked = Unwalked(points(|_| true));
        let (batch, cache) = read(&unwalked);
        assert_eq!((batch.matched, cache.filtered, cache.narrowed), (400, false, None));
        assert!(weeks(&batch).iter().any(|w| *w != Some(Value::Int(1))));
        assert_eq!(narrows(&unwalked, &query), None);
        // A row number reads the whole layer's order: never narrowed.
        let numbered = Query { text: "week = 1 AND @row_number > 0".into(), ..query.clone() };
        assert_eq!(narrows(&Narrowing { whole: points(|_| true), applied: Applied::Exactly }, &numbered), None);
    }

    /// The extent of a query's features: measured by a source that applies every term of it, and
    /// refused, saying why, by one that applies part of it or none (a file isn't walked).
    #[test]
    fn the_extent_of_a_querys_features_is_measured_by_a_database_that_applies_it() {
        use super::super::Measured;
        let query = Query { text: "week = 1".into(), fields: vec![Field::new("week", FieldType::Integer)], env: Default::default() };
        // Week 1 is every fourth point from the second: 0.01 to 3.97 east.
        let matches = Measured::Extent(Extent::new(1.0 * 0.01, 0.0, 397.0 * 0.01, 0.0));
        for applied in [Applied::Exactly, Applied::Rechecked] {
            assert_eq!(shown_extent(&Narrowing { whole: points(|_| true), applied }, &query).unwrap(), matches, "{applied:?}");
        }
        let refused = |source: &dyn FeatureSource, query: &Query| match shown_extent(source, query).unwrap() {
            Measured::Refused(why) => why,
            other => panic!("measured {other:?}"),
        };
        assert_eq!(
            refused(&Narrowing { whole: points(|_| true), applied: Applied::Part }, &query),
            "the database applies only part of the query"
        );
        assert_eq!(
            refused(points(|_| true).as_ref(), &query),
            "only a database that applies the whole query measures the features it shows"
        );
        let numbered = Query { text: "week = 1 AND @row_number > 0".into(), ..query.clone() };
        assert_eq!(refused(points(|_| true).as_ref(), &numbered), "a query using @row_number");
        // A query that doesn't parse shows every feature.
        let broken = Query { text: "week =".into(), ..query.clone() };
        assert_eq!(shown_extent(points(|_| true).as_ref(), &broken).unwrap(), Measured::Whole);
    }

    fn source() -> Box<dyn FeatureSource> {
        let mut ds = Dataset::new("complex", GeometryType::Polyline, vec![Field::new("text", FieldType::Text)]);
        for i in 0..600 {
            ds.push(
                Some(Geometry::Line(vec![(0..80).map(|j| Coord::new(i as f64 * 0.01, j as f64 * 0.001)).collect()])),
                vec![Value::Text("x".repeat(300))],
            );
        }
        let (bytes, _) = rustgis_data::io::write_bytes(&ds, "fgb").unwrap();
        rustgis_data::source::open_bytes("complex.fgb", bytes, None).unwrap()
    }

    #[test]
    fn byte_budget_prepares_aligned_projection_and_preserves_full_processing() {
        let source = source();
        let budget = 128 * 1024;
        let projection = crate::Projection::Custom("robinson +lon_0=150".into());
        let (batch, cache) = read(source.as_ref(), &Request::all(), budget, &projection, 0).unwrap();
        assert!(!batch.complete);
        assert!(batch.features.len() < 600 && !batch.features.is_empty());
        assert_eq!(batch.features.len(), cache.projected.len());
        let bytes = memory::features_bytes(&batch.features)
            + crate::lod::cache_bytes(&cache.projected)
            + cache.extents.capacity() * std::mem::size_of::<Extent>();
        assert!(bytes <= budget * 3 / 4, "{bytes}");
        assert!(bytes >= budget / 2, "available memory was wasted by an overly thin sample: {bytes}");
        let flat = crate::projection::Flat::of(&projection);
        for (row, projected) in batch.features.iter().zip(cache.projected.iter()) {
            assert_eq!(*projected, row.geometry.as_ref().map(|g| flat.project(g)));
        }
        assert_eq!(source.read(&Request::all()).unwrap().features.len(), 600);
    }

    /// A source in the system its map is drawn in gives a window drawn as its rows are: no copy
    /// is made or counted against the budget, so more rows fit; one in another system gets a
    /// converted copy (#2032 C2f).
    #[test]
    fn a_window_on_a_map_in_its_sources_system_makes_no_copy() {
        struct InUtm(Box<dyn FeatureSource>);
        impl FeatureSource for InUtm {
            fn info(&self) -> &rustgis_data::source::SourceInfo {
                self.0.info()
            }
            fn read(&self, req: &Request) -> Result<Batch> {
                self.0.read(req)
            }
            fn coord_crs(&self) -> Crs {
                Crs::Epsg(32632)
            }
        }
        let source = InUtm(source());
        let budget = 128 * 1024;
        let own = crate::Projection::Custom("EPSG:32632".into());
        let (batch, cache) = read(&source, &Request::all(), budget, &own, 0).unwrap();
        assert!(cache.own && cache.projected.is_empty() && cache.projected_bytes == 0);
        assert_eq!(cache.extents.len(), batch.features.len());
        for (row, e) in batch.features.iter().zip(cache.extents.iter()) {
            assert_eq!(*e, row.geometry.as_ref().unwrap().extent());
        }
        let other = crate::Projection::Custom("EPSG:25832".into());
        let (copied, cache) = read(&source, &Request::all(), budget, &other, 0).unwrap();
        assert!(!cache.own && cache.projected.len() == copied.features.len());
        assert!(batch.features.len() > copied.features.len(), "{} vs {}", batch.features.len(), copied.features.len());
    }

    /// A filtered sample of a source on a map in its own system walks the request with its own
    /// box, as the first read does, not the longitude/latitude extent, which may leave features out.
    #[test]
    fn a_filtered_read_in_the_sources_system_walks_its_own_box() {
        /// Gives nothing for a longitude/latitude extent: the features it holds have no place there.
        struct NoLonLat(Box<dyn FeatureSource>);
        impl FeatureSource for NoLonLat {
            fn info(&self) -> &rustgis_data::source::SourceInfo {
                self.0.info()
            }
            fn read(&self, req: &Request) -> Result<Batch> {
                self.0.read(req)
            }
            fn coord_crs(&self) -> Crs {
                Crs::Epsg(32632)
            }
            // As a Shapefile does: its request walk narrows by its own box.
            fn walks_own_box(&self) -> bool {
                true
            }
            fn visit_request_chunks(
                &self,
                req: &Request,
                bytes: usize,
                visit: &mut dyn FnMut(Vec<rustgis_data::Feature>) -> Result<()>,
            ) -> Result<Batch> {
                match req.own {
                    Some((_, b)) if !b.intersects(&Extent::new(0.0, 0.0, 10.0, 10.0)) => Ok(Batch { complete: true, ..Batch::default() }),
                    Some(_) => self.0.visit_chunks(None, bytes, visit),
                    None => self.visit_chunks(req.extent, bytes, visit),
                }
            }
            fn visit_chunks(
                &self,
                extent: Option<Extent>,
                bytes: usize,
                visit: &mut dyn FnMut(Vec<rustgis_data::Feature>) -> Result<()>,
            ) -> Result<Batch> {
                if extent.is_some() {
                    return Ok(Batch { complete: true, ..Batch::default() });
                }
                self.0.visit_chunks(None, bytes, visit)
            }
        }
        let source = NoLonLat(source());
        let scratch = Dataset::new("s", GeometryType::Polygon, vec![]);
        let expr = rustgis_data::query::parse("1 = 1", &scratch).unwrap();
        let req = Request {
            extent: Some(Extent::new(8.0, 45.0, 10.0, 47.0)),
            limit: 10,
            own: Some((Crs::Epsg(32632), Extent::new(0.0, 0.0, 1e6, 1e7))),
        };
        let (batch, _) = read_filtered(&source, &req, usize::MAX, scratch.clone(), &expr, false, &Default::default()).unwrap();
        assert_eq!(batch.matched, 600);
        assert!(!batch.features.is_empty());
        // Walked by that box: none lies in one far from them all.
        let far = Request { own: Some((Crs::Epsg(32632), Extent::new(1e9, 1e9, 1e9 + 1.0, 1e9 + 1.0))), ..req };
        let (batch, _) = read_filtered(&source, &far, usize::MAX, scratch, &expr, false, &Default::default()).unwrap();
        assert_eq!(batch.matched, 0);
    }

    #[test]
    fn installed_windows_share_the_map_budget_and_reuse_prepared_geometry() {
        let mut map = crate::Map::new("budget");
        let mut ids = Vec::new();
        for _ in 0..2 {
            let mut s = super::super::SourceLayer::from_path("memory.fgb", None, source());
            s.limit = 100;
            ids.push(map.add_streamed("complex", s));
        }
        let extent = Extent::new(-10.0, -10.0, 10.0, 10.0);
        settle(&mut map, &extent);
        let flat = map.flat();
        let key = map.projection.code();
        for id in ids {
            let layer = map.layer_mut(id).unwrap();
            assert_eq!(layer.source.as_ref().unwrap().budget(), super::super::VIEW_BYTES / 2);
            assert!(layer.is_cached(&key), "installing a window left projection on the UI thread");
            let cache = layer.projected.clone();
            for tol in [100.0, 10.0, 1.0, 0.1] {
                layer.thinned_in(&flat, &key, tol);
            }
            assert!(Arc::ptr_eq(&cache, &layer.projected), "first zoom reprojected the window");
            assert!(layer.view_cache_bytes() <= layer.source.as_ref().unwrap().budget());
            let mut older = layer.clone();
            older.source.as_mut().unwrap().byte_budget *= 2;
            assert!(!layer.adopt_cache(&older), "a worker using an older, larger budget must not restore its cache");
        }
        map.set_projection(crate::Projection::Custom("robinson".into()));
        settle(&mut map, &extent);
        assert!(map.layers.iter().all(|l| l.is_cached(&map.projection.code())));
    }
    /// [`Narrowing`] for a table without a key: its ids are the rows' numbers as read.
    struct Numbered(Narrowing);
    impl FeatureSource for Numbered {
        fn info(&self) -> &rustgis_data::source::SourceInfo {
            self.0.info()
        }
        fn read(&self, req: &Request) -> Result<Batch> {
            self.0.read(req)
        }
        fn narrowed(&self, query: &Expr, fields: &[Field]) -> Option<rustgis_data::source::Narrowed> {
            self.0.narrowed(query, fields)
        }
        fn numbers_rows(&self) -> bool {
            true
        }
    }

    /// A new definition query on a source that numbers its rows and applies the query as it reads
    /// gives its features other ids: the selection is let go, with a notice. One with ids of its own
    /// keeps it.
    #[test]
    fn a_new_query_lets_go_of_a_selection_by_numbered_ids() {
        let extent = Extent::new(-10.0, -10.0, 10.0, 10.0);
        for numbered in [true, false] {
            let narrowing = Narrowing { whole: points(|_| true), applied: Applied::Exactly };
            let source: Box<dyn FeatureSource> = if numbered { Box::new(Numbered(narrowing)) } else { Box::new(narrowing) };
            let mut map = crate::Map::new("numbered");
            let id = map.add_streamed("weeks", super::super::SourceLayer::from_path("weeks.fgb", None, source));
            settle(&mut map, &extent);
            let layer = map.layer_mut(id).unwrap();
            let rev_before = layer.replacement_revision();
            let rows = &layer.dataset.features;
            let row = (0..rows.len()).find(|&r| rows.value(r, 0) == Value::Int(1)).unwrap();
            layer.selection.push(row);
            layer.definition_query = Some("week = 1".into());
            settle(&mut map, &extent);
            let layer = map.layer_mut(id).unwrap();
            let notes = layer.source.as_mut().unwrap().take_read_notes();
            let said = notes.iter().any(|n| n.text.contains("the selection was cleared"));
            assert_eq!((layer.selection.is_empty(), said), (numbered, numbered), "numbered: {numbered}");
            assert_eq!(
                layer.replacement_revision() != rev_before,
                numbered,
                "renumbered keyless view must bump replacement_revision: numbered={numbered}"
            );
            // Even without a selection, renumbering still bumps replacement_revision so open
            // windowed Identify popups close instead of reusing an old fid (#5064).
            let rev_after_first = layer.replacement_revision();
            layer.selection.clear();
            layer.definition_query = Some("week = 2".into());
            settle(&mut map, &extent);
            let layer = map.layer_mut(id).unwrap();
            assert_eq!(
                layer.replacement_revision() != rev_after_first,
                numbered,
                "renumbered keyless view without selection must still bump replacement_revision"
            );
            // A second clearing, after the first notice was taken, is said again.
            let rows = &layer.dataset.features;
            if let Some(row) = (0..rows.len()).find(|&r| rows.value(r, 0) == Value::Int(1)) {
                layer.selection.push(row);
            }
            layer.definition_query = Some("week >= 1".into());
            settle(&mut map, &extent);
            let layer = map.layer_mut(id).unwrap();
            let notes = layer.source.as_mut().unwrap().take_read_notes();
            let said = notes.iter().any(|n| n.text.contains("the selection was cleared"));
            assert_eq!((layer.selection.is_empty(), said), (numbered, numbered), "again, numbered: {numbered}");
        }
    }

    /// A selection made on the old rows while a renumbering read is pending cannot be restored
    /// against the new rows' reused synthetic ids (#5106).
    #[test]
    fn a_pending_renumbering_read_lets_go_of_a_new_selection() {
        use std::sync::{Condvar, Mutex};

        struct ReleaseOnDrop(Arc<(Mutex<bool>, Condvar)>);
        impl ReleaseOnDrop {
            fn release(&self) {
                let (lock, ready) = &*self.0;
                *lock.lock().unwrap_or_else(|error| error.into_inner()) = true;
                ready.notify_all();
            }
        }
        impl Drop for ReleaseOnDrop {
            fn drop(&mut self) {
                self.release();
            }
        }

        struct Blocked {
            inner: Box<dyn FeatureSource>,
            gate: Arc<(Mutex<bool>, Condvar)>,
        }
        impl FeatureSource for Blocked {
            fn info(&self) -> &rustgis_data::source::SourceInfo {
                self.inner.info()
            }
            fn read(&self, req: &Request) -> Result<Batch> {
                let (lock, ready) = &*self.gate;
                let mut released = lock.lock().unwrap();
                while !*released {
                    released = ready.wait(released).unwrap();
                }
                self.inner.read(req)
            }
        }
        struct PendingNumbered {
            whole: Box<dyn FeatureSource>,
            gate: Arc<(Mutex<bool>, Condvar)>,
        }
        impl FeatureSource for PendingNumbered {
            fn info(&self) -> &rustgis_data::source::SourceInfo {
                self.whole.info()
            }
            fn read(&self, req: &Request) -> Result<Batch> {
                self.whole.read(req)
            }
            fn narrowed(&self, _: &Expr, _: &[Field]) -> Option<rustgis_data::source::Narrowed> {
                Some(rustgis_data::source::Narrowed {
                    source: Box::new(Blocked { inner: points(|week| week == 1), gate: self.gate.clone() }),
                    applied: Applied::Exactly,
                })
            }
            fn numbers_rows(&self) -> bool {
                true
            }
        }

        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let release = ReleaseOnDrop(gate.clone());
        let source = PendingNumbered { whole: points(|_| true), gate: gate.clone() };
        let mut layer = crate::Layer::new_streamed(1, super::super::SourceLayer::from_path("weeks.fgb", None, Box::new(source)));
        let extent = Extent::new(-10.0, -10.0, 10.0, 10.0);
        assert!(!layer.sync_source(&extent, true));
        let revision = layer.replacement_revision();
        layer.definition_query = Some("week = 1".into());
        assert!(layer.sync_source(&extent, false), "the replacement read must remain pending");
        layer.selection.push(0);

        // View-memory eviction can interrupt the pending renumbering read with an empty install,
        // then park the selected ids for the replacement window. The empty install must not
        // consume the renumbering boundary or say that these ids were dropped.
        let mut selected: Vec<_> =
            layer.selection.iter().filter_map(|row| layer.dataset.features.row(*row)).map(|feature| feature.id()).collect();
        if let Some(source) = &mut layer.source {
            selected.append(&mut source.saved_selection);
            source.reset_window();
        }
        layer.install(Vec::new());
        if let Some(source) = &mut layer.source {
            source.saved_selection = selected;
        }
        assert_eq!(layer.replacement_revision(), revision, "empty install consumed the renumbering revision bump");
        assert!(layer.sync_source(&extent, false), "the read after eviction must remain pending");

        release.release();
        assert!(!layer.sync_source(&extent, true));
        assert_ne!(layer.replacement_revision(), revision, "the renumbered rows did not bump the replacement revision");
        assert_eq!(layer.dataset.features.value(0, 0), &Value::Int(1));
        let notes = layer.source.as_mut().unwrap().take_read_notes();
        assert_eq!(
            (layer.selection.clone(), notes.iter().filter(|note| note.text.contains("the selection was cleared")).count()),
            (Vec::<usize>::new(), 1)
        );
    }

    /// Each streamed layer added or taken away changes the others' shares: a window they still
    /// hold whole, or one their own limit cut short, isn't read again.
    #[test]
    fn another_layer_added_or_removed_reads_no_window_again() {
        let mut map = crate::Map::new("budget");
        let whole = map.add_streamed("whole", super::super::SourceLayer::from_path("memory.fgb", None, source()));
        let mut capped = super::super::SourceLayer::from_path("memory.fgb", None, source());
        capped.limit = 100;
        let capped = map.add_streamed("capped", capped);
        let extent = Extent::new(-10.0, -10.0, 10.0, 10.0);
        settle(&mut map, &extent);
        let reads = |map: &crate::Map, id| map.layer(id).and_then(|l| l.source.as_ref()).map(|s| s.reads);
        let window = |map: &crate::Map, id| map.layer(id).and_then(|l| l.source.as_ref()).and_then(|s| s.window().map(|w| w.complete));
        assert_eq!((window(&map, whole), window(&map, capped)), (Some(true), Some(false)));
        assert_eq!((reads(&map, whole), reads(&map, capped)), (Some(1), Some(1)));
        let added = map.add_streamed("added", super::super::SourceLayer::from_path("memory.fgb", None, source()));
        settle(&mut map, &extent);
        assert_eq!((reads(&map, whole), reads(&map, capped), reads(&map, added)), (Some(1), Some(1), Some(1)));
        map.layers.retain(|l| l.id != added);
        settle(&mut map, &extent);
        assert_eq!((reads(&map, whole), reads(&map, capped)), (Some(1), Some(1)));
    }

    fn settle(map: &mut crate::Map, extent: &Extent) {
        map.sync_sources(extent, 1000.0, false);
        for layer in map.layers.iter_mut().filter(|l| l.visible) {
            assert!(!layer.sync_source(extent, true));
        }
    }

    #[test]
    fn wide_window_must_fit_after_its_columns_are_installed() {
        let width = 100;
        let mut values = vec![Value::Null; width];
        values[0] = Value::Text("x".repeat(4096));
        let batch = Batch { features: vec![rustgis_data::Feature::new(1, None, values)], matched: 1, complete: true, ..Batch::default() };
        let rows = memory::features_bytes(&batch.features);
        let columns = rustgis_data::Features::held_bytes_for_rows(&batch.features);
        assert_eq!(columns, rustgis_data::Features::from(batch.features.clone()).held_bytes());
        assert!(columns > rows + 100);
        let try_with = |budget| trim(batch.clone(), None, budget, &crate::Projection::WebMercator, Crs::LonLat);
        let extents = std::mem::size_of::<Extent>();
        assert!(matches!(try_with(rows + extents + 100), Err(DataError::Format(msg))
            if msg.contains("one projected feature exceeds the view memory budget")));
        assert_eq!(try_with(columns + extents).unwrap().0.features.len(), 1);
    }

    #[test]
    fn zero_limits_and_oversized_features_preserve_read_contracts() {
        let source = source();
        let projection = crate::Projection::WebMercator;
        for estimate in [0, 100] {
            let request = Request { extent: None, limit: 0, own: None };
            let (batch, cache) = read(source.as_ref(), &request, 4096, &projection, estimate).unwrap();
            assert!(batch.features.is_empty());
            assert!(cache.projected.is_empty());
            assert_eq!(batch.matched, 600);
        }
        assert!(read(source.as_ref(), &Request::all(), 1, &projection, 0).is_err());
        let (full, _) = read_mode(source.as_ref(), &Request::all(), 1, &projection, 0, true, None, None).unwrap();
        assert!(full.complete);
        assert_eq!(full.features.len(), 600);
    }

    #[test]
    fn padded_project_fields_are_included_in_the_budget() {
        let source = source();
        let bytes = 64 * 1024;
        let (batch, cache) =
            read_with_fields(source.as_ref(), &Request::all(), bytes, &crate::Projection::WebMercator, 0, Some(200)).unwrap();
        assert!(batch.features.iter().all(|f| f.attrs.len() == 200));
        assert!(base_bytes(&batch, &(!cache.own).then(|| cache.projected.to_vec())) <= bytes * 3 / 4);
        assert!(!batch.complete);
        assert!(read_with_fields(source.as_ref(), &Request::all(), bytes, &crate::Projection::WebMercator, 0, Some(usize::MAX)).is_err());
    }

    /// Reading the view again (a new definition query's) keeps the size of a row measured, and so how
    /// many features a frame samples: the map drew the file again for the count alone. The read
    /// itself still measures its rows within the budget, as the new query's may be far larger.
    #[test]
    fn reading_again_keeps_how_many_features_a_frame_samples_and_reads_within_the_budget() {
        /// Counts the reads made without a probe, which are given the budget too.
        struct Unprobed(Box<dyn FeatureSource>, Arc<std::sync::atomic::AtomicUsize>);
        impl FeatureSource for Unprobed {
            fn info(&self) -> &rustgis_data::source::SourceInfo {
                self.0.info()
            }
            fn read(&self, _: &Request) -> Result<Batch> {
                panic!("read without a budget")
            }
            fn read_to_fit(&self, req: &Request, bytes: usize) -> Result<Batch> {
                assert_eq!(bytes, 64 * 1024);
                self.1.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                self.0.read_to_fit(req, bytes)
            }
            fn read_budgeted(&self, req: &Request, bytes: usize) -> Result<Batch> {
                self.0.read_budgeted(req, bytes)
            }
        }
        let unprobed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let reads = || unprobed.load(std::sync::atomic::Ordering::SeqCst);
        let mut src = super::super::SourceLayer::from_path("memory.fgb", None, Box::new(Unprobed(source(), unprobed.clone())));
        src.byte_budget = 64 * 1024;
        let unmeasured = src.draw_limit();
        src.projection = Some(crate::Projection::WebMercator);
        let mut layer = crate::Layer::new_streamed(1, src);
        assert!(!layer.sync_source(&Extent::new(-10.0, -10.0, 10.0, 10.0), true));
        let src = layer.source.as_mut().unwrap();
        let measured = src.draw_limit();
        assert!(measured < unmeasured, "{measured}");
        src.reread();
        assert_eq!(src.draw_limit(), measured);
        assert!(!layer.sync_source(&Extent::new(-10.0, -10.0, 10.0, 10.0), true));
        assert_eq!((layer.dataset.features.is_empty(), reads()), (false, 0), "read again, within the budget");
        // Another part of the same rows: their size is known.
        assert!(!layer.sync_source(&Extent::new(0.0, 0.0, 0.5, 0.5), true));
        assert_eq!(reads(), 1);
    }

    #[test]
    fn export_mode_replaces_an_interaction_sample_and_preserves_selection() {
        let mut src = super::super::SourceLayer::from_path("memory.fgb", None, source());
        src.byte_budget = 64 * 1024;
        src.projection = Some(crate::Projection::WebMercator);
        let mut layer = crate::Layer::new_streamed(1, src);
        let extent = Extent::new(-10.0, -10.0, 10.0, 10.0);
        assert!(!layer.sync_source(&extent, true));
        assert!(layer.dataset.features.len() < 600);
        let id = layer.dataset.features.first().unwrap().id;
        layer.selection.push(0);
        assert_eq!(layer.load_all().unwrap().features.len(), 600);
        let mut map = crate::Map::new("export");
        map.layers.push(layer);
        assert!(!map.sync_sources(&extent, 1000.0, true));
        let layer = &map.layers[0];
        assert_eq!(layer.dataset.features.len(), 600);
        assert_eq!(layer.dataset.features[layer.selection[0]].id, id);
        assert!(layer.source.as_ref().unwrap().window().unwrap().complete);
        let shared = map.clone();
        assert!(Arc::ptr_eq(&layer.projected, &shared.layers[0].projected));
    }

    #[test]
    fn hidden_resident_windows_share_budget_and_release_excess_capacity() {
        let mut map = crate::Map::new("resident");
        let first = map.add_streamed("first", super::super::SourceLayer::from_path("memory.fgb", None, source()));
        let extent = Extent::new(-10.0, -10.0, 10.0, 10.0);
        settle(&mut map, &extent);
        let layer = map.layer_mut(first).unwrap();
        let selected = layer.dataset.features.first().unwrap().id;
        layer.selection.push(0);
        layer.visible = false;
        layer.projected = Arc::new(Vec::with_capacity(super::super::VIEW_BYTES / std::mem::size_of::<Option<Geometry>>() * 3 / 4));
        map.add_streamed("second", super::super::SourceLayer::from_path("memory.fgb", None, source()));
        settle(&mut map, &extent);
        let layer = map.layer_mut(first).unwrap();
        assert!(layer.dataset.features.is_empty());
        assert!(layer.view_cache_bytes() <= super::super::VIEW_BYTES / 2);
        assert!(!layer.source.as_ref().unwrap().is_pending());
        // A hidden window can be reset repeatedly before it is visible again. Its IDs
        // belong to this same source and must survive those display-only changes.
        map.set_projection(crate::Projection::Custom("robinson".into()));
        settle(&mut map, &extent);
        map.set_projection(crate::Projection::WebMercator);
        settle(&mut map, &extent);
        let layer = map.layer_mut(first).unwrap();
        assert_eq!(layer.source.as_ref().unwrap().saved_selection, vec![selected]);
        layer.visible = true;
        settle(&mut map, &extent);
        let layer = map.layer(first).unwrap();
        assert_eq!(layer.dataset.features[layer.selection[0]].id, selected);
        assert!(map.layers.iter().map(crate::Layer::view_cache_bytes).sum::<usize>() <= super::super::VIEW_BYTES);
        // Capacity can also grow without a budget/projection change. Eviction must
        // invalidate the old complete-window marker, or no replacement read starts.
        map.layer_mut(first).unwrap().projected =
            Arc::new(Vec::with_capacity(super::super::VIEW_BYTES / std::mem::size_of::<Option<Geometry>>() * 3 / 4));
        settle(&mut map, &extent);
        assert!(!map.layer(first).unwrap().dataset.features.is_empty());
    }
    #[test]
    fn failed_reads_cannot_publish_an_old_projection_cache() {
        use std::sync::atomic::{AtomicBool, Ordering};
        struct Failing {
            inner: Box<dyn FeatureSource>,
            fail: Arc<AtomicBool>,
        }
        impl FeatureSource for Failing {
            fn info(&self) -> &rustgis_data::source::SourceInfo {
                self.inner.info()
            }
            fn read(&self, req: &Request) -> Result<Batch> {
                if self.fail.load(Ordering::Relaxed) {
                    return Err(DataError::Format("injected failure".into()));
                }
                self.inner.read(req)
            }
        }
        let fail = Arc::new(AtomicBool::new(false));
        let mut src = super::super::SourceLayer::from_path("memory.fgb", None, Box::new(Failing { inner: source(), fail: fail.clone() }));
        let extent = Extent::new(-10.0, -10.0, 10.0, 10.0);
        src.start(extent, true);
        assert!(matches!(src.poll(true), super::super::Polled::Done(..)));
        assert!(src.ready_cache.is_some());
        src.saved_selection = vec![42];
        fail.store(true, Ordering::Relaxed);
        src.start(extent, true);
        assert!(matches!(src.poll(true), super::super::Polled::Failed(..)));
        assert!(src.ready_cache.is_none());
        assert!(src.saved_selection.is_empty());
        fail.store(false, Ordering::Relaxed);
        let mut layer = crate::Layer::new_streamed(1, src);
        layer.source.as_mut().unwrap().reset();
        assert!(!layer.sync_source(&extent, true));
        assert!(!layer.dataset.features.is_empty());
        assert!(layer.selection.is_empty(), "an unrelated successful read restored failed selection IDs");
        layer.source.as_mut().unwrap().saved_selection = vec![42];
        layer.source.as_mut().unwrap().reset();
        assert!(layer.source.as_ref().unwrap().saved_selection.is_empty(), "explicit reset retained parked selection");
    }
    #[test]
    fn an_empty_incomplete_probe_does_not_hide_the_source() {
        struct Sparse(Box<dyn FeatureSource>);
        impl FeatureSource for Sparse {
            fn info(&self) -> &rustgis_data::source::SourceInfo {
                self.0.info()
            }
            fn read(&self, _: &Request) -> Result<Batch> {
                panic!("read without a budget")
            }
            fn read_to_fit(&self, req: &Request, bytes: usize) -> Result<Batch> {
                if req.limit <= 128 {
                    return Ok(Batch { features: Vec::with_capacity(128), matched: 600, complete: false, ..Batch::default() });
                }
                self.0.read_to_fit(req, bytes)
            }
        }
        let source = Sparse(source());
        // Exercise the default adapter directly: the map's wider retry must not hide a
        // provider probe whose empty Vec still has allocated capacity.
        let probe = source.read_budgeted(&Request::all(), 128 * 1024).unwrap();
        assert!(!probe.features.is_empty());
        let (batch, cache) = read(&source, &Request::all(), 128 * 1024, &crate::Projection::WebMercator, 0).unwrap();
        assert!(!batch.features.is_empty());
        assert_eq!(batch.features.len(), cache.projected.len());
        assert!(base_bytes(&batch, &(!cache.own).then(|| cache.projected.to_vec())) <= 96 * 1024);
        assert_eq!(source.0.read(&Request::all()).unwrap().features.len(), 600);

        // A capped probe that stays empty must refuse a row-number query too.
        let mut reader = super::super::SourceLayer::from_path("sparse.fgb", None, Box::new(source));
        reader.limit = 1;
        let mut layer = crate::Layer::new_streamed(1, reader);
        layer.definition_query = Some("@row_number = 1".into());
        layer.sync_source(&Extent::WORLD_LONLAT, true);
        assert!(layer.dataset.features.is_empty());
        assert!(layer.source.as_ref().unwrap().read_error().is_some_and(|why| why.contains("Use Load All Features")));
    }
    #[test]
    fn one_feature_can_use_the_optional_display_reservation() {
        let source = source();
        let req = Request { extent: None, limit: 1, own: None };
        let projection = crate::Projection::WebMercator;
        let (mut full, cache) = read_mode(source.as_ref(), &req, 1, &projection, 0, true, None, None).unwrap();
        full.features.shrink_to_fit();
        let budget = base_bytes(&full, &(!cache.own).then(|| cache.projected.to_vec()));
        let (batch, cache) = read(source.as_ref(), &req, budget, &projection, 0).unwrap();
        assert_eq!(batch.features, full.features);
        assert!(base_bytes(&batch, &(!cache.own).then(|| cache.projected.to_vec())) <= budget);
    }
    #[test]
    fn measured_rows_read_once_and_still_reject_newly_oversized_features() {
        use std::sync::{
            Mutex,
            atomic::{AtomicBool, Ordering},
        };
        struct Counted {
            inner: Box<dyn FeatureSource>,
            limits: Mutex<Vec<usize>>,
            large: AtomicBool,
        }
        impl FeatureSource for Counted {
            fn info(&self) -> &rustgis_data::source::SourceInfo {
                self.inner.info()
            }
            fn read(&self, req: &Request) -> Result<Batch> {
                self.limits.lock().unwrap().push(req.limit);
                let mut batch = self.inner.read(req)?;
                if self.large.load(Ordering::Relaxed)
                    && let Some(f) = batch.features.first_mut()
                {
                    f.attrs.push(Value::Text("x".repeat(256 * 1024)));
                }
                Ok(batch)
            }
        }
        let mut ds = Dataset::new("points", GeometryType::Point, vec![]);
        for i in 0..1000 {
            ds.push(Some(Geometry::Point(Coord::new(i as f64 * 0.01, 0.0))), vec![]);
        }
        let (bytes, _) = rustgis_data::io::write_bytes(&ds, "fgb").unwrap();
        let source = Counted {
            inner: rustgis_data::source::open_bytes("points.fgb", bytes, None).unwrap(),
            limits: Mutex::new(vec![]),
            large: AtomicBool::new(false),
        };
        let budget = 128 * 1024;
        let projection = crate::Projection::WebMercator;
        let (batch, cache) = read(&source, &Request::all(), budget, &projection, 0).unwrap();
        assert!(!batch.features.is_empty());
        source.limits.lock().unwrap().clear();
        let (batch, _) = read(&source, &Request::all(), budget, &projection, cache.mean_bytes).unwrap();
        let limits = source.limits.lock().unwrap();
        assert_eq!(limits.len(), 1, "a trusted estimate still triggered provider probes");
        assert!(limits[0] > 128, "fixture must cover the old adapter's redundant-probe path");
        drop(limits);
        assert!(!batch.features.is_empty());
        source.large.store(true, Ordering::Relaxed);
        source.limits.lock().unwrap().clear();
        let result = read(&source, &Request::all(), budget, &projection, cache.mean_bytes);
        assert!(matches!(result, Err(DataError::Format(s)) if s.contains("one feature exceeds")));
        assert_eq!(source.limits.lock().unwrap().len(), 1);
    }

    /// A source that says, or doesn't, that its polygons lie on the left of their rings (#1354).
    struct Sided(Box<dyn FeatureSource>, bool);
    impl FeatureSource for Sided {
        fn info(&self) -> &rustgis_data::source::SourceInfo {
            self.0.info()
        }
        fn read(&self, req: &Request) -> Result<Batch> {
            self.0.read(req)
        }
        fn visits_chunks(&self) -> bool {
            self.0.visits_chunks()
        }
        fn visit_chunks(
            &self,
            extent: Option<Extent>,
            bytes: usize,
            visit: &mut dyn FnMut(Vec<rustgis_data::Feature>) -> Result<()>,
        ) -> Result<Batch> {
            self.0.visit_chunks(extent, bytes, visit)
        }
        fn polygon_on_left(&self) -> bool {
            self.1
        }
    }

    /// A sampled view's definition query walks the source with a dataset of its own, which reads a
    /// loop around a pole by the side the source says is inside: a westward loop along 80° N is
    /// everything south of it where the source says its polygons lie on the left of their rings,
    /// and the Arctic cap otherwise (#1354).
    #[test]
    fn a_walked_area_query_reads_a_loop_by_the_side_its_source_says() {
        let mut ds = Dataset::new("Caps", GeometryType::Polygon, vec![]);
        let ring: Vec<Coord> = (0..12).map(|i| Coord::new(-30.0 * f64::from(i), 80.0)).chain([Coord::new(0.0, 80.0)]).collect();
        ds.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
        let (bytes, _) = rustgis_data::io::write_bytes(&ds, "fgb").unwrap();
        let query = Query { text: "$area > 1e14".into(), fields: vec![], env: Default::default() };
        for (left, kept) in [(true, 1), (false, 0)] {
            let source = Sided(rustgis_data::source::open_bytes("caps.fgb", bytes.clone(), None).unwrap(), left);
            assert!(source.walks_views());
            let (scratch, expr) = parsed_query(&source, &query).unwrap();
            let (batch, areas) = read_filtered(&source, &Request::all(), usize::MAX, scratch, &expr, false, &query.env).unwrap();
            assert_eq!(batch.features.len(), kept, "polygon_on_left: {left}");
            assert_eq!(areas, super::super::AmbiguousAreas::default());
        }
    }
}
