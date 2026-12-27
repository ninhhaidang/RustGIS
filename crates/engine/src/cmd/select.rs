//! Home › Selection.

use rustgis_analysis::{
    network,
    selection::{MAX_POINTS, PolygonMask},
};
use rustgis_geom::{Coord, Extent};
use rustgis_map::PopupMode;
use serde_json::{Value, json};

use super::{f, need_any_selection, need_layer, need_layers_or_tables, need_selection, ps};
use crate::notice_text::NoticeText;
use crate::{CmdResult, CommandSpec as C, OnACopy, Session};

#[path = "select_info.rs"]
mod info;

/// Whether an Identify WMS Layer call reads a polygon layer, its tile layer's mask (#2530), so
/// its inputs name a layer.
pub(crate) fn feature_info_reads_mask(map: &rustgis_map::Map, p: &Value) -> bool {
    info::mask_read(map, p).is_some()
}

pub fn commands() -> Vec<C> {
    let mut commands = vec![
        C::new("select.byAttributes", "Select By Attributes", "Home › Selection", by_attributes).roles(&[]).effects(crate::policy::Effects::NONE)
            .on_a_copy(OnACopy::UnlessItTouchesFiles)
            .when(need_layers_or_tables)
            .params(r#"{"layer"?: name|id (a layer, else a standalone table of that name), "table"?: name|id (a standalone table, instead of a layer: its rows are selected, in memory only, and Summary Statistics, XY Table To Point and the other tools that take its name use only them), "where": sql, "mode"?: "new"|"add"|"remove"|"subset"} → {selected: the layer's features (a table's rows) selected once the mode is applied, matched: the drawn features (a table's rows) the clause matched (the rows the mode is applied to)}"#),
        C::new("select.byRect", "Select (rectangle)", "Home › Selection", by_rect).roles(&[]).effects(crate::policy::Effects::NONE)
            .on_a_copy(OnACopy::UnlessItTouchesFiles)
            .params(r#"{"minLon", "minLat", "maxLon", "maxLat", "mode"?: "new"|"add"|"remove"}"#),
        C::new("select.byPolygon", "Select by Polygon", "Home › Selection", by_polygon).roles(&[]).effects(crate::policy::Effects::NONE)
            .on_a_copy(OnACopy::UnlessItTouchesFiles)
            .params(r#"{"points": [[lon,lat],...], "mode"?: "new"|"add"|"remove"}"#),
        C::new("select.byRadius", "Select by Radius", "Home › Selection", by_radius).roles(&[]).effects(crate::policy::Effects::NONE)
            .on_a_copy(OnACopy::UnlessItTouchesFiles)
            .read_ahead("Select by Radius", true, |s, p, _| Ok(radius_ahead(s, p).into()))
            .params(r#"{"lon", "lat", "radius": metres (0 < radius <= 5000000), "mode"?: "new"|"add"|"remove"}"#),
        C::new("select.atPoint", "Select (click)", "Home › Selection", at_point).roles(&[]).effects(crate::policy::Effects::NONE).on_a_copy(OnACopy::UnlessItTouchesFiles).params(r#"{"lon", "lat", "tolerancePx"?, "mode"?}"#),
        C::new("select.rows", "Select Rows", "Attribute Table", |s, p| {
            let id = s.layer_id(p)?;
            let rows: Vec<usize> = p
                .get("rows")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(|v| v.as_u64()).map(|v| v as usize).collect())
                .unwrap_or_default();
            set(s, id, rows, mode(p));
            Ok(Value::Null)
        }).roles(&[]).effects(crate::policy::Effects::NONE)
            .on_a_copy(OnACopy::UnlessItTouchesFiles)
        .params(r#"{"layer"?, "rows": [number], "mode"?}"#),
        C::new("select.clear", "Clear", "Home › Selection", |s, _| {
            clear(s);
            // The rows selected in standalone tables go with the features selected in layers.
            for t in &mut s.project.tables {
                t.selection.clear();
            }
            Ok(Value::Null)
        }).roles(&[]).effects(crate::policy::Effects::NONE)
            .on_a_copy(OnACopy::UnlessItTouchesFiles)
        .when(need_any_selection),
        C::new("select.all", "Select All", "Data › Selection", |s, p| {
            let id = s.layer_id(p)?;
            let l = s.map().layer(id).ok_or("no layer")?;
            // As every selection tool, only the features drawn (#5836).
            let rows: Vec<usize> = drawn_row_numbers(l, s.scale()).collect();
            let drawn = rows.len() as u64;
            set(s, id, rows, Mode::New);
            say_streamed_covered(s, id, Covered::Selected, drawn);
            Ok(Value::Null)
        }).roles(&[]).effects(crate::policy::Effects::NONE).on_a_copy(OnACopy::UnlessItTouchesFiles).params(r#"{"layer"?: name|id (default: the active layer; selects only the features drawn, leaving out those hidden by a definition query, time window or display filter)}"#)
        .when(need_layer),
        C::new("select.switch", "Switch Selection", "Data › Selection", |s, p| {
            let id = s.layer_id(p)?;
            let l = s.map().layer(id).ok_or("no layer")?;
            let selected = l.selection_mask();
            // Only drawn features are switched: a selected feature hidden since drops out of the selection.
            let mut drawn = 0u64;
            let mut rows = Vec::new();
            for r in drawn_row_numbers(l, s.scale()) {
                drawn += 1;
                if selected.get(r) != Some(&true) {
                    rows.push(r);
                }
            }
            set(s, id, rows, Mode::New);
            say_streamed_covered(s, id, Covered::Switched, drawn);
            Ok(Value::Null)
        }).roles(&[]).effects(crate::policy::Effects::NONE).on_a_copy(OnACopy::UnlessItTouchesFiles).params(r#"{"layer"?: name|id (default: the active layer; switches only the features drawn, leaving out those hidden by a definition query, time window or display filter)}"#)
        .when(need_layer),
        C::new("select.zoomTo", "Zoom To Selection", "Home › Selection", |s, _| {
            let ids: Vec<u32> = s.map().layers.iter().filter(|l| !l.selection.is_empty()).map(|l| l.id).collect();
            if s.zoom_to_layers_at_point_scale(&ids, rustgis_map::ExtentOf::Selected).is_none() {
                return Err("nothing with a shape is selected".into());
            }
            Ok(Value::Null)
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .view()
        .when(need_selection),
        C::new("select.layerFromSelection", "Make Layer From Selected Features", "Data › Selection", |s, p| {
            let id = s.layer_id(p)?;
            let l = s.map().layer(id).ok_or("no layer")?;
            if l.selection.is_empty() {
                return Err(rustgis_data::error::ErrorCode::NothingSelected.message("nothing is selected in this layer"));
            }
            let mut ds = rustgis_data::Dataset::new(format!("{} selection", l.name), l.geometry_type(), l.dataset.fields.clone());
            // Its coordinates as they are, held in the layer's system, which it exports in.
            ds.held_in = l.dataset.held_in;
            ds.crs = l.dataset.crs;
            // What the import lost, Define Projection can't recover in the copy either.
            ds.crs_incomplete = l.dataset.crs_incomplete;
            ds.crs_block = l.dataset.crs_block.clone();
            ds.polygon_on_left = l.dataset.polygon_on_left;
            // Shares the input's storage where it keeps every row of a part, rather than a second
            // copy of them; every copied buffer grows fallibly.
            ds.features = l.dataset.features.subset(&l.selection, |_| Ok::<(), std::convert::Infallible>(())).map_err(|e| match e {
                rustgis_data::CopyStop::Memory(e) => {
                    rustgis_data::error::ErrorCode::OutOfMemory.message(format!("not enough memory to make a layer from the selected features: {e}"))
                }
                rustgis_data::CopyStop::Step(never) => match never {},
            })?;
            ds.features.fit_values(ds.fields.len());
            let nid = super::layer::add_dataset(s, ds);
            Ok(json!({"layer": nid}))
        }).roles(&[]).effects(crate::policy::Effects::NONE).params(r#"{"layer"?: name|id (default: the active layer, which need not be the layer last selected in)}"#)
        .when(need_selection),
        C::new("identify", "Identify", "Home › Inspect", identify).inputs(identify_inputs).roles(&[]).effects(crate::policy::Effects::NONE).view()
            .scoped_read(crate::ScopedRead::Identify)
            .read_ahead("Read Full-resolution Pixels", true, prepare_identify)
            .params(
            r#"{"lon", "lat", "tolerancePx"?, "defer"?: bool (default false: wait for level-zero values of all bands of in-place rasters; pixelState is value, no-data or failed, and rounded counts bands rounded to f32; if the overview is still loading, pixelState is pending and overviewPending is true, with no pixel read; true returns candidates without numbers or file reads, for an admitted asynchronous identify read), "mode"?: "topmost"|"visible"|"selectable"|"selectedInContents"|"none" (the map's pop-up mode when omitted; the mode picks the layers, and every feature under the point in them, up to 100, is in "results"; topmost and visible take each raster's pixel there too (with "raster": true), ranked with the features by the drawing order, so a raster drawn over a polygon answers for it (a pixel found alone answers without "results"), while selectable and selectedInContents give the topmost raster's pixel only when no feature is found; topmost and visible take vector tile layers' features too, with "tileLayer" and "sourceLayer", from the tiles drawn there: one not loaded yet is asked for, and its features come on a later identify; and they list in "featureInfo" the WMS layers drawn there to ask, each {tileLayer, url} (its GetFeatureInfo request) or {tileLayer, capabilities} (its service's, when the layer doesn't know its request): identify.featureInfo reads what they answer; selectedInContents does both for the tile layer picked in the Layers pane (map.selectTiles) alone, whichever it is, a basemap or MapLibre style too)}"#,
        ),
        C::new("map.popupMode", "Pop-up Mode", "Home › Navigate", popup_mode).roles(&[]).effects(crate::policy::Effects::NONE)
            .params(r#"{"mode": "topmost"|"visible"|"selectable"|"selectedInContents"|"none"}"#),
    ];
    commands.extend(info::commands());
    commands
}

/// The rows of a layer drawn at a scale denominator: those its definition query, time window and
/// display filters let through.
fn drawn_row_numbers(l: &rustgis_map::Layer, scale: f64) -> impl Iterator<Item = usize> + use<> {
    l.drawn_rows(scale).into_iter().enumerate().filter_map(|(r, drawn)| drawn.then_some(r))
}

#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    New,
    Add,
    Remove,
    Subset,
}

pub(super) fn mode(p: &Value) -> Mode {
    match ps(p, "mode").unwrap_or("new").trim().to_ascii_lowercase().as_str() {
        "add" => Mode::Add,
        "remove" => Mode::Remove,
        "subset" => Mode::Subset,
        _ => Mode::New,
    }
}

/// Area commands reject malformed modes before changing any selection. Older commands retain
/// their permissive mode parsing for compatibility.
fn area_mode(p: &Value) -> Result<Mode, String> {
    match p.get("mode") {
        None => Ok(Mode::New),
        Some(Value::String(m)) if m.eq_ignore_ascii_case("new") => Ok(Mode::New),
        Some(Value::String(m)) if m.eq_ignore_ascii_case("add") => Ok(Mode::Add),
        Some(Value::String(m)) if m.eq_ignore_ascii_case("remove") => Ok(Mode::Remove),
        _ => Err("mode must be new, add or remove".into()),
    }
}

/// Records an external clear without a command/Undo step, as pop-up browsing requires.
pub fn clear(s: &mut Session) {
    s.map_mut().clear_selection();
    s.selection_intent = s.selection_intent.max(s.selection_epoch());
}

/// Applies a selection to one layer (New clears the others too, like desktop GIS).
pub fn set(s: &mut Session, id: u32, rows: Vec<usize>, m: Mode) {
    s.selection_intent = s.selection_intent.max(s.selection_epoch());
    apply(s, id, rows, m);
}

/// A queued Similar result must not invalidate the selection intent of later queued requests.
/// External selection commands still advance the generation through `set`.
pub(super) fn set_similar_result(s: &mut Session, id: u32, rows: Vec<usize>) {
    apply(s, id, rows, Mode::New);
}

/// Applies either external intent or a validated result with the same row bounds and modes.
fn apply(s: &mut Session, id: u32, rows: Vec<usize>, m: Mode) {
    if m == Mode::New {
        s.map_mut().clear_selection();
    }
    let Some(l) = s.map_mut().layer_mut(id) else { return };
    let n = l.dataset.features.len();
    let rows: Vec<usize> = rows.into_iter().filter(|r| *r < n).collect();
    match m {
        Mode::New => l.selection = rows,
        // Kept sorted and without repeats below, so a large set of rows (a cluster, a rectangle)
        // costs no search of the selection for each.
        Mode::Add => l.selection.extend(rows),
        Mode::Remove | Mode::Subset => {
            let rows: std::collections::HashSet<usize> = rows.into_iter().collect();
            let keep = m == Mode::Subset;
            l.selection.retain(|r| rows.contains(r) == keep);
        }
    }
    l.normalize_selection();
}

/// The standalone table `p` names, as its position among the project's tables: `"table"`, or a
/// `"layer"` that is no layer of the map but the name of a table (a layer of that name wins, as
/// it does where tools find their inputs). `None` when it names a layer, or nothing at all.
fn named_table(s: &Session, p: &Value) -> Result<Option<usize>, String> {
    if p.get("table").is_some_and(|t| !t.is_null()) {
        if p.get("layer").is_some_and(|l| !l.is_null()) {
            return Err("give a layer or a standalone table (\"table\"), not both".into());
        }
        return s.table_index(p).map(Some);
    }
    if let Some(i) = super::table_given_as_layer(s, p) {
        return Ok(Some(i));
    }
    match super::given_layer(s.map(), p, "layer") {
        Some(Err(why)) => match p.get("layer") {
            Some(Value::String(name)) => Err(format!("no layer or table named '{name}'")),
            _ => Err(why),
        },
        _ => Ok(None),
    }
}

/// Selects rows of a standalone table by a where clause: the same engine and modes as a layer's,
/// kept in memory with the table, and undone and redone with the project. Only rows kept by the
/// table's definition query are selected; hidden matches are reported, as for a layer.
fn table_by_attributes(s: &mut Session, i: usize, p: &Value) -> CmdResult {
    let w = ps(p, "where").ok_or("where is required")?;
    let table = s.project.tables.get(i).ok_or("no such table")?;
    let resolved = table.resolve_rows(&table.dataset, rustgis_map::rows::Policy::Query);
    let query_error = resolved.query_error;
    let mut rows = rustgis_data::query::select_with_diagnostics(w, &table.dataset)?;
    let mut hidden = Vec::new();
    if let rustgis_map::rows::Rows::Subset(kept) = resolved.rows {
        rows.retain(|r| {
            let shown = kept.binary_search(r).is_ok();
            if !shown {
                hidden.push(*r);
            }
            shown
        });
    }
    let applied = rows.len();
    s.selection_intent = s.selection_intent.max(s.selection_epoch());
    let table = s.project.tables.get_mut(i).ok_or("no such table")?;
    let n = table.dataset.features.len();
    match mode(p) {
        Mode::New => table.selection = rows,
        Mode::Add => table.selection.extend(rows),
        Mode::Remove | Mode::Subset => {
            let rows: std::collections::HashSet<usize> = rows.into_iter().collect();
            let keep = mode(p) == Mode::Subset;
            table.selection.retain(|r| rows.contains(r) == keep);
        }
    }
    table.selection.retain(|r| *r < n);
    table.selection.sort_unstable();
    table.selection.dedup();
    let selected = table.selection.len();
    let unselected = hidden.iter().filter(|r| table.selection.binary_search(r).is_err()).count();
    let name = table.dataset.name.clone();
    if let Some(error) = query_error {
        s.notify_loss(
            rustgis_data::loss::LossCode::AssumedNoQuery,
            NoticeText::format(
                "1 table with an unreadable definition query; selecting without that query: {name}: {error}",
                [("name", name.clone().into()), ("error", error.into())],
            ),
        );
    }
    // A template, so a translated interface says it in its language; the table's name stays literal.
    s.notify_text(NoticeText::format("{n} rows selected in {name}", [("n", selected.to_string().into()), ("name", name.into())]), false);
    if unselected > 0 {
        s.notify_text(
            NoticeText::format(
                "{n} more rows match but are hidden by the table's definition query, and aren't selected",
                [("n", unselected.to_string().into())],
            ),
            false,
        );
    }
    Ok(json!({"selected": selected, "matched": applied}))
}

fn by_attributes(s: &mut Session, p: &Value) -> CmdResult {
    if let Some(i) = named_table(s, p)? {
        return table_by_attributes(s, i, p);
    }
    let id = s.layer_id(p)?;
    let w = ps(p, "where").ok_or("where is required")?;
    // As every selection tool, only the features drawn: the definition query, time window and
    // display filters hide the rest (#1995).
    let layer = s.map().layer(id).ok_or("no layer")?;
    let drawn = layer.drawn_rows(s.scale());
    // Split in place, so only the hidden matches get a list of their own.
    let mut rows = rustgis_data::query::select_with_diagnostics(w, &layer.dataset)?;
    let mut hidden = Vec::new();
    rows.retain(|r| {
        let shown = drawn.get(*r).is_none_or(|d| *d);
        if !shown {
            hidden.push(*r);
        }
        shown
    });
    let applied = rows.len();
    set(s, id, rows, mode(p));
    // The selection the mode leaves, not the rows it was applied to: after Add, Remove or Subset
    // they differ (#4165). The mode's operand is the drawn matches only, so a feature selected
    // before it was hidden is kept by Add and Remove (and counted) and dropped by Subset.
    let layer = s.map().layer(id).ok_or("no layer")?;
    let selected = layer.selection.len();
    // Hidden matches the selection holds (Add or Remove leave one selected before it was hidden)
    // aren't counted as "aren't selected".
    let unselected = hidden.iter().filter(|r| layer.selection.binary_search(r).is_err()).count();
    let searched = partly_read(layer).map(|(_, read, total)| (read, total));
    // Templates, so a translated interface says them in its language (the CLI keeps English).
    s.notify_text(NoticeText::format("{n} features selected", [("n", selected.to_string().into())]), false);
    if unselected > 0 {
        s.notify_text(
            NoticeText::format(
                "{n} more features match but aren't drawn (the layer's definition query, time window or display filters hide them), and aren't selected",
                [("n", unselected.to_string().into())],
            ),
            false,
        );
    }
    // A layer read in place holds only the part read for the view, and that is all the clause was
    // tried on: "0 selected" would read as "none match" (#4498). The unread part is said, with
    // the way to search it.
    match searched {
        Some((read, Some(total))) => s.notify_loss(
            rustgis_data::loss::LossCode::DroppedUnreadFeature,
            NoticeText::format(
                "Only the {read} of the layer's {total} features read for the view were searched: Load All Features (layer.loadAll) to search them all",
                [("read", read.to_string().into()), ("total", total.to_string().into())],
            ),
        ),
        Some((read, None)) => s.notify_loss(
            rustgis_data::loss::LossCode::DroppedUnreadFeature,
            NoticeText::format(
                "{read} features read for the view were searched; the layer's total isn't known, so there may be more: Load All Features (layer.loadAll) to search them all",
                [("read", read.to_string().into())],
            ),
        ),
        None => {}
    }
    Ok(json!({"selected": selected, "matched": applied}))
}

fn by_rect(s: &mut Session, p: &Value) -> CmdResult {
    let (a, b, c, d) = (f(p, "minLon"), f(p, "minLat"), f(p, "maxLon"), f(p, "maxLat"));
    let (Some(a), Some(b), Some(c), Some(d)) = (a, b, c, d) else { return Err("minLon, minLat, maxLon and maxLat are required".into()) };
    let ll = Extent::from_points(Coord::new(a, b), Coord::new(c, d));
    let e = s.map().flat().extent(&ll);
    let scale = s.scale();
    let m = mode(p);
    let mut hits = s.map_mut().hits_in(&e, scale);
    // In curved projections the map-space box is larger than the lon/lat one: keep only features
    // that reach into the requested rectangle.
    if !matches!(s.map().flat(), rustgis_map::projection::Flat::Mercator) {
        for (id, rows) in &mut hits {
            // A cluster's points are selected by its circle, wherever they lie (#882 piece 8c).
            let clustered = s.map_mut().clustered_rows(*id, scale);
            if let Some(l) = s.map().layer(*id) {
                // The rectangle in the layer's own coordinates, as its features' boxes are.
                let own = l.dataset.extent_from_lonlat(&ll);
                rows.retain(|r| {
                    clustered.binary_search(r).is_ok() || l.dataset.features.geometry(*r).is_some_and(|g| g.extent().intersects(&own))
                });
            }
        }
        hits.retain(|(_, rows)| !rows.is_empty());
    }
    apply_hits(s, hits, m)
}

fn by_polygon(s: &mut Session, p: &Value) -> CmdResult {
    let m = area_mode(p)?;
    let input = p.get("points").and_then(Value::as_array).ok_or("points must be an array of [longitude, latitude] pairs")?;
    if input.len() > MAX_POINTS {
        return Err("Selection outline has too many points; draw a simpler area.".into());
    }
    if input.len() < 3 {
        return Err("Selection outline needs at least three distinct points.".into());
    }
    let mut points = Vec::with_capacity(input.len());
    for point in input {
        let pair = point.as_array().filter(|a| a.len() == 2).ok_or("each selection point must be a [longitude, latitude] pair")?;
        let lon = pair.first().and_then(Value::as_f64).ok_or("selection longitude must be a number")?;
        let lat = pair.get(1).and_then(Value::as_f64).ok_or("selection latitude must be a number")?;
        points.push(Coord::new(lon, lat));
    }
    let (flat, key) = (s.map().flat(), s.map().projection.code());
    flat.validate_selection_path(&points)?;
    for point in &mut points {
        *point = flat.forward_checked(*point).filter(|p| p.is_finite()).ok_or("Selection outline is outside the active projection.")?;
    }
    let mask = PolygonMask::new(&points)?;
    let scale = s.scale();
    let mut hits = Vec::new();
    for layer in s.map_mut().selectable_layers(scale) {
        let drawn = layer.drawn_rows(scale);
        let id = layer.id;
        let rows: Vec<usize> = layer
            .projected_in(&flat, &key)
            .iter()
            .enumerate()
            .filter(|(row, geometry)| drawn.get(*row) == Some(&true) && geometry.as_ref().is_some_and(|g| mask.intersects(g)))
            .map(|(row, _)| row)
            .collect();
        if !rows.is_empty() {
            hits.push((id, rows));
        }
    }
    apply_hits(s, hits, m)
}

/// The centre and radius of a radius selection, or why the request can't run: checked before any
/// feature is looked at, so a refused request prepares no search.
fn radius_request(s: &Session, p: &Value) -> Result<(Coord, f64), String> {
    // Its centre and radius are a place and a distance on the globe, where a local engineering
    // drawing has none (#1971).
    if s.map().projection == rustgis_map::Projection::Engineering {
        return Err("Select by Radius works on the globe, where a local engineering drawing has no place; use Select Layer By Location with a buffer instead".into());
    }
    let lon = f(p, "lon").ok_or("lon is required")?;
    let lat = f(p, "lat").ok_or("lat is required")?;
    let radius = f(p, "radius").ok_or("radius is required in metres")?;
    if !lon.is_finite() || !lat.is_finite() || !(-180.0..=180.0).contains(&lon) || lat.abs() > rustgis_geom::MAX_LAT {
        return Err("Radius selection centre must be inside the Web Mercator longitude and latitude range.".into());
    }
    if !radius.is_finite() || radius <= 0.0 || radius > 5_000_000.0 {
        return Err("radius must be greater than zero and at most 5000000 metres".into());
    }
    let center = Coord::new(lon, lat);
    let flat = s.map().flat();
    flat.validate_selection_path(&[center])?;
    let mut boundary = [center; 4];
    for (i, point) in boundary.iter_mut().enumerate() {
        *point = network::radius_boundary_point(center, radius, i as f64 * std::f64::consts::FRAC_PI_2)
            .ok_or("Radius selection crosses a wrap seam or exceeds the supported latitude range.")?;
    }
    flat.validate_selection_path(&boundary)?;
    Ok((center, radius))
}

/// What a radius search reads of one selectable layer: its rows shared (no copy), and a light layer
/// carrying only what decides which rows are drawn, so a thread can build the drawn mask.
struct RadiusLayer {
    id: u32,
    instance: u64,
    name: String,
    data: rustgis_data::Dataset,
    drawn: rustgis_map::Layer,
    query: Option<String>,
    filters: Vec<rustgis_map::effects::DisplayFilter>,
    time: Option<(String, Option<(f64, f64)>)>,
}

/// The layers and map a radius search read, to refuse its result when they are not the ones it lands on.
struct RadiusInput {
    opened: u64,
    map: u64,
    /// Used to build the drawn mask only: which layers are selectable at it and which display filters
    /// apply are compared, so zooming without changing them leaves the result good.
    scale: f64,
    layers: Vec<RadiusLayer>,
    _retained: crate::undo_memory::ReadRows,
}

impl RadiusInput {
    fn of(s: &mut Session) -> Self {
        let (opened, scale) = (s.opened, s.scale());
        let map = s.map().instance_id();
        let layers: Vec<RadiusLayer> = s
            .map_mut()
            .selectable_layers(scale)
            .map(|l| {
                let mut drawn = rustgis_map::Layer::new(l.id, l.dataset.clone());
                drawn.definition_query = l.definition_query.clone();
                drawn.time = l.time.clone();
                drawn.display_filters = l.display_filters.clone();
                drawn.source = l.source.clone();
                RadiusLayer {
                    id: l.id,
                    instance: l.instance_id(),
                    name: l.name.clone(),
                    data: l.dataset.clone(),
                    drawn,
                    query: l.definition_query.clone(),
                    filters: l.display_filters.iter().filter(|f| f.applies(scale)).cloned().collect(),
                    time: l.time.as_ref().map(|t| (t.field.clone(), t.window)),
                }
            })
            .collect();
        let pieces = layers.iter().flat_map(|l| l.data.features.pieces()).collect();
        Self { opened, map, scale, _retained: s.undo_memory.readers().retain(pieces), layers }
    }

    /// Whether `now` holds the same rows, fields, queries and filters in the same layers of the same
    /// map and project. Rows compare by allocation, so nothing is visited on the window.
    fn same(&self, now: &Self) -> bool {
        self.opened == now.opened
            && self.map == now.map
            && self.layers.len() == now.layers.len()
            && self.layers.iter().zip(&now.layers).all(|(a, b)| {
                a.id == b.id
                    && a.instance == b.instance
                    && a.name == b.name
                    && a.data.features.shares(&b.data.features)
                    && a.data.fields == b.data.fields
                    && a.data.coord_crs() == b.data.coord_crs()
                    && a.query == b.query
                    && a.filters == b.filters
                    && a.time == b.time
            })
    }
}

/// What a radius search found: the rows to select, and what its notices count.
struct RadiusFound {
    hits: Vec<(u32, Vec<usize>)>,
    bounded: Vec<(String, usize)>,
    invalid: Vec<(String, usize, usize)>,
}

/// Searches the drawn rows of each layer, looking at Cancel between layers and between shapes
/// ([`network::within_report`]); the definition-query pass that builds a layer's drawn mask and one
/// shape's measure have no check of their own. It runs one thread: the polar step budget is shared
/// in row order, and the answer must be the same as one thread's, bit for bit.
fn radius_search(input: &RadiusInput, center: Coord, radius: f64) -> Result<RadiusFound, String> {
    let mut found = RadiusFound { hits: Vec::new(), bounded: Vec::new(), invalid: Vec::new() };
    for layer in &input.layers {
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        let drawn = layer.drawn.drawn_rows(input.scale);
        let rows: Vec<usize> = drawn.iter().enumerate().filter_map(|(row, shown)| shown.then_some(row)).collect();
        let report = network::within_report(&layer.data, &rows, center, radius);
        // A search cancelled inside the layer gave an empty report: never land half of one.
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        found.invalid.push((layer.name.clone(), report.invalid_latitudes, report.missing_coordinates));
        if report.bounded > 0 {
            found.bounded.push((layer.name.clone(), report.bounded));
        }
        let rows: Vec<usize> = report.rows.into_iter().map(|(row, _)| row).collect();
        if !rows.is_empty() {
            found.hits.push((layer.id, rows));
        }
    }
    Ok(found)
}

/// A radius search made on a thread of its own, with what it read.
struct RadiusAhead {
    input: RadiusInput,
    found: Result<RadiusFound, String>,
}

/// The search `select.byRadius` makes before it runs in the desktop app (#3241): on a thread of its
/// own, with progress and Cancel. A request that can't run prepares nothing: the command says why.
fn radius_ahead(s: &mut Session, p: &Value) -> Option<super::reads::ReadWork> {
    area_mode(p).ok()?;
    let (center, radius) = radius_request(s, p).ok()?;
    let input = RadiusInput::of(s);
    Some(super::reads::ahead("Select by Radius", "select.byRadius".into(), move || {
        let found = radius_search(&input, center, radius);
        RadiusAhead { input, found }
    }))
}

/// Selects what lies within a radius. The desktop app searches on a thread of its own and the result
/// lands here ([`radius_ahead`]); a script, the command line, the Assistant and the browser search
/// here. The mode applies to the selection as it is when the result lands, as the answer doesn't
/// depend on the selection.
fn by_radius(s: &mut Session, p: &Value) -> CmdResult {
    let m = area_mode(p)?;
    let (center, radius) = radius_request(s, p)?;
    let ahead = super::reads::take::<RadiusAhead>(s, "select.byRadius");
    let now = RadiusInput::of(s);
    let found = match ahead {
        Some(a) if a.input.same(&now) => a.found?,
        Some(_) => return Err("the layers or the map changed while Select by Radius searched: select again".into()),
        None => radius_search(&now, center, radius)?,
    };
    warn_bounded(s, &found.bounded);
    warn_radius_input(s, &found.invalid);
    apply_hits(s, found.hits, m)
}

/// One warning for the features of each layer a radius search ([`network::within_counted`])
/// counted at a bound on their distance near a pole, with their counts (#1033); none when there are
/// none.
pub(crate) fn warn_bounded(s: &mut Session, bounded: &[(String, usize)]) {
    if bounded.is_empty() {
        return;
    }
    let total: usize = bounded.iter().map(|(_, n)| n).sum();
    let layers: Vec<String> = bounded.iter().map(|(layer, n)| format!("{layer} {n}")).collect();
    let steps = rustgis_map::graphics::thousands(network::REACH_STEPS_TOTAL as f64);
    let longest = network::REACH_STEPS_MAX * network::REACH_STEP_DEG;
    s.warn(format!(
        "{total} feature(s) near a pole ({}) couldn't be measured in full (past a search's {steps} steps a layer, or along an edge over {longest}° long) and were counted at the least distance they could be: they may lie farther, even beyond the radius",
        layers.join(", ")
    ));
}

/// What an area selection (rectangle, polygon or radius) searched of the layers read in place it
/// could select from (#4630): only the features read for the view, so a few or none selected could
/// mean the rest weren't looked at. Emits one notice naming the partly-read layers with the way to
/// search them all, matching Select By Attributes' plain-text notice (#4498); layers read whole or
/// fully, and layers held back by a group, say nothing.
fn say_streamed_searched(s: &mut Session) {
    let scale = s.scale();
    let partly: Vec<(String, u64, Option<u64>)> = s.map_mut().selectable_layers(scale).filter_map(|l| partly_read(l)).collect();
    say_searched(s, partly);
}

/// [`say_streamed_searched`]'s one notice, for the layers a search looked at that were only partly
/// read ([`partly_read`]); nothing for none.
pub(super) fn say_searched(s: &mut Session, partly: Vec<(String, u64, Option<u64>)>) {
    let mut iter = partly.into_iter();
    let Some(first) = iter.next() else { return };
    let text = if iter.len() == 0 {
        let (layer, read, total) = first;
        match total {
            Some(total) => NoticeText::format(
                "{layer}: only {read} of its {total} features read for the view were searched: Load All Features (layer.loadAll) to search them all",
                [("layer", layer.into()), ("read", read.to_string().into()), ("total", total.to_string().into())],
            ),
            None => NoticeText::format(
                "{layer}: {read} features read for the view were searched; its total isn't known, so there may be more: Load All Features (layer.loadAll) to search them all",
                [("layer", layer.into()), ("read", read.to_string().into())],
            ),
        }
    } else {
        let count = 1 + iter.len();
        let entries = std::iter::once(first)
            .chain(iter)
            .map(|(layer, read, total)| match total {
                Some(total) => NoticeText::format(
                    "{layer} ({read} of {total})",
                    [("layer", layer.into()), ("read", read.to_string().into()), ("total", total.to_string().into())],
                ),
                None => NoticeText::format("{layer} ({read}, total unknown)", [("layer", layer.into()), ("read", read.to_string().into())]),
            })
            .collect();
        NoticeText::format(
            "{count} streamed layers were searched only in the part read for the view ({layers}): Load All Features (layer.loadAll) to search them all",
            [("count", count.to_string().into()), ("layers", crate::listed_text(entries))],
        )
    };
    s.notify_loss(rustgis_data::loss::LossCode::DroppedUnreadFeature, text);
}

/// A layer read in place that holds only part of its features: its name, how many it holds and,
/// when known, how many it has. `None` for a layer read whole or in full for the view.
pub(super) fn partly_read(l: &rustgis_map::Layer) -> Option<(String, u64, Option<u64>)> {
    let src = l.source.as_ref()?;
    let read = l.dataset.features.len() as u64;
    let total = src.exact_count();
    let partial = match src.window() {
        Some(w) if w.whole && w.kept == l.dataset.features.len() => false,
        Some(_) => true,
        None => total.is_none_or(|t| t > read),
    };
    partial.then(|| (l.name.clone(), read, total.filter(|t| *t > read)))
}

/// What a command did to the features of a layer read in place.
#[derive(Clone, Copy)]
enum Covered {
    /// Select All.
    Selected,
    /// Switch Selection.
    Switched,
}

/// Says that Select All or Switch Selection acted only on the features of layer `id` read for the
/// view (#4919), as the other selecting commands say what they searched (#4498, #4630); nothing
/// for a layer read whole or in full. `drawn` is how many of the resident rows were drawn.
fn say_streamed_covered(s: &mut Session, id: u32, what: Covered, drawn: u64) {
    let Some((layer, read, total)) = s.map().layer(id).and_then(partly_read) else { return };
    let filtered = drawn < read;
    let (layer, read, drawn) = (layer.into(), read.to_string().into(), drawn.to_string().into());
    let text = match (what, filtered, total) {
        (Covered::Selected, false, Some(total)) => NoticeText::format(
            "{layer}: only {read} of its {total} features read for the view were selected: Load All Features (layer.loadAll) to select them all",
            [("layer", layer), ("read", read), ("total", total.to_string().into())],
        ),
        (Covered::Selected, false, None) => NoticeText::format(
            "{layer}: {read} features read for the view were selected; its total isn't known, so there may be more: Load All Features (layer.loadAll) to select them all",
            [("layer", layer), ("read", read)],
        ),
        (Covered::Selected, true, Some(total)) => NoticeText::format(
            "{layer}: {drawn} of the {read} features read for the view (of {total} total) were selected: Load All Features (layer.loadAll) to select all drawn features",
            [("layer", layer), ("drawn", drawn), ("read", read), ("total", total.to_string().into())],
        ),
        (Covered::Selected, true, None) => NoticeText::format(
            "{layer}: {drawn} of the {read} features read for the view were selected; its total isn't known, so there may be more: Load All Features (layer.loadAll) to select all drawn features",
            [("layer", layer), ("drawn", drawn), ("read", read)],
        ),
        (Covered::Switched, false, Some(total)) => NoticeText::format(
            "{layer}: only {read} of its {total} features read for the view were switched: Load All Features (layer.loadAll) to switch them all",
            [("layer", layer), ("read", read), ("total", total.to_string().into())],
        ),
        (Covered::Switched, false, None) => NoticeText::format(
            "{layer}: {read} features read for the view were switched; its total isn't known, so there may be more: Load All Features (layer.loadAll) to switch them all",
            [("layer", layer), ("read", read)],
        ),
        (Covered::Switched, true, Some(total)) => NoticeText::format(
            "{layer}: {drawn} of the {read} features read for the view (of {total} total) were switched: Load All Features (layer.loadAll) to switch all drawn features",
            [("layer", layer), ("drawn", drawn), ("read", read), ("total", total.to_string().into())],
        ),
        (Covered::Switched, true, None) => NoticeText::format(
            "{layer}: {drawn} of the {read} features read for the view were switched; its total isn't known, so there may be more: Load All Features (layer.loadAll) to switch all drawn features",
            [("layer", layer), ("drawn", drawn), ("read", read)],
        ),
    };
    s.notify_loss(rustgis_data::loss::LossCode::DroppedUnreadFeature, text);
}

/// What looked at the features of a layer read in place ([`say_streamed_checked`]).
#[derive(Clone, Copy)]
pub(super) enum Checked {
    /// A domain's count of the values outside it.
    Domain,
    /// Data Engineering, Exploratory Analysis without a definition query, or Find Similar
    /// (whose ranking ignores the definition query; its selection still applies it).
    Analysis,
    /// Exploratory Analysis when a definition query filters the layer.
    FilteredAnalysis,
}

/// Says that a check or an analysis of layer `id`'s values looked only at the features read for the
/// view (#4940); nothing for a layer read whole or in full.
pub(super) fn say_streamed_checked(s: &mut Session, id: u32, what: Checked) {
    if let Some(text) = s.map().layer(id).and_then(|l| streamed_checked(l, what)) {
        s.notify_loss(rustgis_data::loss::LossCode::DroppedUnreadFeature, text);
    }
}

/// What [`say_streamed_checked`] says of layer `l`, for work that reads its rows now and says it
/// when it lands.
pub(super) fn streamed_checked(l: &rustgis_map::Layer, what: Checked) -> Option<NoticeText> {
    let (layer, read, total) = partly_read(l)?;
    let (layer, read) = (layer.into(), read.to_string().into());
    Some(match (what, total) {
        (Checked::Domain, Some(total)) => NoticeText::format(
            "{layer}: only {read} of its {total} features read for the view were checked: Load All Features (layer.loadAll) to check them all",
            [("layer", layer), ("read", read), ("total", total.to_string().into())],
        ),
        (Checked::Domain, None) => NoticeText::format(
            "{layer}: {read} features read for the view were checked; its total isn't known, so there may be more: Load All Features (layer.loadAll) to check them all",
            [("layer", layer), ("read", read)],
        ),
        (Checked::Analysis, Some(total)) => NoticeText::format(
            "{layer}: only {read} of its {total} features read for the view were analyzed: Load All Features (layer.loadAll) to analyze them all",
            [("layer", layer), ("read", read), ("total", total.to_string().into())],
        ),
        (Checked::Analysis, None) => NoticeText::format(
            "{layer}: {read} features read for the view were analyzed; its total isn't known, so there may be more: Load All Features (layer.loadAll) to analyze them all",
            [("layer", layer), ("read", read)],
        ),
        (Checked::FilteredAnalysis, Some(total)) => NoticeText::format(
            "{layer}: only {read} of its {total} features read for the view were considered: Load All Features (layer.loadAll) to analyze all features the definition query keeps",
            [("layer", layer), ("read", read), ("total", total.to_string().into())],
        ),
        (Checked::FilteredAnalysis, None) => NoticeText::format(
            "{layer}: {read} features read for the view were considered; its total isn't known, so there may be more: Load All Features (layer.loadAll) to analyze all features the definition query keeps",
            [("layer", layer), ("read", read)],
        ),
    })
}

/// The hit count describes the query, regardless of whether its rows are added or removed.
fn apply_hits(s: &mut Session, hits: Vec<(u32, Vec<usize>)>, m: Mode) -> CmdResult {
    if m == Mode::New {
        s.map_mut().clear_selection();
    }
    let mut total = 0;
    for (id, rows) in hits {
        total += rows.len();
        set(s, id, rows, if m == Mode::New { Mode::Add } else { m });
    }
    say_streamed_searched(s);
    Ok(json!({"selected": total}))
}

fn hit(s: &mut Session, p: &Value) -> Result<Option<(u32, usize, Vec<usize>)>, String> {
    let lon = f(p, "lon").ok_or("lon is required")?;
    let lat = f(p, "lat").ok_or("lat is required")?;
    let tol = f(p, "tolerancePx").unwrap_or(4.0).clamp(0.0, 50.0) * s.map().camera.res;
    let scale = s.scale();
    let Some(p) = s.map().to_map(Coord::new(lon, lat)) else { return Ok(None) };
    // The feature drawn on top among the selectable layers: one in a layer that isn't selectable
    // doesn't hide those below it. A cluster's circle brings all its points (#882 piece 8c).
    Ok(s.map_mut().hit_rows(p, tol, scale, |l| l.selectable))
}

fn at_point(s: &mut Session, p: &Value) -> CmdResult {
    let m = mode(p);
    match hit(s, p)? {
        Some((id, row, rows)) if rows.len() > 1 => {
            set(s, id, rows.clone(), m);
            Ok(json!({"layer": id, "row": row, "rows": rows}))
        }
        Some((id, row, _)) => {
            set(s, id, vec![row], m);
            Ok(json!({"layer": id, "row": row}))
        }
        None => {
            if m == Mode::New {
                s.map_mut().clear_selection();
            }
            Ok(Value::Null)
        }
    }
}

/// The most features one identify reports, so a click on a dense spot stays quick.
const MAX_IDENTIFIED: usize = 100;

fn identify_inputs(s: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    let mode = ps(p, "mode").and_then(PopupMode::from_code).unwrap_or(s.map().popup_mode);
    if mode == PopupMode::None {
        return Ok(super::Inputs::layers(std::iter::empty()));
    }
    let point = Coord::new(f(p, "lon").ok_or("lon is required")?, f(p, "lat").ok_or("lat is required")?);
    let map = s.map();
    let mut read: Vec<&rustgis_map::Layer> =
        map.layers.iter().filter(|l| map.draws_at(l, s.scale()) && (!l.is_raster() || super::raster::covers_point(l, point))).collect();
    // And the polygon layers masking the askable WMS tile layers, read for whether the point is
    // inside their masks, so a WMS layer outside its mask isn't asked (#2530).
    if mode != PopupMode::Selectable {
        let picked = mode == PopupMode::SelectedInContents;
        let masks = map
            .tiles
            .iter()
            .filter(|t| info::askable(t, picked))
            .filter_map(|t| map.mask_polygon_layer(t.mask.as_deref()?))
            .filter_map(|i| map.layers.get(i));
        for mask in masks {
            if !read.iter().any(|l| l.id == mask.id) {
                read.push(mask);
            }
        }
    }
    Ok(super::Inputs::layers(read.into_iter().map(|l| (map, l))))
}

fn identify(s: &mut Session, p: &Value) -> CmdResult {
    if super::b(p, "defer") == Some(true) {
        return identify_candidates(s, p);
    }
    let prepared = match super::reads::take::<Result<point::Prepared, String>>(s, &point::key(p)) {
        Some(prepared) => prepared?,
        None => {
            let plan = point::prepare(s, p)?;
            #[cfg(not(target_arch = "wasm32"))]
            if plan.needs_read() && s.statistics_window_thread == Some(std::thread::current().id()) {
                return Err("full-resolution identify needs the desktop background read queue; run identify directly instead of inside this command".into());
            }
            plan.read()?
        }
    };
    prepared.land(s)
}

fn prepare_identify(s: &mut Session, p: &Value, _: super::reads::ReadContext) -> Result<super::reads::Preparation, String> {
    use super::reads::Preparation;
    if super::b(p, "defer") == Some(true) {
        return Ok(Preparation::default());
    }
    let plan = point::prepare(s, p)?;
    let info = Some(plan.prepared.info.clone());
    if !plan.needs_read() {
        let ready = super::reads::Ready { key: point::key(p), value: Box::new(Ok::<_, String>(plan.prepared)) };
        return Ok(Preparation { identify: info, ready: Some(ready), ..Preparation::default() });
    }
    let key = point::key(p);
    #[cfg(not(target_arch = "wasm32"))]
    {
        Ok(Preparation {
            work: Some(super::reads::ahead("Read Full-resolution Pixels", key, move || plan.read())),
            identify: info,
            ..Preparation::default()
        })
    }
    #[cfg(target_arch = "wasm32")]
    {
        Ok(Preparation {
            work: Some(super::reads::ahead_async("Read Full-resolution Pixels", key, move |done| plan.read_async(done))),
            identify: info,
            ..Preparation::default()
        })
    }
}

#[path = "select_point.rs"]
mod point;
#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) use point::tests::fixture as point_fixture;

fn identify_candidates(s: &mut Session, p: &Value) -> CmdResult {
    let mode = match ps(p, "mode") {
        Some(m) => PopupMode::from_code(m).ok_or_else(|| format!("unknown pop-up mode '{m}'"))?,
        None => s.map().popup_mode,
    };
    if mode == PopupMode::None {
        return Ok(Value::Null);
    }
    let lon = f(p, "lon").ok_or("lon is required")?;
    let lat = f(p, "lat").ok_or("lat is required")?;
    let tol_px = f(p, "tolerancePx").unwrap_or(4.0).clamp(0.0, 50.0);
    let tol = tol_px * s.map().camera.res;
    let scale = s.scale();
    let active = s.active_layer;
    let keep = |l: &rustgis_map::Layer| match mode {
        PopupMode::Selectable => l.selectable,
        PopupMode::SelectedInContents => Some(l.id) == active,
        _ => true,
    };
    // Every feature under the click in the layers the mode takes; topmost stops at the first layer.
    let first_layer = mode == PopupMode::Topmost;
    let hits = match s.map().to_map(Coord::new(lon, lat)) {
        Some(pt) => s.map_mut().hits_at(pt, tol, scale, keep, first_layer, MAX_IDENTIFIED),
        None => Vec::new(),
    };
    // A tile layer picked in the Layers pane is the one Selected in Layers asks (no map layer is
    // active then, so none of theirs was found).
    let picked = if mode == PopupMode::SelectedInContents { s.selected_tile() } else { None };
    let web = matches!(mode, PopupMode::Topmost | PopupMode::Visible) || picked.is_some();
    // A WMS layer whose mask leaves the point out draws nothing there: it isn't asked (#2530).
    let outside = if web { info::outside_masks(s, lon, lat, picked, false) } else { Vec::new() };
    let map = s.map();
    // Features and the vector tile layers' features (tiles are never selectable), in the drawing
    // order of all the map's layers (#808), a higher depth priority on top as drawn: topmost takes
    // the layer drawn on top of those with any.
    let order = map.draw_order();
    let place = |d: rustgis_map::Drawn| order.iter().position(|o| *o == d).unwrap_or(usize::MAX);
    let mut ranked: Vec<(usize, Value)> = hits
        .iter()
        .filter_map(|(id, row)| Some((place(rustgis_map::Drawn::Layer(map.layer_index(*id)?)), feature_json(map, *id, *row)?)))
        .collect();
    // And each raster's pixel there, ranked with the features by its place in the drawing order
    // (#2488): a raster drawn over a polygon is what a click on it shows, and one under it is
    // listed after it. Selectable and Selected in Layers pick layers by another rule, and keep a
    // raster's pixel for when no feature was found.
    if matches!(mode, PopupMode::Topmost | PopupMode::Visible) {
        let pixels = super::raster::pixels_at(s, lon, lat, keep, first_layer);
        ranked.extend(pixels.into_iter().map(|(i, v)| (place(rustgis_map::Drawn::Layer(i)), v)));
    }
    let mut tile_notices = Vec::new();
    if web {
        // Topmost reads only those drawn over the feature found, up to the first with any.
        let found = ranked.iter().map(|(at, _)| *at).min().unwrap_or(usize::MAX);
        let keep = |i: usize| !first_layer || place(rustgis_map::Drawn::Tile(i)) < found;
        let (tiles, notices) = tile_features(s, lon, lat, tol_px, MAX_IDENTIFIED, first_layer, picked, keep);
        ranked.extend(tiles.into_iter().map(|(i, v)| (place(rustgis_map::Drawn::Tile(i)), v)));
        tile_notices = notices;
    }
    ranked.sort_by_key(|(at, _)| *at);
    let top = ranked.first().map(|(at, _)| *at);
    if first_layer {
        ranked.retain(|(at, _)| Some(*at) == top);
    }
    ranked.truncate(MAX_IDENTIFIED);
    let results: Vec<Value> = ranked.into_iter().map(|(_, v)| v).collect();
    // And the WMS layers drawn there are asked (their answers come later): for topmost, when
    // nothing was found, or the topmost one there has a place over what was (a tile layer under
    // all the map's layers, as all were before #808, isn't asked over what they found).
    let over_top =
        |i: usize| map.tiles.get(i).is_some_and(|t| t.over.is_some()) && top.is_some_and(|top| place(rustgis_map::Drawn::Tile(i)) < top);
    let asks = if web && (!first_layer || results.is_empty() || info::topmost(s, lon, lat, &outside).is_some_and(over_top)) {
        info::requests(s, lon, lat, first_layer, picked, &outside)
    } else {
        Vec::new()
    };
    // Said whichever layer is reported: a WMS layer whose request reaches past it is never asked.
    let refused = if web { info::refused(s, lon, lat, picked, &outside) } else { None };
    // Topmost tries the WMS layers drawn there from the top down to the one asked, each when it
    // is drawn over what was found or nothing was: only those were left out by their masks.
    let mut told = outside.clone();
    if first_layer {
        let asked = if asks.is_empty() { None } else { info::topmost(s, lon, lat, &outside) };
        let under = asked.map_or(usize::MAX, |i| place(rustgis_map::Drawn::Tile(i)));
        told.retain(|(i, ..)| (results.is_empty() || over_top(*i)) && place(rustgis_map::Drawn::Tile(*i)) < under);
    }
    let mut raster_notices = if matches!(mode, PopupMode::Topmost | PopupMode::Visible) {
        super::raster::extent_unknown_notices(s, keep, |i| !first_layer || place(rustgis_map::Drawn::Layer(i)) < top.unwrap_or(usize::MAX))
    } else {
        Vec::new()
    };
    let out = (|| -> CmdResult {
        let mut out = match results.first().cloned() {
            Some(first) => first,
            // Only the tile layer picked is asked, not a raster's pixel.
            None if picked.is_some() && asks.is_empty() => return Ok(Value::Null),
            None if picked.is_some() => json!({}),
            // Nothing found (Topmost and Visible looked at the rasters already): Selectable and
            // Selected in Layers report the pixel of the topmost raster instead.
            None if mode == PopupMode::SelectedInContents && active.and_then(|id| map.layer(id)).is_some_and(|l| !l.is_raster()) => {
                return Ok(Value::Null);
            }
            // (Topmost and Visible found no pixel either: no raster has one there.)
            None => {
                let hit = if matches!(mode, PopupMode::Topmost | PopupMode::Visible) {
                    None
                } else {
                    let found = super::raster::pixels_at(s, lon, lat, |_| true, true).into_iter().next();
                    let top_raster = found.as_ref().map_or(usize::MAX, |(i, _)| place(rustgis_map::Drawn::Layer(*i)));
                    raster_notices =
                        super::raster::extent_unknown_notices(s, |_| true, |i| place(rustgis_map::Drawn::Layer(i)) < top_raster);
                    found.map(|(_, pixel)| pixel)
                };
                match hit {
                    Some(pixel) => pixel,
                    None if asks.is_empty() => return Ok(Value::Null),
                    None => json!({}),
                }
            }
        };
        if let Value::Object(o) = &mut out {
            // A raster's pixel found alone answers as before, without a list.
            if results.len() > 1 || results.first().is_some_and(|r| r["raster"] != true) {
                o.insert("results".into(), Value::Array(results));
            }
            if !asks.is_empty() {
                o.insert("featureInfo".into(), Value::Array(asks));
            }
        }
        Ok(out)
    })();
    // A WMS layer whose request reaches past it isn't asked, and says so.
    if let Some(notice) = refused {
        s.notify(notice, false);
    }
    // Nor is one whose mask leaves the point out.
    if let Some(notice) = info::outside_notice(&told) {
        s.notify(notice, false);
    }
    for notice in raster_notices {
        s.notify(notice, false);
    }
    // Identify is a read-only query; unreadable vector tiles use plain notices like WMS refusals
    // and unknown-extent rasters above, and like map export's unreadable-tile notice (#4589).
    for notice in tile_notices {
        s.notify_text(notice, false);
    }
    out
}

/// Whether identify lists a tile layer's features: archives, vector tiles and overlays added as
/// data, not basemaps from the catalog or MapLibre styles, so a click on empty map doesn't list a
/// basemap's roads; one `picked` in the Layers pane whichever it is, a style too.
fn lists_features(t: &rustgis_map::tiles::TileLayer, picked: bool) -> bool {
    use rustgis_map::tiles::TileKind;
    match t.kind {
        TileKind::PmTiles | TileKind::MbTiles | TileKind::Vector => picked || t.id.is_empty() || t.overlay,
        TileKind::Style => picked,
        TileKind::Raster | TileKind::Cog => false,
    }
}

/// The features of the vector tile layers drawn under a point, topmost layer first, each with
/// its tile layer's index (only those `keep` takes; only the first layer with any when
/// `first_layer`): those [`lists_features`] takes, or with `picked` (the tile layer picked in the
/// Layers pane) only that one. The tiles looked at are those drawn there. Also returns one plain
/// notice per eligible tile layer whose tiles near the point couldn't be read, even after `limit`
/// features have been collected (without collecting more features).
fn tile_features(
    s: &Session,
    lon: f64,
    lat: f64,
    tol_px: f64,
    limit: usize,
    first_layer: bool,
    picked: Option<usize>,
    keep: impl Fn(usize) -> bool,
) -> (Vec<(usize, Value)>, Vec<NoticeText>) {
    use rustgis_render::rustgis_tiles::{draw, mvt};
    let map = s.map();
    let Some((at, m_per_px)) = info::merc_at(s, lon, lat).filter(|_| limit > 0) else { return (Vec::new(), Vec::new()) };
    let mut out = Vec::new();
    let mut notices = Vec::new();
    // Top first as drawn (#2488): topmost reads the one drawn on top of those with any.
    for (i, t) in map.tiles_in_draw_order().into_iter().filter_map(|i| Some((i, map.tiles.get(i)?))) {
        let data = picked.is_none_or(|p| p == i) && lists_features(t, picked.is_some());
        if !data || !t.draws() || t.opacity <= 0.0 || !keep(i) {
            continue;
        }
        // Its tiles read under the open guard the layer kept, as when it is drawn (#4005).
        let picked = t
            .open_guard
            .with(|| draw::pick(&rustgis_render::tile_spec(t), at.x, at.y, m_per_px, tol_px as f32, limit.saturating_sub(out.len())));
        if !picked.errors.is_empty() {
            notices.push(tile_failure_notice(&t.name, &picked.errors));
        }
        for p in &picked.features {
            let attrs: serde_json::Map<String, Value> = p
                .props
                .iter()
                .map(|(k, v)| {
                    let text = match v {
                        mvt::Value::String(t) => t.clone(),
                        mvt::Value::Number(n) if mvt::is_whole(*n) => format!("{}", *n as i64),
                        mvt::Value::Number(n) => n.to_string(),
                        mvt::Value::Bool(b) => b.to_string(),
                    };
                    (k.clone(), json!(text))
                })
                .collect();
            out.push((i, json!({"layer": format!("{} › {}", t.name, p.source_layer), "tileLayer": t.name, "sourceLayer": p.source_layer, "attributes": attrs})));
        }
        if first_layer && !picked.features.is_empty() {
            break;
        }
    }
    (out, notices)
}

/// Plain notice for a vector tile layer whose tiles couldn't be read during identify.
fn tile_failure_notice(layer: &str, errors: &[rustgis_render::rustgis_tiles::draw::TileFailure]) -> NoticeText {
    let reason = errors.iter().map(|e| e.reason.as_str()).collect::<Vec<_>>().join("; ");
    let total: usize = errors.iter().map(|e| e.count).sum();
    match total {
        0 => NoticeText::format(
            "{layer}: this layer's tiles couldn't be read ({reason}), so its features aren't listed",
            [("layer", layer.to_string().into()), ("reason", reason.into())],
        ),
        1 => NoticeText::format(
            "{layer}: 1 tile near the point couldn't be read ({reason}), so features there may be missing",
            [("layer", layer.to_string().into()), ("reason", reason.into())],
        ),
        count => NoticeText::format(
            "{layer}: {count} tiles near the point couldn't be read ({reason}), so features there may be missing",
            [("layer", layer.to_string().into()), ("count", count.to_string().into()), ("reason", reason.into())],
        ),
    }
}

fn popup_mode(s: &mut Session, p: &Value) -> CmdResult {
    let m = ps(p, "mode").ok_or("mode is required")?;
    let mode = PopupMode::from_code(m).ok_or_else(|| format!("unknown pop-up mode '{m}'"))?;
    s.map_mut().popup_mode = mode;
    Ok(json!({"mode": mode.code()}))
}

fn feature_json(map: &rustgis_map::Map, id: u32, row: usize) -> Option<Value> {
    let l = map.layer(id)?;
    let mut attrs = serde_json::Map::new();
    for (i, fd) in l.dataset.fields.iter().enumerate() {
        attrs.insert(fd.name.clone(), json!(l.dataset.value(row, i).to_string()));
    }
    // The feature id finds the feature again after a streamed layer reads another window.
    let fid = l.dataset.features.row(row).map(|f| f.id());
    Some(json!({"layer": l.name, "layerId": id, "row": row, "fid": fid, "attributes": attrs}))
}

/// Reports invalid radius-search input once per kind, with counts for each layer.
pub(crate) fn warn_radius_input(s: &mut Session, invalid: &[(String, usize, usize)]) {
    for latitude in [true, false] {
        let layers: Vec<String> = invalid
            .iter()
            .filter_map(|(name, bad, missing)| {
                let n = if latitude { *bad } else { *missing };
                (n > 0).then(|| format!("{name} {n}"))
            })
            .collect();
        let total: usize = invalid.iter().map(|(_, bad, missing)| if latitude { *bad } else { *missing }).sum();
        if total > 0 {
            let why = if latitude {
                "have a latitude past ±90° and were left out of the radius search"
            } else {
                "have missing or infinite coordinates; those vertices and their incident edges were left out of the radius measurement"
            };
            s.warn(format!("{total} feature(s) ({}) {why}", layers.join(", ")));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Project, Tool};
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as DataValue};
    use rustgis_geom::{lonlat_to_merc, merc_to_lonlat};

    /// The pole warning states the search's limits from the constants that set them.
    #[test]
    fn bounded_warning_states_the_search_limits() {
        let mut s = Session::new(Project::default());
        let mark = s.notices_given();
        warn_bounded(&mut s, &[("Cities".into(), 2)]);
        let text = s.notices_since(mark).first().map(|n| n.text.as_str()).unwrap_or_default();
        assert!(
            text.contains("2 feature(s) near a pole (Cities 2)")
                && text.contains(&format!(
                    "past a search's {} steps a layer",
                    rustgis_map::graphics::thousands(network::REACH_STEPS_TOTAL as f64)
                ))
                && text.contains(&format!("along an edge over {}° long", network::REACH_STEPS_MAX * network::REACH_STEP_DEG)),
            "{text}"
        );
    }

    fn fixture() -> (Session, u32, u32) {
        let mut s = Session::new(Project::default());
        let mut ds =
            Dataset::new("Points", GeometryType::Point, vec![Field::new("n", FieldType::Integer), Field::new("date", FieldType::Text)]);
        for (i, (x, y)) in [(0.5, 0.5), (2.0, 2.0), (3.0, 0.5), (4.0, 4.0)].into_iter().enumerate() {
            ds.push(
                Some(Geometry::Point(Coord::new(x, y))),
                vec![DataValue::Int(i as i64), DataValue::Text(format!("2025-01-0{}T00:00:00Z", i + 1))],
            );
        }
        ds.push(None, vec![DataValue::Int(4), DataValue::Text("2025-01-05T00:00:00Z".into())]);
        let first = s.map_mut().add_dataset(ds.clone());
        ds.name = "Other points".into();
        let second = s.map_mut().add_dataset(ds);
        s.map_mut().layer_mut(second).unwrap().selectable = false;
        (s, first, second)
    }

    fn outline() -> Value {
        json!({"points": [[0,0],[3,0],[3,1],[1,1],[1,3],[0,3]]})
    }

    fn selected(s: &Session, id: u32) -> Vec<usize> {
        s.map().layer(id).unwrap().selection.clone()
    }

    /// The issue's four points, `n` from 1 to 4.
    fn numbered() -> (Session, u32) {
        let mut s = Session::new(Project::default());
        let mut ds = Dataset::new("points", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
        for n in 1..=4 {
            ds.push(Some(Geometry::Point(Coord::new(f64::from(n - 1), 0.0))), vec![DataValue::Int(i64::from(n))]);
        }
        let id = s.map_mut().add_dataset(ds);
        (s, id)
    }

    /// Runs Select By Attributes, giving its result and the "features selected" notices it gave.
    fn by_attributes_says(s: &mut Session, where_: &str, mode: &str) -> (Value, Vec<String>) {
        let mark = s.notice_mark();
        let result = s.run("select.byAttributes", &json!({"layer": "points", "where": where_, "mode": mode})).unwrap();
        let said = s.notices_since(mark).iter().filter(|n| n.text.contains("selected")).map(|n| n.text.clone()).collect();
        (result, said)
    }

    /// Add, Remove and Subset say how many features are selected once the mode is applied, not
    /// how many rows the clause matched (#4165); New, where the two are the same, is unchanged.
    #[test]
    fn select_by_attributes_counts_the_selection_each_mode_leaves() {
        let (mut s, id) = numbered();
        let steps = [
            ("n <= 3", "new", json!({"selected": 3, "matched": 3}), "3 features selected", vec![0, 1, 2]),
            ("n = 1", "remove", json!({"selected": 2, "matched": 1}), "2 features selected", vec![1, 2]),
            ("n = 4", "add", json!({"selected": 3, "matched": 1}), "3 features selected", vec![1, 2, 3]),
            ("n >= 1", "subset", json!({"selected": 3, "matched": 4}), "3 features selected", vec![1, 2, 3]),
            ("n >= 3", "subset", json!({"selected": 2, "matched": 2}), "2 features selected", vec![2, 3]),
            // Adding rows already selected leaves the count as it was.
            ("n = 3", "add", json!({"selected": 2, "matched": 1}), "2 features selected", vec![2, 3]),
            // Removing what isn't selected, too.
            ("n = 1", "remove", json!({"selected": 2, "matched": 1}), "2 features selected", vec![2, 3]),
            ("n > 2", "remove", json!({"selected": 0, "matched": 2}), "0 features selected", vec![]),
        ];
        for (where_, mode, result, notice, rows) in steps {
            let (got, said) = by_attributes_says(&mut s, where_, mode);
            assert_eq!(got, result, "{mode} {where_}");
            assert_eq!(said, vec![notice.to_string()], "{mode} {where_}");
            assert_eq!(selected(&s, id), rows, "{mode} {where_}");
        }
    }

    /// A feature the definition query hides after it was selected stays selected through Add and
    /// Remove and is counted, and Subset drops it (it isn't among the drawn matches); the "aren't
    /// drawn" notice counts only the hidden matches left unselected. Another layer's selection is
    /// cleared by New, left alone by the other modes, and never counted.
    #[test]
    fn select_by_attributes_counts_hidden_features_and_this_layer_only() {
        let (mut s, id) = numbered();
        let mut other = Dataset::new("other", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
        other.push(Some(Geometry::Point(Coord::new(9.0, 9.0))), vec![DataValue::Int(1)]);
        let other = s.map_mut().add_dataset(other);
        let hidden = "1 more features match but aren't drawn (the layer's definition query, time window or display filters hide them), and aren't selected";
        let steps = [
            // All four selected, then n = 4 hidden by the query.
            ("n <= 4", "new", None, json!({"selected": 4, "matched": 4}), vec!["4 features selected"], vec![0, 1, 2, 3]),
            ("n >= 3", "remove", Some("n < 4"), json!({"selected": 3, "matched": 1}), vec!["3 features selected"], vec![0, 1, 3]),
            ("n >= 4", "add", None, json!({"selected": 3, "matched": 0}), vec!["3 features selected"], vec![0, 1, 3]),
            ("n >= 1", "subset", None, json!({"selected": 2, "matched": 3}), vec!["2 features selected", hidden], vec![0, 1]),
            ("n >= 3", "add", None, json!({"selected": 3, "matched": 1}), vec!["3 features selected", hidden], vec![0, 1, 2]),
            ("n = 4", "new", None, json!({"selected": 0, "matched": 0}), vec!["0 features selected", hidden], vec![]),
        ];
        for (where_, mode, query, result, notices, rows) in steps {
            if let Some(query) = query {
                s.run("layer.definitionQuery", &json!({"layer": "points", "where": query})).unwrap();
            }
            // Another layer's selection, which only New clears.
            s.run("select.rows", &json!({"layer": "other", "rows": [0], "mode": "add"})).unwrap();
            let (got, said) = by_attributes_says(&mut s, where_, mode);
            assert_eq!(got, result, "{mode} {where_}");
            assert_eq!(said, notices, "{mode} {where_}");
            assert_eq!(selected(&s, id), rows, "{mode} {where_}");
            let other_after: Vec<usize> = if mode == "new" { vec![] } else { vec![0] };
            assert_eq!(selected(&s, other), other_after, "{mode} {where_}");
        }
    }

    #[test]
    fn switch_selection_selects_exactly_the_rest() {
        let (mut s, first, second) = fixture();
        // Out of order and past the end, as the selection may be before it is put in order.
        s.map_mut().layer_mut(first).unwrap().selection = vec![3, 1, 9];
        s.map_mut().layer_mut(second).unwrap().selection = vec![0];
        s.run("select.switch", &json!({"layer": first})).unwrap();
        assert_eq!(selected(&s, first), [0, 2, 4]);
        assert!(selected(&s, second).is_empty(), "a new selection clears the other layers");
        s.run("select.switch", &json!({"layer": first})).unwrap();
        assert_eq!(selected(&s, first), [1, 3]);
        s.map_mut().layer_mut(first).unwrap().selection.clear();
        s.run("select.switch", &json!({"layer": first})).unwrap();
        assert_eq!(selected(&s, first), [0, 1, 2, 3, 4]);
        s.run("select.switch", &json!({"layer": first})).unwrap();
        assert!(selected(&s, first).is_empty());
    }

    #[test]
    fn map_area_selection_polygon_modes_and_empty_hits() {
        let (mut s, first, second) = fixture();
        let flat = s.map().flat();
        let lonlat = [
            Coord::new(0.0, 0.0),
            Coord::new(3.0, 0.0),
            Coord::new(3.0, 1.0),
            Coord::new(1.0, 1.0),
            Coord::new(1.0, 3.0),
            Coord::new(0.0, 3.0),
        ];
        let projected: Vec<_> = lonlat.iter().map(|p| flat.forward_checked(*p).unwrap()).collect();
        let mask = PolygonMask::new(&projected).unwrap();
        let boundary = flat.forward_checked(Coord::new(3.0, 0.5)).unwrap();
        assert!(mask.intersects(&Geometry::Point(boundary)));
        s.map_mut().layer_mut(second).unwrap().selection = vec![1];
        assert_eq!(s.run("select.byPolygon", &outline()).unwrap(), json!({"selected": 2}), "selection {:?}", selected(&s, first));
        assert_eq!(selected(&s, first), [0, 2]);
        assert!(selected(&s, second).is_empty());
        s.map_mut().layer_mut(first).unwrap().selection = vec![1];
        s.map_mut().layer_mut(second).unwrap().selection = vec![3];
        let mut params = outline();
        params["mode"] = json!("ADD");
        assert_eq!(s.run("select.byPolygon", &params).unwrap(), json!({"selected": 2}));
        assert_eq!(selected(&s, first), [0, 1, 2]);
        assert_eq!(selected(&s, second), [3]);
        params["mode"] = json!("Remove");
        assert_eq!(s.run("select.byPolygon", &params).unwrap(), json!({"selected": 2}));
        assert_eq!(selected(&s, first), [1]);
        assert_eq!(selected(&s, second), [3]);
        for mode in ["add", "remove", "new"] {
            let p = json!({"points": [[10,10],[11,10],[11,11],[10,11]], "mode": mode});
            assert_eq!(s.run("select.byPolygon", &p).unwrap(), json!({"selected": 0}));
            assert_eq!(selected(&s, first), if mode == "new" { vec![] } else { vec![1] });
            assert_eq!(selected(&s, second), if mode == "new" { vec![] } else { vec![3] });
        }
        for tool in [Tool::SelectPolygon, Tool::SelectLasso, Tool::SelectRadius] {
            s.run("tool.set", &json!({"tool": tool.code()})).unwrap();
            assert_eq!(s.tool, tool);
            assert!(!tool.creates());
        }
        s.run("tool.set", &json!({"tool": "select"})).unwrap();
        assert_eq!(s.tool, Tool::Select);
    }

    #[test]
    fn map_area_selection_invalid_queries_preserve_all_selections() {
        let (mut s, first, second) = fixture();
        s.map_mut().layer_mut(first).unwrap().selection = vec![1];
        s.map_mut().layer_mut(second).unwrap().selection = vec![3];
        let mut invalid = vec![
            ("select.byPolygon", json!({"points": [[0,0],[0,0],[0,0]]})),
            ("select.byPolygon", json!({"points": [[0,0],[1,0],[2,0]]})),
            ("select.byPolygon", json!({"points": [[179,0],[-179,0],[-179,1]]})),
            ("select.byPolygon", json!({"points": [[0,86],[1,86],[1,87]]})),
            ("select.byPolygon", json!({"points": [[181,0],[1,0],[1,1]]})),
            ("select.byPolygon", json!({"points": [[0,0],[1,"bad"],[1,1]]})),
            ("select.byRadius", json!({"lon": 0, "lat": 0, "radius": 0})),
            ("select.byRadius", json!({"lon": 0, "lat": 0, "radius": -1})),
            ("select.byRadius", json!({"lon": 0, "lat": 0, "radius": 5000001})),
            ("select.byRadius", json!({"lon": 179.99, "lat": 0, "radius": 100000})),
            ("select.byRadius", json!({"lon": 0, "lat": 85, "radius": 100000})),
        ];
        for mode in [json!("subset"), json!("bogus"), json!(false), Value::Null] {
            let mut polygon = outline();
            polygon["mode"] = mode.clone();
            invalid.push(("select.byPolygon", polygon));
            invalid.push(("select.byRadius", json!({"lon": 0, "lat": 0, "radius": 1000, "mode": mode})));
        }
        invalid.push(("select.byPolygon", json!({"points": vec![[0.0, 0.0]; MAX_POINTS + 1]})));
        let star: Vec<[f64; 2]> = (0..601)
            .map(|i| {
                let angle = (i * 300 % 601) as f64 * std::f64::consts::TAU / 601.0;
                [angle.cos(), angle.sin()]
            })
            .collect();
        invalid.push(("select.byPolygon", json!({"points": star})));
        for (command, params) in invalid {
            assert!(s.run(command, &params).is_err(), "{command}: {params}");
            assert_eq!(selected(&s, first), [1], "{command}: {params}");
            assert_eq!(selected(&s, second), [3], "{command}: {params}");
        }
        s.run("map.projection", &json!({"type": "robinson", "lon_0": 150})).unwrap();
        let seam = json!({"points": [[-35,5],[-25,5],[-25,15],[-35,15]]});
        assert!(s.run("select.byPolygon", &seam).is_err());
        assert_eq!(selected(&s, first), [1]);
        assert_eq!(selected(&s, second), [3]);
    }

    #[test]
    fn map_area_selection_eligibility_matches_rectangle() {
        let operations = [
            ("select.byRect", json!({"minLon": -1, "minLat": -1, "maxLon": 5, "maxLat": 5})),
            ("select.byPolygon", json!({"points": [[-1,-1],[5,-1],[5,5],[-1,5]]})),
            ("select.byRadius", json!({"lon": 2, "lat": 2, "radius": 1000000})),
        ];
        for (command, params) in operations {
            for restriction in 0..10 {
                let (mut s, first, _) = fixture();
                let scale = s.scale();
                let l = s.map_mut().layer_mut(first).unwrap();
                match restriction {
                    0 => l.visible = false,
                    1 => l.selectable = false,
                    2 => l.min_scale = Some(scale * 0.5),
                    3 => l.max_scale = Some(scale * 2.0),
                    4..=6 => {}
                    7 => l.definition_query = Some("n = 2".into()),
                    8 => {
                        l.display_filters = vec![rustgis_map::effects::DisplayFilter {
                            name: "Only 2".into(),
                            min_scale: None,
                            max_scale: None,
                            where_: "n = 2".into(),
                        }]
                    }
                    9 => {
                        let instant = rustgis_map::time::instants(&l.dataset, "date")[2].unwrap();
                        let mut binding = rustgis_map::time::TimeBinding::new("date");
                        binding.window = Some((instant, instant));
                        l.time = Some(binding);
                    }
                    _ => {}
                }
                if (4..=6).contains(&restriction) {
                    let mut group = rustgis_map::LayerGroup::new("Limited");
                    group.children.push(first);
                    match restriction {
                        4 => group.visible = false,
                        5 => group.min_scale = Some(scale * 0.5),
                        _ => group.max_scale = Some(scale * 2.0),
                    }
                    s.map_mut().groups.push(group);
                }
                s.run(command, &params).unwrap();
                let expected = if restriction < 7 { vec![] } else { vec![2] };
                assert_eq!(selected(&s, first), expected, "{command}: restriction {restriction}");
            }
        }
    }

    #[test]
    fn map_area_selection_radius_reuses_legacy_metric_and_prefilter() {
        for latitude in [0.0_f64, 60.0] {
            let center = Coord::new(0.0, latitude);
            let origin = lonlat_to_merc(center);
            let k = 1.0 / latitude.to_radians().cos().max(0.01);
            let at = |x: f64, y: f64| Coord::new(origin.x + x * k, origin.y + y * k);
            let ring = |r: f64| vec![at(-r, -r), at(r, -r), at(r, r), at(-r, r), at(-r, -r)];
            let geometries = [
                Geometry::Point(at(0.0, 0.0)),
                Geometry::Point(at(600.0, 800.0)),
                Geometry::Point(at(1200.0, 0.0)),
                Geometry::Line(vec![vec![at(-2000.0, 0.0), at(2000.0, 0.0)]]),
                Geometry::Polygon(vec![vec![ring(2000.0)]]),
                Geometry::Polygon(vec![vec![ring(3000.0), ring(2000.0)]]),
                Geometry::MultiPoint(vec![at(500.0, 0.0), at(2000.0, 0.0)]),
            ];
            let endpoint = merc_to_lonlat(at(600.0, 800.0));
            let radius = network::radius_distance_m(center, endpoint).unwrap();
            let mut ds = Dataset::new("Radius", GeometryType::Polygon, vec![]);
            for geometry in geometries {
                ds.push(Some(geometry.map_coords(&merc_to_lonlat)), vec![]);
            }
            let mut expected: Vec<usize> =
                network::within(&ds, &(0..ds.features.len()).collect::<Vec<_>>(), center, radius).into_iter().map(|(row, _)| row).collect();
            expected.sort_unstable();
            assert_eq!(expected, [0, 1, 3, 4, 6]);
            let mut s = Session::new(Project::default());
            let id = s.map_mut().add_dataset(ds);
            assert_eq!(s.run("select.byRadius", &json!({"lon": 0, "lat": latitude, "radius": radius})).unwrap(), json!({"selected": 5}));
            assert_eq!(selected(&s, id), expected);
            for mode in ["add", "remove", "new"] {
                s.map_mut().layer_mut(id).unwrap().selection = vec![0];
                let p = json!({"lon": 10, "lat": latitude, "radius": 1, "mode": mode});
                assert_eq!(s.run("select.byRadius", &p).unwrap(), json!({"selected": 0}));
                assert_eq!(selected(&s, id), if mode == "new" { vec![] } else { vec![0] });
            }
        }
        let center = Coord::new(0.0, 60.0);
        let point = Coord::new(0.0, 59.1);
        assert!(network::radius_distance_m(center, point).unwrap() < 100000.0);
        let mut ds = Dataset::new("Legacy prefilter", GeometryType::Point, vec![]);
        ds.push(Some(Geometry::Point(point)), vec![]);
        let mut s = Session::new(Project::default());
        let id = s.map_mut().add_dataset(ds);
        assert_eq!(s.run("select.byRadius", &json!({"lon": 0, "lat": 60, "radius": 100000})).unwrap(), json!({"selected": 0}));
        assert!(selected(&s, id).is_empty());
    }

    /// Select by Radius prepares its search for the desktop's read queue (#3241): Cancel stops it and
    /// leaves the selection, a changed layer refuses its result, and the mode applies as it lands.
    #[test]
    fn radius_selection_is_a_background_read_that_cancel_leaves_alone() {
        use crate::cmd::reads::{read_ahead, read_land};
        use rustgis_analysis::control::Control;
        let near = json!({"lon": 0.5, "lat": 0.5, "radius": 100000});
        // Prepared, run and landed: the answer and the selection of running it here.
        let (mut s, id, _) = fixture();
        s.run("select.rows", &json!({"layer": id, "rows": [3]})).unwrap();
        let read = read_ahead(&mut s, "select.byRadius", &near).unwrap();
        assert!(read.reads(), "select.byRadius should prepare background work");
        let done = read.run(&Control::stoppable()).unwrap();
        assert_eq!(selected(&s, id), [3], "nothing is selected before it lands");
        assert_eq!(read_land(&mut s, done).unwrap(), json!({"selected": 1}));
        assert_eq!(selected(&s, id), [0]);
        // Cancelled: stopped by its checks, the selection as it was.
        s.run("select.rows", &json!({"layer": id, "rows": [3]})).unwrap();
        let before = serde_json::to_value(&s.project).unwrap();
        let control = Control::cancelled_once_started();
        let read = read_ahead(&mut s, "select.byRadius", &near).unwrap();
        let cancelled = read.run(&control).and_then(|done| read_land(&mut s, done));
        assert!(cancelled.as_ref().is_err_and(|e| e.contains("cancelled")), "{cancelled:?}");
        assert!(control.looked() > 0, "the radius search never looks at Cancel");
        assert_eq!(selected(&s, id), [3]);
        assert!(serde_json::to_value(&s.project).unwrap() == before, "a cancelled search changed the project");
        // The mode applies to the selection as it is when the result lands.
        let read = read_ahead(&mut s, "select.byRadius", &json!({"lon": 0.5, "lat": 0.5, "radius": 100000, "mode": "add"})).unwrap();
        let done = read.run(&Control::stoppable()).unwrap();
        s.run("select.rows", &json!({"layer": id, "rows": [1]})).unwrap();
        assert_eq!(read_land(&mut s, done).unwrap(), json!({"selected": 1}));
        assert_eq!(selected(&s, id), [0, 1]);
        // A layer that changed while it ran: refused, nothing selected.
        let read = read_ahead(&mut s, "select.byRadius", &near).unwrap();
        let done = read.run(&Control::stoppable()).unwrap();
        s.run("edit.addFeature", &json!({"layer": id, "geometry": {"type": "Point", "coordinates": [0.5, 0.5]}})).unwrap();
        let kept = selected(&s, id);
        let refused = read_land(&mut s, done).unwrap_err();
        assert!(refused.contains("changed while Select by Radius searched"), "{refused}");
        assert_eq!(selected(&s, id), kept);
        // A request that can't run prepares nothing: the command says why, with no scan.
        let mut refused = vec![json!({"lon": 181, "lat": 0.5, "radius": 100000}), json!({"lon": 0.5, "lat": 86, "radius": 100000})];
        refused.push(json!({"lon": 0.5, "lat": 0.5, "radius": 100000, "mode": "bogus"}));
        for radius in [json!(0), json!(-1), json!("1e400"), json!("NaN"), json!(5_000_001)] {
            refused.push(json!({"lon": 0.5, "lat": 0.5, "radius": radius}));
        }
        for p in refused {
            let read = read_ahead(&mut s, "select.byRadius", &p).unwrap();
            assert!(!read.reads(), "{p}");
            assert!(read_land(&mut s, read.run(&Control::stoppable()).unwrap()).is_err(), "{p}");
        }
        assert_eq!(selected(&s, id), kept);
    }

    #[test]
    fn map_area_selection_polygon_uses_active_projected_geometry() {
        for projection in ["mercator", "robinson", "EPSG:32631"] {
            let mut s = Session::new(Project::default());
            s.run("map.projection", &json!({"type": projection})).unwrap();
            let flat = s.map().flat();
            let origin = flat.forward_checked(Coord::new(3.0, 50.0)).unwrap();
            let at = |x: f64, y: f64| Coord::new(origin.x + x * 10000.0, origin.y + y * 10000.0);
            let ring = |a: f64, b: f64| vec![at(a, a), at(b, a), at(b, b), at(a, b), at(a, a)];
            let geometries = [
                Geometry::Point(at(0.5, 0.5)),
                Geometry::Polygon(vec![vec![ring(-1.0, 5.0), ring(-0.5, 3.5)]]),
                Geometry::Line(vec![vec![at(-1.0, 0.5), at(4.0, 0.5)]]),
                Geometry::Polygon(vec![vec![ring(-1.0, 5.0)]]),
                Geometry::Point(at(2.0, 2.0)),
            ];
            let mut ds = Dataset::new("Projected candidates", GeometryType::Polygon, vec![]);
            for geometry in geometries {
                ds.push(Some(geometry.map_coords(&|p| flat.inverse(p).unwrap())), vec![]);
            }
            let id = s.map_mut().add_dataset(ds);
            let points: Vec<[f64; 2]> = [(0.0, 0.0), (3.0, 0.0), (3.0, 1.0), (1.0, 1.0), (1.0, 3.0), (0.0, 3.0)]
                .into_iter()
                .map(|(x, y)| {
                    let p = flat.inverse(at(x, y)).unwrap();
                    [p.x, p.y]
                })
                .collect();
            assert_eq!(s.run("select.byPolygon", &json!({"points": points})).unwrap(), json!({"selected": 3}), "{projection}");
            assert_eq!(selected(&s, id), [0, 2, 3], "{projection}");
        }
    }

    /// Identify lists the features of tile layers added as data, not basemaps or MapLibre styles,
    /// unless picked in the Layers pane; raster tiles have none.
    #[test]
    fn identify_lists_tile_features_of_data_and_of_the_layer_picked() {
        use rustgis_map::tiles::{TileKind, TileLayer};
        let tile = |kind, id: &str, overlay| TileLayer { id: id.into(), overlay, ..TileLayer::new("t", kind, "https://example.com/t") };
        for kind in [TileKind::PmTiles, TileKind::MbTiles, TileKind::Vector] {
            assert!(lists_features(&tile(kind, "", false), false), "{kind:?} added as data");
            assert!(lists_features(&tile(kind, "base", true), false), "{kind:?} overlay");
            assert!(!lists_features(&tile(kind, "base", false), false), "{kind:?} basemap");
            assert!(lists_features(&tile(kind, "base", false), true), "{kind:?} basemap picked");
        }
        assert!(!lists_features(&tile(TileKind::Style, "", false), false));
        assert!(lists_features(&tile(TileKind::Style, "", false), true));
        for kind in [TileKind::Raster, TileKind::Cog] {
            assert!(!lists_features(&tile(kind, "", false), true), "{kind:?}");
        }
    }

    #[test]
    fn tile_failure_notice_reports_counts_and_archive_level_failures() {
        use rustgis_render::rustgis_tiles::draw::TileFailure;
        let archive = tile_failure_notice("bad", &[TileFailure { count: 0, reason: "missing file".into() }]);
        assert_eq!(archive.english(), "bad: this layer's tiles couldn't be read (missing file), so its features aren't listed");
        assert!(matches!(archive, NoticeText::Format { .. }));

        let single = tile_failure_notice("bad", &[TileFailure { count: 1, reason: "malformed field key".into() }]);
        assert_eq!(single.english(), "bad: 1 tile near the point couldn't be read (malformed field key), so features there may be missing");

        let multi = tile_failure_notice(
            "bad",
            &[TileFailure { count: 2, reason: "malformed field key".into() }, TileFailure { count: 1, reason: "http status: 500".into() }],
        );
        assert_eq!(
            multi.english(),
            "bad: 3 tiles near the point couldn't be read (malformed field key; http status: 500), so features there may be missing"
        );
    }
}
